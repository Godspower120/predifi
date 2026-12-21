//! Centralized application error type (#51).
//!
//! Lower-level errors (database, Soroban RPC, JWT) are mapped to [`AppError`]
//! variants, and every variant renders as the standard error envelope from
//! [`crate::response`]. Messages carried by variants must be safe for
//! clients: mappings below never copy driver, SQL, constraint or RPC error
//! text into a 4xx message, and 5xx messages are replaced with catalog
//! messages by the envelope builder.

use std::fmt;

use crate::response::FieldViolation;

/// Structured, client-safe details for an abuse-control rejection (#103).
///
/// Carries only what a legitimate caller needs to understand and recover from
/// the rejection: a stable machine-readable reason, how long to wait, and the
/// quota that was exceeded. It never contains internal counters, keys, IPs or
/// other server state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbuseRejection {
    /// Stable reason code, e.g. `market_creation_quota` or `wallet_action_quota`.
    pub reason: &'static str,
    /// Seconds the caller should wait before retrying (rendered as `Retry-After`).
    pub retry_after_secs: u64,
    /// Human-readable quota description, e.g. `10 per 3600s`.
    pub quota: String,
    /// Optional scope the quota applies to, e.g. `wallet` or `network`.
    pub scope: Option<String>,
}

impl AbuseRejection {
    /// Build a rejection with a reason, retry delay and quota description.
    pub fn new(reason: &'static str, retry_after_secs: u64, quota: impl Into<String>) -> Self {
        Self {
            reason,
            retry_after_secs,
            quota: quota.into(),
            scope: None,
        }
    }

    /// Attach the scope the quota applies to.
    pub fn with_scope(mut self, scope: impl Into<String>) -> Self {
        self.scope = Some(scope.into());
        self
    }
}

/// Rejection for a privileged moderation action that lacks a fresh,
/// action-bound step-up proof (security issue: step-up verification).
///
/// Clients receive only a stable reason code and the required proof kind; the
/// proof freshness window and any internal state are never disclosed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepUpRequired {
    /// Stable reason code, e.g. `step_up_required`, `step_up_stale`,
    /// `step_up_replayed`, `step_up_action_mismatch`.
    pub reason: &'static str,
    /// Action the caller must re-prove for, e.g. `hide_content`.
    pub action: &'static str,
}

impl StepUpRequired {
    /// Build a step-up rejection for the given action and reason.
    pub fn new(reason: &'static str, action: &'static str) -> Self {
        Self { reason, action }
    }
}

/// Dependency whose call consumed the remaining request budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadlineDependency {
    Database,
    Redis,
    SorobanRpc,
}

impl DeadlineDependency {
    /// Stable, client-safe identifier for the dependency.
    pub fn as_str(&self) -> &'static str {
        match self {
            DeadlineDependency::Database => "database",
            DeadlineDependency::Redis => "redis",
            DeadlineDependency::SorobanRpc => "soroban_rpc",
        }
    }
}

impl fmt::Display for DeadlineDependency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Centralized application error type for mapping lower-level errors
/// (like database errors) to high-level variants used by the API.
#[derive(Debug)]
pub enum AppError {
    NotFound(String),
    Conflict(String),
    InvalidInput(String),
    /// Validation failure with per-field details.
    Validation(Vec<FieldViolation>),
    Unauthorized(String),
    /// Token was revoked (logout, compromise, or user-wide revocation).
    TokenRevoked,
    Forbidden(String),
    /// Privileged action requires a fresh, action-bound step-up proof.
    StepUpRequired(StepUpRequired),
    RateLimited,
    /// Abuse-control rejection with transparent, client-safe quota details.
    AbuseRejected(AbuseRejection),
    DatabaseUnavailable,
    TokenStoreUnavailable,
    /// Upstream dependency (Soroban RPC) failed or its circuit is open.
    UpstreamUnavailable(String),
    /// Upstream dependency did not answer within its deadline.
    UpstreamTimeout(String),
    /// The end-to-end request deadline expired while waiting on a dependency
    /// (Postgres, Redis or Soroban RPC). Always retryable.
    RequestDeadlineExceeded {
        /// Which dependency the request was waiting on when the budget ran out.
        dependency: DeadlineDependency,
    },
    /// Liquidity pool state is stale (older than the quote freshness window).
    StalePoolState(String),
    /// Liquidity pool state is not supported by the adopted pricing model.
    UnsupportedPoolState(String),
    /// A wallet signature failed verification (#298).
    InvalidSignature,
    /// A wallet signature proof was already consumed (#298).
    ReplayedProof,
    /// The submitted profile/discussion revision is not newer than the stored
    /// one, or does not match the expected predecessor (#298, #299).
    StaleRevision,
    /// The wallet no longer owns the resource and must re-prove ownership
    /// before further edits (#298).
    WalletRotationRequired,
    /// A discussion reply would exceed the maximum thread depth (#299).
    DiscussionDepthExceeded,
    /// A discussion body exceeds the maximum allowed size (#299).
    DiscussionBodyTooLarge,
    /// The parent comment of a discussion reply has been deleted (#299).
    DiscussionParentDeleted,
    /// A claim was submitted after the claim deadline (including any approved
    /// outage extension) had elapsed (#410).
    ClaimDeadlineExpired,
    /// An outage extension request was malformed, out of range, or not
    /// permitted for the current claim state (#410).
    InvalidOutageExtension(String),
    /// A residual-funds sweep was attempted without an explicit governance
    /// authorization for the target claim (#410).
    ResidualSweepNotAuthorized,
    /// Emergency cancellation could not atomically compensate all participants
    /// (refund, fee, referral) and was rolled back (#414).
    EmergencyCancellationCompensationFailed(String),
    /// The deployed contract artifact does not match the published capability
    /// registry version or code hash (#416).
    CapabilityRegistryMismatch(String),
    /// A user-supplied metadata URL was rejected by the safe retrieval rules
    /// (#489): private/loopback/link-local address, disallowed scheme, too many
    /// redirects, unsupported content type, or oversized response.
    ///
    /// The payload is a stable, client-safe reason code (never the resolved IP,
    /// the redirect target, or any other internal detail).
    UnsafeMetadataUrl(&'static str),
    ServiceUnavailable(String),
    Internal(String),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::ServiceUnavailable(msg) => write!(f, "service unavailable: {}", msg),
            AppError::NotFound(msg) => write!(f, "not found: {}", msg),
            AppError::Conflict(msg) => write!(f, "conflict: {}", msg),
            AppError::InvalidInput(msg) => write!(f, "invalid input: {}", msg),
            AppError::Validation(v) => write!(f, "invalid input: {} field(s) rejected", v.len()),
            AppError::Unauthorized(msg) => write!(f, "unauthorized: {}", msg),
            AppError::TokenRevoked => write!(f, "unauthorized: token revoked"),
            AppError::Forbidden(msg) => write!(f, "forbidden: {}", msg),
            AppError::StepUpRequired(s) => write!(
                f,
                "step-up required: reason={} action={}",
                s.reason, s.action
            ),
            AppError::RateLimited => write!(f, "rate limited"),
            AppError::AbuseRejected(r) => write!(
                f,
                "abuse rejected: reason={} retry_after={}s quota={}",
                r.reason, r.retry_after_secs, r.quota
            ),
            AppError::DatabaseUnavailable => write!(f, "database unavailable"),
            AppError::TokenStoreUnavailable => write!(f, "token store unavailable"),
            AppError::UpstreamUnavailable(msg) => write!(f, "upstream unavailable: {}", msg),
            AppError::UpstreamTimeout(msg) => write!(f, "upstream timeout: {}", msg),
            AppError::RequestDeadlineExceeded { dependency } => {
                write!(f, "request deadline exceeded while waiting on {}", dependency)
            }
            AppError::StalePoolState(msg) => write!(f, "stale pool state: {}", msg),
            AppError::UnsupportedPoolState(msg) => write!(f, "unsupported pool state: {}", msg),
            AppError::InvalidSignature => write!(f, "invalid signature"),
            AppError::ReplayedProof => write!(f, "replayed proof"),
            AppError::StaleRevision => write!(f, "stale revision"),
            AppError::WalletRotationRequired => write!(f, "wallet rotation required"),
            AppError::DiscussionDepthExceeded => write!(f, "discussion depth exceeded"),
            AppError::DiscussionBodyTooLarge => write!(f, "discussion body too large"),
            AppError::DiscussionParentDeleted => write!(f, "discussion parent deleted"),
            AppError::ClaimDeadlineExpired => write!(f, "claim deadline expired"),
            AppError::InvalidOutageExtension(msg) => write!(f, "invalid outage extension: {}", msg),
            AppError::ResidualSweepNotAuthorized => write!(f, "residual sweep not authorized"),
            AppError::EmergencyCancellationCompensationFailed(msg) => {
                write!(f, "emergency cancellation compensation failed: {}", msg)
            }
            AppError::CapabilityRegistryMismatch(msg) => {
                write!(f, "capability registry mismatch: {}", msg)
            }
            AppError::UnsafeMetadataUrl(reason) => {
                write!(f, "unsafe metadata url: {}", reason)
            }
            AppError::Internal(msg) => write!(f, "internal error: {}", msg),
        }
    }
}

impl std::error::Error for AppError {}

impl AppError {
    /// HTTP status and stable error code for this error.
    pub fn status_and_code(&self) -> (axum::http::StatusCode, &'static str) {
        use crate::response::error_codes as c;
        use axum::http::StatusCode as S;
        match self {
            AppError::NotFound(_) => (S::NOT_FOUND, c::NOT_FOUND),
            AppError::Conflict(_) => (S::CONFLICT, c::CONFLICT),
            AppError::InvalidInput(_) | AppError::Validation(_) => {
                (S::BAD_REQUEST, c::INVALID_INPUT)
            }
            AppError::Unauthorized(_) => (S::UNAUTHORIZED, c::UNAUTHORIZED),
            AppError::TokenRevoked => (S::UNAUTHORIZED, c::TOKEN_REVOKED),
            AppError::Forbidden(_) => (S::FORBIDDEN, c::FORBIDDEN),
            AppError::StepUpRequired(_) => (S::FORBIDDEN, c::FORBIDDEN),
            AppError::RateLimited => (S::TOO_MANY_REQUESTS, c::RATE_LIMIT_EXCEEDED),
            AppError::AbuseRejected(_) => (S::TOO_MANY_REQUESTS, c::RATE_LIMIT_EXCEEDED),
            AppError::DatabaseUnavailable => (S::SERVICE_UNAVAILABLE, c::DATABASE_UNAVAILABLE),
            AppError::TokenStoreUnavailable => {
                (S::SERVICE_UNAVAILABLE, c::TOKEN_STORE_UNAVAILABLE)
            }
            AppError::UpstreamUnavailable(_) => (S::BAD_GATEWAY, c::UPSTREAM_UNAVAILABLE),
            AppError::UpstreamTimeout(_) => (S::GATEWAY_TIMEOUT, c::UPSTREAM_TIMEOUT),
            AppError::RequestDeadlineExceeded { .. } => {
                (S::GATEWAY_TIMEOUT, c::REQUEST_DEADLINE_EXCEEDED)
            }
            AppError::StalePoolState(_) => (S::CONFLICT, c::STALE_POOL_STATE),
            AppError::UnsupportedPoolState(_) => (S::UNPROCESSABLE_ENTITY, c::UNSUPPORTED_POOL_STATE),
            AppError::InvalidSignature => (S::UNAUTHORIZED, c::INVALID_SIGNATURE),
            AppError::ReplayedProof => (S::CONFLICT, c::REPLAYED_PROOF),
            AppError::StaleRevision => (S::CONFLICT, c::STALE_REVISION),
            AppError::WalletRotationRequired => (S::FORBIDDEN, c::WALLET_ROTATION_REQUIRED),
            AppError::DiscussionDepthExceeded => (S::UNPROCESSABLE_ENTITY, c::DISCUSSION_DEPTH_EXCEEDED),
            AppError::DiscussionBodyTooLarge => (S::PAYLOAD_TOO_LARGE, c::DISCUSSION_BODY_TOO_LARGE),
            AppError::DiscussionParentDeleted => (S::CONFLICT, c::DISCUSSION_PARENT_DELETED),
            AppError::ClaimDeadlineExpired => (S::CONFLICT, c::CLAIM_DEADLINE_EXPIRED),
            AppError::InvalidOutageExtension(_) => (S::BAD_REQUEST, c::INVALID_OUTAGE_EXTENSION),
            AppError::ResidualSweepNotAuthorized => (S::FORBIDDEN, c::RESIDUAL_SWEEP_NOT_AUTHORIZED),
            AppError::EmergencyCancellationCompensationFailed(_) => (
                S::INTERNAL_SERVER_ERROR,
                c::EMERGENCY_CANCELLATION_COMPENSATION_FAILED,
            ),
            AppError::CapabilityRegistryMismatch(_) => {
                (S::CONFLICT, c::CAPABILITY_REGISTRY_MISMATCH)
            }
            AppError::UnsafeMetadataUrl(_) => (S::BAD_REQUEST, c::INVALID_INPUT),
            AppError::ServiceUnavailable(_) => (S::SERVICE_UNAVAILABLE, c::SERVICE_UNAVAILABLE),
            AppError::Internal(_) => (S::INTERNAL_SERVER_ERROR, c::INTERNAL_ERROR),
        }
    }
}

impl From<sqlx::Error> for AppError {
    fn from(e: sqlx::Error) -> Self {
        // Constraint names, column names and SQL text stay in the logs: the
        // client only gets a generic message for the mapped code.
        match e {
            sqlx::Error::RowNotFound => AppError::NotFound("record not found".to_string()),
            sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed
            | sqlx::Error::Io(_)
            | sqlx::Error::Tls(_) => {
                tracing::warn!(error = %e, "database unavailable");
                AppError::DatabaseUnavailable
            }
            sqlx::Error::Database(db_err) => match db_err.code().as_deref() {
                // unique_violation
                Some("23505") => AppError::Conflict("resource already exists".to_string()),
                // foreign_key_violation
                Some("23503") => {
                    AppError::Conflict("referenced resource does not exist".to_string())
                }
                // not_null_violation
                Some("23502") => AppError::InvalidInput("a required field is missing".to_string()),
                // check_violation
                Some("23514") => AppError::InvalidInput("a field value is out of range".to_string()),
                _ => AppError::Internal(db_err.message().to_string()),
            },
            other => AppError::Internal(other.to_string()),
        }
    }
}

impl From<crate::jwt::JwtVerifyError> for AppError {
    fn from(e: crate::jwt::JwtVerifyError) -> Self {
        use crate::jwt::JwtVerifyError as J;
        match e {
            J::Revoked => AppError::TokenRevoked,
            J::TokenStoreUnavailable => AppError::TokenStoreUnavailable,
            // A bad server secret is a server fault, not a client one.
            J::InvalidSecret(inner) => AppError::Internal(inner.to_string()),
            J::Expired => AppError::Unauthorized("token has expired".to_string()),
            J::WrongTokenType => {
                AppError::Unauthorized("token type is not valid for this endpoint".to_string())
            }
            // Signature, format, decode and key-version failures share one
            // message so clients cannot probe token internals.
            _ => AppError::Unauthorized("invalid token".to_string()),
        }
    }
}

impl From<crate::rpc_resilience::RpcError> for AppError {
    fn from(e: crate::rpc_resilience::RpcError) -> Self {
        use crate::rpc_resilience::RpcError as R;
        match e {
            R::Timeout | R::DeadlineExceeded => AppError::UpstreamTimeout(e.to_string()),
            _ => AppError::UpstreamUnavailable(e.to_string()),
        }
    }
}

/// Build the standard error envelope with an extra top-level `details` object.
///
/// Used for structured rejections (step-up, abuse) that carry more than the
/// field-level violations `ApiResponse::validation_error` supports. Built
/// directly as JSON (never by draining an already-built response body) so
/// this stays synchronous, as `IntoResponse::into_response` requires.
fn error_response_with_details(
    status: axum::http::StatusCode,
    code: &'static str,
    details: serde_json::Value,
) -> axum::response::Response {
    use crate::response::{current_request_id, is_retryable, safe_message, ERROR_ENVELOPE_VERSION};
    use axum::response::IntoResponse;

    let body = serde_json::json!({
        "status": "error",
        "error": {
            "version": ERROR_ENVELOPE_VERSION,
            "code": code,
            "message": safe_message(code),
            "request_id": current_request_id(),
            "retryable": is_retryable(code),
        },
        "details": details,
    });
    (status, axum::Json(body)).into_response()
}

impl axum::response::IntoResponse for AppError {
    fn into_response(self) -> axum::response::Response {
        use crate::response::ApiResponse;

        let (status, code) = self.status_and_code();
        match self {
            AppError::Validation(details) => {
                ApiResponse::<()>::validation_error("request validation failed", details)
                    .into_response()
            }
            AppError::NotFound(msg)
            | AppError::Conflict(msg)
            | AppError::InvalidInput(msg)
            | AppError::Unauthorized(msg)
            | AppError::Forbidden(msg)
            | AppError::UpstreamUnavailable(msg)
            | AppError::UpstreamTimeout(msg)
            | AppError::StalePoolState(msg)
            | AppError::UnsupportedPoolState(msg)
            | AppError::InvalidOutageExtension(msg)
            | AppError::EmergencyCancellationCompensationFailed(msg)
            | AppError::CapabilityRegistryMismatch(msg)
            | AppError::ServiceUnavailable(msg)
            | AppError::Internal(msg) => ApiResponse::<()>::error(status, code, msg).into_response(),
            AppError::StepUpRequired(step_up) => {
                let details = serde_json::json!({
                    "reason": step_up.reason,
                    "action": step_up.action,
                });
                error_response_with_details(status, code, details)
            }
            AppError::UnsafeMetadataUrl(reason) => {
                let details = serde_json::json!({
                    "reason": reason,
                });
                error_response_with_details(status, code, details)
            }
            AppError::RequestDeadlineExceeded { dependency } => {
                let details = serde_json::json!({
                    "reason": "request_deadline_exceeded",
                    "dependency": dependency.as_str(),
                });
                let mut resp = error_response_with_details(status, code, details);
                resp.headers_mut().insert(
                    axum::http::header::RETRY_AFTER,
                    axum::http::HeaderValue::from_static("1"),
                );
                resp
            }
            AppError::AbuseRejected(rejection) => {
                let mut details = serde_json::Map::new();
                details.insert(
                    "reason".to_string(),
                    serde_json::Value::String(rejection.reason.to_string()),
                );
                details.insert(
                    "retry_after_secs".to_string(),
                    serde_json::Value::from(rejection.retry_after_secs),
                );
                details.insert(
                    "quota".to_string(),
                    serde_json::Value::String(rejection.quota.clone()),
                );
                if let Some(scope) = &rejection.scope {
                    details.insert(
                        "scope".to_string(),
                        serde_json::Value::String(scope.clone()),
                    );
                }
                let mut resp =
                    error_response_with_details(status, code, serde_json::Value::Object(details));
                resp.headers_mut().insert(
                    axum::http::header::RETRY_AFTER,
                    axum::http::HeaderValue::from_str(&rejection.retry_after_secs.to_string())
                        .unwrap_or_else(|_| axum::http::HeaderValue::from_static("1")),
                );
                resp
            }
            AppError::TokenRevoked
            | AppError::RateLimited
            | AppError::DatabaseUnavailable
            | AppError::TokenStoreUnavailable
            | AppError::InvalidSignature
            | AppError::ReplayedProof
            | AppError::StaleRevision
            | AppError::WalletRotationRequired
            | AppError::DiscussionDepthExceeded
            | AppError::DiscussionBodyTooLarge
            | AppError::DiscussionParentDeleted
            | AppError::ClaimDeadlineExpired
            | AppError::ResidualSweepNotAuthorized => {
                ApiResponse::<()>::error(status, code, crate::response::safe_message(code))
                    .into_response()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[test]
    fn request_deadline_exceeded_is_stable_and_retryable() {
        for dependency in [
            DeadlineDependency::Database,
            DeadlineDependency::Redis,
            DeadlineDependency::SorobanRpc,
        ] {
            let err = AppError::RequestDeadlineExceeded { dependency };
            let (status, code) = err.status_and_code();
            assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
            assert_eq!(code, crate::response::error_codes::REQUEST_DEADLINE_EXCEEDED);
            assert!(
                crate::response::is_retryable(code),
                "deadline expiry must be retryable"
            );
        }
    }

    #[test]
    fn request_deadline_exceeded_is_distinct_from_permanent_failures() {
        let deadline = AppError::RequestDeadlineExceeded {
            dependency: DeadlineDependency::Database,
        };
        let permanent = AppError::DatabaseUnavailable;
        assert_ne!(deadline.status_and_code().1, permanent.status_and_code().1);
        assert_ne!(
            deadline.status_and_code().1,
            AppError::UpstreamTimeout("x".to_string()).status_and_code().1
        );
    }

    #[test]
    fn deadline_dependency_labels_are_stable() {
        assert_eq!(DeadlineDependency::Database.as_str(), "database");
        assert_eq!(DeadlineDependency::Redis.as_str(), "redis");
        assert_eq!(DeadlineDependency::SorobanRpc.as_str(), "soroban_rpc");
    }

    #[test]
    fn request_deadline_response_carries_retry_after_and_safe_details() {
        use axum::response::IntoResponse;
        let resp = AppError::RequestDeadlineExceeded {
            dependency: DeadlineDependency::Redis,
        }
        .into_response();
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
    }

    #[test]
    fn unsafe_metadata_url_maps_to_client_error_with_stable_reason() {
        for reason in [
            "private_address",
            "disallowed_scheme",
            "too_many_redirects",
            "unsupported_content_type",
            "response_too_large",
        ] {
            let err = AppError::UnsafeMetadataUrl(reason);
            let (status, code) = err.status_and_code();
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(code, crate::response::error_codes::INVALID_INPUT);
            assert!(
                !crate::response::is_retryable(code),
                "unsafe metadata URL rejections must not be advertised as retryable"
            );
        }
    }

    #[test]
    fn unsafe_metadata_url_response_does_not_leak_internal_details() {
        use axum::response::IntoResponse;
        let resp = AppError::UnsafeMetadataUrl("private_address").into_response();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("body must be readable");
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("private_address"));
        assert!(!text.contains("127.0.0.1"));
        assert!(!text.contains("169.254"));
    }
}
