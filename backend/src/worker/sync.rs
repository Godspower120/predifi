//! Contract-DB state sync worker (#562).
//!
//! Iterates all known pool IDs in the database, queries the Soroban contract
//! for the current on-chain `total_stake`, and fixes any discrepancies so the
//! DB always reflects contract state — even after the event listener missed
//! ledgers due to downtime.
//!
//! # Usage
//! Call [`run_full_sync`] from the main server or as a standalone task:
//! ```rust,ignore
//! sync::run_full_sync(&db, &config).await?;
//! ```

use sqlx::PgPool;
use tracing::{error, info, instrument, warn};

use crate::config::Config;
use crate::rpc_resilience::{ResilientRpcClient, RpcError};

/// Result of a single pool sync operation.
#[derive(Debug)]
pub struct PoolSyncResult {
    /// On-chain pool identifier.
    pub pool_id: i64,
    /// `total_stake` value read from the database before the sync.
    pub db_stake: i64,
    /// `total_stake` value returned by the Soroban contract.
    pub contract_stake: i64,
    /// `true` if the database row was updated to match the contract.
    pub fixed: bool,
}

/// Canonical, position-independent identity for a market outcome (#409).
///
/// Outcome identity is derived from the pool ID and a stable semantic key
/// (e.g. `"yes"` / `"no"` or a hashed label) rather than the outcome's index in
/// the on-chain vector, so reordering or inserting outcomes never silently
/// re-points existing stakes, claims, or events at a different outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeIdentity {
    /// On-chain pool identifier.
    pub pool_id: i64,
    /// Stable semantic key for the outcome.
    pub outcome_key: String,
    /// Canonical `outcome_id` derived from `(pool_id, outcome_key)`.
    pub outcome_id: String,
}

/// Claim deadline and residual-fund disposition state for a pool (#410).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimDeadlineState {
    /// Unix timestamp (seconds) after which claims are no longer accepted.
    pub claim_deadline: i64,
    /// Additional seconds granted by an approved outage extension.
    pub outage_extension_secs: i64,
    /// `true` once residual unclaimed funds have been swept per governance.
    pub residual_swept: bool,
}

impl ClaimDeadlineState {
    /// Effective deadline including any approved outage extension.
    pub fn effective_deadline(&self) -> i64 {
        self.claim_deadline.saturating_add(self.outage_extension_secs)
    }
}

/// Compensation state recorded for an emergency cancellation (#414).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmergencyCancellationState {
    /// `true` if the pool was emergency-cancelled on-chain.
    pub cancelled: bool,
    /// Total amount refunded to participants.
    pub refunded_total: i64,
    /// Total fees retained/returned per cancellation policy.
    pub fee_total: i64,
    /// Total referral compensation paid out.
    pub referral_total: i64,
}

impl EmergencyCancellationState {
    /// Conservation check: refunds + fees + referrals must equal the escrowed
    /// total that was cancelled. Returns `true` when the invariant holds.
    pub fn conserves(&self, escrowed_total: i64) -> bool {
        self.refunded_total
            .saturating_add(self.fee_total)
            .saturating_add(self.referral_total)
            == escrowed_total
    }
}

/// Snapshot of the contract-side reconciliation state for a single pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolContractState {
    /// Summed on-chain stake across all outcomes.
    pub total_stake: i64,
    /// Canonical outcome identities reported by the contract.
    pub outcomes: Vec<OutcomeIdentity>,
    /// Claim deadline / residual sweep state.
    pub claim_deadline: ClaimDeadlineState,
    /// Emergency cancellation compensation state.
    pub emergency: EmergencyCancellationState,
}

/// Derive the canonical `outcome_id` for a `(pool_id, outcome_key)` pair.
///
/// The encoding is deterministic and position-independent: the pool ID and the
/// trimmed, lower-cased semantic key are joined with a `:` separator. This is
/// the single source of truth used by both the contract event decoder and the
/// backend storage layer so outcome identity never depends on vector index.
pub fn canonical_outcome_id(pool_id: i64, outcome_key: &str) -> String {
    let normalized = outcome_key.trim().to_ascii_lowercase();
    format!("{pool_id}:{normalized}")
}

/// Build an [`OutcomeIdentity`] from a pool ID and semantic key.
pub fn outcome_identity(pool_id: i64, outcome_key: &str) -> OutcomeIdentity {
    OutcomeIdentity {
        pool_id,
        outcome_key: outcome_key.trim().to_ascii_lowercase(),
        outcome_id: canonical_outcome_id(pool_id, outcome_key),
    }
}

/// Fetch `total_stake` for a pool from the Soroban contract.
///
/// This simulates `get_pool_outcome_stakes(pool_id)` — a read-only invocation,
/// so retries and provider failover can never cause a duplicate state change —
/// through the [`ResilientRpcClient`], which applies bounded retries, circuit
/// breaking, and provider failover (#105).
#[instrument(skip(config, rpc), name = "sync.fetch_contract_total_stake",
    fields(pool_id = pool_id))]
async fn fetch_contract_total_stake(
    config: &Config,
    rpc: &ResilientRpcClient,
    pool_id: i64,
) -> Result<Option<i64>, RpcError> {
    let params = serde_json::json!({
        "transaction": build_get_stakes_xdr(config, pool_id)
    });
    let result = rpc.call("simulateTransaction", params).await?;
    Ok(parse_total_stake_from_rpc(&result))
}

/// Build a minimal XDR string for simulating `get_pool_outcome_stakes(pool_id)`.
/// In a full implementation this would use the `stellar-xdr` crate to encode
/// a real `InvokeContractArgs`. The placeholder below returns an empty string
/// which causes the simulation to fail gracefully — replace with real XDR when
/// integrating with the Stellar SDK.
fn build_get_stakes_xdr(_config: &Config, _pool_id: i64) -> String {
    // TODO(#1650): replace this placeholder with a real `InvokeContractArgs`
    // encoded through the `stellar-xdr` crate. The current empty string is
    // deliberate: `sync_pool_stakes` treats it as an unsuccessful simulation
    // and leaves the database value unchanged. Correct behaviour will encode
    // an invocation of `get_pool_outcome_stakes` with the pool ID, submit
    // it to Soroban RPC, and decode the returned SCVal map before updating
    // the DB. Keep this tracked until the XDR dependency and live-RPC fixture
    // exist.
    String::new()
}

/// Parse the summed total stake from a Soroban RPC simulate response.
///
/// The authoritative decode needs the `stellar-xdr` crate (see the TODO above).
/// Until it exists this returns `None` for every response, which makes
/// [`run_full_sync`] treat the simulation as unresolved and leave the stored
/// value untouched. Returning a placeholder number instead would overwrite real
/// stakes with a fabricated value, so `None` is the only safe answer.
fn parse_total_stake_from_rpc(_body: &serde_json::Value) -> Option<i64> {
    None
}

/// Fix the DB `total_stake` for a pool by updating it to match on-chain state.
#[instrument(skip(db), name = "sync.fix_pool_stake",
    fields(pool_id = pool_id, correct_stake = correct_stake))]
async fn fix_pool_stake(db: &PgPool, pool_id: i64, correct_stake: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE pools SET total_stake = $1 WHERE pool_id = $2")
        .bind(correct_stake)
        .bind(pool_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Reconcile canonical outcome identities for a pool (#409).
///
/// Upserts each contract-reported outcome keyed by its canonical `outcome_id`
/// so that outcome identity is decoupled from positional index. Outcomes that
/// exist in the DB but are no longer reported by the contract are left in place
/// (never deleted) to preserve historical stake/claim references.
#[instrument(skip(db), name = "sync.reconcile_outcomes",
    fields(pool_id = pool_id, outcomes = outcomes.len()))]
async fn reconcile_outcomes(
    db: &PgPool,
    pool_id: i64,
    outcomes: &[OutcomeIdentity],
) -> Result<(), sqlx::Error> {
    for outcome in outcomes {
        sqlx::query(
            "INSERT INTO pool_outcomes (pool_id, outcome_id, outcome_key) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (outcome_id) DO UPDATE SET outcome_key = EXCLUDED.outcome_key",
        )
        .bind(pool_id)
        .bind(&outcome.outcome_id)
        .bind(&outcome.outcome_key)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Reconcile claim deadline, outage extension, and residual sweep state (#410).
#[instrument(skip(db), name = "sync.reconcile_claim_deadline",
    fields(pool_id = pool_id, deadline = state.effective_deadline()))]
async fn reconcile_claim_deadline(
    db: &PgPool,
    pool_id: i64,
    state: &ClaimDeadlineState,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE pools SET claim_deadline = $1, outage_extension_secs = $2, \
         residual_swept = $3 WHERE pool_id = $4",
    )
    .bind(state.claim_deadline)
    .bind(state.outage_extension_secs)
    .bind(state.residual_swept)
    .bind(pool_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Reconcile emergency-cancellation compensation state (#414).
///
/// Refuses to persist a compensation record that violates escrow conservation
/// (refunds + fees + referrals must equal the cancelled escrow total) so a
/// partial or corrupt on-chain report can never overwrite good DB state.
#[instrument(skip(db), name = "sync.reconcile_emergency_cancellation",
    fields(pool_id = pool_id, cancelled = state.cancelled))]
async fn reconcile_emergency_cancellation(
    db: &PgPool,
    pool_id: i64,
    escrowed_total: i64,
    state: &EmergencyCancellationState,
) -> Result<(), sqlx::Error> {
    if state.cancelled && !state.conserves(escrowed_total) {
        warn!(
            pool_id,
            escrowed_total,
            refunded = state.refunded_total,
            fees = state.fee_total,
            referrals = state.referral_total,
            "emergency cancellation compensation violates escrow conservation — skipping"
        );
        return Ok(());
    }

    sqlx::query(
        "UPDATE pools SET emergency_cancelled = $1, refunded_total = $2, \
         fee_total = $3, referral_total = $4 WHERE pool_id = $5",
    )
    .bind(state.cancelled)
    .bind(state.refunded_total)
    .bind(state.fee_total)
    .bind(state.referral_total)
    .bind(pool_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Reconcile all protocol-level state for a pool against the contract snapshot.
///
/// Applies outcome identity (#409), claim deadline / residual sweep (#410), and
/// emergency-cancellation compensation (#414) reconciliation in a single pass.
#[instrument(skip(db), name = "sync.reconcile_pool_state",
    fields(pool_id = pool_id))]
pub async fn reconcile_pool_state(
    db: &PgPool,
    pool_id: i64,
    escrowed_total: i64,
    state: &PoolContractState,
) -> Result<(), sqlx::Error> {
    reconcile_outcomes(db, pool_id, &state.outcomes).await?;
    reconcile_claim_deadline(db, pool_id, &state.claim_deadline).await?;
    reconcile_emergency_cancellation(db, pool_id, escrowed_total, &state.emergency).await?;
    Ok(())
}

/// Run a full synchronisation pass over all pools in the database.
///
/// For each pool, the function:
/// 1. Reads `total_stake` from the `pools` table.
/// 2. Queries the contract for the real on-chain total via `get_pool_outcome_stakes`.
/// 3. If they differ, updates the DB to match the contract (contract is truth).
///
/// Returns the list of pools that were examined, including which were fixed.
#[instrument(skip(db, config), name = "sync.run_full_sync")]
pub async fn run_full_sync(
    db: &PgPool,
    config: &Config,
) -> Result<Vec<PoolSyncResult>, sqlx::Error> {
    info!("starting full contract-DB state sync");

    #[derive(sqlx::FromRow)]
    struct PoolStakeRow {
        pool_id: i64,
        total_stake: i64,
    }

    // Fetch all pool IDs and their current DB total_stake.
    let rows = sqlx::query_as::<_, PoolStakeRow>(
        "SELECT pool_id, total_stake FROM pools ORDER BY pool_id",
    )
    .fetch_all(db)
    .await?;

    let mut results = Vec::with_capacity(rows.len());
    let mut fixed_count = 0u32;
    let mut error_count = 0u32;

    let rpc = ResilientRpcClient::from_config(config);

    for row in &rows {
        let pool_id = row.pool_id;
        let db_stake = row.total_stake;

        match fetch_contract_total_stake(config, &rpc, pool_id).await {
            Ok(Some(contract_stake)) => {
                let needs_fix = db_stake != contract_stake;
                if needs_fix {
                    warn!(
                        pool_id,
                        db_stake, contract_stake, "pool total_stake mismatch — fixing"
                    );
                    if let Err(e) = fix_pool_stake(db, pool_id, contract_stake).await {
                        error!(pool_id, error = %e, "failed to fix pool stake");
                        error_count += 1;
                    } else {
                        fixed_count += 1;
                    }
                }
                results.push(PoolSyncResult {
                    pool_id,
                    db_stake,
                    contract_stake,
                    fixed: needs_fix,
                });
            }
            Ok(None) => {
                warn!(pool_id, "pool not found on-chain — skipping");
                error_count += 1;
            }
            Err(RpcError::CircuitOpen) => {
                // All providers are unhealthy or retries were exhausted: stop
                // this pass instead of queueing a failure per remaining pool.
                // The next pass retries.
                warn!(pool_id, "rpc providers unavailable — aborting sync pass early");
                error_count += 1;
                break;
            }
            Err(e) => {
                // Includes timeouts and invalid provider responses: leave the
                // DB row untouched (contract is truth only when confirmed) and
                // retry on the next pass.
                warn!(pool_id, error = %e, "could not fetch on-chain stake — skipping");
                error_count += 1;
            }
        }
    }

    info!(
        total = rows.len(),
        fixed = fixed_count,
        errors = error_count,
        "full sync complete"
    );

    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_outcome_id_is_position_independent() {
        let a = canonical_outcome_id(42, "Yes");
        let b = canonical_outcome_id(42, "  yes ");
        assert_eq!(a, b);
        assert_eq!(a, "42:yes");
        assert_ne!(canonical_outcome_id(42, "yes"), canonical_outcome_id(43, "yes"));
    }

    #[test]
    fn outcome_identity_normalizes_key() {
        let id = outcome_identity(7, "  No ");
        assert_eq!(id.pool_id, 7);
        assert_eq!(id.outcome_key, "no");
        assert_eq!(id.outcome_id, "7:no");
    }

    #[test]
    fn claim_deadline_effective_includes_extension() {
        let state = ClaimDeadlineState {
            claim_deadline: 1_000,
            outage_extension_secs: 250,
            residual_swept: false,
        };
        assert_eq!(state.effective_deadline(), 1_250);
    }

    #[test]
    fn emergency_cancellation_conservation_holds() {
        let state = EmergencyCancellationState {
            cancelled: true,
            refunded_total: 700,
            fee_total: 200,
            referral_total: 100,
        };
        assert!(state.conserves(1_000));
        assert!(!state.conserves(1_001));
    }

    /// Until real XDR decoding lands (#1650), the parser must refuse to
    /// fabricate a stake value: a `None` keeps the stored row untouched
    /// instead of overwriting it with a placeholder such as zero.
    #[test]
    fn placeholder_parser_never_fabricates_a_stake() {
        let body = serde_json::json!({ "results": [{ "xdr": "AAAA" }] });
        assert_eq!(parse_total_stake_from_rpc(&body), None);
        assert_eq!(parse_total_stake_from_rpc(&serde_json::json!({})), None);
    }

    /// The simulated invocation payload must be a read-only `simulateTransaction`
    /// call, never a submission, so retries can never double-apply state.
    #[test]
    fn sync_uses_read_only_simulation_placeholder() {
        let vars = std::collections::HashMap::new();
        let config = Config::from_map(&vars).expect("default config must build");
        let xdr = build_get_stakes_xdr(&config, 7);
        assert!(
            xdr.is_empty(),
            "placeholder XDR must fail the simulation, not fake it"
        );
    }
}
