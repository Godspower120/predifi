//! Indexer load shedding during RPC and database degradation (#445).
//!
//! The listener's projection path (database writes of on-chain events plus the
//! ledger checkpoint in the same transaction) is the only part of indexing that
//! can lose on-chain data, so it is never shed. Everything else the listener
//! does after a durable commit — WebSocket `prediction_placed` broadcasts and
//! Redis pool-cache invalidation — is enrichment: its absence is visible to
//! users only as a short delay, and the market-cache TTL bounds staleness when
//! an invalidation is skipped.
//!
//! When either dependency degrades, enrichment is paused *before* live
//! projection integrity is threatened, and it resumes only after a
//! hysteresis window of consecutive fully successful poll cycles. The recovery
//! threshold is deliberately higher than the degradation threshold so a
//! flapping provider cannot toggle enrichment on and off.
//!
//! Operator-facing behavior (metrics, alerts, tuning) is documented in
//! `docs/runbooks/worker.md#indexer-load-shedding`.

/// Degraded poll cycles (RPC fetch failures or failed batch commits) before
/// enrichment starts being shed.
pub const DEFAULT_DEGRADED_CYCLE_THRESHOLD: u32 = 3;

/// Consecutive fully successful poll cycles required before shed enrichment
/// resumes.
pub const DEFAULT_RECOVERY_CYCLE_THRESHOLD: u32 = 5;

/// A dependency health observation from one listener poll cycle.
///
/// RPC failures (event fetch errors) and database failures (batch commit
/// errors) both count as degraded cycles, because either one threatens to
/// stall the projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthSignal {
    RpcSuccess,
    RpcFailure,
    DbSuccess,
    DbFailure,
}

impl HealthSignal {
    /// Whether this observation describes a degraded dependency.
    pub fn is_degraded(self) -> bool {
        matches!(self, HealthSignal::RpcFailure | HealthSignal::DbFailure)
    }
}

/// Class of listener work, used to decide what may be shed.
///
/// The ordering matters: `Projection` sorts before `Enrichment`, so when the
/// listener has capacity for only one class it always spends it on the
/// projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WorkClass {
    /// Durable projection of on-chain events and the ledger checkpoint.
    /// Shedding this would lose events, so it always runs.
    Projection,
    /// Post-commit fan-out (WebSocket broadcasts, cache invalidation) whose
    /// absence is a delay, not data loss.
    Enrichment,
}

impl WorkClass {
    /// Essential work is never shed, even in deep degradation.
    pub fn is_essential(self) -> bool {
        self == WorkClass::Projection
    }
}

/// Shedding thresholds. Both must be at least 1; see [`LoadShedPolicy::new`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadShedPolicy {
    /// Degraded cycles before shedding starts.
    pub degraded_cycle_threshold: u32,
    /// Consecutive healthy cycles before shedding stops.
    pub recovery_cycle_threshold: u32,
}

impl Default for LoadShedPolicy {
    fn default() -> Self {
        Self {
            degraded_cycle_threshold: DEFAULT_DEGRADED_CYCLE_THRESHOLD,
            recovery_cycle_threshold: DEFAULT_RECOVERY_CYCLE_THRESHOLD,
        }
    }
}

impl LoadShedPolicy {
    /// Build a policy, rejecting non-positive thresholds: a zero degraded
    /// threshold would shed on a single blip and a zero recovery threshold
    /// would defeat the hysteresis entirely.
    pub fn new(degraded_cycle_threshold: u32, recovery_cycle_threshold: u32) -> Result<Self, String> {
        if degraded_cycle_threshold == 0 {
            return Err("degraded_cycle_threshold must be at least 1".to_string());
        }
        if recovery_cycle_threshold == 0 {
            return Err("recovery_cycle_threshold must be at least 1".to_string());
        }
        Ok(Self {
            degraded_cycle_threshold,
            recovery_cycle_threshold,
        })
    }
}

/// Load-shedding state machine driven by [`HealthSignal`] observations.
///
/// One instance is owned by the listener loop and updated once per poll cycle,
/// so it needs no interior synchronization.
#[derive(Debug)]
pub struct LoadShedder {
    policy: LoadShedPolicy,
    degraded_cycles: u32,
    healthy_cycles: u32,
    shedding: bool,
}

impl LoadShedder {
    /// Create a shedder with the given policy; shedding starts inactive.
    pub fn new(policy: LoadShedPolicy) -> Self {
        Self {
            policy,
            degraded_cycles: 0,
            healthy_cycles: 0,
            shedding: false,
        }
    }

    /// Create a shedder with the default thresholds.
    pub fn with_defaults() -> Self {
        Self::new(LoadShedPolicy::default())
    }

    /// Whether enrichment is currently being shed.
    pub fn is_shedding(&self) -> bool {
        self.shedding
    }

    /// Whether work of `class` may run in the current state.
    ///
    /// Projection work is always allowed; enrichment is allowed unless the
    /// shedder is active.
    pub fn allows(&self, class: WorkClass) -> bool {
        class.is_essential() || !self.shedding
    }

    /// Record one dependency observation and update the shedding state.
    ///
    /// Returns `true` when the call changed whether enrichment is shed, so the
    /// caller can emit a health-transition log line or metric only on edges.
    pub fn observe(&mut self, signal: HealthSignal) -> bool {
        let was_shedding = self.shedding;
        if signal.is_degraded() {
            self.degraded_cycles = self.degraded_cycles.saturating_add(1);
            self.healthy_cycles = 0;
            if self.degraded_cycles >= self.policy.degraded_cycle_threshold {
                self.shedding = true;
            }
        } else {
            self.degraded_cycles = 0;
            self.healthy_cycles = self.healthy_cycles.saturating_add(1);
            if self.shedding
                && self.healthy_cycles >= self.policy.recovery_cycle_threshold
            {
                self.shedding = false;
                self.healthy_cycles = 0;
            }
        }
        was_shedding != self.shedding
    }
}

/// Which post-commit side effects should run for one committed batch.
///
/// The plan is computed *after* the database commit succeeds, so a shed batch
/// is always fully projected; only the fan-out is deferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EnrichmentPlan {
    /// Broadcast `prediction_placed` events on the WebSocket bus.
    pub broadcast_predictions: bool,
    /// Invalidate the Redis pools cache after a `pool_created` projection.
    pub invalidate_pool_cache: bool,
}

impl EnrichmentPlan {
    /// Whether any enrichment was requested for the batch.
    pub fn any(self) -> bool {
        self.broadcast_predictions || self.invalidate_pool_cache
    }
}

/// Metric label for an enrichment kind that was skipped. See
/// `app_indexer_enrichment_skipped_total{kind}`.
pub const ENRICHMENT_KIND_WS_BROADCAST: &str = "ws_broadcast";
pub const ENRICHMENT_KIND_CACHE_INVALIDATE: &str = "cache_invalidate";

/// Plan the post-commit enrichment for a batch that was just durably
/// projected.
///
/// `prediction_count` is the number of `prediction_placed` events applied by
/// the batch and `pool_created` says whether the batch projected a new pool.
/// When the shedder is active both flags are false; the projection itself
/// already happened and is never part of the plan.
pub fn plan_post_commit_enrichment(
    shedder: &LoadShedder,
    prediction_count: usize,
    pool_created: bool,
) -> EnrichmentPlan {
    plan_enrichment_from_flag(shedder.allows(WorkClass::Enrichment), prediction_count, pool_created)
}

/// Plan post-commit enrichment from an explicit shed flag, for callers that
/// only carry the boolean state of a [`LoadShedder`] (for example the atomic
/// batch-commit path).
pub fn plan_enrichment_from_flag(
    enrichment_allowed: bool,
    prediction_count: usize,
    pool_created: bool,
) -> EnrichmentPlan {
    EnrichmentPlan {
        broadcast_predictions: enrichment_allowed && prediction_count > 0,
        invalidate_pool_cache: enrichment_allowed && pool_created,
    }
}

/// Metric labels for the enrichment work that a batch wanted but the plan
/// skipped. Used to increment `app_indexer_enrichment_skipped_total{kind}`
/// once per skipped kind so operators can see shedding actually engaging.
pub fn skipped_enrichment_kinds(
    plan: EnrichmentPlan,
    prediction_count: usize,
    pool_created: bool,
) -> Vec<&'static str> {
    let mut kinds = Vec::new();
    if prediction_count > 0 && !plan.broadcast_predictions {
        kinds.push(ENRICHMENT_KIND_WS_BROADCAST);
    }
    if pool_created && !plan.invalidate_pool_cache {
        kinds.push(ENRICHMENT_KIND_CACHE_INVALIDATE);
    }
    kinds
}

#[cfg(test)]
mod tests {
    use super::*;

    fn degrade_once(shedder: &mut LoadShedder) -> bool {
        shedder.observe(HealthSignal::RpcFailure)
    }

    fn heal_once(shedder: &mut LoadShedder) -> bool {
        shedder.observe(HealthSignal::DbSuccess)
    }

    // ── policy validation ────────────────────────────────────────────────────

    #[test]
    fn policy_rejects_zero_thresholds() {
        assert!(LoadShedPolicy::new(0, 5).is_err());
        assert!(LoadShedPolicy::new(3, 0).is_err());
        assert!(LoadShedPolicy::new(3, 5).is_ok());
    }

    #[test]
    fn default_thresholds_are_asymmetric_for_hysteresis() {
        let policy = LoadShedPolicy::default();
        assert_eq!(policy.degraded_cycle_threshold, 3);
        assert_eq!(policy.recovery_cycle_threshold, 5);
        assert!(
            policy.recovery_cycle_threshold > policy.degraded_cycle_threshold,
            "recovery must require more clean cycles than degradation takes failures"
        );
    }

    // ── shedding engages only after sustained degradation ───────────────────

    #[test]
    fn shedding_starts_at_threshold_not_before() {
        let mut shedder = LoadShedder::with_defaults();
        assert!(!shedder.is_shedding(), "fresh listener must not shed");

        assert!(!degrade_once(&mut shedder));
        assert!(!shedder.is_shedding(), "one degraded cycle must not shed");
        assert!(!degrade_once(&mut shedder));
        assert!(!shedder.is_shedding(), "two degraded cycles must not shed");

        let changed = degrade_once(&mut shedder);
        assert!(changed, "crossing the threshold must flip the state");
        assert!(shedder.is_shedding(), "third degraded cycle starts shedding");

        // Further failures keep shedding on without more state transitions.
        assert!(!degrade_once(&mut shedder));
        assert!(shedder.is_shedding());
    }

    #[test]
    fn rpc_and_db_failures_both_count_as_degraded_cycles() {
        let mut mixed = LoadShedder::with_defaults();
        mixed.observe(HealthSignal::RpcFailure);
        mixed.observe(HealthSignal::DbFailure);
        assert!(!mixed.is_shedding());
        mixed.observe(HealthSignal::RpcFailure);
        assert!(mixed.is_shedding(), "database degradation must also shed");

        let mut db_only = LoadShedder::with_defaults();
        for _ in 0..3 {
            db_only.observe(HealthSignal::DbFailure);
        }
        assert!(
            db_only.is_shedding(),
            "a database-only outage must trigger shedding"
        );
    }

    // ── recovery hysteresis ────────────────────────────────────────────────

    #[test]
    fn recovery_requires_sustained_health() {
        let mut shedder = LoadShedder::with_defaults();
        for _ in 0..3 {
            degrade_once(&mut shedder);
        }
        assert!(shedder.is_shedding());

        for _ in 0..4 {
            assert!(!heal_once(&mut shedder), "no state change before recovery");
            assert!(
                shedder.is_shedding(),
                "four healthy cycles are below the recovery threshold"
            );
        }

        assert!(heal_once(&mut shedder), "fifth healthy cycle lifts shedding");
        assert!(!shedder.is_shedding());
    }

    #[test]
    fn flapping_dependency_never_toggles_enrichment() {
        let mut shedder = LoadShedder::with_defaults();
        for (degraded, expected_changes) in [
            (true, false),
            (false, false),
            (true, false),
            (false, false),
        ] {
            let changed = if degraded {
                degrade_once(&mut shedder)
            } else {
                heal_once(&mut shedder)
            };
            assert!(!changed, "alternating health must not flip shedding");
            assert_eq!(
                changed, expected_changes,
                "no edge is expected while health alternates"
            );
            assert!(
                !shedder.is_shedding(),
                "flapping must not accumulate into shedding"
            );
        }
    }

    #[test]
    fn a_single_failure_after_recovery_does_not_reshed() {
        let mut shedder = LoadShedder::with_defaults();
        for _ in 0..3 {
            degrade_once(&mut shedder);
        }
        for _ in 0..5 {
            heal_once(&mut shedder);
        }
        assert!(!shedder.is_shedding());

        degrade_once(&mut shedder);
        assert!(
            !shedder.is_shedding(),
            "shedding counters reset on recovery, so one new failure is not enough"
        );
    }

    // ── work classes ────────────────────────────────────────────────────────

    #[test]
    fn projection_is_never_shed() {
        let mut shedder = LoadShedder::with_defaults();
        for _ in 0..10 {
            degrade_once(&mut shedder);
        }
        assert!(shedder.is_shedding());
        assert!(
            shedder.allows(WorkClass::Projection),
            "projection must always run, otherwise events are lost"
        );
        assert!(!shedder.allows(WorkClass::Enrichment));
        assert!(WorkClass::Projection.is_essential());
        assert!(!WorkClass::Enrichment.is_essential());
        assert!(WorkClass::Projection < WorkClass::Enrichment);
    }

    // ── enrichment planning ────────────────────────────────────────────────

    #[test]
    fn healthy_listener_plans_all_enrichment() {
        let shedder = LoadShedder::with_defaults();
        let plan = plan_post_commit_enrichment(&shedder, 2, true);
        assert_eq!(
            plan,
            EnrichmentPlan {
                broadcast_predictions: true,
                invalidate_pool_cache: true,
            }
        );
        assert!(plan.any());
        assert!(skipped_enrichment_kinds(plan, 2, true).is_empty());
    }

    #[test]
    fn shed_listener_still_projects_but_skips_enrichment() {
        let mut shedder = LoadShedder::with_defaults();
        for _ in 0..3 {
            degrade_once(&mut shedder);
        }

        let plan = plan_post_commit_enrichment(&shedder, 2, true);
        assert_eq!(
            plan,
            EnrichmentPlan {
                broadcast_predictions: false,
                invalidate_pool_cache: false,
            },
            "shedding must defer only post-commit fan-out"
        );
        assert!(!plan.any());

        let skipped = skipped_enrichment_kinds(plan, 2, true);
        assert_eq!(skipped.len(), 2);
        assert!(skipped.contains(&ENRICHMENT_KIND_WS_BROADCAST));
        assert!(skipped.contains(&ENRICHMENT_KIND_CACHE_INVALIDATE));
    }

    #[test]
    fn skipped_kinds_reflect_only_the_work_the_batch_had() {
        let mut shedder = LoadShedder::with_defaults();
        for _ in 0..3 {
            degrade_once(&mut shedder);
        }

        // Only predictions: cache invalidation is not reported as skipped.
        let predictions_only = plan_post_commit_enrichment(&shedder, 1, false);
        assert_eq!(
            skipped_enrichment_kinds(predictions_only, 1, false),
            vec![ENRICHMENT_KIND_WS_BROADCAST]
        );

        // Only a pool creation: the broadcast is not reported as skipped.
        let pool_only = plan_post_commit_enrichment(&shedder, 0, true);
        assert_eq!(
            skipped_enrichment_kinds(pool_only, 0, true),
            vec![ENRICHMENT_KIND_CACHE_INVALIDATE]
        );

        // Nothing to enrich: nothing is reported, even while shedding.
        let empty = plan_post_commit_enrichment(&shedder, 0, false);
        assert!(!empty.any());
        assert!(skipped_enrichment_kinds(empty, 0, false).is_empty());
    }
}
