# Worker & Indexer Runbooks

The background worker ingests Soroban contract events, keeps pool and
prediction tables in sync with the chain, and runs follow-up jobs. Jobs retry
with backoff; a job that exhausts its retries moves to the dead-letter queue
(DLQ). See `backend/src/worker/queue.rs`.

`app_worker_queue_depth` and `app_worker_dlq_depth` are refreshed from the
listener's shared queue every poll cycle, so they are safe to alert on. The
direct freshness gauges (`app_indexer_last_indexed_ledger`,
`app_indexer_last_indexed_ledger_close_time_seconds`,
`app_indexer_projection_lag_ledgers`) measure ledger-close-to-projection lag
and drive the `indexer-freshness` SLO (see
[`docs/observability/slos.md`](../observability/slos.md)).

---

## WorkerQueueBacklog

**Owner:** backend-oncall · **Severity:** warning

**User impact:** More than 50 jobs are waiting. New pools, stakes, and
resolutions appear in the app late. The chain is still correct; only the app's
view of it is behind.

**Dashboards & queries:**
- Grafana `/d/predifi-backend-prod` → *Worker queue* panel.
- Backlog trend: `app_worker_queue_depth`
- SLO view: Grafana `/d/predifi-slo` → *Indexer freshness*.
- Worker logs (Loki): `{job="predifi", service="backend"} |~ "(?i)(worker|retry|backoff)"`

**Diagnosis:**
1. Is the backlog growing or draining? Draining after a spike needs no action.
2. Look for retry/backoff messages in the logs. The retry reason is usually an
   RPC error (rate limit, timeout) or a database error.
3. Check Soroban RPC health via `GET /api/v1/health` and the provider's status
   page. HTTP 429 from the RPC means we are being throttled.
4. Check database health: `DatabaseQueryFailures` or pool saturation slows every
   job.

**Safe mitigation:**
1. **RPC throttling or outage:** point `PREDIFI_STELLAR_RPC_URL` at the backup
   RPC provider and restart instances one at a time.
2. **Large catch-up after downtime:** lower `PREDIFI_INDEXER_MAX_BATCH_SIZE`
   (default 500) if batches are timing out, so each cycle completes.
3. **Database slow:** follow [database.md](database.md).
4. Do **not** clear the queue. Dropped jobs mean missing on-chain data.

**Verification:** `app_worker_queue_depth` falls below 50 and keeps falling.
Spot-check one recent on-chain pool: it appears in `GET /api/v1/pools/<id>`.

**Rollback:** Restore the original `PREDIFI_STELLAR_RPC_URL` /
`PREDIFI_INDEXER_MAX_BATCH_SIZE` and restart one instance at a time.

**Escalation:** Backlog still growing after one business hour, or
`IndexerFreshnessFastBurn` fires → secondary backend-oncall. Suspected contract
event format change → contract-oncall.

---

## WorkerDLQBacklog

**Owner:** backend-oncall · **Severity:** critical

**User impact:** More than 10 jobs failed permanently. The events they carried
are not reflected in the app: a pool may show the wrong total, a prediction may
be missing, or a resolution may not appear. Funds on chain are not affected.

**Dashboards & queries:**
- `app_worker_dlq_depth`
- Worker health: `GET /health` on a backend instance (the `WorkerHealth` block
  lists DLQ size and last error).
- Final-failure logs (Loki): `{job="predifi", service="backend", level="ERROR"} |~ "(?i)(dead.?letter|dlq)"`

**Diagnosis:**
1. Read the last error for the dead-lettered jobs. Are they all the same error?
2. Same error, same event type → a code bug or an event schema the backend
   does not understand (for example after a contract upgrade).
3. Mixed errors around one time → a dependency outage (RPC, database) that
   outlasted the retry budget.
4. Note the affected pool IDs so you can verify them after replay.

**Safe mitigation:**
1. **Dependency outage (now recovered):** replay the dead-lettered jobs with
   `JobQueue::requeue_from_dlq(job_id)` from an operator shell or a one-off
   binary. There is no HTTP endpoint for this yet.
2. **Code or schema bug:** do not replay — they will fail again. Ship the fix
   first, then replay.
3. If a pool's totals are wrong and replay is blocked, the reconciliation job
   (`backend/reconciliation`, `.github/workflows/reconciliation.yml`) and
   `run_full_sync` in `backend/src/worker/sync.rs` re-read state from the chain.

**Verification:** `app_worker_dlq_depth` returns to 0 (or below 10 and falling).
For each affected pool ID, `GET /api/v1/pools/<id>` matches the on-chain totals.

**Rollback:** Replay is idempotent for indexed events (writes are upserts keyed
on chain IDs). If a replayed job fails again, it returns to the DLQ — stop
replaying and escalate.

**Escalation:** Not understood within 30 minutes → secondary backend-oncall.
Any sign the contract emitted unexpected events → contract-oncall and
`@Web3Novalabs/maintainers` immediately.

---

## IndexerProjectionLag

**Owner:** backend-oncall · **Severity:** warning

**User impact:** Ledgers are closing faster than the backend projects them.
New pools, stakes, and resolutions show up late; the chain itself is correct.

**Dashboards & queries:**
- Seconds behind: `time() - max(app_indexer_last_indexed_ledger_close_time_seconds)`
- Ledgers behind: `max(app_indexer_projection_lag_ledgers)`
- Last projected ledger: `max(app_indexer_last_indexed_ledger)`
- Cause-level backlog: `app_worker_queue_depth`, `app_worker_dlq_depth`

**Diagnosis:**
1. If the close-time series disappears while the process is up, the RPC
   provider stopped returning ledger close times for the polled batches;
   `SloIndicatorDataMissing` also fires. Compare
   `app_indexer_last_indexed_ledger` against the network head to confirm the
   projection is still advancing.
2. Growing ledger lag with a stable backlog usually means RPC polling is
   slow or throttled — follow [WorkerQueueBacklog](#workerqueuebacklog).
3. Growing ledger lag with commit errors in the logs (`failed to commit event
   batch atomically`) means database degradation — follow
   [database.md](database.md) and the
   [load shedding](#indexer-load-shedding) notes below.

**Safe mitigation:** As in the underlying cause-level runbook. The freshness
gauge is never reset manually; it is written only from RPC-provided ledger
close times after a durable commit, so a restart re-baselines it automatically
on the first committed batch.

**Verification:** `time() - max(app_indexer_last_indexed_ledger_close_time_seconds)`
returns below 30 and `app_indexer_projection_lag_ledgers` trends toward zero.

**Rollback:** As in the cause-level runbook you followed.

**Escalation:** Lag still growing after one business hour, or
`IndexerFreshnessFastBurn` fires → secondary backend-oncall.

---

## Indexer load shedding

When the listener's dependencies degrade, the indexer pauses *nonessential
enrichment* before live projection integrity is threatened, and resumes it only
after a hysteresis window of clean cycles.

**What is essential (never shed):** the database projection of on-chain events,
the checkpoint/cursor write in the same transaction, and queue idempotency
bookkeeping. Shedding these would drop events, so they always run.

**What is shed (nonessential enrichment):** post-commit fan-out whose absence
is user-visible only as a short delay — WebSocket `prediction_placed`
broadcasts and Redis pool-cache invalidation. The market-cache TTL bounds
staleness if an invalidation is skipped, and clients refresh on reconnect, so
no data is lost.

**Trigger and recovery:** shedding activates after 3 consecutive degraded
cycles (an RPC fetch failure or a failed batch commit each count as one
degraded cycle, so RPC and database degradation are both covered) and lifts
after 5 consecutive fully successful cycles. The asymmetry is deliberate:
recovery requires sustained health, so a flapping dependency does not toggle
enrichment on and off.

**No event loss:** the ledger cursor only advances after the projection
transaction commits; an enrichment that was skipped is never recorded as
processed-before-projected. Replayed batches are deduplicated by canonical
event identity (see the next section), so a later pass reapplies anything that
was projected and replays any fan-out that was skipped.

**Metrics:** `app_indexer_load_shed_active` (1 while enrichment is paused),
`app_indexer_enrichment_skipped_total{kind}` (`ws_broadcast`, `cache_invalidate`).
If shedding stays active for more than 30 minutes while the lag gauges are
healthy, the thresholds are too tight for the deployment's normal jitter —
file a tuning change rather than disabling shedding.

---

## Canonical event identity

Every event the listener processes is keyed by a canonical identity derived
from chain coordinates, not from a provider-assigned opaque id:
`<network>:<ledger>:<tx_hash>:<operation_index>:<event_index>`. Transaction
hashes are normalized (leading `0x` stripped, lowercased) before hashing into
the key, so two providers that format the hash differently still produce the
same identity, and providers that return the same batch in a different order
project exactly once. Duplicated deliveries of the same event — within a batch
or across restarts — collapse to a single projection.

If a provider omits the transaction/operation/event-position coordinates for
an event, the listener falls back to a `provider:`-prefixed key built from that
provider's event id and network. The fallback is namespaced so it can never
collide with a canonical key, and the event is logged with
`event_identity=fallback`; sustained fallbacks mean the provider response shape
changed and should be treated as a schema-drift bug, not ignored.

---

## Abuse quotas (market creation & wallet actions)

Per-wallet and per-network quotas protect backend capacity from automated
market spam, account cycling, and repeated expensive wallet-triggering
requests. Quotas are keyed on the authenticated wallet, **not** on client IP:
shared IPs (NAT, mobile carriers, corporate proxies) are never treated as a
single identity, so legitimate multi-wallet users behind one IP are unaffected.

**Tuning knobs (environment):**
- `PREDIFI_ABUSE_WALLET_QUOTA_<ACTION>` — per-wallet limit per window for
  `MARKET_CREATE`, `WALLET_SIGN`, `WALLET_SUBMIT` (e.g. `10/1h`).
- `PREDIFI_ABUSE_NETWORK_QUOTA_<NETWORK>` — aggregate per-network ceiling
  across all wallets (e.g. `testnet: 500/1m`, `mainnet: 200/1m`).
- `PREDIFI_ABUSE_MIN_VALIDATION_COST` — minimum validation cost (in stroops)
  a request must justify before it is admitted; cheap, low-value requests are
  rejected early so expensive validation is not spent on spam.
- `PREDIFI_ABUSE_WINDOW_SECS` — sliding-window length for quota accounting.

**Rejection behavior:** over-quota requests return HTTP `429` with a
transparent body (`error: "quota_exceeded"`, `scope: "wallet" | "network"`,
`retry_after_secs`, and the published limit). Rejections are counted, never
silently dropped, and never consume validation budget.

**Metrics:** `app_abuse_rejections_total{scope,action,network}`,
`app_abuse_quota_utilization{scope,action,network}` (0–1),
`app_abuse_validation_cost_rejected_total`. Alert when network-scope
utilization stays above 0.8 for 10 minutes (raise the network ceiling or
investigate a spam source) or when wallet-scope rejections spike for many
distinct wallets (likely a client bug or a coordinated campaign).

**Validation:** run the backend abuse simulation
(`backend/tests/abuse_simulation`) to confirm bounded resource use, and
confirm legitimate multi-wallet users stay within the published limits before
tightening any quota.

---

## RPC provider quotas & failover

The worker and transaction-preparation paths share a per-network RPC budget so
public rate limits or a provider outage cannot stall indexing or user
transaction preparation.

**Policy:**
- **Per-network request budgets:** `PREDIFI_RPC_BUDGET_<NETWORK>` (requests
  per window) split across priority classes.
- **Priority classes:** `INDEXER` (background ingestion), `TX_PREP` (user
  transaction preparation), `CRITICAL` (health/reconciliation). Under
  pressure, `INDEXER` is shed first; `TX_PREP` and `CRITICAL` are preserved.
- **Provider health:** each provider is probed; unhealthy providers are
  removed from rotation until they recover.
- **Fallback ordering:** `PREDIFI_RPC_FALLBACK_ORDER_<NETWORK>` (comma-separated
  provider list). Requests fail over in order, with bounded retries and
  jittered backoff; retries never re-submit a transaction that may already
  have been accepted (submission is idempotent and keyed on the transaction
  hash), so there are no duplicate submissions.
- **Provider disagreement:** when providers return conflicting ledger/state,
  the request is retried against the next provider; if disagreement persists,
  the worker pauses that stream and raises an alert rather than writing
  ambiguous data.

**Metrics:** `app_rpc_requests_total{network,provider,priority,outcome}`,
`app_rpc_budget_utilization{network,priority}`,
`app_rpc_provider_health{network,provider}` (1 healthy / 0 unhealthy),
`app_rpc_failovers_total{network,provider}`, and
`app_rpc_disagreements_total{network}`. Review these on the operator
dashboard; raise a network budget only after confirming provider headroom,
and reorder fallbacks when a provider's health flaps.

**Validation:** run the RPC worker fault-injection tests
(`backend/tests/rpc_fault_injection`) — simulated throttling and provider
outage must produce bounded retries and no duplicate transaction submission.
