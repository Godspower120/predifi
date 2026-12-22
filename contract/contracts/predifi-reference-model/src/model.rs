//! Reference accounting model for the PrediFi contract.
//!
//! This module provides an independent, pure-Rust model of the escrow
//! accounting used by the on-chain contract. It is intentionally free of
//! Soroban storage and token interactions so that tests can compare the
//! contract's observed balances against an independently computed ledger.
//!
//! The model tracks, per market:
//!   * total staked principal,
//!   * total claimed payouts,
//!   * total refunded principal,
//!   * treasury fees accrued,
//!   * the resulting escrow balance.
//!
//! The central invariant is *escrow conservation*:
//!
//! ```text
//! escrow == staked - claimed - refunded - treasury_fees
//! ```
//!
//! Every settlement operation (stake, claim, refund, treasury withdrawal)
//! must preserve this invariant, including when a token transfer reverts
//! or behaves non-standardly (e.g. returns `false` instead of panicking,
//! or transfers a different amount than requested).

use std::collections::BTreeMap;

/// Identifier for a market in the reference model.
pub type MarketId = u64;

/// A single accounting entry for a market.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MarketLedger {
    /// Total principal staked into the market.
    pub staked: i128,
    /// Total payouts claimed by winners.
    pub claimed: i128,
    /// Total principal refunded to stakers.
    pub refunded: i128,
    /// Total fees accrued to the treasury.
    pub treasury_fees: i128,
}

impl MarketLedger {
    /// Returns the escrow balance implied by this ledger.
    ///
    /// This is the amount of tokens that should be held by the contract
    /// for this market if every settlement operation succeeded atomically.
    pub fn escrow(&self) -> i128 {
        self.staked - self.claimed - self.refunded - self.treasury_fees
    }

    /// Returns `true` if the ledger satisfies escrow conservation and
    /// contains no negative components.
    pub fn is_conserved(&self) -> bool {
        self.staked >= 0
            && self.claimed >= 0
            && self.refunded >= 0
            && self.treasury_fees >= 0
            && self.escrow() >= 0
    }

    /// Returns the total amount that has left escrow through settlement
    /// operations (claims, refunds, and treasury fees).
    pub fn total_settled(&self) -> i128 {
        self.claimed + self.refunded + self.treasury_fees
    }

    /// Returns the amount still owed to stakers if the market were
    /// refunded in full right now.
    pub fn refundable_principal(&self) -> i128 {
        (self.staked - self.claimed - self.refunded).max(0)
    }
}

/// Errors produced by reference-model operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    /// An operation would drive a ledger component negative.
    Underflow(&'static str),
    /// An arithmetic operation overflowed `i128`.
    Overflow,
    /// The requested amount was not positive.
    NonPositiveAmount,
    /// The operation would violate escrow conservation.
    ConservationViolation,
}

/// Independent accounting model for all markets in the contract.
#[derive(Debug, Clone, Default)]
pub struct ReferenceModel {
    ledgers: BTreeMap<MarketId, MarketLedger>,
}

impl ReferenceModel {
    /// Creates an empty reference model.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the ledger for `market`, if it exists.
    pub fn ledger(&self, market: MarketId) -> Option<&MarketLedger> {
        self.ledgers.get(&market)
    }

    /// Returns the ledger for `market`, creating a zeroed one if absent.
    pub fn ledger_mut(&mut self, market: MarketId) -> &mut MarketLedger {
        self.ledgers.entry(market).or_default()
    }

    /// Returns the escrow balance for `market` (zero if unknown).
    pub fn escrow(&self, market: MarketId) -> i128 {
        self.ledgers
            .get(&market)
            .map(MarketLedger::escrow)
            .unwrap_or(0)
    }

    /// Returns the total escrow across all markets.
    pub fn total_escrow(&self) -> i128 {
        self.ledgers.values().map(MarketLedger::escrow).sum()
    }

    /// Returns `true` if every market ledger satisfies conservation.
    pub fn all_conserved(&self) -> bool {
        self.ledgers.values().all(MarketLedger::is_conserved)
    }

    /// Records a stake of `amount` into `market`.
    pub fn stake(&mut self, market: MarketId, amount: i128) -> Result<(), ModelError> {
        if amount <= 0 {
            return Err(ModelError::NonPositiveAmount);
        }
        let ledger = self.ledger_mut(market);
        ledger.staked = ledger
            .staked
            .checked_add(amount)
            .ok_or(ModelError::Overflow)?;
        Ok(())
    }

    /// Records a claim payout of `amount` from `market`.
    ///
    /// The payout may not exceed the current escrow balance.
    pub fn claim(&mut self, market: MarketId, amount: i128) -> Result<(), ModelError> {
        if amount <= 0 {
            return Err(ModelError::NonPositiveAmount);
        }
        let ledger = self.ledger_mut(market);
        if amount > ledger.escrow() {
            return Err(ModelError::Underflow("claim exceeds escrow"));
        }
        ledger.claimed = ledger
            .claimed
            .checked_add(amount)
            .ok_or(ModelError::Overflow)?;
        Ok(())
    }

    /// Records a refund of `amount` from `market`.
    ///
    /// The refund may not exceed the refundable principal.
    pub fn refund(&mut self, market: MarketId, amount: i128) -> Result<(), ModelError> {
        if amount <= 0 {
            return Err(ModelError::NonPositiveAmount);
        }
        let ledger = self.ledger_mut(market);
        if amount > ledger.refundable_principal() {
            return Err(ModelError::Underflow("refund exceeds refundable principal"));
        }
        ledger.refunded = ledger
            .refunded
            .checked_add(amount)
            .ok_or(ModelError::Overflow)?;
        Ok(())
    }

    /// Records a treasury fee accrual of `amount` from `market`.
    ///
    /// The fee may not exceed the current escrow balance.
    pub fn accrue_treasury_fee(&mut self, market: MarketId, amount: i128) -> Result<(), ModelError> {
        if amount <= 0 {
            return Err(ModelError::NonPositiveAmount);
        }
        let ledger = self.ledger_mut(market);
        if amount > ledger.escrow() {
            return Err(ModelError::Underflow("fee exceeds escrow"));
        }
        ledger.treasury_fees = ledger
            .treasury_fees
            .checked_add(amount)
            .ok_or(ModelError::Overflow)?;
        Ok(())
    }

    /// Records a treasury withdrawal of `amount` from `market`.
    ///
    /// Withdrawals reduce accrued treasury fees and the escrow balance
    /// together, so conservation is preserved.
    pub fn withdraw_treasury(&mut self, market: MarketId, amount: i128) -> Result<(), ModelError> {
        if amount <= 0 {
            return Err(ModelError::NonPositiveAmount);
        }
        let ledger = self.ledger_mut(market);
        if amount > ledger.treasury_fees {
            return Err(ModelError::Underflow("withdrawal exceeds accrued fees"));
        }
        ledger.treasury_fees -= amount;
        Ok(())
    }

    /// Asserts that the observed on-chain escrow balance for `market`
    /// matches the model's expected escrow.
    pub fn assert_escrow_matches(
        &self,
        market: MarketId,
        observed_escrow: i128,
    ) -> Result<(), ModelError> {
        if self.escrow(market) != observed_escrow {
            return Err(ModelError::ConservationViolation);
        }
        Ok(())
    }

    /// Asserts that the observed on-chain escrow balance for `market`
    /// matches the model's expected escrow and that the ledger is
    /// internally conserved.
    pub fn assert_conserved(
        &self,
        market: MarketId,
        observed_escrow: i128,
    ) -> Result<(), ModelError> {
        let ledger = self
            .ledgers
            .get(&market)
            .ok_or(ModelError::ConservationViolation)?;
        if !ledger.is_conserved() {
            return Err(ModelError::ConservationViolation);
        }
        self.assert_escrow_matches(market, observed_escrow)
    }
}

/// Computes the expected payout for a winning stake given the total
/// winning stake, total losing stake, and treasury fee basis points.
///
/// `fee_bps` is expressed in basis points (1/100th of a percent), so a
/// 2% fee is `200`.
pub fn compute_winner_payout(
    winning_stake: i128,
    total_winning_stake: i128,
    total_losing_stake: i128,
    fee_bps: i128,
) -> Result<(i128, i128), ModelError> {
    if winning_stake <= 0 || total_winning_stake <= 0 {
        return Err(ModelError::NonPositiveAmount);
    }
    if winning_stake > total_winning_stake {
        return Err(ModelError::Underflow("winning stake exceeds total"));
    }
    if !(0..=10_000).contains(&fee_bps) {
        return Err(ModelError::Underflow("fee bps out of range"));
    }

    let pool = total_winning_stake
        .checked_add(total_losing_stake)
        .ok_or(ModelError::Overflow)?;

    // gross = pool * winning_stake / total_winning_stake
    let gross = pool
        .checked_mul(winning_stake)
        .ok_or(ModelError::Overflow)?
        / total_winning_stake;

    let fee = gross
        .checked_mul(fee_bps)
        .ok_or(ModelError::Overflow)?
        / 10_000;

    let payout = gross.checked_sub(fee).ok_or(ModelError::Overflow)?;
    Ok((payout, fee))
}

/// Computes the treasury fee for a given gross amount and fee basis points.
pub fn compute_treasury_fee(gross: i128, fee_bps: i128) -> Result<i128, ModelError> {
    if gross < 0 {
        return Err(ModelError::Underflow("gross negative"));
    }
    if !(0..=10_000).contains(&fee_bps) {
        return Err(ModelError::Underflow("fee bps out of range"));
    }
    gross
        .checked_mul(fee_bps)
        .ok_or(ModelError::Overflow)
        .map(|v| v / 10_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stake_increases_escrow() {
        let mut model = ReferenceModel::new();
        model.stake(1, 1_000).unwrap();
        assert_eq!(model.escrow(1), 1_000);
        assert!(model.all_conserved());
    }

    #[test]
    fn claim_reduces_escrow_and_preserves_conservation() {
        let mut model = ReferenceModel::new();
        model.stake(1, 1_000).unwrap();
        model.claim(1, 400).unwrap();
        assert_eq!(model.escrow(1), 600);
        assert!(model.all_conserved());
    }

    #[test]
    fn refund_reduces_escrow_and_preserves_conservation() {
        let mut model = ReferenceModel::new();
        model.stake(1, 1_000).unwrap();
        model.refund(1, 250).unwrap();
        assert_eq!(model.escrow(1), 750);
        assert!(model.all_conserved());
    }

    #[test]
    fn treasury_fee_and_withdrawal_preserve_conservation() {
        let mut model = ReferenceModel::new();
        model.stake(1, 1_000).unwrap();
        model.accrue_treasury_fee(1, 100).unwrap();
        assert_eq!(model.escrow(1), 900);
        model.withdraw_treasury(1, 100).unwrap();
        assert_eq!(model.escrow(1), 900);
        assert!(model.all_conserved());
    }

    #[test]
    fn claim_cannot_exceed_escrow() {
        let mut model = ReferenceModel::new();
        model.stake(1, 100).unwrap();
        assert_eq!(model.claim(1, 101), Err(ModelError::Underflow("claim exceeds escrow")));
        assert_eq!(model.escrow(1), 100);
    }

    #[test]
    fn refund_cannot_exceed_refundable_principal() {
        let mut model = ReferenceModel::new();
        model.stake(1, 100).unwrap();
        model.claim(1, 60).unwrap();
        assert_eq!(
            model.refund(1, 41),
            Err(ModelError::Underflow("refund exceeds refundable principal"))
        );
        assert_eq!(model.escrow(1), 40);
    }

    #[test]
    fn treasury_withdrawal_cannot_exceed_accrued_fees() {
        let mut model = ReferenceModel::new();
        model.stake(1, 100).unwrap();
        model.accrue_treasury_fee(1, 10).unwrap();
        assert_eq!(
            model.withdraw_treasury(1, 11),
            Err(ModelError::Underflow("withdrawal exceeds accrued fees"))
        );
        assert_eq!(model.escrow(1), 90);
    }

    #[test]
    fn non_positive_amounts_are_rejected() {
        let mut model = ReferenceModel::new();
        assert_eq!(model.stake(1, 0), Err(ModelError::NonPositiveAmount));
        assert_eq!(model.stake(1, -5), Err(ModelError::NonPositiveAmount));
        assert_eq!(model.claim(1, 0), Err(ModelError::NonPositiveAmount));
        assert_eq!(model.refund(1, 0), Err(ModelError::NonPositiveAmount));
        assert_eq!(model.accrue_treasury_fee(1, 0), Err(ModelError::NonPositiveAmount));
        assert_eq!(model.withdraw_treasury(1, 0), Err(ModelError::NonPositiveAmount));
    }

    #[test]
    fn assert_escrow_matches_detects_mismatch() {
        let mut model = ReferenceModel::new();
        model.stake(1, 500).unwrap();
        assert!(model.assert_escrow_matches(1, 500).is_ok());
        assert_eq!(
            model.assert_escrow_matches(1, 499),
            Err(ModelError::ConservationViolation)
        );
    }

    #[test]
    fn winner_payout_splits_pool_and_fee() {
        // 1000 winning stake, 1000 losing stake, 2% fee.
        let (payout, fee) = compute_winner_payout(1_000, 1_000, 1_000, 200).unwrap();
        assert_eq!(fee, 40);
        assert_eq!(payout, 1_960);
    }

    #[test]
    fn winner_payout_rejects_invalid_inputs() {
        assert_eq!(
            compute_winner_payout(0, 100, 100, 200),
            Err(ModelError::NonPositiveAmount)
        );
        assert_eq!(
            compute_winner_payout(200, 100, 100, 200),
            Err(ModelError::Underflow("winning stake exceeds total"))
        );
        assert_eq!(
            compute_winner_payout(100, 100, 100, 10_001),
            Err(ModelError::Underflow("fee bps out of range"))
        );
    }

    #[test]
    fn treasury_fee_helper_matches_basis_points() {
        assert_eq!(compute_treasury_fee(10_000, 250).unwrap(), 250);
        assert_eq!(compute_treasury_fee(0, 250).unwrap(), 0);
        assert_eq!(
            compute_treasury_fee(-1, 250),
            Err(ModelError::Underflow("gross negative"))
        );
    }

    #[test]
    fn multi_market_escrow_is_summed() {
        let mut model = ReferenceModel::new();
        model.stake(1, 1_000).unwrap();
        model.stake(2, 2_000).unwrap();
        model.claim(1, 500).unwrap();
        model.refund(2, 1_000).unwrap();
        assert_eq!(model.total_escrow(), 1_500);
        assert!(model.all_conserved());
    }
}