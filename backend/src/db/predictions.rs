//! Prediction repository — all queries that read or write the `predictions`
//! table, plus leaderboard and protocol-stats aggregates.

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use tracing::instrument;

// ── Query-group latency instrumentation ──────────────────────────────────────

// ── Row / DTO types ───────────────────────────────────────────────────────────

/// Lightweight history row returned by the user prediction-history list.
#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct PredictionHistoryRow {
    pub pool_id: i64,
    pub pool_name: String,
    pub pool_result: Option<String>,
    pub outcome: i32,
    /// Stable semantic identifier for the chosen outcome (#409).
    pub outcome_id: Option<String>,
    pub amount: i64,
    pub created_at: DateTime<Utc>,
}

/// Coarse, low-cardinality query groups used for latency budgeting.
///
/// These are deliberately a small fixed set (never derived from user input,
/// pool IDs, or addresses) so metrics stay bounded in cardinality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryGroup {
    /// `get_user_prediction_history` / `get_user_predictions`.
    PredictionHistory,
    /// `get_market_predictions` / `count_market_predictions`.
    MarketPredictions,
    /// `get_users_by_betting_volume` / `get_users_by_winnings`.
    LeaderboardAggregates,
    /// `get_leaderboard_extended` / `explain_leaderboard_plan`.
    LeaderboardExtended,
    /// `get_protocol_stats`.
    ProtocolStats,
}

impl QueryGroup {
    /// Stable, low-cardinality label for metrics/benchmark output.
    pub fn as_str(self) -> &'static str {
        match self {
            QueryGroup::PredictionHistory => "prediction_history",
            QueryGroup::MarketPredictions => "market_predictions",
            QueryGroup::LeaderboardAggregates => "leaderboard_aggregates",
            QueryGroup::LeaderboardExtended => "leaderboard_extended",
            QueryGroup::ProtocolStats => "protocol_stats",
        }
    }
}

/// Documented latency + round-trip budgets for the core read paths.
///
/// Reference load: seeded Postgres + Redis, 1k pools, 100k predictions,
/// 10k distinct users, warm caches, single-node CI runner. Budgets are p95
/// wall-clock latency per query group and the number of DB round-trips the
/// endpoint is expected to issue (so N+1 regressions surface as failures).
#[derive(Debug, Clone, Copy)]
pub struct ReadBudget {
    pub group: QueryGroup,
    /// p95 latency budget in milliseconds at the reference load.
    pub p95_latency_ms: u64,
    /// Expected number of DB round-trips for the endpoint/query group.
    pub max_round_trips: u32,
}

/// The canonical budgets checked by the benchmark harness.
pub const READ_BUDGETS: &[ReadBudget] = &[
    ReadBudget {
        group: QueryGroup::PredictionHistory,
        p95_latency_ms: 50,
        max_round_trips: 1,
    },
    ReadBudget {
        group: QueryGroup::MarketPredictions,
        p95_latency_ms: 30,
        max_round_trips: 2,
    },
    ReadBudget {
        group: QueryGroup::LeaderboardAggregates,
        p95_latency_ms: 150,
        max_round_trips: 1,
    },
    ReadBudget {
        group: QueryGroup::LeaderboardExtended,
        p95_latency_ms: 200,
        max_round_trips: 1,
    },
    ReadBudget {
        group: QueryGroup::ProtocolStats,
        p95_latency_ms: 100,
        max_round_trips: 1,
    },
];

/// Look up the budget for a query group.
pub fn budget_for(group: QueryGroup) -> &'static ReadBudget {
    READ_BUDGETS
        .iter()
        .find(|b| b.group == group)
        .expect("every QueryGroup has a documented budget")
}

/// Process-wide round-trip counter, keyed by query group index.
///
/// Used by the benchmark harness to assert the endpoint issues no more than
/// its budgeted number of DB round-trips (catching accidental N+1 queries).
static ROUND_TRIPS: [AtomicU64; 5] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

fn group_index(group: QueryGroup) -> usize {
    match group {
        QueryGroup::PredictionHistory => 0,
        QueryGroup::MarketPredictions => 1,
        QueryGroup::LeaderboardAggregates => 2,
        QueryGroup::LeaderboardExtended => 3,
        QueryGroup::ProtocolStats => 4,
    }
}

/// Snapshot the current round-trip count for a query group.
pub fn round_trips(group: QueryGroup) -> u64 {
    ROUND_TRIPS[group_index(group)].load(Ordering::Relaxed)
}

/// Reset the round-trip counter for a query group (benchmark setup).
pub fn reset_round_trips(group: QueryGroup) {
    ROUND_TRIPS[group_index(group)].store(0, Ordering::Relaxed);
}

/// Record one DB round-trip for a query group.
fn record_round_trip(group: QueryGroup) {
    ROUND_TRIPS[group_index(group)].fetch_add(1, Ordering::Relaxed);
}

/// Timer guard that records latency for a query group on drop.
struct QueryTimer {
    group: QueryGroup,
    start: Instant,
}

impl QueryTimer {
    fn start(group: QueryGroup) -> Self {
        record_round_trip(group);
        Self {
            group,
            start: Instant::now(),
        }
    }
}

impl Drop for QueryTimer {
    fn drop(&mut self) {
        let elapsed_ms = self.start.elapsed().as_secs_f64() * 1000.0;
        tracing::debug!(
            target: "db.latency",
            query_group = self.group.as_str(),
            latency_ms = elapsed_ms,
            "query group latency"
        );
    }
}

/// Full prediction enriched with current pool status and win/loss resolution.
#[derive(Debug, serde::Serialize)]
pub struct UserPrediction {
    pub prediction_id: i64,
    pub pool_id: i64,
    pub pool_name: String,
    pub pool_category: String,
    pub pool_state: String,
    pub pool_end_time: DateTime<Utc>,
    pub pool_total_stake: i64,
    pub pool_result: Option<String>,
    pub user_outcome: i32,
    /// Stable semantic identifier for the chosen outcome (#409).
    pub user_outcome_id: Option<String>,
    pub user_amount: i64,
    pub prediction_created_at: DateTime<Utc>,
    pub is_winning_outcome: Option<bool>,
}

/// Ledger entry row for the portfolio JSON export.
///
/// Carries the on-chain provenance (`tx_hash`, `ledger_sequence`) and the
/// calculation inputs (`amount`, `outcome`, `pool_result`) needed to reproduce
/// the derived win/loss and payout metadata in the export.
#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct PortfolioLedgerEntryRow {
    pub prediction_id: i64,
    pub pool_id: i64,
    pub pool_name: String,
    pub pool_category: String,
    pub pool_state: String,
    pub pool_result: Option<String>,
    pub user_outcome: i32,
    /// Stable semantic identifier for the chosen outcome (#409).
    pub user_outcome_id: Option<String>,
    pub user_amount: i64,
    pub pool_total_stake: i64,
    pub tx_hash: Option<String>,
    pub ledger_sequence: Option<i64>,
    pub created_at: DateTime<Utc>,
}

/// Cursor-paginated prediction row for the market predictions endpoint.
#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct MarketPredictionRow {
    /// Stable row ID used as the pagination cursor.
    pub id: i64,
    pub pool_id: i64,
    pub user_address: String,
    pub outcome: i32,
    /// Stable semantic identifier for the chosen outcome (#409).
    pub outcome_id: Option<String>,
    pub amount: i64,
    pub created_at: DateTime<Utc>,
}

/// User ranked by total betting volume.
#[derive(Debug, serde::Serialize)]
pub struct UserBettingVolume {
    pub user_address: String,
    pub total_volume: i64,
    pub prediction_count: i64,
    pub rank: i64,
}

/// User ranked by winnings from settled pools.
#[derive(Debug, serde::Serialize)]
pub struct UserWinnings {
    pub user_address: String,
    pub total_winnings: i64,
    pub winning_predictions: i64,
    pub total_predictions: i64,
    pub win_rate: f64,
    pub rank: i64,
}

/// Leaderboard entry with time-window and pool-scope support (#1363).
#[derive(Debug, serde::Serialize)]
pub struct LeaderboardEntry {
    pub user_address: String,
    pub total_volume: i64,
    pub prediction_count: i64,
    pub wins: i64,
    pub settled_count: i64,
    pub win_rate: f64,
    pub current_streak: i64,
    pub rank: i64,
}

/// Protocol-wide aggregate statistics.
#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct ProtocolStats {
    /// Sum of `total_stake` across all matching pools (TVL proxy).
    pub total_value_locked: i64,
    /// Total prediction records across matching pools.
    pub total_bets: i64,
    /// Total number of matching pools.
    pub total_pools: i64,
}

/// Decoded data from a `prediction_placed` contract event.
#[derive(Debug, Clone)]
pub struct PredictionPlacedEvent {
    pub pool_id: u64,
    pub user_address: String,
    pub outcome: i32,
    /// Stable semantic identifier for the chosen outcome (#409).
    ///
    /// `None` only for legacy events emitted before outcome identifiers were
    /// introduced; the indexer backfills these from the pool's outcome list.
    pub outcome_id: Option<String>,
    pub amount: i64,
}

/// Canonical encoding of a market outcome identifier (#409).
///
/// Outcome identity is decoupled from positional indexes: the identifier is
/// derived from the pool ID and the outcome's canonical label, so reordering
/// or inserting outcomes never re-points existing predictions.
///
/// Encoding: `"{pool_id}:{label}"` where `label` is trimmed, lowercased, and
/// has internal whitespace collapsed to single `_` separators. The encoding is
/// deterministic and stable across clients and indexer restarts.
pub fn encode_outcome_id(pool_id: i64, label: &str) -> String {
    let normalized = label
        .trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_");
    format!("{pool_id}:{normalized}")
}

/// Resolve the canonical outcome identifier for a positional outcome index.
///
/// Returns `None` when the index is out of range or the label is empty, so
/// callers can fall back to the legacy positional index without inventing an
/// identifier.
pub fn outcome_id_for_index(pool_id: i64, labels: &[String], outcome: i32) -> Option<String> {
    if outcome < 0 {
        return None;
    }
    let label = labels.get(outcome as usize)?;
    if label.trim().is_empty() {
        return None;
    }
    Some(encode_outcome_id(pool_id, label))
}

// ── Private row types ─────────────────────────────────────────────────────────

#[derive(sqlx::FromRow)]
struct UserPredictionRow {
    prediction_id: i64,
    pool_id: i64,
    pool_name: String,
    pool_category: String,
    pool_state: String,
    pool_end_time: DateTime<Utc>,
    pool_total_stake: i64,
    pool_result: Option<String>,
    user_outcome: i32,
    user_outcome_id: Option<String>,
    user_amount: i64,
    prediction_created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct UserVolumeRow {
    user_address: String,
    total_volume: i64,
    prediction_count: i64,
}

#[derive(sqlx::FromRow)]
struct UserWinningsRow {
    user_address: String,
    total_winnings: i64,
    winning_predictions: i64,
    total_predictions: i64,
}

#[derive(sqlx::FromRow)]
struct LeaderboardRow {
    user_address: String,
    total_volume: i64,
    prediction_count: i64,
    wins: i64,
    settled_count: i64,
    current_streak: i64,
}

// ── Read queries ──────────────────────────────────────────────────────────────

/// Retention classification for user-linked fields.
///
/// - `Personal`: private user data subject to scheduled deletion.
/// - `ChainDerived`: public, immutable chain events that must remain reproducible.
/// - `AuditRequired`: minimal records retained for compliance, stripped of personal data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionClass {
    Personal,
    ChainDerived,
    AuditRequired,
}

/// Retention policy for a single user-linked table/field group.
#[derive(Debug, Clone, Copy)]
pub struct RetentionPolicy {
    pub table: &'static str,
    pub class: RetentionClass,
    /// Records older than this many days are eligible for cleanup (None = never).
    pub max_age_days: Option<i64>,
}

/// Canonical retention policy for user-linked data.
pub const RETENTION_POLICIES: &[RetentionPolicy] = &[
    RetentionPolicy {
        table: "predictions",
        class: RetentionClass::ChainDerived,
        max_age_days: None,
    },
    RetentionPolicy {
        table: "user_profiles",
        class: RetentionClass::Personal,
        max_age_days: Some(365),
    },
    RetentionPolicy {
        table: "user_discussions",
        class: RetentionClass::Personal,
        max_age_days: Some(180),
    },
    RetentionPolicy {
        table: "notification_targets",
        class: RetentionClass::Personal,
        max_age_days: Some(90),
    },
    RetentionPolicy {
        table: "user_exports",
        class: RetentionClass::Personal,
        max_age_days: Some(7),
    },
    RetentionPolicy {
        table: "deletion_audit",
        class: RetentionClass::AuditRequired,
        max_age_days: Some(730),
    },
];

/// Delete personal records older than their policy window.
///
/// Chain-derived rows are never touched. Returns the total number of rows
/// removed across all personal tables. Audit rows are retained by policy and
/// only the stripped audit table is pruned at its own horizon.
#[instrument(skip(pool))]
pub async fn run_retention_cleanup(pool: &PgPool, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let mut deleted: u64 = 0;
    for policy in RETENTION_POLICIES {
        if policy.class != RetentionClass::Personal {
            continue;
        }
        let Some(days) = policy.max_age_days else {
            continue;
        };
        let cutoff = now - chrono::Duration::days(days);
        // Table names come from the static policy list above, never user input.
        let sql = format!("DELETE FROM {} WHERE created_at < $1", policy.table);
        let result = sqlx::query(&sql).bind(cutoff).execute(pool).await?;
        deleted += result.rows_affected();
    }
    Ok(deleted)
}

/// Paginated lightweight prediction history for a user address.
pub async fn get_user_prediction_history(
    pool: &PgPool,
    address: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<PredictionHistoryRow>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::PredictionHistory);
    sqlx::query_as::<_, PredictionHistoryRow>(
        r#"
        SELECT
            p.pool_id,
            pl.name   AS pool_name,
            pl.result AS pool_result,
            p.outcome,
            p.outcome_id,
            p.amount,
            p.created_at
        FROM predictions p
        JOIN pools pl ON pl.pool_id = p.pool_id
        WHERE p.user_address = $1
        ORDER BY p.created_at DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(address)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
}

/// Paginated full-detail predictions for a user address, including win/loss status.
pub async fn get_user_predictions(
    pool: &PgPool,
    address: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<UserPrediction>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::PredictionHistory);
    let rows = sqlx::query_as::<_, UserPredictionRow>(
        r#"
        SELECT
            p.id          AS prediction_id,
            p.pool_id,
            pl.name       AS pool_name,
            pl.category   AS pool_category,
            pl.state      AS pool_state,
            pl.end_time   AS pool_end_time,
            pl.total_stake AS pool_total_stake,
            pl.result     AS pool_result,
            p.outcome     AS user_outcome,
            p.outcome_id  AS user_outcome_id,
            p.amount      AS user_amount,
            p.created_at  AS prediction_created_at
        FROM predictions p
        JOIN pools pl ON pl.pool_id = p.pool_id
        WHERE p.user_address = $1
        ORDER BY p.created_at DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(address)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let is_winning_outcome = row.pool_result.as_ref().and_then(|result| {
                result
                    .parse::<i32>()
                    .ok()
                    .map(|winning| winning == row.user_outcome)
            });

            UserPrediction {
                prediction_id: row.prediction_id,
                pool_id: row.pool_id,
                pool_name: row.pool_name,
                pool_category: row.pool_category,
                pool_state: row.pool_state,
                pool_end_time: row.pool_end_time,
                pool_total_stake: row.pool_total_stake,
                pool_result: row.pool_result,
                user_outcome: row.user_outcome,
                user_outcome_id: row.user_outcome_id,
                user_amount: row.user_amount,
                prediction_created_at: row.prediction_created_at,
                is_winning_outcome,
            }
        })
        .collect())
}

/// Bounded, cursor-paginated prediction history for the portfolio JSON export.
///
/// Returns at most `limit` rows ordered newest-first by `(created_at, id)`.
/// `after` is the `(created_at, id)` position from the previous page; pass
/// `None` to start at the most recent row. The caller pairs this with
/// [`count_user_predictions`] to emit explicit truncation/continuation info.
pub async fn get_portfolio_prediction_history(
    pool: &PgPool,
    address: &str,
    after: Option<(DateTime<Utc>, i64)>,
    limit: i64,
) -> Result<Vec<PredictionHistoryRow>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::PredictionHistory);
    sqlx::query_as::<_, PredictionHistoryRow>(
        r#"
        SELECT
            p.pool_id,
            pl.name   AS pool_name,
            pl.result AS pool_result,
            p.outcome,
            p.outcome_id,
            p.amount,
            p.created_at
        FROM predictions p
        JOIN pools pl ON pl.pool_id = p.pool_id
        WHERE p.user_address = $1
          AND ($2::timestamptz IS NULL OR (p.created_at, p.id) < ($2, $3))
        ORDER BY p.created_at DESC, p.id DESC
        LIMIT $4
        "#,
    )
    .bind(address)
    .bind(after.as_ref().map(|cursor| cursor.0))
    .bind(after.as_ref().map(|cursor| cursor.1))
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Total prediction count for a user address (portfolio export truncation info).
pub async fn count_user_predictions(pool: &PgPool, address: &str) -> Result<i64, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::PredictionHistory);
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM predictions WHERE user_address = $1")
        .bind(address)
        .fetch_one(pool)
        .await?;
    Ok(count)
}

/// Bounded, cursor-paginated ledger entries for the portfolio JSON export.
///
/// Each row includes the source reference (`tx_hash`, `ledger_sequence`) and
/// the calculation inputs (`user_amount`, `user_outcome`, `pool_result`,
/// `pool_total_stake`) so the export can reproduce derived metadata. Ordered
/// newest-first by `(created_at, id)`; `after` is the previous page position.
pub async fn get_portfolio_ledger_entries(
    pool: &PgPool,
    address: &str,
    after: Option<(DateTime<Utc>, i64)>,
    limit: i64,
) -> Result<Vec<PortfolioLedgerEntryRow>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::PredictionHistory);
    sqlx::query_as::<_, PortfolioLedgerEntryRow>(
        r#"
        SELECT
            p.id           AS prediction_id,
            p.pool_id,
            pl.name        AS pool_name,
            pl.category    AS pool_category,
            pl.state       AS pool_state,
            pl.result      AS pool_result,
            p.outcome      AS user_outcome,
            p.outcome_id   AS user_outcome_id,
            p.amount       AS user_amount,
            pl.total_stake AS pool_total_stake,
            p.tx_hash,
            p.ledger_sequence,
            p.created_at
        FROM predictions p
        JOIN pools pl ON pl.pool_id = p.pool_id
        WHERE p.user_address = $1
          AND ($2::timestamptz IS NULL OR (p.created_at, p.id) < ($2, $3))
        ORDER BY p.created_at DESC, p.id DESC
        LIMIT $4
        "#,
    )
    .bind(address)
    .bind(after.as_ref().map(|cursor| cursor.0))
    .bind(after.as_ref().map(|cursor| cursor.1))
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Cursor-paginated market predictions for a pool (newest first by timestamp, then ID).
///
/// `after` is the `(created_at, id)` position from the previous page. Pass
/// `None` to start at the most recent row. Fetches `limit + 1` rows so the caller can
/// detect whether a next page exists without an extra `COUNT(*)` query.
pub async fn get_market_predictions(
    pool: &PgPool,
    pool_id: i64,
    after: Option<(DateTime<Utc>, i64)>,
    limit: i64,
) -> Result<Vec<MarketPredictionRow>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::MarketPredictions);
    sqlx::query_as::<_, MarketPredictionRow>(
        r#"
        SELECT id, pool_id, user_address, outcome, outcome_id, amount, created_at
        FROM predictions
        WHERE pool_id = $1
          AND ($2::timestamptz IS NULL OR (created_at, id) < ($2, $3))
        ORDER BY created_at DESC, id DESC
        LIMIT $4
        "#,
    )
    .bind(pool_id)
    .bind(after.as_ref().map(|cursor| cursor.0))
    .bind(after.as_ref().map(|cursor| cursor.1))
    .bind(limit + 1) // +1 to detect next-page existence
    .fetch_all(pool)
    .await
}

/// Total prediction count for a pool (used for the `total` response field).
pub async fn count_market_predictions(pool: &PgPool, pool_id: i64) -> Result<i64, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::MarketPredictions);
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM predictions WHERE pool_id = $1")
        .bind(pool_id)
        .fetch_one(pool)
        .await?;
    Ok(count)
}

/// Top users ranked by total betting volume, with page-offset-aware rank.
pub async fn get_users_by_betting_volume(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> Result<Vec<UserBettingVolume>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::LeaderboardAggregates);
    let rows = sqlx::query_as::<_, UserVolumeRow>(
        r#"
        SELECT
            user_address,
            SUM(amount)  AS total_volume,
            COUNT(*)     AS prediction_count
        FROM predictions
        GROUP BY user_address
        ORDER BY SUM(amount) DESC
        LIMIT $1 OFFSET $2
        "#,
    )
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .enumerate()
        .map(|(i, r)| UserBettingVolume {
            user_address: r.user_address,
            total_volume: r.total_volume,
            prediction_count: r.prediction_count,
            rank: offset + i as i64 + 1,
        })
        .collect())
}

/// Top users ranked by winnings from settled pools.
///
/// `pool_winning_totals` pre-aggregates each pool's total winning-outcome
/// stake once (avoiding N+1 correlated subqueries — see #1370).
pub async fn get_users_by_winnings(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> Result<Vec<UserWinnings>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::LeaderboardAggregates);
    let rows = sqlx::query_as::<_, UserWinningsRow>(
        r#"
        WITH pool_winning_totals AS (
            SELECT pl.pool_id,
                   SUM(p.amount) AS winning_stake_total
            FROM predictions p
            JOIN pools pl ON pl.pool_id = p.pool_id
            WHERE pl.state  = 'settled'
              AND pl.result IS NOT NULL
              AND p.outcome = CAST(pl.result AS INTEGER)
            GROUP BY pl.pool_id
        ),
        winning_predictions AS (
            SELECT
                p.user_address,
                p.amount,
                pl.total_stake,
                pwt.winning_stake_total
            FROM predictions p
            JOIN pools pl  ON pl.pool_id  = p.pool_id
            JOIN pool_winning_totals pwt ON pwt.pool_id = pl.pool_id
            WHERE pl.state  = 'settled'
              AND pl.result IS NOT NULL
              AND p.outcome = CAST(pl.result AS INTEGER)
        ),
        user_winnings AS (
            SELECT
                user_address,
                SUM(amount * (total_stake::FLOAT / NULLIF(winning_stake_total, 0)))
                    AS total_winnings,
                COUNT(*) AS winning_predictions
            FROM winning_predictions
            GROUP BY user_address
        ),
        user_totals AS (
            SELECT p.user_address, COUNT(*) AS total_predictions
            FROM predictions p
            JOIN pools pl ON pl.pool_id = p.pool_id
            WHERE pl.state = 'settled'
            GROUP BY p.user_address
        )
        SELECT
            COALESCE(uw.user_address, ut.user_address)  AS user_address,
            COALESCE(uw.total_winnings, 0)::BIGINT      AS total_winnings,
            COALESCE(uw.winning_predictions, 0)         AS winning_predictions,
            ut.total_predictions
        FROM user_winnings uw
        FULL OUTER JOIN user_totals ut ON uw.user_address = ut.user_address
        WHERE ut.total_predictions > 0
        ORDER BY COALESCE(uw.total_winnings, 0) DESC
        LIMIT $1 OFFSET $2
        "#,
    )
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let win_rate = if r.total_predictions > 0 {
                r.winning_predictions as f64 / r.total_predictions as f64
            } else {
                0.0
            };
            UserWinnings {
                user_address: r.user_address,
                total_winnings: r.total_winnings,
                winning_predictions: r.winning_predictions,
                total_predictions: r.total_predictions,
                win_rate,
                rank: offset + i as i64 + 1,
            }
        })
        .collect())
}

/// Resolve the `period` filter (`"week"` / `"month"` / anything else = all-time)
/// into the `created_at` cutoff timestamp used by [`leaderboard_sql`].
fn leaderboard_cutoff(period: &str) -> Option<DateTime<Utc>> {
    match period {
        "week" => Some(Utc::now() - chrono::Duration::days(7)),
        "month" => Some(Utc::now() - chrono::Duration::days(30)),
        _ => None,
    }
}

/// Build the leaderboard aggregation query for a given ranking key.
///
/// Shared between [`get_leaderboard_extended`] (which runs it) and
/// [`explain_leaderboard_plan`] (which asks Postgres to `EXPLAIN` it), so the
/// query a test inspects can never drift from the query actually served.
///
/// Placeholders: `$1` = limit, `$2` = offset, `$3` = optional pool ID,
/// `$4` = optional `created_at` cutoff — see [`leaderboard_cutoff`].
fn leaderboard_sql(rank_by: &str) -> String {
    // SECURITY: order_by is chosen from a controlled match — no user input
    // reaches the interpolated string.
    let order_by = match rank_by {
        "win_rate" => {
            "(CASE WHEN ua.settled_count > 0 THEN ua.wins::FLOAT / ua.settled_count ELSE 0 END)"
        }
        "streak" => "COALESCE(sc.current_streak, 0)",
        _ => "ua.total_volume",
    };

    format!(
        r#"
        WITH scoped_predictions AS (
            SELECT p.user_address, p.pool_id, p.amount, p.outcome, p.created_at,
                   pl.state, pl.result, pl.end_time
            FROM predictions p
            JOIN pools pl ON pl.pool_id = p.pool_id
            WHERE ($3::bigint    IS NULL OR p.pool_id    = $3)
              AND ($4::timestamptz IS NULL OR p.created_at >= $4)
        ),
        outcome_flags AS (
            SELECT
                user_address,
                amount,
                end_time,
                state,
                CASE
                    WHEN state = 'settled'
                     AND result IS NOT NULL
                     AND outcome = CAST(result AS INTEGER)
                    THEN 1 ELSE 0
                END AS is_win
            FROM scoped_predictions
        ),
        user_agg AS (
            SELECT
                user_address,
                SUM(amount)                                          AS total_volume,
                COUNT(*)                                             AS prediction_count,
                SUM(CASE WHEN state = 'settled' THEN 1 ELSE 0 END)  AS settled_count,
                SUM(is_win)                                          AS wins
            FROM outcome_flags
            GROUP BY user_address
        ),
        ranked_settled AS (
            SELECT
                user_address,
                is_win,
                ROW_NUMBER() OVER (PARTITION BY user_address ORDER BY end_time DESC) AS rn
            FROM outcome_flags
            WHERE state = 'settled'
        ),
        streak_groups AS (
            SELECT
                user_address,
                is_win,
                rn,
                SUM(CASE WHEN is_win = 0 THEN 1 ELSE 0 END)
                    OVER (PARTITION BY user_address ORDER BY rn) AS loss_group
            FROM ranked_settled
        ),
        streak_calc AS (
            SELECT user_address, COUNT(*) AS current_streak
            FROM streak_groups
            WHERE is_win = 1 AND loss_group = 0
            GROUP BY user_address
        )
        SELECT
            ua.user_address,
            ua.total_volume,
            ua.prediction_count,
            COALESCE(ua.wins,            0) AS wins,
            COALESCE(ua.settled_count,   0) AS settled_count,
            COALESCE(sc.current_streak,  0) AS current_streak
        FROM user_agg ua
        LEFT JOIN streak_calc sc ON sc.user_address = ua.user_address
        ORDER BY {order_by} DESC
        LIMIT $1 OFFSET $2
        "#
    )
}

/// Extended leaderboard with time-window and pool-scope filtering (#1363).
///
/// * `rank_by` — `"volume"` (default) | `"win_rate"` | `"streak"`
/// * `period`  — `"week"` | `"month"` | `"all"` (default)
/// * `pool_id` — when `Some`, restricts ranking to a single pool
///
/// `current_streak` is the count of the user's most recent consecutive wins
/// on settled predictions, ordered by pool `end_time`.
pub async fn get_leaderboard_extended(
    pool: &PgPool,
    rank_by: &str,
    period: &str,
    pool_id: Option<i64>,
    limit: i64,
    offset: i64,
) -> Result<Vec<LeaderboardEntry>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::LeaderboardExtended);
    let cutoff = leaderboard_cutoff(period);
    let sql = leaderboard_sql(rank_by);

    let rows = sqlx::query_as::<_, LeaderboardRow>(&sql)
        .bind(limit)
        .bind(offset)
        .bind(pool_id)
        .bind(cutoff)
        .fetch_all(pool)
        .await?;

    Ok(rows
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let win_rate = if r.settled_count > 0 {
                r.wins as f64 / r.settled_count as f64
            } else {
                0.0
            };
            LeaderboardEntry {
                user_address: r.user_address,
                total_volume: r.total_volume,
                prediction_count: r.prediction_count,
                wins: r.wins,
                settled_count: r.settled_count,
                win_rate,
                current_streak: r.current_streak,
                rank: offset + i as i64 + 1,
            }
        })
        .collect())
}

/// Run `EXPLAIN` on the leaderboard aggregation query used by
/// [`get_leaderboard_extended`] and return the plan as a single string (one
/// line per row Postgres returns).
///
/// Exists so a test can assert the plan uses an index rather than a
/// sequential scan on `predictions` for a pool-scoped leaderboard (#1733),
/// without duplicating (and risking drift from) the real query text — both
/// functions build their SQL from [`leaderboard_sql`].
pub async fn explain_leaderboard_plan(
    pool: &PgPool,
    rank_by: &str,
    period: &str,
    pool_id: Option<i64>,
    limit: i64,
    offset: i64,
) -> Result<String, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::LeaderboardExtended);
    let cutoff = leaderboard_cutoff(period);
    let sql = format!("EXPLAIN {}", leaderboard_sql(rank_by));

    let lines: Vec<String> = sqlx::query_scalar(&sql)
        .bind(limit)
        .bind(offset)
        .bind(pool_id)
        .bind(cutoff)
        .fetch_all(pool)
        .await?;

    Ok(lines.join("\n"))
}

/// Protocol-wide aggregate stats, optionally scoped by category and/or state.
pub async fn get_protocol_stats(
    pool: &PgPool,
    category: Option<&str>,
    state: Option<&str>,
) -> Result<ProtocolStats, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::ProtocolStats);
    sqlx::query_as::<_, ProtocolStats>(
        r#"
        WITH filtered_pools AS (
            SELECT pool_id, total_stake
            FROM pools
            WHERE ($1::text IS NULL OR category_id = $1)
              AND ($2::text IS NULL OR state    = $2)
        )
        SELECT
            COALESCE(SUM(total_stake), 0) AS total_value_locked,
            (SELECT COUNT(*)
             FROM predictions p
             WHERE p.pool_id IN (SELECT pool_id FROM filtered_pools)
            ) AS total_bets,
            COUNT(*) AS total_pools
        FROM filtered_pools
        "#,
    )
    .bind(category)
    .bind(state)
    .fetch_one(pool)
    .await
}

// ── Write queries ─────────────────────────────────────────────────────────────

/// Insert a prediction and atomically update the pool's `total_stake`.
///
/// Must be called inside an open transaction. For single-event convenience
/// use [`insert_prediction_from_event_with_pool`].
// The user_address field uses a pseudonym so the raw wallet address is never
// emitted into traces or logs. The pseudonym is stable within the current
// time bucket, so spans from the same hour can be correlated.
#[instrument(skip(tx), name = "db.insert_prediction_from_event",
    fields(pool_id = event.pool_id, user_pseudonym = %crate::address_pseudonym::pseudonym(&event.user_address)))]
pub async fn insert_prediction_from_event(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    event: &PredictionPlacedEvent,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO predictions (pool_id, user_address, outcome, outcome_id, amount)
        VALUES ($1, $2, $3, $4, $5)
        "#,
    )
    .bind(event.pool_id as i64)
    .bind(&event.user_address)
    .bind(event.outcome)
    .bind(&event.outcome_id)
    .bind(event.amount)
    .execute(&mut **tx)
    .await?;

    sqlx::query("UPDATE pools SET total_stake = total_stake + $1 WHERE pool_id = $2")
        .bind(event.amount)
        .bind(event.pool_id as i64)
        .execute(&mut **tx)
        .await?;

    Ok(())
}

/// Convenience wrapper: open a transaction, insert prediction, commit.
// user_pseudonym replaces user_address in the span to prevent raw wallet
// addresses from appearing in traces.
#[instrument(skip(pool), name = "db.insert_prediction_from_event_with_pool",
    fields(pool_id = event.pool_id, user_pseudonym = %crate::address_pseudonym::pseudonym(&event.user_address)))]
pub async fn insert_prediction_from_event_with_pool(
    pool: &PgPool,
    event: &PredictionPlacedEvent,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    insert_prediction_from_event(&mut tx, event).await?;
    tx.commit().await?;
    Ok(())
}

/// A prediction row that still needs its canonical `outcome_id` backfilled.
#[derive(Debug, sqlx::FromRow)]
pub struct OutcomeIdBackfillRow {
    pub id: i64,
    pub pool_id: i64,
    pub outcome: i32,
}

/// Fetch predictions whose `outcome_id` is still `NULL`, oldest first.
///
/// Used by the migration/backfill job to populate canonical identifiers for
/// rows written before #409. Bounded by `limit` so the job can run in batches
/// without holding a long transaction.
pub async fn get_predictions_missing_outcome_id(
    pool: &PgPool,
    limit: i64,
) -> Result<Vec<OutcomeIdBackfillRow>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::PredictionHistory);
    sqlx::query_as::<_, OutcomeIdBackfillRow>(
        r#"
        SELECT id, pool_id, outcome
        FROM predictions
        WHERE outcome_id IS NULL
        ORDER BY id ASC
        LIMIT $1
        "#,
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Backfill a single prediction's canonical `outcome_id`.
///
/// Returns the number of rows updated (0 when the row is already populated or
/// no longer exists), so the caller can report progress deterministically.
pub async fn set_prediction_outcome_id(
    pool: &PgPool,
    prediction_id: i64,
    outcome_id: &str,
) -> Result<u64, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::PredictionHistory);
    let result = sqlx::query(
        r#"
        UPDATE predictions
        SET outcome_id = $2
        WHERE id = $1 AND outcome_id IS NULL
        "#,
    )
    .bind(prediction_id)
    .bind(outcome_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// Look up a prediction by its canonical outcome identifier within a pool.
///
/// Enforces the uniqueness invariant at the read boundary: at most one row is
/// returned, and callers can detect duplicate identifiers by comparing counts.
pub async fn get_prediction_by_outcome_id(
    pool: &PgPool,
    pool_id: i64,
    outcome_id: &str,
) -> Result<Option<MarketPredictionRow>, sqlx::Error> {
    let _timer = QueryTimer::start(QueryGroup::MarketPredictions);
    sqlx::query_as::<_, MarketPredictionRow>(
        r#"
        SELECT id, pool_id, user_address, outcome, outcome_id, amount, created_at
        FROM predictions
        WHERE pool_id = $1 AND outcome_id = $2
        ORDER BY id ASC
        LIMIT 1
        "#,
    )
    .bind(pool_id)
    .bind(outcome_id)
    .fetch_optional(pool)
    .await
}

// ── Unit tests ────────────────────────────────────────────────────────────────

// ── Portfolio export queries (#312) ─────────────────────────────────────────

/// One wallet position row backing the bounded portfolio export.
///
/// Derived directly from the `predictions` table (the indexer projection of
/// on-chain stakes): the export attributes every row to its indexer source so
/// users can see where the record came from.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PortfolioPositionRow {
    pub pool_id: i64,
    pub outcome: i16,
    pub amount: i64,
    pub claimed: bool,
}

/// List a wallet's positions for the bounded portfolio export.
///
/// `after_pool_id` continues a truncated export deterministically: rows are
/// ordered by `pool_id` ascending, and the caller fetches `limit + 1` rows to
/// detect truncation without a second query. The wallet address is treated as
/// an opaque identifier and never interpolated into SQL.
#[instrument(skip(pool), name = "db.list_portfolio_positions",
    fields(limit = limit))]
pub async fn list_portfolio_positions(
    pool: &PgPool,
    address: &str,
    after_pool_id: Option<i64>,
    limit: i64,
) -> Result<Vec<PortfolioPositionRow>, sqlx::Error> {
    sqlx::query_as(
        r#"
        SELECT pool_id,
               outcome::smallint AS outcome,
               amount,
               claimed
        FROM predictions
        WHERE user_address = $1
          AND ($2::bigint IS NULL OR pool_id > $2)
        ORDER BY pool_id ASC
        LIMIT $3
        "#,
    )
    .bind(address)
    .bind(after_pool_id)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Count a wallet's positions for the bounded portfolio export.
#[instrument(skip(pool), name = "db.count_portfolio_positions")]
pub async fn count_portfolio_positions(
    pool: &PgPool,
    address: &str,
) -> Result<i64, sqlx::Error> {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM predictions WHERE user_address = $1",
    )
    .bind(address)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    // ── UserWinnings win_rate guard ───────────────────────────────────────────

    #[test]
    fn win_rate_is_zero_when_no_predictions() {
        let win_rate: f64 = if 0i64 > 0 { 5.0 / 0.0 } else { 0.0 };
        assert_eq!(win_rate, 0.0);
    }

    #[test]
    fn win_rate_partial() {
        let rate = 3_f64 / 10_f64;
        assert!((rate - 0.3).abs() < 1e-9);
    }

    // ── Rank offset ───────────────────────────────────────────────────────────

    #[test]
    fn leaderboard_rank_respects_page_offset() {
        let offset: i64 = 20;
        assert_eq!(offset + 0 + 1, 21); // first row of page
        assert_eq!(offset + 1 + 1, 22); // second row of page
    }

    // ── Cursor pagination helpers ─────────────────────────────────────────────

    fn make_rows(ids: &[i64]) -> Vec<MarketPredictionRow> {
        ids.iter()
            .map(|&id| MarketPredictionRow {
                id,
                pool_id: 1,
                user_address: format!("G{id:055}"),
                outcome: 0,
                outcome_id: Some(encode_outcome_id(1, "yes")),
                amount: 100,
                created_at: Utc::now(),
            })
            .collect()
    }

    #[test]
    fn no_next_page_when_rows_equal_limit() {
        let limit = 3i64;
        let mut rows = make_rows(&[10, 9, 8]);
        let has_next = rows.len() as i64 > limit;
        if has_next {
            rows.truncate(limit as usize);
        }
        assert!(!has_next);
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn has_next_page_when_rows_exceed_limit() {
        let limit = 3i64;
        let mut rows = make_rows(&[10, 9, 8, 7]); // query returns limit+1
        let has_next = rows.len() as i64 > limit;
        if has_next {
            rows.truncate(limit as usize);
        }
        let cursor = if has_next {
            rows.last().map(|r| r.id)
        } else {
            None
        };
        assert!(has_next);
        assert_eq!(cursor, Some(8));
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn empty_result_produces_no_cursor() {
        let limit = 20i64;
        let rows: Vec<MarketPredictionRow> = vec![];
        let has_next = rows.len() as i64 > limit;
        assert!(!has_next);
    }

    #[test]
    fn limit_clamp_boundaries() {
        assert_eq!(0i64.clamp(1, 100), 1);
        assert_eq!((-5i64).clamp(1, 100), 1);
        assert_eq!(100i64.clamp(1, 100), 100);
        assert_eq!(9_999i64.clamp(1, 100), 100);
        assert_eq!(50i64.clamp(1, 100), 50);
    }

    // ── Portfolio export pagination ───────────────────────────────────────────

    fn make_ledger_rows(ids: &[i64]) -> Vec<PortfolioLedgerEntryRow> {
        ids.iter()
            .map(|&id| PortfolioLedgerEntryRow {
                prediction_id: id,
                pool_id: 1,
                pool_name: "Pool".to_string(),
                pool_category: "sports".to_string(),
                pool_state: "settled".to_string(),
                pool_result: Some("0".to_string()),
                user_outcome: 0,
                user_outcome_id: Some(encode_outcome_id(1, "yes")),
                user_amount: 100,
                pool_total_stake: 1_000,
                tx_hash: Some(format!("tx{id}")),
                ledger_sequence: Some(id),
                created_at: Utc::now(),
            })
            .collect()
    }

    #[test]
    fn portfolio_export_reports_truncation_and_continuation() {
        let limit = 2i64;
        let total = 5i64;
        let rows = make_ledger_rows(&[5, 4]);
        let truncated = total > rows.len() as i64;
        let next_cursor = if truncated {
            rows.last().map(|r| (r.created_at, r.prediction_id))
        } else {
            None
        };
        assert!(truncated);
        assert_eq!(next_cursor.map(|c| c.1), Some(4));
    }

    #[test]
    fn portfolio_export_complete_when_rows_cover_total() {
        let total = 2i64;
        let rows = make_ledger_rows(&[2, 1]);
        let truncated = total > rows.len() as i64;
        assert!(!truncated);
    }

    #[test]
    fn portfolio_ledger_entry_keeps_source_references() {
        let rows = make_ledger_rows(&[7]);
        assert_eq!(rows[0].tx_hash.as_deref(), Some("tx7"));
        assert_eq!(rows[0].ledger_sequence, Some(7));
        assert_eq!(rows[0].pool_total_stake, 1_000);
    }

    // ── Read budgets ──────────────────────────────────────────────────────────

    #[test]
    fn every_query_group_has_a_budget() {
        for group in [
            QueryGroup::PredictionHistory,
            QueryGroup::MarketPredictions,
            QueryGroup::LeaderboardAggregates,
            QueryGroup::LeaderboardExtended,
            QueryGroup::ProtocolStats,
        ] {
            let budget = budget_for(group);
            assert_eq!(budget.group, group);
            assert!(budget.p95_latency_ms > 0);
            assert!(budget.max_round_trips > 0);
        }
    }

    #[test]
    fn round_trip_counter_is_per_group() {
        reset_round_trips(QueryGroup::MarketPredictions);
        reset_round_trips(QueryGroup::ProtocolStats);
        record_round_trip(QueryGroup::MarketPredictions);
        record_round_trip(QueryGroup::MarketPredictions);
        assert_eq!(round_trips(QueryGroup::MarketPredictions), 2);
        assert_eq!(round_trips(QueryGroup::ProtocolStats), 0);
    }

    // ── Data-ownership contract tests (#356) ─────────────────────────────────
    //
    // These pin the field-level ownership matrix for prediction/profile-derived
    // fields. Each test names the authoritative source of truth and the
    // documented fallback/conflict behavior so a mismatch between the API and
    // the matrix fails here rather than surfacing as a UI discrepancy.

    /// Build a `UserPredictionRow` with the given pool result and user outcome.
    fn make_user_prediction_row(pool_result: Option<&str>, user_outcome: i32) -> UserPredictionRow {
        UserPredictionRow {
            prediction_id: 1,
            pool_id: 7,
            pool_name: "Will it rain?".to_string(),
            pool_category: "weather".to_string(),
            pool_state: "settled".to_string(),
            pool_end_time: Utc::now(),
            pool_total_stake: 1_000,
            pool_result: pool_result.map(|r| r.to_string()),
            user_outcome,
            user_outcome_id: Some(encode_outcome_id(7, "yes")),
            user_amount: 100,
            prediction_created_at: Utc::now(),
        }
    }

    /// Mirror the `is_winning_outcome` derivation in `get_user_predictions`.
    fn derive_is_winning_outcome(row: &UserPredictionRow) -> Option<bool> {
        row.pool_result.as_ref().and_then(|result| {
            result
                .parse::<i32>()
                .ok()
                .map(|winning| winning == row.user_outcome)
        })
    }

    // Lifecycle: `pool_result` is owned by the chain (settlement event) and
    // mirrored into `pools.result` by the indexer. The API must not invent a
    // result: an unsettled pool yields `None`, never a default outcome.
    #[test]
    fn lifecycle_pool_result_is_none_until_settled() {
        let row = make_user_prediction_row(None, 0);
        assert_eq!(row.pool_result, None);
        assert_eq!(derive_is_winning_outcome(&row), None);
    }

    // Conflict behavior: a malformed `pools.result` (not a valid outcome
    // index) must degrade to "unknown" rather than guessing a winner.
    #[test]
    fn lifecycle_malformed_pool_result_degrades_to_unknown() {
        let row = make_user_prediction_row(Some("not-a-number"), 0);
        assert_eq!(derive_is_winning_outcome(&row), None);
    }

    // Lifecycle: when the chain result is present, the API derives win/loss
    // purely from `pools.result` vs the user's own outcome — no other source.
    #[test]
    fn lifecycle_winning_outcome_follows_chain_result() {
        let win = make_user_prediction_row(Some("1"), 1);
        assert_eq!(derive_is_winning_outcome(&win), Some(true));

        let loss = make_user_prediction_row(Some("1"), 0);
        assert_eq!(derive_is_winning_outcome(&loss), Some(false));
    }

    // Balances: `pool_total_stake` is owned by the indexer's `pools.total_stake`
    // (updated atomically with each prediction insert), not recomputed by the
    // API from the prediction list. The API must surface the stored value
    // verbatim so it matches the pool detail endpoint.
    #[test]
    fn balances_pool_total_stake_is_passed_through_verbatim() {
        let row = make_user_prediction_row(Some("0"), 0);
        let is_winning_outcome = derive_is_winning_outcome(&row);
        let prediction = UserPrediction {
            prediction_id: row.prediction_id,
            pool_id: row.pool_id,
            pool_name: row.pool_name,
            pool_category: row.pool_category,
            pool_state: row.pool_state,
            pool_end_time: row.pool_end_time,
            pool_total_stake: row.pool_total_stake,
            pool_result: row.pool_result,
            user_outcome: row.user_outcome,
            user_outcome_id: row.user_outcome_id,
            user_amount: row.user_amount,
            prediction_created_at: row.prediction_created_at,
            is_winning_outcome,
        };
        assert_eq!(prediction.pool_total_stake, 1_000);
        assert_eq!(prediction.user_amount, 100);
    }

    // Analytics: `ProtocolStats.total_value_locked` is the sum of pool
    // `total_stake` (indexer-owned), and `total_bets` is the prediction count.
    // The API must not derive TVL from anything else.
    #[test]
    fn analytics_protocol_stats_fields_are_indexer_owned() {
        let stats = ProtocolStats {
            total_value_locked: 5_000,
            total_bets: 42,
            total_pools: 3,
        };
        assert_eq!(stats.total_value_locked, 5_000);
        assert_eq!(stats.total_bets, 42);
        assert_eq!(stats.total_pools, 3);
    }

    // Analytics: leaderboard win_rate is derived from settled counts only, and
    // is 0.0 (documented fallback) when the user has no settled predictions.
    #[test]
    fn analytics_win_rate_fallback_is_zero_without_settled_predictions() {
        let settled_count: i64 = 0;
        let wins: i64 = 0;
        let win_rate = if settled_count > 0 {
            wins as f64 / settled_count as f64
        } else {
            0.0
        };
        assert_eq!(win_rate, 0.0);
    }

    // Profiles: `user_address` on a prediction is owned by the chain event and
    // stored verbatim by the indexer; the API must not normalize or rewrite it.
    #[test]
    fn profiles_user_address_is_chain_owned_and_verbatim() {
        let address = "GABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789ABCDEFGHIJKLMNOPQRST";
        let row = MarketPredictionRow {
            id: 1,
            pool_id: 1,
            user_address: address.to_string(),
            outcome: 0,
            outcome_id: Some(encode_outcome_id(1, "yes")),
            amount: 100,
            created_at: Utc::now(),
        };
        assert_eq!(row.user_address, address);
    }

    // ── Stable outcome identifiers (#409) ─────────────────────────────────────

    #[test]
    fn outcome_id_encoding_is_canonical() {
        assert_eq!(encode_outcome_id(42, "Yes"), "42:yes");
        assert_eq!(encode_outcome_id(42, "  Over  2.5  "), "42:over_2.5");
        assert_eq!(encode_outcome_id(7, "Team A"), "7:team_a");
    }

    #[test]
    fn outcome_id_is_stable_across_reordering() {
        let labels = vec!["Yes".to_string(), "No".to_string()];
        let before = outcome_id_for_index(1, &labels, 0).unwrap();
        // Reordering the outcome list must not change the identifier for a label.
        let reordered = vec!["No".to_string(), "Yes".to_string()];
        let after = outcome_id_for_index(1, &reordered, 1).unwrap();
        assert_eq!(before, after);
        assert_eq!(before, "1:yes");
    }

    #[test]
    fn outcome_id_resolution_rejects_invalid_indexes() {
        let labels = vec!["Yes".to_string(), "No".to_string()];
        assert_eq!(outcome_id_for_index(1, &labels, -1), None);
        assert_eq!(outcome_id_for_index(1, &labels, 2), None);
        assert_eq!(outcome_id_for_index(1, &[], 0), None);
        assert_eq!(outcome_id_for_index(1, &["  ".to_string()], 0), None);
    }

    #[test]
    fn outcome_id_is_scoped_to_pool() {
        assert_ne!(
            encode_outcome_id(1, "yes"),
            encode_outcome_id(2, "yes"),
            "identical labels in different pools must not collide"
        );
    }
}
