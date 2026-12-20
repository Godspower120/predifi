//! Canonical identity of a chain event across provider responses (#443).
//!
//! RPC providers assign their own opaque event ids (`id`, `pagingToken`, …)
//! and may return the same ledger window in a different order or with
//! differently formatted hashes. Identity therefore must not come from those
//! fields. Instead every event is keyed by its on-chain coordinates:
//! network, ledger sequence, transaction hash, operation index within the
//! transaction, and event position within the operation. Two responses that
//! describe the same on-chain event produce the same key; two distinct events
//! never do.
//!
//! When a provider omits the transaction coordinates (older or non-conformant
//! `getEvents` shapes), the key falls back to the provider-assigned id behind
//! a `provider:` namespace. The fallback can never collide with a canonical
//! key, and callers surface it (`event_identity=fallback`) so schema drift is
//! visible rather than silent. See `docs/runbooks/worker.md#canonical-event-identity`.

/// Namespace prefix for provider-derived fallback identities.
pub const FALLBACK_KEY_PREFIX: &str = "provider";

/// Separator used between key components.
const KEY_SEPARATOR: char = ':';

/// Canonical identity of one event.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EventIdentity {
    /// Deduplication key, stable across providers, orderings, and replays.
    pub key: String,
    /// `true` when the key had to be derived from the provider-assigned id
    /// because the transaction coordinates were incomplete.
    pub is_fallback: bool,
}

/// Failure to derive any identity for an event.
///
/// Callers must never drop the event on this error — that would lose chain
/// data — they log it and process the event without a deduplication key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingIdentity;

impl std::fmt::Display for MissingIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "event has neither transaction coordinates nor a provider id"
        )
    }
}

impl std::error::Error for MissingIdentity {}

/// Normalize a transaction hash so provider formatting differences cannot
/// create distinct identities: surrounding whitespace is trimmed, a leading
/// `0x` is stripped, and the remainder is lowercased.
pub fn normalize_tx_hash(hash: &str) -> String {
    let trimmed = hash.trim();
    let without_prefix = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    without_prefix.to_ascii_lowercase()
}

/// Normalize a network name the same way, so `Testnet` and `testnet` share a
/// key space instead of double-projecting the same chain.
pub fn normalize_network(network: &str) -> String {
    network.trim().to_ascii_lowercase()
}

/// Derive the canonical identity of an event from its chain coordinates.
///
/// All coordinate parameters (`tx_hash`, `operation_index`, `event_index`)
/// must be present for a canonical key; `provider_event_id` is only used as
/// the namespaced fallback when they are not. Returns
/// [`MissingIdentity`] when neither form is possible.
#[allow(clippy::too_many_arguments)]
pub fn identity_for(
    network: &str,
    ledger: u64,
    tx_hash: Option<&str>,
    operation_index: Option<u32>,
    event_index: Option<u32>,
    provider_event_id: Option<&str>,
) -> Result<EventIdentity, MissingIdentity> {
    let network = normalize_network(network);
    match (tx_hash, operation_index, event_index) {
        (Some(tx_hash), Some(operation_index), Some(event_index)) => Ok(EventIdentity {
            key: format!(
                "{network}{KEY_SEPARATOR}{ledger}{KEY_SEPARATOR}{}{KEY_SEPARATOR}{operation_index}{KEY_SEPARATOR}{event_index}",
                normalize_tx_hash(tx_hash)
            ),
            is_fallback: false,
        }),
        _ => {
            let provider_id = provider_event_id
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or(MissingIdentity)?;
            Ok(EventIdentity {
                key: format!(
                    "{FALLBACK_KEY_PREFIX}{KEY_SEPARATOR}{network}{KEY_SEPARATOR}{ledger}{KEY_SEPARATOR}{provider_id}"
                ),
                is_fallback: true,
            })
        }
    }
}

/// Coordinates of one provider-reported event, used by the pure helpers below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventCoordinates {
    pub ledger: u64,
    pub tx_hash: Option<String>,
    pub operation_index: Option<u32>,
    pub event_index: Option<u32>,
    pub provider_event_id: Option<String>,
}

impl EventCoordinates {
    /// Derive this event's identity on `network`.
    pub fn identity(&self, network: &str) -> Result<EventIdentity, MissingIdentity> {
        identity_for(
            network,
            self.ledger,
            self.tx_hash.as_deref(),
            self.operation_index,
            self.event_index,
            self.provider_event_id.as_deref(),
        )
    }
}

/// The deduplication keys of a delivery, in a canonical (sorted) order so two
/// providers that report the same events in different orders compare equal.
pub fn canonical_key_set(
    network: &str,
    events: &[EventCoordinates],
) -> Result<Vec<String>, MissingIdentity> {
    let mut keys: Vec<String> = Vec::with_capacity(events.len());
    for event in events {
        keys.push(event.identity(network)?.key);
    }
    keys.sort();
    keys.dedup();
    Ok(keys)
}

/// Indices of the first occurrence of each distinct event identity, in input
/// order — the sub-batch a listener should project when a provider redelivers
/// events it already returned.
pub fn first_occurrence_indices(
    network: &str,
    events: &[EventCoordinates],
) -> Result<Vec<usize>, MissingIdentity> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut indices = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let identity = event.identity(network)?;
        if seen.insert(identity.key) {
            indices.push(index);
        }
    }
    Ok(indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coords(
        ledger: u64,
        tx_hash: Option<&str>,
        operation_index: Option<u32>,
        event_index: Option<u32>,
        provider_event_id: Option<&str>,
    ) -> EventCoordinates {
        EventCoordinates {
            ledger,
            tx_hash: tx_hash.map(str::to_string),
            operation_index,
            event_index,
            provider_event_id: provider_event_id.map(str::to_string),
        }
    }

    // ── key derivation ──────────────────────────────────────────────────────

    #[test]
    fn key_contains_every_chain_coordinate() {
        let identity = identity_for("testnet", 42, Some("ABC123"), Some(1), Some(3), Some("p-1"))
            .expect("canonical coordinates must yield an identity");
        assert!(!identity.is_fallback);
        assert_eq!(identity.key, "testnet:42:abc123:1:3");
    }

    #[test]
    fn tx_hash_formatting_differences_collapse_to_one_key() {
        let plain = identity_for("testnet", 7, Some("deadbeef"), Some(0), Some(0), None);
        let hex_prefixed = identity_for("testnet", 7, Some("0xdeadbeef"), Some(0), Some(0), None);
        let upper = identity_for("testnet", 7, Some("DEADBEEF"), Some(0), Some(0), None);
        let padded = identity_for("testnet", 7, Some(" 0xDEADBEEF "), Some(0), Some(0), None);

        let keys: Vec<String> = [plain, hex_prefixed, upper, padded]
            .into_iter()
            .map(|i| i.expect("identity must derive").key)
            .collect();
        assert!(
            keys.windows(2).all(|w| w[0] == w[1]),
            "hash formatting must not change identity: {keys:?}"
        );
    }

    #[test]
    fn network_names_normal_case_fold_to_one_key_space() {
        let lower = identity_for("testnet", 9, Some("tx1"), Some(0), Some(0), None);
        let mixed = identity_for(" Testnet ", 9, Some("tx1"), Some(0), Some(0), None);
        assert_eq!(
            lower.expect("identity").key,
            mixed.expect("identity").key
        );
    }

    #[test]
    fn distinct_positions_are_distinct_events() {
        let first = identity_for("testnet", 5, Some("tx1"), Some(0), Some(0), None);
        let second = identity_for("testnet", 5, Some("tx1"), Some(0), Some(1), None);
        let other_tx = identity_for("testnet", 5, Some("tx2"), Some(0), Some(0), None);
        let other_ledger = identity_for("testnet", 6, Some("tx1"), Some(0), Some(0), None);
        let other_network = identity_for("public", 5, Some("tx1"), Some(0), Some(0), None);

        let keys: Vec<String> = [first, second, other_tx, other_ledger, other_network]
            .into_iter()
            .map(|i| i.expect("identity").key)
            .collect();
        for window in keys.windows(2) {
            assert_ne!(window[0], window[1], "coordinate changes must change the key");
        }
    }

    // ── fallback behavior ───────────────────────────────────────────────────

    #[test]
    fn incomplete_coordinates_fall_back_behind_a_namespace() {
        let no_position =
            identity_for("testnet", 42, Some("tx1"), Some(0), None, Some("evt-9"));
        let no_tx = identity_for("testnet", 42, None, Some(0), Some(0), Some("evt-9"));

        for identity in [no_position, no_tx] {
            let identity = identity.expect("fallback must derive from the provider id");
            assert!(identity.is_fallback);
            assert!(
                identity.key.starts_with("provider:testnet:42:"),
                "fallback key must be namespaced and ledger-qualified: {}",
                identity.key
            );
            assert!(identity.key.ends_with("evt-9"));
        }
    }

    #[test]
    fn fallback_keys_never_collide_with_canonical_keys() {
        // A provider id literally equal to a canonical-looking string must
        // still land behind the `provider:` namespace.
        let fallback = identity_for("testnet", 42, None, None, None, Some("testnet:42:tx:0:0"))
            .expect("fallback identity");
        assert!(fallback.is_fallback);
        assert!(fallback.key.starts_with("provider:"));

        let canonical = identity_for("testnet", 42, Some("tx"), Some(0), Some(0), None)
            .expect("canonical identity");
        assert_ne!(fallback.key, canonical.key);
    }

    #[test]
    fn duplicate_delivery_with_different_provider_ids_deduplicates() {
        // Same chain coordinates, provider reassigned a new opaque id on
        // redelivery: both must resolve to one identity.
        let first = coords(100, Some("txA"), Some(2), Some(0), Some("provider-id-1"));
        let second = coords(100, Some("txA"), Some(2), Some(0), Some("provider-id-2"));

        let first_key = first.identity("testnet").expect("identity").key;
        let second_key = second.identity("testnet").expect("identity").key;
        assert_eq!(first_key, second_key);
    }

    #[test]
    fn missing_everything_is_an_error_not_a_guess() {
        let error = identity_for("testnet", 42, None, None, None, None);
        assert_eq!(error, Err(MissingIdentity));

        // An empty provider id is as good as no provider id.
        let empty_id = identity_for("testnet", 42, Some("tx"), Some(0), None, Some("   "));
        assert_eq!(empty_id, Err(MissingIdentity));
    }

    // ── provider ordering differences ──────────────────────────────────────

    fn batch_a() -> Vec<EventCoordinates> {
        vec![
            coords(10, Some("txA"), Some(0), Some(0), Some("a")),
            coords(11, Some("txB"), Some(1), Some(0), Some("b")),
            coords(11, Some("txB"), Some(1), Some(1), Some("c")),
        ]
    }

    fn batch_a_reordered_with_new_provider_ids() -> Vec<EventCoordinates> {
        vec![
            coords(11, Some("txB"), Some(1), Some(1), Some("z")),
            coords(10, Some("txA"), Some(0), Some(0), Some("y")),
            coords(11, Some("txB"), Some(1), Some(0), Some("x")),
        ]
    }

    #[test]
    fn reordered_provider_response_yields_the_same_key_set() {
        let left = canonical_key_set("testnet", &batch_a()).expect("keys");
        let right =
            canonical_key_set("testnet", &batch_a_reordered_with_new_provider_ids())
                .expect("keys");
        assert_eq!(left, right);
        assert_eq!(left.len(), 3, "each distinct event must appear once");
    }

    #[test]
    fn duplicated_delivery_keeps_one_projection_per_event() {
        let mut delivery = batch_a();
        delivery.extend(batch_a());

        let indices =
            first_occurrence_indices("testnet", &delivery).expect("indices");
        assert_eq!(indices, vec![0, 1, 2], "redelivered events project once");

        let keys = canonical_key_set("testnet", &delivery).expect("keys");
        assert_eq!(keys.len(), 3);
    }

    #[test]
    fn first_occurrence_indices_preserve_ledger_order() {
        // Reordered input still yields indices pointing at the earliest
        // delivery in that input, so projection order follows the batch the
        // provider actually returned.
        let indices = first_occurrence_indices(
            "testnet",
            &batch_a_reordered_with_new_provider_ids(),
        )
        .expect("indices");
        assert_eq!(indices, vec![0, 1, 2]);
    }
}
