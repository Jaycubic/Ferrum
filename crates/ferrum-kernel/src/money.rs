// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;
use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};
use utoipa::openapi::{RefOr, Schema};
use utoipa::{PartialSchema, ToSchema};

use crate::Qty;

/// A supported currency. Codes are ISO 4217, in capitals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Currency(Code);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Code {
    Inr,
    Usd,
    Eur,
    Gbp,
    Aed,
    Jpy,
    Kwd,
}

impl Currency {
    pub const INR: Self = Self(Code::Inr);

    pub fn parse(code: &str) -> Result<Self, MoneyError> {
        Ok(Self(match code {
            "INR" => Code::Inr,
            "USD" => Code::Usd,
            "EUR" => Code::Eur,
            "GBP" => Code::Gbp,
            "AED" => Code::Aed,
            "JPY" => Code::Jpy,
            "KWD" => Code::Kwd,
            _ => return Err(MoneyError::UnknownCurrency),
        }))
    }

    /// The ISO 4217 code, in capitals.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self.0 {
            Code::Inr => "INR",
            Code::Usd => "USD",
            Code::Eur => "EUR",
            Code::Gbp => "GBP",
            Code::Aed => "AED",
            Code::Jpy => "JPY",
            Code::Kwd => "KWD",
        }
    }

    /// Digits after the decimal point: 2 for INR, 0 for JPY, 3 for KWD.
    #[must_use]
    pub fn exponent(self) -> u8 {
        match self.0 {
            Code::Jpy => 0,
            Code::Kwd => 3,
            Code::Inr | Code::Usd | Code::Eur | Code::Gbp | Code::Aed => 2,
        }
    }
}

/// An exact amount: a whole number of minor units (paise, cents) and a currency.
/// In JSON, ₹1,299.00 is `{"amount":129900,"currency":"INR"}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "Shape", try_from = "Shape")]
pub struct Money {
    minor: i64,
    currency: Currency,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MoneyError {
    #[error("unknown currency")]
    UnknownCurrency,
    #[error("amounts are in different currencies")]
    CurrencyMismatch,
    #[error("amount is too large")]
    Overflow,
}

/// How money travels in JSON.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Shape {
    /// Whole minor units: 129900 is ₹1,299.00.
    amount: i64,
    #[schema(example = "INR")]
    currency: Cow<'static, str>,
}

impl From<Money> for Shape {
    fn from(money: Money) -> Self {
        Self {
            amount: money.minor,
            currency: Cow::Borrowed(money.currency.code()),
        }
    }
}

impl TryFrom<Shape> for Money {
    type Error = MoneyError;

    fn try_from(shape: Shape) -> Result<Self, MoneyError> {
        Ok(Self::new(shape.amount, Currency::parse(&shape.currency)?))
    }
}

impl PartialSchema for Money {
    fn schema() -> RefOr<Schema> {
        Shape::schema()
    }
}

impl ToSchema for Money {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("Money")
    }
}

impl Money {
    #[must_use]
    pub fn new(minor: i64, currency: Currency) -> Self {
        Self { minor, currency }
    }

    #[must_use]
    pub fn minor(self) -> i64 {
        self.minor
    }

    #[must_use]
    pub fn currency(self) -> Currency {
        self.currency
    }

    pub fn checked_add(self, other: Self) -> Result<Self, MoneyError> {
        self.same_currency(other)?;
        self.with(self.minor.checked_add(other.minor))
    }

    pub fn checked_sub(self, other: Self) -> Result<Self, MoneyError> {
        self.same_currency(other)?;
        self.with(self.minor.checked_sub(other.minor))
    }

    pub fn times(self, qty: Qty) -> Result<Self, MoneyError> {
        self.with(self.minor.checked_mul(i64::from(qty.get())))
    }

    /// A share of the amount, where 10,000 basis points is the whole.
    /// Halves round away from zero.
    pub fn basis_points(self, bp: u32) -> Result<Self, MoneyError> {
        const WHOLE: i128 = 10_000;
        // An i64 times a u32 always fits in an i128.
        let exact = i128::from(self.minor) * i128::from(bp);
        let rounded = (exact + exact.signum() * (WHOLE / 2)) / WHOLE;
        self.with(i64::try_from(rounded).ok())
    }

    /// Shares that add up to the amount exactly and differ by at most one
    /// minor unit. Larger shares come first.
    #[must_use]
    pub fn split(self, parts: NonZeroU32) -> Vec<Self> {
        let n = i64::from(parts.get());
        let (base, extra) = (self.minor.div_euclid(n), self.minor.rem_euclid(n));
        (0..n)
            .map(|i| Self::new(base + i64::from(i < extra), self.currency))
            .collect()
    }

    fn same_currency(self, other: Self) -> Result<(), MoneyError> {
        if self.currency == other.currency {
            Ok(())
        } else {
            Err(MoneyError::CurrencyMismatch)
        }
    }

    fn with(self, minor: Option<i64>) -> Result<Self, MoneyError> {
        minor
            .map(|minor| Self::new(minor, self.currency))
            .ok_or(MoneyError::Overflow)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use proptest::prelude::*;

    use super::*;

    fn inr(m: i64) -> Money {
        Money::new(m, Currency::INR)
    }

    #[test]
    fn gst_is_exact() {
        assert_eq!(inr(149_900).basis_points(1_800).unwrap(), inr(26_982));
    }

    #[test]
    fn half_rounds_away_from_zero() {
        assert_eq!(inr(5).basis_points(5_000).unwrap(), inr(3));
        assert_eq!(inr(-5).basis_points(5_000).unwrap(), inr(-3));
    }

    #[test]
    fn overflow_is_an_error() {
        assert_eq!(inr(i64::MAX).checked_add(inr(1)), Err(MoneyError::Overflow));
        assert_eq!(inr(i64::MIN).checked_sub(inr(1)), Err(MoneyError::Overflow));
        assert_eq!(
            inr(i64::MAX).basis_points(20_000),
            Err(MoneyError::Overflow)
        );
        assert_eq!(
            inr(i64::MAX).times(Qty::new(2).unwrap()),
            Err(MoneyError::Overflow)
        );
    }

    #[test]
    fn times_multiplies() {
        assert_eq!(inr(250).times(Qty::new(4).unwrap()).unwrap(), inr(1_000));
    }

    #[test]
    fn currencies_never_mix() {
        let usd = Money::new(1, Currency::parse("USD").unwrap());
        assert_eq!(inr(1).checked_add(usd), Err(MoneyError::CurrencyMismatch));
        assert_eq!(inr(1).checked_sub(usd), Err(MoneyError::CurrencyMismatch));
    }

    #[test]
    fn exponents() {
        assert_eq!(Currency::parse("JPY").unwrap().exponent(), 0);
        assert_eq!(Currency::parse("KWD").unwrap().exponent(), 3);
        assert_eq!(Currency::parse("INR").unwrap().exponent(), 2);
        assert_eq!(Currency::parse("inr"), Err(MoneyError::UnknownCurrency));
    }

    #[test]
    fn json_is_minor_units_and_a_code() {
        let json = r#"{"amount":129900,"currency":"INR"}"#;
        assert_eq!(serde_json::to_string(&inr(129_900)).unwrap(), json);
        assert_eq!(serde_json::from_str::<Money>(json).unwrap(), inr(129_900));
        for bad in [
            r#"{"amount":1.5,"currency":"INR"}"#,
            r#"{"amount":1,"currency":"XXX"}"#,
            r#"{"amount":1,"currency":"INR","was":2}"#,
        ] {
            assert!(serde_json::from_str::<Money>(bad).is_err(), "{bad}");
        }
        for code in ["INR", "USD", "EUR", "GBP", "AED", "JPY", "KWD"] {
            assert_eq!(Currency::parse(code).unwrap().code(), code);
        }
    }

    #[test]
    fn split_keeps_every_paisa() {
        let parts = inr(100).split(NonZeroU32::new(3).unwrap());
        assert_eq!(parts, vec![inr(34), inr(33), inr(33)]);
    }

    #[test]
    fn qty_bounds() {
        assert!(Qty::new(0).is_none());
        assert!(Qty::new(1_000_001).is_none());
        assert_eq!(Qty::new(1_000_000).unwrap().get(), 1_000_000);
    }

    proptest! {
        #[test]
        fn split_sums_to_the_amount(minor in any::<i64>(), parts in 1u32..=500) {
            let shares = inr(minor).split(NonZeroU32::new(parts).unwrap());
            prop_assert_eq!(shares.len(), parts as usize);
            let sum: i128 = shares.iter().map(|s| i128::from(s.minor())).sum();
            prop_assert_eq!(sum, i128::from(minor));
            prop_assert!(shares.windows(2).all(|w| w[0].minor() >= w[1].minor()));
            prop_assert!(shares[0].minor() - shares[shares.len() - 1].minor() <= 1);
        }
    }
}
