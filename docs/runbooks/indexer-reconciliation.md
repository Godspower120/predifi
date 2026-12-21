# Indexer Reconciliation Dashboard (#441)

## Purpose
Provide an operator-facing snapshot of projection consistency between the
chain (RPC) and the indexed database. This surface is used for health
checking, alerting, and capacity planning.

## Data Surface
The `ReconciliationDashboard` struct exposes:
- `provider` – RPC endpoint / network identity
- `source_ledger_head` – latest ledger from the RPC `getEvents` response
- `last_indexed_ledger` – last ledger durably projected to the DB
- `checkpoint_ledger` – last committed checkpoint (cursor)
- `throughput_ledgers_per_sec` / `throughput_events_per_sec` – projection
  rates over the most recent poll window
- `decode_error_count` / `db_error_count` / `rpc_error_count` – error tallies
- `sampled_mismatches` – a small vector of field-level mismatches (pool_id,
  outcome, etc.) between chain and DB, for root-cause investigation

## Policy
- Mismatches are **sampled**, not exhaustive. The sampling window and count
  are configurable via runtime thresholds (see `ReconciliationThresholds` in
  code).
- The dashboard is a **read-only** endpoint; it does not modify state or
  trigger reprojection.
- `decode_error_count` correlates with the `indexer_decode_error_total`
  Prometheus counter (quarantine, #440).
- `sampled_mismatches` size is bounded by the `max_mismatches` threshold;
  excessive mismatches indicate a systemic issue (provider change, schema
  drift, etc.).

## Operator Actions
1. Review `sampled_mismatches` to identify the affected pools/fields.
2. Cross-reference with the runbook at `docs/runbooks/indexer-reconciliation.md`.
3. If mismatches cluster by pool, investigate recent provider changes or
   contract upgrades.
4. If `throughput_ledgers_per_sec` falls below the minimum, check RPC
   connectivity and load-shedding state (`indexer_load_shed_active` gauge).
5. Escalate if `decode_error_count` rises sharply — this may indicate a
   decoder version mismatch or RPC provider degradation.

## Verification
- Unit tests: `cargo test indexer_reconciliation --lib` (or `cargo test --lib`).
- Manual: poll the dashboard endpoint (or inspect the struct in tests),
  verify lag/throughput/mismatch counts are populated and evaluate()
  correctly flags or clears breaches.
- Grafana: expose `app_indexer_reconciliation_mismatch_total` as a counter;
  alert when it increments faster than the configured `max_mismatches` window.

## Integration
The dashboard struct is exported from `crate::indexer_reconciliation` and can
be populated by the listener after each batch (compare `result.latest_ledger`
against the cursor, record mismatches from pool outcomes, etc.). The
`ReconciliationStatus::evaluate()` method provides a simple healthy/unhealthy
check for readiness/liveness extensions.
