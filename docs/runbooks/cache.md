# Cache Runbooks

Redis (ElastiCache, `terraform/modules/redis`) backs response caching, rate
limiting, and sessions. With `PREDIFI_REDIS_REQUIRED=false` (the default) the
backend keeps serving when Redis is unavailable, with every read going to
Postgres.

---

## HighRedisErrors

**Owner:** infra-oncall · **Severity:** warning

**User impact:** Usually none at first. Cache misses push read load to Postgres,
so latency rises. Rate limiting may fail open or closed depending on the route.

**Dashboards & queries:**
- Errors by operation: `sum by (operation) (rate(app_redis_operations_total{result="error"}[5m]))`
- Cache hit rate: `sum by (cache_name, outcome) (rate(app_redis_cache_lookups_total[5m]))`
- ElastiCache console → *CPUUtilization*, *CurrConnections*, *Evictions*,
  *DatabaseMemoryUsagePercentage*.

**Diagnosis:**
1. Check ElastiCache events for failover or maintenance.
2. Memory near 100% with evictions → keys are being dropped; errors are likely
   `OOM command not allowed`.
3. Connection count at the limit → a connection leak or too many instances.
4. Check whether the errors are from one backend instance only (network
   problem on that host).

**Safe mitigation:**
1. **Failover:** wait for it to finish; clients reconnect automatically.
2. **Memory full:** scale the node type up, or flush only known-safe caches
   (price cache keys). Never `FLUSHALL` — it also drops sessions and rate-limit
   counters.
3. **One bad instance:** remove it from the target group and let the ASG
   replace it.
4. Watch Postgres while Redis is degraded; follow
   [database.md](database.md#databaseconnectionpoolsaturated) if the pool fills.

**Verification:** Redis error rate under 10/s for 10 minutes and cache hit rate
back to its normal level.

**Rollback:** Scale the node type back down after the incident if the larger
size is not needed.

**Escalation:** Not resolved in one business hour, or `HighP99Latency` /
`HighApiErrorRate` starts firing → secondary infra-oncall and backend-oncall.

---

## Corrupted or Partial Cache State

**Owner:** backend-oncall · **Severity:** warning

**User impact:** None expected. Corrupted, truncated, or version-mismatched
entries are treated as cache misses and served from Postgres. If Redis is
unreachable or `PREDIFI_REDIS_REQUIRED=true`, the affected endpoint returns an
explicit unavailability error instead of serving stale or partial data.

**Contract:**
- Every cached value is stored with a schema/version marker. A value whose
  marker is missing, unknown, or older than the current version is discarded
  and recomputed from the authoritative store (Postgres).
- Truncated or unparseable payloads (bad JSON, wrong field types, missing
  required fields) are treated as misses; the bad key is deleted on read.
- Cached data is **never** an authorization source. Permissions, ownership,
  and entitlement checks always read from Postgres (or the session store for
  authentication only). A cache hit can only skip recomputation of a
  response body, never a permission decision.
- When Redis is unavailable and `PREDIFI_REDIS_REQUIRED=false`, reads fall
  through to Postgres. When `PREDIFI_REDIS_REQUIRED=true`, the request fails
  with an explicit unavailability response rather than silently degrading.

**Diagnosis:**
1. Look for `app_redis_cache_lookups_total{outcome="corrupt"}` or
   `outcome="version_mismatch"` spikes — these indicate a bad deploy or a
   partial write, not a Redis outage.
2. Check whether a recent deploy changed a cached payload shape without
   bumping the cache version.
3. Confirm Postgres is healthy; corruption recovery increases read load.

**Safe mitigation:**
1. **Version mismatch after deploy:** bump the cache version constant so old
   entries are ignored; no manual flush is required.
2. **Corrupted entries:** delete only the affected key prefix (e.g. price
   cache keys). Never `FLUSHALL` — it also drops sessions and rate-limit
   counters.
3. **Persistent corruption:** treat as a Redis node problem and follow
   *HighRedisErrors* above.

**Verification:** `outcome="corrupt"` and `outcome="version_mismatch"` rates
return to zero for 10 minutes and cache hit rate returns to its normal level.

**Rollback:** Revert the deploy that introduced the incompatible payload shape
and bump the cache version forward.

**Escalation:** Not resolved in one business hour, or any authorization
regression is suspected → security-oncall and backend-oncall.

### Validation evidence (Redis integration tests)

The cache recovery and multi-dependency chaos tests run against a local Redis
and Postgres (no live network). Reproduce with:

```bash
# Start local dependencies
docker compose up -d redis postgres

# Cache corruption / version-mismatch recovery tests
pytest tests/integration/test_cache_recovery.py -v

# Multi-dependency outage chaos tests (RPC, Redis, DB, notifications)
pytest tests/integration/test_chaos_outages.py -v
```

Evidence to attach to the pull request:
- The full pytest output showing the corruption, version-mismatch, and
  outage-combination cases passing.
- Confirmation that no test asserts cached data as an authorization source
  (authorization checks are asserted against Postgres).
- Observed deadlines and bounded resource use (connection counts, request
  timeouts) from the chaos tests.
