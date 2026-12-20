# PrediFi contract event decoders

Release-pinned decoders for the events documented in
[`docs/EVENT_SCHEMAS.md`](../../docs/EVENT_SCHEMAS.md), generated for Rust and
TypeScript from a single schema and tested against one shared fixture file.

This exists so every off-chain consumer validates event payloads the same way:
the same topic list, the same required fields, the same numeric normalisation,
and the same failure codes. A payload that decodes in one language decodes in
the other, byte for byte.

## Layout

```text
sdk/event-decoders/
├── schema/events.v1.json        # source of truth (schema version + release pin)
├── fixtures/events.v1.json      # shared success and failure cases
├── generator/generate.mjs       # emits both decoder implementations
├── typescript/                  # zero-dependency TypeScript package
│   ├── src/fields.ts            # scalar readers + canonical number handling
│   ├── src/decode.ts            # envelope decoding and error type
│   └── src/generated/           # generated; do not edit
└── rust/                        # standalone Rust crate
    ├── src/lib.rs               # error type, number newtypes, helpers
    └── src/generated.rs         # generated; do not edit
```

## Pinned schema

`schema/events.v1.json` declares `schemaVersion: 1` and pins the release it was
cut from (`contracts-v0.1.0`). Both decoders reject any other schema version
with `unsupported_schema_version` rather than guessing, and both ignore unknown
fields so additive, non-breaking contract changes keep working. See
[`docs/EVENT_SCHEMAS.md` §3](../../docs/EVENT_SCHEMAS.md#3-versioning--compatibility-rules)
for the compatibility rules this implements.

### Canonical encodings

`u64` and `i128` are returned as decimal strings in both languages, because
JavaScript numbers cannot represent the full range exactly. Input may use a
JSON number when it is a safe integer; anything larger must be a decimal string.

| Schema type | TypeScript | Rust |
| --- | --- | --- |
| `address`, `symbol`, `string` | `string` | `String` |
| `u32` | `number` | `u32` |
| `u64` | `string` | `U64` (serialises as a string) |
| `i128` | `string` | `I128` (serialises as a string) |
| `bool` | `boolean` | `bool` |
| `string[]` | `readonly string[]` | `Vec<String>` |

## Usage

TypeScript (Node 22.18+ or any bundler):

```ts
import { decodeEvent, decodeRpcEvent } from "./typescript/src/index.ts";

const decoded = decodeEvent({
  schemaVersion: 1,
  topic: "prediction_placed",
  data: {
    pool_id: "42",
    user: "G...",
    amount: "25000000",
    outcome: 1,
  },
});

// Or straight from a Soroban RPC getEvents result:
const fromRpc = decodeRpcEvent({ topics: ["pool_created", "42"], value: payload });
```

Rust:

```rust
use predifi_event_decoders::{decode_event, DecodedEvent};

let decoded = decode_event(1, "prediction_placed", &payload)?;
if let DecodedEvent::PredictionPlaced(event) = decoded {
    println!("pool {} stake {}", event.pool_id, event.amount);
}
```

## Verification

```bash
# TypeScript (no install needed; Node strips the types)
node --test sdk/event-decoders/typescript/test/*.test.ts

# Rust
cd sdk/event-decoders/rust && cargo test
```

Both suites read `fixtures/events.v1.json`, which covers:

- one canonical payload per event, asserted to round-trip unchanged;
- unknown fields being ignored;
- numeric inputs normalising to canonical decimal strings;
- `u64::MAX` and `i128::MAX` boundaries;
- missing fields, wrong JSON types, out-of-range values, unknown topics,
  non-object payloads, and unsupported schema versions.

## Changing the schema

1. Edit `schema/events.v1.json` (bump `schemaVersion` for breaking changes).
2. Run `node sdk/event-decoders/generator/generate.mjs`.
3. Add or update fixtures in `fixtures/events.v1.json`.
4. Run both test suites and `node generator/generate.mjs --check`.

CI (`.github/workflows/event-decoders.yml`) fails if the generated files are
stale or if either language disagrees with the shared fixtures.
