use prometheus::{
    CounterVec, Encoder, Gauge, Histogram, HistogramOpts, HistogramVec, Opts, Registry, TextEncoder,
};
use std::sync::Arc;
use std::time::Duration;

/// Shared application metrics exposed to Prometheus.
#[derive(Clone)]
pub struct Metrics {
    pub registry: Registry,

    // ── HTTP ─────────────────────────────────────────────────────────────────
    pub http_requests_total: CounterVec,
    pub http_request_duration_seconds: HistogramVec,
    pub http_server_errors_total: prometheus::Counter,

    // ── Price cache ───────────────────────────────────────────────────────────
    pub price_cache_fetch_total: CounterVec,
    pub price_cache_assets: Gauge,
    pub price_cache_fetch_duration_seconds: Histogram,

    // ── Application / runtime ────────────────────────────────────────────────
    pub app_up: Gauge,
    pub app_info: Gauge,
    pub memory_used_bytes: Gauge,
    pub memory_total_bytes: Gauge,

    // ── Database query durations ─────────────────────────────────────────────
    /// Histogram of DB query durations labelled by `query_type`
    /// (e.g. "get_pool", "list_pools", "insert_prediction", …).
    pub db_query_duration_seconds: HistogramVec,
    /// Total DB queries by query type and result (ok / error).
    pub db_queries_total: CounterVec,

    // ── Redis operation latencies ─────────────────────────────────────────────
    /// Histogram of Redis operation durations labelled by `operation`
    /// (e.g. "get", "set", "del", "ping", "hset", …).
    pub redis_operation_duration_seconds: HistogramVec,
    /// Total Redis operations by operation type and result.
    pub redis_operations_total: CounterVec,
    /// Total Redis cache lookups by cache name and outcome
    /// (`"hit"` / `"miss"` / `"error"`), from [`crate::redis_cache::RedisCache`].
    /// A per-cache hit ratio can be computed as
    /// `hit / (hit + miss)` grouped by `cache_name`.
    pub redis_cache_lookups_total: CounterVec,

    // ── WebSocket ─────────────────────────────────────────────────────────────
    /// Current number of open WebSocket connections.
    pub ws_connections_active: Gauge,
    /// Total WebSocket connections accepted since startup.
    pub ws_connections_total: prometheus::Counter,
    /// Total WebSocket connections closed since startup.
    pub ws_disconnections_total: prometheus::Counter,

    // ── Pool state gauges ────────────────────────────────────────────────────
    /// Currently active (open) prediction pools.
    pub active_pools: Gauge,
    /// Currently resolved prediction pools.
    pub resolved_pools: Gauge,
    /// Currently cancelled prediction pools.
    pub cancelled_pools: Gauge,

    // ── Prediction volume per time window ────────────────────────────────────
    /// Counter of predictions created, labelled by `window`
    /// (e.g. "1m", "5m", "1h", "24h") — updated by the metrics scrape path
    /// or a background roller.  See `record_prediction`.
    pub predictions_total: CounterVec,
    /// Counter of prediction amounts in stroops by `window`.
    pub prediction_volume_stroops_total: CounterVec,

    // ── Worker queue ─────────────────────────────────────────────────────────
    /// Current number of jobs waiting or retrying in the worker queue.
    pub worker_queue_depth: Gauge,
    /// Current number of jobs in the worker dead-letter queue (DLQ).
    pub worker_dlq_depth: Gauge,

    // ── Indexer projection lag & load shedding ───────────────────────────────
    /// Ledger sequence of the newest ledger durably projected by the indexer.
    pub indexer_last_indexed_ledger: Gauge,
    /// Unix close time (seconds) of the newest ledger durably projected; the
    /// `indexer-freshness` SLI is `time() − this gauge`.
    pub indexer_last_indexed_ledger_close_time_seconds: Gauge,
    /// RPC-reported network head ledger minus the last projected ledger.
    pub indexer_projection_lag_ledgers: Gauge,
    /// 1 while the indexer is shedding nonessential enrichment.
    pub indexer_load_shed_active: Gauge,
    /// Counter of enrichment work skipped due to load shedding, labelled by
    /// `kind` (`"ws_broadcast"` / `"cache_invalidate"`).
    pub indexer_enrichment_skipped_total: CounterVec,
    /// Malformed chain events that failed decode/validation (#440).
    pub indexer_decode_error_total: IntCounter,
    /// Events quarantined for operator repair/replay (#440).
    pub indexer_quarantined_events_total: IntCounter,
    /// Quarantined events resolved after repair (#440).
    pub indexer_quarantine_resolved_total: IntCounter,
    /// RPC provider switch attempts/outcomes (#442).
    pub indexer_provider_switch_total: IntCounterVec,
    /// Reconciliation mismatches sampled between chain and DB (#441).
    pub indexer_reconciliation_mismatch_total: IntCounter,

    // ── Core read budgets ────────────────────────────────────────────────────
    /// Histogram of end-to-end latency for core read endpoints, labelled by
    /// `endpoint` (a small fixed set: "pool_list", "pool_detail",
    /// "prediction_history").  Used to evaluate the p95 latency budget.
    pub core_read_duration_seconds: HistogramVec,
    /// Histogram of database round-trips per core read request, labelled by
    /// `endpoint`.  Used to evaluate the query-count budget.
    pub core_read_db_roundtrips: HistogramVec,
    /// Counter of core read requests that exceeded the documented p95 latency
    /// budget, labelled by `endpoint`.
    pub core_read_latency_budget_exceeded_total: CounterVec,
    /// Counter of core read requests that exceeded the documented query-count
    /// budget, labelled by `endpoint`.
    pub core_read_query_budget_exceeded_total: CounterVec,

    // ── Abuse controls ───────────────────────────────────────────────────────
    /// Counter of requests rejected by abuse-control quotas, labelled by
    /// `action_class` (e.g. "market_create", "wallet_action") and `network`.
    pub abuse_quota_rejections_total: CounterVec,
    /// Counter of requests rejected because they did not meet the minimum
    /// validation cost, labelled by `action_class` and `network`.
    pub abuse_min_validation_cost_rejections_total: CounterVec,
    /// Counter of abuse-control quota decisions, labelled by `action_class`,
    /// `network`, and `outcome` ("allowed" / "rejected").
    pub abuse_quota_decisions_total: CounterVec,

    // ── RPC quota / failover ─────────────────────────────────────────────────
    /// Counter of RPC requests, labelled by `network`, `priority_class`
    /// (e.g. "critical", "high", "normal", "low"), and `provider`.
    pub rpc_requests_total: CounterVec,
    /// Counter of RPC requests rejected by the per-network request budget,
    /// labelled by `network` and `priority_class`.
    pub rpc_quota_rejections_total: CounterVec,
    /// Counter of RPC provider health transitions, labelled by `network`,
    /// `provider`, and `to_state` ("healthy" / "degraded" / "unhealthy").
    pub rpc_provider_health_transitions_total: CounterVec,
    /// Counter of fallback activations (primary provider skipped or failed
    /// over), labelled by `network` and `provider`.
    pub rpc_fallback_activations_total: CounterVec,
    /// Counter of detected provider disagreements, labelled by `network`.
    pub rpc_provider_disagreements_total: CounterVec,
    /// Counter of bounded-retry outcomes, labelled by `network` and `outcome`
    /// ("success", "exhausted", "not_retryable", "duplicate_suppressed").
    pub rpc_retry_outcomes_total: CounterVec,
}

/// Type alias for a reference-counted [`Metrics`] instance shared across handlers.
pub type SharedMetrics = Arc<Metrics>;

impl Metrics {
    /// Create and register all Prometheus metrics with a fresh [`Registry`].
    ///
    /// Returns an error if any metric fails to register (e.g. duplicate name).
    /// In practice this should never fail because the metric names are
    /// hard-coded constants.
    pub fn new() -> Result<Self, prometheus::Error> {
        let registry = Registry::new();

        // ── HTTP ──────────────────────────────────────────────────────────────
        let http_requests_total = CounterVec::new(
            Opts::new(
                "app_http_requests_total",
                "Total number of HTTP requests served by the backend.",
            ),
            &["method", "path", "status"],
        )?;

        let http_request_duration_seconds = HistogramVec::new(
            HistogramOpts::new(
                "app_http_request_duration_seconds",
                "HTTP request latency in seconds.",
            )
            .buckets(vec![
                0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
            ]),
            &["method", "path", "status"],
        )?;

        let http_server_errors_total = prometheus::Counter::with_opts(Opts::new(
            "app_http_500_errors_total",
            "Total number of HTTP 500 (Internal Server Error) responses.",
        ))?;

        // ── Price cache ───────────────────────────────────────────────────────
        let price_cache_fetch_total = CounterVec::new(
            Opts::new(
                "app_price_cache_fetch_total",
                "Total CoinGecko price-cache refresh attempts.",
            ),
            &["result"],
        )?;

        let price_cache_assets = Gauge::with_opts(Opts::new(
            "app_price_cache_assets",
            "Number of assets currently stored in the price cache.",
        ))?;

        let price_cache_fetch_duration_seconds = Histogram::with_opts(
            HistogramOpts::new(
                "app_price_cache_fetch_duration_seconds",
                "CoinGecko price-cache refresh latency in seconds.",
            )
            .buckets(vec![0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0]),
        )?;

        // ── Application / runtime ─────────────────────────────────────────────
        let app_up = Gauge::with_opts(Opts::new("app_up", "Application availability status."))?;
        app_up.set(1.0);

        let app_info = Gauge::with_opts(
            Opts::new("app_build_info", "Static metadata about the backend build.")
                .const_label("service", "predifi-backend")
                .const_label("version", env!("CARGO_PKG_VERSION")),
        )?;
        app_info.set(1.0);

        let memory_used_bytes = Gauge::with_opts(Opts::new(
            "app_memory_used_bytes",
            "Memory used by the backend in bytes.",
        ))?;
        let memory_total_bytes = Gauge::with_opts(Opts::new(
            "app_memory_total_bytes",
            "Total system memory in bytes.",
        ))?;

        // ── Database query durations ──────────────────────────────────────────
        let db_query_duration_seconds = HistogramVec::new(
            HistogramOpts::new(
                "app_db_query_duration_seconds",
                "Database query latency in seconds, labelled by query type.",
            )
            .buckets(vec![
                0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0,
            ]),
            &["query_type"],
        )?;

        let db_queries_total = CounterVec::new(
            Opts::new(
                "app_db_queries_total",
                "Total database queries by query type and result.",
            ),
            &["query_type", "result"],
        )?;

        // ── Redis operation latencies ─────────────────────────────────────────
        let redis_operation_duration_seconds = HistogramVec::new(
            HistogramOpts::new(
                "app_redis_operation_duration_seconds",
                "Redis operation latency in seconds, labelled by operation.",
            )
            .buckets(vec![
                0.0001, 0.0005, 0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.5,
            ]),
            &["operation"],
        )?;

        let redis_operations_total = CounterVec::new(
            Opts::new(
                "app_redis_operations_total",
                "Total Redis operations by operation type and result.",
            ),
            &["operation", "result"],
        )?;

        let redis_cache_lookups_total = CounterVec::new(
            Opts::new(
                "app_redis_cache_lookups_total",
                "Total Redis cache lookups by cache name and outcome (hit/miss/error). \
                 A hit ratio can be computed as hit / (hit + miss), grouped by cache_name.",
            ),
            &["cache_name", "outcome"],
        )?;

        // ── WebSocket ─────────────────────────────────────────────────────────
        let ws_connections_active = Gauge::with_opts(Opts::new(
            "app_ws_connections_active",
            "Current number of open WebSocket connections.",
        ))?;

        let ws_connections_total = prometheus::Counter::with_opts(Opts::new(
            "app_ws_connections_total",
            "Total WebSocket connections accepted since startup.",
        ))?;

        let ws_disconnections_total = prometheus::Counter::with_opts(Opts::new(
            "app_ws_disconnections_total",
            "Total WebSocket connections closed since startup.",
        ))?;

        // ── Pool state gauges ─────────────────────────────────────────────────
        let active_pools = Gauge::with_opts(Opts::new(
            "app_active_pools",
            "Number of currently active prediction market pools.",
        ))?;

        let resolved_pools = Gauge::with_opts(Opts::new(
            "app_resolved_pools",
            "Number of prediction pools whose outcome has been resolved.",
        ))?;

        let cancelled_pools = Gauge::with_opts(Opts::new(
            "app_cancelled_pools",
            "Number of prediction pools that have been cancelled.",
        ))?;

        // ── Prediction volume per time window ─────────────────────────────────
        let predictions_total = CounterVec::new(
            Opts::new(
                "app_predictions_total",
                "Total number of predictions created, labelled by time window.",
            ),
            &["window"],
        )?;

        let prediction_volume_stroops_total = CounterVec::new(
            Opts::new(
                "app_prediction_volume_stroops_total",
                "Total prediction stake volume in stroops, labelled by time window.",
            ),
            &["window"],
        )?;

        // ── Worker queue ──────────────────────────────────────────────────────
        let worker_queue_depth = Gauge::with_opts(Opts::new(
            "app_worker_queue_depth",
            "Current number of pending or retrying jobs in the worker queue.",
        ))?;

        let worker_dlq_depth = Gauge::with_opts(Opts::new(
            "app_worker_dlq_depth",
            "Current number of jobs in the worker dead-letter queue (DLQ).",
        ))?;

        // ── Indexer projection lag & load shedding ───────────────────────────
        let indexer_last_indexed_ledger = Gauge::with_opts(Opts::new(
            "app_indexer_last_indexed_ledger",
            "Ledger sequence of the newest ledger durably projected by the indexer.",
        ))?;

        let indexer_last_indexed_ledger_close_time_seconds = Gauge::with_opts(
            Opts::new(
                "app_indexer_last_indexed_ledger_close_time_seconds",
                "Unix close time in seconds of the newest ledger durably projected \
                 by the indexer; freshness is time() minus this gauge.",
            ),
        )?;

        let indexer_projection_lag_ledgers = Gauge::with_opts(Opts::new(
            "app_indexer_projection_lag_ledgers",
            "RPC-reported network head ledger minus the last projected ledger.",
        ))?;

        let indexer_load_shed_active = Gauge::with_opts(Opts::new(
            "app_indexer_load_shed_active",
            "1 while the indexer sheds nonessential enrichment; projection continues.",
        ))?;

        let indexer_enrichment_skipped_total = CounterVec::new(
            Opts::new(
                "app_indexer_enrichment_skipped_total",
                "Total indexer enrichment work skipped due to load shedding, labelled by kind.",
            ),
            &["kind"],
        )?;

        // ── Core read budgets ─────────────────────────────────────────────────
        // Buckets are chosen so the documented p95 budgets (see
        // `CoreReadBudget` below) fall on a bucket boundary, making
        // `histogram_quantile(0.95, …)` comparisons meaningful.
        let core_read_duration_seconds = HistogramVec::new(
            HistogramOpts::new(
                "app_core_read_duration_seconds",
                "End-to-end latency of core read endpoints in seconds, \
                 labelled by endpoint.",
            )
            .buckets(vec![
                0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.15, 0.2, 0.3, 0.5, 1.0, 2.5, 5.0,
            ]),
            &["endpoint"],
        )?;

        let core_read_db_roundtrips = HistogramVec::new(
            HistogramOpts::new(
                "app_core_read_db_roundtrips",
                "Number of database round-trips performed per core read request, \
                 labelled by endpoint.",
            )
            .buckets(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 15.0, 20.0, 50.0]),
            &["endpoint"],
        )?;

        let core_read_latency_budget_exceeded_total = CounterVec::new(
            Opts::new(
                "app_core_read_latency_budget_exceeded_total",
                "Total core read requests that exceeded the documented p95 \
                 latency budget, labelled by endpoint.",
            ),
            &["endpoint"],
        )?;

        let core_read_query_budget_exceeded_total = CounterVec::new(
            Opts::new(
                "app_core_read_query_budget_exceeded_total",
                "Total core read requests that exceeded the documented \
                 database round-trip budget, labelled by endpoint.",
            ),
            &["endpoint"],
        )?;

        // ── Abuse controls ────────────────────────────────────────────────────
        let abuse_quota_rejections_total = CounterVec::new(
            Opts::new(
                "app_abuse_quota_rejections_total",
                "Total requests rejected by abuse-control quotas, labelled by \
                 action class and network.",
            ),
            &["action_class", "network"],
        )?;

        let abuse_min_validation_cost_rejections_total = CounterVec::new(
            Opts::new(
                "app_abuse_min_validation_cost_rejections_total",
                "Total requests rejected for not meeting the minimum validation \
                 cost, labelled by action class and network.",
            ),
            &["action_class", "network"],
        )?;

        let abuse_quota_decisions_total = CounterVec::new(
            Opts::new(
                "app_abuse_quota_decisions_total",
                "Total abuse-control quota decisions, labelled by action class, \
                 network, and outcome (allowed/rejected).",
            ),
            &["action_class", "network", "outcome"],
        )?;

        // ── RPC quota / failover ─────────────────────────────────────────────
        let rpc_requests_total = CounterVec::new(
            Opts::new(
                "app_rpc_requests_total",
                "Total RPC requests, labelled by network, priority class, and \
                 provider.",
            ),
            &["network", "priority_class", "provider"],
        )?;

        let rpc_quota_rejections_total = CounterVec::new(
            Opts::new(
                "app_rpc_quota_rejections_total",
                "Total RPC requests rejected by the per-network request budget, \
                 labelled by network and priority class.",
            ),
            &["network", "priority_class"],
        )?;

        let rpc_provider_health_transitions_total = CounterVec::new(
            Opts::new(
                "app_rpc_provider_health_transitions_total",
                "Total RPC provider health transitions, labelled by network, \
                 provider, and target state.",
            ),
            &["network", "provider", "to_state"],
        )?;

        let rpc_fallback_activations_total = CounterVec::new(
            Opts::new(
                "app_rpc_fallback_activations_total",
                "Total RPC fallback activations, labelled by network and \
                 provider.",
            ),
            &["network", "provider"],
        )?;

        let rpc_provider_disagreements_total = CounterVec::new(
            Opts::new(
                "app_rpc_provider_disagreements_total",
                "Total detected RPC provider disagreements, labelled by network.",
            ),
            &["network"],
        )?;

        let rpc_retry_outcomes_total = CounterVec::new(
            Opts::new(
                "app_rpc_retry_outcomes_total",
                "Total bounded-retry outcomes, labelled by network and outcome.",
            ),
            &["network", "outcome"],
        )?;

        // ── Register all metrics ──────────────────────────────────────────────
        registry.register(Box::new(http_requests_total.clone()))?;
        registry.register(Box::new(http_request_duration_seconds.clone()))?;
        registry.register(Box::new(http_server_errors_total.clone()))?;
        registry.register(Box::new(price_cache_fetch_total.clone()))?;
        registry.register(Box::new(price_cache_assets.clone()))?;
        registry.register(Box::new(price_cache_fetch_duration_seconds.clone()))?;
        registry.register(Box::new(app_up.clone()))?;
        registry.register(Box::new(app_info.clone()))?;
        registry.register(Box::new(memory_used_bytes.clone()))?;
        registry.register(Box::new(memory_total_bytes.clone()))?;
        registry.register(Box::new(db_query_duration_seconds.clone()))?;
        registry.register(Box::new(db_queries_total.clone()))?;
        registry.register(Box::new(redis_operation_duration_seconds.clone()))?;
        registry.register(Box::new(redis_operations_total.clone()))?;
        registry.register(Box::new(redis_cache_lookups_total.clone()))?;
        registry.register(Box::new(ws_connections_active.clone()))?;
        registry.register(Box::new(ws_connections_total.clone()))?;
        registry.register(Box::new(ws_disconnections_total.clone()))?;
        registry.register(Box::new(active_pools.clone()))?;
        registry.register(Box::new(resolved_pools.clone()))?;
        registry.register(Box::new(cancelled_pools.clone()))?;
        registry.register(Box::new(predictions_total.clone()))?;
        registry.register(Box::new(prediction_volume_stroops_total.clone()))?;
        registry.register(Box::new(worker_queue_depth.clone()))?;
        registry.register(Box::new(worker_dlq_depth.clone()))?;
        registry.register(Box::new(indexer_last_indexed_ledger.clone()))?;
        registry.register(Box::new(
            indexer_last_indexed_ledger_close_time_seconds.clone(),
        ))?;
        registry.register(Box::new(indexer_projection_lag_ledgers.clone()))?;
        registry.register(Box::new(indexer_load_shed_active.clone()))?;
        registry.register(Box::new(indexer_enrichment_skipped_total.clone()))?;
        registry.register(Box::new(core_read_duration_seconds.clone()))?;
        registry.register(Box::new(core_read_db_roundtrips.clone()))?;
        registry.register(Box::new(core_read_latency_budget_exceeded_total.clone()))?;
        registry.register(Box::new(core_read_query_budget_exceeded_total.clone()))?;
        registry.register(Box::new(abuse_quota_rejections_total.clone()))?;
        registry.register(Box::new(abuse_min_validation_cost_rejections_total.clone()))?;
        registry.register(Box::new(abuse_quota_decisions_total.clone()))?;
        registry.register(Box::new(rpc_requests_total.clone()))?;
        registry.register(Box::new(rpc_quota_rejections_total.clone()))?;
        registry.register(Box::new(rpc_provider_health_transitions_total.clone()))?;
        registry.register(Box::new(rpc_fallback_activations_total.clone()))?;
        registry.register(Box::new(rpc_provider_disagreements_total.clone()))?;
        registry.register(Box::new(rpc_retry_outcomes_total.clone()))?;

        Ok(Self {
            registry,
            http_requests_total,
            http_request_duration_seconds,
            http_server_errors_total,
            price_cache_fetch_total,
            price_cache_assets,
            price_cache_fetch_duration_seconds,
            app_up,
            app_info,
            memory_used_bytes,
            memory_total_bytes,
            db_query_duration_seconds,
            db_queries_total,
            redis_operation_duration_seconds,
            redis_operations_total,
            redis_cache_lookups_total,
            ws_connections_active,
            ws_connections_total,
            ws_disconnections_total,
            active_pools,
            resolved_pools,
            cancelled_pools,
            predictions_total,
            prediction_volume_stroops_total,
            worker_queue_depth,
            worker_dlq_depth,
            indexer_last_indexed_ledger,
            indexer_last_indexed_ledger_close_time_seconds,
            indexer_projection_lag_ledgers,
            indexer_load_shed_active,
            indexer_enrichment_skipped_total,
            core_read_duration_seconds,
            core_read_db_roundtrips,
            core_read_latency_budget_exceeded_total,
            core_read_query_budget_exceeded_total,
            abuse_quota_rejections_total,
            abuse_min_validation_cost_rejections_total,
            abuse_quota_decisions_total,
            rpc_requests_total,
            rpc_quota_rejections_total,
            rpc_provider_health_transitions_total,
            rpc_fallback_activations_total,
            rpc_provider_disagreements_total,
            rpc_retry_outcomes_total,
        })
    }

    // ── Domain helpers ────────────────────────────────────────────────────────

    /// Record worker queue depth metrics.
    pub fn record_worker_queue_depth(&self, queue_depth: usize, dlq_depth: usize) {
        self.worker_queue_depth.set(queue_depth as f64);
        self.worker_dlq_depth.set(dlq_depth as f64);
    }

    /// Record indexer projection freshness for the newest durably projected
    /// ledger (#444).
    ///
    /// `close_time_unix` is the RPC-provided close time of that ledger. When a
    /// provider omits it the close-time gauge keeps its previous value instead
    /// of being zeroed: a zero would read as maximally fresh and silently
    /// disable the freshness SLI. If the gauge then stops being written
    /// entirely, `SloIndicatorDataMissing` pages (see
    /// `backend/grafana/alerts/predifi_slo_rules.yml`). The ledger-sequence
    /// gauges are always updated so operators can still compare the
    /// projection against the chain head.
    ///
    /// `network_head_ledger` is the head reported by the same poll response.
    /// When unknown the ledger-lag gauge is likewise left untouched.
    pub fn record_indexer_projection(
        &self,
        ledger: u64,
        close_time_unix: Option<i64>,
        network_head_ledger: Option<u64>,
    ) {
        self.indexer_last_indexed_ledger.set(ledger as f64);
        if let Some(close_time) = close_time_unix {
            self.indexer_last_indexed_ledger_close_time_seconds
                .set(close_time as f64);
        }
        if let Some(head) = network_head_ledger {
            let lag = head.saturating_sub(ledger);
            self.indexer_projection_lag_ledgers.set(lag as f64);
        }
    }

    /// Record whether indexer enrichment is currently shed (#445).
    pub fn record_indexer_load_shed(&self, active: bool) {
        self.indexer_load_shed_active
            .set(if active { 1.0 } else { 0.0 });
    }

    /// Count one unit of enrichment work skipped by load shedding.
    ///
    /// `kind` is one of `crate::load_shed::ENRICHMENT_KIND_WS_BROADCAST` /
    /// `ENRICHMENT_KIND_CACHE_INVALIDATE`.
    pub fn record_indexer_enrichment_skipped(&self, kind: &str) {
        self.indexer_enrichment_skipped_total
            .with_label_values(&[kind])
            .inc();
    }

    /// Record a malformed event that was quarantined instead of blocking (#440).
    pub fn record_indexer_decode_error(&self) {
        self.indexer_decode_error_total.inc();
        self.indexer_quarantined_events_total.inc();
    }

    pub fn record_indexer_quarantine_resolved(&self) {
        self.indexer_quarantine_resolved_total.inc();
    }

    pub fn record_indexer_provider_switch(&self, from: &str, to: &str, outcome: &str) {
        self.indexer_provider_switch_total
            .with_label_values(&[from, to, outcome])
            .inc();
    }

    pub fn record_indexer_reconciliation_mismatch(&self) {
        self.indexer_reconciliation_mismatch_total.inc();
    }

    /// Record the outcome of a price-cache refresh attempt.
    pub fn record_price_cache_fetch(&self, result: &str, assets: usize, duration_secs: f64) {
        self.price_cache_fetch_total
            .with_label_values(&[result])
            .inc();
        self.price_cache_assets.set(assets as f64);
        self.price_cache_fetch_duration_seconds
            .observe(duration_secs);
    }

    /// Record a database query's duration and result.
    ///
    /// `query_type` should be a short stable label such as `"get_pool"` or
    /// `"insert_prediction"`.  `result` should be `"ok"` or `"error"`.
    pub fn record_db_query(&self, query_type: &str, result: &str, duration_secs: f64) {
        self.db_query_duration_seconds
            .with_label_values(&[query_type])
            .observe(duration_secs);
        self.db_queries_total
            .with_label_values(&[query_type, result])
            .inc();
    }

    /// Record a Redis operation's duration and result.
    ///
    /// `operation` should be a short stable label such as `"get"`, `"set"`,
    /// `"del"`, or `"hset"`.  `result` should be `"ok"` or `"error"`.
    pub fn record_redis_op(&self, operation: &str, result: &str, duration_secs: f64) {
        self.redis_operation_duration_seconds
            .with_label_values(&[operation])
            .observe(duration_secs);
        self.redis_operations_total
            .with_label_values(&[operation, result])
            .inc();
    }

    /// Record a Redis cache lookup outcome for a named cache.
    ///
    /// `cache_name` should be a short stable label such as `"pools"`,
    /// `"pool"`, `"user"`, or `"stats"` (see
    /// [`crate::redis_cache::cache_name_from_key`]). `outcome` should be one
    /// of `"hit"`, `"miss"`, or `"error"`.
    pub fn record_cache_lookup(&self, cache_name: &str, outcome: &str) {
        self.redis_cache_lookups_total
            .with_label_values(&[cache_name, outcome])
            .inc();
    }

    /// Record the observed latency and database round-trip count for a single
    /// core read request, and flag budget violations.
    ///
    /// `endpoint` must be one of the stable, low-cardinality labels defined on
    /// [`CoreReadBudget`] (e.g. `"pool_list"`, `"pool_detail"`,
    /// `"prediction_history"`).  `db_roundtrips` is the number of database
    /// queries issued while serving the request.
    pub fn record_core_read(&self, endpoint: &str, duration: Duration, db_roundtrips: u64) {
        let duration_secs = duration.as_secs_f64();
        self.core_read_duration_seconds
            .with_label_values(&[endpoint])
            .observe(duration_secs);
        self.core_read_db_roundtrips
            .with_label_values(&[endpoint])
            .observe(db_roundtrips as f64);

        if let Some(budget) = CoreReadBudget::for_endpoint(endpoint) {
            if duration_secs > budget.p95_latency_secs {
                self.core_read_latency_budget_exceeded_total
                    .with_label_values(&[endpoint])
                    .inc();
            }
            if db_roundtrips > budget.max_db_roundtrips {
                self.core_read_query_budget_exceeded_total
                    .with_label_values(&[endpoint])
                    .inc();
            }
        }
    }

    /// Record an abuse-control quota decision.
    ///
    /// `action_class` should be a short stable label such as `"market_create"`
    /// or `"wallet_action"`.  `network` is the target network (e.g. `"testnet"`,
    /// `"mainnet"`).  `allowed` indicates whether the request was permitted.
    /// Rejections additionally increment the rejection counter.
    pub fn record_abuse_quota_decision(
        &self,
        action_class: &str,
        network: &str,
        allowed: bool,
    ) {
        let outcome = if allowed { "allowed" } else { "rejected" };
        self.abuse_quota_decisions_total
            .with_label_values(&[action_class, network, outcome])
            .inc();
        if !allowed {
            self.abuse_quota_rejections_total
                .with_label_values(&[action_class, network])
                .inc();
        }
    }

    /// Record a rejection for failing to meet the minimum validation cost.
    pub fn record_min_validation_cost_rejection(&self, action_class: &str, network: &str) {
        self.abuse_min_validation_cost_rejections_total
            .with_label_values(&[action_class, network])
            .inc();
    }

    /// Record an RPC request attributed to a network, priority class, and
    /// provider.
    pub fn record_rpc_request(&self, network: &str, priority_class: &str, provider: &str) {
        self.rpc_requests_total
            .with_label_values(&[network, priority_class, provider])
            .inc();
    }

    /// Record an RPC request rejected by the per-network request budget.
    pub fn record_rpc_quota_rejection(&self, network: &str, priority_class: &str) {
        self.rpc_quota_rejections_total
            .with_label_values(&[network, priority_class])
            .inc();
    }

    /// Record an RPC provider health transition to `to_state`.
    pub fn record_rpc_provider_health_transition(
        &self,
        network: &str,
        provider: &str,
        to_state: &str,
    ) {
        self.rpc_provider_health_transitions_total
            .with_label_values(&[network, provider, to_state])
            .inc();
    }

    /// Record a fallback activation for a provider on a network.
    pub fn record_rpc_fallback_activation(&self, network: &str, provider: &str) {
        self.rpc_fallback_activations_total
            .with_label_values(&[network, provider])
            .inc();
    }

    /// Record a detected provider disagreement on a network.
    pub fn record_rpc_provider_disagreement(&self, network: &str) {
        self.rpc_provider_disagreements_total
            .with_label_values(&[network])
            .inc();
    }

    /// Record a bounded-retry outcome for a network.
    pub fn record_rpc_retry_outcome(&self, network: &str, outcome: &str) {
        self.rpc_retry_outcomes_total
            .with_label_values(&[network, outcome])
            .inc();
    }

    /// Increment the active WebSocket connection count (call on connect).
    pub fn ws_connect(&self) {
        self.ws_connections_active.inc();
        self.ws_connections_total.inc();
    }

    /// Decrement the active WebSocket connection count (call on disconnect).
    pub fn ws_disconnect(&self) {
        self.ws_connections_active.dec();
        self.ws_disconnections_total.inc();
    }

    /// Set the pool state gauges.
    ///
    /// Pass the current counts of active, resolved, and cancelled pools as
    /// retrieved from the database or in-memory cache.
    pub fn set_pool_counts(&self, active: u64, resolved: u64, cancelled: u64) {
        self.active_pools.set(active as f64);
        self.resolved_pools.set(resolved as f64);
        self.cancelled_pools.set(cancelled as f64);
    }

    /// Record a new prediction event.
    ///
    /// This method increments *all* time-window buckets simultaneously; a
    /// separate background roller can reset individual windows on a schedule.
    /// `amount_stroops` is the stake amount in Stellar stroops.
    pub fn record_prediction(&self, amount_stroops: u64) {
        for window in &["1m", "5m", "1h", "24h"] {
            self.predictions_total.with_label_values(&[window]).inc();
            self.prediction_volume_stroops_total
                .with_label_values(&[window])
                .inc_by(amount_stroops as f64);
        }
    }

    /// Encode all registered metrics into the Prometheus text exposition format.
    ///
    /// Returns the UTF-8 encoded text ready to be served at `/metrics`.
    /// Returns an error if encoding fails or the output is not valid UTF-8
    /// (neither should happen in practice).
    pub fn gather_text(&self) -> Result<String, prometheus::Error> {
        let encoder = TextEncoder::new();
        let metric_families = self.registry.gather();
        let mut buffer = Vec::new();
        encoder
            .encode(&metric_families, &mut buffer)
            .map_err(|e| prometheus::Error::Msg(format!("failed to encode metrics: {e}")))?;
        String::from_utf8(buffer)
            .map_err(|e| prometheus::Error::Msg(format!("invalid metrics UTF-8: {e}")))
    }
}

/// Documented performance budgets for core read endpoints.
///
/// These budgets are evaluated at the reference load described in
/// `docs/perf-budgets.md` (seeded Postgres + Redis, 50 concurrent clients,
/// 60 s steady state).  They are intentionally expressed as *p95 latency* and
/// *max database round-trips per request* so that regressions surface in CI
/// before they reach users.
///
/// The `endpoint` label is a small, fixed set — never derive it from a URL
/// path or user input, to keep cardinality bounded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoreReadBudget {
    /// Stable, low-cardinality endpoint label.
    pub endpoint: &'static str,
    /// p95 end-to-end latency budget in seconds at the reference load.
    pub p95_latency_secs: f64,
    /// Maximum number of database round-trips allowed per request.
    pub max_db_roundtrips: u64,
}

impl CoreReadBudget {
    /// All documented core read budgets.
    pub const ALL: &'static [CoreReadBudget] = &[
        CoreReadBudget {
            endpoint: "pool_list",
            p95_latency_secs: 0.150,
            max_db_roundtrips: 3,
        },
        CoreReadBudget {
            endpoint: "pool_detail",
            p95_latency_secs: 0.100,
            max_db_roundtrips: 4,
        },
        CoreReadBudget {
            endpoint: "prediction_history",
            p95_latency_secs: 0.200,
            max_db_roundtrips: 3,
        },
    ];

    /// Look up the budget for a given endpoint label, if one is documented.
    pub fn for_endpoint(endpoint: &str) -> Option<&'static CoreReadBudget> {
        Self::ALL.iter().find(|b| b.endpoint == endpoint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Metrics::new()` must succeed without panicking.
    #[test]
    fn metrics_new_does_not_panic() {
        let result = Metrics::new();
        assert!(result.is_ok(), "Metrics::new() must not return an error");
    }

    /// All expected metric names are registered in the Prometheus registry.
    #[test]
    fn metrics_registers_all_expected_metrics() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");

        // Gauge / Histogram scalar metrics appear immediately after registration.
        let families = metrics.registry.gather();
        let names: Vec<&str> = families.iter().map(|f| f.get_name()).collect();

        // Original scalar metrics
        assert!(names.contains(&"app_up"), "app_up must be registered");
        assert!(
            names.contains(&"app_build_info"),
            "app_build_info must be registered"
        );
        assert!(
            names.contains(&"app_memory_used_bytes"),
            "app_memory_used_bytes must be registered"
        );
        assert!(
            names.contains(&"app_price_cache_assets"),
            "app_price_cache_assets must be registered"
        );
        assert!(
            names.contains(&"app_price_cache_fetch_duration_seconds"),
            "app_price_cache_fetch_duration_seconds must be registered"
        );
        // New scalar metrics (gauges/counters without labels appear immediately)
        assert!(
            names.contains(&"app_ws_connections_active"),
            "app_ws_connections_active must be registered"
        );
        assert!(
            names.contains(&"app_resolved_pools"),
            "app_resolved_pools must be registered"
        );
        assert!(
            names.contains(&"app_cancelled_pools"),
            "app_cancelled_pools must be registered"
        );
        assert!(
            names.contains(&"app_worker_queue_depth"),
            "app_worker_queue_depth must be registered"
        );
        assert!(
            names.contains(&"app_worker_dlq_depth"),
            "app_worker_dlq_depth must be registered"
        );
        assert!(
            names.contains(&"app_indexer_last_indexed_ledger"),
            "app_indexer_last_indexed_ledger must be registered"
        );
        assert!(
            names.contains(&"app_indexer_last_indexed_ledger_close_time_seconds"),
            "app_indexer_last_indexed_ledger_close_time_seconds must be registered"
        );
        assert!(
            names.contains(&"app_indexer_projection_lag_ledgers"),
            "app_indexer_projection_lag_ledgers must be registered"
        );
        assert!(
            names.contains(&"app_indexer_load_shed_active"),
            "app_indexer_load_shed_active must be registered"
        );

        // HistogramVec and CounterVec metrics only appear in gather() after
        // at least one label set has been used — seed them now.
        metrics.record_db_query("test_query", "ok", 0.001);
        metrics.record_redis_op("get", "ok", 0.0005);
        metrics
            .http_requests_total
            .with_label_values(&["GET", "/health", "200"])
            .inc();

        let families = metrics.registry.gather();
        let names: Vec<&str> = families.iter().map(|f| f.get_name()).collect();

        assert!(
            names.contains(&"app_db_query_duration_seconds"),
            "app_db_query_duration_seconds must be registered after first use"
        );
        assert!(
            names.contains(&"app_redis_operation_duration_seconds"),
            "app_redis_operation_duration_seconds must be registered after first use"
        );
        assert!(
            names.contains(&"app_http_requests_total"),
            "app_http_requests_total must be registered after first use"
        );
    }

    /// `app_up` gauge is set to `1.0` immediately after initialization.
    #[test]
    fn metrics_app_up_is_one_after_init() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        assert_eq!(
            metrics.app_up.get(),
            1.0,
            "app_up must be 1.0 after initialization"
        );
    }

    /// `app_build_info` gauge is set to `1.0` immediately after initialization.
    #[test]
    fn metrics_app_info_is_one_after_init() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        assert_eq!(
            metrics.app_info.get(),
            1.0,
            "app_build_info must be 1.0 after initialization"
        );
    }

    /// `gather_text()` returns valid Prometheus text exposition format.
    #[test]
    fn metrics_gather_text_returns_valid_output() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        let text = metrics
            .gather_text()
            .expect("gather_text() must not return an error");

        assert!(
            text.contains("# HELP app_up"),
            "output must contain HELP comment for app_up"
        );
        assert!(
            text.contains("# TYPE app_up gauge"),
            "output must contain TYPE comment for app_up"
        );
        assert!(
            text.contains("app_up 1"),
            "output must contain app_up metric value"
        );
    }

    /// Calling `Metrics::new()` multiple times produces independent registries.
    #[test]
    fn metrics_new_can_be_called_multiple_times() {
        let m1 = Metrics::new().expect("first Metrics::new() must succeed");
        let m2 = Metrics::new().expect("second Metrics::new() must succeed");

        m1.http_requests_total
            .with_label_values(&["GET", "/health", "200"])
            .inc();

        let m2_text = m2.gather_text().expect("gather_text() must succeed");
        assert!(
            !m2_text.contains("GET"),
            "m2 registry must be independent of m1"
        );
    }

    /// `record_db_query` updates the histogram and counter.
    #[test]
    fn record_db_query_updates_metrics() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        metrics.record_db_query("get_pool", "ok", 0.005);

        let text = metrics.gather_text().expect("gather_text must succeed");
        assert!(
            text.contains("app_db_query_duration_seconds"),
            "db query histogram must appear in output"
        );
        assert!(
            text.contains("app_db_queries_total"),
            "db query counter must appear in output"
        );
    }

    /// `record_redis_op` updates the histogram and counter.
    #[test]
    fn record_redis_op_updates_metrics() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        metrics.record_redis_op("get", "ok", 0.001);

        let text = metrics.gather_text().expect("gather_text must succeed");
        assert!(
            text.contains("app_redis_operation_duration_seconds"),
            "redis op histogram must appear in output"
        );
    }

    /// WebSocket connect / disconnect helpers update the active gauge correctly.
    #[test]
    fn ws_connect_disconnect_updates_gauge() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        assert_eq!(metrics.ws_connections_active.get(), 0.0);

        metrics.ws_connect();
        metrics.ws_connect();
        assert_eq!(metrics.ws_connections_active.get(), 2.0);

        metrics.ws_disconnect();
        assert_eq!(metrics.ws_connections_active.get(), 1.0);
    }

    /// `set_pool_counts` updates all three pool state gauges.
    #[test]
    fn set_pool_counts_updates_all_gauges() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        metrics.set_pool_counts(10, 3, 1);

        assert_eq!(metrics.active_pools.get(), 10.0);
        assert_eq!(metrics.resolved_pools.get(), 3.0);
        assert_eq!(metrics.cancelled_pools.get(), 1.0);
    }

    /// `record_prediction` increments all four time-window counters.
    #[test]
    fn record_prediction_increments_all_windows() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        metrics.record_prediction(5_000_000);

        let text = metrics.gather_text().expect("gather_text must succeed");
        assert!(
            text.contains("app_predictions_total"),
            "predictions_total must appear after first use"
        );
        // All four windows should appear
        for window in &["1m", "5m", "1h", "24h"] {
            assert!(
                text.contains(&format!("window=\"{window}\"")),
                "window label '{window}' must appear in output"
            );
        }
    }

    /// HTTP 500 responses are tracked via the general request counter.
    #[test]
    fn http_500_responses_are_counted_by_status_label() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        metrics
            .http_requests_total
            .with_label_values(&["GET", "/health", "500"])
            .inc();

        let text = metrics.gather_text().expect("gather_text() must succeed");
        assert!(
            text.contains("app_http_requests_total"),
            "output must contain app_http_requests_total"
        );
    }

    /// `SharedMetrics` (Arc<Metrics>) can be cloned and used from multiple owners.
    #[test]
    fn shared_metrics_can_be_cloned() {
        let metrics: SharedMetrics = Arc::new(Metrics::new().expect("Metrics::new() must succeed"));
        let cloned = metrics.clone();

        cloned
            .http_requests_total
            .with_label_values(&["POST", "/api/v1/pools", "201"])
            .inc();

        let text = metrics
            .gather_text()
            .expect("gather_text() must succeed on original");
        assert!(
            text.contains("app_http_requests_total"),
            "original must see counter incremented via clone"
        );
    }

    /// `record_worker_queue_depth` updates queue depth and DLQ depth gauges.
    #[test]
    fn record_worker_queue_depth_updates_gauges() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        assert_eq!(metrics.worker_queue_depth.get(), 0.0);
        assert_eq!(metrics.worker_dlq_depth.get(), 0.0);

        metrics.record_worker_queue_depth(12, 3);
        assert_eq!(metrics.worker_queue_depth.get(), 12.0);
        assert_eq!(metrics.worker_dlq_depth.get(), 3.0);
    }

    /// `record_indexer_projection` updates the ledger, close-time, and
    /// ledger-lag gauges for a fully described projection.
    #[test]
    fn record_indexer_projection_updates_lag_gauges() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        metrics.record_indexer_projection(42_000, Some(1_700_000_000), Some(42_005));

        assert_eq!(metrics.indexer_last_indexed_ledger.get(), 42_000.0);
        assert_eq!(
            metrics.indexer_last_indexed_ledger_close_time_seconds.get(),
            1_700_000_000.0
        );
        assert_eq!(metrics.indexer_projection_lag_ledgers.get(), 5.0);
    }

    /// Missing-gauge behavior (#444): when the provider omits the ledger close
    /// time the close-time gauge keeps its previous value instead of zeroing,
    /// while ledger-sequence gauges still advance. A zeroed gauge would read
    /// as maximally fresh and silently disable the freshness SLI.
    #[test]
    fn record_indexer_projection_without_close_time_keeps_previous_value() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        metrics.record_indexer_projection(100, Some(1_700_000_000), Some(120));

        metrics.record_indexer_projection(110, None, None);
        assert_eq!(
            metrics.indexer_last_indexed_ledger_close_time_seconds.get(),
            1_700_000_000.0,
            "close-time gauge must not be zeroed when the input is missing"
        );
        assert_eq!(metrics.indexer_last_indexed_ledger.get(), 110.0);
        assert_eq!(
            metrics.indexer_projection_lag_ledgers.get(),
            20.0,
            "ledger-lag gauge must keep its last value when the head is unknown"
        );
    }

    /// A head at or below the projected ledger must clamp to zero lag rather
    /// than underflowing.
    #[test]
    fn record_indexer_projection_saturates_ledger_lag_at_zero() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        metrics.record_indexer_projection(200, Some(10), Some(199));
        assert_eq!(metrics.indexer_projection_lag_ledgers.get(), 0.0);
    }

    /// Load-shedding helpers expose the active flag and skipped-kind labels.
    #[test]
    fn indexer_load_shed_metrics_record_state_and_skips() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        assert_eq!(metrics.indexer_load_shed_active.get(), 0.0);

        metrics.record_indexer_load_shed(true);
        assert_eq!(metrics.indexer_load_shed_active.get(), 1.0);

        metrics.record_indexer_enrichment_skipped("ws_broadcast");
        metrics.record_indexer_enrichment_skipped("cache_invalidate");

        let text = metrics.gather_text().expect("gather_text must succeed");
        assert!(
            text.contains("app_indexer_enrichment_skipped_total"),
            "skipped-enrichment counter must appear after first use"
        );
        assert!(text.contains("kind=\"ws_broadcast\""));
        assert!(text.contains("kind=\"cache_invalidate\""));

        metrics.record_indexer_load_shed(false);
        assert_eq!(metrics.indexer_load_shed_active.get(), 0.0);
    }

    /// Every documented core read budget has a stable, non-empty label and
    /// positive thresholds.
    #[test]
    fn core_read_budgets_are_well_formed() {
        assert!(!CoreReadBudget::ALL.is_empty());
        for budget in CoreReadBudget::ALL {
            assert!(!budget.endpoint.is_empty());
            assert!(budget.p95_latency_secs > 0.0);
            assert!(budget.max_db_roundtrips > 0);
        }
    }

    /// `for_endpoint` resolves documented labels and rejects unknown ones.
    #[test]
    fn core_read_budget_lookup() {
        assert!(CoreReadBudget::for_endpoint("pool_list").is_some());
        assert!(CoreReadBudget::for_endpoint("pool_detail").is_some());
        assert!(CoreReadBudget::for_endpoint("prediction_history").is_some());
        assert!(CoreReadBudget::for_endpoint("unknown").is_none());
    }

    /// `record_core_read` observes latency and round-trips, and flags
    /// violations of both budgets.
    #[test]
    fn record_core_read_flags_budget_violations() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");

        // Within budget: no violation counters incremented.
        metrics.record_core_read("pool_list", Duration::from_millis(50), 2);
        let text = metrics.gather_text().expect("gather_text must succeed");
        assert!(text.contains("app_core_read_duration_seconds"));
        assert!(text.contains("app_core_read_db_roundtrips"));

        // Over latency budget.
        metrics.record_core_read("pool_list", Duration::from_millis(500), 2);
        // Over query budget.
        metrics.record_core_read("pool_list", Duration::from_millis(50), 10);

        let text = metrics.gather_text().expect("gather_text must succeed");
        assert!(
            text.contains("app_core_read_latency_budget_exceeded_total"),
            "latency budget violation counter must appear"
        );
        assert!(
            text.contains("app_core_read_query_budget_exceeded_total"),
            "query budget violation counter must appear"
        );
    }

    /// Unknown endpoints are still observed but never flagged.
    #[test]
    fn record_core_read_unknown_endpoint_is_not_flagged() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");
        metrics.record_core_read("not_a_core_read", Duration::from_secs(10), 100);

        let text = metrics.gather_text().expect("gather_text must succeed");
        assert!(text.contains("app_core_read_duration_seconds"));
        assert!(!text.contains("app_core_read_latency_budget_exceeded_total"));
        assert!(!text.contains("app_core_read_query_budget_exceeded_total"));
    }

    /// Abuse-control helpers record decisions, rejections, and validation-cost
    /// failures with the expected labels.
    #[test]
    fn abuse_control_helpers_record_metrics() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");

        metrics.record_abuse_quota_decision("market_create", "testnet", true);
        metrics.record_abuse_quota_decision("market_create", "testnet", false);
        metrics.record_min_validation_cost_rejection("wallet_action", "testnet");

        let text = metrics.gather_text().expect("gather_text must succeed");
        assert!(text.contains("app_abuse_quota_decisions_total"));
        assert!(text.contains("outcome=\"allowed\""));
        assert!(text.contains("outcome=\"rejected\""));
        assert!(text.contains("app_abuse_quota_rejections_total"));
        assert!(text.contains("app_abuse_min_validation_cost_rejections_total"));
        assert!(text.contains("action_class=\"market_create\""));
        assert!(text.contains("action_class=\"wallet_action\""));
        assert!(text.contains("network=\"testnet\""));
    }

    /// RPC quota/failover helpers record all expected metric families.
    #[test]
    fn rpc_quota_failover_helpers_record_metrics() {
        let metrics = Metrics::new().expect("Metrics::new() must succeed");

        metrics.record_rpc_request("mainnet", "critical", "provider_a");
        metrics.record_rpc_quota_rejection("mainnet", "low");
        metrics.record_rpc_provider_health_transition("mainnet", "provider_a", "unhealthy");
        metrics.record_rpc_fallback_activation("mainnet", "provider_b");
        metrics.record_rpc_provider_disagreement("mainnet");
        metrics.record_rpc_retry_outcome("mainnet", "exhausted");

        let text = metrics.gather_text().expect("gather_text must succeed");
        assert!(text.contains("app_rpc_requests_total"));
        assert!(text.contains("priority_class=\"critical\""));
        assert!(text.contains("provider=\"provider_a\""));
        assert!(text.contains("app_rpc_quota_rejections_total"));
        assert!(text.contains("app_rpc_provider_health_transitions_total"));
        assert!(text.contains("to_state=\"unhealthy\""));
        assert!(text.contains("app_rpc_fallback_activations_total"));
        assert!(text.contains("app_rpc_provider_disagreements_total"));
        assert!(text.contains("app_rpc_retry_outcomes_total"));
        assert!(text.contains("outcome=\"exhausted\""));
    }
}
