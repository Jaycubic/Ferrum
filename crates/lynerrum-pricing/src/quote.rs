// SPDX-License-Identifier: AGPL-3.0-only
//! The price calculation. The same inputs always give the same quote.
//!
//! The steps, in this order:
//!
//! 1. **base**: the price of one unit on the base list, times the quantity.
//! 2. **contract**: the difference that the buyer's own list makes, if it has a price
//!    for this quantity. A contract price holds even when the base list is cheaper.
//! 3. **tier**: the difference that the quantity makes. Every unit costs the price of
//!    the highest tier reached.
//! 4. **promotion**: of the promotions that apply by themselves, the one that saves
//!    most. They do not add up.
//! 5. **coupon**: on what is left.
//! 6. **extension**: discounts proposed from outside, on what is left.
//! 7. **shipping**.
//! 8. **tax**: added, or already inside the prices.
//!
//! A discount on several lines is divided between them by their amounts with the
//! largest-remainder method: everybody gets the whole paise of their share, and the
//! paise left over go to the largest fractions, then to the lowest variant id.
//!
//! Percentages, taxes and conversions round once each, half up.
//!
//! **What holds for every quote**, and is tested with random inputs:
//! - The steps add up to the total, and so do `subtotal - discount + shipping`, plus
//!   tax when it is not inside the prices.
//! - The line totals add up to `subtotal - discount`, and all line taxes and the
//!   shipping tax to `tax`.
//! - No line, tax or total is negative.
//! - The order of the lines changes nothing but the order of the lines.
//! - For a cart of one product, with the same discounts applied and one tax rate, more
//!   units within the same tier never cost less in total. Across a tier they may:
//!   10 units at ₹80 cost less than 9 at ₹100. The price of one unit never rises with
//!   the quantity.

use std::collections::{BTreeMap, BTreeSet};

use lynerrum_kernel::{Currency, Money, Qty, VariantId};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

pub const MAX_LINES: usize = 200;
const MAX_PROPOSED: usize = 10;
/// The largest whole number that JavaScript keeps exactly: 2^53 - 1.
const MAX_AMOUNT: i128 = 9_007_199_254_740_991;
const WHOLE: i128 = 10_000;

/// The price of one unit from this quantity on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tier {
    pub min_quantity: u32,
    pub unit: i64,
}

/// One variant's prices on one list, smallest quantity first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prices {
    pub tiers: Vec<Tier>,
    pub tax_inclusive: bool,
}

impl Prices {
    fn first(&self) -> Option<i64> {
        self.tiers.first().map(|t| t.unit)
    }

    fn at(&self, quantity: u32) -> Option<i64> {
        self.tiers
            .iter()
            .rfind(|t| t.min_quantity <= quantity)
            .map(|t| t.unit)
    }
}

/// A tax rate that applies when one unit costs more than `over`, before tax.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateBand {
    pub over: i64,
    pub rate_bp: u32,
}

#[derive(Clone, Debug)]
pub struct InputLine {
    pub variant: VariantId,
    pub sku: String,
    pub title: String,
    pub quantity: Qty,
    pub base: Option<Prices>,
    pub contract: Option<Prices>,
    /// Lowest first. The first has `over` 0.
    pub rates: Vec<RateBand>,
    /// On the base list.
    pub lowest_30_days: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    /// Basis points: 1,000 is 10%.
    Percent(u32),
    /// Minor units.
    Amount(i64),
}

#[derive(Clone, Debug)]
pub struct Discount {
    pub id: Uuid,
    pub label: String,
    pub value: Value,
    /// The goods must cost at least this, before any discount.
    pub min_total: Option<i64>,
    /// The products it is for, or all.
    pub only: Option<BTreeSet<VariantId>>,
}

/// A discount that came from outside, such as a tenant's extension. It can never
/// take off more than the goods cost, and it always shows its label.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposedDiscount {
    pub label: String,
    /// Minor units, above 0.
    pub amount: i64,
    /// One product, or the whole order.
    pub variant_id: Option<Uuid>,
}

#[derive(Clone, Debug)]
pub struct QuoteInputs {
    pub id: Uuid,
    pub now: OffsetDateTime,
    pub currency: Currency,
    /// How the answer shows prices. Lists that differ are converted.
    pub tax_inclusive: bool,
    pub lines: Vec<InputLine>,
    /// Those that apply by themselves and are running now.
    pub promotions: Vec<Discount>,
    /// The code the buyer typed, and what it gives.
    pub coupon: Option<(String, Discount)>,
    pub proposed: Vec<ProposedDiscount>,
    /// What delivery costs, with tax or without as `tax_inclusive` says.
    pub shipping: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Base,
    Contract,
    Tier,
    Promotion,
    Coupon,
    Extension,
    Shipping,
    Tax,
    /// Not used yet: nothing in a quote is rounded off at the end.
    Rounding,
}

/// One step that led to the total. The steps add up to the total exactly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QuoteStep {
    pub kind: StepKind,
    /// Null for a step that concerns the whole order.
    pub variant_id: Option<Uuid>,
    pub label: String,
    pub amount: Money,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QuoteLine {
    pub variant_id: Uuid,
    pub sku: String,
    pub title: String,
    pub quantity: u32,
    /// The price of one unit before discounts.
    pub unit: Money,
    /// Lowest unit price of the 30 days before the present price began. Null when
    /// there is no honest one.
    pub lowest_30_days: Option<Money>,
    /// After this line's share of the discounts, and before tax unless the prices
    /// include it.
    pub total: Money,
    pub tax_rate_bp: u32,
    pub tax: Money,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub id: Uuid,
    pub lines: Vec<QuoteLine>,
    pub steps: Vec<QuoteStep>,
    /// The goods before discounts.
    pub subtotal: Money,
    pub discount: Money,
    pub shipping: Money,
    /// Delivery is taxed at the highest rate among the goods.
    pub shipping_tax_rate_bp: u32,
    pub shipping_tax: Money,
    /// Of the goods and of the delivery.
    pub tax: Money,
    pub total: Money,
    /// Taxes are already inside the prices.
    pub tax_inclusive: bool,
    pub coupon: Option<String>,
    /// The promotions that this quote uses, coupon included. An order redeems them.
    pub promotion_ids: Vec<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub expires_at: OffsetDateTime,
    /// Ed25519 over the canonical JSON of this object without `signature`, in
    /// base64url. Empty until it is signed.
    pub signature: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum QuoteError {
    #[error("no price for variant {0}")]
    NoPrice(VariantId),
    #[error("the coupon cannot be used")]
    CouponNotValid,
    #[error("the amounts are too large")]
    TooLarge,
    #[error("{0}")]
    Invalid(&'static str),
}

/// `a * b / c`, half up. None of them is negative, and `c` is not 0.
fn share(a: i128, b: i128, c: i128) -> Result<i128, QuoteError> {
    a.checked_mul(b)
        .and_then(|product| product.checked_add(c / 2))
        .and_then(|sum| sum.checked_div(c))
        .ok_or(QuoteError::TooLarge)
}

fn tax_inside(amount: i128, rate_bp: u32) -> Result<i128, QuoteError> {
    let rate = i128::from(rate_bp);
    share(amount, rate, WHOLE + rate)
}

fn tax_on_top(amount: i128, rate_bp: u32) -> Result<i128, QuoteError> {
    share(amount, i128::from(rate_bp), WHOLE)
}

/// The rate for `quantity` units that cost `amount` together. Where the price of one
/// unit decides the rate, it is the price before tax and after discounts, as the law
/// says. With tax inside, that price itself depends on the rate: start with the
/// lowest band and go up while the price is over the next limit.
fn rate(
    rates: &[RateBand],
    amount: i128,
    quantity: i128,
    inclusive: bool,
) -> Result<u32, QuoteError> {
    let mut rate = match rates.first() {
        Some(first) if first.over == 0 => first.rate_bp,
        _ => return Err(QuoteError::Invalid("a product has no tax rate today")),
    };
    for band in &rates[1..] {
        let before_tax = if inclusive {
            amount - tax_inside(amount, rate)?
        } else {
            amount
        };
        if before_tax > i128::from(band.over) * quantity {
            rate = band.rate_bp;
        }
    }
    Ok(rate)
}

/// The same price on a list of the other kind.
fn convert(unit: i64, rates: &[RateBand], from: bool, to: bool) -> Result<i128, QuoteError> {
    let unit = i128::from(unit);
    if from == to {
        return Ok(unit);
    }
    let rate = rate(rates, unit, 1, from)?;
    Ok(if from {
        unit - tax_inside(unit, rate)?
    } else {
        unit + tax_on_top(unit, rate)?
    })
}

/// Divides `amount` between the lines by their size. Each share is at most its line,
/// because `amount` is at most their sum. `lines` must be in the order of their ids.
fn allocate(amount: i128, lines: &[i128]) -> Result<Vec<i128>, QuoteError> {
    let sum: i128 = lines.iter().sum();
    if sum == 0 {
        return Ok(vec![0; lines.len()]);
    }
    let mut shares = Vec::with_capacity(lines.len());
    let mut rests = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let exact = amount.checked_mul(*line).ok_or(QuoteError::TooLarge)?;
        shares.push(exact / sum);
        rests.push((exact % sum, i));
    }
    let given: i128 = shares.iter().sum();
    let left = usize::try_from(amount - given).map_err(|_| QuoteError::TooLarge)?;
    rests.sort_by_key(|(rest, i)| (std::cmp::Reverse(*rest), *i));
    for (_, i) in rests.into_iter().take(left) {
        shares[i] += 1;
    }
    Ok(shares)
}

/// Such as 18% or 0.25%.
fn percent(bp: u32) -> String {
    let (whole, part) = (bp / 100, bp % 100);
    if part == 0 {
        format!("{whole}%")
    } else {
        format!("{whole}.{}%", format!("{part:02}").trim_end_matches('0'))
    }
}

struct Working<'a> {
    line: &'a InputLine,
    unit: i128,
    lowest: Option<i128>,
    /// What the line costs after the discounts so far.
    left: i128,
}

struct Calculation<'a> {
    currency: Currency,
    lines: Vec<Working<'a>>,
    steps: Vec<QuoteStep>,
    subtotal: i128,
}

impl Calculation<'_> {
    fn money(&self, amount: i128) -> Result<Money, QuoteError> {
        if !(-MAX_AMOUNT..=MAX_AMOUNT).contains(&amount) {
            return Err(QuoteError::TooLarge);
        }
        let minor = i64::try_from(amount).map_err(|_| QuoteError::TooLarge)?;
        Ok(Money::new(minor, self.currency))
    }

    fn step(
        &mut self,
        kind: StepKind,
        variant: Option<VariantId>,
        label: impl Into<String>,
        amount: i128,
    ) -> Result<(), QuoteError> {
        let amount = self.money(amount)?;
        self.steps.push(QuoteStep {
            kind,
            variant_id: variant.map(|v| v.0),
            label: label.into(),
            amount,
        });
        Ok(())
    }

    /// What each line still costs, or 0 where the discount does not apply.
    fn eligible(&self, only: Option<&BTreeSet<VariantId>>) -> Vec<i128> {
        self.lines
            .iter()
            .map(|l| match only {
                Some(only) if !only.contains(&l.line.variant) => 0,
                _ => l.left,
            })
            .collect()
    }

    /// What a discount takes off now. 0 means that it does not apply.
    fn worth(&self, discount: &Discount) -> Result<i128, QuoteError> {
        if discount
            .min_total
            .is_some_and(|least| self.subtotal < i128::from(least))
        {
            return Ok(0);
        }
        let sum: i128 = self.eligible(discount.only.as_ref()).iter().sum();
        match discount.value {
            Value::Percent(bp) => share(sum, i128::from(bp.min(10_000)), WHOLE),
            Value::Amount(amount) => Ok(i128::from(amount.max(0)).min(sum)),
        }
    }

    fn take_off(
        &mut self,
        kind: StepKind,
        label: &str,
        amount: i128,
        only: Option<&BTreeSet<VariantId>>,
    ) -> Result<(), QuoteError> {
        let shares = allocate(amount, &self.eligible(only))?;
        for (line, share) in self.lines.iter_mut().zip(shares) {
            line.left -= share;
        }
        let variant = only
            .filter(|only| only.len() == 1)
            .and_then(|only| only.first().copied());
        self.step(kind, variant, label, -amount)
    }
}

/// Merges lines of the same product. The answer is in the order of ids.
fn merge(lines: &[InputLine]) -> Result<Vec<InputLine>, QuoteError> {
    let mut merged: BTreeMap<VariantId, InputLine> = BTreeMap::new();
    for line in lines {
        if let Some(known) = merged.get_mut(&line.variant) {
            known.quantity = known
                .quantity
                .get()
                .checked_add(line.quantity.get())
                .and_then(Qty::new)
                .ok_or(QuoteError::Invalid("a quantity is too large"))?;
        } else {
            merged.insert(line.variant, line.clone());
        }
    }
    Ok(merged.into_values().collect())
}

/// The price of a cart, step by step. See the top of this file for the rules.
pub fn quote(inputs: &QuoteInputs) -> Result<Quote, QuoteError> {
    if inputs.lines.is_empty() {
        return Err(QuoteError::Invalid("the cart is empty"));
    }
    if inputs.lines.len() > MAX_LINES {
        return Err(QuoteError::Invalid("the cart has too many lines"));
    }
    if inputs.shipping < 0 {
        return Err(QuoteError::Invalid(
            "delivery cannot cost less than nothing",
        ));
    }
    let lines = merge(&inputs.lines)?;
    let mut c = Calculation {
        currency: inputs.currency,
        lines: Vec::with_capacity(lines.len()),
        steps: Vec::new(),
        subtotal: 0,
    };
    for line in &lines {
        price_line(&mut c, line, inputs.tax_inclusive)?;
    }
    let promotion_ids = discounts(&mut c, inputs)?;

    let shipping = i128::from(inputs.shipping);
    if shipping > 0 {
        c.step(StepKind::Shipping, None, "Delivery", shipping)?;
    }
    finish(c, inputs, &lines, shipping, promotion_ids)
}

/// Steps 1 to 3.
fn price_line<'a>(
    c: &mut Calculation<'a>,
    line: &'a InputLine,
    inclusive: bool,
) -> Result<(), QuoteError> {
    let id = line.variant;
    let quantity = line.quantity.get();
    let count = i128::from(quantity);
    let convert =
        |unit: i64, prices: &Prices| convert(unit, &line.rates, prices.tax_inclusive, inclusive);
    let of_list = |prices: Option<&Prices>| -> Result<Option<(i128, i128)>, QuoteError> {
        let Some(prices) = prices else {
            return Ok(None);
        };
        match (prices.first(), prices.at(quantity)) {
            (Some(first), Some(unit)) => {
                Ok(Some((convert(first, prices)?, convert(unit, prices)?)))
            }
            _ => Ok(None),
        }
    };
    let base = of_list(line.base.as_ref())?;
    let contract = of_list(line.contract.as_ref())?;
    let (first, unit) = contract.or(base).ok_or(QuoteError::NoPrice(id))?;

    match base {
        Some((base, _)) => {
            c.step(StepKind::Base, Some(id), &line.title, base * count)?;
            if contract.is_some() && first != base {
                c.step(
                    StepKind::Contract,
                    Some(id),
                    "Your contract price",
                    (first - base) * count,
                )?;
            }
        }
        None => c.step(StepKind::Contract, Some(id), &line.title, first * count)?,
    }
    if unit != first {
        c.step(
            StepKind::Tier,
            Some(id),
            format!("Price for {quantity} units"),
            (unit - first) * count,
        )?;
    }

    // A past price of the base list says nothing about a contract price.
    let lowest = match (line.lowest_30_days, &line.base, contract) {
        (Some(lowest), Some(base), None) => Some(convert(lowest, base)?),
        _ => None,
    };
    let left = unit.checked_mul(count).ok_or(QuoteError::TooLarge)?;
    c.subtotal += left;
    c.lines.push(Working {
        line,
        unit,
        lowest,
        left,
    });
    Ok(())
}

/// Steps 4 to 6. Returns the ids of what was used.
fn discounts(c: &mut Calculation<'_>, inputs: &QuoteInputs) -> Result<Vec<Uuid>, QuoteError> {
    let mut used = Vec::new();
    let mut best: Option<(i128, &Discount)> = None;
    for promotion in &inputs.promotions {
        let worth = c.worth(promotion)?;
        // Of two that save the same, the one with the lowest id, whatever their order.
        let better = best.is_none_or(|(most, chosen)| {
            worth > most || (worth == most && promotion.id < chosen.id)
        });
        if worth > 0 && better {
            best = Some((worth, promotion));
        }
    }
    if let Some((worth, promotion)) = best {
        c.take_off(
            StepKind::Promotion,
            &promotion.label,
            worth,
            promotion.only.as_ref(),
        )?;
        used.push(promotion.id);
    }

    if let Some((code, coupon)) = &inputs.coupon {
        let worth = c.worth(coupon)?;
        if worth == 0 {
            return Err(QuoteError::CouponNotValid);
        }
        let label = format!("{} ({code})", coupon.label);
        c.take_off(StepKind::Coupon, &label, worth, coupon.only.as_ref())?;
        used.push(coupon.id);
    }

    if inputs.proposed.len() > MAX_PROPOSED {
        return Err(QuoteError::Invalid("too many proposed discounts"));
    }
    for proposed in &inputs.proposed {
        let label = proposed.label.trim();
        if label.is_empty() || label.chars().count() > 100 || label.chars().any(char::is_control) {
            return Err(QuoteError::Invalid(
                "a proposed discount needs a label of 1 to 100 characters",
            ));
        }
        if proposed.amount <= 0 {
            return Err(QuoteError::Invalid(
                "a proposed discount must be above 0: it cannot raise a price",
            ));
        }
        let only = proposed
            .variant_id
            .map(|id| BTreeSet::from([VariantId(id)]));
        let left: i128 = c.eligible(only.as_ref()).iter().sum();
        let worth = i128::from(proposed.amount).min(left);
        if worth > 0 {
            c.take_off(StepKind::Extension, label, worth, only.as_ref())?;
        }
    }
    used.sort_unstable();
    Ok(used)
}

/// Step 8, and the sums.
fn finish(
    mut c: Calculation<'_>,
    inputs: &QuoteInputs,
    lines: &[InputLine],
    shipping: i128,
    promotion_ids: Vec<Uuid>,
) -> Result<Quote, QuoteError> {
    let tax_of = |amount: i128, rate: u32| {
        if inputs.tax_inclusive {
            tax_inside(amount, rate)
        } else {
            tax_on_top(amount, rate)
        }
    };
    let mut taxes: BTreeMap<u32, i128> = BTreeMap::new();
    let mut answer: BTreeMap<VariantId, QuoteLine> = BTreeMap::new();
    let mut goods = 0;
    for l in &c.lines {
        let count = i128::from(l.line.quantity.get());
        let rate = rate(&l.line.rates, l.left, count, inputs.tax_inclusive)?;
        let tax = tax_of(l.left, rate)?;
        *taxes.entry(rate).or_default() += tax;
        goods += l.left;
        answer.insert(
            l.line.variant,
            QuoteLine {
                variant_id: l.line.variant.0,
                sku: l.line.sku.clone(),
                title: l.line.title.clone(),
                quantity: l.line.quantity.get(),
                unit: c.money(l.unit)?,
                lowest_30_days: l.lowest.map(|lowest| c.money(lowest)).transpose()?,
                total: c.money(l.left)?,
                tax_rate_bp: rate,
                tax: c.money(tax)?,
            },
        );
    }
    let shipping_rate = taxes.keys().next_back().copied().unwrap_or(0);
    let shipping_tax = tax_of(shipping, shipping_rate)?;
    *taxes.entry(shipping_rate).or_default() += shipping_tax;
    let tax: i128 = taxes.values().sum();

    let mut total = goods + shipping;
    if inputs.tax_inclusive {
        c.step(StepKind::Tax, None, "Taxes are included in the prices", 0)?;
    } else {
        total += tax;
        for (rate, amount) in taxes.iter().rev() {
            c.step(
                StepKind::Tax,
                None,
                format!("Tax {}", percent(*rate)),
                *amount,
            )?;
        }
    }

    // In the order the buyer gave.
    let mut shown = Vec::with_capacity(lines.len());
    for line in &inputs.lines {
        shown.extend(answer.remove(&line.variant));
    }
    let created_at = inputs
        .now
        .to_offset(time::UtcOffset::UTC)
        .replace_nanosecond(0)
        .map_err(|_| QuoteError::Invalid("impossible time"))?;
    Ok(Quote {
        id: inputs.id,
        lines: shown,
        subtotal: c.money(c.subtotal)?,
        discount: c.money(c.subtotal - goods)?,
        shipping: c.money(shipping)?,
        shipping_tax_rate_bp: shipping_rate,
        shipping_tax: c.money(shipping_tax)?,
        tax: c.money(tax)?,
        total: c.money(total)?,
        steps: c.steps,
        tax_inclusive: inputs.tax_inclusive,
        coupon: inputs.coupon.as_ref().map(|(code, _)| code.clone()),
        promotion_ids,
        created_at,
        expires_at: created_at + crate::sign::QUOTE_LIFETIME,
        signature: String::new(),
    })
}
