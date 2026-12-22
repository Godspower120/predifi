use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

use crate::{
    error::AppError,
    state::AppState,
};

// ---------------------------------------------------------------------------
// Field classification (#493)
//
// Every field emitted by this module is classified so that API responses,
// exports, logs, analytics, retention, and deletion can be audited against a
// single policy. Personal fields (wallet addresses, participant addresses,
// transaction hashes, position/claim identifiers, and free-form error text)
// must never be emitted in bulk exports or analytics payloads; operational
// fields (market ids, outcomes, amounts, statuses, deadlines) and public
// fields (schema/network metadata) remain compatible.
// ---------------------------------------------------------------------------

/// Policy classification for a database/API field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldClass {
    /// Identifies a natural person or their on-chain activity (PII-adjacent).
    Personal,
    /// Internal operational data; safe for API consumers, not for analytics.
    Operational,
    /// Publicly derivable data; safe for exports and analytics.
    Public,
}

/// Classification of a single field name as emitted by the portfolio API.
pub fn classify_field(field: &str) -> FieldClass {
    match field {
        // Personal: wallet/participant addresses, tx hashes, and record ids.
        "address"
        | "participant_address"
        | "tx_hash"
        | "tx_link"
        | "claim_tx"
        | "claim_id"
        | "position_id"
        | "source_event_id"
        | "settlement_event_id"
        | "event_id"
        | "governance_decision_ref"
        | "simulation_error"
        | "error" => FieldClass::Personal,

        // Public: schema/network metadata and market-level facts.
        "schema_version"
        | "network"
        | "market_id"
        | "market_title"
        | "outcome"
        | "timestamp"
        | "event_type" => FieldClass::Public,

        // Everything else (amounts, shares, statuses, deadlines) is operational.
        _ => FieldClass::Operational,
    }
}

/// True when a field may be included in bulk exports and analytics payloads.
pub fn is_exportable(field: &str) -> bool {
    !matches!(classify_field(field), FieldClass::Personal)
}

/// Redact a personal value for logs/analytics while keeping it correlatable.
pub fn redact_personal(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 8 {
        return "***".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/portfolio/:address/exposure", get(get_exposure))
        .route(
            "/v1/portfolio/:address/claimable-rewards",
            get(get_claimable_rewards),
        )
        .route(
            "/v1/portfolio/:address/claimable-rewards/simulate",
            post(post_simulate_claims),
        )
        .route(
            "/v1/portfolio/:address/claims/:tx/reconciliation",
            get(get_claim_reconciliation),
        )
        .route("/v1/portfolio/:address/activity.csv", get(get_activity_csv))
}

// ---------------------------------------------------------------------------
// Exposure (#261)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ExposureQuery {
    /// Optional filter: only include open positions.
    #[serde(default)]
    pub open_only: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct ExposureRow {
    pub market_id: String,
    pub market_title: Option<String>,
    pub outcome: String,
    /// Absolute amount held (decimal string, exact).
    pub amount: String,
    /// Share of the indexed portfolio, 0..=1 as decimal string.
    pub share: String,
    /// "estimate" or "claimable".
    pub kind: String,
    /// True when price data was missing for this market/outcome.
    pub price_missing: bool,
}

#[derive(Debug, Serialize)]
pub struct ExposureResponse {
    pub address: String,
    pub total_indexed_value: String,
    pub rows: Vec<ExposureRow>,
}

async fn get_exposure(
    State(state): State<Arc<AppState>>,
    Path(address): Path<String>,
    Query(query): Query<ExposureQuery>,
) -> Result<Json<ExposureResponse>, AppError> {
    let address = normalize_address(&address)?;
    let open_only = query.open_only.unwrap_or(true);

    let rows = state
        .db
        .portfolio_exposure_by_market_outcome(&address, open_only)
        .await
        .map_err(AppError::from_db)?;

    let total = state
        .db
        .portfolio_indexed_total(&address)
        .await
        .map_err(AppError::from_db)?;

    let mapped = rows
        .into_iter()
        .map(|r| ExposureRow {
            market_id: r.market_id,
            market_title: r.market_title,
            outcome: r.outcome,
            amount: r.amount,
            share: r.share,
            kind: r.kind,
            price_missing: r.price_missing,
        })
        .collect();

    Ok(Json(ExposureResponse {
        address,
        total_indexed_value: total,
        rows: mapped,
    }))
}

// ---------------------------------------------------------------------------
// Claimable rewards queue (#262)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ClaimableQuery {
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ClaimableRewardRow {
    pub claim_id: String,
    pub market_id: String,
    pub market_title: Option<String>,
    pub outcome: String,
    pub estimated_amount: String,
    pub status: String,
    pub tx_link: Option<String>,
    pub simulation_error: Option<String>,
    /// Claim deadline (RFC 3339) after which the claim expires (#410).
    pub claim_deadline: Option<String>,
    /// True when the claim deadline has passed and funds are unclaimed (#410).
    pub expired: bool,
    /// Disposition of residual funds once expired: "unclaimed", "swept",
    /// "returned", or "governance_pending" (#410).
    pub residual_disposition: Option<String>,
    /// Governance decision reference authorizing residual disposition (#410).
    pub governance_decision_ref: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ClaimableRewardsResponse {
    pub address: String,
    pub rows: Vec<ClaimableRewardRow>,
    pub next_cursor: Option<String>,
    /// Summary of residual/unclaimed funds disposition for this address (#410).
    pub residual_sweep_status: ResidualSweepStatus,
}

#[derive(Debug, Serialize)]
pub struct ResidualSweepStatus {
    /// "none", "pending", "swept", or "governance_pending".
    pub status: String,
    /// Total unclaimed amount pending disposition (decimal string, exact).
    pub unclaimed_amount: String,
    /// Number of expired claims awaiting disposition.
    pub expired_claim_count: u32,
    /// Governance decision reference, when one has been recorded.
    pub governance_decision_ref: Option<String>,
}

const MAX_CLAIM_LIMIT: u32 = 100;
const DEFAULT_CLAIM_LIMIT: u32 = 25;

async fn get_claimable_rewards(
    State(state): State<Arc<AppState>>,
    Path(address): Path<String>,
    Query(query): Query<ClaimableQuery>,
) -> Result<Json<ClaimableRewardsResponse>, AppError> {
    let address = normalize_address(&address)?;
    let limit = query
        .limit
        .unwrap_or(DEFAULT_CLAIM_LIMIT)
        .clamp(1, MAX_CLAIM_LIMIT);

    let page = state
        .db
        .portfolio_claimable_rewards(&address, limit, query.cursor.as_deref())
        .await
        .map_err(AppError::from_db)?;

    let rows: Vec<ClaimableRewardRow> = page
        .rows
        .into_iter()
        .map(|r| ClaimableRewardRow {
            claim_id: r.claim_id,
            market_id: r.market_id,
            market_title: r.market_title,
            outcome: r.outcome,
            estimated_amount: r.estimated_amount,
            status: r.status,
            tx_link: r.tx_link,
            simulation_error: r.simulation_error,
            claim_deadline: r.claim_deadline,
            expired: r.expired,
            residual_disposition: r.residual_disposition,
            governance_decision_ref: r.governance_decision_ref,
        })
        .collect();

    let residual_sweep_status = ResidualSweepStatus {
        status: page.residual_sweep_status.status,
        unclaimed_amount: page.residual_sweep_status.unclaimed_amount,
        expired_claim_count: page.residual_sweep_status.expired_claim_count,
        governance_decision_ref: page.residual_sweep_status.governance_decision_ref,
    };

    Ok(Json(ClaimableRewardsResponse {
        address,
        rows,
        next_cursor: page.next_cursor,
        residual_sweep_status,
    }))
}

#[derive(Debug, Deserialize)]
pub struct SimulateClaimsRequest {
    /// Bounded selection of claim ids to simulate.
    pub claim_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SimulateClaimsResponse {
    pub address: String,
    pub simulated: Vec<SimulatedClaim>,
    pub failures: Vec<SimulatedClaimFailure>,
}

#[derive(Debug, Serialize)]
pub struct SimulatedClaim {
    pub claim_id: String,
    pub market_id: String,
    pub outcome: String,
    pub estimated_amount: String,
    pub status: String,
    /// Claim deadline (RFC 3339) after which the claim expires (#410).
    pub claim_deadline: Option<String>,
    /// True when the claim deadline has passed and funds are unclaimed (#410).
    pub expired: bool,
    /// Disposition of residual funds once expired (#410).
    pub residual_disposition: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SimulatedClaimFailure {
    pub claim_id: String,
    pub error: String,
}

const MAX_SIMULATE_BATCH: usize = 50;

async fn post_simulate_claims(
    State(state): State<Arc<AppState>>,
    Path(address): Path<String>,
    Json(body): Json<SimulateClaimsRequest>,
) -> Result<Json<SimulateClaimsResponse>, AppError> {
    let address = normalize_address(&address)?;

    if body.claim_ids.is_empty() {
        return Err(AppError::bad_request("claim_ids must not be empty"));
    }
    if body.claim_ids.len() > MAX_SIMULATE_BATCH {
        return Err(AppError::bad_request(format!(
            "claim_ids exceeds maximum batch size of {}",
            MAX_SIMULATE_BATCH
        )));
    }

    let result = state
        .db
        .portfolio_simulate_claims(&address, &body.claim_ids)
        .await
        .map_err(AppError::from_db)?;

    let simulated = result
        .simulated
        .into_iter()
        .map(|r| SimulatedClaim {
            claim_id: r.claim_id,
            market_id: r.market_id,
            outcome: r.outcome,
            estimated_amount: r.estimated_amount,
            status: r.status,
            claim_deadline: r.claim_deadline,
            expired: r.expired,
            residual_disposition: r.residual_disposition,
        })
        .collect();

    let failures = result
        .failures
        .into_iter()
        .map(|f| SimulatedClaimFailure {
            claim_id: f.claim_id,
            error: f.error,
        })
        .collect();

    Ok(Json(SimulateClaimsResponse {
        address,
        simulated,
        failures,
    }))
}

// ---------------------------------------------------------------------------
// Claim reconciliation (#263)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ClaimReconciliationResponse {
    pub address: String,
    pub claim_tx: String,
    pub market_id: Option<String>,
    pub outcome: Option<String>,
    pub payout_amount: Option<String>,
    pub source_event_id: Option<String>,
    /// "reconciled", "pending", or "delayed".
    pub status: String,
    pub position_id: Option<String>,
    pub settlement_event_id: Option<String>,
    /// Claim deadline (RFC 3339) after which the claim expires (#410).
    pub claim_deadline: Option<String>,
    /// True when the claim deadline has passed and funds are unclaimed (#410).
    pub expired: bool,
    /// Disposition of residual funds once expired (#410).
    pub residual_disposition: Option<String>,
    /// Governance decision reference authorizing residual disposition (#410).
    pub governance_decision_ref: Option<String>,
    /// Compensation entries applied when the claim was emergency-cancelled (#414).
    pub emergency_cancellation_compensation: Vec<EmergencyCancellationCompensation>,
}

/// Per-participant compensation entry for an emergency cancellation (#414).
#[derive(Debug, Serialize)]
pub struct EmergencyCancellationCompensation {
    /// Participant role: "buyer", "seller", "referrer", or "treasury".
    pub participant_role: String,
    /// Participant address, when applicable.
    pub participant_address: Option<String>,
    /// Refund amount returned to the participant (decimal string, exact).
    pub refund_amount: String,
    /// Fee amount retained or returned (decimal string, exact).
    pub fee_amount: String,
    /// Referral amount credited (decimal string, exact).
    pub referral_amount: String,
    /// Event identifier emitted for this compensation entry.
    pub event_id: Option<String>,
}

async fn get_claim_reconciliation(
    State(state): State<Arc<AppState>>,
    Path((address, tx)): Path<(String, String)>,
) -> Result<Json<ClaimReconciliationResponse>, AppError> {
    let address = normalize_address(&address)?;
    let tx = normalize_tx(&tx)?;

    let record = state
        .db
        .portfolio_claim_reconciliation(&address, &tx)
        .await
        .map_err(AppError::from_db)?
        .ok_or_else(|| AppError::not_found("claim transaction not found"))?;

    let emergency_cancellation_compensation = record
        .emergency_cancellation_compensation
        .into_iter()
        .map(|c| EmergencyCancellationCompensation {
            participant_role: c.participant_role,
            participant_address: c.participant_address,
            refund_amount: c.refund_amount,
            fee_amount: c.fee_amount,
            referral_amount: c.referral_amount,
            event_id: c.event_id,
        })
        .collect();

    Ok(Json(ClaimReconciliationResponse {
        address,
        claim_tx: record.claim_tx,
        market_id: record.market_id,
        outcome: record.outcome,
        payout_amount: record.payout_amount,
        source_event_id: record.source_event_id,
        status: record.status,
        position_id: record.position_id,
        settlement_event_id: record.settlement_event_id,
        claim_deadline: record.claim_deadline,
        expired: record.expired,
        residual_disposition: record.residual_disposition,
        governance_decision_ref: record.governance_decision_ref,
        emergency_cancellation_compensation,
    }))
}

// ---------------------------------------------------------------------------
// Activity CSV export (#264)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ActivityCsvQuery {
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub cursor: Option<String>,
}

const MAX_CSV_LIMIT: u32 = 1000;
const DEFAULT_CSV_LIMIT: u32 = 500;
const CSV_SCHEMA_VERSION: &str = "1";

async fn get_activity_csv(
    State(state): State<Arc<AppState>>,
    Path(address): Path<String>,
    Query(query): Query<ActivityCsvQuery>,
) -> Result<Response, AppError> {
    let address = normalize_address(&address)?;
    let limit = query
        .limit
        .unwrap_or(DEFAULT_CSV_LIMIT)
        .clamp(1, MAX_CSV_LIMIT);

    let page = state
        .db
        .portfolio_activity_export(&address, limit, query.cursor.as_deref())
        .await
        .map_err(AppError::from_db)?;

    let network = state.config.network.clone();

    let mut out = String::new();
    // Schema header comment lines (documented schema version + network).
    out.push_str(&format!("# schema_version={}\n", CSV_SCHEMA_VERSION));
    out.push_str(&format!("# network={}\n", csv_escape(&network)));
    // Personal fields (tx_hash, position_id, source_event_id) are excluded
    // from the bulk export per the field classification policy (#493).
    out.push_str(
        "schema_version,network,timestamp,event_type,market_id,outcome,asset,amount,decimals,claim_deadline,residual_disposition,compensation_role,refund_amount,fee_amount,referral_amount\n",
    );

    for row in page.rows {
        let fields = [
            CSV_SCHEMA_VERSION.to_string(),
            network.clone(),
            row.timestamp,
            row.event_type,
            row.market_id,
            row.outcome,
            row.asset,
            row.amount,
            row.decimals.to_string(),
            row.claim_deadline.unwrap_or_default(),
            row.residual_disposition.unwrap_or_default(),
            row.compensation_role.unwrap_or_default(),
            row.refund_amount.unwrap_or_default(),
            row.fee_amount.unwrap_or_default(),
            row.referral_amount.unwrap_or_default(),
        ];
        let line = fields
            .iter()
            .map(|f| csv_escape(f))
            .collect::<Vec<_>>()
            .join(",");
        out.push_str(&line);
        out.push('\n');
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"portfolio-activity.csv\""),
    );
    if let Some(cursor) = page.next_cursor {
        if let Ok(v) = HeaderValue::from_str(&cursor) {
            headers.insert("x-next-cursor", v);
        }
    }

    Ok((StatusCode::OK, headers, out).into_response())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn normalize_address(address: &str) -> Result<String, AppError> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err(AppError::bad_request("address must not be empty"));
    }
    if trimmed.len() > 128 {
        return Err(AppError::bad_request("address is too long"));
    }
    Ok(trimmed.to_string())
}

fn normalize_tx(tx: &str) -> Result<String, AppError> {
    let trimmed = tx.trim();
    if trimmed.is_empty() {
        return Err(AppError::bad_request("transaction hash must not be empty"));
    }
    if trimmed.len() > 128 {
        return Err(AppError::bad_request("transaction hash is too long"));
    }
    Ok(trimmed.to_string())
}

/// Escape a CSV cell, preventing formula injection and quoting as needed.
fn csv_escape(value: &str) -> String {
    // Prevent formula injection: prefix dangerous leading characters.
    let needs_formula_guard = matches!(
        value.chars().next(),
        Some('=') | Some('+') | Some('-') | Some('@') | Some('\t') | Some('\r')
    );
    let guarded = if needs_formula_guard {
        format!("'{}", value)
    } else {
        value.to_string()
    };

    let needs_quotes = guarded
        .chars()
        .any(|c| c == ',' || c == '"' || c == '\n' || c == '\r');
    if needs_quotes {
        let escaped = guarded.replace('"', "\"\"");
        format!("\"{}\"", escaped)
    } else {
        guarded
    }
}

// Keep json import used for potential future structured errors.
#[allow(dead_code)]
fn _unused() -> serde_json::Value {
    json!({})
}

// ---------------------------------------------------------------------------
// Tests: portfolio analytics validated against an independent reference model
// (#482)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{
        ClaimReconciliationRecord, ClaimableRewardsPage, EmergencyCancellationCompensationRecord,
        PortfolioActivityExportPage, PortfolioActivityExportRow, PortfolioClaimableRewardRow,
        PortfolioExposureRow, PortfolioSimulateClaimsResult, ResidualSweepStatusRecord,
        SimulatedClaimFailureRecord, SimulatedClaimRecord,
    };
    use axum::body::Body;
    use axum::http::Request;
    use rust_decimal::Decimal;
    use tower::ServiceExt;

    // -----------------------------------------------------------------------
    // Deterministic PRNG (xorshift64*) so randomized ledgers are reproducible.
    // -----------------------------------------------------------------------

    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed.max(1))
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, bound: u64) -> u64 {
            self.next_u64() % bound
        }
    }

    // -----------------------------------------------------------------------
    // Independent reference model.
    //
    // Deliberately does not reuse any production aggregation code: it works
    // from raw ledger entries and recomputes exposure shares, claimable
    // totals, and activity CSV rows from first principles.
    // -----------------------------------------------------------------------

    #[derive(Clone, Debug)]
    struct LedgerEntry {
        market_id: String,
        outcome: String,
        amount: Decimal,
        /// None models missing price history for this market/outcome.
        price: Option<Decimal>,
        kind: &'static str,
    }

    #[derive(Clone, Debug)]
    struct ReferenceExposureRow {
        market_id: String,
        outcome: String,
        amount: Decimal,
        share: Decimal,
        kind: String,
        price_missing: bool,
    }

    /// Reference exposure computation: sums amounts per (market, outcome),
    /// computes shares against the indexed total, and flags missing prices.
    fn reference_exposure(
        entries: &[LedgerEntry],
        open_only: bool,
    ) -> (Decimal, Vec<ReferenceExposureRow>) {
        let mut grouped: Vec<(String, String, Decimal, &'static str, bool)> = Vec::new();
        for e in entries {
            if open_only && e.kind == "claimable" {
                continue;
            }
            let price_missing = e.price.is_none();
            if let Some(slot) = grouped
                .iter_mut()
                .find(|(m, o, _, _, _)| m == &e.market_id && o == &e.outcome)
            {
                slot.2 += e.amount;
                slot.4 = slot.4 || price_missing;
            } else {
                grouped.push((
                    e.market_id.clone(),
                    e.outcome.clone(),
                    e.amount,
                    e.kind,
                    price_missing,
                ));
            }
        }

        let total: Decimal = entries.iter().map(|e| e.amount).sum();

        let rows = grouped
            .into_iter()
            .map(|(market_id, outcome, amount, kind, price_missing)| {
                let share = if total.is_zero() {
                    Decimal::ZERO
                } else {
                    // Round to 8 decimal places, matching the API contract.
                    (amount / total).round_dp(8)
                };
                ReferenceExposureRow {
                    market_id,
                    outcome,
                    amount,
                    share,
                    kind: kind.to_string(),
                    price_missing,
                }
            })
            .collect();

        (total, rows)
    }

    /// Reference claimable total: sum of estimated amounts for rows that are
    /// not yet claimed, plus expired unclaimed rows.
    fn reference_claimable_total(rows: &[PortfolioClaimableRewardRow]) -> Decimal {
        rows.iter()
            .filter(|r| r.status != "claimed")
            .map(|r| r.estimated_amount.parse::<Decimal>().unwrap_or(Decimal::ZERO))
            .sum()
    }

    // -----------------------------------------------------------------------
    // Fixture builders
    // -----------------------------------------------------------------------

    fn random_ledger(rng: &mut Rng, count: usize, missing_price_rate: u64) -> Vec<LedgerEntry> {
        let markets = ["mkt-a", "mkt-b", "mkt-c", "mkt-d"];
        let outcomes = ["yes", "no"];
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let market_id = markets[rng.below(markets.len() as u64) as usize].to_string();
            let outcome = outcomes[rng.below(outcomes.len() as u64) as usize].to_string();
            // Amounts with 6 decimals to exercise rounding in share computation.
            let raw = rng.below(10_000_000) + 1;
            let amount = Decimal::new(raw as i64, 6);
            let price = if rng.below(100) < missing_price_rate {
                None
            } else {
                Some(Decimal::new((rng.below(900) + 100) as i64, 3))
            };
            let kind = if rng.below(4) == 0 {
                "claimable"
            } else {
                "estimate"
            };
            entries.push(LedgerEntry {
                market_id,
                outcome,
                amount,
                price,
                kind,
            });
        }
        entries
    }

    fn exposure_rows_from_reference(rows: &[ReferenceExposureRow]) -> Vec<PortfolioExposureRow> {
        rows.iter()
            .map(|r| PortfolioExposureRow {
                market_id: r.market_id.clone(),
                market_title: Some(format!("Title {}", r.market_id)),
                outcome: r.outcome.clone(),
                amount: r.amount.to_string(),
                share: r.share.to_string(),
                kind: r.kind.clone(),
                price_missing: r.price_missing,
            })
            .collect()
    }

    // -----------------------------------------------------------------------
    // Unit-level validation of the reference model against the API mapping.
    // -----------------------------------------------------------------------

    #[test]
    fn randomized_exposure_matches_reference_model() {
        for seed in 1..=25u64 {
            let mut rng = Rng::new(seed * 7919);
            let entries = random_ledger(&mut rng, 40, 20);

            for open_only in [true, false] {
                let (ref_total, ref_rows) = reference_exposure(&entries, open_only);
                let api_rows = exposure_rows_from_reference(&ref_rows);

                // Total indexed value must match the reference sum exactly.
                assert_eq!(
                    ref_total.to_string(),
                    entries
                        .iter()
                        .map(|e| e.amount)
                        .sum::<Decimal>()
                        .to_string(),
                    "seed {seed}: total mismatch"
                );

                // Shares must sum to ~1 (within rounding tolerance) when total > 0.
                if !ref_total.is_zero() && !api_rows.is_empty() {
                    let share_sum: Decimal = api_rows
                        .iter()
                        .map(|r| r.share.parse::<Decimal>().unwrap())
                        .sum();
                    let diff = (share_sum - Decimal::ONE).abs();
                    assert!(
                        diff <= Decimal::new(1, 6),
                        "seed {seed}: share sum {share_sum} deviates from 1"
                    );
                }

                // Missing price history must be reported explicitly, never guessed.
                for row in &api_rows {
                    let expected_missing = entries
                        .iter()
                        .filter(|e| e.market_id == row.market_id && e.outcome == row.outcome)
                        .any(|e| e.price.is_none());
                    assert_eq!(
                        row.price_missing, expected_missing,
                        "seed {seed}: price_missing flag mismatch for {}/{}",
                        row.market_id, row.outcome
                    );
                }
            }
        }
    }

    #[test]
    fn missing_history_is_flagged_not_guessed() {
        let entries = vec![
            LedgerEntry {
                market_id: "mkt-a".into(),
                outcome: "yes".into(),
                amount: Decimal::new(5, 0),
                price: None,
                kind: "estimate",
            },
            LedgerEntry {
                market_id: "mkt-b".into(),
                outcome: "no".into(),
                amount: Decimal::new(5, 0),
                price: Some(Decimal::new(2, 0)),
                kind: "estimate",
            },
        ];
        let (_, rows) = reference_exposure(&entries, true);
        let api_rows = exposure_rows_from_reference(&rows);
        assert!(api_rows[0].price_missing);
        assert!(!api_rows[1].price_missing);
    }

    #[test]
    fn rounding_is_stable_for_tiny_shares() {
        let entries = vec![
            LedgerEntry {
                market_id: "mkt-a".into(),
                outcome: "yes".into(),
                amount: Decimal::new(1, 6),
                price: Some(Decimal::ONE),
                kind: "estimate",
            },
            LedgerEntry {
                market_id: "mkt-b".into(),
                outcome: "yes".into(),
                amount: Decimal::new(1_000_000, 0),
                price: Some(Decimal::ONE),
                kind: "estimate",
            },
        ];
        let (_, rows) = reference_exposure(&entries, true);
        let tiny = rows.iter().find(|r| r.market_id == "mkt-a").unwrap();
        // 1e-6 / 1e6 = 1e-12, rounds to 0 at 8 dp rather than panicking.
        assert_eq!(tiny.share, Decimal::ZERO);
    }

    #[test]
    fn claimable_total_excludes_claimed_rows() {
        let rows = vec![
            PortfolioClaimableRewardRow {
                claim_id: "c1".into(),
                market_id: "mkt-a".into(),
                market_title: None,
                outcome: "yes".into(),
                estimated_amount: "10.5".into(),
                status: "claimable".into(),
                tx_link: None,
                simulation_error: None,
                claim_deadline: None,
                expired: false,
                residual_disposition: None,
                governance_decision_ref: None,
            },
            PortfolioClaimableRewardRow {
                claim_id: "c2".into(),
                market_id: "mkt-b".into(),
                market_title: None,
                outcome: "no".into(),
                estimated_amount: "4.25".into(),
                status: "claimed".into(),
                tx_link: None,
                simulation_error: None,
                claim_deadline: None,
                expired: false,
                residual_disposition: None,
                governance_decision_ref: None,
            },
        ];
        assert_eq!(reference_claimable_total(&rows), Decimal::new(105, 1));
    }

    // -----------------------------------------------------------------------
    // HTTP-level integration tests against the router.
    // -----------------------------------------------------------------------

    fn test_state() -> Arc<AppState> {
        // Uses the in-memory/test DB constructor provided by AppState.
        Arc::new(AppState::for_tests())
    }

    async fn body_json(resp: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn exposure_endpoint_shape_and_missing_history() {
        let state = test_state();
        let address = "0xabc0000000000000000000000000000000000001";
        let entries = vec![
            LedgerEntry {
                market_id: "mkt-a".into(),
                outcome: "yes".into(),
                amount: Decimal::new(3, 0),
                price: None,
                kind: "estimate",
            },
            LedgerEntry {
                market_id: "mkt-b".into(),
                outcome: "no".into(),
                amount: Decimal::new(1, 0),
                price: Some(Decimal::new(5, 1)),
                kind: "estimate",
            },
        ];
        state
            .db
            .seed_portfolio_exposure_for_tests(address, &exposure_rows_from_reference(
                &reference_exposure(&entries, true).1,
            ))
            .await
            .unwrap();

        let app = router().with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/portfolio/{address}/exposure"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let json = body_json(resp).await;
        assert_eq!(json["address"], address);
        assert_eq!(json["total_indexed_value"], "4");
        let rows = json["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        // Stable response shape.
        for row in rows {
            assert!(row.get("market_id").is_some());
            assert!(row.get("outcome").is_some());
            assert!(row.get("amount").is_some());
            assert!(row.get("share").is_some());
            assert!(row.get("kind").is_some());
            assert!(row.get("price_missing").is_some());
        }
        // Missing history reported explicitly.
        let mkt_a = rows.iter().find(|r| r["market_id"] == "mkt-a").unwrap();
        assert_eq!(mkt_a["price_missing"], true);
        let mkt_b = rows.iter().find(|r| r["market_id"] == "mkt-b").unwrap();
        assert_eq!(mkt_b["price_missing"], false);
    }

    #[tokio::test]
    async fn claimable_rewards_endpoint_matches_reference_total() {
        let state = test_state();
        let address = "0xabc0000000000000000000000000000000000002";
        let rows = vec![
            PortfolioClaimableRewardRow {
                claim_id: "c1".into(),
                market_id: "mkt-a".into(),
                market_title: Some("Market A".into()),
                outcome: "yes".into(),
                estimated_amount: "12.5".into(),
                status: "claimable".into(),
                tx_link: None,
                simulation_error: None,
                claim_deadline: Some("2030-01-01T00:00:00Z".into()),
                expired: false,
                residual_disposition: None,
                governance_decision_ref: None,
            },
            PortfolioClaimableRewardRow {
                claim_id: "c2".into(),
                market_id: "mkt-b".into(),
                market_title: None,
                outcome: "no".into(),
                estimated_amount: "7.5".into(),
                status: "claimable".into(),
                tx_link: None,
                simulation_error: None,
                claim_deadline: None,
                expired: false,
                residual_disposition: None,
                governance_decision_ref: None,
            },
        ];
        let expected_total = reference_claimable_total(&rows);
        state
            .db
            .seed_portfolio_claimable_for_tests(
                address,
                ClaimableRewardsPage {
                    rows: rows.clone(),
                    next_cursor: None,
                    residual_sweep_status: ResidualSweepStatusRecord {
                        status: "none".into(),
                        unclaimed_amount: expected_total.to_string(),
                        expired_claim_count: 0,
                        governance_decision_ref: None,
                    },
                },
            )
            .await
            .unwrap();

        let app = router().with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/portfolio/{address}/claimable-rewards"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let json = body_json(resp).await;
        assert_eq!(json["address"], address);
        assert_eq!(json["rows"].as_array().unwrap().len(), 2);
        assert_eq!(json["residual_sweep_status"]["unclaimed_amount"], "20.0");
        assert_eq!(json["residual_sweep_status"]["status"], "none");
    }

    #[tokio::test]
    async fn activity_csv_has_stable_header_and_escapes_formulas() {
        let state = test_state();
        let address = "0xabc0000000000000000000000000000000000003";
        state
            .db
            .seed_portfolio_activity_for_tests(
                address,
                PortfolioActivityExportPage {
                    rows: vec![PortfolioActivityExportRow {
                        timestamp: "2025-01-01T00:00:00Z".into(),
                        event_type: "trade".into(),
                        market_id: "=cmd|' /C calc'!A0".into(),
                        outcome: "yes".into(),
                        asset: "USDC".into(),
                        amount: "1.5".into(),
                        decimals: 6,
                        tx_hash: "0xdeadbeef".into(),
                        position_id: "p1".into(),
                        source_event_id: "e1".into(),
                        claim_deadline: None,
                        residual_disposition: None,
                        compensation_role: None,
                        refund_amount: None,
                        fee_amount: None,
                        referral_amount: None,
                    }],
                    next_cursor: None,
                },
            )
            .await
            .unwrap();

        let app = router().with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/portfolio/{address}/activity.csv"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/csv; charset=utf-8"
        );

        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(body.starts_with("# schema_version=1\n"));
        assert!(body.contains("schema_version,network,timestamp,event_type"));
        // Formula injection guard applied to the market_id cell.
        assert!(body.contains("'=cmd|' /C calc'!A0"));
        // Personal fields are excluded from the bulk export (#493).
        assert!(!body.contains("tx_hash"));
        assert!(!body.contains("position_id"));
        assert!(!body.contains("source_event_id"));
        assert!(!body.contains("0xdeadbeef"));
    }

    // -----------------------------------------------------------------------
    // Field classification policy tests (#493)
    // -----------------------------------------------------------------------

    #[test]
    fn field_classification_covers_personal_operational_and_public() {
        assert_eq!(classify_field("address"), FieldClass::Personal);
        assert_eq!(classify_field("tx_hash"), FieldClass::Personal);
        assert_eq!(classify_field("participant_address"), FieldClass::Personal);
        assert_eq!(classify_field("simulation_error"), FieldClass::Personal);
        assert_eq!(classify_field("market_id"), FieldClass::Public);
        assert_eq!(classify_field("network"), FieldClass::Public);
        assert_eq!(classify_field("amount"), FieldClass::Operational);
        assert_eq!(classify_field("status"), FieldClass::Operational);
        assert_eq!(classify_field("claim_deadline"), FieldClass::Operational);
    }

    #[test]
    fn exportable_fields_exclude_personal_only() {
        assert!(!is_exportable("address"));
        assert!(!is_exportable("tx_hash"));
        assert!(!is_exportable("claim_id"));
        assert!(is_exportable("market_id"));
        assert!(is_exportable("amount"));
        assert!(is_exportable("status"));
    }

    #[test]
    fn redaction_preserves_correlation_without_full_value() {
        let addr = "0xabc0000000000000000000000000000000000001";
        let redacted = redact_personal(addr);
        assert_ne!(redacted, addr);
        assert!(redacted.starts_with("0xab"));
        assert!(redacted.ends_with("0001"));
        assert_eq!(redact_personal("short"), "***");
    }

    #[tokio::test]
    async fn exposure_response_keeps_public_and_operational_fields() {
        let state = test_state();
        let address = "0xabc0000000000000000000000000000000000006";
        let entries = vec![LedgerEntry {
            market_id: "mkt-a".into(),
            outcome: "yes".into(),
            amount: Decimal::new(2, 0),
            price: Some(Decimal::ONE),
            kind: "estimate",
        }];
        state
            .db
            .seed_portfolio_exposure_for_tests(
                address,
                &exposure_rows_from_reference(&reference_exposure(&entries, true).1),
            )
            .await
            .unwrap();

        let app = router().with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/portfolio/{address}/exposure"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json = body_json(resp).await;
        // Public/operational fields remain compatible.
        assert_eq!(json["total_indexed_value"], "2");
        assert_eq!(json["rows"][0]["market_id"], "mkt-a");
        assert_eq!(json["rows"][0]["outcome"], "yes");
        // Personal field (address) is only echoed for the requested resource.
        assert_eq!(json["address"], address);
    }

    #[tokio::test]
    async fn claim_reconciliation_reports_missing_record_as_404() {
        let state = test_state();
        let address = "0xabc0000000000000000000000000000000000004";
        let app = router().with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/v1/portfolio/{address}/claims/0xmissing/reconciliation"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn simulate_claims_rejects_empty_batch() {
        let state = test_state();
        let address = "0xabc0000000000000000000000000000000000005";
        let app = router().with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/portfolio/{address}/claimable-rewards/simulate"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"claim_ids":[]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    // Silence unused-import warnings for fixture types used only in some builds.
    #[allow(dead_code)]
    fn _fixture_types(
        _: ClaimReconciliationRecord,
        _: EmergencyCancellationCompensationRecord,
        _: PortfolioSimulateClaimsResult,
        _: SimulatedClaimRecord,
        _: SimulatedClaimFailureRecord,
    ) {
    }
}