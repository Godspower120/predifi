use redis::{aio::ConnectionManager, AsyncCommands, RedisError};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Default TTL fallback bound for cached market views.
///
/// Even if an invalidation is missed (e.g. a worker crash between the DB
/// commit and the cache delete), no cached market view will persist beyond
/// this bound. Keep this in sync with the documented cache contract.
pub const MARKET_VIEW_TTL: Duration = Duration::from_secs(300);

/// Indexed events that can mutate market views and therefore require cache
/// invalidation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IndexedMarketEvent {
    PredictionCreated { market_id: String },
    MarketResolved { market_id: String },
    MarketCancelled { market_id: String },
    MarketMetadataUpdated { market_id: String },
}

impl IndexedMarketEvent {
    pub fn market_id(&self) -> &str {
        match self {
            IndexedMarketEvent::PredictionCreated { market_id }
            | IndexedMarketEvent::MarketResolved { market_id }
            | IndexedMarketEvent::MarketCancelled { market_id }
            | IndexedMarketEvent::MarketMetadataUpdated { market_id } => market_id,
        }
    }

    /// Map an indexed event to the exact set of cache keys it invalidates.
    ///
    /// - `PredictionCreated`: market detail (aggregates change) + list views
    ///   (volume / participant counts change).
    /// - `MarketResolved` / `MarketCancelled`: market detail + list views
    ///   (status changes affect both).
    /// - `MarketMetadataUpdated`: market detail + list views (title/tags/etc.
    ///   are surfaced in both).
    pub fn affected_keys(&self) -> Vec<String> {
        let market_id = self.market_id();
        vec![
            market_detail_key(market_id),
            market_list_key(),
        ]
    }
}

pub fn market_detail_key(market_id: &str) -> String {
    format!("market:detail:{market_id}")
}

pub fn market_list_key() -> String {
    "market:list".to_string()
}

#[derive(Clone)]
pub struct Cache {
    conn: ConnectionManager,
}

impl Cache {
    pub fn new(conn: ConnectionManager) -> Self {
        Self { conn }
    }

    /// Invalidate all cache keys affected by an indexed market event.
    ///
    /// Idempotent: deleting keys that are already absent is a no-op, so
    /// duplicate or replayed events are safe and produce no errors.
    pub async fn invalidate_for_event(
        &self,
        event: &IndexedMarketEvent,
    ) -> Result<(), RedisError> {
        let keys = event.affected_keys();
        if keys.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.clone();
        let _: () = conn.del(keys).await?;
        Ok(())
    }

    /// Store a market detail view with the TTL fallback bound applied.
    pub async fn set_market_detail(
        &self,
        market_id: &str,
        value: &str,
    ) -> Result<(), RedisError> {
        let mut conn = self.conn.clone();
        let _: () = conn
            .set_ex(
                market_detail_key(market_id),
                value,
                MARKET_VIEW_TTL.as_secs(),
            )
            .await?;
        Ok(())
    }

    /// Store the market list view with the TTL fallback bound applied.
    pub async fn set_market_list(&self, value: &str) -> Result<(), RedisError> {
        let mut conn = self.conn.clone();
        let _: () = conn
            .set_ex(market_list_key(), value, MARKET_VIEW_TTL.as_secs())
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cached market view is untrusted input: it may be truncated, written
    /// by an older schema version, or otherwise corrupted. Decoding must fail
    /// closed so callers fall back to the authoritative store instead of
    /// serving partial data.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct CachedMarketView {
        version: u32,
        market_id: String,
        title: String,
    }

    const CURRENT_VIEW_VERSION: u32 = 2;

    fn decode_market_view(raw: &str) -> Option<CachedMarketView> {
        let view: CachedMarketView = serde_json::from_str(raw).ok()?;
        if view.version != CURRENT_VIEW_VERSION {
            return None;
        }
        if view.market_id.is_empty() || view.title.is_empty() {
            return None;
        }
        Some(view)
    }

    fn encode_market_view(view: &CachedMarketView) -> String {
        serde_json::to_string(view).expect("market view serializes")
    }

    #[test]
    fn valid_market_view_round_trips() {
        let view = CachedMarketView {
            version: CURRENT_VIEW_VERSION,
            market_id: "mkt-1".to_string(),
            title: "Will it rain?".to_string(),
        };
        let raw = encode_market_view(&view);
        assert_eq!(decode_market_view(&raw), Some(view));
    }

    #[test]
    fn truncated_market_view_falls_back_to_authoritative_read() {
        let view = CachedMarketView {
            version: CURRENT_VIEW_VERSION,
            market_id: "mkt-1".to_string(),
            title: "Will it rain?".to_string(),
        };
        let raw = encode_market_view(&view);
        for cut in 1..raw.len() {
            assert_eq!(
                decode_market_view(&raw[..cut]),
                None,
                "truncated payload of length {cut} must not decode"
            );
        }
    }

    #[test]
    fn empty_and_garbage_payloads_fall_back() {
        for raw in ["", " ", "null", "{}", "[]", "not-json", "\u{0}\u{1}"] {
            assert_eq!(decode_market_view(raw), None, "payload {raw:?} must not decode");
        }
    }

    #[test]
    fn version_mismatched_market_view_falls_back() {
        for version in [0u32, 1, CURRENT_VIEW_VERSION + 1, u32::MAX] {
            let view = CachedMarketView {
                version,
                market_id: "mkt-1".to_string(),
                title: "Will it rain?".to_string(),
            };
            let raw = encode_market_view(&view);
            assert_eq!(
                decode_market_view(&raw),
                None,
                "version {version} must be rejected"
            );
        }
    }

    #[test]
    fn partial_market_view_with_missing_fields_falls_back() {
        let missing_title = r#"{"version":2,"market_id":"mkt-1"}"#;
        let missing_id = r#"{"version":2,"title":"Will it rain?"}"#;
        let empty_title = r#"{"version":2,"market_id":"mkt-1","title":""}"#;
        let empty_id = r#"{"version":2,"market_id":"","title":"Will it rain?"}"#;
        for raw in [missing_title, missing_id, empty_title, empty_id] {
            assert_eq!(decode_market_view(raw), None, "payload {raw} must not decode");
        }
    }

    /// Cached market views carry no authorization material: even a payload
    /// that smuggles extra fields cannot influence an authorization decision,
    /// because decoding ignores unknown fields and exposes no permission data.
    #[test]
    fn cached_market_view_cannot_carry_authorization_state() {
        let raw = r#"{"version":2,"market_id":"mkt-1","title":"Will it rain?","is_admin":true,"role":"admin","owner":"attacker"}"#;
        let view = decode_market_view(raw).expect("known fields still decode");
        assert_eq!(view.market_id, "mkt-1");
        assert_eq!(view.title, "Will it rain?");
        let reencoded = encode_market_view(&view);
        assert!(!reencoded.contains("is_admin"));
        assert!(!reencoded.contains("role"));
        assert!(!reencoded.contains("owner"));
    }

    #[test]
    fn affected_keys_cover_detail_and_list_views() {
        let events = [
            IndexedMarketEvent::PredictionCreated {
                market_id: "mkt-1".to_string(),
            },
            IndexedMarketEvent::MarketResolved {
                market_id: "mkt-1".to_string(),
            },
            IndexedMarketEvent::MarketCancelled {
                market_id: "mkt-1".to_string(),
            },
            IndexedMarketEvent::MarketMetadataUpdated {
                market_id: "mkt-1".to_string(),
            },
        ];
        for event in events {
            let keys = event.affected_keys();
            assert!(keys.contains(&market_detail_key("mkt-1")));
            assert!(keys.contains(&market_list_key()));
        }
    }
}
