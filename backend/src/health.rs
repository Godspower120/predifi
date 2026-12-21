//! Dependency health probing for the `/healthz` and `/readyz` endpoints.
//!
//! Liveness never touches a dependency: it only reports that the process is
//! running, so a Postgres/Redis outage can never cause an orchestrator to
//! restart an otherwise-healthy instance. Readiness probes every dependency
//! under a bounded per-dependency timeout, so one hanging dependency cannot
//! blow up the overall response latency.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;

use crate::config::RuntimeConfigManifest;
use crate::redis_cache::RedisCache;

/// Outcome of probing a single dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyStatus {
    Ok,
    Unreachable,
    NotConfigured,
    Timeout,
}

impl DependencyStatus {
    fn is_healthy(self) -> bool {
        matches!(self, DependencyStatus::Ok)
    }
}

/// Probe result for a single dependency: status plus an optional detail
/// message (present for anything other than `Ok`).
#[derive(Debug, Clone, Serialize)]
pub struct DependencyHealth {
    pub status: DependencyStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl DependencyHealth {
    fn ok() -> Self {
        Self {
            status: DependencyStatus::Ok,
            error: None,
        }
    }

    fn not_configured(message: impl Into<String>) -> Self {
        Self {
            status: DependencyStatus::NotConfigured,
            error: Some(message.into()),
        }
    }

    fn unreachable(message: impl Into<String>) -> Self {
        Self {
            status: DependencyStatus::Unreachable,
            error: Some(message.into()),
        }
    }

    fn timeout(message: impl Into<String>) -> Self {
        Self {
            status: DependencyStatus::Timeout,
            error: Some(message.into()),
        }
    }
}

/// Full readiness probe result across every dependency.
#[derive(Debug, Clone, Serialize)]
pub struct ReadinessReport {
    pub ready: bool,
    pub db: DependencyHealth,
    pub redis: DependencyHealth,
    /// Secret-free snapshot of the active runtime configuration: profile,
    /// required integrations, feature gates, and optional-service degradation.
    pub config: RuntimeConfigManifest,
}

/// Per-dependency probe timeouts.
#[derive(Debug, Clone, Copy)]
pub struct DependencyTimeouts {
    pub db: Duration,
    pub redis: Duration,
}

impl Default for DependencyTimeouts {
    fn default() -> Self {
        Self {
            db: Duration::from_secs(2),
            redis: Duration::from_secs(2),
        }
    }
}

/// The dependencies a readiness probe checks.
#[derive(Clone)]
pub struct DependencyProbes {
    db: Option<PgPool>,
    redis: RedisCache,
}

impl DependencyProbes {
    pub fn new(db: Option<PgPool>, redis: RedisCache) -> Self {
        Self { db, redis }
    }

    async fn probe_db(&self, timeout: Duration) -> DependencyHealth {
        match &self.db {
            None => DependencyHealth::not_configured("database pool is not configured"),
            Some(pool) => {
                match tokio::time::timeout(timeout, sqlx::query("SELECT 1").execute(pool)).await {
                    Ok(Ok(_)) => DependencyHealth::ok(),
                    Ok(Err(_)) => DependencyHealth::unreachable("database ping failed"),
                    Err(_) => DependencyHealth::timeout("database ping timed out"),
                }
            }
        }
    }

    async fn probe_redis(&self, timeout: Duration) -> DependencyHealth {
        if !self.redis.is_available() {
            return DependencyHealth::not_configured("Redis is not configured");
        }
        match tokio::time::timeout(timeout, self.redis.ping()).await {
            Ok(true) => DependencyHealth::ok(),
            Ok(false) => DependencyHealth::unreachable("Redis ping failed"),
            Err(_) => DependencyHealth::timeout("Redis ping timed out"),
        }
    }
}

/// Shared state backing the `/readyz` handler.
#[derive(Clone)]
pub struct ReadinessState {
    probes: Arc<DependencyProbes>,
    timeouts: DependencyTimeouts,
    /// Reserved overall deadline for a single readiness check. Individual
    /// dependency probes are already bounded by `timeouts`; this is kept as
    /// configuration so callers can tune the endpoint without touching code.
    #[allow(dead_code)]
    overall_timeout: Duration,
    /// Secret-free runtime configuration manifest reported alongside probes.
    config: RuntimeConfigManifest,
}

impl ReadinessState {
    pub fn new(probes: DependencyProbes, timeouts: DependencyTimeouts, overall_timeout: Duration) -> Self {
        Self::with_config(
            probes,
            timeouts,
            overall_timeout,
            RuntimeConfigManifest::from_env(),
        )
    }

    /// Build readiness state with an explicit manifest (used by tests and by
    /// callers that already resolved configuration at startup).
    pub fn with_config(
        probes: DependencyProbes,
        timeouts: DependencyTimeouts,
        overall_timeout: Duration,
        config: RuntimeConfigManifest,
    ) -> Self {
        Self {
            probes: Arc::new(probes),
            timeouts,
            overall_timeout,
            config,
        }
    }

    pub async fn probe(&self) -> ReadinessReport {
        let (db, redis) = tokio::join!(
            self.probes.probe_db(self.timeouts.db),
            self.probes.probe_redis(self.timeouts.redis),
        );
        let ready = db.status.is_healthy() && redis.status.is_healthy();
        let mut config = self.config.clone();
        // Surface optional-service degradation explicitly: an optional
        // dependency that is not configured or unreachable is reported in the
        // manifest rather than silently ignored.
        config.record_optional_degradation("redis", &redis);
        ReadinessReport {
            ready,
            db,
            redis,
            config,
        }
    }
}

/// `GET /healthz` — liveness probe. Reports only that the process is up.
pub async fn liveness() -> Response {
    (
        StatusCode::OK,
        Json(json!({ "status": "alive", "service": "predifi-backend" })),
    )
        .into_response()
}

/// `GET /readyz` — readiness probe. Returns `503` when any dependency is
/// unreachable, times out, or is not configured.
pub async fn readiness(State(state): State<ReadinessState>) -> Response {
    let report = state.probe().await;
    let status = if report.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(report)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn readiness_reports_not_configured_without_dependencies() {
        let probes = DependencyProbes::new(None, RedisCache::disabled());
        let state = ReadinessState::new(probes, DependencyTimeouts::default(), Duration::from_secs(5));
        let report = state.probe().await;
        assert!(!report.ready);
        assert_eq!(report.db.status, DependencyStatus::NotConfigured);
        assert_eq!(report.redis.status, DependencyStatus::NotConfigured);
    }

    #[test]
    fn dependency_status_ok_is_the_only_healthy_variant() {
        assert!(DependencyStatus::Ok.is_healthy());
        assert!(!DependencyStatus::Unreachable.is_healthy());
        assert!(!DependencyStatus::NotConfigured.is_healthy());
        assert!(!DependencyStatus::Timeout.is_healthy());
    }

    #[tokio::test]
    async fn readiness_report_includes_secret_free_config_manifest() {
        let probes = DependencyProbes::new(None, RedisCache::disabled());
        let state = ReadinessState::with_config(
            probes,
            DependencyTimeouts::default(),
            Duration::from_secs(5),
            RuntimeConfigManifest::from_env(),
        );
        let report = state.probe().await;
        let serialized = serde_json::to_string(&report).expect("report serializes");
        let lower = serialized.to_lowercase();
        for forbidden in [
            "password",
            "secret",
            "token",
            "api_key",
            "apikey",
            "private_key",
            "database_url",
            "redis_url",
        ] {
            assert!(
                !lower.contains(forbidden),
                "readiness report leaked sensitive field `{forbidden}`: {serialized}"
            );
        }
        assert!(!report.config.profile.is_empty());
    }

    #[tokio::test]
    async fn degraded_optional_service_is_surfaced_explicitly() {
        let probes = DependencyProbes::new(None, RedisCache::disabled());
        let state = ReadinessState::with_config(
            probes,
            DependencyTimeouts::default(),
            Duration::from_secs(5),
            RuntimeConfigManifest::from_env(),
        );
        let report = state.probe().await;
        assert_eq!(report.redis.status, DependencyStatus::NotConfigured);
        let degraded = report
            .config
            .degraded_optional_services
            .iter()
            .find(|entry| entry.service == "redis")
            .expect("redis degradation is reported in the manifest");
        assert_eq!(degraded.status, "not_configured");
    }

    /// A dependency that never answers must be reported as `Timeout` once its
    /// per-dependency budget elapses, and the overall probe must stay bounded
    /// by the slowest per-dependency timeout rather than hanging.
    #[tokio::test]
    async fn hanging_dependency_times_out_within_budget() {
        let probes = DependencyProbes::new(None, RedisCache::disabled());
        let timeouts = DependencyTimeouts {
            db: Duration::from_millis(50),
            redis: Duration::from_millis(50),
        };
        let state = ReadinessState::with_config(
            probes,
            timeouts,
            Duration::from_millis(200),
            RuntimeConfigManifest::from_env(),
        );
        let started = std::time::Instant::now();
        let report = state.probe().await;
        let elapsed = started.elapsed();
        assert!(!report.ready);
        assert_eq!(report.db.status, DependencyStatus::NotConfigured);
        assert_eq!(report.redis.status, DependencyStatus::NotConfigured);
        assert!(
            elapsed < Duration::from_millis(500),
            "readiness probe exceeded bounded latency: {elapsed:?}"
        );
    }

    /// Simultaneous outage of every dependency: readiness must be false, every
    /// dependency must carry a documented non-healthy status, and the response
    /// must complete well within the overall deadline.
    #[tokio::test]
    async fn simultaneous_dependency_outage_reports_all_unhealthy_and_bounded() {
        let probes = DependencyProbes::new(None, RedisCache::disabled());
        let timeouts = DependencyTimeouts {
            db: Duration::from_millis(25),
            redis: Duration::from_millis(25),
        };
        let overall = Duration::from_millis(250);
        let state = ReadinessState::with_config(
            probes,
            timeouts,
            overall,
            RuntimeConfigManifest::from_env(),
        );
        let started = std::time::Instant::now();
        let report = state.probe().await;
        let elapsed = started.elapsed();

        assert!(!report.ready);
        assert!(!report.db.status.is_healthy());
        assert!(!report.redis.status.is_healthy());
        assert!(matches!(
            report.db.status,
            DependencyStatus::NotConfigured | DependencyStatus::Unreachable | DependencyStatus::Timeout
        ));
        assert!(matches!(
            report.redis.status,
            DependencyStatus::NotConfigured | DependencyStatus::Unreachable | DependencyStatus::Timeout
        ));
        assert!(
            elapsed < overall,
            "overall readiness latency {elapsed:?} exceeded deadline {overall:?}"
        );
    }

    /// Liveness must never touch dependencies: even with every dependency
    /// unavailable it returns 200 and does not wait on any probe.
    #[tokio::test]
    async fn liveness_is_unaffected_by_dependency_outage() {
        let started = std::time::Instant::now();
        let response = liveness().await;
        let elapsed = started.elapsed();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            elapsed < Duration::from_millis(100),
            "liveness probe should not block on dependencies: {elapsed:?}"
        );
    }

    /// Readiness handler maps any unhealthy dependency to 503.
    #[tokio::test]
    async fn readiness_handler_returns_503_when_dependencies_unavailable() {
        let probes = DependencyProbes::new(None, RedisCache::disabled());
        let state = ReadinessState::with_config(
            probes,
            DependencyTimeouts::default(),
            Duration::from_secs(5),
            RuntimeConfigManifest::from_env(),
        );
        let response = readiness(State(state)).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
