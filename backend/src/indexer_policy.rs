//! Indexer safety policies.
//!
//! #434: explicit finality policy for when chain events become projectable.
//! #442: continuity checks for safe Soroban RPC provider switching.

/// Finality state for an observed ledger/event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalityState {
    /// Observed but still inside the confirmation window; do not project yet.
    Pending,
    /// Outside the confirmation window; safe to project as indexed state.
    Safe,
}

/// Explicit finality policy.
///
/// `confirmation_lag_ledgers` is the number of ledgers the indexer keeps
/// behind the reported network head before treating an event ledger as safe.
/// `0` is allowed for local development only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalityPolicy {
    pub confirmation_lag_ledgers: u64,
}

impl Default for FinalityPolicy {
    fn default() -> Self {
        Self {
            confirmation_lag_ledgers: 1,
        }
    }
}

impl FinalityPolicy {
    pub fn from_env() -> Self {
        let confirmation_lag_ledgers = std::env::var("PREDIFI_INDEXER_FINALITY_LAG_LEDGERS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(1);
        Self {
            confirmation_lag_ledgers,
        }
    }

    /// Evaluate a single event/ledger against the network head.
    pub fn evaluate(&self, event_ledger: u64, network_head_ledger: u64) -> FinalityState {
        if event_ledger <= self.safe_commit_ledger(network_head_ledger) {
            FinalityState::Safe
        } else {
            FinalityState::Pending
        }
    }

    /// Highest ledger that may be durably projected right now.
    pub fn safe_commit_ledger(&self, network_head_ledger: u64) -> u64 {
        network_head_ledger.saturating_sub(self.confirmation_lag_ledgers)
    }
}

/// Provider-switch continuity plan (#442).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSwitchPlan {
    pub from_provider: String,
    pub to_provider: String,
    pub last_indexed_ledger: u64,
    pub candidate_next_ledger: u64,
    pub candidate_head_ledger: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderSwitchError {
    SameProvider,
    LedgerGap,
    LedgerRegression,
    HeadBehindCheckpoint,
}

impl std::fmt::Display for ProviderSwitchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let msg = match self {
            Self::SameProvider => "candidate provider is the same as active provider",
            Self::LedgerGap => "candidate provider would skip ledgers",
            Self::LedgerRegression => "candidate provider would replay before checkpoint",
            Self::HeadBehindCheckpoint => "candidate provider head is behind durable checkpoint",
        };
        write!(f, "{msg}")
    }
}

impl ProviderSwitchPlan {
    /// Accept only contiguous forward progress from the durable checkpoint.
    pub fn validate(&self) -> Result<(), ProviderSwitchError> {
        if self.from_provider == self.to_provider {
            return Err(ProviderSwitchError::SameProvider);
        }
        if self.candidate_head_ledger < self.last_indexed_ledger {
            return Err(ProviderSwitchError::HeadBehindCheckpoint);
        }
        let expected = self.last_indexed_ledger.saturating_add(1);
        if self.candidate_next_ledger < expected {
            return Err(ProviderSwitchError::LedgerRegression);
        }
        if self.candidate_next_ledger > expected {
            return Err(ProviderSwitchError::LedgerGap);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finality_policy_defers_ledgers_inside_confirmation_window() {
        let policy = FinalityPolicy {
            confirmation_lag_ledgers: 2,
        };
        assert_eq!(policy.evaluate(101, 101), FinalityState::Pending);
        assert_eq!(policy.evaluate(100, 101), FinalityState::Pending);
        assert_eq!(policy.evaluate(99, 101), FinalityState::Safe);
        assert_eq!(policy.safe_commit_ledger(101), 99);
    }

    #[test]
    fn finality_policy_zero_lag_is_explicit() {
        let policy = FinalityPolicy {
            confirmation_lag_ledgers: 0,
        };
        assert_eq!(policy.evaluate(10, 10), FinalityState::Safe);
        assert_eq!(policy.safe_commit_ledger(10), 10);
    }

    #[test]
    fn provider_switch_requires_contiguous_checkpoint_progress() {
        let plan = ProviderSwitchPlan {
            from_provider: "rpc-a".into(),
            to_provider: "rpc-b".into(),
            last_indexed_ledger: 100,
            candidate_next_ledger: 101,
            candidate_head_ledger: 150,
        };
        assert!(plan.validate().is_ok());

        let mut gap = plan.clone();
        gap.candidate_next_ledger = 103;
        assert_eq!(gap.validate(), Err(ProviderSwitchError::LedgerGap));

        let mut regression = plan.clone();
        regression.candidate_next_ledger = 100;
        assert_eq!(regression.validate(), Err(ProviderSwitchError::LedgerRegression));

        let mut stale = plan.clone();
        stale.candidate_head_ledger = 99;
        assert_eq!(stale.validate(), Err(ProviderSwitchError::HeadBehindCheckpoint));

        let mut same = plan;
        same.to_provider = "rpc-a".into();
        assert_eq!(same.validate(), Err(ProviderSwitchError::SameProvider));
    }
}
