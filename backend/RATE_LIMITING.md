# Distributed rate limiting

PrediFi's API limits are enforced **across all backend replicas**, not per
process. Every request goes through the middleware in `src/rate_limit.rs`,
which increments a shared Redis counter before the handler runs.

## Partitioning

| Tier | Routes | Key identity | Default limit | Redis outage |
| --- | --- | --- | --- | --- |
| `Light` | `/`, `/health`, `/fees`, `/prices` | client IP | 120 req / 60 s | fail open |
| `Read` | `/pools`, `/stats`, `/leaderboard`, tags, referrals | client IP | 60 req / 60 s | fail open |
| `User` | per-wallet history, predictions, profile, notifications | `x-user-address`, then client IP | 30 req / 60 s | fail open |
| `Write` | `/indexer/*`, pool tag updates | client IP | 20 req / 60 s | **fail closed (503)** |
| `Token` | `/auth/refresh`, `/ws` handshake | client IP | 10 req / 60 s | **fail closed (503)** |
| `WebSocket` | inbound WS messages | connection | 10 msg / 10 s | **fail closed** |

The client IP is taken from the first `X-Forwarded-For` hop, then `X-Real-IP`,
then the socket peer address. Deploy behind a proxy that overwrites these
headers; never trust client-supplied values directly.

The `User` tier prefers the authenticated wallet in `x-user-address` so a user
behind a shared NAT does not consume the whole IP bucket.

## WAF baseline for public routes

All public API and WebSocket routes sit behind a reviewed WAF baseline. The
baseline is layered on top of the application rate limits above and is applied
at the edge proxy before requests reach the backend.

### Request-size limits

| Route class | Max body | Max header block | Max URL |
| --- | --- | --- | --- |
| Public API (`/`, `/health`, `/fees`, `/prices`, `/pools`, `/stats`, `/leaderboard`) | 64 KiB | 16 KiB | 2 KiB |
| Authenticated API (`/auth/*`, per-wallet routes) | 256 KiB | 16 KiB | 2 KiB |
| Write API (`/indexer/*`, pool tag updates) | 1 MiB | 16 KiB | 2 KiB |
| WebSocket handshake (`/ws`) | 8 KiB | 16 KiB | 2 KiB |
| WebSocket frames | 64 KiB per frame | — | — |

Requests exceeding a limit are rejected at the edge with `413 Payload Too
Large` (or `431 Request Header Fields Too Large` for header overflow) before
any backend work is performed. WebSocket frames over the per-frame limit close
the connection with code `1009` (message too big).

### Abuse and rate controls

- **Edge rate limiting** mirrors the tier table above per client IP so abusive
  traffic is shed before it reaches the backend or Redis.
- **Connection limits** cap concurrent connections per client IP (default 50)
  and per WebSocket connection (default 1 in-flight handshake).
- **Slowloris protection** enforces a 10 s header-read timeout and a 30 s
  idle timeout on keep-alive connections.
- **Method allow-listing** rejects unexpected verbs on public routes with
  `405 Method Not Allowed`.
- **Malformed input** (invalid JSON, oversized query strings, control
  characters in headers) is rejected with `400 Bad Request`.

### Safe exceptions

Exceptions are narrowly scoped and reviewed; they never disable the baseline
for a whole route class.

| Exception | Scope | Rationale |
| --- | --- | --- |
| Health checks from the load balancer | `/health` only, source CIDR of the LB | Must never be rate limited or size capped |
| Indexer webhook payloads | `/indexer/*`, authenticated service token | Legitimate large batch payloads up to 1 MiB |
| WebSocket resubscribe bursts | `/ws`, authenticated wallet | Allows bounded resubscribe after reconnect |

Exceptions are keyed by source identity and route, expire with the deploy
config, and are logged. Any exception that would raise a limit above the
table values requires review and must be recorded here.

### Failure handling

If the WAF/edge layer is unavailable, public read routes fail open to the
backend rate limiter; `Write`, `Token`, and `WebSocket` routes fail closed
with `503 Service Unavailable` and `Retry-After: 1`, matching the Redis outage
policy below.

## Per-action posting limits (comments and reports)

Comments and reports are governed by `src/abuse.rs` (`AbuseController`),
independently of the HTTP tier limits above. The controller runs in-process and
checks **per-wallet** and **per-network** fixed-window counters before admitting
any post. The client IP is never part of the identity.

| Action | Per-wallet default | Per-network default | Window |
| --- | --- | --- | --- |
| `PostComment` | 20 / 60 s | 500 / 60 s | configurable |
| `PostReport` | 10 / 60 s | 200 / 60 s | configurable |

Additional controls applied before admitting a post:

- **Content-size limit** — comment bodies are capped at 2 000 characters;
  report bodies at 1 000 characters. Over-size content returns
  `reason: "content_too_large"` immediately (no retry delay; the caller
  must shrink the content).
- **Duplicate fingerprint detection** — a SHA-256 fingerprint of the
  normalized content is tracked per wallet for 60 seconds. Identical
  content within that window is rejected with `reason: "duplicate_content"`.
- **Escalating moderation signal** — once a wallet has exhausted more than
  80 % of its per-wallet quota, or submits 3 or more duplicate fingerprints,
  the rejection includes `"escalate": true` to flag the submission for
  moderation review.

Rejection bodies follow the standard error envelope and include:

```json
{
  "status": "error",
  "error": {
    "code": "RATE_LIMITED",
    "message": "<reason> (retry after <N>s)",
    "retryable": true
  }
}
```

The `Retry-After` response header is always set to the same value (minimum 1).
Internal counter values, quota ceilings, Redis keys, and fingerprint state are
**never** included in the rejection body.

### Runtime configuration

| Environment variable | Default | Description |
| --- | --- | --- |
| `PREDIFI_ABUSE_QUOTA_COMMENT_PER_WINDOW` | `20` | Per-wallet comment limit |
| `PREDIFI_ABUSE_QUOTA_NETWORK_COMMENT_PER_WINDOW` | `500` | Per-network comment limit |
| `PREDIFI_ABUSE_QUOTA_REPORT_PER_WINDOW` | `10` | Per-wallet report limit |
| `PREDIFI_ABUSE_QUOTA_NETWORK_REPORT_PER_WINDOW` | `200` | Per-network report limit |
| `PREDIFI_ABUSE_QUOTA_WINDOW_SECS` | `60` | Window length (shared with other actions) |

The per-wallet quota must not exceed the per-network quota; the config
validator rejects the combination before the server starts.

## Redis key and reset semantics

```text
predifi:rate_limit:<tier>:<identity>
```

`identity` is lowercased and sanitized (namespace separators, glob wildcards,
and whitespace are removed). The counter is a fixed window:

1. `INCR` runs atomically in Lua.
2. The first increment sets `PEXPIRE` to the tier window.
3. Concurrent requests on any replica receive the same count and reset time.

The response includes:

- `X-RateLimit-Limit`: the tier burst size.
- `X-RateLimit-Remaining`: remaining requests in the window (0 when denied).
- `X-RateLimit-Reset`: seconds until the window resets.
- `Retry-After`: same value on a 429.

A denied request returns `429 Too Many Requests` with the standard error body
from `src/response.rs`.

## Redis outage policy

The shared counter is a hard dependency for write and authentication traffic.
If Redis is unavailable:

- `Light`, `Read`, `User` **fail open** and serve the request. Availability wins
  for read-only traffic during a Redis incident.
- `Write`, `Token`, `WebSocket` **fail closed** with `503 Service Unavailable`
  and `Retry-After: 1`. Writes and credential operations must not bypass the
  shared limiter.

Set `PREDIFI_REDIS_REQUIRED=true` in production to fail fast at startup instead
of serving a degraded, partially fail-closed API. The default is `false` so
local development works without Redis.

## Configuration

The limits are compiled-in constants in `src/constants.rs` (the values in the
table above). The only runtime configuration is the existing Redis connection:

```dotenv
PREDIFI_REDIS_URL=redis://localhost:6379
PREDIFI_REDIS_REQUIRED=false
```

Changing a tier limit is a code change and must be reflected in the table above
and in the constants' documentation.

## Staging failover validation

Before promoting a Redis topology change (managed failover, replica promotion,
network partition), run the staging validation below. It exercises primary
replacement and partition injection and confirms the cache, rate-limit, and
session guarantees hold without reconnect storms or data-authority changes.

### Invariants to verify

1. **Primary replacement** — after a controlled failover (e.g. `CLUSTER FAILOVER`
   or managed primary promotion), clients reconnect to the new primary within
   the configured reconnect backoff and resume serving within one window.
2. **Partition injection** — while the old primary is isolated, `Write`, `Token`,
   and `WebSocket` tiers fail closed with `503` + `Retry-After: 1`; `Light`,
   `Read`, and `User` tiers fail open and continue serving.
3. **No reconnect storm** — reconnect attempts are bounded by exponential
   backoff with jitter; replica connection counts do not spike unboundedly
   during the outage window.
4. **No data-authority change** — the promoted replica becomes the sole write
   authority; the demoted primary does not accept writes after promotion, and
   no split-brain counter divergence is observed once healed.
5. **Session and cache continuity** — session lookups and cached reads recover
   after promotion without serving stale authority data from the demoted node.

### Reproducible validation procedure

Run against a staging Redis deployment (never production):

```bash
# 1. Baseline: confirm all replicas share counters
cargo test -- --ignored distributed_rate_limit_is_shared_across_replicas_and_resets

# 2. Inject primary replacement (managed failover or CLUSTER FAILOVER on a replica)
#    and observe client reconnect logs for bounded, jittered backoff.

# 3. Inject a partition between the app and the old primary (e.g. iptables/tc)
#    and confirm the fail-open / fail-closed matrix above via the tier endpoints.

# 4. Heal the partition and confirm counters converge with no split-brain writes.
```

Record the observed reconnect counts, tier responses, and convergence time in
the pull request as validation evidence. Do not include production secrets or
deploy to a live network for routine validation.

## Tests

- `src/rate_limit.rs` unit tests cover the key format, identity extraction,
  tier limits, and fail-open/fail-closed policy.
- `src/abuse.rs` unit tests cover per-wallet burst limits, network-quota
  wallet-rotation resistance, concurrent submission safety (100 threads),
  content-size limits, duplicate detection, escalating moderation signals,
  and the rejection envelope.
- WAF baseline tests cover oversized request bodies and headers, abusive
  request patterns (bursts, slowloris, disallowed methods), allowed
  exceptions (health checks, indexer webhooks, WS resubscribe), and confirm
  existing supported behavior is unchanged for in-limit requests.
