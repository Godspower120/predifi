# Indexer Finality Policy (#434)

## Purpose
Define when a Stellar/Soroban event is safe to project into the indexer database.

## Policy
- `PREDIFI_INDEXER_FINALITY_LAG_LEDGERS` (default `1`) controls confirmation lag.
- An event/ledger is **Safe** when `event_ledger <= network_head_ledger - confirmation_lag_ledgers`.
- Ledgers inside the window are **Pending** and are not projected; the durable checkpoint does not advance past the safe boundary.
- `0` is allowed for local development only; production should keep a non-zero lag.

## Behavior
- The listener fetches events from RPC, partitions them into Safe vs Pending by the policy, and commits only Safe events.
- Pending events are deferred and re-fetched on later polls once they age past the lag window.
- Checkpoint advancement is capped at `safe_head + 1`, so pending/reorg-prone ledgers cannot be marked indexed.

## Operator Notes
- Increase lag if you observe provider head wobble or reorg-related mismatches.
- Decrease lag only with explicit risk acceptance; lower lag reduces freshness delay but increases reorg exposure.
- Metrics to watch: `app_indexer_last_indexed_ledger`, `app_indexer_projection_lag_ledgers`, `app_indexer_last_indexed_ledger_close_time_seconds`.

## Verification
- Unit tests: `cargo test indexer_policy --lib` (or `cargo test --lib` when toolchain is available).
- Manual: set `PREDIFI_INDEXER_FINALITY_LAG_LEDGERS=2`, confirm logs show `deferring events inside finality window` and checkpoint stays behind head by 2 ledgers.
