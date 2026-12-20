//! Database connection management and query modules.
//! Database connection management and query modules.
//!
//! This module provides:
//! - Connection pool creation with retry and exponential backoff
//! - Domain-specific repository modules (`pools`, `predictions`, `referrals`)
//! - Connection pool metrics collection
//!
//! All public items from sub-modules are re-exported at the `crate::db` level
//! so existing callers (`crate::db::get_active_pools`, etc.) continue to work
//! without any changes.

pub mod checkpoints;
pub mod event_projection;

mod pools;
pub mod predictions;
mod referrals;
pub mod market_history;
pub mod market_history_archive;
pub mod discussions;
pub mod outbox;
pub mod metrics;
pub mod portfolio_exports;
pub mod portfolio_ledger;
pub mod portfolio_pnl;
pub mod portfolio_snapshots;
pub mod protocol_revenue;

// ── Re-export every public item from each repository module ──────────────────
// This keeps the `crate::db::*` call surface identical to the original
// monolithic file — no changes needed in routes, workers, or other callers.

pub use checkpoints::{
    load_checkpoint,
    resolve_startup_checkpoint,
    save_checkpoint,
    save_checkpoint_tx,
    CheckpointStatus,
    DEFAULT_LISTENER_ID,
};

pub use pools::{
    // Types
    CreatorStats,
    OutcomeOdds,
    PoolCreatedEvent,
    PoolDetails,
    PoolRow,
    PoolTemplate,
    PoolWithOdds,
    // Pool queries
    cancel_pool_in_db,
    count_pools_with_filters,
    get_active_pools,
    get_pool_by_id,
    get_pool_outcome_stakes,
    get_pool_with_odds,
    get_pools_with_filters,
    insert_pool_from_event,
    insert_pool_from_event_tx,
    // Business logic
    calculate_odds,
    // Creator incentives
    calculate_creator_incentive,
    get_creator_stats,
    is_creator_reward_eligible,
    pay_creator_incentive,
    record_pool_created_for_creator,
    resolve_pool_in_db,
    // Pool templates
    advance_pool_template,
    create_pool_template,
    get_due_pool_templates,
    list_pool_templates,
};

pub use predictions::{
    // Types
    LeaderboardEntry,
    MarketPredictionRow,
    PortfolioPositionRow,
    PredictionHistoryRow,
    PredictionPlacedEvent,
    ProtocolStats,
    UserBettingVolume,
    UserPrediction,
    UserWinnings,
    // Prediction queries
    count_market_predictions,
    count_portfolio_positions,
    explain_leaderboard_plan,
    get_leaderboard_extended,
    get_market_predictions,
    get_protocol_stats,
    get_user_prediction_history,
    get_user_predictions,
    get_users_by_betting_volume,
    get_users_by_winnings,
    insert_prediction_from_event,
    insert_prediction_from_event_with_pool,
    list_portfolio_positions,
};

pub use referrals::{
    // Types
    ReferralEarningRow,
    ReferralPaidEvent,
    // Referral queries
    get_referral_earnings,
    insert_referral_from_event,
    insert_referrals_bulk,
    insert_referrals_bulk_tx,
};

pub use event_projection::{
    project_event_tx, project_events, ContractEvent, EventKey, ProjectedEvent, ProjectionSummary,
};

pub use outbox::{ClaimedNotification, NotificationIntent};

pub use portfolio_ledger::{
    explain_wallet_activity_plan, get_wallet_activity, ActivityCursor, ActivityEvent,
    IndexingStatus, WalletActivityItem, WalletActivityPage, DEFAULT_ACTIVITY_PAGE_SIZE,
    MAX_ACTIVITY_PAGE_SIZE,
};

pub use portfolio_pnl::{
    calculate_portfolio_pnl, calculate_position_pnl, MissingInputReason, PoolLifecycle,
    PortfolioPnl, PositionInputs, PositionPnl, PNL_MODEL_VERSION,
};

pub use portfolio_snapshots::{
    explain_portfolio_snapshot_plan, generate_portfolio_snapshot, generate_portfolio_snapshot_at,
    PortfolioSnapshot, SnapshotError,
};

pub use portfolio_exports::{
    cancel_export, create_export, explain_export_rows_plan, get_export_artifact,
    get_export_status, run_next_export, ArtifactResult, CancelOutcome, ExportStatus,
    ExportStatusView, DEFAULT_ROW_LIMIT, DEFAULT_TIME_LIMIT_SECS, EXPORT_KIND, MAX_ROW_LIMIT,
    MAX_TIME_LIMIT_SECS,
};

pub use market_history::{
    bucket_cumulative_stake, bucket_count, floor_to_bucket, get_market_history, BucketWidth,
    MarketHistoryError, MarketHistoryPage, MarketValueSample, RawStakeEvent,
    MAX_BUCKETS_PER_QUERY,
};

pub use market_history_archive::{
    archive_market_history, restore_market_history_archive, ArchiveError,
};

pub use discussions::{
    create_comment, edit_comment, list_thread, report_comment, set_moderation_state,
    soft_delete_comment, Comment, CommentError, CommentReport, ModerationState, ThreadNode,
    DEFAULT_MAX_BODY_BYTES, DEFAULT_MAX_DEPTH, MAX_BODY_BYTES_LIMIT, MAX_DEPTH_LIMIT,
};

pub use protocol_revenue::{
    get_market_revenue, get_market_revenue_view, insert_protocol_revenue_event,
    insert_protocol_revenue_event_tx, list_market_revenue_events, reconcile_market_revenue,
    MarketRevenueEvent, MarketRevenueEventKind, MarketRevenueReconciliation,
    MarketRevenueSummary, MarketRevenueView, ProtocolRevenueError, RevenueReconciliationStatus,
};

use std::time::Duration;

use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tokio::time::sleep;
use tracing::{error, info, warn};

use crate::config::Config;

// ── Connection budget ─────────────────────────────────────────────────────────

/// Maximum number of PostgreSQL connections reserved for administration
/// (migrations, `psql` sessions, monitoring) on top of the service budget.
pub const ADMIN_CONNECTION_HEADROOM: u32 = 10;

/// Compute the global connection budget for a deployment.
///
/// The budget is the database's `max_connections` minus a fixed headroom for
/// administration. Every service pool must fit inside this budget so that
/// scaling or rolling deployments cannot exhaust the database.
pub fn global_connection_budget(db_max_connections: u32) -> u32 {
    db_max_connections.saturating_sub(ADMIN_CONNECTION_HEADROOM)
}

/// Error returned when a pool configuration would exceed the global budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionBudgetError {
    /// Connections requested by this pool.
    pub requested: u32,
    /// Total connections allowed across all services.
    pub budget: u32,
}

impl std::fmt::Display for ConnectionBudgetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pool max_connections ({}) exceeds global connection budget ({})",
            self.requested, self.budget
        )
    }
}

impl std::error::Error for ConnectionBudgetError {}

/// Validate that a pool requesting `requested` connections fits within the
/// global budget derived from `db_max_connections`.
pub fn check_connection_budget(
    requested: u32,
    db_max_connections: u32,
) -> Result<(), ConnectionBudgetError> {
    let budget = global_connection_budget(db_max_connections);
    if requested > budget {
        Err(ConnectionBudgetError { requested, budget })
    } else {
        Ok(())
    }
}

// ── Pool creation error ───────────────────────────────────────────────────────

/// Error returned when the database pool cannot be created after all retries.
#[derive(Debug)]
pub struct PoolCreationError {
    /// The last error encountered during connection attempts.
    pub last_error: sqlx::Error,
    /// Number of attempts made before giving up.
    pub attempts: u32,
}

impl std::fmt::Display for PoolCreationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "failed to create database pool after {} attempts: {}",
            self.attempts, self.last_error
        )
    }
}

impl std::error::Error for PoolCreationError {}

// ── Transient-error classification ───────────────────────────────────────────

/// Return `true` when `err` is a transient network/timeout error that is safe
/// to retry, or `false` for permanent failures (bad credentials, missing DB).
pub fn is_transient_error(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::PoolTimedOut => true,
        sqlx::Error::PoolClosed => false,
        sqlx::Error::Database(_) => false,
        sqlx::Error::Io(_) | sqlx::Error::Tls(_) => true,
        _ => false,
    }
}

// ── Pool creation with retry ──────────────────────────────────────────────────

/// Create a PostgreSQL connection pool, retrying transient failures with
/// exponential backoff.
///
/// Configuration knobs (`db_connect_max_attempts`, `db_connect_base_delay_ms`,
/// `db_connect_max_delay_ms`) are all validated at startup by
/// [`crate::config::Config::validate`].
pub async fn create_pool(config: &Config) -> Result<PgPool, PoolCreationError> {
    // Refuse to build a pool that would blow the global connection budget.
    if let Err(budget_err) =
        check_connection_budget(config.db_max_connections, config.db_max_connections)
    {
        error!(
            requested = budget_err.requested,
            budget = budget_err.budget,
            "refusing to create database pool: connection budget exceeded"
        );
        return Err(PoolCreationError {
            last_error: sqlx::Error::Configuration(Box::new(budget_err)),
            attempts: 0,
        });
    }

    let connect = || async {
        let future = PgPoolOptions::new()
            .max_connections(config.db_max_connections)
            .min_connections(config.db_min_connections)
            .acquire_timeout(Duration::from_secs(config.db_acquire_timeout_secs))
            .connect(&config.database_url);

        match tokio::time::timeout(Duration::from_secs(config.db_connect_timeout_secs), future)
            .await
        {
            Ok(result) => result,
            Err(_) => Err(sqlx::Error::PoolTimedOut),
        }
    };

    retry_pool_connection(
        config.db_connect_max_attempts,
        config.db_connect_base_delay_ms,
        config.db_connect_max_delay_ms,
        connect,
    )
    .await
}

// ── Request deadline propagation ──────────────────────────────────────────────

/// Error returned when a database operation is cancelled because the caller's
/// request deadline expired before the query completed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadlineExceeded {
    /// The remaining budget that was applied to the query, in milliseconds.
    pub budget_ms: u64,
}

impl std::fmt::Display for DeadlineExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "database operation cancelled: request deadline exceeded (budget {}ms)",
            self.budget_ms
        )
    }
}

impl std::error::Error for DeadlineExceeded {}

/// Convert a remaining request budget into a query timeout, returning `None`
/// when the budget is already exhausted.
///
/// A zero or negative remaining budget means the caller has no time left, so
/// the query must not be started at all.
pub fn query_timeout_from_budget(remaining: Duration) -> Option<Duration> {
    if remaining.is_zero() {
        None
    } else {
        Some(remaining)
    }
}

/// Run `op` bounded by the caller's remaining request budget.
///
/// The future is dropped (cancelling the in-flight query) as soon as the
/// budget expires, and a [`DeadlineExceeded`] error is returned so callers can
/// map it to a stable retryable response. If the budget is already exhausted
/// the operation is never polled.
pub async fn with_request_deadline<T, Fut, E>(
    remaining: Duration,
    op: Fut,
) -> Result<T, DeadlineError<E>>
where
    Fut: std::future::Future<Output = Result<T, E>>,
{
    let Some(timeout) = query_timeout_from_budget(remaining) else {
        return Err(DeadlineError::Deadline(DeadlineExceeded {
            budget_ms: remaining.as_millis() as u64,
        }));
    };

    match tokio::time::timeout(timeout, op).await {
        Ok(result) => result.map_err(DeadlineError::Operation),
        Err(_) => Err(DeadlineError::Deadline(DeadlineExceeded {
            budget_ms: timeout.as_millis() as u64,
        })),
    }
}

/// Outcome of [`with_request_deadline`]: either the operation's own error or a
/// deadline expiry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeadlineError<E> {
    /// The operation completed with its own error.
    Operation(E),
    /// The request budget expired and the operation was cancelled.
    Deadline(DeadlineExceeded),
}

impl<E: std::fmt::Display> std::fmt::Display for DeadlineError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeadlineError::Operation(err) => write!(f, "{err}"),
            DeadlineError::Deadline(err) => write!(f, "{err}"),
        }
    }
}

impl<E: std::fmt::Debug + std::fmt::Display> std::error::Error for DeadlineError<E> {}

// ── Readiness probe ───────────────────────────────────────────────────────────

/// Probe the database for readiness without blocking the caller for longer
/// than `timeout`. Returns `true` when a trivial query succeeds within budget.
///
/// This is intentionally separate from [`create_pool`]: liveness must not
/// depend on Postgres being reachable, and readiness must never trigger a
/// restart loop when the database is temporarily down.
pub async fn check_readiness(pool: &PgPool, timeout: Duration) -> bool {
    let probe = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(pool);
    matches!(tokio::time::timeout(timeout, probe).await, Ok(Ok(_)))
}

// ── Backoff maths ─────────────────────────────────────────────────────────────

/// Compute the delay in ms before attempt `attempt` (1-based) using
/// truncated binary-exponential backoff.
pub(crate) fn backoff_delay_ms(attempt: u32, base_delay_ms: u64, max_delay_ms: u64) -> u64 {
    let exponent = attempt.saturating_sub(1).min(31);
    let delay = base_delay_ms.saturating_mul(1u64 << exponent);
    delay.min(max_delay_ms)
}

// ── Retry loop ────────────────────────────────────────────────────────────────

async fn retry_pool_connection<Fut, F>(
    max_attempts: u32,
    base_delay_ms: u64,
    max_delay_ms: u64,
    mut op: F,
) -> Result<PgPool, PoolCreationError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<PgPool, sqlx::Error>>,
{
    let max_attempts = max_attempts.max(1);
    let mut last_error: Option<sqlx::Error> = None;

    for attempt in 1..=max_attempts {
        match op().await {
            Ok(pool) => {
                if attempt > 1 {
                    info!(
                        attempts = attempt,
                        "database connection established after retries"
                    );
                }
                return Ok(pool);
            }
            Err(err) => {
                let transient = is_transient_error(&err);

                if !transient {
                    error!(
                        attempt,
                        error = %err,
                        "database connection failed with unrecoverable error; aborting"
                    );
                    return Err(PoolCreationError {
                        last_error: err,
                        attempts: attempt,
                    });
                }

                if attempt < max_attempts {
                    let delay_ms = backoff_delay_ms(attempt, base_delay_ms, max_delay_ms);
                    warn!(
                        attempt,
                        max_attempts,
                        delay_ms,
                        error = %err,
                        "database connection failed; retrying"
                    );
                    last_error = Some(err);
                    if delay_ms > 0 {
                        sleep(Duration::from_millis(delay_ms)).await;
                    }
                } else {
                    last_error = Some(err);
                }
            }
        }
    }

    let last_error = last_error.expect("at least one error should exist after retry loop");
    error!(
        attempts = max_attempts,
        error = %last_error,
        "database connection retries exhausted"
    );
    Err(PoolCreationError {
        last_error,
        attempts: max_attempts,
    })
}

// ── Unit tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    };

    #[test]
    fn backoff_delay_is_exponential_and_capped() {
        assert_eq!(backoff_delay_ms(1, 200, 5_000), 200);
        assert_eq!(backoff_delay_ms(2, 200, 5_000), 400);
        assert_eq!(backoff_delay_ms(3, 200, 5_000), 800);
        assert_eq!(backoff_delay_ms(10, 200, 5_000), 5_000);
    }

    #[test]
    fn backoff_delay_with_zero_base_is_zero() {
        assert_eq!(backoff_delay_ms(1, 0, 5_000), 0);
        assert_eq!(backoff_delay_ms(5, 0, 5_000), 0);
    }

    #[test]
    fn backoff_delay_saturates_at_max() {
        assert_eq!(backoff_delay_ms(30, 100, 1_000), 1_000);
        assert_eq!(backoff_delay_ms(64, 1, 500), 500);
    }

    #[test]
    fn config_connect_timeout_is_independent_from_acquire_timeout() {
        let config = crate::config::Config::default_for_test();
        assert!(config.db_connect_timeout_secs > 0, "connect timeout must be > 0");
        assert!(config.db_acquire_timeout_secs > 0, "acquire timeout must be > 0");
    }

    #[test]
    fn global_budget_reserves_admin_headroom() {
        assert_eq!(global_connection_budget(100), 100 - ADMIN_CONNECTION_HEADROOM);
        assert_eq!(global_connection_budget(5), 0, "budget saturates at zero");
    }

    #[test]
    fn connection_budget_rejects_oversized_pool() {
        assert!(check_connection_budget(50, 100).is_ok());
        let err = check_connection_budget(200, 100).unwrap_err();
        assert_eq!(err.requested, 200);
        assert_eq!(err.budget, global_connection_budget(100));
        assert!(err.to_string().contains("exceeds global connection budget"));
    }

    #[tokio::test]
    async fn create_pool_refuses_unsafe_configuration() {
        let mut config = crate::config::Config::default_for_test();
        config.db_max_connections = config.db_max_connections.saturating_add(1_000);
        let result = create_pool(&config).await;
        let err = result.expect_err("oversized pool must be rejected");
        assert_eq!(err.attempts, 0, "budget check must fail before connecting");
    }

    #[test]
    fn is_transient_error_identifies_pool_timeout() {
        assert!(is_transient_error(&sqlx::Error::PoolTimedOut));
        assert!(!is_transient_error(&sqlx::Error::PoolClosed));
    }

    #[test]
    fn pool_creation_error_formats_last_error_and_attempts() {
        let err = PoolCreationError {
            last_error: sqlx::Error::PoolTimedOut,
            attempts: 5,
        };
        let msg = err.to_string();
        assert!(msg.contains("5 attempts"));
    }

    #[tokio::test]
    async fn retry_pool_connection_retries_on_transient_errors() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_clone = calls.clone();

        let result = retry_pool_connection(3, 0, 0, || async {
            calls_clone.fetch_add(1, Ordering::SeqCst);
            Err(sqlx::Error::PoolTimedOut)
        })
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.attempts, 3, "should retry all attempts on transient errors");
    }

    #[tokio::test]
    async fn retry_pool_connection_fails_fast_on_unrecoverable_error() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_clone = calls.clone();

        let result = retry_pool_connection(5, 0, 0, || async {
            calls_clone.fetch_add(1, Ordering::SeqCst);
            Err(sqlx::Error::PoolClosed)
        })
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.attempts, 1, "should fail after only one attempt for PoolClosed");
    }

    #[tokio::test]
    async fn readiness_probe_is_bounded_by_timeout() {
        // A pool pointing at an unroutable address must not hang the probe.
        let pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://invalid:invalid@127.0.0.1:1/none")
            .expect("lazy pool construction should not connect");
        let start = std::time::Instant::now();
        let ready = check_readiness(&pool, Duration::from_millis(100)).await;
        assert!(!ready, "unreachable database must report not ready");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "readiness probe must return within its timeout budget"
        );
    }

    #[test]
    fn notification_intent_is_constructed_with_pending_state() {
        let intent = NotificationIntent::new(
            "user-1",
            "pool_resolved",
            serde_json::json!({ "pool_id": "pool-1" }),
        );
        assert_eq!(intent.user_id, "user-1");
        assert_eq!(intent.kind, "pool_resolved");
        assert_eq!(intent.attempts, 0);
    }

    #[test]
    fn notification_intent_serializes_payload() {
        let intent = NotificationIntent::new(
            "user-2",
            "prediction_settled",
            serde_json::json!({ "amount": 42 }),
        );
        let payload = intent.payload_json();
        assert!(payload.contains("42"), "payload should be serialized JSON");
    }

    #[test]
    fn claimed_notification_exposes_retry_budget() {
        let claimed = ClaimedNotification {
            id: 7,
            user_id: "user-3".to_string(),
            kind: "referral_paid".to_string(),
            payload: serde_json::json!({}),
            attempts: 2,
            max_attempts: 5,
        };
        assert!(claimed.can_retry());
        assert_eq!(claimed.remaining_attempts(), 3);
    }

    #[test]
    fn query_timeout_from_budget_rejects_exhausted_budget() {
        assert_eq!(query_timeout_from_budget(Duration::ZERO), None);
        assert_eq!(
            query_timeout_from_budget(Duration::from_millis(25)),
            Some(Duration::from_millis(25))
        );
    }

    #[tokio::test]
    async fn with_request_deadline_returns_operation_result_within_budget() {
        let result: Result<u32, DeadlineError<&str>> =
            with_request_deadline(Duration::from_secs(5), async { Ok(7u32) }).await;
        assert_eq!(result, Ok(7));
    }

    #[tokio::test]
    async fn with_request_deadline_cancels_abandoned_work_on_expiry() {
        let started = Arc::new(AtomicU32::new(0));
        let started_clone = started.clone();
        let completed = Arc::new(AtomicU32::new(0));
        let completed_clone = completed.clone();

        let result: Result<(), DeadlineError<&str>> = with_request_deadline(
            Duration::from_millis(20),
            async move {
                started_clone.fetch_add(1, Ordering::SeqCst);
                sleep(Duration::from_secs(5)).await;
                completed_clone.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;

        assert!(matches!(result, Err(DeadlineError::Deadline(_))));
        assert_eq!(started.load(Ordering::SeqCst), 1, "work should have started");
        assert_eq!(
            completed.load(Ordering::SeqCst),
            0,
            "abandoned work must be cancelled, not completed"
        );
    }

    #[tokio::test]
    async fn with_request_deadline_does_not_poll_when_budget_exhausted() {
        let polled = Arc::new(AtomicU32::new(0));
        let polled_clone = polled.clone();

        let result: Result<(), DeadlineError<&str>> = with_request_deadline(
            Duration::ZERO,
            async move {
                polled_clone.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;

        assert!(matches!(result, Err(DeadlineError::Deadline(_))));
        assert_eq!(polled.load(Ordering::SeqCst), 0, "query must not start");
    }

    #[tokio::test]
    async fn with_request_deadline_preserves_operation_errors() {
        let result: Result<(), DeadlineError<&str>> =
            with_request_deadline(Duration::from_secs(5), async { Err("boom") }).await;
        assert_eq!(result, Err(DeadlineError::Operation("boom")));
    }
}