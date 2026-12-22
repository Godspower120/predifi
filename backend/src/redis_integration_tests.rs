//! Integration tests for Redis cache expiration using testcontainers-rs.
//!
//! Each test spins up a throwaway Redis container, creates a [`RedisCache`]
//! connected to it, and verifies that cached items actually expire after the
//! configured TTL.
//!
//! # Resource lifecycle
//!
//! `setup()` returns both the [`RedisCache`] **and** the container handle.
//! Tests must bind the container to a named variable (not `_`) so that it
//! stays alive for the entire test body.  At the end of each test the
//! container is dropped, which stops the Docker container and releases the
//! ephemeral port.
//!
//! # Corrupted / partial cache state
//!
//! The `corrupted_*` tests inject truncated, malformed, and version-mismatched
//! payloads directly into Redis (bypassing [`RedisCache::set`]) and verify that
//! the cache treats them as misses, that callers fall back to the
//! authoritative source or observe explicit unavailability, and that no
//! authorization state is ever derived from cached data.
//!
//! # Reproducible validation
//!
//! ```text
//! # From the repository root (requires a running Docker daemon):
//! cargo test --manifest-path backend/Cargo.toml --lib redis_integration_tests -- --ignored --nocapture
//!
//! # Only the corrupted-state tests:
//! cargo test --manifest-path backend/Cargo.toml --lib corrupted_ -- --ignored --nocapture
//! ```
=======

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use testcontainers::runners::AsyncRunner;
    use testcontainers_modules::redis::Redis;

    use crate::redis_cache::RedisCache;

    /// Boot a Redis container and return a [`RedisCache`] connected to it
    /// together with the container handle.
    ///
    /// # Important
    ///
    /// The caller **must** keep the returned `ContainerAsync` bound to a named
    /// variable for the full duration of the test.  Binding it to `_` would
    /// drop it immediately, stopping the container before any queries run.
    async fn setup() -> (RedisCache, testcontainers::ContainerAsync<Redis>) {
        let container = Redis::default().start().await.expect("redis container");
        let port = container
            .get_host_port_ipv4(6379)
            .await
            .expect("redis port");
        let url = format!("redis://127.0.0.1:{port}");

        let cache = RedisCache::new(&url).await;

        // Wait briefly for the connection to be fully established.
        tokio::time::sleep(Duration::from_millis(200)).await;

        (cache, container)
    }

    /// A value stored with a 1-second TTL should be retrievable immediately
    /// but become inaccessible after the TTL has elapsed.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn cached_item_expires_after_short_ttl() {
        let (cache, container) = setup().await;

        assert!(cache.is_available(), "Redis should be available");

        // Set a value with a 2-second TTL
        cache.set("test_expire_key", &"hello-world", 2).await;

        // Immediately retrievable
        let result: Option<String> = cache.get("test_expire_key").await;
        assert_eq!(
            result.as_deref(),
            Some("hello-world"),
            "cached value should be retrievable immediately after set"
        );

        // Wait for the TTL to expire (2 sec + small buffer)
        tokio::time::sleep(Duration::from_secs(3)).await;

        // Should now be gone
        let result: Option<String> = cache.get("test_expire_key").await;
        assert!(
            result.is_none(),
            "cached value should have expired after TTL elapsed"
        );

        drop(container);
    }

    /// Multiple cached items with different TTLs should expire independently.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn items_with_different_ttls_expire_independently() {
        let (cache, container) = setup().await;

        assert!(cache.is_available(), "Redis should be available");

        // Set two keys with different TTLs: 1 second and 5 seconds
        cache.set("expire_short", &"short-lived", 1).await;
        cache.set("expire_long", &"long-lived", 5).await;

        // Both retrievable immediately
        let short: Option<String> = cache.get("expire_short").await;
        let long: Option<String> = cache.get("expire_long").await;
        assert_eq!(short.as_deref(), Some("short-lived"));
        assert_eq!(long.as_deref(), Some("long-lived"));

        // Wait for the short TTL to expire
        tokio::time::sleep(Duration::from_secs(2)).await;

        // Short-lived key should be gone, long-lived key should persist
        let short: Option<String> = cache.get("expire_short").await;
        let long: Option<String> = cache.get("expire_long").await;
        assert!(
            short.is_none(),
            "short-lived key should have expired after 1s TTL elapsed"
        );
        assert_eq!(
            long.as_deref(),
            Some("long-lived"),
            "long-lived key should still be present before its TTL expires"
        );

        // Now wait for the long TTL to expire too
        tokio::time::sleep(Duration::from_secs(4)).await;

        let long: Option<String> = cache.get("expire_long").await;
        assert!(
            long.is_none(),
            "long-lived key should also have expired after its TTL elapsed"
        );

        drop(container);
    }

    /// A zero TTL should cause the item to expire immediately.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn zero_ttl_expires_immediately() {
        let (cache, container) = setup().await;

        assert!(cache.is_available(), "Redis should be available");

        // Setting with TTL = 0 (Redis SETEX treats 0 TTL as immediate expiry)
        cache.set("test_zero_ttl", &"gone-soon", 0).await;

        // Give Redis a moment to process
        tokio::time::sleep(Duration::from_millis(100)).await;

        let result: Option<String> = cache.get("test_zero_ttl").await;
        assert!(
            result.is_none(),
            "value set with TTL=0 should not be retrievable"
        );

        drop(container);
    }

    /// Verifies that a value can be retrieved immediately after being cached
    /// and does NOT prematurely expire before its TTL.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn cached_item_persists_within_ttl_window() {
        let (cache, container) = setup().await;

        assert!(cache.is_available(), "Redis should be available");

        cache.set("test_persist_key", &"still-here", 10).await;

        // Immediately retrievable
        let result: Option<String> = cache.get("test_persist_key").await;
        assert_eq!(result.as_deref(), Some("still-here"));

        // Should still be retrievable after a few seconds (well within 10s TTL)
        tokio::time::sleep(Duration::from_secs(3)).await;

        let result: Option<String> = cache.get("test_persist_key").await;
        assert_eq!(
            result.as_deref(),
            Some("still-here"),
            "value should persist within its TTL window"
        );

        drop(container);
    }

    /// Verify that complex serializable types (not just strings) are properly
    /// cached and expire correctly.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn complex_types_expire_correctly() {
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Serialize, Deserialize, PartialEq)]
        struct MarketData {
            pool_id: i64,
            price: f64,
            volume: i64,
        }

        let (cache, container) = setup().await;

        assert!(cache.is_available(), "Redis should be available");

        let data = MarketData {
            pool_id: 42,
            price: 1.5,
            volume: 100_000,
        };

        cache.set("test_complex_key", &data, 2).await;

        // Immediately retrievable
        let result: Option<MarketData> = cache.get("test_complex_key").await;
        assert_eq!(result.as_ref(), Some(&data));

        // Wait for TTL to expire
        tokio::time::sleep(Duration::from_secs(3)).await;

        let result: Option<MarketData> = cache.get("test_complex_key").await;
        assert!(
            result.is_none(),
            "complex type should also expire after TTL elapsed"
        );

        drop(container);
    }

    /// Two independent `RedisCache` handles model two API replicas sharing one
    /// Redis. Twenty concurrent requests spread across both replicas must be
    /// counted once: exactly five are allowed, fifteen are denied. After the
    /// window resets, the next request starts a fresh count.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn distributed_rate_limit_is_shared_across_replicas_and_resets() {
        use crate::rate_limit::{rate_limit_key, RateLimitTier};

        let (cache, container) = setup().await;
        let replica_a = cache.clone();
        let replica_b = cache.clone();
        let key = rate_limit_key(RateLimitTier::Read, "203.0.113.9");
        let limit = 5u32;

        let mut tasks = Vec::new();
        for i in 0..20 {
            let replica = if i % 2 == 0 {
                replica_a.clone()
            } else {
                replica_b.clone()
            };
            let key = key.clone();
            tasks.push(tokio::spawn(async move {
                replica.rate_limit_consume(&key, 1).await
            }));
        }

        let mut allowed = 0;
        let mut denied = 0;
        for task in tasks {
            let decision = task.await.expect("task").expect("redis decision");
            if decision.count <= limit {
                allowed += 1;
            } else {
                denied += 1;
            }
        }

        assert_eq!(allowed, limit as usize, "shared limit must be exact");
        assert_eq!(denied, 20 - limit as usize);

        tokio::time::sleep(Duration::from_millis(1_200)).await;
        let after_reset = cache
            .rate_limit_consume(&key, 1)
            .await
            .expect("redis decision after reset");
        assert_eq!(after_reset.count, 1, "window must reset after its TTL");
        assert!(
            after_reset.reset_after_secs <= 1,
            "reset should be at most the window length, got {}",
            after_reset.reset_after_secs
        );

        drop(container);
    }

    #[tokio::test]
    async fn rate_limit_returns_none_when_redis_is_unavailable() {
        use crate::rate_limit::{rate_limit_key, RateLimitTier};

        let cache = RedisCache::disabled();
        let key = rate_limit_key(RateLimitTier::Write, "indexer");
        assert!(cache.rate_limit_consume(&key, 60).await.is_none());
    }

    /// Write a raw payload straight into Redis, bypassing `RedisCache::set`,
    /// so tests can simulate a truncated, malformed, or version-mismatched
    /// cache entry left behind by an older deployment or a partial write.
    async fn inject_raw(cache: &RedisCache, key: &str, payload: &str) {
        let mut conn = cache
            .connection()
            .expect("redis connection for raw injection");
        redis::cmd("SET")
            .arg(key)
            .arg(payload)
            .query_async::<()>(&mut conn)
            .await
            .expect("raw SET should succeed");
    }

    /// A truncated JSON payload must be treated as a cache miss rather than
    /// surfacing a deserialization error to the caller.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn corrupted_truncated_payload_is_a_cache_miss() {
        let (cache, container) = setup().await;
        assert!(cache.is_available(), "Redis should be available");

        // Truncated mid-object, as if a writer died halfway through a SET.
        inject_raw(&cache, "corrupt_truncated", "{\"pool_id\":42,\"price\":1.").await;

        let result: Option<String> = cache.get("corrupt_truncated").await;
        assert!(
            result.is_none(),
            "truncated payload must be reported as a miss, not an error"
        );

        // The key must not be resurrected by the failed read.
        let again: Option<String> = cache.get("corrupt_truncated").await;
        assert!(again.is_none(), "corrupted entry must stay a miss");

        drop(container);
    }

    /// A payload that is not JSON at all (e.g. a stray string written by a
    /// misconfigured client) must also be treated as a miss.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn corrupted_malformed_payload_is_a_cache_miss() {
        let (cache, container) = setup().await;
        assert!(cache.is_available(), "Redis should be available");

        inject_raw(&cache, "corrupt_malformed", "not-json-at-all").await;

        let result: Option<String> = cache.get("corrupt_malformed").await;
        assert!(
            result.is_none(),
            "malformed payload must be reported as a miss"
        );

        drop(container);
    }

    /// A payload written by an incompatible schema version must not be
    /// deserialized into the current type; it must be treated as a miss so the
    /// caller falls back to the authoritative source.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn corrupted_version_mismatched_payload_falls_back_to_authoritative() {
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Serialize, Deserialize, PartialEq)]
        struct PoolSnapshot {
            pool_id: i64,
            price: f64,
        }

        let (cache, container) = setup().await;
        assert!(cache.is_available(), "Redis should be available");

        // Old schema: `price` was a string and `pool_id` was renamed.
        inject_raw(
            &cache,
            "corrupt_version",
            "{\"id\":\"42\",\"price\":\"1.5\",\"schema_version\":0}",
        )
        .await;

        let cached: Option<PoolSnapshot> = cache.get("corrupt_version").await;
        assert!(
            cached.is_none(),
            "version-mismatched payload must be a miss, not a partial decode"
        );

        // Authoritative fallback: the caller recomputes and re-populates.
        let authoritative = PoolSnapshot {
            pool_id: 42,
            price: 1.5,
        };
        cache.set("corrupt_version", &authoritative, 30).await;

        let cached: Option<PoolSnapshot> = cache.get("corrupt_version").await;
        assert_eq!(
            cached.as_ref(),
            Some(&authoritative),
            "after fallback the fresh authoritative value must be cached"
        );

        drop(container);
    }

    /// Corrupted rate-limit counters must never be interpreted as an
    /// authorization decision.  A non-numeric counter is treated as absent, so
    /// the next request starts a fresh window instead of being allowed or
    /// denied based on garbage.
    #[tokio::test]
    #[ignore = "Requires Docker container for Redis"]
    async fn corrupted_rate_limit_counter_never_grants_authorization() {
        use crate::rate_limit::{rate_limit_key, RateLimitTier};

        let (cache, container) = setup().await;
        assert!(cache.is_available(), "Redis should be available");

        let key = rate_limit_key(RateLimitTier::Write, "203.0.113.7");
        inject_raw(&cache, &key, "garbage-counter").await;

        let decision = cache
            .rate_limit_consume(&key, 1)
            .await
            .expect("redis decision should still be produced");

        assert_eq!(
            decision.count, 1,
            "corrupted counter must reset to a fresh window, not be trusted"
        );
        assert!(
            decision.reset_after_secs <= 60,
            "reset window must be bounded, got {}",
            decision.reset_after_secs
        );

        drop(container);
    }

    /// When Redis is unreachable, reads must report explicit unavailability
    /// (a miss) rather than fabricating a cached value.
    #[tokio::test]
    async fn corrupted_state_reports_explicit_unavailability_when_disabled() {
        let cache = RedisCache::disabled();
        assert!(!cache.is_available(), "disabled cache is unavailable");

        let result: Option<String> = cache.get("any_key").await;
        assert!(
            result.is_none(),
            "unavailable cache must report a miss, never a value"
        );
    }
}
