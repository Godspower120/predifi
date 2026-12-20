/**
 * Human-readable transaction intent for the Stellar/Soroban signing flow.
 *
 * Before a wallet prompt is ever opened, the frontend must render, from the
 * EXACT payload, a human-readable summary of what the user is about to sign:
 * market, outcome, token, amount and destination.
 *
 * A second, independent check then compares the displayed intent against the
 * payload at signing time and blocks the transaction whenever the two diverge.
 * This means a tampered or stale display can never authorize a different
 * action than the one the user actually reviewed.
 *
 * Localization / fidelity policy: the five intent fields are copied verbatim
 * from the payload. Nothing here reformats, rounds, localizes or reinterprets
 * a value, so the rendered summary can always be reproduced from the payload
 * alone. This mirrors the existing `TransactionRow` policy of never localizing
 * on-chain identifiers or amounts.
 */

/** The fields that make up the human-readable transaction intent. */
export const INTENT_FIELDS = ["market", "outcome", "token", "amount", "destination"] as const;

export type IntentField = (typeof INTENT_FIELDS)[number];

/** The exact, minimal payload a transaction intent is derived from. */
export interface TransactionIntentPayload {
  /** Market (pool) identifier or name the user is trading on. */
  market: string;
  /** Outcome identifier or label the user is backing. */
  outcome: string;
  /** Token symbol / asset code used for the stake. */
  token: string;
  /** Exact amount as it appears in the payload (decimal string, verbatim). */
  amount: string;
  /** Destination account / contract the transaction targets. */
  destination: string;
}

/** A human-readable rendering of a transaction intent. */
export interface HumanReadableIntent {
  market: string;
  outcome: string;
  token: string;
  amount: string;
  destination: string;
}

/**
 * Derive the human-readable intent from the exact payload.
 *
 * Values are copied verbatim so the summary is a pure projection of the
 * payload: any caller can re-derive it and compare it to what was displayed.
 */
export function describeTransactionIntent(payload: TransactionIntentPayload): HumanReadableIntent {
  return {
    market: payload.market,
    outcome: payload.outcome,
    token: payload.token,
    amount: payload.amount,
    destination: payload.destination,
  };
}

/**
 * Canonical fingerprint of the payload fields that matter to the user.
 *
 * Two payloads that render the same summary share a fingerprint; any
 * divergence in a displayed field produces a different fingerprint. Used to
 * detect a displayed intent that no longer matches the payload being signed.
 */
export function computeIntentFingerprint(payload: TransactionIntentPayload): string {
  return JSON.stringify(INTENT_FIELDS.map((field) => payload[field]));
}

/**
 * The fields on which `displayed` and `payload` diverge. An empty array means
 * the display matches the payload exactly.
 */
export function intentDivergences(
  displayed: TransactionIntentPayload,
  payload: TransactionIntentPayload,
): IntentField[] {
  return INTENT_FIELDS.filter((field) => displayed[field] !== payload[field]);
}

/** True when the displayed intent matches the payload on every field. */
export function intentsMatch(
  displayed: TransactionIntentPayload,
  payload: TransactionIntentPayload,
): boolean {
  return intentDivergences(displayed, payload).length === 0;
}

/**
 * Verify that the human-readable intent shown to the user was derived from the
 * exact payload. Throws a descriptive error listing every diverging field, so
 * signing is blocked whenever the display and payload disagree.
 */
export function assertIntentMatchesPayload(
  displayed: TransactionIntentPayload,
  payload: TransactionIntentPayload,
): void {
  const divergences = intentDivergences(displayed, payload);
  if (divergences.length === 0) return;
  throw new Error(
    `Transaction intent mismatch: ${divergences.join(", ")} ` +
      "in the payload do not match what was displayed. Signing is blocked.",
  );
}

/** Type guard for the transaction-intent payload shape. */
export function isTransactionIntentPayload(value: unknown): value is TransactionIntentPayload {
  if (typeof value !== "object" || value === null) return false;
  const record = value as Record<string, unknown>;
  return INTENT_FIELDS.every((field) => typeof record[field] === "string");
}
