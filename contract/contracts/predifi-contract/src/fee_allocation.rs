//! Deterministic LP fee attribution (issue #276).
//!
//! Protocol fees accrue into a pool-wide ledger.  This module splits that
//! accrued total across providers so that:
//!
//! 1. the split depends only on each provider's share balance and a canonical
//!    provider key — never on the order providers happen to be iterated in;
//! 2. every unit of collected fee is allocated (the integer-division dust is
//!    assigned via the largest-remainder method with a deterministic tie-break
//!    on the provider key), so `sum(allocations) == total_fees` exactly;
//! 3. a provider's claimable amount can be read back without recomputing.
//!
//! The function is generic over an `Ord` key so the on-chain path can use
//! `soroban_sdk::Address` while native/WASM property tests can use integers.

use alloc::vec::Vec;

/// Input for one provider in a fee allocation round.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderInput<K> {
    /// Canonical, unique key used to break remainder ties deterministically.
    pub key: K,
    /// Provider's share balance at the time accrued fees are attributed.
    pub shares: i128,
}

/// A provider's deterministic share of the accrued fees.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeAllocation<K> {
    pub key: K,
    pub amount: i128,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FeeAllocationError {
    /// `total_fees` is negative.
    InvalidAmount,
    /// Total provider shares are zero or negative.
    NoShares,
    /// An intermediate product overflowed `i128`.
    Overflow,
}

/// Allocate `total_fees` across providers proportionally to their shares.
///
/// Returns allocations ordered by `key` ascending, independent of the order of
/// `providers`.  The sum of all returned amounts equals `total_fees` exactly.
pub fn allocate_fees<K: Ord + Clone>(
    total_fees: i128,
    providers: &[ProviderInput<K>],
) -> Result<Vec<FeeAllocation<K>>, FeeAllocationError> {
    if total_fees < 0 {
        return Err(FeeAllocationError::InvalidAmount);
    }
    if providers.is_empty() {
        return if total_fees == 0 {
            Ok(Vec::new())
        } else {
            Err(FeeAllocationError::NoShares)
        };
    }

    let mut total_shares: i128 = 0;
    for provider in providers {
        if provider.shares < 0 {
            return Err(FeeAllocationError::InvalidAmount);
        }
        total_shares = total_shares
            .checked_add(provider.shares)
            .ok_or(FeeAllocationError::Overflow)?;
    }
    if total_shares <= 0 {
        return Err(FeeAllocationError::NoShares);
    }

    let mut amounts: Vec<i128> = Vec::with_capacity(providers.len());
    let mut dust: Vec<(i128, K)> = Vec::with_capacity(providers.len());
    for provider in providers {
        let scaled = total_fees
            .checked_mul(provider.shares)
            .ok_or(FeeAllocationError::Overflow)?;
        amounts.push(scaled / total_shares);
        dust.push((scaled % total_shares, provider.key.clone()));
    }

    // Sum of floors can be below the total by at most (n - 1) units. Assign
    // those units by largest fractional remainder, breaking ties by key.
    let allocated: i128 = amounts.iter().copied().sum();
    let mut unallocated = total_fees - allocated;
    debug_assert!(unallocated >= 0 && unallocated <= providers.len() as i128);

    let mut order: Vec<usize> = (0..dust.len()).collect();
    order.sort_by(|&a, &b| dust[b].0.cmp(&dust[a].0).then_with(|| dust[a].1.cmp(&dust[b].1)));

    for index in order {
        if unallocated == 0 {
            break;
        }
        amounts[index] += 1;
        unallocated -= 1;
    }

    let mut result: Vec<FeeAllocation<K>> = providers
        .iter()
        .zip(amounts)
        .map(|(provider, amount)| FeeAllocation {
            key: provider.key.clone(),
            amount,
        })
        .collect();
    result.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(result)
}

/// Sum of all allocations (useful for conservation checks).
pub fn total_allocated<K>(allocations: &[FeeAllocation<K>]) -> i128 {
    allocations.iter().map(|a| a.amount).sum()
}

/// Claimable amount for one provider in an allocation result.
pub fn claimable_for<K: Eq>(allocations: &[FeeAllocation<K>], key: &K) -> i128 {
    allocations
        .iter()
        .find(|a| &a.key == key)
        .map(|a| a.amount)
        .unwrap_or(0)
}

/// A market-scoped view of protocol fee attribution (issue #415).
///
/// Each record ties an allocation to the market/pool that originated the fee,
/// so protocol revenue can be audited per market and reconciled against the
/// global fee total.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketFeeAllocation<M, K> {
    /// Identifier of the originating market/pool.
    pub market: M,
    /// Provider key receiving the allocation.
    pub key: K,
    /// Amount attributed to the provider for this market.
    pub amount: i128,
}

/// Input for one market's accrued protocol fees.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketFeeInput<M, K> {
    /// Identifier of the originating market/pool.
    pub market: M,
    /// Total protocol fees accrued by this market.
    pub total_fees: i128,
    /// Providers (with share balances) eligible for this market's fees.
    pub providers: Vec<ProviderInput<K>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MarketFeeAllocationError {
    /// A market's `total_fees` is negative.
    InvalidAmount,
    /// A market has no positive provider shares.
    NoShares,
    /// An intermediate product overflowed `i128`.
    Overflow,
    /// The sum of per-market totals overflowed `i128`.
    TotalOverflow,
}

/// Allocate protocol fees per originating market, preserving the deterministic
/// allocation guarantees of [`allocate_fees`] within each market.
///
/// Returns records ordered by `(market, key)` ascending, independent of the
/// order of `markets` or of the providers within each market.  The sum of all
/// returned amounts equals the sum of every market's `total_fees` exactly.
pub fn allocate_fees_by_market<M: Ord + Clone, K: Ord + Clone>(
    markets: &[MarketFeeInput<M, K>],
) -> Result<Vec<MarketFeeAllocation<M, K>>, MarketFeeAllocationError> {
    let mut result: Vec<MarketFeeAllocation<M, K>> = Vec::new();
    for market in markets {
        let allocations = allocate_fees(market.total_fees, &market.providers).map_err(|e| match e {
            FeeAllocationError::InvalidAmount => MarketFeeAllocationError::InvalidAmount,
            FeeAllocationError::NoShares => MarketFeeAllocationError::NoShares,
            FeeAllocationError::Overflow => MarketFeeAllocationError::Overflow,
        })?;
        for allocation in allocations {
            result.push(MarketFeeAllocation {
                market: market.market.clone(),
                key: allocation.key,
                amount: allocation.amount,
            });
        }
    }
    result.sort_by(|a, b| {
        a.market
            .cmp(&b.market)
            .then_with(|| a.key.cmp(&b.key))
    });
    Ok(result)
}

/// Total protocol fees attributed to a single market.
pub fn market_total<M: Eq, K>(allocations: &[MarketFeeAllocation<M, K>], market: &M) -> i128 {
    allocations
        .iter()
        .filter(|a| &a.market == market)
        .map(|a| a.amount)
        .sum()
}

/// Sum of all market-scoped allocations (global reconciliation check).
pub fn total_allocated_by_market<M, K>(allocations: &[MarketFeeAllocation<M, K>]) -> i128 {
    allocations.iter().map(|a| a.amount).sum()
}

/// Claimable amount for one provider within one market.
pub fn claimable_for_market<M: Eq, K: Eq>(
    allocations: &[MarketFeeAllocation<M, K>],
    market: &M,
    key: &K,
) -> i128 {
    allocations
        .iter()
        .find(|a| &a.market == market && &a.key == key)
        .map(|a| a.amount)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn providers(shares: &[(u32, i128)]) -> Vec<ProviderInput<u32>> {
        shares
            .iter()
            .map(|&(key, s)| ProviderInput { key, shares: s })
            .collect()
    }

    #[test]
    fn per_market_totals_sum_to_global_total() {
        let markets = vec![
            MarketFeeInput {
                market: 2u32,
                total_fees: 1_000,
                providers: providers(&[(1, 1), (2, 1), (3, 1)]),
            },
            MarketFeeInput {
                market: 1u32,
                total_fees: 777,
                providers: providers(&[(1, 3), (2, 2)]),
            },
        ];
        let allocations = allocate_fees_by_market(&markets).unwrap();
        assert_eq!(total_allocated_by_market(&allocations), 1_777);
        assert_eq!(market_total(&allocations, &1u32), 777);
        assert_eq!(market_total(&allocations, &2u32), 1_000);
        // Deterministic ordering by (market, key).
        let keys: Vec<(u32, u32)> = allocations.iter().map(|a| (a.market, a.key)).collect();
        assert_eq!(keys, vec![(1, 1), (1, 2), (2, 1), (2, 2), (2, 3)]);
    }

    #[test]
    fn market_allocation_is_order_independent() {
        let a = vec![
            MarketFeeInput {
                market: 1u32,
                total_fees: 100,
                providers: providers(&[(1, 1), (2, 1), (3, 1)]),
            },
            MarketFeeInput {
                market: 2u32,
                total_fees: 50,
                providers: providers(&[(1, 1), (2, 1)]),
            },
        ];
        let mut b = a.clone();
        b.reverse();
        b[0].providers.reverse();
        assert_eq!(
            allocate_fees_by_market(&a).unwrap(),
            allocate_fees_by_market(&b).unwrap()
        );
    }

    #[test]
    fn market_allocation_reports_errors() {
        let bad = vec![MarketFeeInput {
            market: 1u32,
            total_fees: -1,
            providers: providers(&[(1, 1)]),
        }];
        assert_eq!(
            allocate_fees_by_market(&bad),
            Err(MarketFeeAllocationError::InvalidAmount)
        );

        let no_shares = vec![MarketFeeInput {
            market: 1u32,
            total_fees: 10,
            providers: providers(&[(1, 0)]),
        }];
        assert_eq!(
            allocate_fees_by_market(&no_shares),
            Err(MarketFeeAllocationError::NoShares)
        );
    }

    #[test]
    fn claimable_for_market_scopes_by_market_and_key() {
        let markets = vec![MarketFeeInput {
            market: 7u32,
            total_fees: 10,
            providers: providers(&[(1, 1), (2, 1)]),
        }];
        let allocations = allocate_fees_by_market(&markets).unwrap();
        assert_eq!(claimable_for_market(&allocations, &7u32, &1u32), 5);
        assert_eq!(claimable_for_market(&allocations, &8u32, &1u32), 0);
    }
}
