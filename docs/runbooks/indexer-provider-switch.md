# Indexer RPC Provider Switching (#442)

## Purpose
Define and validate safe continuity when switching Soroban RPC providers. The
indexer must never advance its durable checkpoint past a point where the new
provider cannot guarantee the same event projection continuity.

## Policy (ProviderSwitchPlan)
A switch is **valid** only when all of the following hold:
- The candidate provider is different from the currently active provider.
- The candidate provider's head ledger is not behind the durable checkpoint
  (no regression).
- The next ledger to project is exactly `last_indexed_ledger + 1` (contiguous
  forward progress). Gaps or regressions are rejected.
- Identity dedupe (see #443) ensures that re-querying at the same ledger is
  safe even if the provider changes mid-window.

If any condition fails, the switch is rejected and the indexer continues
with the current provider. The operator must investigate and resolve the
underlying issue (e.g., provider health, network partition, or indexer bug)
before retrying.

## Environment
- `PREDIFI_RPC_PROVIDER_FALLBACK_ORDER` – comma-separated list of RPC URLs
  tried in order (default: use `stellar_rpc_url` only).
- `PREDIFI_RPC_PROVIDER_UNHEALTHY_THRESHOLD` – consecutive failures before a
  provider is marked unhealthy (default: `3`).
- `PREDIFI_RPC_PROVIDER_HEALTHY_THRESHOLD` – consecutive successes to mark
  an unhealthy provider healthy again (default: `2`).

## Switch Workflow
1. Detect provider degradation via `rpc_provider_health_transitions_total` and
   `rpc_provider_disagreements_total` metrics.
2. If the active provider exceeds the unhealthy threshold, attempt a failover
   to the next URL in the fallback order.
3. Before committing the switch, construct a `ProviderSwitchPlan` with:
   - `from_provider` = current provider URL
   - `to_provider` = candidate provider URL
   - `last_indexed_ledger` = current durable checkpoint
   - `candidate_next_ledger` = checkpoint + 1 (the next ledger to project)
   - `candidate_head_ledger` = latest ledger from the candidate's `getEvents`
4. Validate via `ProviderSwitchPlan::validate()`.
   - On `Ok(())` → apply the switch, update metrics (`indexer_provider_switch_total`
     with outcome="success"), and resume indexing.
   - On `Err(e)` → log the rejection reason (`e` Display), keep the current
     provider, increment failure counters, and do **not** advance the checkpoint.
5. After a successful switch, record a `rpc_provider_health_transitions_total`
   with label `outcome="success"` and reset the consecutive-failure counter.

## Operator Actions
- Monitor `app_indexer_provider_switch_total` via Prometheus; a high rate of
  rejections (`outcome="ledger_gap"`, `"ledger_regression"`, or
  `"head_behind_checkpoint"`) indicates unstable providers or misconfigured
  fallback order.
- If a switch is rejected, verify the candidate provider health manually
  (e.g., `curl <url>/health`) and adjust `PREDIFI_RPC_PROVIDER_FALLBACK_ORDER`
  or the unhealthy/healthy thresholds.
- Never set `PREDIFI_RPC_PROVIDER_UNHEALTHY_THRESHOLD` to `0` in production;
  this would trigger switches on every RPC latency spike.

## Verification
- Unit tests: `cargo test indexer_policy --lib` (tests for
  `ProviderSwitchPlan::validate` already exist in `indexer_policy.rs`).
- Integration: spin up two RPC nodes at different ledger heights, attempt a
  switch, and verify the validator rejects when expected and accepts on
  contiguous progress.
- Grafana: alert on `app_indexer_provider_switch_total{outcome="ledger_gap"}`
  or `...{outcome="head_behind_checkpoint"}` exceeding a low threshold (e.g.
  5 per hour) as an indicator of provider instability.

## Integration Points
The `indexer_policy::ProviderSwitchPlan` and `::validate()` are the core
types. The listener / server can construct plans from config/metrics and call
`validate()` before committing to a new provider. The actual provider
switch (updating the RPC URL in-flight) is out of scope for this module but
relies on this validation to avoid data loss or projection inconsistency.
