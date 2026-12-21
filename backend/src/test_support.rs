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
