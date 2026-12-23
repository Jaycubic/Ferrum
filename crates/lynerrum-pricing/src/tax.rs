// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use lynerrum_db::TenantTx;
use lynerrum_kernel::Money;
use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::{PricingError, RateBand};

const TWO: NonZeroU32 = NonZeroU32::MIN.saturating_add(1);

/// What a product can be for tax.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow, ToSchema)]
pub struct TaxClass {
    pub code: String,
    pub name: String,
}

pub async fn tax_classes(tx: &mut TenantTx) -> Result<Vec<TaxClass>, PricingError> {
    Ok(
        sqlx::query_as("SELECT code, name FROM pricing.tax_class ORDER BY position")
            .fetch_all(tx.conn())
            .await?,
    )
}

/// The rates of every class on the day of `at` in India.
pub async fn tax_rates(
    tx: &mut TenantTx,
    at: OffsetDateTime,
) -> Result<BTreeMap<String, Vec<RateBand>>, PricingError> {
    let rows: Vec<(String, i64, i32)> = sqlx::query_as(
        "SELECT tax_class, over, rate_bp FROM pricing.tax_rate
         WHERE valid_from <= ($1::timestamptz AT TIME ZONE 'Asia/Kolkata')::date
           AND (valid_to IS NULL OR valid_to >= ($1::timestamptz AT TIME ZONE 'Asia/Kolkata')::date)
         ORDER BY tax_class, over",
    )
    .bind(at)
    .fetch_all(tx.conn())
    .await?;
    let mut rates: BTreeMap<String, Vec<RateBand>> = BTreeMap::new();
    for (class, over, rate_bp) in rows {
        rates.entry(class).or_default().push(RateBand {
            over,
            rate_bp: u32::try_from(rate_bp).map_err(|_| PricingError::Broken("a tax rate"))?,
        });
    }
    Ok(rates)
}

/// A tax as an invoice shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaxSplit {
    pub cgst: Money,
    pub sgst: Money,
    pub igst: Money,
}

/// Divides a tax: between two states all of it is IGST; within one state half is CGST
/// and half SGST. The parts always add up. Of an odd amount CGST has the extra paisa.
#[must_use]
pub fn split_tax(tax: Money, interstate: bool) -> TaxSplit {
    let zero = Money::new(0, tax.currency());
    if interstate {
        return TaxSplit {
            cgst: zero,
            sgst: zero,
            igst: tax,
        };
    }
    let halves = tax.split(TWO);
    TaxSplit {
        cgst: halves[0],
        sgst: halves[1],
        igst: zero,
    }
}
