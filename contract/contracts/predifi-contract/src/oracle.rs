//! Oracle domain: oracle registration, price feeds, price conditions and
//! oracle-driven pool resolution.

use soroban_sdk::{
    contractimpl, log, xdr::ToXdr, Address, Bytes, BytesN, Env, String, Symbol, Vec,
};

use crate::{
    DataKey, MarketState, OracleCallback, OracleInitEvent, OracleResolvedEvent,
    OracleWhitelistAddedEvent, OracleWhitelistRemovedEvent, Pool, PoolResolvedDiagEvent,
    PoolResolvedEvent, PredifiContract, PredifiContractArgs, PredifiContractClient, PredifiError,
    PriceConditionSetEvent, PriceFeedUpdatedEvent, PriceFeedsCleanedEvent, ResolutionConflictEvent,
    ResolutionEvidence, ResolutionEvidenceEvent, ResolutionVoteCastEvent,
    DEFAULT_MAX_ORACLE_FRESHNESS, DEFAULT_MIN_ORACLE_FRESHNESS,
    MarketOracleConfig, MarketOracleConfiguredEvent, OracleFreshnessBoundsSetEvent,
    SupportedFeedAddedEvent, SupportedFeedRemovedEvent,
    MAX_PRICE_CONDITION_MATCH_STEPS, MAX_PRICE_EXPONENT, MAX_TOLERANCE, MIN_PRICE_EXPONENT,
    PRICE_DECIMALS, UNRESOLVED_OUTCOME,
};

/// Rescale the provider integer `value * 10^expo` to `PRICE_DECIMALS` fixed
/// point. Returns `(scaled, inexact)`; when digits must be dropped the result is
/// truncated toward zero and `inexact` reports a non-zero remainder.
fn rescale_to_price_decimals(value: i128, expo: i32) -> Result<(i128, bool), PredifiError> {
    if !(MIN_PRICE_EXPONENT..=MAX_PRICE_EXPONENT).contains(&expo) {
        return Err(PredifiError::UnsupportedPriceExponent);
    }
    let shift = expo + PRICE_DECIMALS as i32;
    let factor = 10i128
        .checked_pow(shift.unsigned_abs())
        .ok_or(PredifiError::ArithmeticError)?;
    if shift >= 0 {
        let scaled = value
            .checked_mul(factor)
            .ok_or(PredifiError::ArithmeticError)?;
        Ok((scaled, false))
    } else {
        Ok((value / factor, value % factor != 0))
    }
}

/// Convert a provider `(price, confidence, expo)` reading (real value
/// `price * 10^expo`) to canonical `PRICE_DECIMALS` fixed point — the only
/// representation stored and compared against `PriceCondition.target_price`.
///
/// Rounding guarantees the normalized interval `[price - conf, price + conf]`
/// always contains the provider's interval:
/// - `price` is truncated toward zero (it is always positive);
/// - `confidence` is rounded up, plus one unit when truncating `price`
///   dropped a non-zero remainder.
///
/// # Errors
/// - `InvalidAmount` — `price <= 0` or `confidence < 0`.
/// - `UnsupportedPriceExponent` — `expo` outside
///   `[MIN_PRICE_EXPONENT, MAX_PRICE_EXPONENT]`, or a price finer than
///   `10^-PRICE_DECIMALS` that would normalize to zero.
/// - `ArithmeticError` — scaling overflows `i128`.
pub(crate) fn normalize_price_feed(
    price: i128,
    confidence: i128,
    expo: i32,
) -> Result<(i128, i128), PredifiError> {
    if price <= 0 || confidence < 0 {
        return Err(PredifiError::InvalidAmount);
    }
    let (norm_price, price_inexact) = rescale_to_price_decimals(price, expo)?;
    if norm_price == 0 {
        return Err(PredifiError::UnsupportedPriceExponent);
    }
    let (mut norm_confidence, confidence_inexact) = rescale_to_price_decimals(confidence, expo)?;
    for widen in [confidence_inexact, price_inexact] {
        if widen {
            norm_confidence = norm_confidence
                .checked_add(1)
                .ok_or(PredifiError::ArithmeticError)?;
        }
    }
    Ok((norm_price, norm_confidence))
}

/// A single archived oracle provider vector used for deterministic regression
/// testing of price normalization and condition matching.
///
/// Vectors are stored as `(price, confidence, expo, expected_price,
/// expected_confidence)` tuples. The expected values are the canonical
/// `PRICE_DECIMALS` fixed-point results of [`normalize_price_feed`].
///
/// Provenance: each vector is derived from a redacted provider response
/// (Pyth `(price, conf, expo)` triple) captured from a reviewed source. No
/// raw provider payloads are stored on-chain; only the redacted numeric
/// fields and expected normalized values are archived.
///
/// Update review requirements: any change to this corpus must be reviewed by
/// at least one oracle-domain maintainer and accompanied by a test update in
/// both the contract and backend test suites. The update must not alter
/// previously archived vectors; new vectors are appended.
pub(crate) const ARCHIVED_ORACLE_VECTORS: &[(i128, i128, i32, i128, i128)] = &[
    // Valid: exact exponent match, no rescaling.
    (300_000_000_000, 1_000_000, -8, 300_000_000_000, 1_000_000),
    // Valid: positive exponent, scaled up.
    (3_000, 10, -5, 300_000_000_000, 1_000_000),
    // Valid: negative exponent, truncated toward zero.
    (3_000_000_000_000_000, 1_000_000_000, -14, 300_000_000_000, 1_000_000),
    // Boundary: zero confidence accepted.
    (300_000_000_000, 0, -8, 300_000_000_000, 0),
    // Boundary: minimum exponent.
    (1, 0, MIN_PRICE_EXPONENT, 0, 0),
];

/// Archived malformed oracle provider vectors. Each entry is
/// `(price, confidence, expo)` and must be rejected by
/// [`normalize_price_feed`] with the documented error.
pub(crate) const ARCHIVED_MALFORMED_ORACLE_VECTORS: &[(i128, i128, i32)] = &[
    // Non-positive price.
    (0, 0, -8),
    (-1, 0, -8),
    // Negative confidence.
    (300_000_000_000, -1, -8),
    // Exponent out of range.
    (300_000_000_000, 0, MAX_PRICE_EXPONENT + 1),
    (300_000_000_000, 0, MIN_PRICE_EXPONENT - 1),
    // Price finer than 10^-PRICE_DECIMALS normalizes to zero.
    (1, 0, -20),
];

/// Archived stale oracle provider vectors. Each entry is
/// `(timestamp, expires_at, max_price_age)` and must be rejected by
/// [`PredifiContract::require_fresh_price_feed`] when the ledger time is
/// `expires_at + 1`.
pub(crate) const ARCHIVED_STALE_ORACLE_VECTORS: &[(u64, u64, u64)] = &[
    // Expired feed.
    (100, 200, 50),
    // Stale feed: within expiry but older than max_price_age.
    (100, 10_000, 50),
];

/// Archived boundary oracle provider vectors for condition matching. Each
/// entry is `(price, confidence, target_price, comparison_op, tolerance_bps,
/// expected_outcome)`.
pub(crate) const ARCHIVED_BOUNDARY_ORACLE_VECTORS: &[(i128, i128, i128, u32, u32, u32)] = &[
    // Equal: exact match, zero confidence.
    (300_000_000_000, 0, 300_000_000_000, 0, 0, 1),
    // Equal: interval fully inside tolerance.
    (300_000_000_000, 1_000_000, 300_000_000_000, 0, 100, 1),
    // Greater: interval fully above target.
    (300_000_000_000, 0, 299_000_000_000, 1, 0, 1),
    // Less: interval fully below target.
    (300_000_000_000, 0, 301_000_000_000, 2, 0, 1),
];

#[contractimpl]
impl PredifiContract {
    /// Add an oracle address to the trusted oracle whitelist. Caller must have Admin role (0).
    pub fn add_oracle(
        env: Env,
        admin: Address,
        oracle_address: Address,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "add_oracle")?;

        let key = DataKey::OracleWl(oracle_address.clone());
        env.storage().persistent().set(&key, &true);
        Self::extend_persistent(&env, &key);

        let list_key = DataKey::OracleWhitelist;
        let mut whitelist: Vec<Address> = env
            .storage()
            .persistent()
            .get(&list_key)
            .unwrap_or_else(|| Vec::new(&env));

        if !whitelist.contains(&oracle_address) {
            whitelist.push_back(oracle_address.clone());
            env.storage().persistent().set(&list_key, &whitelist);
            Self::extend_persistent(&env, &list_key);
        }

        OracleWhitelistAddedEvent {
            admin,
            oracle: oracle_address,
        }
        .publish(&env);

        Ok(())
    }

    /// Remove an oracle address from the trusted oracle whitelist. Caller must have Admin role (0).
    pub fn remove_oracle(
        env: Env,
        admin: Address,
        oracle_address: Address,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "remove_oracle")?;

        let key = DataKey::OracleWl(oracle_address.clone());
        env.storage().persistent().remove(&key);

        let list_key = DataKey::OracleWhitelist;
        let whitelist: Vec<Address> = env
            .storage()
            .persistent()
            .get(&list_key)
            .unwrap_or_else(|| Vec::new(&env));

        let mut new_whitelist = Vec::new(&env);
        for oracle in whitelist.iter() {
            if oracle.clone() != oracle_address {
                new_whitelist.push_back(oracle);
            }
        }

        env.storage().persistent().set(&list_key, &new_whitelist);
        Self::extend_persistent(&env, &list_key);

        OracleWhitelistRemovedEvent {
            admin,
            oracle: oracle_address,
        }
        .publish(&env);

        Ok(())
    }

    /// Initialize the oracle configuration. Only callable by Admin (role 0).
    ///
    /// `min_confidence_ratio` is the protocol confidence policy: the widest
    /// accepted `confidence / price` ratio, in bps, for a feed used by
    /// `resolve_pool_from_price` (0 accepts only exact prices).
    ///
    /// # Errors
    /// - `InvalidData`   – `max_price_age` is 0 (every feed would be immediately stale).
    /// - `InvalidFeeBps` – `min_confidence_ratio` exceeds 10 000 bps (100 %).
    pub fn init_oracle(
        env: Env,
        admin: Address,
        pyth_contract: Address,
        max_price_age: u64,
        min_confidence_ratio: u32,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "init_oracle")?;

        if max_price_age == 0 {
            return Err(PredifiError::InvalidData);
        }
        if min_confidence_ratio > 10_000 {
            return Err(PredifiError::InvalidFeeBps);
        }

        env.storage().persistent().set(
            &DataKey::OracleConfig,
            &(pyth_contract.clone(), max_price_age, min_confidence_ratio),
        );
        Self::extend_persistent(&env, &DataKey::OracleConfig);

        OracleInitEvent {
            admin,
            pyth_contract,
            max_price_age,
            min_confidence_ratio,
        }
        .publish(&env);

        Ok(())
    }

    /// Return the maximum accepted age (seconds) of a price feed read, if the
    /// oracle is initialised. Reads older than this are rejected with
    /// `PriceStale` during price-based resolution.
    pub fn get_max_price_age(env: Env) -> Option<u64> {
        Self::get_oracle_config(env).map(|(_, max_price_age, _)| max_price_age)
    }

    /// Return the current oracle configuration, if initialised.
    pub fn get_oracle_config(env: Env) -> Option<(Address, u64, u32)> {
        env.storage()
            .persistent()
            .get::<DataKey, (Address, u64, u32)>(&DataKey::OracleConfig)
    }

    /// Add a supported feed identifier to the governed registry. Caller must have Admin role (0).
    pub fn add_supported_feed(
        env: Env,
        admin: Address,
        feed_id: Symbol,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "add_supported_feed")?;

        let key = DataKey::SupportedFeed(feed_id.clone());
        env.storage().persistent().set(&key, &true);
        Self::extend_persistent(&env, &key);

        let list_key = DataKey::SupportedFeedList;
        let mut list: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&list_key)
            .unwrap_or_else(|| Vec::new(&env));

        if !list.contains(&feed_id) {
            list.push_back(feed_id.clone());
            env.storage().persistent().set(&list_key, &list);
            Self::extend_persistent(&env, &list_key);
        }

        SupportedFeedAddedEvent { admin, feed_id }.publish(&env);

        Ok(())
    }

    /// Remove a supported feed identifier from the governed registry. Caller must have Admin role (0).
    pub fn remove_supported_feed(
        env: Env,
        admin: Address,
        feed_id: Symbol,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "remove_supported_feed")?;

        let key = DataKey::SupportedFeed(feed_id.clone());
        env.storage().persistent().remove(&key);

        let list_key = DataKey::SupportedFeedList;
        let list: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&list_key)
            .unwrap_or_else(|| Vec::new(&env));

        let mut new_list = Vec::new(&env);
        for item in list.iter() {
            if item != feed_id {
                new_list.push_back(item);
            }
        }

        env.storage().persistent().set(&list_key, &new_list);
        Self::extend_persistent(&env, &list_key);

        SupportedFeedRemovedEvent { admin, feed_id }.publish(&env);

        Ok(())
    }

    /// Query whether a feed identifier is supported by governance.
    pub fn is_feed_supported(env: Env, feed_id: Symbol) -> bool {
        env.storage()
            .persistent()
            .get::<DataKey, bool>(&DataKey::SupportedFeed(feed_id))
            .unwrap_or(false)
    }

    /// Return all governed supported feed identifiers.
    pub fn get_supported_feeds(env: Env) -> Vec<Symbol> {
        env.storage()
            .persistent()
            .get(&DataKey::SupportedFeedList)
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Configure protocol-wide bounds for market oracle freshness policy. Caller must have Admin role (0).
    pub fn set_oracle_freshness_bounds(
        env: Env,
        admin: Address,
        min_freshness: u64,
        max_freshness: u64,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "set_oracle_freshness_bounds")?;

        if min_freshness == 0 || min_freshness > max_freshness {
            return Err(PredifiError::InvalidData);
        }

        let key = DataKey::OracleFreshnessBounds;
        env.storage()
            .persistent()
            .set(&key, &(min_freshness, max_freshness));
        Self::extend_persistent(&env, &key);

        OracleFreshnessBoundsSetEvent {
            admin,
            min_freshness,
            max_freshness,
        }
        .publish(&env);

        Ok(())
    }

    /// Return the active freshness bounds `(min_freshness, max_freshness)` in seconds.
    pub fn get_oracle_freshness_bounds(env: Env) -> (u64, u64) {
        env.storage()
            .persistent()
            .get(&DataKey::OracleFreshnessBounds)
            .unwrap_or((DEFAULT_MIN_ORACLE_FRESHNESS, DEFAULT_MAX_ORACLE_FRESHNESS))
    }

    /// Validate that a MarketOracleConfig satisfies governed supported identifiers and bounds.
    pub fn validate_market_oracle_config(
        env: &Env,
        config: &MarketOracleConfig,
    ) -> Result<(), PredifiError> {
        // Validate oracle identity is on trusted whitelist
        if !Self::is_oracle_whitelisted(env, &config.oracle) {
            return Err(PredifiError::Unauthorized);
        }

        // Validate feed identifier is supported
        if !Self::is_feed_supported(env.clone(), config.feed_id.clone()) {
            return Err(PredifiError::UnsupportedFeed);
        }

        // Validate freshness bounds
        if config.max_staleness_seconds == 0 {
            return Err(PredifiError::InvalidFreshness);
        }

        let (min_freshness, max_freshness) = Self::get_oracle_freshness_bounds(env.clone());
        if config.max_staleness_seconds < min_freshness
            || config.max_staleness_seconds > max_freshness
        {
            return Err(PredifiError::InvalidFreshness);
        }

        Ok(())
    }

    /// Read the governed oracle configuration for a market.
    pub fn get_market_oracle_config(env: Env, pool_id: u64) -> Option<MarketOracleConfig> {
        env.storage()
            .persistent()
            .get(&DataKey::MarketOracleConfig(pool_id))
    }

    /// Explicitly configure market oracle configuration if not already set.
    ///
    /// Caller must be Admin (0) or Operator (1). Once set, configuration is IMMUTABLE.
    pub fn set_market_oracle_config(
        env: Env,
        caller: Address,
        pool_id: u64,
        config: MarketOracleConfig,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        caller.require_auth();

        let is_admin = Self::require_admin_role(&env, &caller, "set_market_oracle_config").is_ok();
        let is_operator = Self::require_role(&env, &caller, 1).is_ok();
        if !is_admin && !is_operator {
            return Err(PredifiError::Unauthorized);
        }

        let pool_key = DataKey::Pool(pool_id);
        if !env.storage().persistent().has(&pool_key) {
            return Err(PredifiError::PoolNotFound);
        }

        let oracle_key = DataKey::MarketOracleConfig(pool_id);
        if env.storage().persistent().has(&oracle_key) {
            return Err(PredifiError::ConfigurationImmutable);
        }

        Self::validate_market_oracle_config(&env, &config)?;

        env.storage().persistent().set(&oracle_key, &config);
        Self::extend_persistent(&env, &oracle_key);

        MarketOracleConfiguredEvent {
            pool_id,
            oracle: config.oracle,
            feed_id: config.feed_id,
            max_staleness_seconds: config.max_staleness_seconds,
        }
        .publish(&env);

        Ok(())
    }

    /// Set a price-based condition for automated pool resolution.
    /// Only callable by Operator (role 1).
    ///
    /// `target_price` is in canonical `PRICE_DECIMALS` fixed point (see
    /// [`normalize_price_feed`]), e.g. `3_000.00 USD` = `300_000_000_000`.
    pub fn set_price_condition(
        env: Env,
        operator: Address,
        pool_id: u64,
        feed_pair: Symbol,
        target_price: i128,
        operator_type: u32,
        tolerance_bps: u32,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        operator.require_auth();
        Self::require_role(&env, &operator, 1)?; // Role Operator

        if target_price <= 0 {
            return Err(PredifiError::InvalidTargetPrice);
        }

        Self::validate_price_condition_match_params(operator_type, tolerance_bps)?;

        let pool_key = DataKey::Pool(pool_id);
        if !env.storage().persistent().has(&pool_key) {
            return Err(PredifiError::PoolNotFound);
        }

        // If market has explicit oracle config, price condition feed must match
        if let Some(market_cfg) = Self::get_market_oracle_config(env.clone(), pool_id) {
            if feed_pair != market_cfg.feed_id {
                return Err(PredifiError::InvalidData);
            }
        }

        let condition_key = DataKey::PriceCondition(pool_id);
        env.storage().persistent().set(
            &condition_key,
            &(
                feed_pair.clone(),
                target_price,
                operator_type,
                tolerance_bps,
            ),
        );
        Self::extend_persistent(&env, &condition_key);

        // Issue #1142: emit event for consistency with other setter functions.
        PriceConditionSetEvent {
            pool_id,
            feed_pair,
            target_price,
            operator: operator_type,
            tolerance_bps,
        }
        .publish(&env);

        Ok(())
    }

    /// Maximum allowed price deviation as a multiplier of the previous price.
    /// Prevents flash loan attacks and oracle manipulation where an attacker
    /// submits a wildly different price to influence resolution outcomes.
    /// Set to 5x (500%) to accommodate volatile crypto assets while still
    /// catching extreme manipulation.
    const MAX_PRICE_DEVIATION_MULTIPLIER: i128 = 5;

    /// Minimum confidence ratio in basis points for price updates.
    /// If the confidence/price ratio exceeds this, the update is rejected.
    const MIN_CONFIDENCE_RATIO_BPS: u32 = 500; // 5%

    /// Update price feed data from an external oracle.
    /// Only callable by authorized oracles.
    ///
    /// `price` and `confidence` must already be in canonical `PRICE_DECIMALS`
    /// fixed point; this is `update_price_feed_with_expo` with exponent `-8`.
    pub fn update_price_feed(
        env: Env,
        oracle: Address,
        feed_pair: Symbol,
        price: i128,
        confidence: i128,
        timestamp: u64,
        expires_at: u64,
    ) -> Result<(), PredifiError> {
        Self::update_price_feed_with_expo(
            env,
            oracle,
            feed_pair,
            price,
            confidence,
            -(PRICE_DECIMALS as i32),
            timestamp,
            expires_at,
        )
    }

    /// Update price feed data from a provider reading expressed as
    /// `price * 10^expo` (e.g. a Pyth `(price, conf, expo)` triple).
    /// Only callable by authorized oracles.
    ///
    /// The reading is converted with [`normalize_price_feed`] before any
    /// validation, deviation check or storage, so feeds published with
    /// different exponents compare identically.
    pub fn update_price_feed_with_expo(
        env: Env,
        oracle: Address,
        feed_pair: Symbol,
        price: i128,
        confidence: i128,
        expo: i32,
        timestamp: u64,
        expires_at: u64,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        oracle.require_auth();

        if !Self::is_oracle_whitelisted(&env, &oracle) {
            return Err(PredifiError::Unauthorized);
        }
        // Signed oracle payloads (issue #405) are verified through
        // `verify_signed_oracle_payload`; whitelisted oracle updates remain
        // supported unchanged.

        // Security: reject prices with a future or current timestamp — the
        // timestamp must be strictly in the past to prevent oracle manipulation
        // via pre-dated or same-ledger price injections.
        if timestamp >= env.ledger().timestamp() {
            return Err(PredifiError::InvalidData);
        }

        // expires_at must be after the timestamp
        if expires_at <= timestamp {
            return Err(PredifiError::InvalidData);
        }

        // Price must be positive
        if price <= 0 {
            return Err(PredifiError::InvalidAmount);
        }

        // Confidence must be non-negative
        if confidence < 0 {
            return Err(PredifiError::InvalidAmount);
        }

        let (price, confidence) = normalize_price_feed(price, confidence, expo)?;

        let feed_key = DataKey::PriceFeed(feed_pair.clone());

        // Price deviation protection: check against previous price to prevent
        // flash loan manipulation. If the new price deviates excessively from
        // the last recorded price, reject the update.
        if let Some((prev_price, _, _, _)) = env
            .storage()
            .persistent()
            .get::<DataKey, (i128, i128, u64, u64)>(&feed_key)
        {
            let (lower, upper) = if prev_price > 0 {
                let lower = prev_price
                    .checked_div(Self::MAX_PRICE_DEVIATION_MULTIPLIER)
                    .ok_or(PredifiError::ArithmeticError)?;
                let upper = prev_price
                    .checked_mul(Self::MAX_PRICE_DEVIATION_MULTIPLIER)
                    .ok_or(PredifiError::ArithmeticError)?;
                (lower, upper)
            } else {
                (i128::MIN, i128::MAX)
            };
            if price < lower || price > upper {
                return Err(PredifiError::InvalidData);
            }
        }

        env.storage()
            .persistent()
            .set(&feed_key, &(price, confidence, timestamp, expires_at));
        Self::extend_persistent(&env, &feed_key);

        // Track feed pair for cleanup
        let mut list: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&DataKey::PriceFeedList)
            .unwrap_or_else(|| Vec::new(&env));
        if !list.contains(feed_pair.clone()) {
            list.push_back(feed_pair.clone());
            env.storage()
                .persistent()
                .set(&DataKey::PriceFeedList, &list);
        }

        // Emit event so off-chain monitors and indexers can track price updates.
        PriceFeedUpdatedEvent {
            oracle,
            feed_pair,
            price,
            confidence,
            timestamp,
            expires_at,
        }
        .publish(&env);

        Ok(())
    }

    /// Remove all expired price feeds from storage. Permissionless.
    ///
    /// Returns the number of feeds removed.
    pub fn cleanup_expired_feeds(env: Env) -> u32 {
        let current_time = env.ledger().timestamp();

        let list: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&DataKey::PriceFeedList)
            .unwrap_or_else(|| Vec::new(&env));

        let mut remaining: Vec<Symbol> = Vec::new(&env);
        let mut removed: u32 = 0;

        for i in 0..list.len() {
            let pair = list.get(i).unwrap();
            let expired = env
                .storage()
                .persistent()
                .get::<DataKey, (i128, i128, u64, u64)>(&DataKey::PriceFeed(pair.clone()))
                .map(|(_, _, _, expires_at)| expires_at < current_time)
                .unwrap_or(true);

            if expired {
                env.storage().persistent().remove(&DataKey::PriceFeed(pair));
                removed += 1;
            } else {
                remaining.push_back(pair);
            }
        }

        env.storage()
            .persistent()
            .set(&DataKey::PriceFeedList, &remaining);

        PriceFeedsCleanedEvent {
            feeds_removed: removed,
            timestamp: current_time,
        }
        .publish(&env);

        removed
    }

    /// Load the current price, confidence and timestamps for the configured feed.
    ///
    /// This intentionally preserves the previous missing-feed behavior:
    /// callers panic with "Feed not found" when the feed has not been updated.
    fn load_price_feed_for_resolution(env: &Env, feed_pair: Symbol) -> (i128, i128, u64, u64) {
        env.storage()
            .persistent()
            .get(&DataKey::PriceFeed(feed_pair))
            .expect("Feed not found")
    }

    /// Reject feeds whose confidence interval is wider than the protocol policy
    /// (`confidence * 10_000 > price * min_confidence_ratio`). The boundary
    /// itself is accepted.
    fn require_confidence_within_policy(
        env: &Env,
        price: i128,
        confidence: i128,
    ) -> Result<(), PredifiError> {
        let (_pyth_contract, _max_price_age, max_confidence_bps) =
            Self::get_oracle_config(env.clone()).ok_or(PredifiError::OracleNotInitialized)?;
        let width = confidence
            .checked_mul(MAX_TOLERANCE as i128)
            .ok_or(PredifiError::ArithmeticError)?;
        let allowed = price
            .checked_mul(max_confidence_bps as i128)
            .ok_or(PredifiError::ArithmeticError)?;
        if width > allowed {
            return Err(PredifiError::PriceConfidenceTooWide);
        }
        Ok(())
    }

    #[allow(dead_code)]
    fn require_fresh_price_feed(
        env: &Env,
        timestamp: u64,
        expires_at: u64,
    ) -> Result<(), PredifiError> {
        let current_time = env.ledger().timestamp();

        // Check if price has expired
        if current_time > expires_at {
            return Err(PredifiError::PriceDataInvalid);
        }

        // Check if price is within the oracle's max_price_age limit
        let (_pyth_contract, max_price_age, _min_confidence_ratio) =
            Self::get_oracle_config(env.clone()).ok_or(PredifiError::OracleNotInitialized)?;

        if current_time > timestamp.saturating_add(max_price_age) {
            return Err(PredifiError::PriceStale);
        }

        Ok(())
    }

    fn require_fresh_price_feed_for_pool(
        env: &Env,
        pool_id: u64,
        timestamp: u64,
        expires_at: u64,
    ) -> Result<(), PredifiError> {
        let current_time = env.ledger().timestamp();

        // Check if price has expired
        if current_time > expires_at {
            return Err(PredifiError::PriceDataInvalid);
        }

        // If market has explicit governed oracle config, enforce market-specific freshness policy
        if let Some(market_cfg) = Self::get_market_oracle_config(env.clone(), pool_id) {
            if current_time > timestamp.saturating_add(market_cfg.max_staleness_seconds) {
                return Err(PredifiError::PriceStale);
            }
        } else {
            // Fallback for unconfigured legacy pools
            let (_pyth_contract, max_price_age, _min_confidence_ratio) =
                Self::get_oracle_config(env.clone()).ok_or(PredifiError::OracleNotInitialized)?;

            if current_time > timestamp.saturating_add(max_price_age) {
                return Err(PredifiError::PriceStale);
            }
        }

        Ok(())
    }

    fn load_price_resolution_condition(
        env: &Env,
        pool_id: u64,
    ) -> Result<(Symbol, i128, u32, u32), PredifiError> {
        let condition_key = DataKey::PriceCondition(pool_id);
        env.storage()
            .persistent()
            .get(&condition_key)
            .ok_or(PredifiError::PriceConditionNotSet)
    }

    fn validate_price_condition_match_params(
        comparison_op: u32,
        tolerance_bps: u32,
    ) -> Result<(), PredifiError> {
        if comparison_op > 2 || tolerance_bps > MAX_TOLERANCE {
            return Err(PredifiError::InvalidData);
        }

        Ok(())
    }

    fn price_tolerance_amount(
        target_price: i128,
        tolerance_bps: u32,
    ) -> Result<i128, PredifiError> {
        target_price
            .checked_mul(tolerance_bps as i128)
            .and_then(|amount| amount.checked_div(MAX_TOLERANCE as i128))
            .ok_or(PredifiError::ArithmeticError)
    }

    /// Match a stored price condition in a fixed, explicitly bounded number of checks.
    ///
    /// Operators: 0=Equal, 1=Greater, 2=Less. Outcome: 0=No, 1=Yes.
    ///
    /// The whole confidence interval `[price - confidence, price + confidence]`
    /// must fall on one side of the condition: the outcome is Yes only if every
    /// price in it meets the condition, No only if none does. Otherwise the
    /// interval crosses the boundary and `PriceConfidenceTooWide` is returned
    /// so resolution is deferred. With `confidence == 0` this is the
    /// plain point comparison.
    pub(crate) fn price_resolution_outcome(
        price: i128,
        confidence: i128,
        target_price: i128,
        comparison_op: u32,
        tolerance_bps: u32,
    ) -> Result<u32, PredifiError> {
        Self::validate_price_condition_match_params(comparison_op, tolerance_bps)?;

        let tolerance_amount = Self::price_tolerance_amount(target_price, tolerance_bps)?;
        let lower_bound = target_price
            .checked_sub(tolerance_amount)
            .ok_or(PredifiError::ArithmeticError)?;
        let upper_bound = target_price
            .checked_add(tolerance_amount)
            .ok_or(PredifiError::ArithmeticError)?;

        let low = price
            .checked_sub(confidence)
            .ok_or(PredifiError::ArithmeticError)?;
        let high = price
            .checked_add(confidence)
            .ok_or(PredifiError::ArithmeticError)?;

        // (every price in the interval meets the condition, none does)
        let mut steps = 0u32;
        let (all_met, none_met) = match comparison_op {
            0 => {
                steps += 2;
                (
                    low >= lower_bound && high <= upper_bound,
                    high < lower_bound || low > upper_bound,
                )
            }
            1 => {
                steps += 1;
                (low > upper_bound, high <= upper_bound)
            }
            2 => {
                steps += 1;
                (high < lower_bound, low >= lower_bound)
            }
            _ => return Err(PredifiError::InvalidData),
        };
        if !all_met && !none_met {
            return Err(PredifiError::PriceConfidenceTooWide);
        }
        let condition_met = all_met;

        steps += 2;
        if steps > MAX_PRICE_CONDITION_MATCH_STEPS {
            return Err(PredifiError::RateLimitOrSuspiciousActivity);
        }

        Ok(if condition_met { 1 } else { 0 })
    }

    /// Load the pool and validate all non-outcome preconditions for price resolution.
    fn load_resolvable_price_pool(
        env: &Env,
        pool_id: u64,
    ) -> Result<(DataKey, Pool), PredifiError> {
        let pool_key = DataKey::Pool(pool_id);
        let pool: Pool = env
            .storage()
            .persistent()
            .get(&pool_key)
            .expect("Pool not found");

        Self::validate_pool_invariants(&pool);

        if pool.state != MarketState::Active {
            return Err(PredifiError::InvalidPoolState);
        }

        let current_time = env.ledger().timestamp();
        let config = Self::get_config(env);

        if current_time < pool.end_time.saturating_add(config.resolution_delay) {
            return Err(PredifiError::ResolutionDelayNotMet);
        }

        Ok((pool_key, pool))
    }

    fn validate_price_resolution_outcome(
        env: &Env,
        pool_id: u64,
        outcome: u32,
        options_count: u32,
    ) -> Result<(), PredifiError> {
        if outcome >= options_count {
            log!(
                env,
                "resolve_pool_from_price rejected: outcome is out of bounds",
                pool_id,
                outcome,
                options_count
            );
            return Err(PredifiError::InvalidOutcome);
        }

        if outcome == UNRESOLVED_OUTCOME {
            log!(
                env,
                "resolve_pool_from_price rejected: outcome cannot be sentinel value",
                pool_id,
                outcome
            );
            return Err(PredifiError::InvalidOutcome);
        }

        Ok(())
    }

    fn persist_price_resolution(
        env: &Env,
        pool_key: &DataKey,
        pool_id: u64,
        mut pool: Pool,
        outcome: u32,
        evidence: ResolutionEvidence,
    ) {
        pool.state = MarketState::Resolved;
        pool.outcome = outcome;
        pool.fee_bps = Self::calculate_dynamic_fee(env, pool_id, &pool);
        pool.resolution_timestamp = Some(env.ledger().timestamp()); // Record resolution time

        env.storage().persistent().set(pool_key, &pool);
        Self::bump_ttl(env, pool_key);
        Self::open_challenge_window(env, pool_id, outcome);

        // Persist the verifiable evidence commitment alongside the pool so
        // auditors can later re-derive the decision via `get_resolution_evidence`.
        let evidence_key = DataKey::ResolutionEvidence(pool_id);
        let evidence_hash = env
            .crypto()
            .sha256(&evidence.clone().to_xdr(env))
            .to_bytes();
        env.storage().persistent().set(&evidence_key, &evidence);
        Self::bump_ttl(env, &evidence_key);

        PoolResolvedEvent {
            pool_id,
            operator: env.current_contract_address(),
            outcome,
        }
        .publish(env);

        ResolutionEvidenceEvent {
            pool_id,
            feed_pair: evidence.feed_pair,
            price: evidence.price,
            feed_timestamp: evidence.feed_timestamp,
            comparison_op: evidence.comparison_op,
            target_price: evidence.target_price,
            tolerance_bps: evidence.tolerance_bps,
            outcome: evidence.outcome,
            evidence_hash,
        }
        .publish(env);
    }

    /// Automatically resolve a pool based on its configured price condition.
    /// Anyone can trigger this once the pool's end time and resolution delay have passed.
    ///
    /// # Errors (confidence policy)
    /// - `PriceConfidenceTooWide` — `confidence / price` exceeds the oracle's
    ///   `min_confidence_ratio`, or the confidence interval crosses the
    ///   condition boundary. The pool stays `Active`; retry once a tighter
    ///   price is published.
    pub fn resolve_pool_from_price(env: Env, pool_id: u64) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;

        let (feed_pair, target_price, comparison_op, tolerance_bps) =
            Self::load_price_resolution_condition(&env, pool_id)?;
        if let Some(market_cfg) = Self::get_market_oracle_config(env.clone(), pool_id) {
            if feed_pair != market_cfg.feed_id {
                return Err(PredifiError::InvalidData);
            }
        }

        let (price, confidence, timestamp, expires_at) =
            Self::load_price_feed_for_resolution(&env, feed_pair.clone());
        Self::require_fresh_price_feed_for_pool(&env, pool_id, timestamp, expires_at)?;
        // Signed-payload verification path (issue #405) is available via
        // `verify_signed_oracle_payload`; price-feed resolution keeps its
        // existing behavior for backwards compatibility.
        Self::require_confidence_within_policy(&env, price, confidence)?;

        let outcome = Self::price_resolution_outcome(
            price,
            confidence,
            target_price,
            comparison_op,
            tolerance_bps,
        )?;
        let (pool_key, pool) = Self::load_resolvable_price_pool(&env, pool_id)?;
        Self::validate_price_resolution_outcome(&env, pool_id, outcome, pool.options_count)?;
        Self::persist_price_resolution(
            &env,
            &pool_key,
            pool_id,
            pool,
            outcome,
            ResolutionEvidence {
                feed_pair,
                price,
                feed_timestamp: timestamp,
                comparison_op,
                target_price,
                tolerance_bps,
                outcome,
            },
        );

        Ok(())
    }

    /// Read the verifiable evidence commitment recorded at price-feed
    /// resolution, if any.
    ///
    /// Returns `None` for pools that have not been resolved through
    /// `resolve_pool_from_price` (unresolved pools and pools resolved via
    /// operator/oracle voting carry no feed observation). The returned record
    /// is the preimage committed by the `resolution_evidence` event: auditors
    /// recompute `sha256(record.to_xdr(env))` and compare it against the
    /// emitted `evidence_hash`, then re-derive `outcome` from the stored
    /// observation and rule.
    pub fn get_resolution_evidence(env: Env, pool_id: u64) -> Option<ResolutionEvidence> {
        env.storage()
            .persistent()
            .get(&DataKey::ResolutionEvidence(pool_id))
    }

    // ------------------------------------------------------------------
    // Issue #404: opt-in bonded oracle participation and slashing economics
    // ------------------------------------------------------------------
    //
    // Design summary (see docs/oracle-bonding.md):
    //
    // * Participation is strictly opt-in. Legacy (unbonded) oracles keep
    //   working exactly as before: `oracle_resolve` only enforces bond
    //   requirements when the oracle has opted in via `opt_in_oracle_bond`
    //   or when the protocol-wide `OracleBondPolicy.require_bond` flag is set
    //   by governance. Migration is therefore non-breaking: existing oracles
    //   are untouched until they explicitly opt in.
    //
    // * Bond accounting invariants:
    //     - `bonded[oracle]` is the oracle's free (unlocked) bond.
    //     - `locked[oracle]` is the bond locked against open fault claims.
    //     - `slashed_total` is monotonically non-decreasing.
    //     - Conservation: for every oracle,
    //         bonded + locked + slashed_from_oracle == deposited_total
    //       and globally
    //         sum(bonded) + sum(locked) + slashed_total + paid_rewards
    //           == sum(deposited_total).
    //     - Withdrawals can never touch `locked` funds.
    //
    // * Objective fault criteria (only mechanically checkable faults are
    //   slashable):
    //     - `FaultKind::InvalidOutcome` — the oracle voted an outcome that is
    //       out of range or the unresolved sentinel.
    //     - `FaultKind::ConflictingVote` — the oracle voted for two different
    //       outcomes on the same pool.
    //     - `FaultKind::StaleEvidence` — the oracle's resolution evidence
    //       references a feed observation older than the market's freshness
    //       policy at the time of resolution.
    //     - `FaultKind::DuplicateResolution` — the oracle attempted to resolve
    //       an already-resolved pool.
    //
    // * Evidence: a fault claim must carry a non-empty evidence digest
    //   (`Symbol`-free `String` of the canonical evidence hash) plus the
    //   pool id and the accused oracle. Claims are recorded on-chain so they
    //   can be audited and replayed.
    //
    // * Appeals: a slashed oracle may appeal within `appeal_window` seconds
    //   of the slash. An appeal locks the slashed amount in escrow; if the
    //   appeal is upheld by governance the slash is reversed (funds returned
    //   to `bonded`), otherwise the slash is finalized and the reward is paid
    //   to the reporter. Double-slash prevention: a claim can only be
    //   finalized once, and an oracle cannot be slashed twice for the same
    //   `(pool_id, fault_kind)` pair.

    /// Default appeal window (seconds) for a fault slash.
    const DEFAULT_ORACLE_APPEAL_WINDOW: u64 = 86_400; // 24h

    /// Default slash fraction in bps applied to the oracle's locked bond.
    const DEFAULT_ORACLE_SLASH_BPS: u32 = 1_000; // 10%

    /// Default reward fraction in bps of the slashed amount paid to reporter.
    const DEFAULT_ORACLE_REWARD_BPS: u32 = 5_000; // 50% of slashed amount

    /// Configure the protocol-wide oracle bond policy. Admin only.
    ///
    /// `require_bond` toggles whether unbonded oracles may resolve pools.
    /// Default is `false` so legacy oracles remain compatible.
    pub fn set_oracle_bond_policy(
        env: Env,
        admin: Address,
        require_bond: bool,
        min_bond: i128,
        slash_bps: u32,
        reward_bps: u32,
        appeal_window: u64,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "set_oracle_bond_policy")?;

        if min_bond < 0 {
            return Err(PredifiError::InvalidAmount);
        }
        if slash_bps > 10_000 || reward_bps > 10_000 {
            return Err(PredifiError::InvalidFeeBps);
        }
        if appeal_window == 0 {
            return Err(PredifiError::InvalidData);
        }

        let key = DataKey::OracleBondPolicy;
        env.storage().persistent().set(
            &key,
            &(require_bond, min_bond, slash_bps, reward_bps, appeal_window),
        );
        Self::extend_persistent(&env, &key);
    // ---------------------------------------------------------------------
    // Issue #405: signed oracle payload verification adapter
    // ---------------------------------------------------------------------

    /// Domain separator mixed into every signed oracle payload digest.
    const ORACLE_PAYLOAD_DOMAIN: &'static [u8] = b"predifi:oracle-payload:v1";

    /// Build the domain-separated digest that an oracle signer must sign for a
    /// payload. The digest commits to:
    /// - the domain separator (`predifi:oracle-payload:v1`),
    /// - the contract address (prevents cross-contract replay),
    /// - the network/chain id (prevents cross-network replay),
    /// - the feed/asset symbol (prevents cross-asset replay),
    /// - the payload timestamp and nonce (prevents stale/replayed payloads),
    /// - the payload bytes themselves.
    pub fn oracle_payload_digest(
        env: Env,
        feed_id: Symbol,
        timestamp: u64,
        nonce: u64,
        payload: Bytes,
    ) -> BytesN<32> {
        Self::build_oracle_payload_digest(&env, &feed_id, timestamp, nonce, &payload)
    }

    fn build_oracle_payload_digest(
        env: &Env,
        feed_id: &Symbol,
        timestamp: u64,
        nonce: u64,
        payload: &Bytes,
    ) -> BytesN<32> {
        let mut preimage = Bytes::new(env);
        preimage.append_slice(Self::ORACLE_PAYLOAD_DOMAIN);
        preimage.append_slice(&env.current_contract_address().to_xdr(env));
        preimage.append_slice(&env.ledger().network_id().to_xdr(env));
        preimage.append_slice(&feed_id.clone().to_xdr(env));
        preimage.append_slice(&timestamp.to_xdr(env));
        preimage.append_slice(&nonce.to_xdr(env));
        preimage.append_slice(payload);
        env.crypto().sha256(&preimage)
    }

    /// Add a trusted signer for signed oracle payloads. Caller must have Admin role (0).
    pub fn add_oracle_signer(
        env: Env,
        admin: Address,
        signer: BytesN<32>,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "add_oracle_signer")?;

        let key = DataKey::OracleSigner(signer.clone());
        env.storage().persistent().set(&key, &true);
        Self::extend_persistent(&env, &key);

        let list_key = DataKey::OracleSignerList;
        let mut list: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&list_key)
            .unwrap_or_else(|| Vec::new(&env));
        if !list.contains(&signer) {
            list.push_back(signer.clone());
            env.storage().persistent().set(&list_key, &list);
            Self::extend_persistent(&env, &list_key);
        }

        OracleSignerAddedEvent { admin, signer }.publish(&env);

        Ok(())
    }

    /// Read the oracle bond policy, falling back to safe defaults.
    pub fn get_oracle_bond_policy(env: Env) -> (bool, i128, u32, u32, u64) {
        env.storage()
            .persistent()
            .get(&DataKey::OracleBondPolicy)
            .unwrap_or((
                false,
                0,
                Self::DEFAULT_ORACLE_SLASH_BPS,
                Self::DEFAULT_ORACLE_REWARD_BPS,
                Self::DEFAULT_ORACLE_APPEAL_WINDOW,
            ))
    }

    /// Opt an oracle into the bonded participation model and deposit `amount`.
    ///
    /// Opt-in is idempotent: calling again tops up the bond. The oracle must
    /// already be whitelisted. Deposits are additive and never reduce locked
    /// funds.
    pub fn opt_in_oracle_bond(
        env: Env,
        oracle: Address,
        amount: i128,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        oracle.require_auth();

        if !Self::is_oracle_whitelisted(&env, &oracle) {
            return Err(PredifiError::Unauthorized);
        }
        if amount <= 0 {
            return Err(PredifiError::InvalidAmount);
        }

        let bonded_key = DataKey::OracleBond(oracle.clone());
        let bonded: i128 = env.storage().persistent().get(&bonded_key).unwrap_or(0);
        let new_bonded = bonded
            .checked_add(amount)
            .ok_or(PredifiError::ArithmeticError)?;
        env.storage().persistent().set(&bonded_key, &new_bonded);
        Self::extend_persistent(&env, &bonded_key);

        let deposited_key = DataKey::OracleBondDeposited(oracle.clone());
        let deposited: i128 = env.storage().persistent().get(&deposited_key).unwrap_or(0);
        let new_deposited = deposited
            .checked_add(amount)
            .ok_or(PredifiError::ArithmeticError)?;
        env.storage()
            .persistent()
            .set(&deposited_key, &new_deposited);
        Self::extend_persistent(&env, &deposited_key);

        let optin_key = DataKey::OracleBondOptIn(oracle.clone());
        env.storage().persistent().set(&optin_key, &true);
        Self::extend_persistent(&env, &optin_key);
    /// Remove a trusted signer for signed oracle payloads. Caller must have Admin role (0).
    pub fn remove_oracle_signer(
        env: Env,
        admin: Address,
        signer: BytesN<32>,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "remove_oracle_signer")?;

        let key = DataKey::OracleSigner(signer.clone());
        env.storage().persistent().remove(&key);

        let list_key = DataKey::OracleSignerList;
        let list: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&list_key)
            .unwrap_or_else(|| Vec::new(&env));
        let mut new_list = Vec::new(&env);
        for item in list.iter() {
            if item != signer {
                new_list.push_back(item);
            }
        }
        env.storage().persistent().set(&list_key, &new_list);
        Self::extend_persistent(&env, &list_key);

        OracleSignerRemovedEvent { admin, signer }.publish(&env);

        Ok(())
    }

    /// Withdraw free (unlocked) bond from an opted-in oracle.
    ///
    /// Locked funds (backing open fault claims) can never be withdrawn. If
    /// the protocol requires bonds, the remaining free bond must stay at or
    /// above `min_bond`.
    pub fn withdraw_oracle_bond(
        env: Env,
        oracle: Address,
        amount: i128,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        oracle.require_auth();

        if amount <= 0 {
            return Err(PredifiError::InvalidAmount);
        }

        let bonded_key = DataKey::OracleBond(oracle.clone());
        let bonded: i128 = env.storage().persistent().get(&bonded_key).unwrap_or(0);
        if bonded < amount {
            return Err(PredifiError::InsufficientBalance);
        }

        let (require_bond, min_bond, _, _, _) = Self::get_oracle_bond_policy(env.clone());
        let remaining = bonded
            .checked_sub(amount)
            .ok_or(PredifiError::ArithmeticError)?;
        if require_bond && remaining < min_bond {
            return Err(PredifiError::InvalidAmount);
        }

        env.storage().persistent().set(&bonded_key, &remaining);
        Self::extend_persistent(&env, &bonded_key);
    /// Rotate the active oracle signer set in a single governed call: the new
    /// signer is added and the old signer is removed. Caller must have Admin role (0).
    ///
    /// Rotation is additive-then-subtractive so that payloads signed by either
    /// signer remain valid only for the duration of the rotation transaction;
    /// after it returns, only the new signer is trusted.
    pub fn rotate_oracle_signer(
        env: Env,
        admin: Address,
        old_signer: BytesN<32>,
        new_signer: BytesN<32>,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "rotate_oracle_signer")?;

        if old_signer == new_signer {
            return Err(PredifiError::InvalidData);
        }

        let new_key = DataKey::OracleSigner(new_signer.clone());
        env.storage().persistent().set(&new_key, &true);
        Self::extend_persistent(&env, &new_key);

        let old_key = DataKey::OracleSigner(old_signer.clone());
        env.storage().persistent().remove(&old_key);

        let list_key = DataKey::OracleSignerList;
        let list: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&list_key)
            .unwrap_or_else(|| Vec::new(&env));
        let mut new_list = Vec::new(&env);
        for item in list.iter() {
            if item != old_signer && item != new_signer {
                new_list.push_back(item);
            }
        }
        new_list.push_back(new_signer.clone());
        env.storage().persistent().set(&list_key, &new_list);
        Self::extend_persistent(&env, &list_key);

        OracleSignerRotatedEvent {
            admin,
            old_signer,
            new_signer,
        }
        .publish(&env);

        Ok(())
    }

    /// Return an oracle's bond accounting snapshot:
    /// `(bonded, locked, deposited_total, slashed_total, opted_in)`.
    pub fn get_oracle_bond(env: Env, oracle: Address) -> (i128, i128, i128, i128, bool) {
        let bonded: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::OracleBond(oracle.clone()))
            .unwrap_or(0);
        let locked: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::OracleBondLocked(oracle.clone()))
            .unwrap_or(0);
        let deposited: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::OracleBondDeposited(oracle.clone()))
            .unwrap_or(0);
        let slashed: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::OracleBondSlashed(oracle.clone()))
            .unwrap_or(0);
        let opted_in: bool = env
            .storage()
            .persistent()
            .get(&DataKey::OracleBondOptIn(oracle.clone()))
            .unwrap_or(false);
        (bonded, locked, deposited, slashed, opted_in)
    }

    /// Return whether an oracle has opted into bonded participation.
    pub fn is_oracle_bonded(env: Env, oracle: Address) -> bool {
        env.storage()
            .persistent()
            .get(&DataKey::OracleBondOptIn(oracle))
            .unwrap_or(false)
    }

    /// Submit an objective fault claim against an oracle.
    ///
    /// `fault_kind` is one of the objective criteria documented above
    /// (0 = InvalidOutcome, 1 = ConflictingVote, 2 = StaleEvidence,
    /// 3 = DuplicateResolution). `evidence` must be a non-empty digest of the
    /// canonical evidence. The claim locks the slashable portion of the
    /// oracle's bond until the appeal window closes.
    ///
    /// Returns the claim id.
    pub fn submit_oracle_fault_claim(
        env: Env,
        reporter: Address,
        oracle: Address,
        pool_id: u64,
        fault_kind: u32,
        evidence: String,
    ) -> Result<u64, PredifiError> {
        Self::require_not_paused(&env)?;
        reporter.require_auth();

        if fault_kind > 3 {
            return Err(PredifiError::InvalidData);
        }
        if evidence.len() == 0 {
            return Err(PredifiError::InvalidData);
        }
        if !Self::is_oracle_bonded(env.clone(), oracle.clone()) {
            return Err(PredifiError::Unauthorized);
        }

        // Double-slash prevention: one claim per (oracle, pool, fault_kind).
        let dedupe_key = DataKey::OracleFaultSeen(oracle.clone(), pool_id, fault_kind);
        if env.storage().persistent().has(&dedupe_key) {
            return Err(PredifiError::OracleAlreadyVoted);
        }
        env.storage().persistent().set(&dedupe_key, &true);
        Self::extend_persistent(&env, &dedupe_key);

        let (_, _, slash_bps, _, appeal_window) = Self::get_oracle_bond_policy(env.clone());

        let bonded_key = DataKey::OracleBond(oracle.clone());
        let bonded: i128 = env.storage().persistent().get(&bonded_key).unwrap_or(0);
        let slash_amount = bonded
            .checked_mul(slash_bps as i128)
            .and_then(|v| v.checked_div(10_000))
            .ok_or(PredifiError::ArithmeticError)?;
        if slash_amount <= 0 {
            return Err(PredifiError::InvalidAmount);
        }

        // Lock the slashable amount out of the free bond.
        let new_bonded = bonded
            .checked_sub(slash_amount)
            .ok_or(PredifiError::ArithmeticError)?;
        env.storage().persistent().set(&bonded_key, &new_bonded);
        Self::extend_persistent(&env, &bonded_key);

        let locked_key = DataKey::OracleBondLocked(oracle.clone());
        let locked: i128 = env.storage().persistent().get(&locked_key).unwrap_or(0);
        let new_locked = locked
            .checked_add(slash_amount)
            .ok_or(PredifiError::ArithmeticError)?;
        env.storage().persistent().set(&locked_key, &new_locked);
        Self::extend_persistent(&env, &locked_key);

        let claim_id: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::OracleFaultClaimCount)
            .unwrap_or(0)
            + 1;
        env.storage()
            .persistent()
            .set(&DataKey::OracleFaultClaimCount, &claim_id);
        Self::extend_persistent(&env, &DataKey::OracleFaultClaimCount);

        let deadline = env.ledger().timestamp().saturating_add(appeal_window);
        let claim_key = DataKey::OracleFaultClaim(claim_id);
        env.storage().persistent().set(
            &claim_key,
            &(
                oracle.clone(),
                reporter.clone(),
                pool_id,
                fault_kind,
                slash_amount,
                deadline,
                0u32, // status: 0 = open, 1 = appealed, 2 = finalized, 3 = reversed
            ),
        );
        Self::extend_persistent(&env, &claim_key);

        Ok(claim_id)
    }

    /// Appeal an open fault claim. Only the accused oracle may appeal, and
    /// only before the appeal deadline. The slashed amount stays locked in
    /// escrow until governance resolves the appeal.
    pub fn appeal_oracle_fault_claim(
        env: Env,
        oracle: Address,
        claim_id: u64,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        oracle.require_auth();

        let claim_key = DataKey::OracleFaultClaim(claim_id);
        let (accused, reporter, pool_id, fault_kind, slash_amount, deadline, status): (
            Address,
            Address,
            u64,
            u32,
            i128,
            u64,
            u32,
        ) = env
            .storage()
            .persistent()
            .get(&claim_key)
            .ok_or(PredifiError::InvalidData)?;

        if accused != oracle {
            return Err(PredifiError::Unauthorized);
        }
        if status != 0 {
            return Err(PredifiError::InvalidData);
        }
        if env.ledger().timestamp() > deadline {
            return Err(PredifiError::InvalidData);
        }

        env.storage().persistent().set(
            &claim_key,
            &(
                accused,
                reporter,
                pool_id,
                fault_kind,
                slash_amount,
                deadline,
                1u32,
            ),
        );
        Self::extend_persistent(&env, &claim_key);

        Ok(())
    }

    /// Finalize a fault claim after the appeal window (or after an appeal is
    /// rejected). Admin only. Slashed funds are split between the reporter
    /// reward and the protocol treasury; conservation is preserved.
    pub fn finalize_oracle_fault_claim(
        env: Env,
        admin: Address,
        claim_id: u64,
        appeal_upheld: bool,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "finalize_oracle_fault_claim")?;

        let claim_key = DataKey::OracleFaultClaim(claim_id);
        let (accused, reporter, pool_id, fault_kind, slash_amount, deadline, status): (
            Address,
            Address,
            u64,
            u32,
            i128,
            u64,
            u32,
        ) = env
            .storage()
            .persistent()
            .get(&claim_key)
            .ok_or(PredifiError::InvalidData)?;

        // Double-finalize prevention.
        if status == 2 || status == 3 {
            return Err(PredifiError::InvalidData);
        }
        if status == 0 && env.ledger().timestamp() <= deadline {
            return Err(PredifiError::InvalidData);
        }

        let locked_key = DataKey::OracleBondLocked(accused.clone());
        let locked: i128 = env.storage().persistent().get(&locked_key).unwrap_or(0);
        let new_locked = locked
            .checked_sub(slash_amount)
            .ok_or(PredifiError::ArithmeticError)?;
        env.storage().persistent().set(&locked_key, &new_locked);
        Self::extend_persistent(&env, &locked_key);

        if appeal_upheld {
            // Reverse the slash: return funds to the oracle's free bond.
            let bonded_key = DataKey::OracleBond(accused.clone());
            let bonded: i128 = env.storage().persistent().get(&bonded_key).unwrap_or(0);
            let new_bonded = bonded
                .checked_add(slash_amount)
                .ok_or(PredifiError::ArithmeticError)?;
            env.storage().persistent().set(&bonded_key, &new_bonded);
            Self::extend_persistent(&env, &bonded_key);

            env.storage().persistent().set(
                &claim_key,
                &(
                    accused,
                    reporter,
                    pool_id,
                    fault_kind,
                    slash_amount,
                    deadline,
                    3u32,
                ),
            );
            Self::extend_persistent(&env, &claim_key);
            return Ok(());
        }

        // Finalize the slash: record slashed total and pay reporter reward.
        let slashed_key = DataKey::OracleBondSlashed(accused.clone());
        let slashed: i128 = env.storage().persistent().get(&slashed_key).unwrap_or(0);
        let new_slashed = slashed
            .checked_add(slash_amount)
            .ok_or(PredifiError::ArithmeticError)?;
        env.storage().persistent().set(&slashed_key, &new_slashed);
        Self::extend_persistent(&env, &slashed_key);

        let (_, _, _, reward_bps, _) = Self::get_oracle_bond_policy(env.clone());
        let reward = slash_amount
            .checked_mul(reward_bps as i128)
            .and_then(|v| v.checked_div(10_000))
            .ok_or(PredifiError::ArithmeticError)?;
        let treasury = slash_amount
            .checked_sub(reward)
            .ok_or(PredifiError::ArithmeticError)?;

        let reward_key = DataKey::OracleFaultReward(reporter.clone());
        let prev_reward: i128 = env.storage().persistent().get(&reward_key).unwrap_or(0);
        let new_reward = prev_reward
            .checked_add(reward)
            .ok_or(PredifiError::ArithmeticError)?;
        env.storage().persistent().set(&reward_key, &new_reward);
        Self::extend_persistent(&env, &reward_key);

        let treasury_key = DataKey::OracleSlashTreasury;
        let prev_treasury: i128 = env.storage().persistent().get(&treasury_key).unwrap_or(0);
        let new_treasury = prev_treasury
            .checked_add(treasury)
            .ok_or(PredifiError::ArithmeticError)?;
        env.storage().persistent().set(&treasury_key, &new_treasury);
        Self::extend_persistent(&env, &treasury_key);

        env.storage().persistent().set(
            &claim_key,
            &(
                accused,
                reporter,
                pool_id,
                fault_kind,
                slash_amount,
                deadline,
                2u32,
            ),
        );
        Self::extend_persistent(&env, &claim_key);

        Ok(())
    }

    /// Read a fault claim record:
    /// `(oracle, reporter, pool_id, fault_kind, slash_amount, deadline, status)`.
    pub fn get_oracle_fault_claim(
        env: Env,
        claim_id: u64,
    ) -> Option<(Address, Address, u64, u32, i128, u64, u32)> {
        env.storage()
            .persistent()
            .get(&DataKey::OracleFaultClaim(claim_id))
    }

    /// Return the protocol-wide slashed total and treasury balance.
    pub fn get_oracle_slash_totals(env: Env) -> (i128, i128) {
        let treasury: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::OracleSlashTreasury)
            .unwrap_or(0);
        let slashed: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::OracleSlashTotal)
            .unwrap_or(0);
        (slashed, treasury)
    }

    /// Return the accumulated reporter reward for an address.
    pub fn get_oracle_fault_reward(env: Env, reporter: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::OracleFaultReward(reporter))
            .unwrap_or(0)
    }
    /// Query whether a signer is currently trusted for signed oracle payloads.
    pub fn is_oracle_signer(env: Env, signer: BytesN<32>) -> bool {
        env.storage()
            .persistent()
            .get::<DataKey, bool>(&DataKey::OracleSigner(signer))
            .unwrap_or(false)
    }

    /// Return all trusted oracle signers.
    pub fn get_oracle_signers(env: Env) -> Vec<BytesN<32>> {
        env.storage()
            .persistent()
            .get(&DataKey::OracleSignerList)
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Verify a signed oracle payload on-chain.
    ///
    /// Checks, in order:
    /// 1. the contract is not paused;
    /// 2. the payload timestamp is within the governed freshness bounds
    ///    (rejects stale and future payloads);
    /// 3. the feed/asset is supported by governance;
    /// 4. the nonce has not been consumed (replay protection);
    /// 5. the signature over the domain-separated digest matches a currently
    ///    trusted signer.
    ///
    /// On success the nonce is recorded in persistent storage so the same
    /// payload can never be accepted twice.
    pub fn verify_signed_oracle_payload(
        env: Env,
        feed_id: Symbol,
        timestamp: u64,
        nonce: u64,
        payload: Bytes,
        signature: BytesN<64>,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;

        // Timestamp bounds: reject future and stale payloads.
        let now = env.ledger().timestamp();
        if timestamp > now {
            return Err(PredifiError::InvalidData);
        }
        let (min_freshness, max_freshness) = Self::get_oracle_freshness_bounds(env.clone());
        let age = now.saturating_sub(timestamp);
        if age < min_freshness || age > max_freshness {
            return Err(PredifiError::PriceStale);
        }

        // Asset/feed must be governed.
        if !Self::is_feed_supported(env.clone(), feed_id.clone()) {
            return Err(PredifiError::UnsupportedFeed);
        }

        // Replay protection: nonce must be unused.
        let nonce_key = DataKey::OraclePayloadNonce(nonce);
        if env.storage().persistent().has(&nonce_key) {
            return Err(PredifiError::InvalidData);
        }

        // Signature check against the rotatable signer set.
        let digest = Self::build_oracle_payload_digest(&env, &feed_id, timestamp, nonce, &payload);
        let signers: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&DataKey::OracleSignerList)
            .unwrap_or_else(|| Vec::new(&env));
        let mut verified = false;
        for signer in signers.iter() {
            if env
                .crypto()
                .ed25519_verify(&signer, &digest, &signature)
                .is_ok()
            {
                verified = true;
                break;
            }
        }
        if !verified {
            return Err(PredifiError::Unauthorized);
        }

        // Record consumed nonce for replay protection.
        env.storage().persistent().set(&nonce_key, &true);
        Self::extend_persistent(&env, &nonce_key);

        Ok(())
    }
}

/// Documented resource ceiling for the worst-case oracle resolution path
/// (issue #475). The worst case populates the maximum number of oracle
/// signers, supported feeds and freshness bounds, then drives an
/// oracle-vote resolution to completion. The measured CPU instruction count
/// and memory bytes must stay below these ceilings so that protocol limits
/// are never approached.
pub(crate) const WORST_CASE_ORACLE_MAX_SIGNERS: u32 = 32;
pub(crate) const WORST_CASE_ORACLE_MAX_FEEDS: u32 = 32;
pub(crate) const WORST_CASE_ORACLE_CPU_CEILING: u64 = 100_000_000;
pub(crate) const WORST_CASE_ORACLE_MEM_CEILING: u64 = 40 * 1024 * 1024;

#[cfg(test)]
mod worst_case_oracle_state_tests {
    use super::*;
    use crate::{MarketState, PredifiContract, PredifiContractClient, PredifiError};
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{symbol_short, Address, Env, String, Symbol, Vec};

    fn setup(env: &Env) -> (Address, PredifiContractClient<'_>) {
        env.mock_all_auths();
        let contract_id = env.register(PredifiContract, ());
        let client = PredifiContractClient::new(env, &contract_id);
        let admin = Address::generate(env);
        client.initialize(&admin, &250u32, &0u64, &0u64, &0u64);
        (admin, client)
    }

    /// Populate the maximum oracle state: signers, supported feeds, freshness
    /// bounds and a whitelisted oracle, then exercise oracle-driven resolution
    /// and assert the measured resource usage stays within the documented
    /// ceiling. Emits a `GAS_BUDGET` measurement for the worst-case path.
    #[test]
    fn worst_case_oracle_state_resolution_stays_within_ceiling() {
        let env = Env::default();
        let (admin, client) = setup(&env);

        // Maximum oracle signers.
        for i in 0..WORST_CASE_ORACLE_MAX_SIGNERS {
            let mut bytes = [0u8; 32];
            bytes[0] = (i & 0xff) as u8;
            bytes[1] = ((i >> 8) & 0xff) as u8;
            bytes[31] = 0xAB;
            let signer = soroban_sdk::BytesN::from_array(&env, &bytes);
            client.add_oracle_signer(&admin, &signer);
        }
        assert_eq!(
            client.get_oracle_signers().len(),
            WORST_CASE_ORACLE_MAX_SIGNERS
        );

        // Maximum supported feeds.
        for i in 0..WORST_CASE_ORACLE_MAX_FEEDS {
            let feed: Symbol = Symbol::new(&env, &format!("FEED{}", i));
            client.add_supported_feed(&admin, &feed);
        }
        assert_eq!(
            client.get_supported_feeds().len(),
            WORST_CASE_ORACLE_MAX_FEEDS
        );

        // Governed freshness bounds at their widest.
        client.set_oracle_freshness_bounds(&admin, &1u64, &u64::MAX / 2);

        // Whitelist an oracle and configure a market oracle config.
        let oracle = Address::generate(&env);
        client.add_oracle(&admin, &oracle);

        let feed_id: Symbol = Symbol::new(&env, "FEED0");
        let pool_id = client.create_pool(
            &admin,
            &1_000i128,
            &2u32,
            &0u64,
            &0u64,
            &0u64,
            &String::from_str(&env, "worst-case"),
            &String::from_str(&env, "worst-case"),
            &Vec::new(&env),
        );

        let config = crate::MarketOracleConfig {
            oracle: oracle.clone(),
            feed_id: feed_id.clone(),
            max_staleness_seconds: 1_000u64,
        };
        client.set_market_oracle_config(&admin, &pool_id, &config);

        // Advance past the resolution delay and resolve via oracle vote.
        env.ledger().set_timestamp(10_000);
        client.oracle_resolve(&oracle, &pool_id, &1u32, &String::from_str(&env, "proof"));

        let pool = client.get_pool(&pool_id);
        assert_eq!(pool.state, MarketState::Resolved);
        assert_eq!(pool.outcome, 1u32);

        // Measure the worst-case oracle resolution path.
        let cpu_before = env.budget().cpu_instruction_cost();
        let mem_before = env.budget().memory_bytes_cost();
        client.oracle_resolve(&oracle, &pool_id, &1u32, &String::from_str(&env, "proof"));
        let cpu_used = env.budget().cpu_instruction_cost().saturating_sub(cpu_before);
        let mem_used = env.budget().memory_bytes_cost().saturating_sub(mem_before);

        soroban_sdk::log!(
            &env,
            "GAS_BUDGET worst-case oracle resolution: cpu={} mem={}",
            cpu_used,
            mem_used
        );

        assert!(
            cpu_used <= WORST_CASE_ORACLE_CPU_CEILING,
            "worst-case oracle resolution CPU {} exceeds ceiling {}",
            cpu_used,
            WORST_CASE_ORACLE_CPU_CEILING
        );
        assert!(
            mem_used <= WORST_CASE_ORACLE_MEM_CEILING,
            "worst-case oracle resolution memory {} exceeds ceiling {}",
            mem_used,
            WORST_CASE_ORACLE_MEM_CEILING
        );
    }
}

#[contractimpl]
impl OracleCallback for PredifiContract {
    fn oracle_resolve(
        env: Env,
        oracle: Address,
        pool_id: u64,
        outcome: u32,
        proof: String,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        oracle.require_auth();

        Self::require_oracle_role_for_resolution(&env, &oracle, pool_id)?;

        // Issue #404: opt-in bond enforcement. Legacy/unbonded oracles remain
        // compatible unless governance enables `require_bond` or the oracle
        // has explicitly opted in.
        let (require_bond, min_bond, _, _, _) = Self::get_oracle_bond_policy(env.clone());
        let opted_in = Self::is_oracle_bonded(env.clone(), oracle.clone());
        if require_bond || opted_in {
            let bonded: i128 = env
                .storage()
                .persistent()
                .get(&DataKey::OracleBond(oracle.clone()))
                .unwrap_or(0);
            if bonded < min_bond {
                return Err(PredifiError::InsufficientBalance);
            }
        }

        if let Some(market_cfg) = Self::get_market_oracle_config(env.clone(), pool_id) {
            if oracle != market_cfg.oracle {
                return Err(PredifiError::Unauthorized);
            }
        }

        let pool_key = DataKey::Pool(pool_id);
        let mut pool: Pool = env
            .storage()
            .persistent()
            .get(&pool_key)
            .expect("Pool not found");

        Self::validate_pool_invariants(&pool);

        // if pool.state != MarketState::Active {
        //     return Err(PredifiError::InvalidPoolState);
        // }
        if !Self::is_pool_active(&pool) {
            return Err(PredifiError::InvalidPoolState);
        }

        let current_time = env.ledger().timestamp();
        let config = Self::get_config(&env);

        if current_time < pool.end_time.saturating_add(config.resolution_delay) {
            return Err(PredifiError::ResolutionDelayNotMet);
        }

        // Validate: outcome must be within the valid options range
        if outcome >= pool.options_count {
            soroban_sdk::panic_with_error!(&env, PredifiError::InvalidOutcome);
        }

        // Validate: outcome cannot be the sentinel value
        if outcome == UNRESOLVED_OUTCOME {
            soroban_sdk::panic_with_error!(&env, PredifiError::InvalidOutcome);
        }

        // Issue #404: record objective fault evidence for bonded oracles.
        // A conflicting vote is objectively detectable and recorded so a
        // fault claim can be submitted against the oracle.
        let vote_key = DataKey::ResVote(pool_id, oracle.clone());
        if env.storage().temporary().has(&vote_key) {
            let prev_outcome: u32 = env.storage().temporary().get(&vote_key).unwrap_or(0);
            if prev_outcome != outcome {
                let fault_key = DataKey::OracleFaultSeen(oracle.clone(), pool_id, 1u32);
                if !env.storage().persistent().has(&fault_key) {
                    env.storage().persistent().set(&fault_key, &true);
                    Self::extend_persistent(&env, &fault_key);
                }
            }
            return Err(PredifiError::OracleAlreadyVoted);
        }

        // --- Multi-oracle Voting Logic ---

        // Record the oracle's vote in temporary storage
        env.storage().temporary().set(&vote_key, &outcome);
        Self::extend_temporary(&env, &vote_key);

        // Increment total number of votes cast for this pool
        let total_votes_key = DataKey::ResTotal(pool_id);
        let total_votes: u32 = env.storage().temporary().get(&total_votes_key).unwrap_or(0);
        let new_total_votes = total_votes + 1;
        env.storage()
            .temporary()
            .set(&total_votes_key, &new_total_votes);
        Self::extend_temporary(&env, &total_votes_key);

        // Increment specific outcome vote count
        let outcome_votes_key = DataKey::ResVoteCt(pool_id, outcome);
        let outcome_votes: u32 = env
            .storage()
            .temporary()
            .get(&outcome_votes_key)
            .unwrap_or(0);
        let new_outcome_votes = outcome_votes + 1;
        env.storage()
            .temporary()
            .set(&outcome_votes_key, &new_outcome_votes);
        Self::extend_temporary(&env, &outcome_votes_key);

        // Detect conflicts: if there are ANY votes for a different outcome
        if new_total_votes > new_outcome_votes {
            // A conflict exists. Find at least one other voted outcome for the event.
            for i in 0..pool.options_count {
                if i == outcome {
                    continue;
                }
                let other_key = DataKey::ResVoteCt(pool_id, i);
                if env.storage().temporary().has(&other_key) {
                    ResolutionConflictEvent {
                        pool_id,
                        oracle: oracle.clone(),
                        outcome,
                        existing_outcome: i,
                    }
                    .publish(&env);
                    return Err(PredifiError::ResolutionConflict);
                }
            }
        }

        OracleResolvedEvent {
            pool_id,
            oracle: oracle.clone(),
            outcome,
            proof,
        }
        .publish(&env);

        // Emit vote-cast event for oracle votes as well
        ResolutionVoteCastEvent {
            pool_id,
            voter: oracle.clone(),
            outcome,
            vote_count: new_outcome_votes,
            required_resolutions: pool.required_resolutions,
        }
        .publish(&env);

        // Check if the required threshold has been met
        if new_outcome_votes >= pool.required_resolutions {
            pool.state = MarketState::Resolved;
            pool.outcome = outcome;
            pool.fee_bps = Self::calculate_dynamic_fee(&env, pool_id, &pool);
            pool.resolution_timestamp = Some(env.ledger().timestamp()); // Record resolution time

            env.storage().persistent().set(&pool_key, &pool);
            Self::bump_ttl(&env, &pool_key);

            Self::extend_persistent(&env, &pool_key);
            // Remove from global active index now that the pool is resolved.
            Self::remove_from_active_index(&env, pool_id);
            Self::open_challenge_window(&env, pool_id, outcome);

            // Retrieve winning-outcome stake for the diagnostic event efficiently
            let winning_stake = Self::get_outcome_stake(env.clone(), pool_id, outcome);

            // Emit resolution events once threshold is met
            PoolResolvedEvent {
                pool_id,
                operator: oracle,
                outcome,
            }
            .publish(&env);

            PoolResolvedDiagEvent {
                pool_id,
                outcome,
                total_stake: pool.total_stake,
                winning_stake,
                timestamp: env.ledger().timestamp(),
            }
            .publish(&env);
        }

        Ok(())
    }
}
