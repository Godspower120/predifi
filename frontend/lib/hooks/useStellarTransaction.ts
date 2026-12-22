"use client";

/**
 * useStellarTransaction — React integration for safe Stellar submission.
 *
 * Wraps {@link runTransactionWithSequenceRecovery} so a component can:
 *   • run an economic action and let definite failures (stale sequence,
 *     pre-submit errors) recover automatically, while
 *   • pausing on an ambiguous outcome — `requiresUserConfirmation` becomes
 *     true and the caller must render a prompt and call `confirmRetry()`.
 *
 * The status maps directly onto the existing `TransactionProgress` states
 * (`idle` | `running` → submitted/processing | `confirmed` | `failed`), and
 * `error` is a `WalletError` ready for `WalletErrorBanner`.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  refreshAccountSequence,
  runTransactionWithSequenceRecovery,
  type AccountState,
  type SubmitFn,
  type TransactionIntent,
  type TransactionRunResult,
} from "@/lib/stellarTransaction";
import type { WalletError } from "@/lib/walletErrors";
import {
  getPersistedStellarTransaction,
  removePersistedStellarTransaction,
  setPersistedStellarTransaction,
} from "@/lib/stellarTransactionStorage";
import { useNetworkGuard } from "@/lib/hooks/useNetworkGuard";
import {
  buildTradePreview,
  type TradePreview,
  type TradePreviewInputs,
} from "@/lib/tradePreview";
import {
  intentDivergences,
  isTransactionIntentPayload,
  type TransactionIntentPayload,
} from "@/lib/transactionIntent";

export type StellarTxStatus = "idle" | "running" | "confirmed" | "ambiguous" | "failed";

export interface UseStellarTransactionOptions<TParams> {
  /** Connected source account, or null when disconnected. */
  address: string | null;
  /**
   * The wallet that is currently authorized to sign. In a multi-wallet
   * portfolio view, read-only addresses may be aggregated, but every
   * mutation must originate from this active signing account. Defaults to
   * `address` when omitted.
   */
  activeSigningAddress?: string | null;
  /** Network the wallet is connected to; scopes persisted state. */
  network?: string;
  /** Build, sign and broadcast the intent. Throw `TransactionSubmitError`. */
  submit: SubmitFn<TParams>;
  /** Override account-state refresh (tests / custom RPC). */
  refreshAccountState?: (address: string) => Promise<AccountState>;
  /** Automatic retries for definite failures. Default 1. */
  maxAutoRetries?: number;
  /** Build the retained intent for a run. Defaults to a generated id. */
  createIntent?: (params: TParams) => TransactionIntent<TParams>;
  /**
   * Map the run params to the transaction-intent payload shown to the user.
   *
   * When a preview is set via `setPreviewInputs`, `run` re-derives the intent
   * from the params it is about to sign and blocks signing if it diverges from
   * the displayed intent. When omitted, the params themselves are treated as
   * the payload (suitable when `TParams` already extends
   * {@link TransactionIntentPayload}).
   */
  deriveIntent?: (params: TParams) => TransactionIntentPayload;
  /** Restore and persist this wallet's transaction state. Defaults to true. */
  persistTransaction?: boolean;
  /**
   * When the configured contract identity does not match the pinned
   * deployment manifest, mutations must be disabled. Defaults to the
   * shared network guard's verdict.
   */
  mutationsDisabled?: boolean;
  /** Diagnostic surfaced when mutations are disabled. */
  identityDiagnostic?: WalletError;
}

export interface UseStellarTransactionResult<TParams> {
  status: StellarTxStatus;
  /** Transaction hash, retained across ambiguity. */
  hash?: string;
  error?: WalletError;
  /**
   * Screen-reader announcement for the current recovery state. Undefined while
   * idle or running; populated for ambiguous, failed, and confirmed outcomes.
   */
  announcement?: string;
  /** The original intent, retained for a confirmed retry. */
  intent: TransactionIntent<TParams> | null;
  /** True when the caller must ask the user before retrying. */
  requiresUserConfirmation: boolean;
  accountState: AccountState | null;
  /** True when contract identity is unverified; mutations are blocked. */
  mutationsDisabled: boolean;
  /** Run the action, creating a fresh intent. */
  run: (params: TParams) => Promise<TransactionRunResult<TParams>>;
  /** Retry an ambiguous outcome after explicit user confirmation. */
  confirmRetry: () => Promise<TransactionRunResult<TParams> | null>;
  reset: () => void;
  /**
   * Pre-trade balance and position impact preview. `null` until the caller
   * supplies preview inputs via `setPreviewInputs`. Estimates are marked
   * non-final until simulation succeeds, and a stale preview (inputs changed
   * since it was built) is rejected by `run`.
   */
  preview: TradePreview | null;
  /** True when the current preview is stale and must not be submitted. */
  previewStale: boolean;
  /** Update the inputs the preview is derived from. */
  setPreviewInputs: (inputs: TradePreviewInputs | null) => void;
}

let intentCounter = 0;

function defaultIntent<TParams>(params: TParams): TransactionIntent<TParams> {
  intentCounter += 1;
  return {
    id: `stellar-tx-${Date.now()}-${intentCounter}`,
    params,
    createdAt: Date.now(),
  };
}

export function useStellarTransaction<TParams>(
  options: UseStellarTransactionOptions<TParams>,
): UseStellarTransactionResult<TParams> {
  const {
    address,
    network,
    submit,
    maxAutoRetries = 1,
    createIntent,
    deriveIntent,
    persistTransaction = true,
  } = options;
  const refreshAccountState = options.refreshAccountState ?? refreshAccountSequence;

  // The active signing wallet. When not explicitly provided, the connected
  // `address` is the only signer.
  const activeSigningAddress =
    options.activeSigningAddress !== undefined
      ? options.activeSigningAddress
      : address;
  const activeSigningAddressRef = useRef(activeSigningAddress);
  activeSigningAddressRef.current = activeSigningAddress;

  /**
   * Refuse to sign from any account other than the active signing wallet.
   * Returns a `WalletError` describing the refusal, or `null` when the
   * requested source is authorized to sign.
   */
  const checkSigningAuthorization = useCallback(
    (requestedAddress: string | null | undefined): WalletError | null => {
      const active = activeSigningAddressRef.current;
      if (!active) {
        return {
          code: "WALLET_NOT_CONNECTED",
          title: "No active signing wallet",
          message: "Connect the wallet you want to sign with before submitting.",
          recoveryAction: "Connect the active signing wallet and try again.",
        };
      }
      if (!requestedAddress || requestedAddress !== active) {
        return {
          code: "SIGNING_WALLET_MISMATCH",
          title: "Wrong signing wallet",
          message:
            "This transaction must be signed by the active wallet. Switch to the active signing wallet to continue.",
          recoveryAction: "Switch to the active signing wallet and retry.",
        };
      }
      return null;
    },
    [],
  );

  // Contract identity guard: a mismatch (or unavailable/stale manifest)
  // disables mutations and surfaces a diagnostic through `error`.
  const guard = useNetworkGuard();
  const mutationsDisabled = options.mutationsDisabled ?? guard.mutationsDisabled;
  const identityDiagnostic = options.identityDiagnostic ?? guard.diagnostic;
  const mutationsDisabledRef = useRef(mutationsDisabled);
  mutationsDisabledRef.current = mutationsDisabled;
  const identityDiagnosticRef = useRef(identityDiagnostic);
  identityDiagnosticRef.current = identityDiagnostic;

  const [status, setStatus] = useState<StellarTxStatus>("idle");
  const [hash, setHash] = useState<string>();
  const [error, setError] = useState<WalletError>();
  const [intent, setIntent] = useState<TransactionIntent<TParams> | null>(null);
  const [requiresUserConfirmation, setRequiresUserConfirmation] = useState(false);
  const [accountState, setAccountState] = useState<AccountState | null>(null);
  const [previewInputs, setPreviewInputsState] = useState<TradePreviewInputs | null>(
    null,
  );
  const [preview, setPreview] = useState<TradePreview | null>(null);
  const [previewStale, setPreviewStale] = useState(false);
  const previewRef = useRef<TradePreview | null>(null);
  previewRef.current = preview;
  const previewInputsRef = useRef<TradePreviewInputs | null>(null);
  previewInputsRef.current = previewInputs;
  const previewStaleRef = useRef(false);
  previewStaleRef.current = previewStale;
  const previewSimulationRef = useRef(0);

  const intentRef = useRef<TransactionIntent<TParams> | null>(null);
  const activeRunRef = useRef<Promise<TransactionRunResult<TParams>> | null>(null);
  const mountedRef = useRef(true);
  const addressRef = useRef(address);
  addressRef.current = address;
  const networkRef = useRef(network);
  networkRef.current = network;
  // Identity key: account data is owned by (network, address). Any change
  // invalidates in-flight runs and all account-scoped UI state.
  const identityKey = address ? `${network ?? "unknown"}:${address}` : null;
  const identityRef = useRef(identityKey);
  const identityGenerationRef = useRef(0);
  const signingIdentity = `${identityKey}:${activeSigningAddress}`;
  const signingIdentityRef = useRef(signingIdentity);
  if (signingIdentityRef.current !== signingIdentity) identityGenerationRef.current += 1;
  signingIdentityRef.current = signingIdentity;
  identityRef.current = identityKey;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    // Detach any in-flight run so its result cannot touch the new identity.
    activeRunRef.current = null;
    intentRef.current = null;

    // If a transaction was running or ambiguous and the *network* changed
    // (not just the address), abort the stale preparation and require renewed
    // confirmation on the new network instead of silently resetting to idle (#447).
    if (
      address &&
      (statusRef.current === "running" || statusRef.current === "ambiguous") &&
      prevNetworkRef.current !== null &&
      prevNetworkRef.current !== network
    ) {
      setStatus("failed");
      setError({
        code: "NETWORK_MISMATCH",
        title: "Network changed",
        message:
          "Your wallet switched networks while this transaction was being prepared. The in-flight transaction was aborted to prevent signing on the wrong network.",
        recoveryAction: "Confirm the transaction again on your current wallet network.",
      });
      setRequiresUserConfirmation(true);
      setHash(undefined);
      setIntent(null);
      setAccountState(null);
      runNetworkRef.current = null;
    } else {
      setStatus("idle");
      setHash(undefined);
      setError(undefined);
      setIntent(null);
      setRequiresUserConfirmation(false);
      setAccountState(null);
    }

    setPreviewInputsState(null);
    setPreview(null);
    setPreviewStale(false);
    previewSimulationRef.current += 1;

    // Record the identity and network seen this render so the next effect run
    // can detect a switch.
    prevIdentityRef.current = identityKey;
    prevNetworkRef.current = network;

    if (!persistTransaction || !address) return;

    const saved = getPersistedStellarTransaction<TParams>(address, network);

    if (!saved) return;

    intentRef.current = saved.intent;
    setIntent(saved.intent);
    setHash(saved.hash);
    setAccountState(saved.accountState);
    setStatus(saved.status);
    setRequiresUserConfirmation(saved.requiresUserConfirmation);
    setError(saved.error);
  }, [identityKey, address, network, persistTransaction]);

  const persistResult = useCallback(
    (
      nextStatus: Exclude<StellarTxStatus, "idle">,
      txIntent: TransactionIntent<TParams>,
      nextHash?: string,
      nextError?: WalletError,
      nextRequiresUserConfirmation = false,
      nextAccountState: AccountState | null = null,
    ) => {
      if (!persistTransaction || !address) return;

      setPersistedStellarTransaction({
        version: 1,
        address,
        network,
        status: nextStatus,
        intent: txIntent,
        hash: nextHash,
        error: nextError
          ? {
              code: nextError.code,
              title: nextError.title,
              message: nextError.message,
              recoveryAction: nextError.recoveryAction,
            }
          : undefined,
        requiresUserConfirmation: nextRequiresUserConfirmation,
        accountState: nextAccountState,
        updatedAt: Date.now(),
      });
    },
    [address, network, persistTransaction],
  );

  const execute = useCallback(
    async (
      txIntent: TransactionIntent<TParams>,
      userConfirmedRetry: boolean,
      runNetwork: string | null,
    ): Promise<TransactionRunResult<TParams>> => {
      // Abort stale preparation if the wallet network changed between the
      // start of this run and now — never sign or submit on a stale network (#447).
      if (
        runNetwork !== null &&
        address &&
        networkRef.current !== null &&
        networkRef.current !== runNetwork
      ) {
        const refused: TransactionRunResult<TParams> = {
          status: "failed",
          intent: txIntent,
          error: {
            code: "NETWORK_MISMATCH",
            title: "Network changed",
            message:
              "Your wallet switched networks while this transaction was being prepared. The transaction was aborted to prevent signing on the wrong network.",
            recoveryAction: "Confirm the transaction again on your current wallet network.",
          },
          requiresUserConfirmation: true,
          accountState: null,
          attempts: 0,
        };
        if (mountedRef.current) {
          setStatus("failed");
          setError(refused.error);
          setRequiresUserConfirmation(true);
          setHash(undefined);
          setIntent(txIntent);
          setAccountState(null);
        }
        return refused;
      }

      // Refuse to sign from any account other than the active signing wallet.
      const authorizationError = checkSigningAuthorization(address);
      if (authorizationError) {
        const refused: TransactionRunResult<TParams> = {
          status: "failed",
          intent: txIntent,
          error: authorizationError,
          requiresUserConfirmation: false,
          accountState: null,
        };
        if (mountedRef.current) {
          setStatus("failed");
          setError(authorizationError);
          setRequiresUserConfirmation(false);
        }
        return refused;
      }

      // Refuse to submit while the contract identity is unverified.
      if (mutationsDisabledRef.current) {
        const diagnostic = identityDiagnosticRef.current;
        const blocked: TransactionRunResult<TParams> = {
          status: "failed",
          intent: txIntent,
          error: diagnostic,
          requiresUserConfirmation: false,
          accountState: null,
        };
        if (mountedRef.current) {
          setStatus("failed");
          setError(diagnostic);
          setRequiresUserConfirmation(false);
        }
        return blocked;
      }

      const executionAddress = address;
      const executionIdentity = identityKey;
      const executionGeneration = identityGenerationRef.current;
      intentRef.current = txIntent;
      persistResult("running", txIntent);
      setStatus("running");
      setError(undefined);
      setRequiresUserConfirmation(false);

      const result = await runTransactionWithSequenceRecovery({
        intent: txIntent,
        submit,
        address,
        refreshAccountState,
        maxAutoRetries,
        userConfirmedRetry,
        isCurrent: () => mountedRef.current &&
          identityGenerationRef.current === executionGeneration &&
          addressRef.current === executionAddress &&
          activeSigningAddressRef.current === executionAddress,
      });

      // Save the final result against the wallet that started the transaction.
      persistResult(
        result.status,
        result.intent,
        result.hash,
        result.error,
        result.requiresUserConfirmation,
        result.accountState,
      );

      // Do not let an old wallet's result overwrite the current wallet's UI.
      if (
        !mountedRef.current ||
        identityGenerationRef.current !== executionGeneration ||
        addressRef.current !== executionAddress ||
        prevIdentityRef.current !== executionIdentity
      ) {
        return result;
      }

      setIntent(result.intent);
      setHash(result.hash);
      setAccountState(result.accountState);

      if (result.status === "confirmed") {
        setStatus("confirmed");
        setRequiresUserConfirmation(false);
      } else if (result.status === "ambiguous") {
        setStatus("ambiguous");
        setError(result.error);
        setRequiresUserConfirmation(true);
      } else {
        setStatus("failed");
        setError(result.error);
        setRequiresUserConfirmation(false);
      }

      return result;
    },
    [
      address,
      identityKey,
      submit,
      refreshAccountState,
      maxAutoRetries,
      persistResult,
      checkSigningAuthorization,
    ],
  );

  const startExecution = useCallback(
    (
      txIntent: TransactionIntent<TParams>,
      userConfirmedRetry: boolean,
    ): Promise<TransactionRunResult<TParams>> => {
      // Reuse the current execution instead of submitting again.
      if (activeRunRef.current) {
        return activeRunRef.current;
      }

      // The network captured at run start; execute() will verify it hasn't
      // changed before submitting, aborting stale preparation if it has (#447).
      const runNetwork = runNetworkRef.current;
      runNetworkRef.current = null;

      const activeRun = execute(txIntent, userConfirmedRetry, runNetwork).finally(() => {
        if (activeRunRef.current === activeRun) {
          activeRunRef.current = null;
        }
      });

      activeRunRef.current = activeRun;
      return activeRun;
    },
    [execute],
  );

  const run = useCallback(
    (params: TParams): Promise<TransactionRunResult<TParams>> => {
      // Reuse an execution already in progress.
      if (activeRunRef.current) {
        return activeRunRef.current;
      }

      // An ambiguous transaction must be resolved before a new intent starts.
      if (status === "ambiguous") {
        return Promise.reject(
          new Error(
            "An unresolved transaction exists. Confirm the retry or reset the transaction before starting a new one.",
          ),
        );
      }

      if (!address) {
        return Promise.reject(new Error("Connect your wallet before submitting."));
      }

      // Block mutations that would be signed by a non-active account.
      const authorizationError = checkSigningAuthorization(address);
      if (authorizationError) {
        setError(authorizationError);
        return Promise.reject(
          Object.assign(new Error(authorizationError.message), {
            walletError: authorizationError,
          }),
        );
      }

      // Block new mutations when the contract identity is unverified.
      if (mutationsDisabled) {
        const diagnostic = identityDiagnostic;
        if (diagnostic) {
          setError(diagnostic);
        }
        return Promise.reject(
          diagnostic
            ? Object.assign(new Error(diagnostic.message), { walletError: diagnostic })
            : new Error(
                "Contract identity could not be verified. Mutations are disabled.",
              ),
        );
      }

      // Refuse to submit a stale preview: the inputs changed after the
      // preview was built, so the user has not confirmed these values.
      if (previewInputsRef.current && previewStaleRef.current) {
        return Promise.reject(
          new Error(
            "The trade preview is out of date. Review the updated estimate before submitting.",
          ),
        );
      }

      // Block signing when the human-readable intent shown to the user does
      // not match the payload about to be signed. Re-derive the intent from
      // the run params now, so a tampered or stale display can never authorize
      // a different action than the one the user reviewed.
      const displayedIntent = previewInputsRef.current;
      if (displayedIntent) {
        const payloadIntent = deriveIntent ? deriveIntent(params) : params;
        if (isTransactionIntentPayload(payloadIntent)) {
          const divergences = intentDivergences(displayedIntent, payloadIntent);
          if (divergences.length > 0) {
            const mismatch: WalletError = {
              code: "INTENT_MISMATCH",
              title: "Transaction intent mismatch",
              message:
                `The transaction details changed after you reviewed them ` +
                `(${divergences.join(", ")}). Signing is blocked.`,
              recoveryAction:
                "Review the updated transaction details and confirm again.",
            };
            setError(mismatch);
            return Promise.reject(
              Object.assign(new Error(mismatch.message), {
                walletError: mismatch,
              }),
            );
          }
        }
      }

      const txIntent = (createIntent ?? defaultIntent)(params);
      // Capture the network at the start of preparation so we can detect a
      // mid-session network switch and abort stale preparation (#447).
      runNetworkRef.current = networkRef.current;
      return startExecution(txIntent, false);
    },
    [
      address,
      status,
      createIntent,
      deriveIntent,
      startExecution,
      mutationsDisabled,
      identityDiagnostic,
      checkSigningAuthorization,
    ],
  );

  const confirmRetry = useCallback(() => {
    // Never start a retry while another execution is active.
    if (activeRunRef.current) {
      return activeRunRef.current;
    }

    const txIntent = intentRef.current ?? intent;
    if (!txIntent) {
      return Promise.resolve(null);
    }

    // A confirmed retry is still a mutation; it must be signed by the
    // active wallet.
    const authorizationError = checkSigningAuthorization(address);
    if (authorizationError) {
      setError(authorizationError);
      return Promise.resolve(null);
    }

    // A confirmed retry is still a mutation; block it on identity mismatch.
    if (mutationsDisabled) {
      const diagnostic = identityDiagnostic;
      if (diagnostic) {
        setError(diagnostic);
      }
      return Promise.resolve(null);
    }

    // Capture the network at retry start so a mid-retry network switch is
    // detected and stale preparation is aborted (#447).
    runNetworkRef.current = networkRef.current;
    return startExecution(txIntent, true);
  }, [
    intent,
    address,
    startExecution,
    mutationsDisabled,
    identityDiagnostic,
    checkSigningAuthorization,
  ]);

  const reset = useCallback(() => {
    if (persistTransaction && address) {
      removePersistedStellarTransaction(address, network);
    }

    intentRef.current = null;
    setStatus("idle");
    setHash(undefined);
    setError(undefined);
    setIntent(null);
    setRequiresUserConfirmation(false);
    setAccountState(null);
    setPreviewInputsState(null);
    setPreview(null);
    setPreviewStale(false);
    previewSimulationRef.current += 1;
  }, [address, network, persistTransaction]);

  const setPreviewInputs = useCallback(
    (inputs: TradePreviewInputs | null) => {
      // Any input change invalidates the previously built preview so a stale
      // estimate can never be submitted.
      previewSimulationRef.current += 1;
      setPreviewInputsState(inputs);
      setPreviewStale(false);
      if (!inputs) {
        setPreview(null);
        return;
      }
      setPreview(buildTradePreview(inputs));
    },
    [],
  );

  // Re-run the simulation whenever the inputs change, marking the preview as
  // an estimate until the simulation resolves.
  useEffect(() => {
    if (!previewInputs) {
      setPreview(null);
      setPreviewStale(false);
      return;
    }

    const simulationId = ++previewSimulationRef.current;
    setPreview(buildTradePreview(previewInputs));
    setPreviewStale(false);

    const simulate = previewInputs.simulate;
    if (!simulate) {
      return;
    }

    let cancelled = false;
    Promise.resolve()
      .then(() => simulate(previewInputs))
      .then((result) => {
        if (cancelled || previewSimulationRef.current !== simulationId) return;
        setPreview(
          buildTradePreview(previewInputs, {
            simulationStatus: "succeeded",
            estimatedPosition: result.estimatedPosition,
            balanceAfterFees: result.balanceAfterFees,
          }),
        );
        setPreviewStale(false);
      })
      .catch(() => {
        if (cancelled || previewSimulationRef.current !== simulationId) return;
        setPreview(
          buildTradePreview(previewInputs, { simulationStatus: "failed" }),
        );
        setPreviewStale(false);
      });

    return () => {
      cancelled = true;
    };
  }, [previewInputs]);

  // Surface the identity diagnostic through the existing error banner while
  // idle, without clobbering a real transaction error.
  const surfacedError = useMemo<WalletError | undefined>(() => {
    if (error) return error;
    if (mutationsDisabled && identityDiagnostic) return identityDiagnostic;
    return undefined;
  }, [error, mutationsDisabled, identityDiagnostic]);

  // Accessibility: a single, stable announcement string describing the
  // recovery state so screen readers can announce transitions (ambiguous
  // confirmation prompt, auto-retry, terminal failure, confirmation).
  const announcement = useMemo<string | undefined>(() => {
    if (status === "ambiguous") {
      return (
        surfacedError?.message ??
        "Transaction outcome is unclear. Confirm whether to retry."
      );
    }
    if (status === "failed") {
      return surfacedError?.message ?? "Transaction failed.";
    }
    if (status === "confirmed") {
      return "Transaction confirmed.";
    }
    return undefined;
  }, [status, surfacedError]);

  return useMemo(
    () => ({
      status,
      hash,
      error: surfacedError,
      announcement,
      intent,
      requiresUserConfirmation,
      accountState,
      mutationsDisabled,
      run,
      confirmRetry,
      reset,
      preview,
      previewStale,
      setPreviewInputs,
    }),
    [
      status,
      hash,
      surfacedError,
      announcement,
      intent,
      requiresUserConfirmation,
      accountState,
      mutationsDisabled,
      run,
      confirmRetry,
      reset,
      preview,
      previewStale,
      setPreviewInputs,
    ],
  );
}
