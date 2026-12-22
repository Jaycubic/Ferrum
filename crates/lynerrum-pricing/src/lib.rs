// SPDX-License-Identifier: AGPL-3.0-only
//! What things cost, and the proof of it.
//!
//! [`quote`] is a pure calculation: no database and no clock. [`price_cart`] loads
//! what it needs, calls it, and signs the answer. A customer can say which products
//! and how many, never what they cost.
//!
//! **Lock order.** Setting a price locks the product first, then the price rows.
//! Promotions are locked in the order of their ids.
#![deny(clippy::float_arithmetic)]

mod history;
mod lists;
mod load;
mod promotion;
mod quote;
mod sign;
mod tax;

use lynerrum_catalog::CatalogError;
use lynerrum_db::DbError;
use lynerrum_kernel::{MoneyError, VariantId};
use lynerrum_vault::VaultError;

pub use history::{PricePoint, price_history};
pub use lists::{
    BasePrice, PriceList, PriceListInput, PriceListKind, base_list, base_prices, create_list,
    find_base, lists, refresh_product, set_tiers, tiers, update_list,
};
pub use load::{QuoteContext, QuoteLineRequest, QuoteRequest, now, price_cart};
pub use promotion::{
    Promotion, PromotionInput, PromotionKind, create_promotion, promotions, redeem,
    release_redemptions, update_promotion,
};
pub use quote::{
    Discount, InputLine, MAX_LINES, Prices, ProposedDiscount, Quote, QuoteError, QuoteInputs,
    QuoteLine, QuoteStep, RateBand, StepKind, Tier, Value, quote,
};
pub use sign::{QUOTE_LIFETIME, VerifyError, canonical_json, public_key, sign_quote, verify_quote};
pub use tax::{TaxClass, TaxSplit, split_tax, tax_classes, tax_rates};

#[derive(Debug, thiserror::Error)]
pub enum PricingError {
    /// Something in the input breaks a rule. The text says what, for the caller.
    #[error("{0}")]
    Invalid(String),
    #[error("no such price list, promotion or product")]
    NotFound,
    /// Unknown, not active, or without a price. All such lines, not only the first.
    #[error("some products cannot be bought")]
    NotSold(Vec<VariantId>),
    /// Each product with the pack size that its quantity must be a multiple of.
    #[error("some quantities are not whole packs")]
    PackSize(Vec<(VariantId, u32)>),
    /// Unknown, over, used up, or not for these products.
    #[error("the coupon cannot be used")]
    CouponNotValid,
    /// Somebody else took the last use a moment ago.
    #[error("the promotion is used up or over")]
    PromotionUsedUp,
    #[error("the shop already has its base price list")]
    BaseExists,
    #[error("the code is already in use")]
    CodeTaken,
    #[error("{0}")]
    NotAllowed(&'static str),
    #[error("the amounts are too large")]
    TooLarge,
    #[error(transparent)]
    Catalog(CatalogError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("stored data does not make sense: {0}")]
    Broken(&'static str),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for PricingError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

impl From<CatalogError> for PricingError {
    fn from(error: CatalogError) -> Self {
        match error {
            CatalogError::NotFound => Self::NotFound,
            CatalogError::Db(error) => Self::Db(error),
            other => Self::Catalog(other),
        }
    }
}

impl From<MoneyError> for PricingError {
    fn from(error: MoneyError) -> Self {
        match error {
            MoneyError::Overflow => Self::TooLarge,
            MoneyError::UnknownCurrency => Self::Invalid("this currency is not supported".into()),
            MoneyError::CurrencyMismatch => {
                Self::Invalid("the amounts are in different currencies".into())
            }
        }
    }
}

impl From<QuoteError> for PricingError {
    fn from(error: QuoteError) -> Self {
        match error {
            QuoteError::NoPrice(variant) => Self::NotSold(vec![variant]),
            QuoteError::CouponNotValid => Self::CouponNotValid,
            QuoteError::TooLarge => Self::TooLarge,
            QuoteError::Invalid(reason) => Self::Invalid(reason.into()),
        }
    }
}
