"use client";

import { useEffect, useRef } from "react";
import { AlertTriangle, Wallet, XCircle, Clock, Coins, RefreshCw, X, ShieldAlert } from "lucide-react";
import { Button } from "@/components/ui";
import { cn } from "@/lib/utils";
import type { WalletError, WalletErrorCode } from "@/lib/walletErrors";
import type { ContractIdentityDiagnostic } from "@/lib/contractIdentity";

const ICONS: Record<WalletErrorCode, typeof AlertTriangle> = {
  NETWORK_MISMATCH: AlertTriangle,
  EXTENSION_NOT_INSTALLED: Wallet,
  USER_REJECTED: XCircle,
  TRANSACTION_TIMEOUT: Clock,
  INSUFFICIENT_BALANCE: Coins,
  STALE_SEQUENCE: RefreshCw,
  UNKNOWN: AlertTriangle,
};

const IDENTITY_HEADINGS: Record<ContractIdentityDiagnostic["kind"], string> = {
  MISMATCH: "Contract identity mismatch",
  UNAVAILABLE: "Contract identity unavailable",
  STALE_MANIFEST: "Deployment manifest is stale",
};

interface WalletErrorBannerProps {
  error: WalletError;
  onRetry?: () => void;
  onDismiss?: () => void;
  /** Expected network name, e.g. "Testnet". Shown for NETWORK_MISMATCH. */
  expectedNetwork?: string;
  /** Contract environment label, e.g. "Testnet contract". Shown for NETWORK_MISMATCH. */
  contractEnvironment?: string;
  /** Re-checks the wallet network after the user switches. */
  onRecheckNetwork?: () => void;
  /** True while a network re-check is in flight. */
  isRechecking?: boolean;
  /**
   * Contract-identity guard diagnostic. When present, mutations are disabled
   * and the diagnostic is surfaced so the user never acts on unverified state.
   */
  identityDiagnostic?: ContractIdentityDiagnostic | null;
  /** Re-runs the contract-identity check against the pinned manifest. */
  onRecheckIdentity?: () => void;
  /** True while a contract-identity re-check is in flight. */
  isRecheckingIdentity?: boolean;
  /**
   * When true (default), focus moves to the banner's primary recovery action
   * (or the banner itself) as soon as the error appears, so keyboard and
   * screen-reader users land on the recovery path (#479).
   */
  autoFocus?: boolean;
  className?: string;
}

/**
 * Clear user-facing wallet error with recovery CTA.
 *
 * USER_REJECTED is treated as a neutral dismissal — the user intentionally
 * cancelled, so no error styling or `role="alert"` is used (#1771).
 */
export function WalletErrorBanner({
  error,
  onRetry,
  onDismiss,
  expectedNetwork,
  contractEnvironment,
  onRecheckNetwork,
  isRechecking = false,
  identityDiagnostic,
  onRecheckIdentity,
  isRecheckingIdentity = false,
  autoFocus = true,
  className,
}: WalletErrorBannerProps) {
  const hasIdentityIssue = Boolean(identityDiagnostic);
  const bannerRef = useRef<HTMLDivElement>(null);
  const primaryActionRef = useRef<HTMLButtonElement>(null);
  const isRejection = error.code === "USER_REJECTED";
  const isNetworkMismatch = error.code === "NETWORK_MISMATCH";
  // While the wallet is on the wrong network or the contract identity is
  // unverified, retrying would submit against an unintended deployment, so
  // only the re-check actions are offered.
  const showRetry = Boolean(onRetry) && !isNetworkMismatch && !hasIdentityIssue;

  // Move focus to the primary recovery action (or the banner itself when no
  // action is available) whenever a new error state is presented (#479).
  useEffect(() => {
    if (!autoFocus) return;
    const target = primaryActionRef.current ?? bannerRef.current;
    target?.focus({ preventScroll: true });
  }, [autoFocus, error.code, isRejection, isNetworkMismatch, hasIdentityIssue]);

  // A deliberate cancellation is not an error — render neutral copy only.
  if (isRejection) {
    return (
      <div
        ref={bannerRef}
        tabIndex={-1}
        className={cn(
          "rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-500",
          className
        )}
        data-testid="wallet-rejection-notice"
      >
        <div className="flex items-center justify-between gap-3">
          <p className="text-sm text-zinc-400">Request cancelled. Approve in your wallet to continue.</p>
          {onDismiss && (
            <button
              type="button"
              onClick={onDismiss}
              aria-label="Dismiss"
              className="shrink-0 rounded p-1 text-zinc-500 hover:text-zinc-300 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-500"
            >
              <X className="h-4 w-4" aria-hidden />
            </button>
          )}
        </div>
      </div>
    );
  }

  const Icon = ICONS[error.code];

  return (
    <div
      ref={bannerRef}
      role="alert"
      aria-live="assertive"
      aria-atomic="true"
      tabIndex={-1}
      className={cn(
        "rounded-xl border border-zinc-800 bg-zinc-900/90 p-4 text-left shadow-lg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-500",
        className
      )}
    >
      <div className="flex gap-3">
        <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-amber-500/10">
          <Icon className="h-5 w-5 text-amber-400" aria-hidden />
        </div>
        <div className="min-w-0 flex-1">
          <p className="text-sm font-semibold text-white">{error.title}</p>
          <p className="mt-1 text-sm text-zinc-400">{error.message}</p>
          <p className="mt-2 text-sm text-zinc-300">{error.recoveryAction}</p>
          {isNetworkMismatch && (expectedNetwork || contractEnvironment) && (
            <dl
              className="mt-3 space-y-1 rounded-lg border border-zinc-800 bg-zinc-950/60 p-3 text-sm"
              data-testid="network-mismatch-details"
            >
              {expectedNetwork && (
                <div className="flex justify-between gap-3">
                  <dt className="text-zinc-500">Expected network</dt>
                  <dd className="font-medium text-zinc-200">{expectedNetwork}</dd>
                </div>
              )}
              {contractEnvironment && (
                <div className="flex justify-between gap-3">
                  <dt className="text-zinc-500">Contract environment</dt>
                  <dd className="font-medium text-zinc-200">{contractEnvironment}</dd>
                </div>
              )}
            </dl>
          )}
          {identityDiagnostic && (
            <div
              className="mt-3 rounded-lg border border-amber-500/30 bg-amber-500/5 p-3 text-sm"
              data-testid="contract-identity-diagnostic"
              data-identity-kind={identityDiagnostic.kind}
            >
              <div className="flex items-center gap-2">
                <ShieldAlert className="h-4 w-4 shrink-0 text-amber-400" aria-hidden />
                <p className="font-semibold text-amber-200">
                  {IDENTITY_HEADINGS[identityDiagnostic.kind]}
                </p>
              </div>
              <p className="mt-1 text-zinc-300">{identityDiagnostic.message}</p>
              <p className="mt-1 text-zinc-400">
                Mutations are disabled until the contract identity is verified.
              </p>
              <dl className="mt-2 space-y-1 text-zinc-400">
                {identityDiagnostic.expectedContractId && (
                  <div className="flex justify-between gap-3">
                    <dt>Expected contract</dt>
                    <dd className="truncate font-mono text-zinc-200">
                      {identityDiagnostic.expectedContractId}
                    </dd>
                  </div>
                )}
                {identityDiagnostic.actualContractId && (
                  <div className="flex justify-between gap-3">
                    <dt>Configured contract</dt>
                    <dd className="truncate font-mono text-zinc-200">
                      {identityDiagnostic.actualContractId}
                    </dd>
                  </div>
                )}
                {identityDiagnostic.expectedNetwork && (
                  <div className="flex justify-between gap-3">
                    <dt>Expected network</dt>
                    <dd className="font-medium text-zinc-200">
                      {identityDiagnostic.expectedNetwork}
                    </dd>
                  </div>
                )}
                {identityDiagnostic.actualNetwork && (
                  <div className="flex justify-between gap-3">
                    <dt>Configured network</dt>
                    <dd className="font-medium text-zinc-200">
                      {identityDiagnostic.actualNetwork}
                    </dd>
                  </div>
                )}
              </dl>
            </div>
          )}
          <div className="mt-3 flex flex-wrap gap-2">
            {isNetworkMismatch && onRecheckNetwork && (
              <Button
                ref={primaryActionRef}
                type="button"
                size="small"
                onClick={onRecheckNetwork}
                disabled={isRechecking}
                aria-busy={isRechecking}
                data-testid="recheck-network-button"
              >
                {isRechecking ? "Re-checking…" : "Re-check network"}
              </Button>
            )}
            {hasIdentityIssue && onRecheckIdentity && (
              <Button
                ref={primaryActionRef}
                type="button"
                size="small"
                onClick={onRecheckIdentity}
                disabled={isRecheckingIdentity}
                aria-busy={isRecheckingIdentity}
                data-testid="recheck-identity-button"
              >
                {isRecheckingIdentity ? "Re-checking…" : "Re-check contract"}
              </Button>
            )}
            {showRetry && (
              <Button ref={primaryActionRef} type="button" size="small" onClick={onRetry}>
                Try again
              </Button>
            )}
            {error.code === "EXTENSION_NOT_INSTALLED" && (
              <Button
                type="button"
                size="small"
                variant="secondary"
                onClick={() =>
                  window.open("https://freighter.app", "_blank", "noopener,noreferrer")
                }
              >
                Get Freighter
              </Button>
            )}
            {onDismiss && (
              <Button type="button" size="small" variant="ghost" onClick={onDismiss}>
                Dismiss
              </Button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
