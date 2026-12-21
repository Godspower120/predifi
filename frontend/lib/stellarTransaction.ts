/**
 * Stellar sequence-number recovery.
 *
 * A Stellar transaction embeds a sequence number that must equal the source
 * account's current sequence + 1. If another transaction from the same account
 * lands first, a transaction built with the old sequence is rejected with
 * `tx_bad_seq`. Recovering from that is only safe when we can *prove* the
 * failed attempt never applied on-chain.
 *
 * This module classifies a submission failure into one of three buckets:
 *
 *   • retryable — a DEFINITE failure. Either the transaction never reached the
 *     network (build/simulate/sign error, pre-submit timeout), or the network
 *     refused the whole transaction (`tx_bad_seq`). Account state is refreshed
 *     and the action may be rebuilt safely.
 *   • ambiguous — the transaction may or may not have applied (post-submit
 *     timeout, dropped connection, unknown RPC result). A retry could DUPLICATE
 *     an economic action, so it is NEVER automatic: the original intent and
 *     transaction hash are retained and the caller must ask the user.
 *   • terminal — a user rejection or an invalid, unrecoverable request. No retry.
 */

import {
  classifyWalletError,
  isStaleSequenceError,
  type WalletError,
} from "@/lib/walletErrors";
import { verifyNetworkReadiness } from "@/lib/networkReadiness";

// ── Signed-message domain separation ───────────────────────────────────────────

/**
 * Canonical prefix for every signed message produced by this app. Including a
 * fixed, versioned prefix prevents a signature collected for one purpose (or
 * one app) from being replayed against another.
 */
export const SIGNED_MESSAGE_DOMAIN = "stellar-pool:auth:v1";

/** Default lifetime of a signed message, in milliseconds. */
export const DEFAULT_SIGNED_MESSAGE_TTL_MS = 5 * 60 * 1000;

/** The action a signed message authorizes. */
export type SignedAction =
  | "login"
  | "deposit"
  | "withdraw"
  | "claim"
  | "vote"
  | "link_wallet";

export interface SignedMessageBinding {
  /** Active Stellar network passphrase (e.g. `Test SDF Network ; September 2015`). */
  networkPassphrase: string;
  /** The action this signature authorizes. */
  action: SignedAction;
  /** Wallet (Stellar `G...` address) that must have produced the signature. */
  walletAddress: string;
  /** Single-use nonce; must be consumed exactly once by the verifier. */
  nonce: string;
  /** Epoch ms after which the signature is no longer valid. */
  expiresAt: number;
  /** Epoch ms when the message was issued. */
  issuedAt: number;
}

export interface BuildSignedMessageOptions {
  networkPassphrase: string;
  action: SignedAction;
  walletAddress: string;
  /** Override the nonce (tests). Defaults to a cryptographically random value. */
  nonce?: string;
  /** Override the issue time (tests). Defaults to `Date.now()`. */
  issuedAt?: number;
  /** Lifetime in ms. Defaults to {@link DEFAULT_SIGNED_MESSAGE_TTL_MS}. */
  ttlMs?: number;
}

/**
 * Generate a fresh, unpredictable nonce. Uses the Web Crypto API when
 * available and falls back to a random string otherwise.
 */
export function createSignedMessageNonce(): string {
  const cryptoObj = globalThis.crypto;
  if (cryptoObj && typeof cryptoObj.getRandomValues === "function") {
    const bytes = new Uint8Array(16);
    cryptoObj.getRandomValues(bytes);
    return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  }
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}

/**
 * Build the canonical, human-readable message that a wallet signs.
 *
 * The message binds the signature to the domain, network, action, wallet
 * identity, nonce and expiry so a signature cannot be replayed on another
 * network, for another action, by another wallet, or after it expires.
 */
export function buildSignedMessage(options: BuildSignedMessageOptions): {
  message: string;
  binding: SignedMessageBinding;
} {
  const walletAddress = normalizeStellarAddress(options.walletAddress);
  if (!walletAddress) {
    throw new Error("A wallet address is required to build a signed message");
  }
  if (!options.networkPassphrase) {
    throw new Error("A network passphrase is required to build a signed message");
  }
  const issuedAt = options.issuedAt ?? Date.now();
  const ttlMs = options.ttlMs ?? DEFAULT_SIGNED_MESSAGE_TTL_MS;
  const binding: SignedMessageBinding = {
    networkPassphrase: options.networkPassphrase,
    action: options.action,
    walletAddress,
    nonce: options.nonce ?? createSignedMessageNonce(),
    issuedAt,
    expiresAt: issuedAt + ttlMs,
  };
  const message = [
    SIGNED_MESSAGE_DOMAIN,
    `network: ${binding.networkPassphrase}`,
    `action: ${binding.action}`,
    `wallet: ${binding.walletAddress}`,
    `nonce: ${binding.nonce}`,
    `issuedAt: ${binding.issuedAt}`,
    `expiresAt: ${binding.expiresAt}`,
  ].join("\n");
  return { message, binding };
}

export type SignedMessageVerification =
  | { ok: true; binding: SignedMessageBinding }
  | { ok: false; reason: string };

export interface VerifySignedMessageOptions {
  /** The binding that was issued alongside the message. */
  binding: SignedMessageBinding;
  /** The network the verifier is currently operating on. */
  networkPassphrase: string;
  /** The action the verifier expects. */
  action: SignedAction;
  /** The wallet the verifier expects to have signed. */
  walletAddress: string;
  /** Current time (tests). Defaults to `Date.now()`. */
  now?: number;
}

/**
 * Verify that a signed-message binding matches the verifier's expectations
 * and has not expired. Callers must additionally consume the nonce exactly
 * once (see {@link NonceStore}) before accepting the signature.
 */
export function verifySignedMessageBinding(
  options: VerifySignedMessageOptions
): SignedMessageVerification {
  const { binding } = options;
  const now = options.now ?? Date.now();

  if (binding.networkPassphrase !== options.networkPassphrase) {
    return { ok: false, reason: "Network mismatch" };
  }
  if (binding.action !== options.action) {
    return { ok: false, reason: "Action mismatch" };
  }
  const expectedWallet = normalizeStellarAddress(options.walletAddress);
  if (!expectedWallet || binding.walletAddress !== expectedWallet) {
    return { ok: false, reason: "Wallet mismatch" };
  }
  if (!binding.nonce) {
    return { ok: false, reason: "Missing nonce" };
  }
  if (!Number.isFinite(binding.expiresAt) || binding.expiresAt <= now) {
    return { ok: false, reason: "Signature expired" };
  }
  return { ok: true, binding };
}

/**
 * In-memory single-use nonce store. A nonce may be consumed once; any replay
 * is rejected. Expired entries are pruned opportunistically.
 */
export class NonceStore {
  private readonly consumed = new Map<string, number>();

  constructor(private readonly now: () => number = () => Date.now()) {}

  /** Returns true when the nonce was fresh and is now consumed. */
  consume(nonce: string, expiresAt: number): boolean {
    const current = this.now();
    for (const [key, exp] of this.consumed) {
      if (exp <= current) this.consumed.delete(key);
    }
    if (this.consumed.has(nonce)) return false;
    this.consumed.set(nonce, expiresAt);
    return true;
  }

  has(nonce: string): boolean {
    return this.consumed.has(nonce);
  }
}

// ── Stages & errors ────────────────────────────────────────────────────────────

/**
 * How far a submission got before it failed.
 *
 * `unknown` is deliberately conservative: if the caller cannot prove the
 * transaction never reached the network, a retry is treated as ambiguous.
 */
export type SubmissionStage = "pre_submit" | "post_submit" | "unknown";

/**
 * Thrown by a submit function to report *where* a transaction failed.
 * Attach `hash` whenever the transaction was already broadcast, so the caller
 * can retain it for reconciliation even when the outcome is ambiguous.
 */
export class TransactionSubmitError extends Error {
  readonly stage: SubmissionStage;
  /** Hash of the broadcast transaction, when one exists. */
  readonly hash?: string;
  /** The original error, kept for classification and diagnostics. */
  readonly raw: unknown;

  constructor(options: {
    message?: string;
    stage: SubmissionStage;
    hash?: string;
    cause?: unknown;
  }) {
    super(options.message ?? "Transaction submission failed");
    this.name = "TransactionSubmitError";
    this.stage = options.stage;
    this.hash = options.hash;
    this.raw = options.cause;
  }
}

// ── Failure classification ─────────────────────────────────────────────────────

export type RetryClass = "retryable" | "ambiguous" | "terminal";

export interface FailureClassification {
  retryClass: RetryClass;
  stage: SubmissionStage;
  /** Definite stale-sequence rejection — refresh account state before retry. */
  isStaleSequence: boolean;
  walletError: WalletError;
  /** Hash retained from the failed attempt, when known. */
  hash?: string;
}

function stageOf(err: unknown): SubmissionStage {
  return err instanceof TransactionSubmitError ? err.stage : "unknown";
}

function hashOf(err: unknown): string | undefined {
  return err instanceof TransactionSubmitError ? err.hash : undefined;
}

/**
 * Decide whether a failed submission is safe to retry.
 *
 * Order matters: a stale-sequence rejection is definitive regardless of stage,
 * so it wins before the stage-based rules.
 */
export function classifySubmissionFailure(err: unknown): FailureClassification {
  const stage = stageOf(err);
  const hash = hashOf(err);
  // Classify the underlying error so wrapped Stellar result codes are seen.
  const source =
    err instanceof TransactionSubmitError && err.raw ? err.raw : err;
  const walletError = classifyWalletError(source);
  const isStaleSequence = isStaleSequenceError(source);

  // `tx_bad_seq` means the network rejected the whole transaction, so it did
  // not apply — safe to refresh the sequence and rebuild.
  if (isStaleSequence) {
    return { retryClass: "retryable", stage, isStaleSequence, walletError, hash };
  }

  // The user or the network definitively refused the request.
  if (
    walletError.code === "USER_REJECTED" ||
    walletError.code === "INSUFFICIENT_BALANCE" ||
    walletError.code === "NETWORK_MISMATCH" ||
    walletError.code === "EXTENSION_NOT_INSTALLED"
  ) {
    return { retryClass: "terminal", stage, isStaleSequence, walletError, hash };
  }

  // Nothing was sent → definite failure, safe to retry.
  if (stage === "pre_submit") {
    return { retryClass: "retryable", stage, isStaleSequence, walletError, hash };
  }

  // Broadcast but unresolved (or stage unknown) → ambiguous. Never auto-retry:
  // the transaction may have applied, and a retry could duplicate the action.
  return { retryClass: "ambiguous", stage, isStaleSequence, walletError, hash };
}

// ── Account state refresh ──────────────────────────────────────────────────────

/** Horizon base URL, configurable per environment. */
export const STELLAR_HORIZON_URL =
  process.env.NEXT_PUBLIC_STELLAR_HORIZON_URL ??
  "https://horizon-testnet.stellar.org";

/** Account state needed to rebuild a transaction against a fresh sequence. */
export interface AccountState {
  address: string;
  /** The account's current sequence number (i64 serialized as a string). */
  sequence: string;
  refreshedAt: number;
}

/** Minimal fetch signature so tests can inject a deterministic transport. */
export type FetchLike = (
  input: string,
  init?: RequestInit
) => Promise<Response>;

export interface RefreshAccountStateOptions {
  /** Inject a fetch implementation (tests). Defaults to global fetch. */
  fetchImpl?: FetchLike;
  /** Override the Horizon base URL. */
  horizonUrl?: string;
}

/**
 * Re-read an account's current sequence number from Horizon.
 *
 * Throws when the account cannot be read or the response is malformed — the
 * caller must not blindly rebuild a transaction from an unknown sequence.
 */
export async function refreshAccountSequence(
  address: string,
  options: RefreshAccountStateOptions = {}
): Promise<AccountState> {
  const fetchImpl = options.fetchImpl ?? fetch;
  const horizonUrl = (options.horizonUrl ?? STELLAR_HORIZON_URL).replace(
    /\/$/,
    ""
  );

  const res = await fetchImpl(
    `${horizonUrl}/accounts/${encodeURIComponent(address)}`,
    { headers: { Accept: "application/json" } }
  );

  if (!res.ok) {
    throw new Error(`Failed to refresh account state (HTTP ${res.status})`);
  }

  const body = (await res.json()) as { sequence?: unknown };
  if (typeof body?.sequence !== "string" || body.sequence.length === 0) {
    throw new Error("Account response is missing a sequence number");
  }

  return { address, sequence: body.sequence, refreshedAt: Date.now() };
}

// ── Recovery coordinator ───────────────────────────────────────────────────────

/** The user's original economic intent, retained across every retry. */
export interface TransactionIntent<TParams = unknown> {
  /** Stable id for this intent (e.g. `pool-42-outcome-1`). */
  id: string;
  /** The original parameters, reused verbatim on retry. */
  params: TParams;
  /** Epoch ms when the intent was first created. */
  createdAt: number;
}

export interface SubmitContext {
  /** 1-based attempt counter across the whole recovery run. */
  attempt: number;
  /** Freshest account state available, when a refresh has happened. */
  accountState: AccountState | null;
}

/** Build, sign and broadcast the intent. Throw {@link TransactionSubmitError}. */
export type SubmitFn<TParams> = (
  intent: TransactionIntent<TParams>,
  context: SubmitContext
) => Promise<{ hash: string }>;

export interface RunTransactionOptions<TParams> {
  /** Invalidates pending release checks when the caller's wallet changes. */
  isCurrent?: () => boolean;
  intent: TransactionIntent<TParams>;
  submit: SubmitFn<TParams>;
  /** Source account whose sequence may go stale. */
  address?: string | null;
  /**
   * Network passphrase the transaction must be signed for. When provided, the
   * run refuses to submit if the active network does not match, preventing a
   * transaction signed for one network from being replayed on another.
   */
  networkPassphrase?: string;
  /**
   * The address of the wallet that is currently active for signing.
   *
   * When provided, the run refuses to build or sign a transaction whose source
   * account (`address`) does not match this active signing wallet. This keeps
   * per-wallet authorization intact even when the UI aggregates multiple
   * read-only wallets: a mutation may only ever be signed by the active wallet.
   */
  activeSigningAddress?: string | null;
  /** Re-read account state before rebuilding. Required for stale-sequence recovery. */
  refreshAccountState?: (address: string) => Promise<AccountState>;
  /** Automatic retries allowed for DEFINITE failures. Default 1. */
  maxAutoRetries?: number;
  /**
   * Set true only after the user explicitly confirms a retry of an ambiguous
   * outcome. Never set this from an automatic path.
   */
  userConfirmedRetry?: boolean;
}

/**
 * Normalize a Stellar account address for comparison.
 *
 * Stellar `G...` addresses are case-sensitive base32, so we only trim
 * surrounding whitespace. Returns `null` for empty / non-string input.
 */
export function normalizeStellarAddress(
  address: string | null | undefined
): string | null {
  if (typeof address !== "string") return null;
  const trimmed = address.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/**
 * True when `sourceAddress` is the active signing wallet.
 *
 * Both addresses are normalized first. A missing source or active address is
 * treated as a mismatch — we never assume authorization without proof.
 */
export function isActiveSigningSource(
  sourceAddress: string | null | undefined,
  activeSigningAddress: string | null | undefined
): boolean {
  const source = normalizeStellarAddress(sourceAddress);
  const active = normalizeStellarAddress(activeSigningAddress);
  return source !== null && active !== null && source === active;
}

export type RunStatus =
  | "confirmed"
  | "ambiguous"
  | "failed"
  | "source_mismatch"
  | "network_mismatch";

export interface TransactionRunResult<TParams> {
  status: RunStatus;
  /** The original intent — always retained, including on failure. */
  intent: TransactionIntent<TParams>;
  /** Transaction hash when known (retained even for an ambiguous outcome). */
  hash?: string;
  error?: WalletError;
  classification?: FailureClassification;
  /** True when the caller MUST ask the user before any further retry. */
  requiresUserConfirmation: boolean;
  /** Number of submit attempts made to the wallet / network. */
  attempts: number;
  accountState: AccountState | null;
}

/**
 * Run an intent with bounded, safe recovery.
 *
 * Guarantees:
 *   • A definite pre-submit (or `tx_bad_seq`) failure may be retried
 *     automatically, refreshing account state first for stale sequences.
 *   • An ambiguous outcome is NEVER retried automatically. The run stops with
 *     `status: "ambiguous"` and `requiresUserConfirmation: true`, retaining the
 *     intent and hash.
 *   • Passing `userConfirmedRetry: true` permits exactly one retry of an
 *     ambiguous outcome (after a best-effort account refresh).
 */
export async function runTransactionWithSequenceRecovery<TParams>(
  options: RunTransactionOptions<TParams>
): Promise<TransactionRunResult<TParams>> {
  const {
    intent,
    submit,
    address = null,
    activeSigningAddress = null,
    networkPassphrase,
    refreshAccountState,
    maxAutoRetries = 1,
  } = options;

  let accountState: AccountState | null = null;
  let attempts = 0;
  let autoRetries = 0;
  // One-shot: consumed by the first ambiguous retry we are allowed to perform.
  let allowAmbiguousRetry = options.userConfirmedRetry === true;

  const buildResult = (
    status: RunStatus,
    failure: FailureClassification | undefined,
    extra: {
      hash?: string;
      requiresUserConfirmation: boolean;
    }
  ): TransactionRunResult<TParams> => ({
    status,
    intent,
    hash: extra.hash,
    error: failure?.walletError,
    classification: failure,
    requiresUserConfirmation: extra.requiresUserConfirmation,
    attempts,
    accountState,
  });

  // Refuse to build or sign when the source account is not the active signing
  // wallet. This is checked BEFORE any submit (and therefore before any
  // signing) so a read-only aggregated wallet can never authorize a mutation.
  if (
    activeSigningAddress !== null &&
    !isActiveSigningSource(address, activeSigningAddress)
  ) {
    return buildResult("source_mismatch", undefined, {
      requiresUserConfirmation: false,
    });
  }

  // Refuse to submit when the caller's expected network does not match the
  // active network, so a transaction signed for one network cannot be replayed
  // on another.
  if (networkPassphrase !== undefined) {
    const activeNetwork = process.env.NEXT_PUBLIC_STELLAR_NETWORK_PASSPHRASE;
    if (activeNetwork && activeNetwork !== networkPassphrase) {
      return buildResult("network_mismatch", undefined, {
        requiresUserConfirmation: false,
      });
    }
  }

  // Initial attempt + up to `maxAutoRetries` definite retries + one confirmed
  // ambiguous retry.
  const maxAttempts = maxAutoRetries + 2;
  let lastFailure: FailureClassification | undefined;

  for (let index = 0; index < maxAttempts; index++) {
    const readiness = await verifyNetworkReadiness({ address, isCurrent: options.isCurrent });
    if (readiness.mode === "read-only" || options.isCurrent?.() === false) {
      return {
        ...buildResult("failed", undefined, { requiresUserConfirmation: false }),
        error: {
          code: "NETWORK_MISMATCH",
          title: "Read-only network",
          message: readiness.reason ?? "Network release checks have not passed.",
          recoveryAction: "Use the supported testnet or retry after the release checks pass.",
        },
      };
    }
    attempts += 1;

    try {
      const { hash } = await submit(intent, { attempt: attempts, accountState });
      return buildResult("confirmed", undefined, {
        hash,
        requiresUserConfirmation: false,
      });
    } catch (caught) {
      lastFailure = classifySubmissionFailure(caught);
    }

    // Terminal: user or network refused. No retry — but never a duplicate.
    if (lastFailure.retryClass === "terminal") {
      return buildResult("failed", lastFailure, {
        hash: lastFailure.hash,
        requiresUserConfirmation: false,
      });
    }

    // Ambiguous: a retry could duplicate an economic action.
    if (lastFailure.retryClass === "ambiguous") {
      if (!allowAmbiguousRetry) {
        // Stop and ask the user; keep intent + hash for reconciliation.
        return buildResult("ambiguous", lastFailure, {
          hash: lastFailure.hash,
          requiresUserConfirmation: true,
        });
      }
      allowAmbiguousRetry = false;
      // Best effort: if the earlier attempt applied, the sequence advanced.
      if (refreshAccountState && address) {
        try {
          accountState = await refreshAccountState(address);
        } catch {
          // Keep the last-known state; the retry will surface any failure.
        }
      }
      continue;
    }

    // Retryable (definite).
    if (autoRetries >= maxAutoRetries) {
      return buildResult("failed", lastFailure, {
        hash: lastFailure.hash,
        requiresUserConfirmation: false,
      });
    }

    if (lastFailure.isStaleSequence) {
      // Without a fresh sequence a rebuild would fail identically.
      if (!refreshAccountState || !address) {
        return buildResult("failed", lastFailure, {
          hash: lastFailure.hash,
          requiresUserConfirmation: false,
        });
      }
      try {
        accountState = await refreshAccountState(address);
      } catch {
        return buildResult("failed", lastFailure, {
          hash: lastFailure.hash,
          requiresUserConfirmation: false,
        });
      }
    }

    autoRetries += 1;
  }

  // Bounded loop exhausted without a definitive result.
  return buildResult("failed", lastFailure, {
    hash: lastFailure?.hash,
    requiresUserConfirmation: false,
  });
}

// ── Preflight simulation ───────────────────────────────────────────────────────

export interface PreflightResult<TArgs = unknown> {
  ok: boolean;
  args: TArgs;
  error?: WalletError;
}

/**
 * Run a read-only simulation of the exact arguments that will later be
 * submitted, BEFORE any signing is requested.
 *
 * Guarantees:
 *  - Uses the same network/contract configuration as submission (caller passes
 *    the same `simulate` bound to that config).
 *  - A simulation failure returns a structured error and never invokes `sign`.
 *  - A successful simulation preserves the exact submitted arguments.
 */
export async function preflightTransaction<TArgs>(
  args: TArgs,
  simulate: (args: TArgs) => Promise<unknown>,
  sign?: (args: TArgs) => Promise<unknown>
): Promise<PreflightResult<TArgs>> {
  try {
    await simulate(args);
  } catch (err) {
    const walletError = classifyWalletError(err);
    return { ok: false, args, error: walletError };
  }
  // Never auto-invoke signing here; caller controls signing after success.
  void sign;
  return { ok: true, args };
}

export const preflight = preflightTransaction;
export const simulatePreflight = preflightTransaction;
export const runPreflight = preflightTransaction;
