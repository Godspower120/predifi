//! Indexer operator helpers.
//! #440: quarantine malformed chain events without blocking projection progress.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

/// Record of a malformed event that was quarantined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedEvent {
    pub provider: String,
    pub ledger: u64,
    pub event_id: String,
    pub reason: String,
    pub payload: String,
}

/// Process-wide quarantine store. Thread-safe via Mutex; persisted records
/// are written via a DB migration (#440 operator action) but this store
/// gives in-process durability and stats without requiring a DB schema change.
fn quarantine_store() -> &'static Mutex<BTreeMap<String, QuarantinedEvent>> {
    static STORE: OnceLock<Mutex<BTreeMap<String, QuarantinedEvent>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Quarantine a malformed chain event.
///
/// The caller is responsible for checking health and continuing projection;
/// this function records the event for operator retrieval/replay but does not
/// stop the indexer batch.
pub fn quarantine_event(event: QuarantinedEvent) {
    let mut store = quarantine_store().lock().expect("quarantine lock");
    store.insert(event.event_id.clone(), event);
}

/// List all quarantined events for operator retrieval / replay.
pub fn list_quarantined_events() -> Vec<QuarantinedEvent> {
    let store = quarantine_store().lock().expect("quarantine lock");
    store.values().cloned().collect()
}

/// Count of currently quarantined events.
pub fn quarantine_event_count() -> usize {
    let store = quarantine_store().lock().expect("quarantine lock");
    store.len()
}

/// Remove a quarantined event after operator repair/replay.
pub fn resolve_quarantined_event(event_id: &str) -> Option<QuarantinedEvent> {
    let mut store = quarantine_store().lock().expect("quarantine lock");
    store.remove(event_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarantine_records_and_resolves() {
        let id = format!("evt-{:?}", std::process::id());
        quarantine_event(QuarantinedEvent {
            provider: "rpc-a".into(),
            ledger: 42,
            event_id: id.clone(),
            reason: "decode error: missing outcome_id".into(),
            payload: "{}".into(),
        });
        assert!(quarantine_event_count() >= 1);
        let removed = resolve_quarantined_event(&id);
        assert!(removed.is_some());
        assert!(resolve_quarantined_event(&id).is_none());
    }
}
