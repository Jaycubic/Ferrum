// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};

use lynerrum_db::TenantTx;
use lynerrum_kernel::{Currency, Money, Qty, VariantId};
use lynerrum_vault::Vault;
use serde::Deserialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::quote::{InputLine, MAX_LINES, Prices, ProposedDiscount, Quote, QuoteInputs, Tier};
use crate::{PricingError, lists, promotion, quote, sign_quote, tax_rates};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QuoteLineRequest {
    pub variant_id: Uuid,
    #[schema(minimum = 1, maximum = 1_000_000)]
    pub quantity: u32,
}

/// All that a buyer can say about a price: what, how many, and a coupon.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QuoteRequest {
    #[schema(min_items = 1, max_items = 200)]
    pub lines: Vec<QuoteLineRequest>,
    pub coupon: Option<String>,
    /// Where to deliver. The caller of [`price_cart`] turns it into
    /// [`QuoteContext::shipping`].
    pub pincode: Option<String>,
}

/// What the server knows about the buyer. None of it may come from the request.
#[derive(Clone, Debug)]
pub struct QuoteContext {
    /// Read once from the database, with [`now`].
    pub now: OffsetDateTime,
    /// The contract list of the buyer's organisation. A list that is unknown or not
    /// active is ignored.
    pub price_list: Option<Uuid>,
    /// What delivery to the buyer costs, taxed like the shop's prices.
    pub shipping: Option<Money>,
    /// From the tenant's extensions.
    pub proposed: Vec<ProposedDiscount>,
}

impl QuoteContext {
    /// A shopper without a contract, and no delivery yet.
    #[must_use]
    pub fn shopper(now: OffsetDateTime) -> Self {
        Self {
            now,
            price_list: None,
            shipping: None,
            proposed: Vec::new(),
        }
    }
}

/// The time by the database's clock.
pub async fn now(tx: &mut TenantTx) -> Result<OffsetDateTime, PricingError> {
    Ok(sqlx::query_scalar("SELECT now()")
        .fetch_one(tx.conn())
        .await?)
}

struct List {
    tax_inclusive: bool,
    prices: BTreeMap<Uuid, Vec<Tier>>,
}

/// Prices a cart and signs the answer. It reads only, and reserves nothing: a coupon
/// can be used up before the order is placed, so the order redeems
/// [`Quote::promotion_ids`].
pub async fn price_cart(
    tx: &mut TenantTx,
    vault: &Vault,
    request: &QuoteRequest,
    context: QuoteContext,
) -> Result<Quote, PricingError> {
    if request.lines.is_empty() {
        return Err(PricingError::Invalid("`lines` is empty".into()));
    }
    if request.lines.len() > MAX_LINES {
        return Err(PricingError::Invalid(format!(
            "`lines` has more than {MAX_LINES} entries"
        )));
    }
    let mut quantities: BTreeMap<VariantId, u32> = BTreeMap::new();
    for line in &request.lines {
        let sum = quantities.entry(VariantId(line.variant_id)).or_default();
        *sum = Some(line.quantity)
            .filter(|quantity| *quantity > 0)
            .and_then(|quantity| sum.checked_add(quantity))
            .filter(|sum| *sum <= Qty::MAX)
            .ok_or_else(|| {
                PricingError::Invalid(format!("`quantity` must be from 1 to {}", Qty::MAX))
            })?;
    }
    let ids: Vec<VariantId> = quantities.keys().copied().collect();
    let infos = lynerrum_catalog::variants(tx, &ids).await?;
    let (base_id, currency, base, contract) = load_lists(tx, &ids, context.price_list).await?;

    let known: BTreeMap<VariantId, _> = infos
        .iter()
        .filter(|info| info.sold)
        .map(|info| (info.id, info))
        .collect();
    // On the shop's own list, or on the contract from this quantity on.
    let has_price = |id: &VariantId| {
        let reached = |list: &List| {
            let first = list.prices.get(&id.0).and_then(|tiers| tiers.first());
            first.is_some_and(|tier| tier.min_quantity <= quantities[id])
        };
        reached(&base) || contract.as_ref().is_some_and(reached)
    };
    let not_sold: Vec<VariantId> = ids
        .iter()
        .filter(|id| !known.contains_key(id) || !has_price(id))
        .copied()
        .collect();
    if !not_sold.is_empty() {
        return Err(PricingError::NotSold(not_sold));
    }
    let not_whole: Vec<(VariantId, u32)> = known
        .values()
        .filter(|info| !quantities[&info.id].is_multiple_of(info.pack_size))
        .map(|info| (info.id, info.pack_size))
        .collect();
    if !not_whole.is_empty() {
        return Err(PricingError::PackSize(not_whole));
    }

    let rates = tax_rates(tx, context.now).await?;
    let lowest = lists::lowest_30_days(tx, base_id, &infos).await?;
    let offers = promotion::offers(tx, request.coupon.as_deref(), context.now, &infos).await?;
    let shipping = match context.shipping {
        None => 0,
        Some(cost) if cost.currency() == currency => cost.minor(),
        Some(_) => {
            return Err(PricingError::Invalid(
                "delivery is priced in another currency".into(),
            ));
        }
    };

    let on = |list: &List, id: VariantId| {
        list.prices.get(&id.0).map(|tiers| Prices {
            tiers: tiers.clone(),
            tax_inclusive: list.tax_inclusive,
        })
    };
    // In the buyer's order, each product once.
    let mut seen = BTreeSet::new();
    let mut lines = Vec::with_capacity(ids.len());
    for line in &request.lines {
        let id = VariantId(line.variant_id);
        let Some(info) = known.get(&id).filter(|_| seen.insert(id)) else {
            continue;
        };
        lines.push(InputLine {
            variant: id,
            sku: info.sku.clone(),
            title: info.full_title(),
            quantity: Qty::new(quantities[&id]).ok_or(PricingError::TooLarge)?,
            base: on(&base, id),
            contract: contract.as_ref().and_then(|list| on(list, id)),
            rates: rates
                .get(&info.tax_class)
                .cloned()
                .ok_or(PricingError::Broken(
                    "a product's tax class has no rate today",
                ))?,
            lowest_30_days: lowest.get(&id).copied(),
        });
    }
    let mut answer = quote(&QuoteInputs {
        id: Uuid::now_v7(),
        now: context.now,
        currency,
        tax_inclusive: contract.as_ref().unwrap_or(&base).tax_inclusive,
        lines,
        promotions: offers.automatic,
        coupon: offers.coupon,
        proposed: context.proposed,
        shipping,
    })?;
    let tenant = tx.tenant();
    sign_quote(&vault.tenant(tenant), &mut answer)?;
    Ok(answer)
}

/// The base list and the buyer's contract list, each with the prices of these
/// variants, in one query.
async fn load_lists(
    tx: &mut TenantTx,
    variants: &[VariantId],
    contract: Option<Uuid>,
) -> Result<(Uuid, Currency, List, Option<List>), PricingError> {
    type Row = (
        Uuid,
        String,
        String,
        bool,
        Option<Uuid>,
        Option<i32>,
        Option<i64>,
    );
    let tenant = tx.tenant().0;
    let ids: Vec<Uuid> = variants.iter().map(|v| v.0).collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT l.id, l.kind, l.currency, l.tax_inclusive, p.variant_id, p.min_quantity, p.unit
         FROM pricing.price_list AS l
         LEFT JOIN pricing.price AS p
             ON p.tenant_id = $1 AND p.price_list_id = l.id AND p.variant_id = ANY ($2)
         WHERE l.tenant_id = $1 AND l.active AND (l.kind = 'base' OR l.id = $3)
         ORDER BY l.kind, p.variant_id, p.min_quantity",
    )
    .bind(tenant)
    .bind(ids)
    .bind(contract)
    .fetch_all(tx.conn())
    .await?;
    let mut base: Option<(Uuid, Currency, List)> = None;
    let mut other: Option<List> = None;
    for (id, kind, currency, tax_inclusive, variant, min_quantity, unit) in rows {
        let empty = || List {
            tax_inclusive,
            prices: BTreeMap::new(),
        };
        let list = if kind == "base" {
            if base.is_none() {
                let currency = Currency::parse(&currency)
                    .map_err(|_| PricingError::Broken("a list's currency"))?;
                base = Some((id, currency, empty()));
            }
            base.as_mut().map(|(_, _, list)| list)
        } else {
            Some(other.get_or_insert_with(empty))
        };
        if let (Some(list), Some(variant), Some(min_quantity), Some(unit)) =
            (list, variant, min_quantity, unit)
        {
            list.prices.entry(variant).or_default().push(Tier {
                min_quantity: u32::try_from(min_quantity)
                    .map_err(|_| PricingError::Broken("a tier"))?,
                unit,
            });
        }
    }
    // A shop without its list has no prices, so nothing is for sale yet.
    let (id, currency, base) = base.ok_or_else(|| PricingError::NotSold(variants.to_vec()))?;
    Ok((id, currency, base, other))
}
