// backend/src/constants.rs

// ---------------------------------------------------------------------------
// Market quote simulation constants
// ---------------------------------------------------------------------------

/// Maximum age (in seconds) of a pool state snapshot that may be used to
/// produce a market quote. Snapshots older than this are considered stale and
/// the quote request must be rejected.
pub const QUOTE_MAX_STALENESS_SECS: u64 = 30;

/// Minimum allowed fee, expressed in basis points (1 bps = 0.01%).
pub const MIN_FEE_BPS: u32 = 0;

/// Maximum allowed fee, expressed in basis points (1 bps = 0.01%).
/// 1000 bps == 10%.
pub const MAX_FEE_BPS: u32 = 1_000;

/// Denominator used to convert basis points into a fractional fee.
/// fee_fraction = fee_bps / BPS_DENOMINATOR
pub const BPS_DENOMINATOR: u32 = 10_000;

/// Scaling factor applied to outcome shares so that fractional shares can be
/// represented as integers. Shares are stored/returned scaled by this factor.
pub const SHARE_SCALE: u64 = 1_000_000;

/// Number of decimal places implied by `SHARE_SCALE`.
pub const SHARE_DECIMALS: u32 = 6;

/// Minimum input amount (in input units) accepted by the quote operation.
/// Zero or sub-unit inputs are rejected.
pub const MIN_QUOTE_INPUT: u64 = 1;

/// Maximum input amount (in input units) accepted by the quote operation.
/// Guards against overflow in the pricing math.
pub const MAX_QUOTE_INPUT: u64 = 1_000_000_000_000_000;

/// Maximum validated quote input amount, in the same i64 domain the
/// validated request types use. Mirrors [`MAX_QUOTE_INPUT`].
pub const MAX_QUOTE_INPUT_AMOUNT: i64 = MAX_QUOTE_INPUT as i64;

/// Maximum price impact, in basis points, that a quote may report before it
/// is considered unsupported / unsafe to sign. 5000 bps == 50%.
pub const MAX_PRICE_IMPACT_BPS: u32 = 5_000;

/// Supported pricing model identifier used by the quote operation.
/// Must match the contract reference implementation.
pub const PRICING_MODEL: &str = "constant-product";

// ---------------------------------------------------------------------------
// Claim expiry and unclaimed-funds disposition constants (#410)
// ---------------------------------------------------------------------------

/// Default claim deadline, in seconds after the market resolves, within which
/// a winning position must be claimed. Claims after this window are rejected
/// unless a governance-approved outage extension is active.
pub const DEFAULT_CLAIM_DEADLINE_SECS: u64 = 30 * 24 * 60 * 60; // 30 days

/// Minimum claim deadline that governance may configure, in seconds.
/// Prevents governance from setting a deadline so short that honest claimers
/// cannot reliably act.
pub const MIN_CLAIM_DEADLINE_SECS: u64 = 24 * 60 * 60; // 1 day

/// Maximum claim deadline that governance may configure, in seconds.
pub const MAX_CLAIM_DEADLINE_SECS: u64 = 365 * 24 * 60 * 60; // 365 days

/// Maximum single outage extension that governance may grant, in seconds.
/// Extensions are additive but each individual grant is bounded.
pub const MAX_OUTAGE_EXTENSION_SECS: u64 = 30 * 24 * 60 * 60; // 30 days

/// Maximum total cumulative outage extension across all grants for a market,
/// in seconds. Bounds the worst-case delay before residual funds can be swept.
pub const MAX_TOTAL_OUTAGE_EXTENSION_SECS: u64 = 180 * 24 * 60 * 60; // 180 days

/// Minimum delay, in seconds, between the end of the claim deadline (including
/// any extensions) and the sweep of residual unclaimed funds. Gives operators a
/// final reconciliation window before funds leave the market.
pub const RESIDUAL_SWEEP_GRACE_SECS: u64 = 7 * 24 * 60 * 60; // 7 days

/// Default residual-fund sink identifier. Residual unclaimed funds are routed
/// to this configured sink only after an explicit governance decision; the
/// default is a burn/treasury placeholder that must be overridden per
/// deployment. Never hardcode a live address here.
pub const DEFAULT_RESIDUAL_FUND_SINK: &str = "treasury";

/// Whether residual-fund sweeping is enabled by default. Disabled until
/// governance records an explicit disposition decision for the deployment.
pub const RESIDUAL_SWEEP_ENABLED_BY_DEFAULT: bool = false;

// ---------------------------------------------------------------------------
// Contract capability registry constants (#416)
// ---------------------------------------------------------------------------

/// Version of the capability registry schema emitted by this release.
/// Bump on any breaking change to the registry payload shape.
pub const CAPABILITY_REGISTRY_SCHEMA_VERSION: u32 = 1;

/// Protocol version advertised by this release artifact. Must match the
/// deployed contract's reported version; mismatches are rejected.
pub const PROTOCOL_VERSION: &str = "1.0.0";

/// Expected build/artifact hash prefix (hex) of the deployed contract code.
/// Integrations compare the deployed code hash against this value and reject
/// mismatched deployments. Populated from the exact release artifact at build
/// time; the placeholder must be replaced before release.
pub const EXPECTED_CONTRACT_CODE_HASH: &str = "0000000000000000";

/// Length, in hex characters, of the contract code hash used for capability
/// registry verification.
pub const CONTRACT_CODE_HASH_HEX_LEN: usize = 16;

/// Maximum number of optional features advertised in a single capability
/// registry response.
pub const MAX_CAPABILITY_FEATURES: usize = 64;

/// Maximum length, in bytes, of a single capability feature identifier.
pub const MAX_CAPABILITY_FEATURE_LEN: usize = 64;

/// Maximum length, in bytes, of a capability registry entry-point name.
pub const MAX_CAPABILITY_ENTRYPOINT_LEN: usize = 128;

// ---------------------------------------------------------------------------
// Process / worker defaults
// ---------------------------------------------------------------------------

/// Default graceful-shutdown budget for HTTP and background workers.
pub const DEFAULT_SHUTDOWN_TIMEOUT_SECS: u64 = 30;

/// Default number of Stellar events projected per indexer batch. Chunking a
/// catch-up window keeps each transaction bounded; see
/// `docs/runbooks/worker.md` (`PREDIFI_INDEXER_MAX_BATCH_SIZE`).
pub const DEFAULT_INDEXER_MAX_BATCH_SIZE: usize = 500;

// ---------------------------------------------------------------------------
// JWT security constants (see backend/JWT_SECURITY_HARDENING.md)
// ---------------------------------------------------------------------------

/// Access-token lifetime in seconds (1 hour).
pub const JWT_ACCESS_TOKEN_EXPIRY_SECS: u64 = 3_600;
/// Refresh-token lifetime in seconds (7 days).
pub const JWT_REFRESH_TOKEN_EXPIRY_SECS: u64 = 7 * 24 * 3_600;
/// Minimum acceptable signing-secret length in bytes.
pub const JWT_SECRET_MIN_LENGTH: usize = 32;
/// Minimum plausible encoded JWT length in bytes.
pub const JWT_MIN_LENGTH: usize = 32;
/// Number of dot-separated parts in a compact JWS token.
pub const JWT_PARTS_COUNT: usize = 3;

// ---------------------------------------------------------------------------
// Rate limiting (see backend/RATE_LIMITING.md)
// ---------------------------------------------------------------------------

/// Process-wide default limiter period, in seconds.
pub const RATE_LIMIT_PERIOD_SECS: u64 = 60;
/// Process-wide default limiter burst size.
pub const RATE_LIMIT_BURST_SIZE: u32 = 100;

/// Cheapest tier (health, small lookups): burst / window seconds.
pub const RATE_LIMIT_LIGHT_BURST: u32 = 30;
pub const RATE_LIMIT_LIGHT_PERIOD_SECS: u64 = 10;
/// Read tier (list/detail endpoints).
pub const RATE_LIMIT_READ_BURST: u32 = 120;
pub const RATE_LIMIT_READ_PERIOD_SECS: u64 = 10;
/// Per-user tier (authenticated wallet actions).
pub const RATE_LIMIT_USER_BURST: u32 = 60;
pub const RATE_LIMIT_USER_PERIOD_SECS: u64 = 60;
/// Write tier (pool creation, stakes, claims).
pub const RATE_LIMIT_WRITE_BURST: u32 = 30;
pub const RATE_LIMIT_WRITE_PERIOD_SECS: u64 = 10;
/// Token tier (login/refresh brute-force protection).
pub const RATE_LIMIT_TOKEN_BURST: u32 = 10;
pub const RATE_LIMIT_TOKEN_PERIOD_SECS: u64 = 60;
/// WebSocket connection message tier.
pub const RATE_LIMIT_WS_BURST: u32 = 20;
pub const RATE_LIMIT_WS_PERIOD_SECS: u64 = 10;

// ---------------------------------------------------------------------------
// Request body size limits
// ---------------------------------------------------------------------------

/// Admin action bodies (log level, operational toggles).
pub const MAX_BODY_BYTES_ADMIN: usize = 4 * 1_024;
/// Token refresh / logout bodies.
pub const MAX_BODY_BYTES_TOKEN_REFRESH: usize = 4 * 1_024;
/// User interest list updates.
pub const MAX_BODY_BYTES_INTERESTS: usize = 8 * 1_024;
/// Portfolio export request bodies.
pub const MAX_BODY_BYTES_PORTFOLIO_EXPORT: usize = 8 * 1_024;
/// Pool creation payloads decoded from contract events.
pub const MAX_BODY_BYTES_POOL_CREATED: usize = 64 * 1_024;
/// Indexer event ingest payloads.
pub const MAX_BODY_BYTES_INDEXER_EVENT: usize = 64 * 1_024;
/// Tag attach/detach payloads.
pub const MAX_BODY_BYTES_TAGS: usize = 8 * 1_024;
/// Pool template create/update payloads.
pub const MAX_BODY_BYTES_POOL_TEMPLATE: usize = 64 * 1_024;

// ---------------------------------------------------------------------------
// Validated domain field bounds
// ---------------------------------------------------------------------------

/// Maximum length of a Stellar account address (`G...`, 56 chars).
pub const MAX_ADDRESS_LEN: usize = 56;
/// Maximum characters in a pool template's free-text name.
pub const MAX_TEMPLATE_TEXT_LEN: usize = 280;
/// Maximum characters in a pool template's description.
pub const MAX_TEMPLATE_DESCRIPTION_LEN: usize = 2_000;
/// Maximum template duration or recurrence interval, in seconds (365 days).
pub const MAX_TEMPLATE_SECONDS: i64 = 365 * 24 * 3_600;
/// Maximum zero-based pagination offset accepted by list endpoints.
pub const MAX_PAGE_OFFSET: i64 = 10_000;
/// Maximum template rows returned by one list query.
pub const MAX_TEMPLATES_PER_LIST: i64 = 100;
/// Maximum interest labels stored per user.
pub const MAX_INTERESTS_PER_USER: usize = 50;
/// Maximum characters in one interest label.
pub const MAX_INTEREST_LEN: usize = 64;
/// Maximum notification ids accepted by a read-state update.
pub const MAX_NOTIFICATION_IDS: usize = 100;
/// Maximum wallets accepted in one portfolio aggregation request.
pub const MAX_PORTFOLIO_WALLETS: usize = 10;
/// Maximum tags attached to a single pool.
pub const MAX_TAGS_PER_POOL: usize = 10;
/// Maximum characters in a single tag.
pub const MAX_TAG_LEN: usize = 32;
