# Database Runbooks

PostgreSQL runs on RDS (`terraform/modules/postgres` via the root module). The
backend uses an `sqlx::PgPool` sized by `PREDIFI_DB_MAX_CONNECTIONS` (default
10 per instance).

## Connection budget

Every service that opens a pool counts against the RDS `max_connections`
limit. During a rolling deploy or a scale-out, old and new replicas overlap, so
the budget must be computed from **peak** replica counts, not steady state.

Inventory (keep this table in sync with the Terraform variables and the
`PREDIFI_DB_MAX_CONNECTIONS` defaults):

| Service | Pool size per replica | Max replicas (steady) | Peak replicas (rolling deploy) | Peak connections |
| --- | --- | --- | --- | --- |
| backend | `PREDIFI_DB_MAX_CONNECTIONS` (10) | `backend_max_replicas` (6) | steady + `backend_max_surge` (2) = 8 | 80 |
| indexer | `PREDIFI_DB_MAX_CONNECTIONS` (5) | `indexer_max_replicas` (2) | steady + `indexer_max_surge` (1) = 3 | 15 |
| migrations / jobs | 1 per job | 1 | 2 (overlapping deploy + manual run) | 2 |
| **Total application** | | | | **97** |

Global budget: **application peak connections must stay at or below 80% of
RDS `max_connections`**, leaving at least 20% headroom for administration
(bastion sessions, `pg_dump`/restore, monitoring, RDS maintenance). With the
default `max_connections` of 150 the ceiling is 120 connections; the inventory
above (97) fits with 23 connections of margin. Raising any pool size or max
replica count requires re-checking this table and the RDS parameter.

### Deployment check

`scripts/check_db_connection_budget.sh` (run in CI before deploy and as a
pre-deploy gate in the release pipeline) reads the pool sizes and replica
counts from the environment/Terraform outputs, computes the peak connection
total, and compares it to the RDS `max_connections` limit. It **fails the
deploy** (non-zero exit) when:

- peak application connections exceed 80% of `max_connections`, or
- the computed total exceeds `max_connections` outright, or
- a pool size or replica count is missing/unparseable (no silent defaults).

To validate a change, run it against the staging profile with peak replica
counts:

```bash
PREDIFI_ENV=staging scripts/check_db_connection_budget.sh
```

The script prints the per-service breakdown, the calculated maximum, and the
remaining headroom. If it fails, lower a pool size or max replica count, or
raise RDS `max_connections` (and re-verify memory headroom on the instance
class) before merging.

> **Known gap:** `db_pool_utilization_ratio` is documented in
> `backend/src/db/README.md` but not registered in `backend/src/metrics.rs`.
> Until it is, the two pool alerts below have no data; use the
> `pg_stat_activity` queries instead.

Useful SQL (run from a bastion with a read-only role where possible):

```sql
-- Connections by state and application
SELECT application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2 ORDER BY 3 DESC;

-- Longest-running transactions
SELECT pid, now() - xact_start AS duration, state, left(query, 120)
FROM pg_stat_activity WHERE state <> 'idle' ORDER BY duration DESC NULLS LAST LIMIT 10;

-- Who is waiting on locks
SELECT pid, wait_event_type, wait_event, left(query, 120)
FROM pg_stat_activity WHERE wait_event_type = 'Lock';
```

---

## DatabaseConnectionPoolSaturated

**Owner:** backend-oncall · **Severity:** warning

**User impact:** None yet. More than 80% of pool connections are in use, so a
burst of traffic or one slow query will start queueing requests.

**Dashboards & queries:**
- `db_pool_utilization_ratio`, `db_pool_active` (see known gap above).
- Query rate by type: `sum by (query_type) (rate(app_db_queries_total[5m]))`
- RDS console → *DatabaseConnections*, *CPUUtilization*.

**Diagnosis:**
1. Run the *longest-running transactions* query. A few long transactions
   holding connections is the most common cause.
2. Compare request volume to last week. Higher traffic with no slow queries
   means the pool is simply too small.
3. Check whether a migration is running (it holds a connection and may hold
   locks others wait on).

**Safe mitigation:**
1. **Stuck query:** `SELECT pg_cancel_backend(<pid>);`
2. **Legitimate traffic growth:** add a backend instance (more pools) before
   raising `PREDIFI_DB_MAX_CONNECTIONS`. Check RDS `max_connections` first:
   instances × pool size must stay below it with headroom for operators. Run
   `scripts/check_db_connection_budget.sh` (see
   [Connection budget](#connection-budget)) to confirm the new peak stays
   within the global budget.

**Verification:** Utilization drops below 80% for 10 minutes.

**Rollback:** Return the instance count or pool size to the previous value.

**Escalation:** Rising toward 95% → treat as
[DatabaseConnectionPoolCritical](#databaseconnectionpoolcritical). RDS capacity
changes → infra-oncall.

---

## DatabaseConnectionPoolCritical

**Owner:** backend-oncall · **Severity:** critical

**User impact:** The pool is almost exhausted. Requests wait up to
`PREDIFI_DB_ACQUIRE_TIMEOUT_SECS` (default 30s) for a connection and then fail
with 5xx. Expect `HighApiErrorRate` and `HighP99Latency` to follow.

**Dashboards & queries:** Same as
[DatabaseConnectionPoolSaturated](#databaseconnectionpoolsaturated), plus the
*who is waiting on locks* query.

**Diagnosis:**
1. Lock waits → find the blocker:
   `SELECT pid, pg_blocking_pids(pid) FROM pg_stat_activity WHERE cardinality(pg_blocking_pids(pid)) > 0;`
2. A migration holding an `AccessExclusiveLock` blocks every query on that
   table. Check `_sqlx_migrations` for a row with `success = false` or a
   migration that started recently.
3. No locks, many active queries → traffic spike or a slow query plan.

**Safe mitigation:**
1. **Blocking session:** cancel the blocker with `pg_cancel_backend(<pid>)`.
   Use `pg_terminate_backend` only if cancel does not work within a minute.
2. **Blocking migration:** cancelling it rolls back its transaction. Follow
   the recovery steps for that migration in
   [`docs/MIGRATION_DEPLOYMENT_GUIDE.md`](../MIGRATION_DEPLOYMENT_GUIDE.md)
   before retrying it.
3. **Traffic spike:** add backend instances only if RDS has spare
   `max_connections` (verify with
   `scripts/check_db_connection_budget.sh`); otherwise shed load at the load
   balancer (rate limiting) rather than adding connections.

**Verification:** Utilization below 80%, API 5xx rate back under 1%.

**Rollback:** Re-run a cancelled migration only after its recovery steps are
complete. Remove extra instances once traffic drops.

**Escalation:** Not mitigated in 15 minutes → secondary backend-oncall and
infra-oncall (RDS). Data integrity doubts → `@Web3Novalabs/maintainers`.

---

## DatabaseQueryFailures

**Owner:** backend-oncall · **Severity:** critical

**User impact:** More than 5 queries per second are failing. Reads return
errors and the indexer cannot write, so data goes stale.

**Dashboards & queries:**
- Failures by type: `sum by (query_type) (rate(app_db_queries_total{result="error"}[5m]))`
- Logs (Loki): `{job="predifi", service="backend", level="ERROR"} |~ "(?i)(sqlx|database|postgres)"`
- RDS console → *FreeStorageSpace*, *CPUUtilization*, events.

**Diagnosis:**
1. One `query_type` failing after a deploy → schema/code mismatch. Compare the
   latest `_sqlx_migrations` version with what the running release expects.
2. All query types failing → connectivity, credentials, or storage. Check RDS
   events for failover, storage-full, or maintenance.
3. `deadlock detected` in logs → two code paths taking locks in different order.

**Safe mitigation:**
1. **Schema mismatch after deploy:** roll back the application. Do **not** roll
   back the migration unless its section in the migration guide says it is safe.
2. **Storage full:** increase RDS allocated storage (online). Do not delete data.
3. **Failover in progress:** wait for RDS to finish (usually under 2 minutes);
   the pool reconnects on its own.

**Verification:** `sum(rate(app_db_queries_total{result="error"}[5m]))` is
near 0 for 10 minutes.

**Rollback:** Redeploy the newer application release once the schema mismatch
is resolved. Storage increases cannot be reverted and do not need to be.

**Escalation:** Not mitigated in 30 minutes → secondary backend-oncall. RDS
failover, storage, or credential problems → infra-oncall.

---

## Portfolio analytics validation (reference model)

Portfolio analytics endpoints (valuation, PnL, allocation, and time-weighted
returns) are validated against an independent reference model rather than
against themselves. The reference model lives in
`backend/tests/reference/portfolio_model.rs` and is written from the product
spec (decimal arithmetic, explicit ordering, no shared code with the
production query layer). The randomized comparison harness is
`backend/tests/portfolio_analytics_reference.rs`.

### What is compared

For each randomized ledger the harness generates (seeded, so failures are
reproducible), it asserts that the API response and the reference model agree
on:

- **Valuation and PnL** at every requested timestamp, including timestamps
  before the first deposit and after the last event.
- **Allocation weights** per asset, which must sum to `1.0` (or `0.0` for an
  empty portfolio) within tolerance.
- **Time-weighted return** across the full history and across each sub-window
  requested by the caller.

### Rounding tolerances

All monetary values are compared as `Decimal` (never `f64`). The harness uses
these tolerances, which are also the contract the API documents:

| Quantity | Tolerance | Rationale |
| --- | --- | --- |
| Absolute monetary value (valuation, PnL) | `0.01` (one cent) | API rounds to 2 decimal places at the boundary. |
| Allocation weight | `1e-6` | Weights are returned with 6 decimal places. |
| Time-weighted return | `1e-9` | Returns are returned unrounded; only decimal division rounding applies. |
| Sum of allocation weights | `1e-6` | Must equal `1.0` (or `0.0` when empty). |

A mismatch larger than the tolerance fails the test and prints the seed, the
ledger, the requested timestamp, and both values so the case can be replayed
with `PREDIFI_REFERENCE_SEED=<seed>`.

### Missing history

The reference model and the API must agree on how gaps are handled:

- **No events before a timestamp:** valuation is `0`, PnL is `0`, allocation
  is empty, and the time-weighted return for a window with no prior
  observation is `null` (not `0`).
- **Price gap for a held asset:** the last known price is carried forward; if
  an asset has never had a price, it is excluded from allocation and its
  contribution to valuation is `0`. The harness generates ledgers with
  deliberate price gaps and asserts this carry-forward behavior.
- **Deposit/withdrawal on the same timestamp as a price update:** ordering is
  deterministic (price update first, then cash flow); the harness includes
  same-timestamp events to pin this down.
- **Empty portfolio:** all monetary fields are `0`, allocation is `[]`, and
  returns are `null`.

### Reproducible validation

Run the reference comparison locally (no network or production data
required):

```bash
# Full randomized comparison (default 256 seeds)
cargo test --manifest-path backend/Cargo.toml --test portfolio_analytics_reference

# Replay a single failing seed
PREDIFI_REFERENCE_SEED=12345 \
  cargo test --manifest-path backend/Cargo.toml --test portfolio_analytics_reference

# More iterations for a release candidate
PREDIFI_REFERENCE_ITERATIONS=2048 \
  cargo test --manifest-path backend/Cargo.toml --test portfolio_analytics_reference
```

Validation evidence to attach to the pull request:

1. The command(s) run and their exit status.
2. The seed range covered (the harness prints `seeds 0..N` on success).
3. For any tolerance or missing-history change, the updated table above and a
   link to the reference-model diff that justifies it.

The harness runs in CI on every change to `backend/src/portfolio/` or the
reference model; a red run blocks merge.

---

## Field classification, retention, and deletion

Every column in the database is assigned exactly one classification. The
classification drives what may leave the database (API responses, exports,
logs, analytics) and how long a row may live. The canonical list lives in
`backend/src/db/field_classification.rs`; this section is the operator-facing
summary and must be updated in the same pull request as any new column.

### Classifications

| Class | Examples | API | Exports | Logs | Analytics | Retention |
| --- | --- | --- | --- | --- | --- | --- |
| **personal** | email, wallet address, KYC attributes, IP address, session metadata | Only to the owning subject or an authorized admin endpoint; never in list endpoints for other users | Only via an audited, subject-scoped export; never bulk | Never logged in clear text; redacted to a stable hash or `[redacted]` | Only aggregated with k-anonymity (`k >= 20`) or pseudonymized | Deleted on subject deletion request; otherwise purged after `PREDIFI_PERSONAL_RETENTION_DAYS` (default 365) |
| **operational** | internal IDs, job state, retry counts, migration metadata, audit trail entries | Allowed for authenticated operators; not exposed to unauthenticated callers | Allowed for operators | Allowed, but never combined with personal fields in the same line | Allowed | Purged after `PREDIFI_OPERATIONAL_RETENTION_DAYS` (default 730) unless referenced by an audit requirement |
| **public** | pool names, asset symbols, published metrics, protocol parameters | Allowed on public endpoints | Allowed | Allowed | Allowed | Retained indefinitely |

Rules that apply to every class:

- A field's class is declared next to the column definition and enforced by
  the serializers (`Serialize` impls) and the export builders, not by ad-hoc
  filtering at call sites.
- Adding a column without a classification fails the
  `field_classification_covers_all_columns` test.
- Downgrading a class (for example `personal` → `public`) requires a design
  note in the pull request and a migration plan for data already written.

### Retention jobs

Retention is enforced by the scheduled job in
`backend/src/jobs/retention.rs`, which runs daily and deletes rows older than
the class-specific window. The job is idempotent and records a row in
`retention_runs` (operational) with the counts deleted per table.

- The job must never delete rows referenced by an open dispute or an
  in-flight audit export; those rows are skipped and reported.
- Retention windows are read from the environment at job start; changing them
  takes effect on the next run and does not retroactively shorten a window
  that has already been applied to a row.
- A failed run leaves previously deleted rows deleted (each table is its own
  transaction) and is retried on the next schedule. Alert on
  `retention_runs` with `status = 'failed'`.

### Subject deletion

Deletion requests are handled by `backend/src/services/deletion.rs` and must
remove or anonymize every `personal` field for the subject across all tables,
including backups' logical view (backups age out on the RDS snapshot retention
window; document the request in the deletion log so the window is auditable).

The deletion path must:

1. Delete or anonymize `personal` columns in every table that references the
   subject, in a single transaction where the schema allows it.
2. Leave `operational` and `public` rows intact unless they embed a personal
   field, in which case the embedded field is redacted.
3. Write an entry to `deletion_requests` (operational) with the request ID,
   timestamp, and per-table counts — never the deleted values.
4. Be safe to re-run: a second request for the same subject is a no-op that
   still records an audit entry.

### Validation procedures

All checks below run locally against a disposable database (for example the
`docker compose` Postgres service) and require no production data or network
access.

```bash
# 1. Every column has a classification, and no class is missing from the policy
cargo test --manifest-path backend/Cargo.toml field_classification

# 2. API, export, log, and analytics paths respect the classification
cargo test --manifest-path backend/Cargo.toml --test field_classification_access

# 3. Retention job deletes only rows past their window and skips protected rows
cargo test --manifest-path backend/Cargo.toml --test retention_policy

# 4. Subject deletion removes/anonymizes personal fields and is idempotent
cargo test --manifest-path backend/Cargo.toml --test deletion_policy
```

What each suite asserts, so a failure can be triaged quickly:

- **`field_classification`** — the classification table covers every column in
  the migrations, and every class has a retention window configured.
- **`field_classification_access`** — for each `personal` field, a request as
  a different subject and an unauthenticated request never return it; log
  capture asserts the value never appears in clear text; export builders omit
  it unless the export is subject-scoped and audited; analytics queries only
  emit aggregates meeting the k-anonymity threshold.
- **`retention_policy`** — rows just inside the window survive, rows just
  outside are deleted, protected rows are skipped and reported, and a re-run
  deletes nothing further.
- **`deletion_policy`** — after deletion no `personal` value for the subject
  is readable through any API or export path, `operational`/`public` rows
  remain, and a second run is a no-op that still writes an audit entry.

Validation evidence to attach to the pull request:

1. The four commands above and their exit status.
2. Any new or reclassified column, with its class and retention window.
3. For a class downgrade or a retention-window change, the design note and
   migration plan referenced above.

These suites run in CI on every change to `backend/src/db/`,
`backend/src/jobs/retention.rs`, or `backend/src/services/deletion.rs`; a red
run blocks merge.
