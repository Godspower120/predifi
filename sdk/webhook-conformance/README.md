# Webhook consumer conformance

Language-neutral vectors and the written spec for verifying PrediFi webhook
deliveries. The TypeScript (`@predifi/client/webhooks`) and Python
(`predifi_client.webhooks`) SDKs both run every vector in CI; any other consumer
implementation should do the same.

> **Status:** the repository did not previously define a webhook signing scheme.
> This document is the proposed `v1` design that the SDK helpers and fixtures
> implement. The backend sender must match it before webhooks are enabled.

## Wire format

```
X-Predifi-Signature: t=<unix seconds>,v1=<hex>[,v1=<hex>...]
v1 = hex(HMAC-SHA256(secret, "<t>." || raw_body_bytes))
```

Body (JSON object, UTF-8):

| field        | type   | rule                                         |
| ------------ | ------ | -------------------------------------------- |
| `id`         | string | non-empty, ≤255 chars; unique per delivery   |
| `type`       | string | non-empty                                    |
| `created_at` | string | non-empty (RFC 3339)                         |
| `data`       | object | event payload                                |

## Verification order and error codes

Every implementation must check in this order and report the first failure:

1. `missing_signature` — header absent or blank.
2. `malformed_signature_header` — an entry is not `key=value`; `t` missing,
   repeated, or not 1–15 ASCII digits; no `v1`, more than 8 `v1`, or a `v1`
   that is not 64 hex characters. Unknown keys are ignored (forward compat).
3. `timestamp_out_of_tolerance` — `|now − t| > tolerance` (default 300 s;
   exactly 300 s is accepted).
4. `signature_mismatch` — no `v1` matches the HMAC of any configured secret
   (constant-time compare).
5. `malformed_envelope` — body is not UTF-8 JSON object with the fields above.
6. `replayed_delivery` — `id` was already claimed.

Only deliveries that pass 1–5 reach the replay guard, so forged traffic can't
poison it.

## Rules the vectors enforce

- **Raw bytes.** The signature covers the exact received bytes. Re-serialising
  parsed JSON breaks verification (`reject_signature_over_reserialised_body`).
- **Skew.** Past and future boundaries at ±300 s.
- **Rotation.** Consumers list the new secret first and the old one until the
  sender switches; a sender may put several `v1` entries in one header. A
  retired secret must stop verifying.
- **Replay.** Dedupe on envelope `id`, even if re-signed with a newer
  timestamp. Entries live until `t + tolerance + 1`; a captured request older
  than the window fails step 3 instead. If the handler fails, call
  `release(id)` so the sender's retry isn't rejected.
- A process-local guard is insufficient behind several workers; use a shared
  store with atomic set-if-absent and TTL.

## Regenerating

```bash
node sdk/webhook-conformance/generate.mjs          # rewrite fixtures/v1.json
node sdk/webhook-conformance/generate.mjs --check  # CI: fail if stale
```

The generator uses only `node:crypto`, independent of any SDK code. Secrets in
the fixtures are test-only.

## Fixture schema

`cases[]`: `name`, `description`, `now`, `secrets[]`, `body` (UTF-8) or
`body_base64`, `signature_header` (string or `null`), `expect`
(`{ok:true,event_id}` or `{ok:false,code}`).

`sequences[]`: `name`, `secrets[]`, `steps[]` run against one shared replay
guard whose clock is each step's `now`. A step is a case-like object or
`{"action":"release","id":...}`.
