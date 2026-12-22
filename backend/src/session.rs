//! Hardened session management for authenticated users.
//!
//! Features:
//! - Session fixation prevention (rotate session id on authenticate)
//! - Idle timeout enforcement
//! - Concurrent session limits per user
//! - Session invalidation on password/key changes
//! - Session activity logging for audit trails

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::async_trait;
use axum::extract::FromRequestParts;
use axum::http::{request::Parts, StatusCode};
use http::header::AUTHORIZATION;
use serde::{Deserialize, Serialize};

/// Default idle timeout (30 minutes).
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 30 * 60;
/// Default maximum concurrent sessions per user.
pub const DEFAULT_MAX_SESSIONS_PER_USER: usize = 5;
/// Cap on retained activity log entries.
const ACTIVITY_LOG_CAPACITY: usize = 2_000;
/// Domain separator bound into every signed-message envelope.
pub const SIGNED_MESSAGE_DOMAIN: &str = "stellar-route-auth-v1";
/// Default lifetime of a signed-message envelope.
pub const DEFAULT_SIGNED_MESSAGE_TTL_SECS: u64 = 5 * 60;
/// Cap on retained consumed nonces (oldest entries are dropped first).
const CONSUMED_NONCE_CAPACITY: usize = 10_000;

/// A signed-message envelope that binds a wallet signature to a specific
/// domain, network, action, expiry, wallet identity, and nonce.
///
/// Verification is performed by [`SessionStore::verify_signed_message`], which
/// enforces expiry and single-use nonce consumption so a captured message
/// cannot be replayed across networks, actions, or after expiry.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct SignedMessageEnvelope {
    /// Domain separator (must equal [`SIGNED_MESSAGE_DOMAIN`]).
    pub domain: String,
    /// Network identifier the signature is bound to (e.g. `testnet`).
    pub network: String,
    /// Action being authorized (e.g. `login`, `step_up`).
    pub action: String,
    /// Wallet address that produced the signature.
    pub wallet: String,
    /// Single-use nonce.
    pub nonce: String,
    /// Expiry timestamp in Unix milliseconds.
    pub expires_at_unix_ms: u64,
}

/// Reasons a signed-message envelope may be rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignedMessageError {
    /// Domain separator did not match [`SIGNED_MESSAGE_DOMAIN`].
    DomainMismatch,
    /// Envelope was bound to a different network than expected.
    NetworkMismatch,
    /// Envelope was bound to a different action than expected.
    ActionMismatch,
    /// Envelope wallet did not match the expected wallet identity.
    WalletMismatch,
    /// Envelope has passed its expiry timestamp.
    Expired,
    /// Nonce was empty or has already been consumed.
    NonceReused,
}

impl SignedMessageEnvelope {
    /// Build a canonical, deterministic message string for signing/verification.
    ///
    /// Field order is fixed so the encoding is stable across clients.
    pub fn canonical_message(&self) -> String {
        format!(
            "{}\nnetwork={}\naction={}\nwallet={}\nnonce={}\nexpires_at_unix_ms={}",
            self.domain,
            self.network,
            self.action,
            self.wallet,
            self.nonce,
            self.expires_at_unix_ms
        )
    }
}

/// Configuration for the session store.
#[derive(Debug, Clone, Copy)]
pub struct SessionConfig {
    pub idle_timeout: Duration,
    pub max_sessions_per_user: usize,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS),
            max_sessions_per_user: DEFAULT_MAX_SESSIONS_PER_USER,
        }
    }
}

/// Represents an authenticated user session.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct UserSession {
    /// Opaque session identifier (rotated on login to prevent fixation).
    pub session_id: String,
    /// The principal identifier (wallet address, e.g. `G...`).
    pub user_address: String,
}

/// Internal stored session state.
#[derive(Debug, Clone)]
struct StoredSession {
    session_id: String,
    user_address: String,
    /// Credential/key version at creation time; bumping invalidates sessions.
    key_version: u64,
    created_at: Instant,
    last_activity: Instant,
    last_step_up_unix_ms: Option<u64>,
}

/// Audit event kinds for session activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionActivityKind {
    Created,
    Authenticated,
    Renewed,
    IdleTimeout,
    ConcurrentLimitEvicted,
    InvalidatedKeyChange,
    Logout,
    RejectedFixation,
    RejectedMissing,
    RejectedExpired,
}

/// Single activity log entry.
#[derive(Debug, Clone, Serialize)]
pub struct SessionActivity {
    pub kind: SessionActivityKind,
    pub user_address: String,
    pub session_id: Option<String>,
    pub detail: String,
    pub at_unix_ms: u64,
}

/// In-memory session store with hardening controls.
#[derive(Clone)]
pub struct SessionStore {
    inner: Arc<SessionStoreInner>,
}

struct SessionStoreInner {
    config: SessionConfig,
    /// session_id → session
    sessions: Mutex<HashMap<String, StoredSession>>,
    /// user_address → ordered session ids (oldest first)
    by_user: Mutex<HashMap<String, VecDeque<String>>>,
    /// user_address → credential/key version
    key_versions: Mutex<HashMap<String, u64>>,
    activity: Mutex<VecDeque<SessionActivity>>,
    /// Consumed nonces (bounded, insertion-ordered) for replay protection.
    consumed_nonces: Mutex<ConsumedNonces>,
}

/// Bounded, insertion-ordered set of consumed nonces.
#[derive(Default)]
struct ConsumedNonces {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl ConsumedNonces {
    fn contains(&self, nonce: &str) -> bool {
        self.set.contains(nonce)
    }

    fn insert(&mut self, nonce: String) {
        if !self.set.insert(nonce.clone()) {
            return;
        }
        self.order.push_back(nonce);
        while self.order.len() > CONSUMED_NONCE_CAPACITY {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
    }
}

impl Default for SessionStore {
    fn default() -> Self {
        Self::new(SessionConfig::default())
    }
}

impl SessionStore {
    pub fn new(config: SessionConfig) -> Self {
        Self {
            inner: Arc::new(SessionStoreInner {
                config,
                sessions: Mutex::new(HashMap::new()),
                by_user: Mutex::new(HashMap::new()),
                key_versions: Mutex::new(HashMap::new()),
                activity: Mutex::new(VecDeque::new()),
                consumed_nonces: Mutex::new(ConsumedNonces::default()),
            }),
        }
    }

    /// Verify a signed-message envelope against the expected network, action,
    /// and wallet identity, enforcing expiry and single-use nonce consumption.
    ///
    /// On success the nonce is consumed and cannot be used again. On failure
    /// the nonce is left unconsumed so a legitimate retry with corrected
    /// parameters is still possible.
    pub fn verify_signed_message(
        &self,
        envelope: &SignedMessageEnvelope,
        expected_network: &str,
        expected_action: &str,
        expected_wallet: &str,
    ) -> Result<(), SignedMessageError> {
        if envelope.domain != SIGNED_MESSAGE_DOMAIN {
            return Err(SignedMessageError::DomainMismatch);
        }
        if envelope.network != expected_network {
            return Err(SignedMessageError::NetworkMismatch);
        }
        if envelope.action != expected_action {
            return Err(SignedMessageError::ActionMismatch);
        }
        if envelope.wallet != expected_wallet {
            return Err(SignedMessageError::WalletMismatch);
        }
        if envelope.nonce.is_empty() {
            return Err(SignedMessageError::NonceReused);
        }
        if unix_ms_now() >= envelope.expires_at_unix_ms {
            return Err(SignedMessageError::Expired);
        }

        let mut consumed = self.inner.consumed_nonces.lock().expect("consumed_nonces");
        if consumed.contains(&envelope.nonce) {
            return Err(SignedMessageError::NonceReused);
        }
        consumed.insert(envelope.nonce.clone());
        Ok(())
    }

    /// Create a new session, rotating the session id (fixation prevention).
    ///
    /// If `previous_session_id` is provided (e.g. pre-auth cookie), it is
    /// destroyed and a fresh id is issued — never reuse the pre-login id.
    pub fn create_session(
        &self,
        user_address: &str,
        previous_session_id: Option<&str>,
    ) -> UserSession {
        if let Some(old) = previous_session_id {
            if self.destroy_session(old) {
                self.log(
                    SessionActivityKind::RejectedFixation,
                    user_address,
                    Some(old),
                    "pre-auth session id discarded; new id issued",
                );
            }
        }

        let session_id = generate_session_id();
        let key_version = self.current_key_version(user_address);
        let now = Instant::now();

        {
            let mut sessions = self.inner.sessions.lock().expect("sessions");
            let mut by_user = self.inner.by_user.lock().expect("by_user");

            let user_sessions = by_user
                .entry(user_address.to_string())
                .or_insert_with(VecDeque::new);

            // Enforce concurrent session limit (evict oldest).
            while user_sessions.len() >= self.inner.config.max_sessions_per_user {
                if let Some(evicted_id) = user_sessions.pop_front() {
                    sessions.remove(&evicted_id);
                    self.log(
                        SessionActivityKind::ConcurrentLimitEvicted,
                        user_address,
                        Some(&evicted_id),
                        "evicted oldest session due to concurrent limit",
                    );
                }
            }

            sessions.insert(
                session_id.clone(),
                StoredSession {
                    session_id: session_id.clone(),
                    user_address: user_address.to_string(),
                    key_version,
                    created_at: now,
                    last_activity: now,
                    last_step_up_unix_ms: None,
                },
            );
            user_sessions.push_back(session_id.clone());
        }

        self.log(
            SessionActivityKind::Created,
            user_address,
            Some(&session_id),
            "session created",
        );
        self.log(
            SessionActivityKind::Authenticated,
            user_address,
            Some(&session_id),
            "user authenticated",
        );

        UserSession {
            session_id,
            user_address: user_address.to_string(),
        }
    }

    /// Validate a session token and refresh idle timer. Returns `None` if invalid/expired.
    pub fn validate_and_touch(&self, session_id: &str) -> Option<UserSession> {
        let mut sessions = self.inner.sessions.lock().expect("sessions");
        let session = match sessions.get_mut(session_id) {
            Some(s) => s,
            None => {
                self.log(
                    SessionActivityKind::RejectedMissing,
                    "",
                    Some(session_id),
                    "unknown session id",
                );
                return None;
            }
        };

        let idle = session.last_activity.elapsed();
        if idle > self.inner.config.idle_timeout {
            let user = session.user_address.clone();
            let sid = session.session_id.clone();
            drop(sessions);
            self.destroy_session(&sid);
            self.log(
                SessionActivityKind::IdleTimeout,
                &user,
                Some(&sid),
                &format!("idle for {}s", idle.as_secs()),
            );
            self.log(
                SessionActivityKind::RejectedExpired,
                &user,
                Some(&sid),
                "session expired due to idle timeout",
            );
            return None;
        }

        let current_kv = self.current_key_version(&session.user_address);
        if session.key_version != current_kv {
            let user = session.user_address.clone();
            let sid = session.session_id.clone();
            drop(sessions);
            self.destroy_session(&sid);
            self.log(
                SessionActivityKind::InvalidatedKeyChange,
                &user,
                Some(&sid),
                "session key_version mismatch",
            );
            return None;
        }

        session.last_activity = Instant::now();
        let out = UserSession {
            session_id: session.session_id.clone(),
            user_address: session.user_address.clone(),
        };
        self.log(
            SessionActivityKind::Renewed,
            &out.user_address,
            Some(&out.session_id),
            "activity renewed",
        );
        Some(out)
    }

    /// Invalidate all sessions for a user after a password/key change.
    pub fn invalidate_on_key_change(&self, user_address: &str) {
        {
            let mut versions = self.inner.key_versions.lock().expect("key_versions");
            let entry = versions.entry(user_address.to_string()).or_insert(0);
            *entry = entry.saturating_add(1);
        }

        let ids: Vec<String> = {
            let by_user = self.inner.by_user.lock().expect("by_user");
            by_user
                .get(user_address)
                .map(|q| q.iter().cloned().collect())
                .unwrap_or_default()
        };

        for id in &ids {
            self.destroy_session(id);
            self.log(
                SessionActivityKind::InvalidatedKeyChange,
                user_address,
                Some(id),
                "invalidated after password/key change",
            );
        }
    }

    /// Explicit logout — destroy a single session.
    pub fn logout(&self, session_id: &str) -> bool {
        // Extract the user address in a scoped binding so the `sessions`
        // mutex guard is dropped before `destroy_session` re-locks it —
        // holding the guard across the `if let` would self-deadlock.
        let user = self
            .inner
            .sessions
            .lock()
            .expect("sessions")
            .get(session_id)
            .map(|s| s.user_address.clone());
        if let Some(user) = user {
            let ok = self.destroy_session(session_id);
            if ok {
                self.log(
                    SessionActivityKind::Logout,
                    &user,
                    Some(session_id),
                    "user logged out",
                );
            }
            return ok;
        }
        false
    }

    /// Count active sessions for a user (after purging idle ones).
    pub fn active_session_count(&self, user_address: &str) -> usize {
        self.purge_idle_for_user(user_address);
        self.inner
            .by_user
            .lock()
            .expect("by_user")
            .get(user_address)
            .map(|q| q.len())
            .unwrap_or(0)
    }

    /// Recent activity log (newest last).
    pub fn activity_log(&self) -> Vec<SessionActivity> {
        self.inner
            .activity
            .lock()
            .expect("activity")
            .iter()
            .cloned()
            .collect()
    }

    fn current_key_version(&self, user_address: &str) -> u64 {
        *self
            .inner
            .key_versions
            .lock()
            .expect("key_versions")
            .get(user_address)
            .unwrap_or(&0)
    }

    fn destroy_session(&self, session_id: &str) -> bool {
        let removed = {
            let mut sessions = self.inner.sessions.lock().expect("sessions");
            sessions.remove(session_id)
        };
        if let Some(session) = removed {
            let mut by_user = self.inner.by_user.lock().expect("by_user");
            if let Some(q) = by_user.get_mut(&session.user_address) {
                q.retain(|id| id != session_id);
                if q.is_empty() {
                    by_user.remove(&session.user_address);
                }
            }
            true
        } else {
            false
        }
    }

    fn purge_idle_for_user(&self, user_address: &str) {
        let timeout = self.inner.config.idle_timeout;
        let stale: Vec<String> = {
            let sessions = self.inner.sessions.lock().expect("sessions");
            let by_user = self.inner.by_user.lock().expect("by_user");
            by_user
                .get(user_address)
                .map(|q| {
                    q.iter()
                        .filter(|id| {
                            sessions
                                .get(*id)
                                .map(|s| s.last_activity.elapsed() > timeout)
                                .unwrap_or(true)
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        for id in stale {
            self.destroy_session(&id);
            self.log(
                SessionActivityKind::IdleTimeout,
                user_address,
                Some(&id),
                "purged idle session",
            );
        }
    }

    fn log(
        &self,
        kind: SessionActivityKind,
        user_address: &str,
        session_id: Option<&str>,
        detail: &str,
    ) {
        let entry = SessionActivity {
            kind,
            user_address: user_address.to_string(),
            session_id: session_id.map(|s| s.to_string()),
            detail: detail.to_string(),
            at_unix_ms: unix_ms_now(),
        };
        tracing::info!(
            kind = ?entry.kind,
            user = %crate::address_pseudonym::pseudonym(&entry.user_address),
            session_id = ?entry.session_id,
            detail = %entry.detail,
            "session.activity"
        );
        let mut log = self.inner.activity.lock().expect("activity");
        if log.len() >= ACTIVITY_LOG_CAPACITY {
            log.pop_front();
        }
        log.push_back(entry);
    }
}

fn generate_session_id() -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    Instant::now().hash(&mut hasher);
    unix_ms_now().hash(&mut hasher);
    fastrand_u64().hash(&mut hasher);
    format!("sess_{:016x}{:016x}", hasher.finish(), fastrand_u64())
}

fn fastrand_u64() -> u64 {
    // Lightweight entropy without adding a crate dependency.
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    t.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(0x85eb_ca6b)
}

fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Process-wide default store used by the Axum extractor when no state is injected.
static GLOBAL_STORE: std::sync::OnceLock<SessionStore> = std::sync::OnceLock::new();

/// Access (and lazily init) the global session store.
pub fn global_session_store() -> &'static SessionStore {
    GLOBAL_STORE.get_or_init(SessionStore::default)
}

/// Axum extractor: `Authorization: Bearer <session_id>`.
///
/// Validates against [`global_session_store`], enforces idle timeout and
/// key-version checks, and renews last-activity on success.
#[async_trait]
impl<S> FromRequestParts<S> for UserSession
where
    S: Send + Sync,
{
    type Rejection = (StatusCode, &'static str);

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let header_value = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or((StatusCode::UNAUTHORIZED, "missing authorization header"))?;

        let mut hdr = header_value.splitn(2, ' ');
        let scheme = hdr.next().unwrap_or("");
        let token = hdr.next().unwrap_or("");

        if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
            return Err((StatusCode::UNAUTHORIZED, "invalid authorization header"));
        }

        global_session_store()
            .validate_and_touch(token)
            .ok_or((StatusCode::UNAUTHORIZED, "invalid or expired session"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_session_rotates_away_from_pre_auth_id() {
        let store = SessionStore::new(SessionConfig {
            idle_timeout: Duration::from_secs(60),
            max_sessions_per_user: 3,
        });
        let pre = "pre_auth_fixation_id";
        // Plant a bogus pre-auth session entry so destroy path is exercised.
        {
            let mut sessions = store.inner.sessions.lock().unwrap();
            sessions.insert(
                pre.into(),
                StoredSession {
                    session_id: pre.into(),
                    user_address: "GUSER".into(),
                    key_version: 0,
                    created_at: Instant::now(),
                    last_activity: Instant::now(),
                    last_step_up_unix_ms: None,
                },
            );
        }
        let session = store.create_session("GUSER", Some(pre));
        assert_ne!(session.session_id, pre);
        assert!(store.validate_and_touch(&session.session_id).is_some());
        assert!(store.validate_and_touch(pre).is_none());
    }

    #[test]
    fn idle_timeout_rejects_stale_session() {
        let store = SessionStore::new(SessionConfig {
            idle_timeout: Duration::from_millis(30),
            max_sessions_per_user: 3,
        });
        let session = store.create_session("GUSER", None);
        std::thread::sleep(Duration::from_millis(50));
        assert!(store.validate_and_touch(&session.session_id).is_none());
        let kinds: Vec<_> = store
            .activity_log()
            .into_iter()
            .map(|a| a.kind)
            .collect();
        assert!(kinds.contains(&SessionActivityKind::IdleTimeout));
    }

    #[test]
    fn concurrent_session_limit_evicts_oldest() {
        let store = SessionStore::new(SessionConfig {
            idle_timeout: Duration::from_secs(60),
            max_sessions_per_user: 2,
        });
        let s1 = store.create_session("GUSER", None);
        let s2 = store.create_session("GUSER", None);
        let s3 = store.create_session("GUSER", None);
        assert!(store.validate_and_touch(&s1.session_id).is_none());
        assert!(store.validate_and_touch(&s2.session_id).is_some());
        assert!(store.validate_and_touch(&s3.session_id).is_some());
        assert_eq!(store.active_session_count("GUSER"), 2);
    }

    #[test]
    fn key_change_invalidates_all_sessions() {
        let store = SessionStore::default();
        let s1 = store.create_session("GUSER", None);
        let s2 = store.create_session("GUSER", None);
        store.invalidate_on_key_change("GUSER");
        assert!(store.validate_and_touch(&s1.session_id).is_none());
        assert!(store.validate_and_touch(&s2.session_id).is_none());
        assert_eq!(store.active_session_count("GUSER"), 0);
        let kinds: Vec<_> = store
            .activity_log()
            .into_iter()
            .map(|a| a.kind)
            .collect();
        assert!(kinds.contains(&SessionActivityKind::InvalidatedKeyChange));
    }

    #[test]
    fn logout_destroys_session_and_logs() {
        let store = SessionStore::default();
        let s = store.create_session("GUSER", None);
        assert!(store.logout(&s.session_id));
        assert!(store.validate_and_touch(&s.session_id).is_none());
    }

    #[test]
    fn activity_log_records_create() {
        let store = SessionStore::default();
        store.create_session("GABC", None);
        let log = store.activity_log();
        assert!(log.iter().any(|a| a.kind == SessionActivityKind::Created));
        assert!(log
            .iter()
            .any(|a| a.kind == SessionActivityKind::Authenticated));
    }

    fn envelope(network: &str, action: &str, wallet: &str, nonce: &str) -> SignedMessageEnvelope {
        SignedMessageEnvelope {
            domain: SIGNED_MESSAGE_DOMAIN.to_string(),
            network: network.to_string(),
            action: action.to_string(),
            wallet: wallet.to_string(),
            nonce: nonce.to_string(),
            expires_at_unix_ms: unix_ms_now() + 60_000,
        }
    }

    #[test]
    fn signed_message_accepts_valid_envelope_once() {
        let store = SessionStore::default();
        let env = envelope("testnet", "login", "GWALLET", "nonce-1");
        assert_eq!(
            store.verify_signed_message(&env, "testnet", "login", "GWALLET"),
            Ok(())
        );
        // Replay of the same nonce is rejected.
        assert_eq!(
            store.verify_signed_message(&env, "testnet", "login", "GWALLET"),
            Err(SignedMessageError::NonceReused)
        );
    }

    #[test]
    fn signed_message_rejects_cross_network_replay() {
        let store = SessionStore::default();
        let env = envelope("testnet", "login", "GWALLET", "nonce-net");
        assert_eq!(
            store.verify_signed_message(&env, "mainnet", "login", "GWALLET"),
            Err(SignedMessageError::NetworkMismatch)
        );
        // Failed verification must not consume the nonce.
        assert_eq!(
            store.verify_signed_message(&env, "testnet", "login", "GWALLET"),
            Ok(())
        );
    }

    #[test]
    fn signed_message_rejects_cross_action_replay() {
        let store = SessionStore::default();
        let env = envelope("testnet", "login", "GWALLET", "nonce-action");
        assert_eq!(
            store.verify_signed_message(&env, "testnet", "step_up", "GWALLET"),
            Err(SignedMessageError::ActionMismatch)
        );
        assert_eq!(
            store.verify_signed_message(&env, "testnet", "login", "GWALLET"),
            Ok(())
        );
    }

    #[test]
    fn signed_message_rejects_wrong_wallet_and_domain() {
        let store = SessionStore::default();
        let env = envelope("testnet", "login", "GWALLET", "nonce-wallet");
        assert_eq!(
            store.verify_signed_message(&env, "testnet", "login", "GOTHER"),
            Err(SignedMessageError::WalletMismatch)
        );

        let mut bad_domain = env.clone();
        bad_domain.domain = "other-domain".to_string();
        assert_eq!(
            store.verify_signed_message(&bad_domain, "testnet", "login", "GWALLET"),
            Err(SignedMessageError::DomainMismatch)
        );
    }

    #[test]
    fn signed_message_rejects_expired_envelope() {
        let store = SessionStore::default();
        let mut env = envelope("testnet", "login", "GWALLET", "nonce-expired");
        env.expires_at_unix_ms = unix_ms_now().saturating_sub(1);
        assert_eq!(
            store.verify_signed_message(&env, "testnet", "login", "GWALLET"),
            Err(SignedMessageError::Expired)
        );
    }

    #[test]
    fn signed_message_rejects_empty_nonce() {
        let store = SessionStore::default();
        let env = envelope("testnet", "login", "GWALLET", "");
        assert_eq!(
            store.verify_signed_message(&env, "testnet", "login", "GWALLET"),
            Err(SignedMessageError::NonceReused)
        );
    }

    #[test]
    fn canonical_message_is_deterministic_and_binds_fields() {
        let a = envelope("testnet", "login", "GWALLET", "nonce-c");
        let b = envelope("testnet", "login", "GWALLET", "nonce-c");
        assert_eq!(a.canonical_message(), b.canonical_message());

        let mut c = a.clone();
        c.network = "mainnet".to_string();
        assert_ne!(a.canonical_message(), c.canonical_message());
    }
}
