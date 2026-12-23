// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use lynerrum_catalog::VariantInfo;
use lynerrum_db::TenantTx;
use lynerrum_kernel::{Currency, Money, VariantId};
use serde::{Deserialize, Serialize};
use time::Duration;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::promotion::Runs;
use crate::{PricingError, Tier, history};

const MAX_LISTS: i64 = 500;
const MAX_TIERS: usize = 20;
/// A price of one unit, in minor units: ten thousand million rupees.
const MAX_UNIT: i64 = 1_000_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PriceListKind {
    /// The one list that every shop has.
    Base,
    Contract,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct PriceList {
    pub id: Uuid,
    pub name: String,
    pub currency: String,
    pub kind: PriceListKind,
    pub tax_inclusive: bool,
    pub active: bool,
}

impl PriceList {
    pub fn currency(&self) -> Result<Currency, PricingError> {
        Currency::parse(&self.currency).map_err(|_| PricingError::Broken("a list's currency"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PriceListInput {
    pub name: String,
    pub currency: String,
    pub kind: PriceListKind,
    pub tax_inclusive: bool,
    pub active: bool,
}

type Row = (Uuid, String, String, String, bool, bool);

fn list((id, name, currency, kind, tax_inclusive, active): Row) -> PriceList {
    PriceList {
        id,
        name,
        currency,
        kind: if kind == "base" {
            PriceListKind::Base
        } else {
            PriceListKind::Contract
        },
        tax_inclusive,
        active,
    }
}

/// The base list, if the shop has one yet.
pub async fn find_base(tx: &mut TenantTx) -> Result<Option<PriceList>, PricingError> {
    let tenant = tx.tenant().0;
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, name, currency, kind, tax_inclusive, active FROM pricing.price_list
         WHERE tenant_id = $1 AND kind = 'base'",
    )
    .bind(tenant)
    .fetch_optional(tx.conn())
    .await?;
    Ok(row.map(list))
}

/// The base list. A new shop gets one in rupees with tax inside the prices, as
/// shoppers in India must see them.
pub async fn base_list(tx: &mut TenantTx) -> Result<PriceList, PricingError> {
    if let Some(base) = find_base(tx).await? {
        return Ok(base);
    }
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO pricing.price_list
             (tenant_id, id, name, currency, kind, tax_inclusive, active)
         VALUES ($1, $2, 'Shop prices', 'INR', 'base', true, true)
         ON CONFLICT (tenant_id) WHERE kind = 'base' DO NOTHING",
    )
    .bind(tenant)
    .bind(Uuid::now_v7())
    .execute(tx.conn())
    .await?;
    let base = find_base(tx).await?;
    base.ok_or(PricingError::Broken("the base list vanished"))
}

/// All lists, the base list first. Makes the base list if there is none.
pub async fn lists(tx: &mut TenantTx) -> Result<Vec<PriceList>, PricingError> {
    base_list(tx).await?;
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, name, currency, kind, tax_inclusive, active FROM pricing.price_list
         WHERE tenant_id = $1 ORDER BY kind, lower(name), id",
    )
    .bind(tenant)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().map(list).collect())
}

fn check(input: &PriceListInput) -> Result<(), PricingError> {
    let name = input.name.chars().count();
    if !(1..=100).contains(&name)
        || input.name.trim() != input.name
        || input.name.chars().any(char::is_control)
    {
        return Err(PricingError::Invalid(
            "`name` must have 1 to 100 characters, without spaces around it".into(),
        ));
    }
    Currency::parse(&input.currency)?;
    Ok(())
}

pub async fn create_list(
    tx: &mut TenantTx,
    input: &PriceListInput,
) -> Result<PriceList, PricingError> {
    check(input)?;
    if input.kind == PriceListKind::Base {
        // It is made with the shop, or a moment ago by `lists`.
        base_list(tx).await?;
        return Err(PricingError::BaseExists);
    }
    if base_list(tx).await?.currency != input.currency {
        return Err(PricingError::NotAllowed(
            "a contract list must have the currency of the base list",
        ));
    }
    let tenant = tx.tenant().0;
    let row: Option<Row> = sqlx::query_as(
        "INSERT INTO pricing.price_list
             (tenant_id, id, name, currency, kind, tax_inclusive, active)
         SELECT $1, $2, $3, $4, 'contract', $5, $6
         WHERE (SELECT count(*) FROM pricing.price_list WHERE tenant_id = $1) < $7
         RETURNING id, name, currency, kind, tax_inclusive, active",
    )
    .bind(tenant)
    .bind(Uuid::now_v7())
    .bind(&input.name)
    .bind(&input.currency)
    .bind(input.tax_inclusive)
    .bind(input.active)
    .bind(MAX_LISTS)
    .fetch_optional(tx.conn())
    .await?;
    row.map(list).ok_or(PricingError::NotAllowed(
        "a shop can have 500 price lists at most",
    ))
}

pub async fn update_list(
    tx: &mut TenantTx,
    id: Uuid,
    input: &PriceListInput,
) -> Result<PriceList, PricingError> {
    check(input)?;
    let tenant = tx.tenant().0;
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, name, currency, kind, tax_inclusive, active FROM pricing.price_list
         WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    let known = row.map(list).ok_or(PricingError::NotFound)?;
    if known.kind != input.kind {
        return Err(PricingError::NotAllowed("the kind of a list cannot change"));
    }
    if known.kind == PriceListKind::Base && !input.active {
        return Err(PricingError::NotAllowed(
            "the base list cannot be switched off",
        ));
    }
    let new_currency = known.currency != input.currency;
    if new_currency || known.tax_inclusive != input.tax_inclusive {
        // The same numbers would mean other prices, and so would the history.
        let used: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pricing.price_history
                            WHERE tenant_id = $1 AND price_list_id = $2)
                 OR ($3 AND EXISTS (SELECT FROM pricing.price_list
                                    WHERE tenant_id = $1 AND id <> $2))",
        )
        .bind(tenant)
        .bind(id)
        .bind(new_currency)
        .fetch_one(tx.conn())
        .await?;
        if used {
            return Err(PricingError::NotAllowed(
                "currency and tax can change only before the first price, and the currency \
                 only while there is one list",
            ));
        }
    }
    let row: Row = sqlx::query_as(
        "UPDATE pricing.price_list
         SET name = $3, currency = $4, tax_inclusive = $5, active = $6
         WHERE tenant_id = $1 AND id = $2
         RETURNING id, name, currency, kind, tax_inclusive, active",
    )
    .bind(tenant)
    .bind(id)
    .bind(&input.name)
    .bind(&input.currency)
    .bind(input.tax_inclusive)
    .bind(input.active)
    .fetch_one(tx.conn())
    .await?;
    Ok(list(row))
}

/// The tiers of these variants on one list, smallest quantity first. Variants
/// without a price are left out.
pub async fn tiers(
    tx: &mut TenantTx,
    list: Uuid,
    variants: &[VariantId],
) -> Result<BTreeMap<VariantId, Vec<Tier>>, PricingError> {
    let tenant = tx.tenant().0;
    let ids: Vec<Uuid> = variants.iter().map(|v| v.0).collect();
    let rows: Vec<(Uuid, i32, i64)> = sqlx::query_as(
        "SELECT variant_id, min_quantity, unit FROM pricing.price
         WHERE tenant_id = $1 AND price_list_id = $2 AND variant_id = ANY ($3)
         ORDER BY variant_id, min_quantity",
    )
    .bind(tenant)
    .bind(list)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    let mut tiers: BTreeMap<VariantId, Vec<Tier>> = BTreeMap::new();
    for (variant, min_quantity, unit) in rows {
        tiers.entry(VariantId(variant)).or_default().push(Tier {
            min_quantity: u32::try_from(min_quantity)
                .map_err(|_| PricingError::Broken("a tier"))?,
            unit,
        });
    }
    Ok(tiers)
}

/// Replaces a variant's prices on one list. No tiers means that it has no price
/// there. The database itself records the change in the history.
pub async fn set_tiers(
    tx: &mut TenantTx,
    list_id: Uuid,
    variant: VariantId,
    tiers: &[Tier],
) -> Result<VariantInfo, PricingError> {
    if tiers.len() > MAX_TIERS {
        return Err(PricingError::Invalid(format!(
            "`tiers` has more than {MAX_TIERS} entries"
        )));
    }
    for tier in tiers {
        if !(1..=MAX_UNIT).contains(&tier.unit) || !(1..=1_000_000).contains(&tier.min_quantity) {
            return Err(PricingError::Invalid(
                "a price must be above 0, and a quantity from 1 to 1,000,000".into(),
            ));
        }
    }
    let falls =
        |pair: &[Tier]| pair[0].min_quantity < pair[1].min_quantity && pair[0].unit > pair[1].unit;
    if !tiers.windows(2).all(falls) {
        return Err(PricingError::Invalid(
            "each tier must have a larger quantity and a lower price than the one before".into(),
        ));
    }

    let info = lynerrum_catalog::variants(tx, &[variant]).await?.pop();
    let info = info.ok_or(PricingError::NotFound)?;
    lynerrum_catalog::lock_for_price(tx, info.product_id).await?;
    let tenant = tx.tenant().0;
    // Keeps currency and tax of the list as they are until this price is written.
    let kind: Option<String> = sqlx::query_scalar(
        "SELECT kind FROM pricing.price_list WHERE tenant_id = $1 AND id = $2 FOR SHARE",
    )
    .bind(tenant)
    .bind(list_id)
    .fetch_optional(tx.conn())
    .await?;
    let is_base = kind.ok_or(PricingError::NotFound)? == "base";
    if is_base && tiers.first().is_some_and(|t| t.min_quantity != 1) {
        return Err(PricingError::Invalid(
            "on the base list the first tier must begin at 1".into(),
        ));
    }

    let quantities: Vec<i32> = tiers.iter().map(|t| t.min_quantity.cast_signed()).collect();
    let units: Vec<i64> = tiers.iter().map(|t| t.unit).collect();
    sqlx::query(
        "DELETE FROM pricing.price
         WHERE tenant_id = $1 AND price_list_id = $2 AND variant_id = $3
           AND min_quantity <> ALL ($4)",
    )
    .bind(tenant)
    .bind(list_id)
    .bind(variant.0)
    .bind(&quantities)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO pricing.price AS p
             (tenant_id, price_list_id, variant_id, min_quantity, unit)
         SELECT $1, $2, $3, w.quantity, w.unit
         FROM unnest($4::integer[], $5::bigint[]) AS w (quantity, unit)
         ON CONFLICT (tenant_id, price_list_id, variant_id, min_quantity) DO UPDATE
         SET unit = excluded.unit WHERE p.unit <> excluded.unit",
    )
    .bind(tenant)
    .bind(list_id)
    .bind(variant.0)
    .bind(&quantities)
    .bind(&units)
    .execute(tx.conn())
    .await?;
    if is_base {
        refresh_product(tx, info.product_id).await?;
    }
    Ok(info)
}

/// Tells search the lowest price of a product. Call it in the transaction that
/// changes a product, because its variants decide which prices count.
pub async fn refresh_product(tx: &mut TenantTx, product: Uuid) -> Result<(), PricingError> {
    let sold = lynerrum_catalog::lock_for_price(tx, product).await?;
    let ids: Vec<Uuid> = sold.iter().map(|v| v.0).collect();
    let tenant = tx.tenant().0;
    let lowest: Option<i64> = sqlx::query_scalar(
        "SELECT min(p.unit) FROM pricing.price AS p
         JOIN pricing.price_list AS l ON l.tenant_id = $1 AND l.id = p.price_list_id
         WHERE p.tenant_id = $1 AND l.kind = 'base' AND p.min_quantity = 1
           AND p.variant_id = ANY ($2)",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_one(tx.conn())
    .await?;
    lynerrum_catalog::set_price_from(tx, product, lowest).await?;
    Ok(())
}

/// A price as the shop shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BasePrice {
    /// Of one unit.
    pub unit: Money,
    pub tiers: Vec<(u32, Money)>,
    /// Lowest price of the 30 days before the present one began. Null without enough
    /// history, or when a promotion ran in those days: buyers then paid less than any
    /// price list says.
    pub lowest_30_days: Option<Money>,
}

/// The base prices of these variants, in four queries at most however many there are.
/// Variants without a price are left out.
pub async fn base_prices(
    tx: &mut TenantTx,
    variants: &[VariantInfo],
) -> Result<BTreeMap<VariantId, BasePrice>, PricingError> {
    let Some(base) = find_base(tx).await? else {
        return Ok(BTreeMap::new());
    };
    let currency = base.currency()?;
    let ids: Vec<VariantId> = variants.iter().map(|v| v.id).collect();
    let tiers = tiers(tx, base.id, &ids).await?;
    let lowest = lowest_30_days(tx, base.id, variants).await?;
    Ok(tiers
        .into_iter()
        .filter_map(|(variant, tiers)| {
            let price = BasePrice {
                unit: Money::new(tiers.first()?.unit, currency),
                tiers: tiers
                    .iter()
                    .map(|t| (t.min_quantity, Money::new(t.unit, currency)))
                    .collect(),
                lowest_30_days: lowest
                    .get(&variant)
                    .map(|lowest| Money::new(*lowest, currency)),
            };
            Some((variant, price))
        })
        .collect())
}

/// See [`BasePrice::lowest_30_days`].
pub(crate) async fn lowest_30_days(
    tx: &mut TenantTx,
    base: Uuid,
    variants: &[VariantInfo],
) -> Result<BTreeMap<VariantId, i64>, PricingError> {
    let ids: Vec<Uuid> = variants.iter().map(|v| v.id.0).collect();
    let past = history::past(tx, base, &ids).await?;
    if past.iter().all(|p| p.lowest.is_none()) {
        return Ok(BTreeMap::new());
    }
    let runs = Runs::load(tx).await?;
    Ok(past
        .into_iter()
        .filter_map(|p| {
            let info = variants.iter().find(|v| v.id.0 == p.variant_id)?;
            let from = p.since.checked_sub(Duration::days(30))?;
            (!runs.touched(info, from, p.since)).then_some((info.id, p.lowest?))
        })
        .collect())
}
