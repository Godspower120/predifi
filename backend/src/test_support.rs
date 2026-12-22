/// Shared test fixtures for integration tests.
///
/// Keeping container bootstrapping in one place avoids duplicating the setup
/// logic across the Postgres, Redis, and HTTP integration suites.

mod mock_rpc;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use sqlx::{postgres::PgPoolOptions, PgPool};
use testcontainers::runners::AsyncRunner;
use testcontainers_modules::{postgres::Postgres, redis::Redis};

use crate::config::Config;
use crate::price_cache::PriceCache;
use crate::redis_cache::RedisCache;

pub use mock_rpc::MockRpcServer;

/// Injectable clock abstraction used by domain tests to make time-dependent
/// decisions deterministic.
///
/// # Deadline authority
///
/// Each deadline in the system has exactly one authoritative component. Tests
/// must drive that component's clock; other components only observe the
/// resulting state.
///
/// | Deadline | Authoritative component |
/// | --- | --- |
/// | Auth challenge expiry | Backend session store (server clock) |
/// | JWT `exp` / `iat` | Backend token issuer (server clock) |
/// | Quote freshness | Backend quote service (server clock) |
/// | Pool close time | On-chain ledger close time (Stellar network) |
/// | Notification scheduling | Backend notification scheduler (server clock) |
///
/// Client clocks are never authoritative; skew between a client and the
/// server must not extend or shorten any of the deadlines above.
pub trait Clock: Send + Sync {
    /// Current wall-clock time as observed by the component under test.
    fn now(&self) -> SystemTime;
}

/// Production clock backed by [`SystemTime::now`].
#[allow(dead_code)]
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// Manually advanced clock for deterministic skew scenarios.
///
/// The clock can be moved forwards or backwards to simulate client/server
/// skew in both directions as well as a suspended tab resuming with a stale
/// notion of "now".
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct MockClock {
    now: Arc<Mutex<SystemTime>>,
}

#[allow(dead_code)]
impl MockClock {
    /// Create a clock pinned to the given instant.
    pub fn at(now: SystemTime) -> Self {
        Self {
            now: Arc::new(Mutex::new(now)),
        }
    }

    /// Create a clock pinned to `UNIX_EPOCH + offset`.
    pub fn from_unix(offset: Duration) -> Self {
        Self::at(UNIX_EPOCH + offset)
    }

    /// Advance the clock forwards by `delta`.
    pub fn advance(&self, delta: Duration) {
        let mut guard = self.now.lock().expect("mock clock poisoned");
        *guard += delta;
    }

    /// Move the clock backwards by `delta`, simulating a client that is ahead
    /// of the server (or a tab resuming with a stale timestamp).
    pub fn rewind(&self, delta: Duration) {
        let mut guard = self.now.lock().expect("mock clock poisoned");
        *guard = guard.checked_sub(delta).unwrap_or(UNIX_EPOCH);
    }

    /// Pin the clock to an absolute instant.
    pub fn set(&self, now: SystemTime) {
        let mut guard = self.now.lock().expect("mock clock poisoned");
        *guard = now;
    }
}

impl Clock for MockClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().expect("mock clock poisoned")
    }
}

/// Convenience alias for a shared, type-erased clock handle.
#[allow(dead_code)]
pub type SharedClock = Arc<dyn Clock>;

/// Build a [`SharedClock`] from any [`Clock`] implementation.
#[allow(dead_code)]
pub fn shared_clock<C: Clock + 'static>(clock: C) -> SharedClock {
    Arc::new(clock)
}

/// Start a temporary Postgres container and return a SQLx pool bound to it.
///
/// Callers should keep the returned container alive for the duration of the
/// test and close the pool before dropping the container.
#[allow(dead_code)]
pub async fn setup_postgres() -> (PgPool, testcontainers::ContainerAsync<Postgres>) {
    let container = Postgres::default()
        .start()
        .await
        .expect("postgres container");
    let port = container
        .get_host_port_ipv4(5432)
        .await
        .expect("postgres port");
    let url = format!("postgres://postgres:postgres@127.0.0.1:{port}/postgres");

    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to test postgres");

    (pool, container)
}

/// Start a temporary Redis container and return a cache client bound to it.
///
/// A short delay gives the connection manager time to fully initialize before
/// the tests begin issuing commands.
#[allow(dead_code)]
pub async fn setup_redis() -> (RedisCache, testcontainers::ContainerAsync<Redis>) {
    let container = Redis::default().start().await.expect("redis container");
    let port = container
        .get_host_port_ipv4(6379)
        .await
        .expect("redis port");
    let url = format!("redis://127.0.0.1:{port}");

    let cache = RedisCache::new(&url).await;

    tokio::time::sleep(Duration::from_millis(200)).await;

    (cache, container)
}

/// Default asset prices used to satisfy health-check readiness in tests.
#[allow(dead_code)]
pub fn default_test_prices() -> HashMap<String, f64> {
    HashMap::from([
        ("BTC".to_string(), 60_000.0),
        ("ETH".to_string(), 3_000.0),
        ("XLM".to_string(), 0.12),
    ])
}

/// Start a mock Stellar RPC server and return a test [`Config`] + populated cache.
///
/// Call [`MockRpcServer::shutdown`] when the test finishes so the ephemeral port
/// is released before the next test runs.
#[allow(dead_code)]
pub async fn setup_healthy_test_env() -> (Config, PriceCache, MockRpcServer) {
    let mock = MockRpcServer::start().await;
    let mut config = Config::default_for_test();
    config.stellar_rpc_url = mock.url();

    let cache = PriceCache::new();
    cache.update(default_test_prices());

    (config, cache, mock)
}

/// Documented upper bound for how long services may take to recover after a
/// dependency (Postgres, Redis, or RPC) comes back online.
///
/// Chaos scenarios assert recovery within this bound so the number is shared
/// between the fault-injection suite and the service health-check documentation.
#[allow(dead_code)]
pub const DEPENDENCY_RECOVERY_BOUND: Duration = Duration::from_secs(10);

/// Maximum latency injected into a dependency during degraded-operation tests.
///
/// Services must continue to make progress (or fail fast and retry) while a
/// dependency is slower than this threshold.
#[allow(dead_code)]
pub const MAX_INJECTED_LATENCY: Duration = Duration::from_millis(500);

/// Minimum duration a fault is held in place before recovery is exercised.
///
/// Keeping the fault active long enough ensures the system actually observes
/// degraded behavior rather than racing past a transient blip.
#[allow(dead_code)]
pub const MIN_FAULT_DURATION: Duration = Duration::from_millis(500);

/// Represents the kind of fault injected into a dependency during a chaos test.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// Add artificial latency to requests.
    Latency,
    /// Reset in-flight connections.
    ConnectionReset,
    /// Throttle requests (e.g. return 429 / reject over a limit).
    Throttling,
    /// Fail completely (connection refused).
    Outage,
}

/// Metrics captured around a fault-injection window for reporting.
///
/// These are recorded by the chaos suite so recovery behaviour is repeatable
/// and auditable rather than hidden in ad-hoc test logic.
#[allow(dead_code)]
#[derive(Debug, Default, Clone)]
pub struct RecoveryMetrics {
    /// Number of events accepted by ingestion during the fault window.
    pub events_ingested: u64,
    /// Number of events durably persisted after recovery.
    pub events_persisted: u64,
    /// Number of duplicate transactions detected after recovery.
    pub duplicate_transactions: u64,
    /// How long the system took to resume normal operation after the fault ended.
    pub recovery_time: Duration,
}

impl RecoveryMetrics {
    /// Returns true when no events were lost and no duplicate transactions
    /// occurred, and recovery completed within the documented bound.
    #[allow(dead_code)]
    pub fn is_healthy(&self) -> bool {
        self.events_ingested == self.events_persisted
            && self.duplicate_transactions == 0
            && self.recovery_time <= DEPENDENCY_RECOVERY_BOUND
    }
}

/// A single synthetic ledger event produced by [`SoakEventStream`].
///
/// Events are totally ordered by `(ledger, event_index)` so that replay
/// assertions can verify both checkpoint monotonicity and the absence of
/// gaps or duplicates.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoakEvent {
    /// Monotonically increasing ledger sequence number.
    pub ledger: u64,
    /// Position of this event within its ledger.
    pub event_index: u32,
    /// Deterministic identifier derived from `(ledger, event_index)`.
    pub id: String,
    /// Deterministic payload used to verify no-loss guarantees.
    pub payload: String,
}

impl SoakEvent {
    /// Ordering key used by checkpoint and replay assertions.
    #[allow(dead_code)]
    pub fn key(&self) -> (u64, u32) {
        (self.ledger, self.event_index)
    }
}

/// Deterministic generator of multi-day indexer event streams.
///
/// The generator is intentionally cheap and allocation-light so soak tests can
/// produce tens of thousands of events without dominating the test runtime.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SoakEventStream {
    start_ledger: u64,
    ledgers: u64,
    events_per_ledger: u32,
}

#[allow(dead_code)]
impl SoakEventStream {
    /// Create a stream covering `ledgers` ledgers starting at `start_ledger`,
    /// emitting `events_per_ledger` events for each ledger.
    pub fn new(start_ledger: u64, ledgers: u64, events_per_ledger: u32) -> Self {
        assert!(events_per_ledger > 0, "events_per_ledger must be positive");
        Self {
            start_ledger,
            ledgers,
            events_per_ledger,
        }
    }

    /// Total number of events the stream will yield.
    pub fn total_events(&self) -> u64 {
        self.ledgers * u64::from(self.events_per_ledger)
    }

    /// Highest ledger sequence covered by the stream.
    pub fn last_ledger(&self) -> u64 {
        self.start_ledger + self.ledgers.saturating_sub(1)
    }

    /// Materialize the full stream in ledger order.
    pub fn collect_all(&self) -> Vec<SoakEvent> {
        let mut out = Vec::with_capacity(self.total_events() as usize);
        for offset in 0..self.ledgers {
            let ledger = self.start_ledger + offset;
            for event_index in 0..self.events_per_ledger {
                out.push(SoakEvent {
                    ledger,
                    event_index,
                    id: format!("{ledger}-{event_index}"),
                    payload: format!("soak-payload-{ledger}-{event_index}"),
                });
            }
        }
        out
    }

    /// Yield only the events belonging to `ledger`.
    pub fn events_for_ledger(&self, ledger: u64) -> Vec<SoakEvent> {
        if ledger < self.start_ledger || ledger > self.last_ledger() {
            return Vec::new();
        }
        (0..self.events_per_ledger)
            .map(|event_index| SoakEvent {
                ledger,
                event_index,
                id: format!("{ledger}-{event_index}"),
                payload: format!("soak-payload-{ledger}-{event_index}"),
            })
            .collect()
    }
}

/// A single resident-memory observation captured during a soak run.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemorySample {
    /// Number of events processed at the time of sampling.
    pub events_processed: u64,
    /// Resident set size in bytes, when available on the host platform.
    pub rss_bytes: Option<u64>,
}

/// Collects [`MemorySample`] observations and evaluates whether memory stayed
/// within a stable band across a soak run.
#[allow(dead_code)]
#[derive(Debug, Default, Clone)]
pub struct MemorySampler {
    samples: Vec<MemorySample>,
}

#[allow(dead_code)]
impl MemorySampler {
    /// Create an empty sampler.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a sample for the given number of processed events.
    pub fn sample(&mut self, events_processed: u64) {
        self.samples.push(MemorySample {
            events_processed,
            rss_bytes: current_rss_bytes(),
        });
    }

    /// All recorded samples in insertion order.
    pub fn samples(&self) -> &[MemorySample] {
        &self.samples
    }

    /// Returns true when resident memory did not grow beyond `max_growth_bytes`
    /// between the first and last sample that reported an RSS value.
    ///
    /// When the platform cannot report RSS, the check is treated as passing so
    /// the soak test remains portable.
    pub fn is_stable(&self, max_growth_bytes: u64) -> bool {
        let rss: Vec<u64> = self
            .samples
            .iter()
            .filter_map(|sample| sample.rss_bytes)
            .collect();
        match (rss.first(), rss.last()) {
            (Some(first), Some(last)) => last.saturating_sub(*first) <= max_growth_bytes,
            _ => true,
        }
    }
}

/// Best-effort resident set size lookup for the current process.
///
/// Returns `None` on platforms where `/proc/self/statm` is unavailable.
#[allow(dead_code)]
pub fn current_rss_bytes() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let resident_pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    let page_size = 4096u64;
    Some(resident_pages.saturating_mul(page_size))
}

/// Simulates a process restart by dropping and rebuilding a component from a
/// persisted checkpoint.
///
/// The helper is generic over the component so soak tests can exercise restart
/// recovery for indexers, caches, or any other stateful service without
/// duplicating the drop/rebuild dance.
#[allow(dead_code)]
pub struct RestartHarness<T> {
    factory: Box<dyn Fn() -> T + Send + Sync>,
    instance: Option<T>,
    restarts: u32,
}

#[allow(dead_code)]
impl<T> RestartHarness<T> {
    /// Build a harness that constructs `T` via `factory`.
    pub fn new<F>(factory: F) -> Self
    where
        F: Fn() -> T + Send + Sync + 'static,
    {
        Self {
            factory: Box::new(factory),
            instance: None,
            restarts: 0,
        }
    }

    /// Borrow the current instance, constructing it on first use.
    pub fn instance(&mut self) -> &T {
        if self.instance.is_none() {
            self.instance = Some((self.factory)());
        }
        self.instance.as_ref().expect("instance initialized")
    }

    /// Borrow the current instance mutably, constructing it on first use.
    pub fn instance_mut(&mut self) -> &mut T {
        if self.instance.is_none() {
            self.instance = Some((self.factory)());
        }
        self.instance.as_mut().expect("instance initialized")
    }

    /// Drop the current instance and construct a fresh one, simulating a
    /// process restart. Returns the number of restarts performed so far.
    pub fn restart(&mut self) -> u32 {
        self.instance = None;
        self.restarts += 1;
        self.instance = Some((self.factory)());
        self.restarts
    }

    /// Number of restarts performed by this harness.
    pub fn restart_count(&self) -> u32 {
        self.restarts
    }
}

/// Assert that a sequence of checkpoints is monotonically non-decreasing.
#[allow(dead_code)]
pub fn assert_checkpoint_monotonic(checkpoints: &[(u64, u32)]) {
    for window in checkpoints.windows(2) {
        assert!(
            window[0] <= window[1],
            "checkpoint regressed: {:?} -> {:?}",
            window[0],
            window[1]
        );
    }
}

/// Assert that every expected event was observed exactly once.
///
/// `expected` and `observed` are compared by [`SoakEvent::key`]; duplicates in
/// `observed` fail the assertion, as do missing events.
#[allow(dead_code)]
pub fn assert_no_event_loss(expected: &[SoakEvent], observed: &[SoakEvent]) {
    let mut seen: HashMap<(u64, u32), usize> = HashMap::with_capacity(observed.len());
    for event in observed {
        *seen.entry(event.key()).or_insert(0) += 1;
    }

    let duplicates: Vec<(u64, u32)> = seen
        .iter()
        .filter(|(_, count)| **count > 1)
        .map(|(key, _)| *key)
        .collect();
    assert!(
        duplicates.is_empty(),
        "duplicate events observed: {duplicates:?}"
    );

    let missing: Vec<(u64, u32)> = expected
        .iter()
        .map(SoakEvent::key)
        .filter(|key| !seen.contains_key(key))
        .collect();
    assert!(missing.is_empty(), "events lost during replay: {missing:?}");
}

/// Assert that replay resumed from `checkpoint` without re-emitting events
/// that were already durably processed.
#[allow(dead_code)]
pub fn assert_resumed_from_checkpoint(
    checkpoint: (u64, u32),
    replayed: &[SoakEvent],
) {
    for event in replayed {
        assert!(
            event.key() >= checkpoint,
            "replay emitted event {:?} before checkpoint {:?}",
            event.key(),
            checkpoint
        );
    }
}

/// Default number of synthetic WebSocket subscribers used by storm tests.
///
/// Kept deliberately modest so the suite stays fast on CI while still
/// exercising contention on the broadcast fan-out path.
#[allow(dead_code)]
pub const DEFAULT_STORM_SUBSCRIBERS: usize = 64;

/// Default number of reconnect cycles each subscriber performs during a
/// reconnect-churn storm.
#[allow(dead_code)]
pub const DEFAULT_STORM_RECONNECT_CYCLES: u32 = 4;

/// Default number of ledger events emitted per ledger during a storm burst.
#[allow(dead_code)]
pub const DEFAULT_STORM_EVENTS_PER_LEDGER: u32 = 16;

/// Default number of ledgers in a storm burst.
#[allow(dead_code)]
pub const DEFAULT_STORM_LEDGERS: u64 = 8;

/// Documented pass thresholds for the WebSocket storm load tests.
///
/// These bounds define the supported capacity for the storm scenario and are
/// shared between the automated tests and the operator documentation so the
/// numbers cannot drift apart.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StormThresholds {
    /// Maximum acceptable p99 delivery latency for a subscriber.
    pub max_p99_latency: Duration,
    /// Maximum acceptable p50 delivery latency for a subscriber.
    pub max_p50_latency: Duration,
    /// Maximum number of duplicate events tolerated across all subscribers.
    pub max_duplicates: u64,
    /// Maximum number of missed events tolerated across all subscribers.
    pub max_missed: u64,
    /// Maximum acceptable spread between the fastest and slowest subscriber
    /// (fairness gap), measured as a latency delta.
    pub max_fairness_gap: Duration,
    /// Maximum acceptable resident-memory growth during the storm.
    pub max_memory_growth_bytes: u64,
}

#[allow(dead_code)]
impl StormThresholds {
    /// Thresholds used by the default CI storm suite.
    pub fn default_ci() -> Self {
        Self {
            max_p99_latency: Duration::from_millis(500),
            max_p50_latency: Duration::from_millis(150),
            max_duplicates: 0,
            max_missed: 0,
            max_fairness_gap: Duration::from_millis(250),
            max_memory_growth_bytes: 64 * 1024 * 1024,
        }
    }
}

/// Description of a synthetic WebSocket subscriber used by storm tests.
///
/// The generator produces deterministic subscriber identities and the set of
/// asset filters each subscriber registers, so storm runs are reproducible.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StormSubscriber {
    /// Stable subscriber identifier.
    pub id: usize,
    /// Asset symbols this subscriber is interested in.
    pub assets: Vec<String>,
    /// Whether the subscriber is expected to reconnect during the storm.
    pub churns: bool,
}

/// Deterministic generator of synthetic WebSocket subscribers.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct StormSubscriberGenerator {
    count: usize,
    assets: Vec<String>,
    churn_every: usize,
}

#[allow(dead_code)]
impl StormSubscriberGenerator {
    /// Create a generator producing `count` subscribers over `assets`.
    ///
    /// Every `churn_every`-th subscriber is marked as a churner; pass `0` to
    /// disable churners entirely.
    pub fn new(count: usize, assets: Vec<String>, churn_every: usize) -> Self {
        assert!(count > 0, "subscriber count must be positive");
        assert!(!assets.is_empty(), "at least one asset is required");
        Self {
            count,
            assets,
            churn_every,
        }
    }

    /// Generate the full subscriber set in deterministic order.
    pub fn generate(&self) -> Vec<StormSubscriber> {
        (0..self.count)
            .map(|id| StormSubscriber {
                id,
                assets: self.assets.clone(),
                churns: self.churn_every > 0 && id % self.churn_every == 0,
            })
            .collect()
    }

    /// Number of subscribers that will churn.
    pub fn churner_count(&self) -> usize {
        self.generate().iter().filter(|s| s.churns).count()
    }
}

/// Drives reconnect churn for a set of subscribers.
///
/// The driver is transport-agnostic: callers supply a closure that performs a
/// single connect/subscribe/disconnect cycle for a subscriber, and the driver
/// invokes it the configured number of times while recording how many cycles
/// completed. This keeps the churn pattern identical across transports.
#[allow(dead_code)]
pub struct ReconnectChurnDriver {
    subscribers: Vec<StormSubscriber>,
    cycles: u32,
}

#[allow(dead_code)]
impl ReconnectChurnDriver {
    /// Build a driver for `subscribers`, performing `cycles` reconnect cycles
    /// per churning subscriber.
    pub fn new(subscribers: Vec<StormSubscriber>, cycles: u32) -> Self {
        assert!(cycles > 0, "reconnect cycles must be positive");
        Self {
            subscribers,
            cycles,
        }
    }

    /// Subscribers managed by this driver.
    pub fn subscribers(&self) -> &[StormSubscriber] {
        &self.subscribers
    }

    /// Total number of reconnect cycles the driver will attempt.
    pub fn total_cycles(&self) -> u32 {
        let churners = self.subscribers.iter().filter(|s| s.churns).count() as u32;
        churners * self.cycles
    }

    /// Execute the churn pattern, invoking `cycle` for each churning
    /// subscriber on every cycle. Returns the number of cycles completed.
    pub fn run<F>(&self, mut cycle: F) -> u32
    where
        F: FnMut(&StormSubscriber, u32),
    {
        let mut completed = 0;
        for round in 0..self.cycles {
            for subscriber in self.subscribers.iter().filter(|s| s.churns) {
                cycle(subscriber, round);
                completed += 1;
            }
        }
        completed
    }
}

/// A single latency observation recorded by [`StormMetrics`].
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatencySample {
    /// Subscriber that observed the event.
    pub subscriber_id: usize,
    /// Event key `(ledger, event_index)` that was delivered.
    pub event_key: (u64, u32),
    /// Delivery latency measured from emission to receipt.
    pub latency: Duration,
}

/// Collects storm-run metrics: latency histogram, duplicate/missed counters,
/// and per-subscriber fairness gaps.
///
/// The collector is intentionally simple and allocation-light so it can be
/// shared by the automated storm tests and the manual load-test workflow.
#[allow(dead_code)]
#[derive(Debug, Default, Clone)]
pub struct StormMetrics {
    latencies: Vec<LatencySample>,
    delivered: HashMap<(usize, (u64, u32)), u64>,
    duplicates: u64,
    missed: u64,
    per_subscriber_max_latency: HashMap<usize, Duration>,
    per_subscriber_min_latency: HashMap<usize, Duration>,
}

#[allow(dead_code)]
impl StormMetrics {
    /// Create an empty metrics collector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a delivery of `event_key` to `subscriber_id` with `latency`.
    ///
    /// A second delivery of the same `(subscriber, event)` pair increments the
    /// duplicate counter.
    pub fn record_delivery(
        &mut self,
        subscriber_id: usize,
        event_key: (u64, u32),
        latency: Duration,
    ) {
        let entry = self
            .delivered
            .entry((subscriber_id, event_key))
            .or_insert(0);
        *entry += 1;
        if *entry > 1 {
            self.duplicates += 1;
        }

        self.latencies.push(LatencySample {
            subscriber_id,
            event_key,
            latency,
        });

        let max = self
            .per_subscriber_max_latency
            .entry(subscriber_id)
            .or_insert(latency);
        if latency > *max {
            *max = latency;
        }
        let min = self
            .per_subscriber_min_latency
            .entry(subscriber_id)
            .or_insert(latency);
        if latency < *min {
            *min = latency;
        }
    }

    /// Record that `event_key` was never delivered to `subscriber_id`.
    pub fn record_missed(&mut self, _subscriber_id: usize, _event_key: (u64, u32)) {
        self.missed += 1;
    }

    /// Total number of duplicate deliveries observed.
    pub fn duplicate_count(&self) -> u64 {
        self.duplicates
    }

    /// Total number of missed deliveries recorded.
    pub fn missed_count(&self) -> u64 {
        self.missed
    }

    /// All latency samples in insertion order.
    pub fn latencies(&self) -> &[LatencySample] {
        &self.latencies
    }

    /// Compute a latency percentile (0.0..=1.0) across all samples.
    ///
    /// Returns `None` when no samples have been recorded.
    pub fn percentile(&self, quantile: f64) -> Option<Duration> {
        if self.latencies.is_empty() {
            return None;
        }
        let clamped = quantile.clamp(0.0, 1.0);
        let mut sorted: Vec<Duration> = self.latencies.iter().map(|s| s.latency).collect();
        sorted.sort_unstable();
        let idx = ((sorted.len() as f64 - 1.0) * clamped).round() as usize;
        sorted.get(idx).copied()
    }

    /// Fairness gap: the difference between the slowest and fastest
    /// subscriber's maximum observed latency.
    ///
    /// Returns `None` when fewer than two subscribers have recorded samples.
    pub fn fairness_gap(&self) -> Option<Duration> {
        if self.per_subscriber_max_latency.len() < 2 {
            return None;
        }
        let max = self.per_subscriber_max_latency.values().max().copied()?;
        let min = self.per_subscriber_max_latency.values().min().copied()?;
        Some(max.saturating_sub(min))
    }

    /// Returns true when all recorded metrics satisfy `thresholds`.
    pub fn meets_thresholds(&self, thresholds: &StormThresholds) -> bool {
        let p99_ok = self
            .percentile(0.99)
            .map(|p| p <= thresholds.max_p99_latency)
            .unwrap_or(true);
        let p50_ok = self
            .percentile(0.50)
            .map(|p| p <= thresholds.max_p50_latency)
            .unwrap_or(true);
        let fairness_ok = self
            .fairness_gap()
            .map(|gap| gap <= thresholds.max_fairness_gap)
            .unwrap_or(true);
        p99_ok
            && p50_ok
            && fairness_ok
            && self.duplicates <= thresholds.max_duplicates
            && self.missed <= thresholds.max_missed
    }
}

/// Assert that a storm run satisfied the documented thresholds, printing a
/// human-readable summary on failure for reproducible validation evidence.
#[allow(dead_code)]
pub fn assert_storm_thresholds(metrics: &StormMetrics, thresholds: &StormThresholds) {
    assert!(
        metrics.meets_thresholds(thresholds),
        "storm thresholds violated: p50={:?} p99={:?} fairness_gap={:?} duplicates={} missed={} (thresholds: {:?})",
        metrics.percentile(0.50),
        metrics.percentile(0.99),
        metrics.fairness_gap(),
        metrics.duplicate_count(),
        metrics.missed_count(),
        thresholds,
    );
}
