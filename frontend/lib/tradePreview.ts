/**
 * Trade preview — the human-readable transaction intent surfaced before signing.
 *
 * This is the missing production source that `useStellarTransaction` imports.
 * It derives a {@link HumanReadableIntent} (market, outcome, token, amount,
 * destination) from the exact payload and pairs it with a canonical
 * fingerprint so the submission path can prove that what the user reviewed is
 * exactly what is about to be signed.
 *
 * The estimated position / balance figures are *estimates*; they are always
 * labelled as such downstream and are never part of the divergence check. Only
 * the five intent fields participate in the fingerprint, because those are the
 * values that must never drift between display and payload.
 */

import {
  computeIntentFingerprint,
  describeTransactionIntent,
  type HumanReadableIntent,
  type TransactionIntentPayload,
} from "@/lib/transactionIntent";

export type TradeSimulationStatus = "pending" | "succeeded" | "failed";

/**
 * Inputs that drive a trade preview. The payload fields are the transaction
 * intent; `simulate` optionally re-evaluates the estimate against the live
 * contract without changing what the user has agreed to sign.
 */
export interface TradePreviewInputs extends TransactionIntentPayload {
  /** Optional live re-simulation of the estimate for the given inputs. */
  simulate?: (
    inputs: TradePreviewInputs,
  ) => Promise<{ estimatedPosition: number; balanceAfterFees: number }>;
}

/** The resolved preview: a human-readable intent plus optional estimates. */
export interface TradePreview {
  /** Human-readable intent derived verbatim from the exact payload. */
  intent: HumanReadableIntent;
  /** Canonical fingerprint of the payload this preview was built from. */
  fingerprint: string;
  simulationStatus: TradeSimulationStatus;
  /** Estimated position received; `null` until a simulation succeeds. */
  estimatedPosition: number | null;
  /** Balance remaining after amount + fee; `null` until a simulation succeeds. */
  balanceAfterFees: number | null;
}

/** Optional simulation result merged into a preview build. */
export interface TradePreviewSimulation {
  simulationStatus?: Exclude<TradeSimulationStatus, "pending">;
  estimatedPosition?: number;
  balanceAfterFees?: number;
}

/**
 * Build a trade preview from the exact payload.
 *
 * The intent and fingerprint are always derived from the payload alone, so
 * they can be reproduced and re-verified at signing time. Simulation values
 * are optional and only ever annotate the preview — they never affect the
 * intent or its fingerprint.
 */
export function buildTradePreview(
  inputs: TradePreviewInputs,
  simulation: TradePreviewSimulation = {},
): TradePreview {
  return {
    intent: describeTransactionIntent(inputs),
    fingerprint: computeIntentFingerprint(inputs),
    simulationStatus: simulation.simulationStatus ?? "pending",
    estimatedPosition:
      simulation.estimatedPosition === undefined ? null : simulation.estimatedPosition,
    balanceAfterFees:
      simulation.balanceAfterFees === undefined ? null : simulation.balanceAfterFees,
  };
}
