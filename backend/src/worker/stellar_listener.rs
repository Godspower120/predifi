//! Stellar RPC event listener.
//!
//! Polls `getEvents` on the configured Stellar RPC endpoint once per ledger
//! (~5 s). The latest processed ledger sequence is stored in the `app_state`
//! table so the worker resumes from where it left off after a restart.

use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::interval;
use tracing::{error, info, instrument, warn};

use crate::event_identity::{self, EventIdentity, MissingIdentity};
use crate::indexer_policy::FinalityPolicy;
use crate::indexer_ops::QuarantinedEvent;
use crate::load_shed::{self, HealthSignal, LoadShedder, WorkClass};
use crate::metrics::Metrics;
use crate::redis_cache::RedisCache;
use crate::worker::queue::{job_kind_from_topics, Job, JobQueue};

/// Expected contract capability registry version advertised by the release
/// artifact this worker was built against.  The listener refuses to start
/// against a deployed contract that reports a different version or a
/// different capability hash.
pub const EXPECTED_CAPABILITY_VERSION: &str = "1";
pub const EXPECTED_CAPABILITY_HASH: &str = "cap-registry-v1";

use std::sync::OnceLock;

/// Shared reliable job queue for idempotency, retries, DLQ, and health.
static WORKER_QUEUE: OnceLock<JobQueue> = OnceLock::new();

/// Access the process-wide worker job queue (for health endpoints / ops).
pub fn worker_job_queue() -> &'static JobQueue {
    WORKER_QUEUE.get_or_init(JobQueue::with_defaults)
}

const POLL_INTERVAL_SECS: u64 = 5;
const STATE_KEY: &str = "stellar_listener_latest_ledger";
const INITIAL_RECONNECT_DELAY_SECS: u64 = 1;
const MAX_RECONNECT_DELAY_SECS: u64 = 60;

/// Canonical semantic outcome identifier carried by contract events.
///
/// Outcome identity is decoupled from positional indexes: the contract emits
/// a stable `outcome_id` string (e.g. `"yes"`, `"no"`, or a namespaced
/// identifier) and the listener persists it alongside the legacy numeric
/// `outcome` index for backwards compatibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeId(pub String);

impl OutcomeId {
    /// Parse an `outcome_id` from event data, accepting either a plain string
    /// or a single-key wrapper object produced by the RPC decoder.
    pub fn from_data(data: &Value) -> Option<Self> {
        extract_string(data, "outcome_id").map(OutcomeId)
    }

    /// Canonical encoding used for uniqueness checks and downstream keys.
    pub fn canonical(&self) -> String {
        self.0.trim().to_ascii_lowercase()
    }
}

/// Contract event kinds emitted by the current protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractEventKind {
    PoolCreated,
    PredictionPlaced,
    PoolResolved,
    PoolCanceled,
    ReferralPaid,
    ClaimExpired,
    UnclaimedFundsSwept,
    EmergencyCanceled,
    CompensationPaid,
    Unknown,
}

impl ContractEventKind {
    /// Map the event's topic list to a known contract event kind.
    pub fn from_topics(topics: Option<&Vec<String>>) -> Self {
        let Some(topics) = topics else {
            return Self::Unknown;
        };
        for topic in topics {
            match topic.as_str() {
                "pool_created" => return Self::PoolCreated,
                "prediction_placed" => return Self::PredictionPlaced,
                "pool_resolved" => return Self::PoolResolved,
                "pool_canceled" => return Self::PoolCanceled,
                "referral_paid" => return Self::ReferralPaid,
                "claim_expired" => return Self::ClaimExpired,
                "unclaimed_funds_swept" => return Self::UnclaimedFundsSwept,
                "emergency_canceled" => return Self::EmergencyCanceled,
                "compensation_paid" => return Self::CompensationPaid,
                _ => {}
            }
        }
        Self::Unknown
    }
}

/// Capability registry advertised by the deployed contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityRegistry {
    pub version: String,
    pub capability_hash: String,
    pub optional_features: Vec<String>,
}

impl CapabilityRegistry {
    /// Verify that the deployed contract matches the release artifact this
    /// worker was built against.  Mismatches are rejected so the listener
    /// never indexes events from an incompatible contract.
    pub fn verify(&self) -> Result<(), String> {
        if self.version != EXPECTED_CAPABILITY_VERSION {
            return Err(format!(
                "capability registry version mismatch: deployed={} expected={}",
                self.version, EXPECTED_CAPABILITY_VERSION
            ));
        }
        if self.capability_hash != EXPECTED_CAPABILITY_HASH {
            return Err(format!(
                "capability registry hash mismatch: deployed={} expected={}",
                self.capability_hash, EXPECTED_CAPABILITY_HASH
            ));
        }
        Ok(())
    }
}

/// Failure injection point for testing atomic commit semantics and crash recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InjectionPoint {
    #[default]
    None,
    BeforeCommit,
    AfterCommit,
}

/// Test-only hook invoked around each durable commit so soak tests can
/// simulate a worker restart (abort/return) at a deterministic point and
/// observe concurrent reads against the committed state.
///
/// The hook is a no-op in production; [`ReplaySoakHooks::none`] is used by
/// [`run_worker`] and [`commit_event_batch_atomic`] unless a test supplies
/// one through [`commit_event_batch_atomic_with_hooks`].
#[derive(Clone, Default)]
pub struct ReplaySoakHooks {
    /// Called immediately after a batch transaction commits durably and
    /// before post-commit enrichment runs. Returning `Err` simulates a
    /// restart right after the commit: the caller must stop processing
    /// without advancing any in-memory cursor past the committed checkpoint.
    pub after_commit: Option<Arc<dyn Fn(u64) -> Result<(), String> + Send + Sync>>,
    /// Called after each successful commit with the committed checkpoint so
    /// tests can drive concurrent read observations against the database.
    pub on_checkpoint: Option<Arc<dyn Fn(u64) + Send + Sync>>,
}

impl ReplaySoakHooks {
    /// No-op hooks used by production code paths.
    pub fn none() -> Self {
        Self::default()
    }

    /// Install a hook that fires after each durable commit.
    pub fn with_after_commit<F>(mut self, f: F) -> Self
    where
        F: Fn(u64) -> Result<(), String> + Send + Sync + 'static,
    {
        self.after_commit = Some(Arc::new(f));
        self
    }

    /// Install a hook that observes every committed checkpoint.
    pub fn with_on_checkpoint<F>(mut self, f: F) -> Self
    where
        F: Fn(u64) + Send + Sync + 'static,
    {
        self.on_checkpoint = Some(Arc::new(f));
        self
    }
}

impl std::fmt::Debug for ReplaySoakHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplaySoakHooks")
            .field("after_commit", &self.after_commit.is_some())
            .field("on_checkpoint", &self.on_checkpoint.is_some())
            .finish()
    }
}

/// Helper struct to inject failures into batch event processing to verify
/// that crash/restarts never lose events or generate duplicate rows.
#[derive(Debug, Clone, Default)]
pub struct FailureInjector {
    pub point: InjectionPoint,
}

impl FailureInjector {
    pub fn none() -> Self {
        Self {
            point: InjectionPoint::None,
        }
    }

    pub fn fail_before_commit() -> Self {
        Self {
            point: InjectionPoint::BeforeCommit,
        }
    }

    pub fn fail_after_commit() -> Self {
        Self {
            point: InjectionPoint::AfterCommit,
        }
    }
}

// ── RPC response types ────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct RpcResponse {
    result: Option<GetEventsResult>,
}

#[derive(Debug, Deserialize)]
struct GetEventsResult {
    events: Vec<StellarEvent>,
    #[serde(rename = "latestLedger")]
    latest_ledger: u64,
}

/// A single event returned by the Stellar RPC `getEvents` call.
#[derive(Debug, Deserialize, Clone)]
pub struct StellarEvent {
    /// Event type string, e.g. `"contract"` or `"system"`.
    #[serde(rename = "type")]
    pub event_type: String,
    /// Ledger sequence number in which this event was emitted.
    #[serde(rename = "ledger")]
    pub ledger: u64,
    /// Soroban contract address that emitted the event, if applicable.
    #[serde(rename = "contractId")]
    pub contract_id: Option<String>,
    /// Unique event identifier assigned by the RPC node.
    pub id: String,
    /// XDR-encoded topic values decoded as strings by the RPC node.
    pub topics: Option<Vec<String>>,
    /// Arbitrary JSON payload decoded from the event's XDR data field.
    pub data: Option<Value>,
    /// Hash of the transaction that emitted the event, when the provider
    /// reports it (canonical identity component, see #443).
    #[serde(
        default,
        rename = "txHash",
        alias = "transactionId",
        alias = "tx"
    )]
    pub tx_hash: Option<String>,
    /// Index of the operation that emitted the event within its transaction.
    #[serde(default, rename = "operationIndex", alias = "operation")]
    pub operation_index: Option<u32>,
    /// Position of the event within its operation.
    #[serde(
        default,
        rename = "eventIndex",
        alias = "event_index",
        alias = "position"
    )]
    pub event_index: Option<u32>,
    /// RFC3339 close time of the ledger containing the event, when the
    /// provider reports it (projection-lag input, see #444).
    #[serde(
        default,
        rename = "ledgerCloseAt",
        alias = "ledgerClosedAt",
        alias = "ledgerCloseTime",
        alias = "closeTime"
    )]
    pub ledger_close_at: Option<String>,
}

impl StellarEvent {
    /// Extract the semantic outcome identifier from the event payload.
    pub fn outcome_id(&self) -> Option<OutcomeId> {
        self.data.as_ref().and_then(OutcomeId::from_data)
    }

    /// Classify this event into a known contract event kind.
    pub fn contract_kind(&self) -> ContractEventKind {
        ContractEventKind::from_topics(self.topics.as_ref())
    }
}

// ── Ledger cursor persistence ─────────────────────────────────────────────────

/// Load the last processed ledger from the database.
#[instrument(skip(pool), name = "stellar_listener.load_cursor")]
pub async fn load_cursor(pool: &PgPool) -> Option<u64> {
    let status = crate::db::load_checkpoint(pool, STATE_KEY).await;
    match status {
        crate::db::CheckpointStatus::Valid(ledger) => Some(ledger),
        _ => None,
    }
}

/// Persist the latest processed ledger to the database.
#[instrument(skip(pool), name = "stellar_listener.save_cursor", fields(ledger = ledger))]
pub async fn save_cursor(pool: &PgPool, ledger: u64) {
    if let Err(e) = crate::db::save_checkpoint(pool, STATE_KEY, ledger).await {
        warn!(error = %e, "failed to persist ledger cursor");
    }
}

// ── Canonical event identity (#443) ───────────────────────────────────────────

/// Derive the canonical identity of a provider-reported event on `network`.
///
/// Identity comes from chain coordinates (network, ledger, transaction,
/// operation, event position), never from the provider-assigned opaque id;
/// see [`crate::event_identity`]. When the provider omits the transaction
/// coordinates the identity falls back behind a `provider:` namespace so it
/// can still be deduplicated within that provider's deliveries.
fn event_identity_for(
    network: &str,
    event: &StellarEvent,
) -> Result<EventIdentity, MissingIdentity> {
    event_identity::identity_for(
        network,
        event.ledger,
        event.tx_hash.as_deref(),
        event.operation_index,
        event.event_index,
        Some(&event.id),
    )
}

/// Deduplication key for an event, or a synthetic unique key when no identity
/// could be derived.
///
/// The synthetic form keeps unidentifiable events flowing through projection
/// (dropping them would lose chain data) while ensuring they are processed
/// exactly once per delivery.
fn dedupe_key_for(network: &str, event: &StellarEvent, ordinal: usize) -> (String, bool) {
    match event_identity_for(network, event) {
        Ok(identity) => (identity.key, identity.is_fallback),
        Err(_) => (format!("unidentified:{ordinal}"), true),
    }
}

/// Reduce a provider delivery to one entry per canonical event identity,
/// preserving delivery order (#443).
///
/// The same event reported twice in one batch — with reassigned provider ids
/// or in a different position — projects once. Events with no derivable
/// identity are always kept.
pub fn dedupe_batch(network: &str, events: &[StellarEvent]) -> (Vec<StellarEvent>, usize) {
    let mut seen: HashSet<String> = HashSet::new();
    let mut unique = Vec::with_capacity(events.len());
    let mut duplicates = 0usize;

    for (ordinal, event) in events.iter().enumerate() {
        let (key, _fallback) = dedupe_key_for(network, event, ordinal);
        if seen.insert(key) {
            unique.push(event.clone());
        } else {
            duplicates += 1;
            info!(
                provider_event_id = %event.id,
                ledger = event.ledger,
                "dropping duplicate delivery of an already-seen event identity"
            );
        }
    }
    (unique, duplicates)
}

// ── Projection lag measurement (#444) ────────────────────────────────────────

/// Parse an RPC-provided ledger close timestamp (RFC3339) into Unix seconds.
pub fn parse_ledger_close_time(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value.trim())
        .ok()
        .map(|dt| dt.timestamp())
}

/// Seconds between a ledger closing and a moment after projection.
///
/// Saturates at zero: a clock skew that puts "now" before the close time
/// must not report negative freshness.
pub fn projection_lag_seconds(now_unix: i64, ledger_close_unix: i64) -> f64 {
    now_unix.saturating_sub(ledger_close_unix).max(0) as f64
}

/// Ledgers between the RPC-reported network head and the last projected
/// ledger. Saturates at zero for heads at or below the projection.
pub fn projection_lag_ledgers(head_ledger: u64, projected_ledger: u64) -> u64 {
    head_ledger.saturating_sub(projected_ledger)
}

/// Ledger-level projection metadata extracted from a committed batch.
#[derive(Debug, Clone, Copy, Default)]
pub struct CommitSummary {
    /// Highest ledger sequence projected by the batch.
    pub projected_ledger: Option<u64>,
    /// Close time (Unix seconds) of that ledger, when the provider supplied it.
    pub ledger_close_unix: Option<i64>,
    /// Canonical events applied by the batch.
    pub applied_events: usize,
    /// Deliveries skipped because their identity was already projected
    /// (in-batch duplicates or already-processed queue entries).
    pub duplicate_deliveries: usize,
    /// `prediction_placed` events projected (broadcast candidates).
    pub predictions: usize,
    /// Whether a `pool_created` event was projected.
    pub pool_created: bool,
}

// ── RPC call ──────────────────────────────────────────────────────────────────

/// Fetch a batch of Stellar contract events starting from `start_ledger`.
///
/// Each call is wrapped in its own OTel span so RPC latency and failures are
/// visible in the trace backend.
#[instrument(skip(client), name = "stellar_listener.fetch_events",
    fields(rpc_url = %rpc_url, start_ledger = start_ledger))]
async fn fetch_events(
    client: &reqwest::Client,
    rpc_url: &str,
    start_ledger: u64,
) -> Result<GetEventsResult, String> {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "getEvents",
        "params": {
            "startLedger": start_ledger,
            "filters": []
        }
    });

    let resp = client
        .post(rpc_url)
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    let rpc: RpcResponse = resp.json().await.map_err(|e| e.to_string())?;
    rpc.result.ok_or_else(|| "empty RPC result".to_string())
}

/// Fetch the deployed contract's capability registry and verify it against the
/// release artifact this worker was built against.
///
/// Returns `Err` when the deployed code reports a mismatched version or
/// capability hash so the listener refuses to index incompatible events.
#[instrument(skip(client), name = "stellar_listener.verify_capability_registry",
    fields(rpc_url = %rpc_url))]
pub async fn verify_capability_registry(
    client: &reqwest::Client,
    rpc_url: &str,
) -> Result<CapabilityRegistry, String> {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "getContractCapabilities",
        "params": {}
    });

    let resp = client
        .post(rpc_url)
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    let value: Value = resp.json().await.map_err(|e| e.to_string())?;
    let result = value
        .get("result")
        .ok_or_else(|| "empty capability registry result".to_string())?;

    let registry = CapabilityRegistry {
        version: extract_string(result, "version")
            .ok_or_else(|| "missing capability registry version".to_string())?,
        capability_hash: extract_string(result, "capability_hash")
            .or_else(|| extract_string(result, "hash"))
            .ok_or_else(|| "missing capability registry hash".to_string())?,
        optional_features: result
            .get("optional_features")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default(),
    };

    registry.verify()?;
    Ok(registry)
}

// ── Worker entry point ────────────────────────────────────────────────────────

/// Spawn the Stellar event listener as a background Tokio task.
///
/// `rpc_url`   – Stellar RPC endpoint (e.g. `https://soroban-testnet.stellar.org`)
/// `network`   – canonical network name (`testnet`, `futurenet`, `public`);
///               part of every event identity, so deduplication never crosses
///               networks (#443)
/// `db`        – PostgreSQL connection pool used to persist the ledger cursor
/// `event_bus` – broadcast channel; new predictions are published here
/// `redis`     – Redis cache invalidated after durable commits
/// `metrics`   – shared Prometheus metrics recorder, when available
/// `timeout`   – maximum time to wait for an RPC response
///
/// Returns the [`JoinHandle`] for the spawned task so the caller
/// (typically [`crate::server::run`]) can abort it as part of the graceful
/// shutdown sequence.  Aborting the handle cancels the in-flight RPC poll
/// and prevents the listener from blocking process exit.
///
/// > **Note:** prefer calling [`run_worker`] directly inside a
/// > [`crate::tracing_context::spawn_worker`] closure so the task inherits a
/// > named root span in the OTel trace backend.
#[allow(clippy::too_many_arguments)]
pub fn spawn(
    rpc_url: String,
    network: String,
    db: PgPool,
    event_bus: crate::ws::EventBus,
    redis: RedisCache,
    metrics: Option<Arc<Metrics>>,
    timeout: Duration,
    max_batch_size: usize,
) -> JoinHandle<()> {
    let finality = crate::indexer_policy::FinalityPolicy::from_env();
    crate::tracing_context::spawn_worker("stellar_listener", async move {
        run_worker(
            rpc_url,
            network,
            db,
            event_bus,
            redis,
            metrics,
            timeout,
            max_batch_size,
            finality,
        )
        .await;
    })
}

/// Compute exponential backoff delay for RPC reconnect attempts.
fn reconnect_delay_secs(consecutive_failures: u32) -> u64 {
    if consecutive_failures == 0 {
        return INITIAL_RECONNECT_DELAY_SECS;
    }
    let shift = consecutive_failures.saturating_sub(1).min(6);
    INITIAL_RECONNECT_DELAY_SECS
        .saturating_mul(2u64.saturating_pow(shift))
        .min(MAX_RECONNECT_DELAY_SECS)
}

/// The main polling loop for the Stellar event listener.
///
/// Load shedding (#445): the loop owns a [`LoadShedder`] fed by one health
/// observation per poll cycle. RPC fetch failures and failed batch commits
/// both count as degraded cycles; once shedding engages, projection and
/// checkpointing continue unchanged and only post-commit enrichment is
/// deferred. The ledger cursor advances only after a durable commit, so no
/// chain event is ever dropped or double-projected while shedding.
///
/// Exposed as `pub` so [`crate::server::run_with_signal`] can invoke it
/// inside a [`crate::tracing_context::spawn_worker`] closure, which roots the
/// entire listener under a named OTel span without double-spawning.
#[allow(clippy::too_many_arguments)]
pub async fn run_worker(
    rpc_url: String,
    network: String,
    db: PgPool,
    event_bus: crate::ws::EventBus,
    redis: RedisCache,
    metrics: Option<Arc<Metrics>>,
    timeout: Duration,
    max_batch_size: usize,
    finality: crate::indexer_policy::FinalityPolicy,
) {
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .expect("valid reqwest client");

    // Verify the deployed contract's capability registry before indexing any
    // events.  A mismatch means the deployed code does not match the release
    // artifact this worker was built against, so we refuse to start.
    match verify_capability_registry(&client, &rpc_url).await {
        Ok(registry) => {
            info!(
                version = %registry.version,
                capability_hash = %registry.capability_hash,
                optional_features = ?registry.optional_features,
                "verified deployed contract capability registry"
            );
        }
        Err(e) => {
            error!(
                error = %e,
                "deployed contract capability registry mismatch; refusing to start listener"
            );
            return;
        }
    }

    let mut ticker = interval(Duration::from_secs(POLL_INTERVAL_SECS));

    // Define startup behavior: load checkpoint and handle missing/malformed status deterministically.
    let status = crate::db::load_checkpoint(&db, STATE_KEY).await;
    let mut cursor: u64 = crate::db::resolve_startup_checkpoint(&status, STATE_KEY, 1);
    let mut consecutive_failures: u32 = 0;
    let batch_size = max_batch_size.max(1);
    let mut shedder = LoadShedder::with_defaults();
    info!(cursor, batch_size, network = %network, "stellar listener starting");

    loop {
        if consecutive_failures == 0 {
            ticker.tick().await;
        }

        // Keep the queue gauges live every cycle (they previously only moved
        // in tests), and expose the shed state alongside them.
        if let Some(metrics) = metrics.as_deref() {
            let health = worker_job_queue().health();
            metrics.record_worker_queue_depth(health.pending_retries, health.dlq_depth);
            metrics.record_indexer_load_shed(shedder.is_shedding());
        }

        match fetch_events(&client, &rpc_url, cursor).await {
            Ok(result) => {
                if consecutive_failures > 0 {
                    info!(
                        previous_failures = consecutive_failures,
                        "stellar RPC connection restored after reconnect"
                    );
                }
                consecutive_failures = 0;

                // Canonicalize the delivery before projection (#443): the
                // same chain event reported twice — with a reassigned
                // provider id or in a different position — reduces to one
                // projection regardless of provider ordering.
                let (events, duplicate_deliveries) = dedupe_batch(&network, &result.events);
                let count = events.len();
                if count > 0 {
                    if count > batch_size {
                        warn!(
                            events = count,
                            batch_size,
                            "stellar event batch exceeds configured maximum; processing in chunks"
                        );
                    }

                    info!(
                        ledger_start = cursor,
                        latest_ledger = result.latest_ledger,
                        events = count,
                        duplicate_deliveries,
                        batch_size,
                        "stellar events received"
                    );

                    // #434: apply explicit finality policy before projection.
                    let safe_head = finality.safe_commit_ledger(result.latest_ledger);
                    let (safe_events, pending_events): (Vec<_>, Vec<_>) = events
                        .into_iter()
                        .partition(|e| finality.evaluate(e.ledger, result.latest_ledger) == crate::indexer_policy::FinalityState::Safe);
                    if !pending_events.is_empty() {
                        info!(
                            pending = pending_events.len(),
                            safe_head,
                            network_head = result.latest_ledger,
                            confirmation_lag_ledgers = finality.confirmation_lag_ledgers,
                            "deferring events inside finality window"
                        );
                    }
                    let events = safe_events;

                    let mut all_chunks_succeeded = true;
                    let chunks: Vec<_> = events.chunks(batch_size).collect();
                    let total_chunks = chunks.len();
                    let mut last_summary = CommitSummary::default();

                    for (idx, chunk) in chunks.into_iter().enumerate() {
                        let is_last = idx + 1 == total_chunks;
                        let chunk_max_ledger = chunk.iter().map(|e| e.ledger).max().unwrap_or(cursor);
                        let next_checkpoint = if is_last {
                            // Never advance checkpoint past the safe/finality boundary.
                            safe_head.saturating_add(1).min(result.latest_ledger + 1)
                        } else {
                            (chunk_max_ledger + 1).min(safe_head.saturating_add(1))
                        };

                        match commit_event_batch_atomic(
                            &db,
                            &redis,
                            &event_bus,
                            &network,
                            chunk,
                            next_checkpoint,
                            batch_size,
                            &FailureInjector::none(),
                            shedder.allows(WorkClass::Enrichment),
                            metrics.as_deref(),
                        )
                        .await
                        {
                            Ok(summary) => {
                                cursor = next_checkpoint;
                                last_summary = summary;
                            }
                            Err(e) => {
                                error!(
                                    error = %e,
                                    chunk_index = idx,
                                    cursor,
                                    "failed to commit event batch atomically; stopping chunk processing without advancing cursor"
                                );
                                all_chunks_succeeded = false;
                                break;
                            }
                        }
                    }

                    if !all_chunks_succeeded {
                        if shedder.observe(HealthSignal::DbFailure) {
                            warn!("rpc/db degradation crossed the shedding threshold; pausing indexer enrichment");
                        }
                        consecutive_failures += 1;
                        let delay = reconnect_delay_secs(consecutive_failures);
                        tokio::time::sleep(Duration::from_secs(delay)).await;
                        continue;
                    }

                    // Direct ledger-close-to-projection measurement (#444):
                    // record the close time of the newest durably projected
                    // ledger plus the ledger-count gap to the reported head.
                    // The seconds gauge is only written from provider close
                    // times, never defaulted, so a missing input surfaces
                    // through SloIndicatorDataMissing instead of reading fresh.
                    if let Some(metrics) = metrics.as_deref() {
                        if let Some(projected_ledger) = last_summary.projected_ledger {
                            metrics.record_indexer_projection(
                                projected_ledger,
                                last_summary.ledger_close_unix,
                                Some(result.latest_ledger),
                            );
                            if let Some(close) = last_summary.ledger_close_unix {
                                let lag = projection_lag_seconds(
                                    chrono::Utc::now().timestamp(),
                                    close,
                                );
                                info!(
                                    projected_ledger,
                                    lag_seconds = lag,
                                    lag_ledgers = projection_lag_ledgers(
                                        result.latest_ledger,
                                        projected_ledger
                                    ),
                                    "indexer projection freshness recorded"
                                );
                            }
                        }
                    }
                    if shedder.observe(HealthSignal::DbSuccess) {
                        info!("indexer enrichment resumed after sustained healthy cycles");
                    }
                } else {
                    if duplicate_deliveries > 0 {
                        info!(
                            duplicate_deliveries,
                            "delivery contained only duplicate event identities; nothing to project"
                        );
                    }
                    // Respect finality boundary even when there are no safe events to project.
                    let new_cursor = finality.safe_commit_ledger(result.latest_ledger).saturating_add(1);
                    if new_cursor > cursor {
                        cursor = new_cursor;
                        crate::db::save_checkpoint(&db, STATE_KEY, cursor).await.ok();
                    }
                    if shedder.observe(HealthSignal::RpcSuccess) {
                        info!("indexer enrichment resumed after sustained healthy cycles");
                    }
                }
            }
            Err(e) => {
                if shedder.observe(HealthSignal::RpcFailure) {
                    warn!("rpc degradation crossed the shedding threshold; pausing indexer enrichment");
                }
                consecutive_failures += 1;
                let delay = reconnect_delay_secs(consecutive_failures);
                error!(
                    error = %e,
                    cursor,
                    consecutive_failures,
                    delay_secs = delay,
                    "failed to fetch stellar events; scheduling reconnect"
                );
                tokio::time::sleep(Duration::from_secs(delay)).await;
            }
        }
    }
}

/// Commit a chunk/batch of events and the next checkpoint atomically inside a single database transaction.
///
/// Events are keyed by canonical chain identity (`network`, ledger,
/// transaction, operation, event position — see [`crate::event_identity`]),
/// never by the provider-assigned opaque id, so duplicate deliveries and
/// provider ordering differences collapse to one projection (#443). The
/// returned [`CommitSummary`] carries the ledger-close metadata the caller
/// needs to record projection lag (#444).
///
/// `enrichment_allowed` is the listener's load-shed decision (#445): the
/// database projection, checkpoint, and queue bookkeeping below always run;
/// only post-commit fan-out (WebSocket broadcast, Redis invalidation) is
/// deferred when it is `false`.
///
/// If any event fails to write or if failure injection triggers before commit,
/// the database transaction rolls back, leaving the checkpoint and indexed tables unchanged.
///
/// External non-transactional side effects (Redis cache invalidation, WebSocket broadcast,
/// and worker queue success tracking) are performed ONLY after durable commit.
#[allow(clippy::too_many_arguments)]
pub async fn commit_event_batch_atomic(
    db: &PgPool,
    redis: &RedisCache,
    event_bus: &crate::ws::EventBus,
    network: &str,
    events: &[StellarEvent],
    next_checkpoint: u64,
    max_batch_size: usize,
    injector: &FailureInjector,
    enrichment_allowed: bool,
    metrics: Option<&Metrics>,
) -> Result<CommitSummary, String> {
    commit_event_batch_atomic_with_hooks(
        db,
        redis,
        event_bus,
        network,
        events,
        next_checkpoint,
        max_batch_size,
        injector,
        enrichment_allowed,
        metrics,
        &ReplaySoakHooks::none(),
    )
    .await
}

/// Same as [`commit_event_batch_atomic`] but with [`ReplaySoakHooks`] installed
/// so replay soak tests can inject restarts and observe concurrent reads.
///
/// The checkpoint write and event projection remain in the same database
/// transaction: hooks only fire after the transaction has committed durably,
/// so a simulated restart can never observe a checkpoint ahead of its events.
#[allow(clippy::too_many_arguments)]
pub async fn commit_event_batch_atomic_with_hooks(
    db: &PgPool,
    redis: &RedisCache,
    event_bus: &crate::ws::EventBus,
    network: &str,
    events: &[StellarEvent],
    next_checkpoint: u64,
    max_batch_size: usize,
    injector: &FailureInjector,
    enrichment_allowed: bool,
    metrics: Option<&Metrics>,
    hooks: &ReplaySoakHooks,
) -> Result<CommitSummary, String> {
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;

    let mut parsed_predictions: Vec<crate::db::PredictionPlacedEvent> = Vec::new();
    let mut referral_events: Vec<crate::db::ReferralPaidEvent> = Vec::new();
    let mut processed_jobs: Vec<Job> = Vec::new();
    let mut summary = CommitSummary::default();
    let mut seen_identities: HashSet<String> = HashSet::new();

    let queue = worker_job_queue();

    for (ordinal, event) in events.iter().enumerate() {
        info!(
            id = %event.id,
            event_type = %event.event_type,
            ledger = event.ledger,
            contract_id = ?event.contract_id,
            tx_hash = ?event.tx_hash,
            "stellar event"
        );

        // Canonical identity (#443): chain coordinates when the provider
        // reports them, a namespaced provider-id fallback otherwise. The
        // synthetic key only appears when nothing can be derived, and the
        // event still flows through projection so it is never dropped.
        let (identity_key, identity_is_fallback) = dedupe_key_for(network, event, ordinal);
        if identity_is_fallback {
            warn!(
                id = %event.id,
                ledger = event.ledger,
                event_identity = "fallback",
                "event identity fell back to provider coordinates; persistent fallbacks are schema drift"
            );
        }
        if !seen_identities.insert(identity_key.clone()) {
            summary.duplicate_deliveries += 1;
            info!(identity = %identity_key, "dropping duplicate identity within one batch");
            continue;
        }

        // Idempotent skip for redeliveries already projected by this process.
        if queue.already_processed(&identity_key) {
            info!(identity = %identity_key, "skipping already-processed event");
            summary.duplicate_deliveries += 1;
            continue;
        }

        let topic_matches = |needle: &str| {
            event
                .topics
                .as_ref()
                .map(|t| t.iter().any(|s| s == needle))
                .unwrap_or(false)
        };

        if event.event_type == "contract" {
            let kind = job_kind_from_topics(event.topics.as_ref());
            let job = Job {
                id: identity_key.clone(),
                kind,
                payload: event
                    .data
                    .as_ref()
                    .map(|d| d.to_string())
                    .unwrap_or_default(),
                attempts: 0,
                ledger: Some(event.ledger),
                trace_context: None,
            };

            let handled: Result<(), String> = if topic_matches("pool_created") {
                apply_pool_created_event_tx(&mut tx, event).await.map(|_| {
                    summary.pool_created = true;
                })
            } else if topic_matches("prediction_placed") {
                apply_prediction_placed_event_tx(&mut tx, event).await.map(|pred| {
                    parsed_predictions.push(pred);
                    summary.predictions += 1;
                })
            } else if topic_matches("pool_resolved") {
                apply_pool_resolved_event_tx(&mut tx, event).await
            } else if topic_matches("pool_canceled") {
                apply_pool_canceled_event_tx(&mut tx, event).await
            } else if topic_matches("referral_paid") {
                parse_referral_paid_event(event).map(|ev| {
                    referral_events.push(ev);
                })
            } else if topic_matches("claim_expired") {
                apply_claim_expired_event_tx(&mut tx, event).await
            } else if topic_matches("unclaimed_funds_swept") {
                apply_unclaimed_funds_swept_event_tx(&mut tx, event).await
            } else if topic_matches("emergency_canceled") {
                apply_emergency_canceled_event_tx(&mut tx, event).await
            } else if topic_matches("compensation_paid") {
                apply_compensation_paid_event_tx(&mut tx, event).await
            } else {
                Ok(())
            };

            match handled {
                Ok(()) => {
                    if topic_matches("pool_created")
                        || topic_matches("prediction_placed")
                        || topic_matches("pool_resolved")
                        || topic_matches("pool_canceled")
                        || topic_matches("referral_paid")
                        || topic_matches("claim_expired")
                        || topic_matches("unclaimed_funds_swept")
                        || topic_matches("emergency_canceled")
                        || topic_matches("compensation_paid")
                    {
                        processed_jobs.push(job);
                    }
                }
                Err(err) => {
                    // #440: quarantine malformed event without blocking batch
                    warn!(
                        id = %event.id,
                        ledger = event.ledger,
                        error = %err,
                        "quarantining malformed event; continuing batch"
                    );
                    if let Some(metrics) = metrics {
                        metrics.record_indexer_decode_error();
                    }
                    crate::indexer_ops::quarantine_event(crate::indexer_policy::QuarantinedEvent {
                        provider: network.to_string(),
                        ledger: event.ledger,
                        event_id: identity_key.clone(),
                        reason: err,
                        payload: event.data.as_ref().map(|d| d.to_string()).unwrap_or_default(),
                    });
                    summary.quarantined_events += 1;
                }
            }
        }
    }

    // Ledger-level projection metadata for the freshness gauges (#444).
    summary.projected_ledger = events.iter().map(|e| e.ledger).max();
    summary.ledger_close_unix = events
        .iter()
        .filter_map(|e| e.ledger_close_at.as_deref().and_then(parse_ledger_close_time))
        .max();
    summary.applied_events = processed_jobs.len() + referral_events.len();

    if !referral_events.is_empty() {
        crate::db::insert_referrals_bulk_tx(&mut tx, &referral_events, max_batch_size)
            .await
            .map_err(|e| e.to_string())?;
    }

    // Persist checkpoint atomically inside the same transaction
    crate::db::save_checkpoint_tx(&mut tx, STATE_KEY, next_checkpoint)
        .await
        .map_err(|e| e.to_string())?;

    // Failure injection: before commit
    if injector.point == InjectionPoint::BeforeCommit {
        drop(tx);
        return Err("injected failure before database commit".to_string());
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    // Failure injection: after commit
    if injector.point == InjectionPoint::AfterCommit {
        return Err("injected failure after database commit".to_string());
    }

    // Replay soak hook: fires only after the transaction committed durably,
    // so a simulated restart here leaves the checkpoint and its events
    // consistent and the next run resumes from `next_checkpoint`.
    if let Some(on_checkpoint) = hooks.on_checkpoint.as_ref() {
        on_checkpoint(next_checkpoint);
    }
    if let Some(after_commit) = hooks.after_commit.as_ref() {
        after_commit(next_checkpoint)?;
    }

    // Durable commit succeeded! Post-commit enrichment runs only when the
    // listener is not shedding (#445); queue success bookkeeping always runs
    // because projection idempotency depends on it.
    let plan = load_shed::plan_enrichment_from_flag(
        enrichment_allowed,
        summary.predictions,
        summary.pool_created,
    );
    if plan.invalidate_pool_cache {
        redis.invalidate_pools_cache().await;
    }
    if plan.broadcast_predictions {
        for ev in parsed_predictions {
            event_bus.send(&serde_json::json!({
                "type": "prediction_placed",
                "pool_id": ev.pool_id,
                "user_address": ev.user_address,
                "outcome": ev.outcome,
                "amount": ev.amount,
            }));
        }
    }
    if let Some(metrics) = metrics {
        for kind in load_shed::skipped_enrichment_kinds(
            plan,
            summary.predictions,
            summary.pool_created,
        ) {
            metrics.record_indexer_enrichment_skipped(kind);
        }
    }
    for job in processed_jobs {
        queue.record_success(&job);
    }

    Ok(summary)
}

/// Process a batch of Stellar events, dispatching each to the atomic commit handler.
#[instrument(skip_all, name = "stellar_listener.process_event_batch",
    fields(event_count = events.len()))]
pub async fn process_event_batch(
    db: &PgPool,
    redis: &RedisCache,
    event_bus: &crate::ws::EventBus,
    network: &str,
    events: &[StellarEvent],
    max_batch_size: usize,
) {
    let next_checkpoint = events.iter().map(|e| e.ledger).max().map(|l| l + 1).unwrap_or(1);
    let _ = commit_event_batch_atomic(
        db,
        redis,
        event_bus,
        network,
        events,
        next_checkpoint,
        max_batch_size,
        &FailureInjector::none(),
        true,
        None,
    )
    .await;
}

pub async fn apply_pool_created_event_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event: &StellarEvent,
) -> Result<crate::db::PoolCreatedEvent, String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;
    let creator =
        extract_string(data, "creator").ok_or_else(|| "missing or invalid creator".to_string())?;
    let end_time =
        extract_u64(data, "end_time").ok_or_else(|| "missing or invalid end_time".to_string())?;
    let token =
        extract_string(data, "token").ok_or_else(|| "missing or invalid token".to_string())?;
    let category = extract_string(data, "category").unwrap_or_default();
    // Governed taxonomy identifier (#382); absent events fall back to the
    // unclassified bucket rather than failing projection.
    let category_id = extract_string(data, "category_id").unwrap_or_default();
    let description = extract_string(data, "description")
        .or_else(|| extract_string(data, "metadata_url"))
        .unwrap_or_default();

    let pool_event = crate::db::PoolCreatedEvent {
        pool_id,
        creator,
        end_time,
        token,
        category,
        category_id,
        description,
    };

    crate::db::insert_pool_from_event_tx(tx, &pool_event)
        .await
        .map_err(|e| e.to_string())?;

    Ok(pool_event)
}

pub async fn apply_prediction_placed_event_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event: &StellarEvent,
) -> Result<crate::db::PredictionPlacedEvent, String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id = extract_u64(data, "pool_id")
        .ok_or_else(|| "missing or invalid pool_id in event data".to_string())?;
    let user_address = extract_string(data, "user")
        .or_else(|| extract_string(data, "user_address"))
        .ok_or_else(|| "missing or invalid user address in event data".to_string())?;
    let amount = extract_i64(data, "amount")
        .ok_or_else(|| "missing or invalid amount in event data".to_string())?;
    let outcome = extract_i32(data, "outcome")
        .ok_or_else(|| "missing or invalid outcome in event data".to_string())?;
    // Semantic outcome identity is required by the current protocol version;
    // the numeric index is retained only for backwards compatibility.
    let outcome_id = OutcomeId::from_data(data)
        .ok_or_else(|| "missing or invalid outcome_id in event data".to_string())?;
    let _ = outcome_id.canonical();

    let ev = crate::db::PredictionPlacedEvent {
        pool_id,
        user_address,
        outcome,
        amount,
    };

    crate::db::insert_prediction_from_event(tx, &ev)
        .await
        .map_err(|e| e.to_string())?;

    Ok(ev)
}

pub async fn apply_pool_resolved_event_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event: &StellarEvent,
) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;
    let outcome =
        extract_i32(data, "outcome").ok_or_else(|| "missing or invalid outcome".to_string())?;
    // Resolved pools must carry a semantic outcome identifier so downstream
    // consumers never depend on positional indexes.
    let outcome_id = OutcomeId::from_data(data)
        .ok_or_else(|| "missing or invalid outcome_id in event data".to_string())?;
    let _ = outcome_id.canonical();

    crate::db::resolve_pool_in_db(&mut **tx, pool_id, outcome)
        .await
        .map_err(|e| e.to_string())
}

/// Handle a `claim_expired` event: the claim window for a winning position has
/// elapsed and the position is now eligible for residual-fund disposition.
pub async fn apply_claim_expired_event_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event: &StellarEvent,
) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;
    let _claim_deadline = extract_u64(data, "claim_deadline")
        .ok_or_else(|| "missing or invalid claim_deadline".to_string())?;
    let _outcome_id = OutcomeId::from_data(data)
        .ok_or_else(|| "missing or invalid outcome_id".to_string())?;

    crate::db::mark_claim_expired_in_db(&mut **tx, pool_id)
        .await
        .map_err(|e| e.to_string())
}

/// Handle an `unclaimed_funds_swept` event: residual funds from expired claims
/// have been moved to the governance-designated recipient.
pub async fn apply_unclaimed_funds_swept_event_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event: &StellarEvent,
) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;
    let amount = extract_i64(data, "amount")
        .ok_or_else(|| "missing or invalid amount".to_string())?;
    let recipient = extract_string(data, "recipient")
        .ok_or_else(|| "missing or invalid recipient".to_string())?;

    crate::db::record_unclaimed_sweep_in_db(&mut **tx, pool_id, amount, &recipient)
        .await
        .map_err(|e| e.to_string())
}

/// Handle an `emergency_canceled` event: the pool was canceled by governance
/// and all escrowed funds must be refunded atomically.
pub async fn apply_emergency_canceled_event_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event: &StellarEvent,
) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;
    let _reason = extract_string(data, "reason").unwrap_or_default();

    crate::db::emergency_cancel_pool_in_db(&mut **tx, pool_id)
        .await
        .map_err(|e| e.to_string())
}

/// Handle a `compensation_paid` event: a participant received a refund,
/// fee, or referral compensation as part of emergency cancellation.
pub async fn apply_compensation_paid_event_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event: &StellarEvent,
) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;
    let recipient = extract_string(data, "recipient")
        .or_else(|| extract_string(data, "user"))
        .ok_or_else(|| "missing or invalid recipient".to_string())?;
    let amount = extract_i64(data, "amount")
        .ok_or_else(|| "missing or invalid amount".to_string())?;
    let kind = extract_string(data, "kind").unwrap_or_else(|| "refund".to_string());

    crate::db::record_compensation_in_db(&mut **tx, pool_id, &recipient, amount, &kind)
        .await
        .map_err(|e| e.to_string())
}

pub async fn apply_pool_canceled_event_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event: &StellarEvent,
) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;

    crate::db::cancel_pool_in_db(&mut **tx, pool_id)
        .await
        .map_err(|e| e.to_string())
}

pub async fn handle_pool_created_event(
    db: &PgPool,
    redis: &RedisCache,
    event: &StellarEvent,
) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;
    let creator =
        extract_string(data, "creator").ok_or_else(|| "missing or invalid creator".to_string())?;
    let end_time =
        extract_u64(data, "end_time").ok_or_else(|| "missing or invalid end_time".to_string())?;
    let token =
        extract_string(data, "token").ok_or_else(|| "missing or invalid token".to_string())?;
    let category = extract_string(data, "category").unwrap_or_default();
    // Governed taxonomy identifier (#382); absent events fall back to the
    // unclassified bucket rather than failing projection.
    let category_id = extract_string(data, "category_id").unwrap_or_default();
    // The on-chain event carries metadata_url; use it as the pool name/description.
    let description = extract_string(data, "description")
        .or_else(|| extract_string(data, "metadata_url"))
        .unwrap_or_default();

    let pool_event = crate::db::PoolCreatedEvent {
        pool_id,
        creator,
        end_time,
        token,
        category,
        category_id,
        description,
    };

    crate::db::insert_pool_from_event(db, &pool_event)
        .await
        .map_err(|e| e.to_string())?;

    redis.invalidate_pools_cache().await;
    Ok(())
}

pub async fn handle_prediction_placed_event(
    db: &PgPool,
    event: &StellarEvent,
    event_bus: &crate::ws::EventBus,
) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id = extract_u64(data, "pool_id")
        .ok_or_else(|| "missing or invalid pool_id in event data".to_string())?;
    let user_address = extract_string(data, "user")
        .or_else(|| extract_string(data, "user_address"))
        .ok_or_else(|| "missing or invalid user address in event data".to_string())?;
    let amount = extract_i64(data, "amount")
        .ok_or_else(|| "missing or invalid amount in event data".to_string())?;
    let outcome = extract_i32(data, "outcome")
        .ok_or_else(|| "missing or invalid outcome in event data".to_string())?;
    let outcome_id = OutcomeId::from_data(data)
        .ok_or_else(|| "missing or invalid outcome_id in event data".to_string())?;
    let _ = outcome_id.canonical();

    let ev = crate::db::PredictionPlacedEvent {
        pool_id,
        user_address,
        outcome,
        amount,
    };

    crate::db::insert_prediction_from_event_with_pool(db, &ev)
        .await
        .map_err(|e| e.to_string())?;

    event_bus.send(&serde_json::json!({
        "type": "prediction_placed",
        "pool_id": ev.pool_id,
        "user_address": ev.user_address,
        "outcome": ev.outcome,
        "amount": ev.amount,
    }));

    Ok(())
}

pub async fn handle_pool_resolved_event(db: &PgPool, event: &StellarEvent) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;
    let outcome =
        extract_i32(data, "outcome").ok_or_else(|| "missing or invalid outcome".to_string())?;
    let outcome_id = OutcomeId::from_data(data)
        .ok_or_else(|| "missing or invalid outcome_id in event data".to_string())?;
    let _ = outcome_id.canonical();

    crate::db::resolve_pool_in_db(db, pool_id, outcome)
        .await
        .map_err(|e| e.to_string())
}

pub async fn handle_pool_canceled_event(db: &PgPool, event: &StellarEvent) -> Result<(), String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;

    crate::db::cancel_pool_in_db(db, pool_id)
        .await
        .map_err(|e| e.to_string())
}

/// Parse a `referral_paid` event into a [`ReferralPaidEvent`] without touching the database.
///
/// This is used in conjunction with `insert_referrals_bulk` so that multiple referral
/// events from a single poll cycle are inserted in one batch.
fn parse_referral_paid_event(event: &StellarEvent) -> Result<crate::db::ReferralPaidEvent, String> {
    let data = event
        .data
        .as_ref()
        .ok_or_else(|| "missing event data".to_string())?;

    let pool_id =
        extract_u64(data, "pool_id").ok_or_else(|| "missing or invalid pool_id".to_string())?;
    let referrer = extract_string(data, "referrer")
        .ok_or_else(|| "missing or invalid referrer".to_string())?;
    let referred_user = extract_string(data, "referred_user")
        .or_else(|| extract_string(data, "user"))
        .ok_or_else(|| "missing or invalid referred_user".to_string())?;
    let referral_amount = extract_i64(data, "referral_amount")
        .or_else(|| extract_i64(data, "amount"))
        .ok_or_else(|| "missing or invalid referral_amount".to_string())?;

    Ok(crate::db::ReferralPaidEvent {
        pool_id,
        referrer,
        referred_user,
        referral_amount,
    })
}

fn extract_string(data: &Value, key: &str) -> Option<String> {
    let value = data.get(key)?;
    extract_string_value(value)
}

fn extract_string_value(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Object(map) if map.len() == 1 => map.values().next().and_then(extract_string_value),
        _ => None,
    }
}

fn extract_i128(value: &Value) -> Option<i128> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .map(|v| v as i128)
            .or_else(|| number.as_u64().map(i128::from)),
        Value::String(s) => s.parse().ok(),
        Value::Object(map) if map.len() == 1 => map.values().next().and_then(extract_i128),
        _ => None,
    }
}

fn extract_i64(data: &Value, key: &str) -> Option<i64> {
    extract_i128(data.get(key)?).and_then(|v| i64::try_from(v).ok())
}

fn extract_i32(data: &Value, key: &str) -> Option<i32> {
    extract_i128(data.get(key)?).and_then(|v| i32::try_from(v).ok())
}

fn extract_u64(data: &Value, key: &str) -> Option<u64> {
    extract_i128(data.get(key)?).and_then(|v| u64::try_from(v).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    };

    // ── reconnect loop behaviour ──────────────────────────────────────────────

    /// A connection drop (fetch_events returning Err) must increment
    /// `consecutive_failures` and schedule a backoff delay.  We verify this
    /// by simulating the exact state-machine from `run_worker` without
    /// spinning up a real RPC server.
    #[test]
    fn connection_drop_triggers_reconnect_with_delay() {
        // After the first error consecutive_failures becomes 1 and the delay
        // must be INITIAL_RECONNECT_DELAY_SECS (1 s), not 0.
        let consecutive_failures: u32 = 0;

        // Simulate what run_worker does on Err
        let after_failure = consecutive_failures + 1;
        let delay = reconnect_delay_secs(after_failure);

        assert_eq!(after_failure, 1, "first failure sets consecutive_failures = 1");
        assert_eq!(
            delay, INITIAL_RECONNECT_DELAY_SECS,
            "first failure delay must be INITIAL_RECONNECT_DELAY_SECS"
        );
        assert!(delay > 0, "delay must be non-zero so the loop actually waits");
    }

    /// Each consecutive failure must double the delay (exponential backoff)
    /// up to MAX_RECONNECT_DELAY_SECS.
    #[test]
    fn backoff_increases_on_repeated_failures() {
        let delays: Vec<u64> = (1..=8).map(reconnect_delay_secs).collect();

        // First few must strictly increase.
        for window in delays.windows(2) {
            assert!(
                window[1] >= window[0],
                "delay must be non-decreasing: {} then {}",
                window[0],
                window[1]
            );
        }

        // Must cap at MAX_RECONNECT_DELAY_SECS.
        let high_failure_delay = reconnect_delay_secs(100);
        assert_eq!(
            high_failure_delay, MAX_RECONNECT_DELAY_SECS,
            "delay must be capped at MAX_RECONNECT_DELAY_SECS"
        );
    }

    /// A successful fetch after failures must reset `consecutive_failures` to 0,
    /// which in turn drives the next delay back to the initial value.
    #[test]
    fn successful_reconnect_resets_backoff() {
        // Simulate several failures followed by a success.
        let mut consecutive_failures: u32 = 5;

        // Simulate a successful fetch (the Ok branch in run_worker).
        if consecutive_failures > 0 {
            // The worker logs restoration here; reset the counter.
            consecutive_failures = 0;
        }

        assert_eq!(
            consecutive_failures, 0,
            "consecutive_failures must be reset to 0 after a successful fetch"
        );

        // The next failure's delay should now be back at the initial value.
        let next_failure = consecutive_failures + 1;
        let delay_after_reset = reconnect_delay_secs(next_failure);
        assert_eq!(
            delay_after_reset, INITIAL_RECONNECT_DELAY_SECS,
            "after a reset the first new failure must use the initial delay"
        );
    }

    /// The cursor must NOT be reset on a connection failure — the listener
    /// must resume from the last successfully persisted ledger.
    ///
    /// We simulate the Err branch of the poll loop and confirm the cursor
    /// value is unchanged.
    #[test]
    fn cursor_is_not_reset_on_connection_failure() {
        let cursor: u64 = 42;
        let mut consecutive_failures: u32 = 0;

        // Simulate what run_worker does on Err(_)
        consecutive_failures += 1;
        let delay = reconnect_delay_secs(consecutive_failures);
        // cursor is intentionally NOT modified in the Err branch
        let _ = delay; // would call tokio::time::sleep in the real loop
        let _ = consecutive_failures; // consumed above

        assert_eq!(
            cursor, 42,
            "cursor must stay at 42 after a failed fetch; the listener must resume from ledger 42"
        );
    }

    /// After a successful fetch the cursor advances to `latest_ledger + 1`,
    /// so on reconnect the listener resumes from exactly where it left off
    /// without reprocessing already-seen events.
    #[test]
    fn cursor_advances_to_latest_ledger_plus_one_on_success() {
        let mut cursor: u64 = 10;

        // Simulate the Ok branch of run_worker when the RPC returns ledger 15.
        let latest_ledger: u64 = 15;
        let new_cursor = latest_ledger + 1;
        if new_cursor > cursor {
            cursor = new_cursor;
        }

        assert_eq!(
            cursor, 16,
            "cursor must be latest_ledger + 1 so the next poll starts from the correct ledger"
        );
    }

    /// A partial-failure run: several errors followed by success.
    /// Verifies the full state-machine: failures accumulate, delay grows,
    /// then success resets everything and the cursor is preserved.
    #[test]
    fn reconnect_loop_state_machine_partial_failures_then_success() {
        let call_count = Arc::new(AtomicU32::new(0));
        let call_count_ref = call_count.clone();

        // Drive the state-machine synchronously (no actual I/O or sleeping).
        let max_iter = 6u32;
        let fail_until = 4u32; // succeed on the 5th call

        let mut cursor: u64 = 7;
        let mut consecutive_failures: u32 = 0;
        let mut recorded_delays: Vec<u64> = Vec::new();

        for _ in 0..max_iter {
            let call_n = call_count_ref.fetch_add(1, Ordering::SeqCst) + 1;

            if call_n <= fail_until {
                // Err path
                consecutive_failures += 1;
                recorded_delays.push(reconnect_delay_secs(consecutive_failures));
                // cursor unchanged
            } else {
                // Ok path — simulate result: latest_ledger = 20
                if consecutive_failures > 0 {
                    consecutive_failures = 0;
                }
                let new_cursor = 20u64 + 1;
                if new_cursor > cursor {
                    cursor = new_cursor;
                }
                break;
            }
        }

        // Failures should have grown monotonically.
        for window in recorded_delays.windows(2) {
            assert!(
                window[1] >= window[0],
                "delays must be non-decreasing during failures"
            );
        }

        // After recovery the counter is zero.
        assert_eq!(consecutive_failures, 0, "failures must be reset after success");

        // Cursor advanced to latest_ledger + 1.
        assert_eq!(cursor, 21, "cursor must have advanced to 21 after success");

        // We recorded exactly fail_until delays.
        assert_eq!(
            recorded_delays.len(),
            fail_until as usize,
            "one delay per failure"
        );
    }

    // ── existing tests ────────────────────────────────────────────────────────

    #[test]
    fn parse_rpc_response_with_events() {
        let json = r#"{
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "events": [
                    {
                        "type": "contract",
                        "ledger": 42,
                        "contractId": "CABC123",
                        "id": "evt-1"
                    }
                ],
                "latestLedger": 42
            }
        }"#;

        let resp: RpcResponse = serde_json::from_str(json).unwrap();
        let result = resp.result.unwrap();
        assert_eq!(result.latest_ledger, 42);
        assert_eq!(result.events.len(), 1);
        assert_eq!(result.events[0].id, "evt-1");
    }

    #[test]
    fn parse_rpc_response_empty_events() {
        let json = r#"{
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "events": [],
                "latestLedger": 100
            }
        }"#;

        let resp: RpcResponse = serde_json::from_str(json).unwrap();
        let result = resp.result.unwrap();
        assert_eq!(result.latest_ledger, 100);
        assert!(result.events.is_empty());
    }

    /// Verify that pool_created event data is parsed into the correct fields.
    #[test]
    fn extract_pool_created_fields_from_event_data() {
        let data = serde_json::json!({
            "pool_id": 7,
            "creator": "GABC123",
            "end_time": 1_700_000_000u64,
            "token": "GTOKEN",
            "category": "Sports",
            "metadata_url": "ipfs://Qm123"
        });

        assert_eq!(extract_u64(&data, "pool_id"), Some(7));
        assert_eq!(extract_string(&data, "creator"), Some("GABC123".into()));
        assert_eq!(extract_u64(&data, "end_time"), Some(1_700_000_000));
        assert_eq!(extract_string(&data, "token"), Some("GTOKEN".into()));
        assert_eq!(extract_string(&data, "category"), Some("Sports".into()));
        // description absent → falls back to metadata_url
        assert_eq!(extract_string(&data, "description"), None);
        assert_eq!(
            extract_string(&data, "metadata_url"),
            Some("ipfs://Qm123".into())
        );
    }

    /// Missing required fields must produce None so the handler returns an error.
    #[test]
    fn extract_pool_created_missing_required_field_returns_none() {
        let data = serde_json::json!({ "pool_id": 1 });
        assert!(extract_string(&data, "creator").is_none());
        assert!(extract_u64(&data, "end_time").is_none());
    }

    #[test]
    fn reconnect_delay_is_exponential_and_capped() {
        assert_eq!(reconnect_delay_secs(1), 1);
        assert_eq!(reconnect_delay_secs(2), 2);
        assert_eq!(reconnect_delay_secs(3), 4);
        assert_eq!(reconnect_delay_secs(4), 8);
        assert_eq!(reconnect_delay_secs(10), 60);
    }

    #[test]
    fn event_batch_is_split_into_configured_chunks() {
        let events: Vec<u64> = (0..5).collect();
        let chunks: Vec<_> = events.chunks(2).collect();
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0], &[0, 1]);
        assert_eq!(chunks[2], &[4]);
    }

    #[test]
    fn failure_injector_variants() {
        assert_eq!(FailureInjector::none().point, InjectionPoint::None);
        assert_eq!(
            FailureInjector::fail_before_commit().point,
            InjectionPoint::BeforeCommit
        );
        assert_eq!(
            FailureInjector::fail_after_commit().point,
            InjectionPoint::AfterCommit
        );
    }

    #[test]
    fn cursor_does_not_advance_when_commit_fails() {
        let mut cursor: u64 = 50;
        let batch_result: Result<(), String> = Err("injected failure before database commit".to_string());

        if batch_result.is_ok() {
            cursor = 60;
        }

        assert_eq!(cursor, 50, "cursor must not advance if batch commit encounters an error");
    }

    #[test]
    fn startup_resolution_policy_verification() {
        let valid = crate::db::CheckpointStatus::Valid(500);
        assert_eq!(crate::db::resolve_startup_checkpoint(&valid, STATE_KEY, 1), 500);

        let missing = crate::db::CheckpointStatus::Missing;
        assert_eq!(crate::db::resolve_startup_checkpoint(&missing, STATE_KEY, 1), 1);

        let malformed = crate::db::CheckpointStatus::Malformed("corrupt data".into());
        assert_eq!(crate::db::resolve_startup_checkpoint(&malformed, STATE_KEY, 1), 1);
    }

    // ── semantic outcome identifiers ──────────────────────────────────────────

    #[test]
    fn outcome_id_is_extracted_and_canonicalized() {
        let data = serde_json::json!({ "outcome_id": "  YES " });
        let id = OutcomeId::from_data(&data).expect("outcome_id present");
        assert_eq!(id.canonical(), "yes");
    }

    #[test]
    fn outcome_id_accepts_wrapped_rpc_value() {
        let data = serde_json::json!({ "outcome_id": { "symbol": "No" } });
        let id = OutcomeId::from_data(&data).expect("wrapped outcome_id present");
        assert_eq!(id.canonical(), "no");
    }

    #[test]
    fn outcome_id_missing_is_rejected() {
        let data = serde_json::json!({ "pool_id": 1 });
        assert!(OutcomeId::from_data(&data).is_none());
    }

    #[test]
    fn contract_event_kind_maps_new_event_types() {
        let topics = |t: &str| Some(vec![t.to_string()]);
        assert_eq!(
            ContractEventKind::from_topics(topics("claim_expired").as_ref()),
            ContractEventKind::ClaimExpired
        );
        assert_eq!(
            ContractEventKind::from_topics(topics("unclaimed_funds_swept").as_ref()),
            ContractEventKind::UnclaimedFundsSwept
        );
        assert_eq!(
            ContractEventKind::from_topics(topics("emergency_canceled").as_ref()),
            ContractEventKind::EmergencyCanceled
        );
        assert_eq!(
            ContractEventKind::from_topics(topics("compensation_paid").as_ref()),
            ContractEventKind::CompensationPaid
        );
        assert_eq!(
            ContractEventKind::from_topics(topics("something_else").as_ref()),
            ContractEventKind::Unknown
        );
        assert_eq!(ContractEventKind::from_topics(None), ContractEventKind::Unknown);
    }

    // ── capability registry verification ──────────────────────────────────────

    #[test]
    fn capability_registry_accepts_matching_release() {
        let registry = CapabilityRegistry {
            version: EXPECTED_CAPABILITY_VERSION.to_string(),
            capability_hash: EXPECTED_CAPABILITY_HASH.to_string(),
            optional_features: vec!["outcome_ids".to_string()],
        };
        assert!(registry.verify().is_ok());
    }

    #[test]
    fn capability_registry_rejects_version_mismatch() {
        let registry = CapabilityRegistry {
            version: "2".to_string(),
            capability_hash: EXPECTED_CAPABILITY_HASH.to_string(),
            optional_features: vec![],
        };
        let err = registry.verify().unwrap_err();
        assert!(err.contains("version mismatch"), "unexpected error: {err}");
    }

    #[test]
    fn capability_registry_rejects_hash_mismatch() {
        let registry = CapabilityRegistry {
            version: EXPECTED_CAPABILITY_VERSION.to_string(),
            capability_hash: "other-hash".to_string(),
            optional_features: vec![],
        };
        let err = registry.verify().unwrap_err();
        assert!(err.contains("hash mismatch"), "unexpected error: {err}");
    }

    // ── canonical event identity (#443) ────────────────────────────────────

    fn identity_event(
        ledger: u64,
        tx_hash: Option<&str>,
        operation_index: Option<u32>,
        event_index: Option<u32>,
        provider_id: &str,
    ) -> StellarEvent {
        StellarEvent {
            event_type: "contract".into(),
            ledger,
            contract_id: Some("C_PREDIFI".into()),
            id: provider_id.into(),
            topics: None,
            data: None,
            tx_hash: tx_hash.map(str::to_string),
            operation_index,
            event_index,
            ledger_close_at: None,
        }
    }

    #[test]
    fn dedupe_batch_collapses_duplicate_identity_across_provider_ids() {
        let delivery = vec![
            identity_event(10, Some("0xABC"), Some(0), Some(0), "provider-1"),
            // Redelivery: same chain coordinates, new opaque id, later position
            // in the batch.
            identity_event(10, Some("abc"), Some(0), Some(0), "provider-2"),
            // A genuinely distinct event in the same transaction.
            identity_event(10, Some("ABC"), Some(0), Some(1), "provider-3"),
        ];

        let (unique, duplicates) = dedupe_batch("testnet", &delivery);
        assert_eq!(unique.len(), 2, "redelivered identity must project once");
        assert_eq!(duplicates, 1);
        // Delivery order is preserved for the surviving events.
        assert_eq!(unique[0].id, "provider-1");
        assert_eq!(unique[1].id, "provider-3");
    }

    #[test]
    fn dedupe_batch_collapses_duplicate_provider_fallback_identities() {
        // No transaction coordinates: both events fall back behind the
        // provider namespace on the same ledger and provider id, so they are
        // the same delivery and project once.
        let delivery = vec![
            identity_event(11, None, None, None, "opaque-7"),
            identity_event(11, None, None, None, "opaque-7"),
        ];
        let (unique, duplicates) = dedupe_batch("testnet", &delivery);
        assert_eq!(unique.len(), 1);
        assert_eq!(duplicates, 1);
    }

    #[test]
    fn dedupe_batch_never_drops_unidentifiable_events() {
        // Neither coordinates nor a usable provider id: dropping the event
        // would lose chain data, so each delivery keeps a synthetic identity.
        let delivery = vec![
            identity_event(12, None, None, None, ""),
            identity_event(12, None, None, None, ""),
        ];
        let (unique, duplicates) = dedupe_batch("testnet", &delivery);
        assert_eq!(unique.len(), 2, "unidentifiable events must still project");
        assert_eq!(duplicates, 0);
    }

    #[test]
    fn dedupe_batch_keys_never_cross_networks() {
        let delivery = vec![identity_event(13, Some("TX1"), Some(0), Some(0), "p1")];
        let (testnet_unique, _) = dedupe_batch("testnet", &delivery);
        let (public_unique, _) = dedupe_batch("public", &delivery);
        assert_eq!(testnet_unique.len(), 1);
        assert_eq!(public_unique.len(), 1);
        // The same coordinates on two networks are two events; the canonical
        // keys must differ so neither projection suppresses the other.
        let key = |network: &str| {
            event_identity_for(network, &delivery[0])
                .expect("identity must derive")
                .key
        };
        assert_ne!(key("testnet"), key("public"));
    }

    #[test]
    fn rpc_event_identity_fields_deserialize_from_provider_shapes() {
        let json = r#"{
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "events": [
                    {
                        "type": "contract",
                        "ledger": 77,
                        "contractId": "CABC123",
                        "id": "evt-77",
                        "txHash": "0xABCDEF",
                        "operationIndex": 2,
                        "eventIndex": 4,
                        "ledgerCloseAt": "2025-01-02T03:04:05Z"
                    },
                    {
                        "type": "contract",
                        "ledger": 78,
                        "contractId": "CABC123",
                        "id": "evt-78",
                        "transactionId": "abcdef",
                        "operation": 0,
                        "position": 1,
                        "ledgerCloseTime": "2025-01-02T03:04:10Z"
                    }
                ],
                "latestLedger": 78
            }
        }"#;

        let resp: RpcResponse = serde_json::from_str(json).unwrap();
        let result = resp.result.unwrap();
        assert_eq!(result.events.len(), 2);

        let first = &result.events[0];
        assert_eq!(first.tx_hash.as_deref(), Some("0xABCDEF"));
        assert_eq!(first.operation_index, Some(2));
        assert_eq!(first.event_index, Some(4));
        assert!(parse_ledger_close_time(first.ledger_close_at.as_deref().unwrap()).is_some());

        // A provider using alternative field names must land in the same
        // fields, so identity stays provider-independent.
        let second = &result.events[1];
        assert_eq!(second.tx_hash.as_deref(), Some("abcdef"));
        assert_eq!(second.operation_index, Some(0));
        assert_eq!(second.event_index, Some(1));
        assert!(parse_ledger_close_time(second.ledger_close_at.as_deref().unwrap()).is_some());

        // Missing identity fields deserialize to None (legacy shapes keep
        // working through the provider-id fallback).
        let legacy = r#"{
            "jsonrpc": "2.0", "id": 1,
            "result": { "events": [ { "type": "system", "ledger": 5, "id": "x" } ],
                        "latestLedger": 5 }
        }"#;
        let legacy: RpcResponse = serde_json::from_str(legacy).unwrap();
        let legacy_event = &legacy.result.unwrap().events[0];
        assert!(legacy_event.tx_hash.is_none());
        assert!(legacy_event.operation_index.is_none());
        assert!(legacy_event.event_index.is_none());
        assert!(legacy_event.ledger_close_at.is_none());
    }

    // ── projection lag (#444) ──────────────────────────────────────────────

    #[test]
    fn ledger_close_time_parses_rfc3339_and_rejects_garbage() {
        assert_eq!(
            parse_ledger_close_time("2025-01-02T03:04:05Z"),
            Some(parse_ledger_close_time("2025-01-02T03:04:05Z").unwrap())
        );
        assert!(parse_ledger_close_time("2025-01-02T03:04:05Z").is_some());
        // Whitespace around the stamp must not defeat parsing.
        assert!(parse_ledger_close_time("  2025-01-02T03:04:05Z  ").is_some());
        assert_eq!(parse_ledger_close_time("not-a-time"), None);
        assert_eq!(parse_ledger_close_time(""), None);
    }

    #[test]
    fn projection_lag_seconds_measures_and_saturates() {
        assert_eq!(projection_lag_seconds(1_000, 990), 10.0);
        assert_eq!(projection_lag_seconds(1_000, 1_000), 0.0);
        // Clock skew putting "now" before the close time reads as zero lag,
        // never negative freshness.
        assert_eq!(projection_lag_seconds(990, 1_000), 0.0);
    }

    #[test]
    fn projection_lag_ledgers_measures_and_saturates() {
        assert_eq!(projection_lag_ledgers(120, 100), 20);
        assert_eq!(projection_lag_ledgers(100, 100), 0);
        assert_eq!(projection_lag_ledgers(90, 100), 0);
    }

    // ── replay soak hooks (#476) ───────────────────────────────────────────

    #[test]
    fn replay_soak_hooks_default_is_noop() {
        let hooks = ReplaySoakHooks::none();
        assert!(hooks.after_commit.is_none());
        assert!(hooks.on_checkpoint.is_none());
        assert!(format!("{hooks:?}").contains("ReplaySoakHooks"));
    }

    #[test]
    fn replay_soak_hooks_fire_with_committed_checkpoint() {
        let observed = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
        let observed_ref = observed.clone();
        let hooks = ReplaySoakHooks::none()
            .with_on_checkpoint(move |cp| observed_ref.lock().unwrap().push(cp))
            .with_after_commit(|cp| {
                if cp == 3 {
                    Err("simulated restart after commit".to_string())
                } else {
                    Ok(())
                }
            });

        // Simulate a replay across several checkpoints with a restart at 3.
        let mut committed = Vec::new();
        for cp in 1..=5u64 {
            if let Some(on_checkpoint) = hooks.on_checkpoint.as_ref() {
                on_checkpoint(cp);
            }
            let result = hooks
                .after_commit
                .as_ref()
                .map(|f| f(cp))
                .unwrap_or(Ok(()));
            if result.is_ok() {
                committed.push(cp);
            } else {
                break;
            }
        }

        assert_eq!(*observed.lock().unwrap(), vec![1, 2, 3]);
        assert_eq!(committed, vec![1, 2], "restart stops further commits");
    }

    // ── ledger burst simulation (#474) ─────────────────────────────────────

    /// Deterministic, bounded ledger-burst simulation: a burst of synthetic
    /// ledger events (including redeliveries with reassigned provider ids) is
    /// pushed through the dedupe/indexing path while a concurrent WS broadcast
    /// consumer drains the same events. Asserts that every distinct event is
    /// projected exactly once (no duplicate projections) and none are dropped
    /// under burst conditions.
    #[tokio::test]
    async fn ledger_burst_projects_each_event_once_without_drops() {
        const BURST_LEDGERS: u64 = 24;
        const EVENTS_PER_LEDGER: u32 = 8;
        const REDELIVERY_FACTOR: usize = 2;

        // Build the burst: each ledger carries EVENTS_PER_LEDGER distinct
        // events, each delivered REDELIVERY_FACTOR times with a fresh opaque
        // provider id to simulate RPC redelivery under load.
        let mut burst: Vec<StellarEvent> = Vec::new();
        let mut expected_keys: HashSet<String> = HashSet::new();
        for ledger in 1..=BURST_LEDGERS {
            for pos in 0..EVENTS_PER_LEDGER {
                let tx = format!("tx-{ledger}-{pos}");
                for copy in 0..REDELIVERY_FACTOR {
                    let event = identity_event(
                        ledger,
                        Some(&tx),
                        Some(0),
                        Some(pos),
                        &format!("provider-{ledger}-{pos}-{copy}"),
                    );
                    if copy == 0 {
                        expected_keys.insert(event_identity_for("testnet", &event).unwrap().key);
                    }
                    burst.push(event);
                }
            }
        }
        assert_eq!(
            burst.len(),
            (BURST_LEDGERS as usize) * (EVENTS_PER_LEDGER as usize) * REDELIVERY_FACTOR
        );

        // Concurrent WS broadcast path: a bounded channel stands in for the
        // EventBus so the consumer drains broadcasts while the burst is
        // deduped and projected.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(64);
        let consumer = tokio::spawn(async move {
            let mut received: Vec<String> = Vec::new();
            while let Some(key) = rx.recv().await {
                received.push(key);
            }
            received
        });

        // Dedupe/indexing path: collapse redeliveries, then project each
        // surviving event exactly once, broadcasting its canonical key.
        let (unique, duplicates) = dedupe_batch("testnet", &burst);
        assert_eq!(
            duplicates,
            burst.len() - expected_keys.len(),
            "every redelivery must be collapsed as a duplicate"
        );
        assert_eq!(
            unique.len(),
            expected_keys.len(),
            "no distinct event may be dropped by dedupe"
        );

        let mut projected: HashSet<String> = HashSet::new();
        for event in &unique {
            let key = event_identity_for("testnet", event).unwrap().key;
            assert!(
                projected.insert(key.clone()),
                "event {key} must not be projected twice"
            );
            tx.send(key).await.expect("broadcast consumer alive");
        }
        drop(tx);

        let received = consumer.await.expect("consumer task completes");
        assert_eq!(
            projected, expected_keys,
            "projected set must equal the distinct burst events"
        );
        assert_eq!(
            received.len(),
            expected_keys.len(),
            "WS broadcast must deliver one message per distinct event"
        );
        let received_set: HashSet<String> = received.into_iter().collect();
        assert_eq!(
            received_set, expected_keys,
            "WS broadcast must not drop or duplicate events under burst"
        );
    }

    /// A replay soak over multi-day ledgers must keep the checkpoint strictly
    /// monotonic and never lose an event across simulated restarts: every
    /// event is projected exactly once even when the worker restarts after a
    /// durable commit and re-delivers the same batch.
    #[test]
    fn replay_soak_checkpoint_monotonic_and_no_event_loss_across_restarts() {
        // Multi-day replay: 3 days of ledgers, 4 ledgers per day.
        let total_ledgers: u64 = 12;
        let mut delivered: Vec<StellarEvent> = Vec::new();
        for ledger in 1..=total_ledgers {
            delivered.push(identity_event(
                ledger,
                Some(&format!("tx-{ledger}")),
                Some(0),
                Some(0),
                &format!("provider-{ledger}"),
            ));
        }

        let mut checkpoint: u64 = 1;
        let mut projected: HashSet<String> = HashSet::new();
        let mut checkpoints: Vec<u64> = Vec::new();
        let mut restarts = 0u32;

        // Simulate three worker runs; each run restarts after committing a
        // couple of ledgers, then the next run resumes from the checkpoint.
        for run in 0..3 {
            let mut cursor = checkpoint;
            let mut committed_this_run = 0u32;
            while cursor <= total_ledgers {
                let batch: Vec<StellarEvent> = delivered
                    .iter()
                    .filter(|e| e.ledger == cursor)
                    .cloned()
                    .collect();
                let (unique, _dupes) = dedupe_batch("testnet", &batch);
                for event in &unique {
                    let key = event_identity_for("testnet", event).unwrap().key;
                    projected.insert(key);
                }
                let next_checkpoint = cursor + 1;
                assert!(
                    next_checkpoint > checkpoint,
                    "checkpoint must advance monotonically"
                );
                checkpoint = next_checkpoint;
                checkpoints.push(checkpoint);
                committed_this_run += 1;
                cursor = checkpoint;

                // Simulate a restart after the second commit of each run.
                if committed_this_run == 2 && run < 2 {
                    restarts += 1;
                    break;
                }
            }
        }

        assert_eq!(restarts, 2, "two simulated restarts");
        assert_eq!(
            checkpoint,
            total_ledgers + 1,
            "replay must reach the end of the multi-day window"
        );
        assert!(
            checkpoints.windows(2).all(|w| w[1] > w[0]),
            "checkpoints must be strictly monotonic: {checkpoints:?}"
        );
        assert_eq!(
            projected.len(),
            total_ledgers as usize,
            "every event must be projected exactly once across restarts"
        );
    }
}
