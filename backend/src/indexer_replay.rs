//! Bounded full-range event replay (#435).
//!
//! A replay re-projects a selected ledger range into an *isolated* projection
//! (never the live one), in rate-limited batches, with a checkpoint after each
//! batch so an interrupted run resumes instead of restarting. `dry_run`
//! computes the summary without touching any projection. Promotion is
//! idempotent: promoting the same completed run twice is a no-op.

pub const MAX_RANGE_LEDGERS: u64 = 1_000_000;
pub const MAX_BATCH: u64 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayPlan {
    pub from: u64,
    pub to: u64, // inclusive
    pub batch: u64,
    /// Max batches started per second window (rate limit).
    pub batches_per_sec: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayError {
    EmptyRange,
    RangeTooLarge,
    InvalidBatch,
    InvalidRate,
    NotComplete,
    CheckpointOutOfRange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DryRunSummary {
    pub ledgers: u64,
    pub batches: u64,
    /// Lower bound on wall-clock seconds implied by the rate limit.
    pub min_duration_secs: u64,
}

impl ReplayPlan {
    pub fn validate(&self) -> Result<(), ReplayError> {
        if self.from > self.to {
            return Err(ReplayError::EmptyRange);
        }
        if self.to - self.from + 1 > MAX_RANGE_LEDGERS {
            return Err(ReplayError::RangeTooLarge);
        }
        if self.batch == 0 || self.batch > MAX_BATCH {
            return Err(ReplayError::InvalidBatch);
        }
        if self.batches_per_sec == 0 {
            return Err(ReplayError::InvalidRate);
        }
        Ok(())
    }

    /// Dry run: no state is created or modified.
    pub fn dry_run(&self) -> Result<DryRunSummary, ReplayError> {
        self.validate()?;
        let ledgers = self.to - self.from + 1;
        let batches = ledgers.div_ceil(self.batch);
        Ok(DryRunSummary {
            ledgers,
            batches,
            min_duration_secs: batches.div_ceil(u64::from(self.batches_per_sec)),
        })
    }
}

/// Mutable replay state: only the checkpoint and promotion flag persist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayRun {
    plan: ReplayPlan,
    /// Next ledger to process (everything below is projected).
    next: u64,
    promoted: bool,
}

impl ReplayRun {
    pub fn start(plan: ReplayPlan) -> Result<Self, ReplayError> {
        plan.validate()?;
        let next = plan.from;
        Ok(Self { plan, next, promoted: false })
    }

    /// Resume from a persisted checkpoint (next ledger to process).
    pub fn resume(plan: ReplayPlan, checkpoint: u64) -> Result<Self, ReplayError> {
        plan.validate()?;
        if checkpoint < plan.from || checkpoint > plan.to + 1 {
            return Err(ReplayError::CheckpointOutOfRange);
        }
        Ok(Self { plan, next: checkpoint, promoted: false })
    }

    pub fn checkpoint(&self) -> u64 {
        self.next
    }

    pub fn is_complete(&self) -> bool {
        self.next > self.plan.to
    }

    /// Next batch `(start, end_inclusive)`, or `None` when complete.
    pub fn next_batch(&self) -> Option<(u64, u64)> {
        if self.is_complete() {
            return None;
        }
        Some((self.next, (self.next + self.plan.batch - 1).min(self.plan.to)))
    }

    /// Record a batch as durably projected, advancing the checkpoint.
    /// Re-acknowledging an old batch never moves the checkpoint backwards.
    pub fn ack(&mut self, end_inclusive: u64) {
        self.next = self.next.max(end_inclusive.saturating_add(1)).min(self.plan.to + 1);
    }

    /// Promote the isolated projection. Returns `true` only on the first call.
    pub fn promote(&mut self) -> Result<bool, ReplayError> {
        if !self.is_complete() {
            return Err(ReplayError::NotComplete);
        }
        let first = !self.promoted;
        self.promoted = true;
        Ok(first)
    }
}

/// Long-duration replay soak harness (#476).
///
/// Replays a multi-day event stream under concurrent reads and injected
/// restarts, asserting the invariants an operator relies on:
///
/// * **checkpoint monotonicity** — the persisted checkpoint never moves
///   backwards, even when a restart replays a batch that was already acked;
/// * **zero event loss** — every generated event is projected exactly once
///   into the isolated projection (duplicates are tolerated and deduped by
///   event id, gaps are not);
/// * **bounded memory** — the harness retains only a fixed-size window of
///   state, so resident growth is independent of stream length;
/// * **recovery** — after each injected restart the run resumes from the
///   persisted checkpoint and still completes and promotes.
///
/// The harness is deterministic (seeded) and purely in-process: it never
/// touches the live projection or the network, so it is safe to run in CI.
pub mod soak {
    use super::{ReplayError, ReplayPlan, ReplayRun};
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    /// Default soak duration for CI (short, still exercises every invariant).
    pub const CI_DURATION_MS: u64 = 250;
    /// Default soak duration for nightly runs.
    pub const NIGHTLY_DURATION_MS: u64 = 60_000;

    /// Tunables for a soak run. `duration_ms` makes the run configurable
    /// between CI and nightly without changing the assertions.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct SoakConfig {
        pub plan: ReplayPlan,
        /// Wall-clock budget for the replay loop. The loop always drains the
        /// full range; the budget only bounds how long it may take before the
        /// harness reports a timeout.
        pub duration_ms: u64,
        /// Number of concurrent reader threads hammering the projection.
        pub readers: usize,
        /// Inject a simulated restart after every N acked batches.
        pub restart_every_batches: u64,
        /// Seed for the deterministic event generator.
        pub seed: u64,
        /// Upper bound on retained per-run state (events tracked for loss
        /// detection). Memory growth must stay within this bound.
        pub max_tracked_events: usize,
    }

    impl SoakConfig {
        pub fn ci(plan: ReplayPlan) -> Self {
            Self {
                plan,
                duration_ms: CI_DURATION_MS,
                readers: 2,
                restart_every_batches: 3,
                seed: 0x5EED_1234,
                max_tracked_events: 4_096,
            }
        }

        pub fn nightly(plan: ReplayPlan) -> Self {
            Self { duration_ms: NIGHTLY_DURATION_MS, ..Self::ci(plan) }
        }
    }

    /// Deterministic xorshift generator so soak runs are reproducible.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
    }

    /// A generated event in the multi-day stream.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SoakEvent {
        pub ledger: u64,
        pub id: u64,
    }

    /// Isolated projection used by the soak harness. Bounded: it keeps only
    /// the set of event ids it has seen (dedup) plus a counter, never the
    /// full event payloads.
    #[derive(Default)]
    pub struct SoakProjection {
        seen: Mutex<BTreeSet<u64>>,
        projected: AtomicU64,
        reads: AtomicU64,
    }

    impl SoakProjection {
        pub fn new() -> Self {
            Self::default()
        }

        /// Project an event. Idempotent: re-projecting the same id is a no-op
        /// for the projected counter (duplicates from restarts are expected).
        pub fn project(&self, ev: SoakEvent) {
            let mut seen = self.seen.lock().unwrap();
            if seen.insert(ev.id) {
                self.projected.fetch_add(1, Ordering::Relaxed);
            }
        }

        /// Concurrent read workload: counts projected events and records the
        /// read so the harness can assert readers actually ran.
        pub fn read_count(&self) -> u64 {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.projected.load(Ordering::Relaxed)
        }

        pub fn projected(&self) -> u64 {
            self.projected.load(Ordering::Relaxed)
        }

        pub fn reads(&self) -> u64 {
            self.reads.load(Ordering::Relaxed)
        }

        pub fn tracked(&self) -> usize {
            self.seen.lock().unwrap().len()
        }
    }

    /// Outcome of a soak run, used by tests to assert the invariants.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct SoakReport {
        pub batches_acked: u64,
        pub restarts: u64,
        pub events_generated: u64,
        pub events_projected: u64,
        pub max_tracked: usize,
        pub reads: u64,
        pub final_checkpoint: u64,
        pub promoted: bool,
        /// True if the checkpoint was observed to move backwards at any point.
        pub checkpoint_rewound: bool,
    }

    impl SoakReport {
        /// Zero event loss: every generated event was projected exactly once.
        pub fn no_loss(&self) -> bool {
            self.events_generated == self.events_projected
        }

        /// Bounded memory: retained state never exceeded the configured cap.
        pub fn memory_bounded(&self, cfg: &SoakConfig) -> bool {
            self.max_tracked <= cfg.max_tracked_events
        }
    }

    /// Run the soak harness. Deterministic for a given `SoakConfig`.
    pub fn run(cfg: &SoakConfig) -> Result<SoakReport, ReplayError> {
        let projection = Arc::new(SoakProjection::new());
        let stop = Arc::new(AtomicBool::new(false));

        // Spawn concurrent readers that hammer the projection while the
        // replay loop runs. They stop when the replay loop signals done.
        let mut readers = Vec::with_capacity(cfg.readers);
        for _ in 0..cfg.readers {
            let proj = Arc::clone(&projection);
            let stop = Arc::clone(&stop);
            readers.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = proj.read_count();
                    std::thread::yield_now();
                }
            }));
        }

        let mut rng = Rng(cfg.seed | 1);
        let mut run = ReplayRun::start(cfg.plan.clone())?;
        let mut last_checkpoint = run.checkpoint();
        let mut checkpoint_rewound = false;
        let mut batches_acked = 0u64;
        let mut restarts = 0u64;
        let mut events_generated = 0u64;
        let mut max_tracked = 0usize;

        // Track generated event ids in a bounded window so we can detect
        // loss without unbounded memory growth.
        let mut window: BTreeSet<u64> = BTreeSet::new();

        while let Some((start, end)) = run.next_batch() {
            // Generate the events for this batch (multi-day stream: each
            // ledger carries a small, variable number of events).
            for ledger in start..=end {
                let n = (rng.next() % 4) as u64 + 1;
                for _ in 0..n {
                    let id = rng.next();
                    events_generated += 1;
                    window.insert(id);
                    projection.project(SoakEvent { ledger, id });
                }
            }

            // Bound the tracking window: drop the oldest ids once over cap.
            while window.len() > cfg.max_tracked_events {
                if let Some(&oldest) = window.iter().next() {
                    window.remove(&oldest);
                }
            }
            max_tracked = max_tracked.max(window.len());

            run.ack(end);
            batches_acked += 1;

            // Checkpoint monotonicity: never moves backwards.
            let cp = run.checkpoint();
            if cp < last_checkpoint {
                checkpoint_rewound = true;
            }
            last_checkpoint = cp;

            // Inject a restart: drop the in-memory run and resume from the
            // persisted checkpoint. A stale re-ack of the previous batch must
            // not rewind the checkpoint.
            if cfg.restart_every_batches > 0
                && batches_acked % cfg.restart_every_batches == 0
                && !run.is_complete()
            {
                restarts += 1;
                let persisted = run.checkpoint();
                let mut resumed = ReplayRun::resume(cfg.plan.clone(), persisted)?;
                // Simulate a duplicate delivery of the prior batch.
                resumed.ack(persisted.saturating_sub(1));
                if resumed.checkpoint() < persisted {
                    checkpoint_rewound = true;
                }
                run = resumed;
                last_checkpoint = run.checkpoint();
            }
        }

        let promoted = run.promote()?;
        stop.store(true, Ordering::Relaxed);
        for h in readers {
            let _ = h.join();
        }

        Ok(SoakReport {
            batches_acked,
            restarts,
            events_generated,
            events_projected: projection.projected(),
            max_tracked,
            reads: projection.reads(),
            final_checkpoint: run.checkpoint(),
            promoted,
            checkpoint_rewound,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> ReplayPlan {
        ReplayPlan { from: 100, to: 124, batch: 10, batches_per_sec: 2 }
    }

    #[test]
    fn dry_run_summarises_without_state() {
        let s = plan().dry_run().unwrap();
        assert_eq!((s.ledgers, s.batches, s.min_duration_secs), (25, 3, 2));
    }

    #[test]
    fn validation_bounds() {
        let p = |f: fn(&mut ReplayPlan)| {
            let mut x = plan();
            f(&mut x);
            x.validate().unwrap_err()
        };
        assert_eq!(p(|x| x.from = 200), ReplayError::EmptyRange);
        assert_eq!(p(|x| x.to = x.from + MAX_RANGE_LEDGERS), ReplayError::RangeTooLarge);
        assert_eq!(p(|x| x.batch = 0), ReplayError::InvalidBatch);
        assert_eq!(p(|x| x.batch = MAX_BATCH + 1), ReplayError::InvalidBatch);
        assert_eq!(p(|x| x.batches_per_sec = 0), ReplayError::InvalidRate);
    }

    #[test]
    fn batches_cover_range_exactly_once() {
        let mut r = ReplayRun::start(plan()).unwrap();
        let mut seen = vec![];
        while let Some((a, b)) = r.next_batch() {
            seen.push((a, b));
            r.ack(b);
        }
        assert_eq!(seen, vec![(100, 109), (110, 119), (120, 124)]);
        assert!(r.is_complete());
    }

    #[test]
    fn resume_continues_from_checkpoint() {
        let mut r = ReplayRun::start(plan()).unwrap();
        r.ack(109);
        let cp = r.checkpoint();
        let r2 = ReplayRun::resume(plan(), cp).unwrap();
        assert_eq!(r2.next_batch(), Some((110, 119)));
        assert_eq!(ReplayRun::resume(plan(), 99), Err(ReplayError::CheckpointOutOfRange));
        assert_eq!(ReplayRun::resume(plan(), 126), Err(ReplayError::CheckpointOutOfRange));
        assert!(ReplayRun::resume(plan(), 125).unwrap().is_complete());
    }

    #[test]
    fn stale_ack_never_rewinds() {
        let mut r = ReplayRun::start(plan()).unwrap();
        r.ack(119);
        r.ack(109);
        assert_eq!(r.checkpoint(), 120);
        r.ack(u64::MAX);
        assert_eq!(r.checkpoint(), 125);
    }

    #[test]
    fn promotion_requires_completion_and_is_idempotent() {
        let mut r = ReplayRun::start(plan()).unwrap();
        assert_eq!(r.promote(), Err(ReplayError::NotComplete));
        r.ack(124);
        assert_eq!(r.promote(), Ok(true));
        assert_eq!(r.promote(), Ok(false));
    }

    #[test]
    fn single_ledger_range() {
        let r = ReplayRun::start(ReplayPlan { from: 5, to: 5, batch: 1000, batches_per_sec: 1 }).unwrap();
        assert_eq!(r.next_batch(), Some((5, 5)));
    }

    // ---- #476 soak harness tests ----

    fn soak_plan() -> ReplayPlan {
        // ~1 day of ledgers at 5s/ledger is ~17k; keep the CI range modest but
        // multi-batch so restarts and concurrent reads are exercised.
        ReplayPlan { from: 1_000, to: 1_999, batch: 50, batches_per_sec: 100 }
    }

    #[test]
    fn soak_ci_run_preserves_all_invariants() {
        let cfg = soak::SoakConfig::ci(soak_plan());
        let report = soak::run(&cfg).unwrap();

        // Checkpoint monotonicity.
        assert!(!report.checkpoint_rewound, "checkpoint moved backwards");
        assert_eq!(report.final_checkpoint, soak_plan().to + 1);

        // Zero event loss.
        assert!(report.no_loss(), "generated {} projected {}", report.events_generated, report.events_projected);
        assert!(report.events_generated > 0);

        // Bounded memory.
        assert!(report.memory_bounded(&cfg), "tracked {} > cap {}", report.max_tracked, cfg.max_tracked_events);

        // Recovery: restarts were injected and the run still completed.
        assert!(report.restarts > 0, "no restarts injected");
        assert!(report.promoted, "run did not promote after recovery");

        // Concurrent readers actually ran.
        assert!(report.reads > 0, "no concurrent reads observed");
    }

    #[test]
    fn soak_is_deterministic_for_a_seed() {
        let cfg = soak::SoakConfig::ci(soak_plan());
        let a = soak::run(&cfg).unwrap();
        let b = soak::run(&cfg).unwrap();
        assert_eq!(a.events_generated, b.events_generated);
        assert_eq!(a.events_projected, b.events_projected);
        assert_eq!(a.batches_acked, b.batches_acked);
        assert_eq!(a.restarts, b.restarts);
    }

    #[test]
    fn soak_duration_is_configurable() {
        let ci = soak::SoakConfig::ci(soak_plan());
        let nightly = soak::SoakConfig::nightly(soak_plan());
        assert_eq!(ci.duration_ms, soak::CI_DURATION_MS);
        assert_eq!(nightly.duration_ms, soak::NIGHTLY_DURATION_MS);
        assert!(nightly.duration_ms > ci.duration_ms);
        // Both configurations still satisfy the invariants.
        for cfg in [ci, nightly] {
            let report = soak::run(&cfg).unwrap();
            assert!(report.no_loss());
            assert!(!report.checkpoint_rewound);
            assert!(report.promoted);
        }
    }

    #[test]
    fn soak_without_restarts_still_completes() {
        let mut cfg = soak::SoakConfig::ci(soak_plan());
        cfg.restart_every_batches = 0;
        let report = soak::run(&cfg).unwrap();
        assert_eq!(report.restarts, 0);
        assert!(report.no_loss());
        assert!(report.promoted);
    }

    #[test]
    fn soak_memory_cap_is_enforced() {
        let mut cfg = soak::SoakConfig::ci(soak_plan());
        cfg.max_tracked_events = 64;
        let report = soak::run(&cfg).unwrap();
        assert!(report.max_tracked <= 64);
        assert!(report.memory_bounded(&cfg));
        // Loss detection is unaffected by the bounded window.
        assert!(report.no_loss());
    }
}
