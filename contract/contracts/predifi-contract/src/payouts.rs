//! # Payout calculation helpers
//!
//! Pure functions for computing winner payouts, protocol fees, and referral
//! amounts from final pool state. All functions are side-effect free and can
//! be unit-tested without a Soroban environment.
//!
//! ## Payout model
//!
//! When a pool resolves:
//! 1. The protocol deducts `fee_bps` basis points from `pool_total_stake`
//!    (`protocol_fee`).
//! 2. The remaining `payout_pool = pool_total_stake - protocol_fee` is
//!    distributed to winners proportionally to their stake on the winning
//!    outcome: `winnings = user_stake * payout_pool / winning_stake`.
//! 3. If a referrer recorded their volume above the minimum threshold they
//!    receive `referral_cut_bps` of the protocol fee back as a referral bonus.
//!
//! All calculations round down (floor) in favour of the protocol. The
//! integer-division remainder is implicitly retained as a dust reserve.

use crate::PredifiError;

/// Full payout breakdown for a single winner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PayoutBreakdown {
    /// Gross winnings (user_stake * payout_pool / winning_stake).
    pub winnings: i128,
    /// Total protocol fee deducted from the pool.
    pub protocol_fee: i128,
    /// Net amount transferred to the winner (winnings - user_proportional_fee).
    pub net_payout: i128,
}

/// Deterministic settlement quote for a single winner.
///
/// This is the read-only counterpart of [`PayoutBreakdown`]: it carries the
/// same fee, rounding, and payout components plus the eligibility decision
/// that claim execution would make, without mutating any state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettlementQuote {
    /// Whether a claim would currently succeed for this participant.
    pub eligible: bool,
    /// Gross winnings (user_stake * payout_pool / winning_stake).
    pub winnings: i128,
    /// Total protocol fee deducted from the pool.
    pub protocol_fee: i128,
    /// Net amount transferred to the winner.
    pub net_payout: i128,
    /// Integer-division dust retained by the protocol.
    pub dust: i128,
}

/// Input parameters for the shared settlement computation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettlementInput {
    /// User's stake on the winning outcome.
    pub user_stake: i128,
    /// Total stake on the winning outcome across all participants.
    pub winning_stake: i128,
    /// Total pool stake (all outcomes, including initial liquidity).
    pub pool_total_stake: i128,
    /// Protocol fee in basis points.
    pub fee_bps: i128,
    /// Whether the pool has already been claimed out.
    pub already_claimed: bool,
}

/// Shared deterministic settlement computation used by both claim execution
/// and the read-only settlement quote view.
///
/// Returns `(eligible, PayoutBreakdown, dust)`. Fee, rounding, and eligibility
/// semantics live here so that a quote can never diverge from a successful
/// claim.
pub fn compute_settlement(
    input: &SettlementInput,
) -> Result<(bool, PayoutBreakdown, i128), PredifiError> {
    if input.user_stake < 0 || input.winning_stake <= 0 || input.pool_total_stake < 0 {
        return Err(PredifiError::InvalidAmount);
    }
    let protocol_fee = calculate_protocol_fee(input.pool_total_stake, input.fee_bps)?;
    let payout_pool = input.pool_total_stake.saturating_sub(protocol_fee);
    let winnings = input
        .user_stake
        .saturating_mul(payout_pool)
        / input.winning_stake;
    // User's net payout = winnings (already net of fee since payout_pool is fee-adjusted)
    let net_payout = winnings;
    // Dust retained by the protocol from integer-division rounding.
    let dust = payout_pool.saturating_sub(
        input
            .winning_stake
            .saturating_mul(payout_pool)
            / input.winning_stake,
    );
    let eligible = !input.already_claimed && input.user_stake > 0 && winnings > 0;

    Ok((
        eligible,
        PayoutBreakdown {
            winnings,
            protocol_fee,
            net_payout,
        },
        dust,
    ))
}

/// Read-only settlement quote view.
///
/// Shares [`compute_settlement`] with claim execution so the quoted fee,
/// rounding, eligibility, and payout components match a successful claim.
pub fn quote_settlement(input: &SettlementInput) -> Result<SettlementQuote, PredifiError> {
    let (eligible, breakdown, dust) = compute_settlement(input)?;
    Ok(SettlementQuote {
        eligible,
        winnings: breakdown.winnings,
        protocol_fee: breakdown.protocol_fee,
        net_payout: breakdown.net_payout,
        dust,
    })
}

/// Input parameters for payout computation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PayoutInput {
    /// User's stake on the winning outcome.
    pub user_stake: i128,
    /// Total stake on the winning outcome across all participants.
    pub winning_stake: i128,
    /// Total pool stake (all outcomes, including initial liquidity).
    pub pool_total_stake: i128,
    /// Protocol fee in basis points.
    pub fee_bps: i128,
}

/// Compute odds in basis points for an outcome.
///
/// `odds_bps = outcome_stake * 10_000 / total_stake`
///
/// Returns 0 if either input is non-positive.
pub fn calculate_odds_bps(outcome_stake: i128, total_stake: i128) -> i128 {
    if outcome_stake <= 0 || total_stake <= 0 {
        return 0;
    }
    outcome_stake.saturating_mul(10_000) / total_stake
}

/// Compute the protocol fee for a given total stake and fee rate.
///
/// `fee = total_stake * fee_bps / 10_000`
pub fn calculate_protocol_fee(total_stake: i128, fee_bps: i128) -> Result<i128, PredifiError> {
    if total_stake < 0 || fee_bps < 0 || fee_bps > 10_000 {
        return Err(PredifiError::InvalidAmount);
    }
    Ok(total_stake.saturating_mul(fee_bps) / 10_000)
}

/// Compute gross winnings for a user on the winning outcome.
///
/// `winnings = user_stake * (total_stake - protocol_fee) / winning_stake`
pub fn calculate_winnings(
    user_stake: i128,
    winning_stake: i128,
    total_stake: i128,
    fee_bps: i128,
) -> Result<i128, PredifiError> {
    if user_stake < 0 || winning_stake <= 0 || total_stake < 0 {
        return Err(PredifiError::InvalidAmount);
    }
    let protocol_fee = calculate_protocol_fee(total_stake, fee_bps)?;
    let payout_pool = total_stake.saturating_sub(protocol_fee);
    let winnings = user_stake.saturating_mul(payout_pool) / winning_stake;
    Ok(winnings)
}

/// Compute the referral bonus owed to a referrer.
///
/// `referral_bonus = protocol_fee * user_stake_bps / 10_000 * referral_cut_bps / 10_000`
///
/// When called as: `calculate_referral_amount(user_stake, pool_total_stake, protocol_fee, referral_cut_bps)`
/// returns `protocol_fee * (user_stake / pool_total_stake) * referral_cut_bps`.
pub fn calculate_referral_amount(
    user_stake: i128,
    pool_total_stake: i128,
    protocol_fee: i128,
    referral_cut_bps: i128,
) -> Result<i128, PredifiError> {
    if user_stake < 0 || pool_total_stake <= 0 || protocol_fee < 0 || referral_cut_bps < 0 || referral_cut_bps > 10_000 {
        return Err(PredifiError::InvalidAmount);
    }
    // User's proportional share of protocol fee:
    // user_fee_share = protocol_fee * user_stake / pool_total_stake
    let user_fee_share = protocol_fee.saturating_mul(user_stake) / pool_total_stake;
    // Referral bonus = user_fee_share * referral_cut_bps / 10_000
    Ok(user_fee_share.saturating_mul(referral_cut_bps) / 10_000)
}

/// Compute the final claim payout for a winner, net of fees.
///
/// Returns the full [`PayoutBreakdown`] so callers can audit each component.
pub fn calculate_claim_payout(input: &PayoutInput) -> Result<PayoutBreakdown, PredifiError> {
    let settlement = SettlementInput {
        user_stake: input.user_stake,
        winning_stake: input.winning_stake,
        pool_total_stake: input.pool_total_stake,
        fee_bps: input.fee_bps,
        already_claimed: false,
    };
    let (_, breakdown, _) = compute_settlement(&settlement)?;
    Ok(breakdown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calculate_odds_bps_basic() {
        // 50% odds = 5000 bps
        assert_eq!(calculate_odds_bps(500, 1000), 5000);
    }

    #[test]
    fn test_calculate_odds_bps_zero_inputs() {
        assert_eq!(calculate_odds_bps(0, 1000), 0);
        assert_eq!(calculate_odds_bps(500, 0), 0);
        assert_eq!(calculate_odds_bps(-1, 1000), 0);
        assert_eq!(calculate_odds_bps(500, -1), 0);
    }

    #[test]
    fn test_calculate_protocol_fee() {
        // 1% fee on 1000 = 10
        assert_eq!(calculate_protocol_fee(1000, 100), Ok(10));
    }

    #[test]
    fn test_calculate_winnings_equal_split() {
        // User with 500/1000 stake, pool = 1000, fee = 0
        assert_eq!(calculate_winnings(500, 1000, 1000, 0), Ok(500));
    }

    #[test]
    fn test_calculate_claim_payout_zero_fee() {
        let input = PayoutInput {
            user_stake: 500,
            winning_stake: 1000,
            pool_total_stake: 1000,
            fee_bps: 0,
        };
        let breakdown = calculate_claim_payout(&input).unwrap();
        assert_eq!(breakdown.winnings, 500);
        assert_eq!(breakdown.protocol_fee, 0);
    }

    #[test]
    fn test_quote_matches_claim_payout() {
        let input = PayoutInput {
            user_stake: 333,
            winning_stake: 1000,
            pool_total_stake: 1500,
            fee_bps: 250,
        };
        let breakdown = calculate_claim_payout(&input).unwrap();
        let quote = quote_settlement(&SettlementInput {
            user_stake: input.user_stake,
            winning_stake: input.winning_stake,
            pool_total_stake: input.pool_total_stake,
            fee_bps: input.fee_bps,
            already_claimed: false,
        })
        .unwrap();
        assert!(quote.eligible);
        assert_eq!(quote.winnings, breakdown.winnings);
        assert_eq!(quote.protocol_fee, breakdown.protocol_fee);
        assert_eq!(quote.net_payout, breakdown.net_payout);
    }

    #[test]
    fn test_quote_is_deterministic() {
        let input = SettlementInput {
            user_stake: 777,
            winning_stake: 1000,
            pool_total_stake: 2000,
            fee_bps: 100,
            already_claimed: false,
        };
        let first = quote_settlement(&input).unwrap();
        let second = quote_settlement(&input).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn test_quote_zero_stake_is_ineligible() {
        let quote = quote_settlement(&SettlementInput {
            user_stake: 0,
            winning_stake: 1000,
            pool_total_stake: 1000,
            fee_bps: 100,
            already_claimed: false,
        })
        .unwrap();
        assert!(!quote.eligible);
        assert_eq!(quote.winnings, 0);
        assert_eq!(quote.net_payout, 0);
    }

    #[test]
    fn test_quote_already_claimed_is_ineligible() {
        let quote = quote_settlement(&SettlementInput {
            user_stake: 500,
            winning_stake: 1000,
            pool_total_stake: 1000,
            fee_bps: 100,
            already_claimed: true,
        })
        .unwrap();
        assert!(!quote.eligible);
        // Components still reflect the deterministic settlement math.
        assert_eq!(quote.winnings, 495);
    }

    #[test]
    fn test_quote_rounding_dust() {
        // payout_pool = 1000 - 10 = 990; 3 winners of 333 each -> 330 each, dust = 990 - 990 = 0
        let quote = quote_settlement(&SettlementInput {
            user_stake: 333,
            winning_stake: 1000,
            pool_total_stake: 1000,
            fee_bps: 100,
            already_claimed: false,
        })
        .unwrap();
        assert_eq!(quote.winnings, 329);
        assert_eq!(quote.protocol_fee, 10);
        assert_eq!(quote.dust, 0);
    }

    #[test]
    fn test_quote_fee_cap() {
        // fee_bps = 10_000 -> entire pool is fee, payout_pool = 0
        let quote = quote_settlement(&SettlementInput {
            user_stake: 500,
            winning_stake: 1000,
            pool_total_stake: 1000,
            fee_bps: 10_000,
            already_claimed: false,
        })
        .unwrap();
        assert_eq!(quote.protocol_fee, 1000);
        assert_eq!(quote.winnings, 0);
        assert!(!quote.eligible);
    }

    #[test]
    fn test_quote_invalid_fee_rate() {
        let result = quote_settlement(&SettlementInput {
            user_stake: 500,
            winning_stake: 1000,
            pool_total_stake: 1000,
            fee_bps: 10_001,
            already_claimed: false,
        });
        assert_eq!(result, Err(PredifiError::InvalidAmount));
    }
}
