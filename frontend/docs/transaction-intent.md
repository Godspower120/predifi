# Human-readable transaction intent

Before a wallet prompt is opened, the frontend must render a human-readable
summary of exactly what the user is about to sign — **market, outcome, token,
amount, and destination** — and must block signing whenever that displayed
summary diverges from the payload being signed.

## Why

A wallet prompt shows a transaction the user cannot meaningfully audit. If the
UI renders a summary from form state that has drifted (or been tampered with)
from the payload actually passed to the signer, the user approves something
different from what they reviewed. The intent layer makes the summary a pure
projection of the payload and re-verifies it at signing time.

## Design

- `lib/transactionIntent.ts`
  - `TransactionIntentPayload` / `HumanReadableIntent` — the five intent fields.
  - `describeTransactionIntent(payload)` — projects the fields **verbatim** from
    the payload. Nothing is reformatted, rounded, localized, or reinterpreted.
  - `computeIntentFingerprint(payload)` — canonical fingerprint of the five
    fields, used to detect drift.
  - `intentDivergences(displayed, payload)` / `intentsMatch(...)` /
    `assertIntentMatchesPayload(...)` — divergence detection. `assert…` throws
    and names the offending fields.
  - `isTransactionIntentPayload(value)` — type guard.
- `lib/tradePreview.ts`
  - `buildTradePreview(inputs, simulation?)` — derives the intent and its
    fingerprint from the exact payload, and attaches optional (non-authoritative)
    estimates. Estimates never participate in the fingerprint.
- `lib/hooks/useStellarTransaction.ts`
  - `setPreviewInputs(...)` captures the displayed intent.
  - `run(params)` re-derives the intent from the params about to be signed
    (`deriveIntent` maps `TParams` when it is not already the payload shape) and
    rejects with an `INTENT_MISMATCH` error when it diverges from the display.
- `components/ui/transaction-intent-summary.tsx`
  - Presentational summary of the five fields. Values are verbatim; only the
    field labels are UI copy. `destination` is rendered in full for on-chain
    verification.

## Invariants

1. The rendered summary can always be reproduced from the payload alone.
2. Any change to one of the five fields produces a different fingerprint.
3. `run` never invokes the submit callback while the displayed intent diverges
   from the payload.

## Reproducible validation

From `frontend`, run:

```sh
pnpm test -- --runInBand __tests__/transactionIntent.test.ts __tests__/tradePreview.test.ts __tests__/useStellarTransactionIntent.test.tsx
pnpm run typecheck
pnpm run lint -- --max-warnings=0
```

The tests use deterministic payloads and a mocked network guard; they make no
live requests and no live signing.
