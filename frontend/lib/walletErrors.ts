/**
 * Wallet connection error taxonomy and user-facing recovery helpers.
 *
 * Covers: network mismatch, missing extension, user rejection,
 * transaction timeout, insufficient balance, and stale account sequence.
 */

export type WalletErrorCode =
  | "NETWORK_MISMATCH"
  | "EXTENSION_NOT_INSTALLED"
  | "USER_REJECTED"
  | "TRANSACTION_TIMEOUT"
  | "INSUFFICIENT_BALANCE"
  | "STALE_SEQUENCE"
  | "INTENT_MISMATCH"
  | "UNSUPPORTED_OPERATION"
  | "UNKNOWN";

export interface WalletError {
  code: WalletErrorCode;
  /** Short title for toasts / modals */
  title: string;
  /** User-facing explanation */
  message: string;
  /** Concrete next step the user can take */
  recoveryAction: string;
  /** Original error when available */
  cause?: unknown;
}

/** Expected Stellar network for PrediFi (override via env). */
export type StellarNetwork = "TESTNET" | "PUBLIC" | "FUTURENET";

const configuredStellarNetwork =
  (process.env.NEXT_PUBLIC_STELLAR_NETWORK ?? "TESTNET").trim().toUpperCase();
export const REQUIRED_STELLAR_NETWORK: StellarNetwork =
  (configuredStellarNetwork === "MAINNET" ? "PUBLIC" : configuredStellarNetwork) as StellarNetwork;

export const STELLAR_NETWORK_LABELS: Record<StellarNetwork, string> = {
  TESTNET: "Stellar Testnet",
  PUBLIC: "Stellar Mainnet",
  FUTURENET: "Stellar Futurenet",
};

const WALLET_ERRORS: Record<
  Exclude<WalletErrorCode, "UNKNOWN">,
  Omit<WalletError, "code" | "cause">
> = {
  NETWORK_MISMATCH: {
    title: "Wrong network",
    message: `Your wallet is on a different network than PrediFi expects (${STELLAR_NETWORK_LABELS[REQUIRED_STELLAR_NETWORK]}).`,
    recoveryAction: `Switch your wallet to ${STELLAR_NETWORK_LABELS[REQUIRED_STELLAR_NETWORK]}, then try again.`,
  },
  EXTENSION_NOT_INSTALLED: {
    title: "Wallet not found",
    message:
      "No compatible wallet extension was detected. PrediFi needs Freighter (or another Stellar wallet) installed in your browser.",
    recoveryAction:
      "Install Freighter from https://freighter.app, refresh this page, then connect again.",
  },
  USER_REJECTED: {
    title: "Connection cancelled",
    message: "You rejected the wallet request in your extension.",
    recoveryAction: "Open your wallet and approve the connection when prompted.",
  },
  TRANSACTION_TIMEOUT: {
    title: "Request timed out",
    message:
      "The wallet did not respond in time. The network may be congested or the extension may be locked.",
    recoveryAction:
      "Unlock your wallet, check your connection, then retry the transaction.",
  },
  INSUFFICIENT_BALANCE: {
    title: "Insufficient balance",
    message:
      "Your account does not have enough funds (including fees) to complete this action.",
    recoveryAction:
      "Add funds to your wallet on the correct network, then try again.",
  },
  STALE_SEQUENCE: {
    title: "Account sequence out of date",
    message:
      "Your Stellar account's sequence number changed before this transaction was accepted — another transaction landed first.",
    recoveryAction:
      "PrediFi refreshed your account state. Rebuild and retry the action with the current sequence number.",
  },
  INTENT_MISMATCH: {
    title: "Transaction intent mismatch",
    message:
      "The transaction details changed after you reviewed them. Signing was blocked to protect you.",
    recoveryAction:
      "Review the updated transaction details and confirm again.",
  },
  UNSUPPORTED_OPERATION: {
    title: "Operation not supported",
    message:
      "Your connected wallet does not support this operation (for example transaction signing or simulation).",
    recoveryAction:
      "Connect a wallet that supports this capability, or use a different action.",
  },
};

export function makeWalletError(
  code: Exclude<WalletErrorCode, "UNKNOWN">,
  cause?: unknown
): WalletError {
  return { code, ...WALLET_ERRORS[code], cause };
}

export function unknownWalletError(cause?: unknown): WalletError {
  const msg =
    cause instanceof Error
      ? cause.message
      : typeof cause === "string"
        ? cause
        : "An unexpected wallet error occurred.";
  return {
    code: "UNKNOWN",
    title: "Wallet error",
    message: msg,
    recoveryAction: "Refresh the page and try connecting again.",
    cause,
  };
}

/** Common wallet / RPC error code shapes (Freighter, MetaMask-style, Stellar). */
function extractRawCode(err: unknown): string | number | undefined {
  if (!err || typeof err !== "object") return undefined;
  const e = err as Record<string, unknown>;
  if (typeof e.code === "string" || typeof e.code === "number") return e.code;
  if (e.error && typeof e.error === "object") {
    const nested = e.error as Record<string, unknown>;
    if (typeof nested.code === "string" || typeof nested.code === "number") {
      return nested.code;
    }
  }
  return undefined;
}

function extractMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && "message" in err) {
    const m = (err as { message: unknown }).message;
    if (typeof m === "string") return m;
  }
  return "";
}

function safeStringify(value: unknown): string {
  try {
    return JSON.stringify(value) ?? "";
  } catch {
    return "";
  }
}

/**
 * Concatenate every field a Stellar/Soroban error might carry (result codes,
 * nested `extras.result_codes`, message) into one lowercase-searchable string.
 */
function errorSearchText(err: unknown): string {
  if (err == null) return "";
  if (typeof err === "string") return err;
  if (err instanceof Error) {
    return `${err.message} ${safeStringify((err as { cause?: unknown }).cause)}`;
  }
  if (typeof err === "object") {
    const e = err as Record<string, unknown>;
    const parts: string[] = [];
    if (typeof e.message === "string") parts.push(e.message);
    if (typeof e.code === "string" || typeof e.code === "number") {
      parts.push(String(e.code));
    }
    parts.push(safeStringify(e));
    return parts.join(" ");
  }
  return String(err);
}

/** Stellar rejects a submission whose sequence is stale with `tx_bad_seq`. */
const STALE_SEQUENCE_MARKERS = [
  "tx_bad_seq",
  "bad_seq",
  "badseq",
  "bad sequence",
  "stale sequence",
  "incorrect sequence",
  "wrong sequence",
  "sequence number",
];

/**
 * Detect a stale / bad Stellar sequence-number rejection.
 *
 * Such a rejection is *definitive* — the network refused the whole transaction,
 * so it did not apply and is safe to rebuild after refreshing account state.
 */
export function isStaleSequenceError(err: unknown): boolean {
  const code = extractRawCode(err);
  if (typeof code === "string") {
    const c = code.toLowerCase();
    if (c === "tx_bad_seq" || c === "bad_seq" || c === "txbadseq") return true;
  }
  const text = errorSearchText(err).toLowerCase();
  return STALE_SEQUENCE_MARKERS.some((marker) => text.includes(marker));
}

/**
 * Map a raw wallet/provider error into a structured {@link WalletError}.
 */
export function classifyWalletError(err: unknown): WalletError {
  const code = extractRawCode(err);
  const message = extractMessage(err).toLowerCase();

  // User rejection (EIP-1193 4001, Freighter cancel, etc.)
  if (
    code === 4001 ||
    code === "USER_REJECTED" ||
    code === "action_rejected" ||
    message.includes("user rejected") ||
    message.includes("user denied") ||
    message.includes("rejected by user") ||
    message.includes("user cancelled") ||
    message.includes("user canceled")
  ) {
    return makeWalletError("USER_REJECTED", err);
  }

  // Extension missing
  if (
    code === 4100 ||
    message.includes("no provider") ||
    message.includes("freighter is not installed") ||
    message.includes("wallet not found") ||
    message.includes("extension not") ||
    message.includes("provider not found")
  ) {
    return makeWalletError("EXTENSION_NOT_INSTALLED", err);
  }

  // Network mismatch
  if (
    code === 4902 ||
    message.includes("chain mismatch") ||
    message.includes("wrong network") ||
    message.includes("network mismatch") ||
    message.includes("incorrect network") ||
    message.includes("unsupported network")
  ) {
    return makeWalletError("NETWORK_MISMATCH", err);
  }

  // Stale / bad account sequence (Stellar `tx_bad_seq`).
  if (isStaleSequenceError(err)) {
    return makeWalletError("STALE_SEQUENCE", err);
  }

  // Capability-gated / unsupported operation (SDK capability model).
  if (
    code === "UNSUPPORTED_OPERATION" ||
    code === "CAPABILITY_UNSUPPORTED" ||
    code === "NOT_SUPPORTED" ||
    message.includes("unsupported operation") ||
    message.includes("operation not supported") ||
    message.includes("not supported by wallet") ||
    message.includes("capability not supported") ||
    message.includes("unsupported capability") ||
    message.includes("method not supported")
  ) {
    return makeWalletError("UNSUPPORTED_OPERATION", err);
  }

  // Timeout
  if (
    message.includes("timeout") ||
    message.includes("timed out") ||
    message.includes("deadline exceeded")
  ) {
    return makeWalletError("TRANSACTION_TIMEOUT", err);
  }

  // Insufficient balance / funds
  if (
    message.includes("insufficient") ||
    message.includes("not enough") ||
    message.includes("underfunded") ||
    message.includes("balance too low") ||
    message.includes("op_underfunded")
  ) {
    return makeWalletError("INSUFFICIENT_BALANCE", err);
  }

  return unknownWalletError(err);
}

/**
 * Convenience helper for tests and UI: classify an error and return the
 * recovery state key when it maps to one of the tracked recovery states.
 */
export function toRecoveryState(err: unknown): RecoveryState | null {
  const { code } = classifyWalletError(err);
  for (const [state, stateCode] of Object.entries(RECOVERY_STATE_CODES) as [
    RecoveryState,
    Exclude<WalletErrorCode, "UNKNOWN">,
  ][]) {
    if (stateCode === code) return state;
  }
  return null;
}

/** Detect whether a Stellar wallet extension appears available. */
export function isStellarWalletInstalled(): boolean {
  if (typeof window === "undefined") return false;
  const w = window as Window & {
    freighter?: unknown;
    freighterApi?: unknown;
    stellar?: unknown;
  };
  return Boolean(w.freighter || w.freighterApi || w.stellar);
}

/**
 * Compare the wallet-reported network passphrase / name to the required one.
 * Returns a NETWORK_MISMATCH error when they differ.
 */
export function checkNetworkMatch(
  walletNetwork: string | null | undefined
): WalletError | null {
  if (!walletNetwork) return null;
  const normalized = walletNetwork.toUpperCase().replace(/\s+/g, "");
  const required = REQUIRED_STELLAR_NETWORK;
  const aliases: Record<StellarNetwork, string[]> = {
    TESTNET: ["TESTNET", "TESTNETNETWORK", "STELLARTESTNET"],
    PUBLIC: ["PUBLIC", "MAINNET", "PUBLICNETWORK", "STELLARPUBLIC"],
    FUTURENET: ["FUTURENET", "FUTURENETNETWORK"],
  };
  const ok = (aliases[required] ?? []).some((a) => normalized.includes(a));
  if (!ok) {
    return makeWalletError("NETWORK_MISMATCH", { walletNetwork, required });
  }
  return null;
}

/**
 * Wrap a wallet promise with a timeout; rejects with TRANSACTION_TIMEOUT.
 */
export async function withWalletTimeout<T>(
  promise: Promise<T>,
  timeoutMs = 60_000
): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      promise,
      new Promise<T>((_, reject) => {
        timer = setTimeout(() => {
          reject(makeWalletError("TRANSACTION_TIMEOUT"));
        }, timeoutMs);
      }),
    ]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

/**
 * Recovery states that the accessibility tests exercise end-to-end.
 * Each entry maps a recovery state to the error code that represents it.
 */
export const RECOVERY_STATE_CODES = {
  networkMismatch: "NETWORK_MISMATCH",
  extensionMissing: "EXTENSION_NOT_INSTALLED",
  userRejected: "USER_REJECTED",
  timeout: "TRANSACTION_TIMEOUT",
  insufficientBalance: "INSUFFICIENT_BALANCE",
  staleSequence: "STALE_SEQUENCE",
} as const satisfies Record<string, Exclude<WalletErrorCode, "UNKNOWN">>;

export type RecoveryState = keyof typeof RECOVERY_STATE_CODES;

/**
 * Return the structured, user-facing recovery copy for a recovery state.
 * Used by accessibility tests to assert titles, messages, and recovery
 * actions are non-empty and announced consistently.
 */
export function getRecoveryCopy(state: RecoveryState): WalletError {
  return makeWalletError(RECOVERY_STATE_CODES[state]);
}
