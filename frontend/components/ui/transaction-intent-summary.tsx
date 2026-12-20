/**
 * TransactionIntentSummary — the human-readable transaction intent shown to
 * the user before a wallet prompt is opened.
 *
 * Fidelity policy (mirrors `TransactionRow`):
 *   • `destination` is NEVER localized or truncated; rendered verbatim so the
 *     user can verify the on-chain address they are about to sign toward.
 *   • `amount` and `token` are rendered verbatim from the payload.
 *   • Only the field labels are UI copy.
 */

import { cn } from "@/lib/utils";
import type { HumanReadableIntent } from "@/lib/transactionIntent";

export interface TransactionIntentSummaryProps {
  intent: HumanReadableIntent;
  className?: string;
}

const FIELDS: ReadonlyArray<{
  key: keyof HumanReadableIntent;
  label: string;
}> = [
  { key: "market", label: "Market" },
  { key: "outcome", label: "Outcome" },
  { key: "token", label: "Token" },
  { key: "amount", label: "Amount" },
  { key: "destination", label: "Destination" },
];

/**
 * Presentational summary of the exact transaction intent. Every value is the
 * verbatim payload field, so the user sees exactly what will be signed.
 */
export function TransactionIntentSummary({ intent, className }: TransactionIntentSummaryProps) {
  return (
    <dl className={cn("space-y-2", className)} data-testid="transaction-intent-summary">
      {FIELDS.map(({ key, label }) => (
        <div key={key} className="flex items-baseline justify-between gap-3 text-xs">
          <dt className="shrink-0 text-zinc-400">{label}</dt>
          <dd data-testid={`intent-${key}`} className="text-right font-mono break-all text-white">
            {intent[key]}
          </dd>
        </div>
      ))}
    </dl>
  );
}
