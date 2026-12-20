# Bounded API boundary fuzzing

The fuzzer exercises the HTTP boundary that a client controls: request bodies,
query strings, path IDs, headers and metadata. It generates malformed input from
the published OpenAPI document, sends it to a running deployment, and checks the
response for behaviour that should never happen.

The harness is [`scripts/fuzz-api-boundaries.mjs`](../scripts/fuzz-api-boundaries.mjs).
It has no third-party dependencies and uses Node's built-in `fetch`.

## What it checks

| Invariant | Failure kind | Why it matters |
|---|---|---|
| Malformed input never causes an unhandled panic | `panic_or_unhandled_error` | A panic can drop a connection, leak a stack trace, or take down a worker. A 5xx with no error envelope is the observable symptom. |
| Malformed input never returns an unexpected 5xx | `unexpected_server_error` | A malformed request is a client error. A 500/502/504 means the handler misclassified it or a dependency was invoked with invalid input. |
| Every 4xx/5xx uses the standard error envelope | `inconsistent_error_envelope` | Generated clients parse `status`, `error.code`, `error.message`, `error.request_id` and `error.retryable`. A different shape breaks error handling. |
| A response stays inside the byte budget | `response_too_large` | Large reflected input or an unbounded allocation is an easy denial of service. |
| A response stays inside the duration budget | `response_too_slow` | A slow malformed request can exhaust worker capacity. |
| A request completes inside the timeout | `request_timeout` | The request hung or the deployment is saturated. |
| The request can be sent at all | `request_failed` | A client-side failure; usually a malformed header or a dead deployment. |

Expected dependency-unavailable responses are not counted as panics. When the
API runs without a database or Redis, `503` with one of the codes below is
allowed by default:

- `DATABASE_UNAVAILABLE`
- `TOKEN_STORE_UNAVAILABLE`
- `SERVICE_UNAVAILABLE`
- `REQUEST_DEADLINE_EXCEEDED`
- `UPSTREAM_UNAVAILABLE`
- `UPSTREAM_TIMEOUT`

Pass `--no-allow-service-unavailable` to treat every 5xx as a violation when
the deployment has all dependencies available.

## What is generated

The generator reads `backend/openapi.json` and creates cases for every
operation:

- **Path IDs** — empty, whitespace, negative, float, huge, overflowing,
  unicode, NUL (`%00`), path traversal, SQL-looking, oversized, array-like,
  object-like, boolean-like, null-like, long digit strings and random values.
- **Query strings** — the same malformed values for every documented query
  parameter, plus unknown parameters, empty parameter names, repeated
  parameters, array syntax (`param[]=`), missing required parameters and
  oversized values.
- **Request bodies** — empty and truncated JSON, `null`, scalars, arrays,
  `__proto__` payloads, duplicate keys, deeply nested objects, oversized
  strings and arrays, wrong types for documented properties, missing required
  properties, extra properties, a wrong container type, a wrong or missing
  `Content-Type`, and an omitted optional body.
- **Metadata** — empty, whitespace, oversized, SQL-looking, comma-separated and
  unicode `Idempotency-Key` values on mutations.
- **Headers** — unsupported `Accept`, malformed `Accept` quality values, and a
  `Content-Type` sent without a body.

The generator is bounded by the limits below. It is seeded, so a run can be
reproduced exactly.

## Bounds

| Limit | Default | CLI flag |
|---|---|---|
| Total cases | 400 | `--max-cases` |
| Cases per operation | 10 | `--max-cases-per-target` |
| Generated value length | 2048 bytes | `--max-value-length` |
| Nesting depth | 8 | (constant) |
| Array length | 16 | (constant) |
| Per-request timeout | 5000 ms | `--timeout-ms` |
| Response size budget | 1 MiB | `--max-response-bytes` |
| Response duration budget | 5000 ms | `--max-duration-ms` |

## Usage

```bash
# Offline: check that generation is bounded, unique and deterministic.
node scripts/fuzz-api-boundaries.mjs --self-test

# Inspect the generated cases without sending anything.
node scripts/fuzz-api-boundaries.mjs --dry-run --out cases.json

# Run against a local or staging deployment.
node scripts/fuzz-api-boundaries.mjs \
  --base-url http://localhost:8080 \
  --seed 42 \
  --out fuzz-report.json
```

The CLI exits `0` when there are no violations, `1` when a violation is found,
and `2` for usage or I/O errors. The JSON report is written to `--out` or
stdout.

## Reading the report

```json
{
  "schema_version": 1,
  "format": "predifi-api-fuzz-report",
  "seed": 42,
  "base_url": "http://localhost:8080",
  "limits": { "maxCases": 400, "maxCasesPerTarget": 10, "maxValueLength": 2048 },
  "summary": {
    "cases": 346,
    "violations": 1,
    "by_kind": { "panic_or_unhandled_error": 1 },
    "statuses": { "200": 20, "400": 300, "404": 25, "500": 1 }
  },
  "violations": [
    {
      "case_id": "POST /api/v1/pools body raw:truncated-object",
      "mutation": { "kind": "raw_truncated-object", "location": "body" },
      "status": 500,
      "duration_ms": 3,
      "response_bytes": 0,
      "kind": "panic_or_unhandled_error",
      "detail": "HTTP 500 without the standard error envelope: body is not a JSON object"
    }
  ]
}
```

Each violation names the case, the mutation, the HTTP status and the failed
invariant. The case id and seed are enough to reproduce it.

## Reproducing a failure

```bash
node scripts/fuzz-api-boundaries.mjs \
  --base-url http://localhost:8080 \
  --seed 42 \
  --dry-run --out cases.json
```

Find the `case_id` in `cases.json` and replay it with `curl`:

```bash
curl -i -X POST http://localhost:8080/api/v1/pools \
  -H 'content-type: application/json' \
  --data '{'
```

The `mutation` object records which input was changed, so the same case can be
turned into a focused regression test.

## CI

The `API contract tools` job in `.github/workflows/backend.yml` runs the unit
tests and the offline `--self-test` on every backend change. Live fuzzing needs
a running deployment, so it is a manual step:

```bash
node scripts/fuzz-api-boundaries.mjs --base-url "$API_FUZZ_BASE_URL" --out fuzz-report.json
```

Do not add a live run to a pull request job. A fork could point it at an
arbitrary URL.

## Safety

- **Never point the fuzzer at production.** Use a local or staging deployment
  with disposable data.
- The harness only sends malformed requests; it does not need credentials.
- Every run is bounded by case count, value size, nesting depth and timeouts.
- The fuzzer does not retry a request, so it cannot amplify load.
- Do not commit a report that contains a real deployment URL or request id.

## Tests

`tests/fuzz-api-boundaries.test.mjs` covers target extraction, bounded and
deterministic generation, seed variation, malformed-input family coverage, URL
construction, error-envelope validation, panic/allocation/timeout detection,
the injected transport, and the CLI self-test and dry-run modes.
