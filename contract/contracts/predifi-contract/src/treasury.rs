//! # Treasury Domain (#1653)
//!
//! Manages the protocol treasury: the configured recipient address for protocol
//! fees, and the admin-gated functions that move funds out of the contract.
//!
//! ## What the Treasury Holds
//!
//! The treasury does not hold funds directly on-chain — it is simply an [`Address`]
//! stored in [`crate::Config::treasury`] (set at `initialize` and updatable via
//! [`PredifiContract::set_treasury`]). The actual token balances that back the
//! protocol's fee revenue accumulate in the contract's own balance: when a pool
//! is created or a user claims winnings, the protocol fee (`Config.fee_bps`, or
//! a matching fee tier) is deducted from the total stake/payout pool and simply
//! left in the contract rather than transferred out immediately.
//!
//! ## How Fees Flow Into the Treasury
//!
//! Fee accrual and fee withdrawal are two separate steps:
//! 1. **Accrual (automatic)** — `create_pool` and `claim_winnings` compute the
//!    protocol fee via [`crate::safe_math::SafeMath::percentage`] and simply
//!    don't pay that portion out, so it remains part of the contract's token
//!    balance.
//! 2. **Withdrawal (manual, admin-only)** — [`PredifiContract::withdraw_treasury`]
//!    is the only function that actually moves those accrued fees out of the
//!    contract, transferring them to a `recipient` address (typically the
//!    configured treasury address, though the function accepts any recipient).
//!    Nothing is pushed to the treasury automatically; an admin must call
//!    `withdraw_treasury` to sweep it.
//!
//! ## Withdrawal Authority
//!
//! Every withdrawal function in this module is gated by the **Admin role (role 0)**
//! in the companion access-control contract. The caller must both supply a valid
//! Soroban authentication signature (`require_auth()`) and hold role 0
//! (`require_admin_role`). The Admin is the sole authority permitted to:
//! - [`PredifiContract::set_treasury`] — repoint the treasury address.
//! - [`PredifiContract::withdraw_treasury`] — withdraw accrued protocol fees
//!   (or any unused liquidity) to a recipient.
//! - [`PredifiContract::emergency_withdraw`] — rescue any token balance held by
//!   the contract (e.g. after an oracle or protocol failure), bypassing the pause
//!   check so funds can still be recovered while the contract is paused.
//!
//! All three functions emit an audit event ([`crate::TreasuryUpdateEvent`],
//! [`crate::TreasuryWithdrawnEvent`], [`crate::EmergencyWithdrawEvent`]) and are
//! reentrancy-guarded around the token transfer.
//!
//! ## Withdrawal Limits
//!
//! | Limit type        | Value / behaviour                                                        |
//! |-------------------|--------------------------------------------------------------------------|
//! | **Per-call minimum** | [`crate::MIN_WITHDRAWAL_AMOUNT`] (= 1 in base token units / stroops).  |
//! |                     | Withdrawals of zero or negative amount are rejected with `InvalidAmount`. |
//! | **Per-call maximum** | The contract's current token balance — any request exceeding the       |
//! |                     | available balance is rejected with `InsufficientBalance`.                |
//! | **Per-period limit** | **None.** An admin may invoke `withdraw_treasury` any number of times   |
//! |                     | within a ledger close; there is no cooldown, rate-limit, or cap on the  |
//! |                     | number of withdrawals per epoch or day.                                  |
//!
//! ## Unavailable Authority
//!
//! The contract does **not** implement a multi-signature scheme, a timelock,
//! or a recovery mechanism that bypasses the Admin role. If the Admin private
//! key is lost or the Admin is otherwise unavailable:
//!
//! - Funds that have already been withdrawn to the treasury address remain
//!   accessible to whoever controls that address.
//! - Funds still sitting in the contract's token balance **cannot be recovered**
//!   by anyone — `withdraw_treasury` and `emergency_withdraw` both require the
//!   Admin role, and there is no fallback path.
//! - The contract's paused state (set via `pause`) does not help here:
//!   `emergency_withdraw` bypasses the pause check but still requires the Admin
//!   role.
//!
//! Operators should secure the Admin key (e.g. multi-sig off-chain, hardware
//! wallet, or a well-rehearsed key-recovery process) because the contract
//! provides no on-chain mechanism to replace or recover the Admin.

use soroban_sdk::{contractimpl, token, Address, Env};

use crate::{
    DataKey, EmergencyWithdrawEvent, PredifiContract, PredifiContractArgs, PredifiContractClient,
    PredifiError, TreasuryUpdateEvent, TreasuryWithdrawnEvent, MIN_WITHDRAWAL_AMOUNT,
};

/// Maximum protocol fee in basis points (10%).
pub const MAX_FEE_BPS: u32 = 1_000;

/// Per-market revenue attribution record.
///
/// Tracks the protocol fee and referral allocation accrued for a single
/// originating pool, plus any creator-bond forfeits credited to the treasury
/// for that pool. Refunded creator bonds are deliberately excluded from these
/// totals so that revenue views reconcile against actual token movements.
#[derive(Clone, Debug, PartialEq, Eq)]
#[soroban_sdk::contracttype]
pub struct MarketRevenue {
    /// Pool identifier this revenue is attributed to.
    pub pool_id: u64,
    /// Protocol fees accrued from pool creation and winning claims.
    pub protocol_fees: i128,
    /// Referral allocations accrued for this pool.
    pub referral_allocations: i128,
    /// Creator-bond forfeits credited to the treasury for this pool.
    pub bond_forfeits: i128,
    /// Total revenue attributed to this pool (fees + referrals + forfeits).
    pub total: i128,
}

/// Aggregate treasury accounting snapshot used to reconcile attributed
/// per-market revenue against actual token movements and withdrawals.
#[derive(Clone, Debug, PartialEq, Eq)]
#[soroban_sdk::contracttype]
pub struct TreasuryAccounting {
    /// Sum of all per-market protocol fees.
    pub total_protocol_fees: i128,
    /// Sum of all per-market referral allocations.
    pub total_referral_allocations: i128,
    /// Sum of all creator-bond forfeits credited to the treasury.
    pub total_bond_forfeits: i128,
    /// Total revenue attributed across all markets.
    pub total_attributed: i128,
    /// Cumulative amount withdrawn from the treasury.
    pub total_withdrawn: i128,
    /// Attributed revenue not yet withdrawn (total_attributed - total_withdrawn).
    pub unwithdrawn_revenue: i128,
}

/// Minimum delay (in ledgers) between proposing and activating a fee change.
pub const MIN_FEE_CHANGE_DELAY_LEDGERS: u32 = 17_280; // ~1 day at 5s/ledger

#[contractimpl]
impl PredifiContract {
    /// Set treasury address. Caller must have Admin role (0).
    pub fn set_treasury(env: Env, admin: Address, treasury: Address) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "set_treasury")?;
        let mut config = Self::get_config(&env);
        config.treasury = treasury.clone();
        env.storage().instance().set(&DataKey::Config, &config);
        Self::extend_instance(&env);

        TreasuryUpdateEvent { admin, treasury }.publish(&env);
        Ok(())
    }

    /// Propose a new protocol fee. Caller must have Admin role (0).
    ///
    /// The proposal is stored with an activation ledger that is at least
    /// `MIN_FEE_CHANGE_DELAY_LEDGERS` in the future. The fee does not take
    /// effect until [`Self::activate_fee_change`] is called at or after that
    /// ledger. Existing pools snapshot the fee at creation time, so they are
    /// unaffected by later fee changes.
    pub fn propose_fee_change(
        env: Env,
        admin: Address,
        new_fee_bps: u32,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "propose_fee_change")?;

        if new_fee_bps > MAX_FEE_BPS {
            return Err(PredifiError::InvalidAmount);
        }

        let now = env.ledger().sequence();
        let activation_ledger = now.saturating_add(MIN_FEE_CHANGE_DELAY_LEDGERS);

        env.storage().instance().set(
            &DataKey::PendingFeeChange,
            &(new_fee_bps, activation_ledger),
        );
        Self::extend_instance(&env);

        Ok(())
    }

    /// Cancel a pending fee change. Caller must have Admin role (0).
    pub fn cancel_fee_change(env: Env, admin: Address) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "cancel_fee_change")?;

        if !env.storage().instance().has(&DataKey::PendingFeeChange) {
            return Err(PredifiError::InvalidAmount);
        }

        env.storage().instance().remove(&DataKey::PendingFeeChange);
        Self::extend_instance(&env);

        Ok(())
    }

    /// Activate a previously proposed fee change. Caller must have Admin role (0).
    ///
    /// Reverts if there is no pending proposal or if the activation ledger has
    /// not yet been reached.
    pub fn activate_fee_change(env: Env, admin: Address) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "activate_fee_change")?;

        let (new_fee_bps, activation_ledger): (u32, u32) = env
            .storage()
            .instance()
            .get(&DataKey::PendingFeeChange)
            .ok_or(PredifiError::InvalidAmount)?;

        if env.ledger().sequence() < activation_ledger {
            return Err(PredifiError::InvalidAmount);
        }

        if new_fee_bps > MAX_FEE_BPS {
            return Err(PredifiError::InvalidAmount);
        }

        let mut config = Self::get_config(&env);
        config.fee_bps = new_fee_bps;
        env.storage().instance().set(&DataKey::Config, &config);
        env.storage().instance().remove(&DataKey::PendingFeeChange);
        Self::extend_instance(&env);

        Ok(())
    }

    /// Withdraw accumulated protocol fees or unused liquidity from the contract.
    /// Only callable by Admin (role 0).
    ///
    /// # Arguments
    /// * `admin` - Address with Admin role (must provide auth)
    /// * `token` - The token contract address to withdraw
    /// * `amount` - Amount to withdraw (must be > 0)
    /// * `recipient` - Address to receive the withdrawn funds (typically treasury)
    ///
    /// # Returns
    /// Result indicating success or error
    ///
    /// # Security
    /// - Requires Admin role (0)
    /// - Emits TreasuryWithdrawnEvent for audit trail
    /// - Validates amount >= MIN_WITHDRAWAL_AMOUNT
    /// - Checks contract has sufficient balance
    pub fn withdraw_treasury(
        env: Env,
        admin: Address,
        token: Address,
        amount: i128,
        recipient: Address,
    ) -> Result<(), PredifiError> {
        Self::require_not_paused(&env)?;
        admin.require_auth();

        // Verify admin role
        Self::require_admin_role(&env, &admin, "withdraw_treasury")?;

        // Reject zero or negative withdrawals before touching token state.
        if amount <= 0 || amount < MIN_WITHDRAWAL_AMOUNT {
            return Err(PredifiError::InvalidAmount);
        }

        // Get token client and check the contract's available balance first.
        let token_client = token::Client::new(&env, &token);
        let available_balance = token_client.balance(&env.current_contract_address());

        // Verify sufficient balance
        if available_balance < amount {
            return Err(PredifiError::InsufficientBalance);
        }

        Self::enter_reentrancy_guard(&env);

        // Validate token transfer before withdrawal
        Self::validate_token_transfer(
            &env,
            &token,
            &env.current_contract_address(),
            &recipient,
            amount,
        )?;

        // Transfer tokens to recipient
        token_client.transfer(&env.current_contract_address(), &recipient, &amount);

        // Compute remaining balance after transfer for the audit event
        let remaining_balance = token_client.balance(&env.current_contract_address());

        Self::exit_reentrancy_guard(&env);

        // Track cumulative withdrawals for reconciliation against attributed revenue.
        let mut accounting = Self::get_treasury_accounting(&env);
        accounting.total_withdrawn = accounting.total_withdrawn.saturating_add(amount);
        accounting.unwithdrawn_revenue = accounting
            .total_attributed
            .saturating_sub(accounting.total_withdrawn);
        env.storage()
            .instance()
            .set(&DataKey::TreasuryAccounting, &accounting);
        Self::extend_instance(&env);

        // Emit audit event
        TreasuryWithdrawnEvent {
            admin: admin.clone(),
            token: token.clone(),
            amount,
            recipient: recipient.clone(),
            remaining_balance,
            timestamp: env.ledger().timestamp(),
        }
        .publish(&env);

        Ok(())
    }

    /// Record protocol fee revenue attributed to an originating pool.
    ///
    /// Called by pool creation and winning-claim paths so that every protocol
    /// fee can be traced back to the market that generated it. Only positive
    /// amounts are recorded; zero or negative values are ignored so that
    /// refunds never inflate revenue totals.
    pub fn record_market_protocol_fee(
        env: Env,
        pool_id: u64,
        amount: i128,
    ) -> Result<(), PredifiError> {
        if amount <= 0 {
            return Ok(());
        }
        let mut revenue = Self::get_market_revenue(&env, pool_id);
        revenue.protocol_fees = revenue.protocol_fees.saturating_add(amount);
        revenue.total = revenue
            .protocol_fees
            .saturating_add(revenue.referral_allocations)
            .saturating_add(revenue.bond_forfeits);
        env.storage()
            .persistent()
            .set(&DataKey::MarketRevenue(pool_id), &revenue);
        Self::extend_persistent(&env, &DataKey::MarketRevenue(pool_id));

        let mut accounting = Self::get_treasury_accounting(&env);
        accounting.total_protocol_fees = accounting.total_protocol_fees.saturating_add(amount);
        accounting.total_attributed = accounting.total_attributed.saturating_add(amount);
        accounting.unwithdrawn_revenue = accounting
            .total_attributed
            .saturating_sub(accounting.total_withdrawn);
        env.storage()
            .instance()
            .set(&DataKey::TreasuryAccounting, &accounting);
        Self::extend_instance(&env);

        Ok(())
    }

    /// Record referral allocation revenue attributed to an originating pool.
    ///
    /// Only positive amounts are recorded; refunds are excluded from revenue.
    pub fn record_market_referral_allocation(
        env: Env,
        pool_id: u64,
        amount: i128,
    ) -> Result<(), PredifiError> {
        if amount <= 0 {
            return Ok(());
        }
        let mut revenue = Self::get_market_revenue(&env, pool_id);
        revenue.referral_allocations = revenue.referral_allocations.saturating_add(amount);
        revenue.total = revenue
            .protocol_fees
            .saturating_add(revenue.referral_allocations)
            .saturating_add(revenue.bond_forfeits);
        env.storage()
            .persistent()
            .set(&DataKey::MarketRevenue(pool_id), &revenue);
        Self::extend_persistent(&env, &DataKey::MarketRevenue(pool_id));

        let mut accounting = Self::get_treasury_accounting(&env);
        accounting.total_referral_allocations =
            accounting.total_referral_allocations.saturating_add(amount);
        accounting.total_attributed = accounting.total_attributed.saturating_add(amount);
        accounting.unwithdrawn_revenue = accounting
            .total_attributed
            .saturating_sub(accounting.total_withdrawn);
        env.storage()
            .instance()
            .set(&DataKey::TreasuryAccounting, &accounting);
        Self::extend_instance(&env);

        Ok(())
    }

    /// Settle a creator bond for a market.
    ///
    /// * `forfeit == true` — the bond is forfeited to the treasury and credited
    ///   to the originating market's revenue.
    /// * `forfeit == false` — the bond is refunded to the creator and is
    ///   explicitly excluded from revenue totals.
    ///
    /// Only positive amounts are processed; zero or negative values are
    /// rejected with `InvalidAmount`.
    pub fn settle_creator_bond(
        env: Env,
        pool_id: u64,
        amount: i128,
        forfeit: bool,
    ) -> Result<(), PredifiError> {
        if amount <= 0 {
            return Err(PredifiError::InvalidAmount);
        }
        if !forfeit {
            // Refunds are not revenue; nothing to attribute.
            return Ok(());
        }
        let mut revenue = Self::get_market_revenue(&env, pool_id);
        revenue.bond_forfeits = revenue.bond_forfeits.saturating_add(amount);
        revenue.total = revenue
            .protocol_fees
            .saturating_add(revenue.referral_allocations)
            .saturating_add(revenue.bond_forfeits);
        env.storage()
            .persistent()
            .set(&DataKey::MarketRevenue(pool_id), &revenue);
        Self::extend_persistent(&env, &DataKey::MarketRevenue(pool_id));

        let mut accounting = Self::get_treasury_accounting(&env);
        accounting.total_bond_forfeits = accounting.total_bond_forfeits.saturating_add(amount);
        accounting.total_attributed = accounting.total_attributed.saturating_add(amount);
        accounting.unwithdrawn_revenue = accounting
            .total_attributed
            .saturating_sub(accounting.total_withdrawn);
        env.storage()
            .instance()
            .set(&DataKey::TreasuryAccounting, &accounting);
        Self::extend_instance(&env);

        Ok(())
    }

    /// Return the per-market revenue attribution view for a pool.
    ///
    /// Returns a zeroed record when no revenue has been attributed yet.
    pub fn get_market_revenue(env: &Env, pool_id: u64) -> MarketRevenue {
        env.storage()
            .persistent()
            .get(&DataKey::MarketRevenue(pool_id))
            .unwrap_or(MarketRevenue {
                pool_id,
                protocol_fees: 0,
                referral_allocations: 0,
                bond_forfeits: 0,
                total: 0,
            })
    }

    /// Public query for the per-market revenue attribution view.
    pub fn market_revenue(env: Env, pool_id: u64) -> MarketRevenue {
        Self::get_market_revenue(&env, pool_id)
    }

    /// Return the aggregate treasury accounting snapshot.
    pub fn get_treasury_accounting(env: &Env) -> TreasuryAccounting {
        env.storage()
            .instance()
            .get(&DataKey::TreasuryAccounting)
            .unwrap_or(TreasuryAccounting {
                total_protocol_fees: 0,
                total_referral_allocations: 0,
                total_bond_forfeits: 0,
                total_attributed: 0,
                total_withdrawn: 0,
                unwithdrawn_revenue: 0,
            })
    }

    /// Public query for the aggregate treasury accounting snapshot.
    pub fn treasury_accounting(env: Env) -> TreasuryAccounting {
        Self::get_treasury_accounting(&env)
    }

    /// Emergency escape hatch: transfers any token balance held by this contract
    /// to a destination address. Restricted to the admin role.
    ///
    /// Intended for use when the protocol or oracle has failed and funds must be
    /// rescued. Emits an `EmergencyWithdraw` event for on-chain auditability.
    pub fn emergency_withdraw(
        env: Env,
        admin: Address,
        token: Address,
        destination: Address,
        amount: i128,
    ) -> Result<(), PredifiError> {
        admin.require_auth();
        Self::require_admin_role(&env, &admin, "emergency_withdraw")?;

        // Validate token transfer before execution
        Self::validate_token_transfer(
            &env,
            &token,
            &env.current_contract_address(),
            &destination,
            amount,
        )?;

        let token_client = token::Client::new(&env, &token);

        Self::enter_reentrancy_guard(&env);
        token_client.transfer(&env.current_contract_address(), &destination, &amount);
        Self::exit_reentrancy_guard(&env);

        EmergencyWithdrawEvent {
            admin,
            token,
            destination,
            amount,
        }
        .publish(&env);

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DataKey, PredifiContract, PredifiError};
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{Address, Env};

    fn setup() -> (Env, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(PredifiContract, ());
        (env, contract_id)
    }

    #[test]
    fn market_revenue_accumulates_fees_referrals_and_forfeits() {
        let (env, contract_id) = setup();
        env.as_contract(&contract_id, || {
            PredifiContract::record_market_protocol_fee(env.clone(), 7, 100).unwrap();
            PredifiContract::record_market_referral_allocation(env.clone(), 7, 25).unwrap();
            PredifiContract::settle_creator_bond(env.clone(), 7, 50, true).unwrap();

            let revenue = PredifiContract::get_market_revenue(&env, 7);
            assert_eq!(revenue.protocol_fees, 100);
            assert_eq!(revenue.referral_allocations, 25);
            assert_eq!(revenue.bond_forfeits, 50);
            assert_eq!(revenue.total, 175);

            let accounting = PredifiContract::get_treasury_accounting(&env);
            assert_eq!(accounting.total_protocol_fees, 100);
            assert_eq!(accounting.total_referral_allocations, 25);
            assert_eq!(accounting.total_bond_forfeits, 50);
            assert_eq!(accounting.total_attributed, 175);
            assert_eq!(accounting.unwithdrawn_revenue, 175);
        });
    }

    #[test]
    fn refunded_bond_is_excluded_from_revenue() {
        let (env, contract_id) = setup();
        env.as_contract(&contract_id, || {
            PredifiContract::settle_creator_bond(env.clone(), 3, 200, false).unwrap();
            let revenue = PredifiContract::get_market_revenue(&env, 3);
            assert_eq!(revenue.bond_forfeits, 0);
            assert_eq!(revenue.total, 0);

            let accounting = PredifiContract::get_treasury_accounting(&env);
            assert_eq!(accounting.total_bond_forfeits, 0);
            assert_eq!(accounting.total_attributed, 0);
        });
    }

    #[test]
    fn non_positive_amounts_are_ignored_or_rejected() {
        let (env, contract_id) = setup();
        env.as_contract(&contract_id, || {
            // Fees/referrals ignore non-positive values.
            PredifiContract::record_market_protocol_fee(env.clone(), 1, 0).unwrap();
            PredifiContract::record_market_protocol_fee(env.clone(), 1, -5).unwrap();
            PredifiContract::record_market_referral_allocation(env.clone(), 1, -1).unwrap();
            let revenue = PredifiContract::get_market_revenue(&env, 1);
            assert_eq!(revenue.total, 0);

            // Bond settlement rejects non-positive values.
            assert_eq!(
                PredifiContract::settle_creator_bond(env.clone(), 1, 0, true),
                Err(PredifiError::InvalidAmount)
            );
            assert_eq!(
                PredifiContract::settle_creator_bond(env.clone(), 1, -10, true),
                Err(PredifiError::InvalidAmount)
            );
        });
    }

    #[test]
    fn per_market_totals_reconcile_with_aggregate_accounting() {
        let (env, contract_id) = setup();
        env.as_contract(&contract_id, || {
            PredifiContract::record_market_protocol_fee(env.clone(), 1, 10).unwrap();
            PredifiContract::record_market_protocol_fee(env.clone(), 2, 20).unwrap();
            PredifiContract::record_market_referral_allocation(env.clone(), 1, 5).unwrap();
            PredifiContract::settle_creator_bond(env.clone(), 2, 30, true).unwrap();

            let r1 = PredifiContract::get_market_revenue(&env, 1);
            let r2 = PredifiContract::get_market_revenue(&env, 2);
            let accounting = PredifiContract::get_treasury_accounting(&env);

            assert_eq!(r1.total + r2.total, accounting.total_attributed);
            assert_eq!(
                r1.protocol_fees + r2.protocol_fees,
                accounting.total_protocol_fees
            );
            assert_eq!(
                r1.referral_allocations + r2.referral_allocations,
                accounting.total_referral_allocations
            );
            assert_eq!(
                r1.bond_forfeits + r2.bond_forfeits,
                accounting.total_bond_forfeits
            );
        });
    }

    #[test]
    fn unknown_market_returns_zeroed_view() {
        let (env, contract_id) = setup();
        env.as_contract(&contract_id, || {
            let revenue = PredifiContract::get_market_revenue(&env, 999);
            assert_eq!(revenue.pool_id, 999);
            assert_eq!(revenue.total, 0);
        });
    }

    /// Minimal token whose `transfer` always reverts, used to exercise the
    /// failure path of treasury withdrawals without touching real balances.
    mod reverting_token {
        use soroban_sdk::{contract, contractimpl, Address, Env};

        #[contract]
        pub struct RevertingToken;

        #[contractimpl]
        impl RevertingToken {
            pub fn balance(_env: Env, _id: Address) -> i128 {
                1_000_000
            }

            pub fn transfer(_env: Env, _from: Address, _to: Address, _amount: i128) {
                panic!("token transfer reverted");
            }
        }
    }

    /// Minimal token that reports a balance but silently performs no transfer,
    /// modelling a nonstandard token that does not move funds.
    mod noop_token {
        use soroban_sdk::{contract, contractimpl, Address, Env};

        #[contract]
        pub struct NoopToken;

        #[contractimpl]
        impl NoopToken {
            pub fn balance(_env: Env, _id: Address) -> i128 {
                1_000_000
            }

            pub fn transfer(_env: Env, _from: Address, _to: Address, _amount: i128) {}
        }
    }

    #[test]
    fn failed_treasury_withdrawal_leaves_accounting_and_balance_unchanged() {
        let (env, contract_id) = setup();
        let admin = Address::generate(&env);
        let recipient = Address::generate(&env);
        let token_id = env.register(reverting_token::RevertingToken, ());

        env.as_contract(&contract_id, || {
            // Accrue some revenue so the accounting snapshot is non-trivial.
            PredifiContract::record_market_protocol_fee(env.clone(), 11, 400).unwrap();
            PredifiContract::record_market_referral_allocation(env.clone(), 11, 100).unwrap();
            PredifiContract::settle_creator_bond(env.clone(), 11, 50, true).unwrap();

            let before_accounting = PredifiContract::get_treasury_accounting(&env);
            let before_revenue = PredifiContract::get_market_revenue(&env, 11);
            assert_eq!(before_accounting.total_attributed, 550);
            assert_eq!(before_accounting.total_withdrawn, 0);
            assert_eq!(before_accounting.unwithdrawn_revenue, 550);

            // The token reverts on transfer, so the withdrawal must fail.
            let result = PredifiContract::withdraw_treasury(
                env.clone(),
                admin.clone(),
                token_id.clone(),
                200,
                recipient.clone(),
            );
            assert!(result.is_err());

            // Accounting and per-market attribution must be untouched.
            let after_accounting = PredifiContract::get_treasury_accounting(&env);
            let after_revenue = PredifiContract::get_market_revenue(&env, 11);
            assert_eq!(after_accounting, before_accounting);
            assert_eq!(after_revenue, before_revenue);
            assert_eq!(after_accounting.total_withdrawn, 0);
            assert_eq!(after_accounting.unwithdrawn_revenue, 550);
        });
    }

    #[test]
    fn nonstandard_noop_token_withdrawal_does_not_corrupt_accounting() {
        let (env, contract_id) = setup();
        let admin = Address::generate(&env);
        let recipient = Address::generate(&env);
        let token_id = env.register(noop_token::NoopToken, ());

        env.as_contract(&contract_id, || {
            PredifiContract::record_market_protocol_fee(env.clone(), 21, 300).unwrap();
            let before = PredifiContract::get_treasury_accounting(&env);

            // A no-op token reports a balance and returns success without moving
            // funds. The call itself succeeds, but the reported remaining balance
            // must reflect the unchanged contract balance.
            PredifiContract::withdraw_treasury(
                env.clone(),
                admin.clone(),
                token_id.clone(),
                100,
                recipient.clone(),
            )
            .unwrap();

            let after = PredifiContract::get_treasury_accounting(&env);
            assert_eq!(after.total_withdrawn, before.total_withdrawn + 100);
            assert_eq!(after.total_attributed, before.total_attributed);
            assert_eq!(
                after.unwithdrawn_revenue,
                after.total_attributed - after.total_withdrawn
            );
        });
    }

    #[test]
    fn failed_emergency_withdraw_preserves_escrow_conservation() {
        let (env, contract_id) = setup();
        let admin = Address::generate(&env);
        let destination = Address::generate(&env);
        let token_id = env.register(reverting_token::RevertingToken, ());

        env.as_contract(&contract_id, || {
            PredifiContract::record_market_protocol_fee(env.clone(), 31, 250).unwrap();
            let before_accounting = PredifiContract::get_treasury_accounting(&env);
            let before_revenue = PredifiContract::get_market_revenue(&env, 31);

            let result = PredifiContract::emergency_withdraw(
                env.clone(),
                admin.clone(),
                token_id.clone(),
                destination.clone(),
                100,
            );
            assert!(result.is_err());

            // Emergency withdrawal failure must not alter attributed revenue.
            assert_eq!(
                PredifiContract::get_treasury_accounting(&env),
                before_accounting
            );
            assert_eq!(PredifiContract::get_market_revenue(&env, 31), before_revenue);
        });
    }
}
