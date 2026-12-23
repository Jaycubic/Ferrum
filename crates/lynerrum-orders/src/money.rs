// SPDX-License-Identifier: AGPL-3.0-only
//! Dividing money and tax without losing a paisa.

use lynerrum_kernel::{Currency, Money};
use lynerrum_pricing::split_tax;

use crate::OrderError;

const TOO_LARGE: OrderError = OrderError::Broken("an amount is too large");

pub(crate) fn sum(
    amounts: impl IntoIterator<Item = Money>,
    currency: Currency,
) -> Result<Money, OrderError> {
    amounts.into_iter().try_fold(
        Money::new(0, currency),
        |sum, one| Ok(sum.checked_add(one)?),
    )
}

/// One row of a tax document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Split {
    pub taxable: Money,
    pub cgst: Money,
    pub sgst: Money,
    pub igst: Money,
    pub total: Money,
}

impl Split {
    pub(crate) fn of(total: Money, tax: Money, interstate: bool) -> Result<Self, OrderError> {
        let parts = split_tax(tax, interstate);
        Ok(Self {
            taxable: total.checked_sub(tax)?,
            cgst: parts.cgst,
            sgst: parts.sgst,
            igst: parts.igst,
            total,
        })
    }

    pub(crate) fn tax(&self) -> Result<Money, OrderError> {
        Ok(self.cgst.checked_add(self.sgst)?.checked_add(self.igst)?)
    }

    fn minus(&self, other: &Self) -> Result<Self, OrderError> {
        Ok(Self {
            taxable: self.taxable.checked_sub(other.taxable)?,
            cgst: self.cgst.checked_sub(other.cgst)?,
            sgst: self.sgst.checked_sub(other.sgst)?,
            igst: self.igst.checked_sub(other.igst)?,
            total: self.total.checked_sub(other.total)?,
        })
    }

    /// The part of this row that a credit of `amount` takes, after `before` was
    /// credited already. The tax up to each point is rounded, not the tax of each
    /// credit, so credits for the whole row add up to exactly its tax.
    pub(crate) fn credit(&self, before: i64, amount: i64) -> Result<Self, OrderError> {
        let interstate = self.igst.minor() != 0;
        let upto = |minor: i64| -> Result<Self, OrderError> {
            let tax = part(self.tax()?.minor(), minor, self.total.minor())?;
            let currency = self.total.currency();
            Self::of(
                Money::new(minor, currency),
                Money::new(tax, currency),
                interstate,
            )
        };
        upto(before.checked_add(amount).ok_or(TOO_LARGE)?)?.minus(&upto(before)?)
    }
}

/// `whole * of / all`, half up. None is negative; nothing of nothing is nothing.
fn part(whole: i64, of: i64, all: i64) -> Result<i64, OrderError> {
    if all == 0 {
        return Ok(0);
    }
    let all = i128::from(all);
    let twice = i128::from(whole) * i128::from(of) * 2 + all;
    i64::try_from(twice / (all * 2)).map_err(|_| TOO_LARGE)
}

/// Divides `amount` by the weights: everybody gets the whole part of their share, and
/// what is left goes, one by one, to the largest fractions and then to the first.
/// Nobody gets more than their weight as long as `amount` is not above their sum.
pub(crate) fn share(amount: i64, weights: &[i64]) -> Result<Vec<i64>, OrderError> {
    let all: i128 = weights.iter().map(|w| i128::from(*w)).sum();
    if all == 0 {
        return Ok(vec![0; weights.len()]);
    }
    let mut shares = Vec::with_capacity(weights.len());
    let mut fractions = Vec::with_capacity(weights.len());
    for (at, weight) in weights.iter().enumerate() {
        let exact = i128::from(amount) * i128::from(*weight);
        shares.push(i64::try_from(exact / all).map_err(|_| TOO_LARGE)?);
        fractions.push((exact % all, at));
    }
    let mut left = amount - shares.iter().sum::<i64>();
    fractions.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for (_, at) in fractions {
        if left == 0 {
            break;
        }
        shares[at] += 1;
        left -= 1;
    }
    Ok(shares)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn shares_add_up_and_fit(
            weights in prop::collection::vec(0i64..1_000_000_000, 1..20),
            percent in 0i64..=100,
        ) {
            let all: i64 = weights.iter().sum();
            let amount = all / 100 * percent;
            let shares = share(amount, &weights).unwrap();
            prop_assert_eq!(shares.iter().sum::<i64>(), amount);
            for (share, weight) in shares.iter().zip(&weights) {
                prop_assert!((0..=*weight).contains(share));
            }
        }

        #[test]
        fn credits_never_go_below_zero_and_end_at_the_whole_row(
            total in 1i64..10_000_000,
            rate in prop::sample::select(vec![0i64, 500, 1_200, 1_800, 2_800, 4_000]),
            interstate: bool,
            cuts in prop::collection::vec(1i64..500_000, 0..12),
        ) {
            let inr = |minor| Money::new(minor, Currency::INR);
            let tax = total * rate / (10_000 + rate);
            let row = Split::of(inr(total), inr(tax), interstate).unwrap();
            let mut done = 0;
            let mut sums = [0i64; 5];
            for cut in cuts.into_iter().chain([i64::MAX]) {
                let amount = cut.min(total - done);
                let one = row.credit(done, amount).unwrap();
                let parts = [one.taxable, one.cgst, one.sgst, one.igst, one.total];
                for (sum, part) in sums.iter_mut().zip(parts) {
                    prop_assert!(part.minor() >= 0, "{one:?}");
                    *sum += part.minor();
                }
                prop_assert_eq!(one.total.minor(), amount);
                done += amount;
            }
            let whole = [row.taxable, row.cgst, row.sgst, row.igst, row.total];
            prop_assert_eq!(sums, whole.map(Money::minor));
        }
    }
}
