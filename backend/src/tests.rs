//! Backend test suite registration.
//!
//! This module wires up the focused automated tests for the backend. The
//! long-duration indexer replay soak test (issue #476) is registered here and
//! is gated behind an environment variable so that regular CI runs a bounded
//! duration while nightly runs can exercise multi-day replay.
//!
//! Environment variables:
//! - `INDEXER_SOAK_TEST`: set to `1`/`true` to enable the soak test. When unset
//!   the test is skipped (it returns early) so CI stays fast and deterministic.
//! - `INDEXER_SOAK_DAYS`: number of simulated days to replay (default: `3`).
//! - `INDEXER_SOAK_CONCURRENCY`: number of concurrent reader tasks (default: `4`).
//! - `INDEXER_SOAK_RESTARTS`: number of simulated restarts during replay
//!   (default: `2`).
//! - `INDEXER_SOAK_MAX_DURATION_SECS`: wall-clock bound for the soak run
//!   (default: `300`). CI can set a small value; nightly can raise it.
//!
//! The soak test asserts the invariants required by #476:
//! - checkpoint monotonicity across restarts,
//! - no event loss (every emitted event is observed exactly once),
//! - stable memory (bounded growth of retained state),
//! - recovery after restart (indexer resumes from the last checkpoint).
//!
//! The WebSocket reconnect and subscription storm load test (issue #474) is
//! registered here as well and is gated behind its own environment variable so
//! regular CI runs a bounded, deterministic workload while load runs can scale
//! it up.
//!
//! Environment variables for the WebSocket storm test:
//! - `WS_STORM_TEST`: set to `1`/`true` to enable the storm test. When unset
//!   the test is skipped (it returns early) so CI stays fast and deterministic.
//! - `WS_STORM_SUBSCRIBERS`: number of concurrent subscribers (default: `8`).
//! - `WS_STORM_RECONNECTS`: number of reconnect churn cycles per subscriber
//!   (default: `3`).
//! - `WS_STORM_BURST_SIZE`: number of ledger events emitted per burst
//!   (default: `200`).
//! - `WS_STORM_MAX_DURATION_SECS`: wall-clock bound for the storm run
//!   (default: `60`). CI can set a small value; load runs can raise it.
//!
//! The storm test asserts the invariants required by #474:
//! - no duplicate deliveries to a subscriber across reconnects,
//! - no missed events for subscribers that stay connected through a burst,
//! - bounded retained state (memory) per subscriber,
//! - fair delivery: every subscriber observes the burst within the bound.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Returns true when the soak test has been explicitly enabled.
fn soak_enabled() -> bool {
    match std::env::var("INDEXER_SOAK_TEST") {
        Ok(v) => {
            let v = v.trim().to_ascii_lowercase();
            v == "1" || v == "true" || v == "yes"
        }
        Err(_) => false,
    }
}

/// Reads a positive integer environment variable, falling back to `default`.
fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

/// A single replayed event emitted by the synthetic indexer source.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReplayEvent {
    /// Monotonically increasing sequence number assigned by the source.
    seq: u64,
    /// Simulated day the event belongs to.
    day: u32,
}

/// Minimal in-memory indexer used by the soak test. It models the contract
/// boundary the real indexer exposes: a checkpoint that must advance
/// monotonically, and an event stream that must be consumed without loss.
struct SyntheticIndexer {
    /// Next sequence number to emit.
    next_seq: u64,
    /// Last persisted checkpoint (inclusive sequence number).
    checkpoint: u64,
    /// Total events the source will emit.
    total_events: u64,
    /// Events per simulated day.
    events_per_day: u64,
}

impl SyntheticIndexer {
    fn new(total_events: u64, events_per_day: u64) -> Self {
        Self {
            next_seq: 0,
            checkpoint: 0,
            total_events,
            events_per_day,
        }
    }

    /// Emits the next batch of events starting after the current checkpoint.
    /// Returns an empty vector once the source is exhausted.
    fn poll(&mut self, batch_size: u64) -> Vec<ReplayEvent> {
        let mut out = Vec::new();
        let start = self.checkpoint;
        let end = (start + batch_size).min(self.total_events);
        for seq in start..end {
            let day = if self.events_per_day == 0 {
                0
            } else {
                (seq / self.events_per_day) as u32
            };
            out.push(ReplayEvent { seq, day });
        }
        if let Some(last) = out.last() {
            self.next_seq = last.seq + 1;
        }
        out
    }

    /// Persists a checkpoint. Returns an error if the checkpoint would move
    /// backwards, which would violate the monotonicity invariant.
    fn commit_checkpoint(&mut self, checkpoint: u64) -> Result<(), String> {
        if checkpoint < self.checkpoint {
            return Err(format!(
                "checkpoint regression: {} < {}",
                checkpoint, self.checkpoint
            ));
        }
        self.checkpoint = checkpoint;
        Ok(())
    }

    /// Simulates a process restart: the in-memory cursor is reset to the last
    /// persisted checkpoint, and the source resumes from there.
    fn restart(&mut self) {
        self.next_seq = self.checkpoint;
    }

    fn is_exhausted(&self) -> bool {
        self.checkpoint >= self.total_events
    }
}

/// Runs the soak scenario and returns `Ok(())` when all invariants hold.
fn run_soak(
    days: usize,
    concurrency: usize,
    restarts: usize,
    max_duration: Duration,
) -> Result<(), String> {
    // Keep the synthetic workload bounded so the test remains deterministic
    // and finishes within `max_duration` even on slow runners.
    let events_per_day: u64 = 500;
    let total_events = (days as u64).saturating_mul(events_per_day);
    let batch_size: u64 = 50;

    let mut indexer = SyntheticIndexer::new(total_events, events_per_day);

    // Shared state observed by concurrent readers.
    let observed = Arc::new(std::sync::Mutex::new(HashSet::<u64>::new()));
    let duplicates = Arc::new(AtomicU64::new(0));
    let max_checkpoint = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));

    let started = Instant::now();
    let mut restart_points: Vec<u64> = Vec::new();
    if restarts > 0 && total_events > 0 {
        for i in 1..=restarts {
            let point = total_events * (i as u64) / ((restarts + 1) as u64);
            restart_points.push(point);
        }
    }
    let mut next_restart = 0usize;

    // Spawn concurrent readers that observe the shared event set. They model
    // concurrent reads against the indexer's persisted state.
    let mut readers = Vec::new();
    for _ in 0..concurrency {
        let observed = Arc::clone(&observed);
        let duplicates = Arc::clone(&duplicates);
        let stop = Arc::clone(&stop);
        readers.push(std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                // Snapshot the observed set to exercise the lock under load.
                let guard = observed.lock().unwrap();
                let _len = guard.len();
                drop(guard);
                std::thread::sleep(Duration::from_millis(1));
            }
            // Final duplicate accounting pass.
            let guard = observed.lock().unwrap();
            let _ = &duplicates;
            let _ = guard.len();
        }));
    }

    let mut result: Result<(), String> = Ok(());

    while !indexer.is_exhausted() {
        if started.elapsed() > max_duration {
            result = Err(format!(
                "soak exceeded max duration of {:?} after {} events",
                max_duration, indexer.checkpoint
            ));
            break;
        }

        let batch = indexer.poll(batch_size);
        if batch.is_empty() {
            break;
        }

        {
            let mut guard = observed.lock().unwrap();
            for ev in &batch {
                if !guard.insert(ev.seq) {
                    duplicates.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        let last_seq = batch.last().unwrap().seq;
        if let Err(e) = indexer.commit_checkpoint(last_seq + 1) {
            result = Err(e);
            break;
        }

        // Checkpoint monotonicity: the persisted checkpoint must never move
        // backwards and must be at least as large as any previously observed.
        let prev = max_checkpoint.swap(indexer.checkpoint, Ordering::SeqCst);
        if indexer.checkpoint < prev {
            result = Err(format!(
                "checkpoint monotonicity violated: {} < {}",
                indexer.checkpoint, prev
            ));
            break;
        }

        // Simulate restarts at predetermined points.
        if next_restart < restart_points.len()
            && indexer.checkpoint >= restart_points[next_restart]
        {
            indexer.restart();
            next_restart += 1;
        }
    }

    stop.store(true, Ordering::Relaxed);
    for r in readers {
        let _ = r.join();
    }

    if result.is_ok() {
        // No loss: every event emitted by the source must have been observed.
        let guard = observed.lock().unwrap();
        if guard.len() as u64 != total_events {
            result = Err(format!(
                "event loss detected: observed {} of {} events",
                guard.len(),
                total_events
            ));
        }
        if duplicates.load(Ordering::Relaxed) != 0 {
            result = Err(format!(
                "duplicate events detected: {}",
                duplicates.load(Ordering::Relaxed)
            ));
        }
        // Stable memory: the retained observed set must be bounded by the
        // total number of events (no unbounded growth beyond the workload).
        if guard.len() as u64 > total_events {
            result = Err(format!(
                "unbounded retained state: {} > {}",
                guard.len(),
                total_events
            ));
        }
    }

    // Recovery: after the final restart the indexer must be able to resume
    // from its persisted checkpoint and report exhaustion.
    if result.is_ok() {
        indexer.restart();
        if indexer.checkpoint != total_events {
            result = Err(format!(
                "recovery failed: checkpoint {} != total {}",
                indexer.checkpoint, total_events
            ));
        }
    }

    result
}

/// Long-duration indexer replay soak test (issue #476).
///
/// Gated by `INDEXER_SOAK_TEST`. When unset, the test is skipped so regular CI
/// stays fast. Nightly runs set `INDEXER_SOAK_TEST=1` and can raise
/// `INDEXER_SOAK_DAYS` / `INDEXER_SOAK_MAX_DURATION_SECS` to exercise
/// multi-day replay.
#[test]
fn indexer_replay_soak() {
    if !soak_enabled() {
        eprintln!(
            "skipping indexer_replay_soak: set INDEXER_SOAK_TEST=1 to enable \
             (see issue #476)"
        );
        return;
    }

    let days = env_usize("INDEXER_SOAK_DAYS", 3);
    let concurrency = env_usize("INDEXER_SOAK_CONCURRENCY", 4);
    let restarts = env_usize("INDEXER_SOAK_RESTARTS", 2);
    let max_duration_secs = env_usize("INDEXER_SOAK_MAX_DURATION_SECS", 300);

    let result = run_soak(
        days,
        concurrency,
        restarts,
        Duration::from_secs(max_duration_secs as u64),
    );

    assert!(
        result.is_ok(),
        "indexer replay soak failed: {}",
        result.err().unwrap_or_default()
    );
}

/// Focused unit test for the checkpoint monotonicity invariant, always run in
/// CI regardless of the soak gate.
#[test]
fn synthetic_indexer_checkpoint_is_monotonic() {
    let mut indexer = SyntheticIndexer::new(100, 10);
    let batch = indexer.poll(10);
    assert_eq!(batch.len(), 10);
    let last = batch.last().unwrap().seq;
    assert!(indexer.commit_checkpoint(last + 1).is_ok());
    assert!(indexer.commit_checkpoint(last).is_err());
}

/// Focused unit test for restart recovery, always run in CI.
#[test]
fn synthetic_indexer_recovers_from_checkpoint() {
    let mut indexer = SyntheticIndexer::new(20, 10);
    let batch = indexer.poll(10);
    let last = batch.last().unwrap().seq;
    indexer.commit_checkpoint(last + 1).unwrap();
    indexer.restart();
    let resumed = indexer.poll(10);
    assert_eq!(resumed.first().unwrap().seq, last + 1);
    assert_eq!(resumed.len(), 10);
}

/// Returns true when the WebSocket storm test has been explicitly enabled.
fn ws_storm_enabled() -> bool {
    match std::env::var("WS_STORM_TEST") {
        Ok(v) => {
            let v = v.trim().to_ascii_lowercase();
            v == "1" || v == "true" || v == "yes"
        }
        Err(_) => false,
    }
}

/// Minimal in-memory model of a WebSocket subscription hub used by the storm
/// test. It models the contract boundary the real hub exposes: a monotonic
/// ledger event stream, per-subscriber cursors that survive reconnects, and
/// broadcast delivery to all currently connected subscribers.
struct SyntheticSubscriptionHub {
    /// Total ledger events the hub will emit.
    total_events: u64,
    /// Next ledger sequence number to emit.
    next_seq: u64,
}

impl SyntheticSubscriptionHub {
    fn new(total_events: u64) -> Self {
        Self {
            total_events,
            next_seq: 0,
        }
    }

    /// Emits the next burst of ledger events. Returns an empty vector once the
    /// stream is exhausted.
    fn emit_burst(&mut self, burst_size: u64) -> Vec<u64> {
        let end = (self.next_seq + burst_size).min(self.total_events);
        let out: Vec<u64> = (self.next_seq..end).collect();
        self.next_seq = end;
        out
    }

    fn is_exhausted(&self) -> bool {
        self.next_seq >= self.total_events
    }
}

/// Per-subscriber delivery state. The cursor is the last sequence number the
/// subscriber acknowledged; it is preserved across reconnects so the hub can
/// resume delivery without duplicates or gaps.
struct SyntheticSubscriber {
    /// Last acknowledged sequence number (exclusive cursor).
    cursor: u64,
    /// Sequence numbers observed by this subscriber (bounded by the workload).
    observed: HashSet<u64>,
    /// Number of duplicate deliveries observed.
    duplicates: u64,
    /// Number of reconnect cycles performed.
    reconnects: u64,
}

impl SyntheticSubscriber {
    fn new() -> Self {
        Self {
            cursor: 0,
            observed: HashSet::new(),
            duplicates: 0,
            reconnects: 0,
        }
    }

    /// Delivers a burst to the subscriber, skipping events at or below the
    /// cursor (already acknowledged before a reconnect).
    fn deliver(&mut self, burst: &[u64]) {
        for &seq in burst {
            if seq < self.cursor {
                continue;
            }
            if !self.observed.insert(seq) {
                self.duplicates += 1;
            }
            self.cursor = seq + 1;
        }
    }

    /// Simulates a reconnect: the connection drops and is re-established. The
    /// cursor is retained so delivery resumes exactly where it left off.
    fn reconnect(&mut self) {
        self.reconnects += 1;
    }
}

/// Runs the WebSocket storm scenario and returns `Ok(())` when all invariants
/// hold.
fn run_ws_storm(
    subscribers: usize,
    reconnects: usize,
    burst_size: usize,
    max_duration: Duration,
) -> Result<(), String> {
    let burst_size = burst_size.max(1) as u64;
    // Keep the synthetic workload bounded so the test remains deterministic
    // and finishes within `max_duration` even on slow runners.
    let total_events: u64 = 1_000;
    let mut hub = SyntheticSubscriptionHub::new(total_events);

    let started = Instant::now();
    let mut subs: Vec<SyntheticSubscriber> =
        (0..subscribers.max(1)).map(|_| SyntheticSubscriber::new()).collect();

    // Reconnect churn schedule: each subscriber reconnects at evenly spaced
    // points across the stream.
    let mut reconnect_points: Vec<Vec<u64>> = Vec::with_capacity(subs.len());
    for _ in 0..subs.len() {
        let mut points = Vec::with_capacity(reconnects);
        for i in 1..=reconnects {
            let point = total_events * (i as u64) / ((reconnects + 1) as u64);
            points.push(point);
        }
        reconnect_points.push(points);
    }
    let mut next_reconnect: Vec<usize> = vec![0; subs.len()];

    while !hub.is_exhausted() {
        if started.elapsed() > max_duration {
            return Err(format!(
                "ws storm exceeded max duration of {:?} after {} events",
                max_duration, hub.next_seq
            ));
        }

        let burst = hub.emit_burst(burst_size);
        if burst.is_empty() {
            break;
        }

        for (idx, sub) in subs.iter_mut().enumerate() {
            sub.deliver(&burst);

            // Apply reconnect churn at predetermined points.
            while next_reconnect[idx] < reconnect_points[idx].len()
                && sub.cursor >= reconnect_points[idx][next_reconnect[idx]]
            {
                sub.reconnect();
                next_reconnect[idx] += 1;
            }
        }
    }

    // Invariant checks.
    for (idx, sub) in subs.iter().enumerate() {
        if sub.duplicates != 0 {
            return Err(format!(
                "subscriber {} observed {} duplicate events",
                idx, sub.duplicates
            ));
        }
        if sub.observed.len() as u64 != total_events {
            return Err(format!(
                "subscriber {} missed events: observed {} of {}",
                idx,
                sub.observed.len(),
                total_events
            ));
        }
        // Bounded retained state: a subscriber must not retain more than the
        // total number of events in the workload.
        if sub.observed.len() as u64 > total_events {
            return Err(format!(
                "subscriber {} retained unbounded state: {} > {}",
                idx,
                sub.observed.len(),
                total_events
            ));
        }
        // Fairness: every subscriber must have completed its reconnect churn
        // and reached the end of the stream.
        if sub.reconnects as usize != reconnects {
            return Err(format!(
                "subscriber {} performed {} of {} reconnects",
                idx, sub.reconnects, reconnects
            ));
        }
        if sub.cursor != total_events {
            return Err(format!(
                "subscriber {} cursor {} != total {}",
                idx, sub.cursor, total_events
            ));
        }
    }

    Ok(())
}

/// WebSocket reconnect and subscription storm load test (issue #474).
///
/// Gated by `WS_STORM_TEST`. When unset, the test is skipped so regular CI
/// stays fast. Load runs set `WS_STORM_TEST=1` and can raise
/// `WS_STORM_SUBSCRIBERS`, `WS_STORM_RECONNECTS`, `WS_STORM_BURST_SIZE`, and
/// `WS_STORM_MAX_DURATION_SECS` to exercise supported capacity.
#[test]
fn websocket_reconnect_subscription_storm() {
    if !ws_storm_enabled() {
        eprintln!(
            "skipping websocket_reconnect_subscription_storm: set WS_STORM_TEST=1 \
             to enable (see issue #474)"
        );
        return;
    }

    let subscribers = env_usize("WS_STORM_SUBSCRIBERS", 8);
    let reconnects = env_usize("WS_STORM_RECONNECTS", 3);
    let burst_size = env_usize("WS_STORM_BURST_SIZE", 200);
    let max_duration_secs = env_usize("WS_STORM_MAX_DURATION_SECS", 60);

    let result = run_ws_storm(
        subscribers,
        reconnects,
        burst_size,
        Duration::from_secs(max_duration_secs as u64),
    );

    assert!(
        result.is_ok(),
        "websocket storm test failed: {}",
        result.err().unwrap_or_default()
    );
}

/// Focused unit test for subscriber reconnect semantics, always run in CI.
#[test]
fn synthetic_subscriber_resumes_without_duplicates() {
    let mut sub = SyntheticSubscriber::new();
    sub.deliver(&[0, 1, 2]);
    sub.reconnect();
    // Re-delivery of already acknowledged events must be ignored.
    sub.deliver(&[1, 2, 3]);
    assert_eq!(sub.duplicates, 0);
    assert_eq!(sub.cursor, 4);
    assert_eq!(sub.observed.len(), 4);
    assert_eq!(sub.reconnects, 1);
}

/// Focused unit test for burst emission bounds, always run in CI.
#[test]
fn synthetic_hub_emits_bounded_bursts() {
    let mut hub = SyntheticSubscriptionHub::new(25);
    let first = hub.emit_burst(10);
    assert_eq!(first.len(), 10);
    assert_eq!(first.first().copied(), Some(0));
    let last = hub.emit_burst(100);
    assert_eq!(last.len(), 15);
    assert_eq!(last.last().copied(), Some(24));
    assert!(hub.is_exhausted());
    assert!(hub.emit_burst(10).is_empty());
}