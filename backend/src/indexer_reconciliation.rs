//! Projection reconciliation dashboard surface.
//! #441: provides a snapshot of chain vs. DB state for operator observability.

use std::fmt;

/// A sampled mismatch between the chain-rpc state and the indexed DB state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationMismatch {
    pub pool_id: i64,
    pub field: &'static str,
    pub chain_value: String,
    pub db_value: String,
}

/// Dashboard snapshot exported for /metrics, /readyz extensions, or admin UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationDashboard {
    /// Indexer provider (RPC URL / network name).
    pub provider: String,
    /// Head ledger reported by the most recent RPC poll.
    pub source_ledger_head: u64,
    /// Last ledger durably projected by the indexer.
    pub last_indexed_ledger: u64,
    /// Ledger the indexer last committed as durable checkpoint.
    pub checkpoint_ledger: u64,
    /// Ledger projection freshness gauges (ledgers / sec over sample window).
    pub throughput_ledgers_per_sec: f64,
    /// Events projection freshness gauges (events / sec over sample window).
    pub throughput_events_per_sec: f64,
    /// Count of decode/validation errors encountered (correlates with
    /// indexer_decode_error_total).
    pub decode_error_count: u64,
    /// Count of DB write errors encountered.
    pub db_error_count: u64,
    /// Count of RPC errors encountered.
    pub rpc_error_count: u64,
    /// Sampled mismatches between chain-projected and DB-stored state.
    pub sampled_mismatches: Vec<ReconciliationMismatch>,
    /// Identifier of the operator / service responsible for this snapshot.
    pub owner: &'static str,
    /// Path to the runbook describing operator actions for this component.
    pub runbook: &'static str,
}

impl fmt::Display for ReconciliationMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pool {} field {}: chain={} db={}",
            self.pool_id, self.field, self.chain_value, self.db_value
        )
    }
}

impl ReconciliationDashboard {
    /// Current ledger lag between head and projected.
    pub fn ledger_lag(&self) -> u64 {
        self.source_ledger_head.saturating_sub(self.last_indexed_ledger)
    }

    /// Current checkpoint lag between projected and checkpoint.
    pub fn checkpoint_lag(&self) -> u64 {
        self.last_indexed_ledger.saturating_sub(self.checkpoint_ledger)
    }

    /// Evaluate against thresholds and return a status summary.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate(
        &self,
        max_ledger_lag: u64,
        min_ledgers_per_sec: f64,
        max_mismatches: usize,
        max_decode_errors: u64,
    ) -> ReconciliationStatus {
        let mut breaches: Vec<&'static str> = Vec::new();
        if self.ledger_lag() > max_ledger_lag {
            breaches.push("ledger_lag_exceeded");
        }
        if self.last_indexed_ledger > 0
            && self.throughput_ledgers_per_sec < min_ledgers_per_sec
        {
            breaches.push("throughput_below_minimum");
        }
        if self.sampled_mismatches.len() > max_mismatches {
            breaches.push("sampled_mismatches_exceeded");
        }
        if self.decode_error_count > max_decode_errors {
            breaches.push("decode_errors_exceeded");
        }
        ReconciliationStatus { healthy: breaches.is_empty(), breaches }
    }
}

/// Health status returned by [`ReconciliationDashboard::evaluate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationStatus {
    pub healthy: bool,
    /// Human-readable breach reasons, for operator alerting.
    pub breaches: Vec<&'static str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dash() -> ReconciliationDashboard {
        ReconciliationDashboard {
            provider: "rpc-a".into(),
            source_ledger_head: 200,
            last_indexed_ledger: 195,
            checkpoint_ledger: 195,
            throughput_ledgers_per_sec: 2.5,
            throughput_events_per_sec: 10.0,
            decode_error_count: 0,
            db_error_count: 0,
            rpc_error_count: 0,
            sampled_mismatches: vec![],
            owner: "backend-oncall",
            runbook: "docs/runbooks/indexer-reconciliation.md",
        }
    }

    #[test]
    fn dashboard_reports_lag_and_health() {
        let d = dash();
        assert_eq!(d.ledger_lag(), 5);
        assert_eq!(d.checkpoint_lag(), 0);
        let status = d.evaluate(10, 1.0, 0, 0);
        assert!(status.healthy);
        assert!(status.breaches.is_empty());
    }

    #[test]
    fn dashboard_flags_breaches() {
        let mut d = dash();
        d.throughput_ledgers_per_sec = 0.1;
        d.decode_error_count = 3;
        d.sampled_mismatches.push(ReconciliationMismatch {
            pool_id: 7,
            field: "total_stake",
            chain_value: "100".into(),
            db_value: "90".into(),
        });
        let status = d.evaluate(10, 1.0, 0, 0);
        assert!(!status.healthy);
        assert!(status.breaches.contains(&"throughput_below_minimum"));
        assert!(status.breaches.contains(&"sampled_mismatches_exceeded"));
        assert!(status.breaches.contains(&"decode_errors_exceeded"));
    }
}
