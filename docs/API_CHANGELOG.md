# Machine-readable API changelog

The API changelog turns the difference between two OpenAPI documents into a
deterministic JSON document. Every route, field, validation and error change is
classified as `compatible` or `breaking` using the rules in
[API_VERSIONING_POLICY.md](./API_VERSIONING_POLICY.md), and every change links
to a migration guide.

The generator is [`scripts/generate-api-changelog.mjs`](../scripts/generate-api-changelog.mjs).
It has no third-party dependencies and is safe to run offline.

## Why it exists

`backend/openapi.json` is the source of truth for generated clients. A diff of
the raw JSON is hard to review: object key order changes, `$ref`s hide the real
field shape, and a removed error code looks the same as a changed description.
The changelog normalises the diff so a reviewer can answer three questions
quickly:

1. Which routes, fields, parameters and error codes changed?
2. Is each change backward compatible inside `/api/v1`?
3. What should a client do about a breaking change?

## Usage

```bash
# Compare the previous release with the current spec.
node scripts/generate-api-changelog.mjs \
  --from previous-openapi.json \
  --to backend/openapi.json \
  --out api-changelog.json

# Read the baseline straight out of git.
node scripts/generate-api-changelog.mjs \
  --from-ref origin/main \
  --to backend/openapi.json

# CI: fail if a committed changelog is stale.
node scripts/generate-api-changelog.mjs \
  --from baseline.json \
  --check api-changelog.json
```

`--from-ref <ref>` reads `backend/openapi.json` from that git ref. Use
`--out -` or omit `--out` to write to stdout. The CLI exits `1` when
`--check` finds a stale artifact and `2` for usage or I/O errors.

## Output shape

```json
{
  "schema_version": 1,
  "format": "predifi-api-changelog",
  "from": { "title": "PrediFi API", "version": "1.0.0", "openapi": "3.1.0" },
  "to": { "title": "PrediFi API", "version": "1.0.0", "openapi": "3.1.0" },
  "summary": {
    "total": 1,
    "breaking": 1,
    "compatible": 0,
    "by_kind": { "operation_removed": 1 }
  },
  "changes": [
    {
      "id": "route:GET:/api/v1/legacy:operation_removed",
      "kind": "operation_removed",
      "severity": "breaking",
      "category": "route",
      "path": "/api/v1/legacy",
      "method": "GET",
      "location": "operation",
      "before": { "operationId": "legacy" },
      "after": null,
      "migration": {
        "guide_id": "remove-or-rename",
        "url": "docs/API_CHANGELOG.md#remove-or-rename",
        "summary": "Removing or renaming ..."
      }
    }
  ]
}
```

Field-level changes carry the component name and the affected operations:

```json
{
  "id": "field:CreatePoolRequest:properties.amount:type_changed",
  "kind": "type_changed",
  "severity": "breaking",
  "category": "field",
  "component": "CreatePoolRequest",
  "field": "properties.amount",
  "affected_operations": [{ "method": "POST", "path": "/api/v1/pools" }],
  "before": "integer",
  "after": "string",
  "migration": { "guide_id": "type-or-meaning-change", "url": "docs/API_CHANGELOG.md#type-or-meaning-change", "summary": "..." }
}
```

Changes are sorted by category, component or route, method, location, field,
kind and value. Object keys are sorted recursively. There is no timestamp, so
regenerating the same pair of specs always produces byte-for-byte identical
output.

## Severity rules

`compatible` changes may ship inside the current version. `breaking` changes
need a new version, or a deprecation of the affected operation with the notice
required by [API_VERSIONING_POLICY.md](./API_VERSIONING_POLICY.md).

| Change | Severity |
|---|---|
| Add a route, optional parameter, optional request field, response field or error code | compatible |
| Add an enum value | compatible |
| Relax validation or remove a `required` marker | compatible |
| Deprecate an operation or parameter | compatible |
| Remove or rename a route, parameter, request body, response, field, schema or error code | breaking |
| Change a field type, format or schema composition | breaking |
| Make a request field or parameter required | breaking |
| Tighten request validation (lower a maximum, raise a minimum, add a pattern, add `additionalProperties: false`) | breaking |
| Change an operation id or security requirement | breaking |
| Change `info.version` | breaking (metadata) |

Response-only schemas are treated as `response` direction: adding a field or
tightening validation on a response schema is `compatible`, because existing
clients already tolerate the old response and do not send response data back.
A schema used in both a request and a response is treated as `request`, the
stricter direction.

## Migration guides

Every change has a `migration` object with a stable `guide_id`, a relative
`url` and a short `summary`. The URL points at the matching section below.

### New capability

Additive changes are backward compatible and may ship inside the current
version. No client change is required. Generated clients should be regenerated
to pick up new optional fields, but existing clients keep working. See the
compatibility rules in [API_VERSIONING_POLICY.md](./API_VERSIONING_POLICY.md#compatibility-rules).

### Remove or rename

Removing or renaming a route, field, parameter or error code is breaking. Ship
it in a new API version, or deprecate the operation first:

1. Add the operation to `DEPRECATED_ROUTES` in `backend/src/api_versioning.rs`
   with `deprecated_at`, `sunset_at` and the replacement.
2. Mark the operation `deprecated` in `#[utoipa::path]` and regenerate
   `backend/openapi.json`.
3. Keep the old operation working until the sunset date.
4. Tell known integrators and add a release-notes entry.

See [API_VERSIONING_POLICY.md](./API_VERSIONING_POLICY.md#compatibility-rules).

### Type or meaning change

Changing a type, format, units, or schema composition is breaking. Generated
clients and hand-written parsers expect the old shape, and a silent unit change
can produce wrong balances. Introduce the new shape as an additive field in the
current version, or ship it in a new version. See
[API_VERSIONING_POLICY.md](./API_VERSIONING_POLICY.md#compatibility-rules).

### Required field

Making a request field or parameter required is breaking: clients that omitted
it before now fail validation. Keep the field optional in the current version
and reject it at the handler level only when the request opts into the stricter
behaviour, or ship the change in a new version.

### Validation tightened

Tightening validation or lowering a documented limit is breaking: inputs that
used to be accepted may now be rejected. Examples are a lower `maximum`, a
higher `minimum`, a new `pattern`, a shorter `maxLength`, or
`additionalProperties: false`. Relax the old limit over a deprecation window, or
ship the change in a new version.

### Deprecation

A deprecation is backward compatible but clients should migrate before the
sunset date. Add the `Deprecation`, `Sunset` and `Link` headers through
`backend/src/api_versioning.rs`, update the version table, and add a release
note. See [API_VERSIONING_POLICY.md](./API_VERSIONING_POLICY.md).

## CI integration

The `API contract tools` job in `.github/workflows/backend.yml` runs the unit
tests, generates a changelog against the pull request's base branch, and
uploads the JSON as a build artifact. Reviewers can read the artifact without
regenerating anything locally.

To make a changelog a committed artifact, generate it with `--out` and add a
`--check` step. The generator is deterministic, so the check is stable.

## Tests

`tests/generate-api-changelog.test.mjs` covers added and removed routes,
request and response field changes, required-field changes, type changes,
enum additions and removals, tightened validation, error response and error
code changes, affected-operation attribution, migration links, determinism
under key reordering, and the `--check` exit codes.
