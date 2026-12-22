// SPDX-License-Identifier: AGPL-3.0-only
//! What the members of an organisation see, order and approve.

use std::collections::BTreeMap;

use lynerrum_catalog::{Media, VariantInfo};
use lynerrum_db::TenantTx;
use lynerrum_identity::{Address, CustomerId, customer};
use lynerrum_kernel::{Currency, Money, VariantId};
use lynerrum_orders::{
    Asked, Audience, Brief, Buyer, NewOrder, OrderError, OrderState, Party, Placed, Rules,
};
use lynerrum_payments::Method;
use lynerrum_pricing::{PriceList, PricingError, Quote, QuoteLineRequest, QuoteRequest, Tier};
use lynerrum_vault::Vault;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::TradeError;
use crate::member::Acting;
use crate::organisation::Head;

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = TradeTier)]
pub struct RowTier {
    pub min_quantity: u32,
    pub unit: Money,
}

/// One product as an organisation can buy it.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = TradeRow)]
pub struct Row {
    pub variant_id: Uuid,
    pub sku: String,
    pub title: String,
    pub variant_title: String,
    #[schema(required)]
    pub image: Option<Media>,
    pub pack_size: u32,
    pub tiers: Vec<RowTier>,
    /// Whether tax is inside the prices of `tiers`.
    pub tax_inclusive: bool,
    pub available: i64,
    /// How many the organisation took the last time.
    #[schema(required)]
    pub last_ordered: Option<i32>,
}

/// The contract's prices, and the shop's own below the quantity where the contract
/// begins. `None` if it has no price.
fn tiers(
    base: Option<(&PriceList, &[Tier])>,
    contract: Option<(&PriceList, &[Tier])>,
    currency: Currency,
) -> Option<(Vec<RowTier>, bool)> {
    let base = base.filter(|(_, tiers)| !tiers.is_empty());
    let contract = contract.filter(|(_, tiers)| !tiers.is_empty());
    let (list, own) = contract.or(base)?;
    let begins = own.first().map_or(1, |tier| tier.min_quantity);
    let below = base
        // Prices with and without tax cannot stand in one column.
        .filter(|(shop, _)| shop.tax_inclusive == list.tax_inclusive)
        .into_iter()
        .flat_map(|(_, tiers)| tiers)
        .filter(|tier| tier.min_quantity < begins);
    let all = below.chain(own).map(|tier| RowTier {
        min_quantity: tier.min_quantity,
        unit: Money::new(tier.unit, currency),
    });
    Some((all.collect(), list.tax_inclusive))
}

/// The products that this organisation can buy, by SKU, and where the next page
/// begins. `products` narrows the list.
pub async fn catalog(
    tx: &mut TenantTx,
    who: CustomerId,
    products: Option<&[Uuid]>,
    after: Option<String>,
    limit: i64,
) -> Result<(Vec<Row>, Option<String>), TradeError> {
    // Products without a price are left out, so one read can leave nothing to show.
    const READS: usize = 20;
    let head = Acting::read(tx, who).await?.organisation;
    head.must_buy()?;
    let mut after = after;
    let mut rows = Vec::new();
    for _ in 0..READS {
        let mut infos =
            lynerrum_catalog::variants_page(tx, products, after.as_deref(), limit + 1).await?;
        let more = i64::try_from(infos.len()).unwrap_or(i64::MAX) > limit;
        if more {
            infos.pop();
        }
        after = infos.last().filter(|_| more).map(|info| info.sku.clone());
        infos.retain(|info| info.sold);
        rows = sellable(tx, &head, infos).await?;
        if after.is_none() || !rows.is_empty() {
            break;
        }
    }
    Ok((rows, after))
}

async fn sellable(
    tx: &mut TenantTx,
    head: &Head,
    infos: Vec<VariantInfo>,
) -> Result<Vec<Row>, TradeError> {
    let ids: Vec<VariantId> = infos.iter().map(|info| info.id).collect();
    let lists = lynerrum_pricing::lists(tx).await?;
    let base = lists
        .iter()
        .find(|list| matches!(list.kind, lynerrum_pricing::PriceListKind::Base))
        .ok_or(TradeError::Broken("the base price list"))?;
    let contract = lists
        .iter()
        .find(|list| Some(list.id) == head.price_list_id && list.id != base.id && list.active);
    let currency = Currency::parse(&base.currency)?;
    let shop = lynerrum_pricing::tiers(tx, base.id, &ids).await?;
    let agreed = match contract {
        Some(list) => lynerrum_pricing::tiers(tx, list.id, &ids).await?,
        None => BTreeMap::new(),
    };
    let available = lynerrum_stock::available(tx, &ids).await?;
    let last = lynerrum_orders::last_ordered(tx, head.organisation_id, &ids).await?;
    let row = |info: VariantInfo| {
        let id = info.id;
        let shop = shop.get(&id).map(|tiers| (base, tiers.as_slice()));
        let agreed = contract.zip(agreed.get(&id).map(Vec::as_slice));
        let (tiers, tax_inclusive) = tiers(shop, agreed, currency)?;
        Some(Row {
            variant_id: id.0,
            sku: info.sku,
            title: info.product_title,
            variant_title: info.title,
            image: info.image,
            pack_size: info.pack_size,
            tiers,
            tax_inclusive,
            available: available.get(&id).copied().unwrap_or(0).max(0),
            last_ordered: last.get(&id).copied(),
        })
    };
    Ok(infos.into_iter().filter_map(row).collect())
}

/// Prices a cart on the organisation's contract. `None` while a question to the shop's
/// extensions waits in `rules`: commit, call [`Rules::run`], and ask again.
pub async fn quote(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
    request: &QuoteRequest,
    rules: &mut Rules,
) -> Result<Option<Quote>, TradeError> {
    let head = Acting::read(tx, who).await?.organisation;
    head.must_buy()?;
    if request.coupon.is_some() {
        return Err(TradeError::Invalid(
            "`coupon` must be null for trade orders",
        ));
    }
    let asked = Asked {
        lines: &request.lines,
        coupon: None,
        pincode: request.pincode.as_deref(),
        price_list: head.price_list_id,
    };
    let Some(priced) = lynerrum_orders::price(tx, vault, &asked, rules).await? else {
        return Ok(None);
    };
    if request.pincode.is_some() && priced.delivery.is_none() {
        return Err(OrderError::NoDelivery.into());
    }
    Ok(Some(priced.quote))
}

/// What a member wants to order. It has no price: `agreed` only says what the member
/// saw.
pub struct Wish {
    /// Chosen by the caller, as a UUID of version 7.
    pub order: Uuid,
    pub lines: Vec<QuoteLineRequest>,
    pub shipping: Address,
    pub po_number: Option<String>,
    pub method: Method,
    pub agreed: Money,
    /// The start of links in mails.
    pub shop_url: Option<String>,
}

async fn order(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
    head: &Head,
    wish: &Wish,
) -> Result<NewOrder, TradeError> {
    head.must_buy()?;
    if wish.method == Method::Cod {
        return Err(OrderError::NotOffered.into());
    }
    let person = customer::get(tx, vault, who).await?;
    Ok(NewOrder {
        order: wish.order,
        lines: wish.lines.clone(),
        coupon: None,
        price_list: head.price_list_id,
        buyer: Buyer {
            email: person.email,
            // The invoice names the business, and goes where the goods go.
            billing: Some(Address {
                name: head.name.clone(),
                ..wish.shipping.clone()
            }),
            shipping: wish.shipping.clone(),
            gstin: head.gstin(&vault.tenant(tx.tenant()))?,
        },
        customer: Some(who),
        organisation: Some(Party {
            id: head.organisation_id,
            name: head.name.clone(),
        }),
        po_number: wish.po_number.clone(),
        method: wish.method,
        credit_left: None,
        needs_approval: false,
        agreed: wish.agreed,
        quote: None,
        actor: format!("customer:{}", who.0),
        shop_url: wish.shop_url.clone(),
    })
}

/// Collects what the shop's extensions say about an order, as [`lynerrum_orders::ask`]
/// does. Repeat it with [`Rules::run`] until nothing waits, and then call [`place`].
pub async fn ask(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
    wish: &Wish,
    rules: &mut Rules,
) -> Result<(), TradeError> {
    let head = Acting::read(tx, who).await?.organisation;
    let new = order(tx, vault, who, &head, wish).await?;
    Ok(lynerrum_orders::ask(tx, vault, &new, rules).await?)
}

/// Places an order for the organisation of whoever is signed in. It is all or
/// nothing: on an error, drop the transaction. After [`OrderError::AskAgain`], begin
/// again with [`ask`].
pub async fn place(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
    wish: &Wish,
    rules: &Rules,
) -> Result<Placed, TradeError> {
    // From here on nobody else can spend this organisation's credit, change its
    // contract or this person's limit.
    let acting = Acting::lock(tx, who).await?;
    let head = &acting.organisation;
    let mut new = order(tx, vault, who, head, wish).await?;
    if new.method == Method::Credit {
        let left = head.credit_left(tx).await?;
        // Credit agreed in another currency buys nothing.
        new.credit_left = Some(left).filter(|left| left.currency() == wish.agreed.currency());
    }
    new.needs_approval = rules.total().is_some_and(|total| acting.over_limit(total));
    let placed = lynerrum_orders::place(tx, vault, &new, rules).await?;
    // The limit is held against what it costs now, not against what it cost when the
    // rules were asked.
    if acting.over_limit(placed.total) != new.needs_approval {
        return Err(OrderError::AskAgain.into());
    }
    if let Some(least) = head.minimum_order()?
        && (least.currency() != placed.goods.currency() || placed.goods.minor() < least.minor())
    {
        return Err(TradeError::BelowMinimum(least));
    }
    Ok(placed)
}

async fn find(tx: &mut TenantTx, head: &Head, order: Uuid) -> Result<Brief, TradeError> {
    lynerrum_orders::brief(tx, order)
        .await?
        .filter(|brief| brief.organisation == Some(head.organisation_id))
        .ok_or(TradeError::NotFound)
}

/// Lets a member see one order of their own organisation, or says that there is none.
pub async fn own_order(
    tx: &mut TenantTx,
    who: CustomerId,
    order: Uuid,
) -> Result<Brief, TradeError> {
    let head = Acting::read(tx, who).await?.organisation;
    find(tx, &head, order).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = ApprovalDecision)]
pub enum Decision {
    Approve,
    Reject,
}

/// Decides about an order that waits. An approved order takes its stock and its
/// credit now, so it can fail as [`place`] can. A rejection needs a note, which the
/// buyer gets; a note with an approval is kept for the shop.
pub async fn decide(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
    id: Uuid,
    decision: Decision,
    note: Option<&str>,
) -> Result<(), TradeError> {
    let acting = Acting::lock(tx, who).await?;
    let head = &acting.organisation;
    let order = find(tx, head, id).await?;
    head.must_buy()?;
    acting.must_approve()?;
    // Without a buyer nobody can say whose order it is.
    if order.customer.is_none_or(|buyer| buyer == who) {
        return Err(TradeError::OwnOrder);
    }
    let actor = format!("customer:{}", who.0);
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    match decision {
        Decision::Reject => {
            let note = note.unwrap_or_default();
            lynerrum_orders::reject(tx, vault, id, note, &actor).await?;
        }
        Decision::Approve => {
            if order.state == OrderState::AwaitingApproval && acting.over_limit(order.total) {
                return Err(TradeError::OverLimit);
            }
            let left = match order.method {
                Method::Credit => Some(head.credit_left(tx).await?)
                    .filter(|left| left.currency() == order.total.currency()),
                _ => None,
            };
            lynerrum_orders::approve(tx, vault, id, left, &actor).await?;
            if let Some(note) = note {
                lynerrum_orders::note(tx, vault, id, note, &actor).await?;
            }
        }
    }
    Ok(())
}

/// The lines of an earlier order as they can be bought now, and what is different.
/// It orders nothing.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = TradeRepeat)]
pub struct Again {
    pub lines: Vec<AgainLine>,
    /// For the buyer to read.
    pub changes: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = TradeRepeatLine)]
pub struct AgainLine {
    pub variant_id: Uuid,
    pub quantity: u32,
}

pub async fn repeat(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
    order: Uuid,
) -> Result<Again, TradeError> {
    let head = Acting::read(tx, who).await?.organisation;
    find(tx, &head, order).await?;
    head.must_buy()?;
    let old = lynerrum_orders::details(tx, vault, &[order], Audience::Buyer)
        .await?
        .pop()
        .ok_or(TradeError::NotFound)?;
    let ids: Vec<VariantId> = old.lines.iter().map(|l| VariantId(l.variant_id)).collect();
    let infos: BTreeMap<Uuid, VariantInfo> = lynerrum_catalog::variants(tx, &ids)
        .await?
        .into_iter()
        .filter(|info| info.sold)
        .map(|info| (info.id.0, info))
        .collect();
    let available = lynerrum_stock::available(tx, &ids).await?;
    let mut lines = Vec::new();
    let mut changes = Vec::new();
    for line in &old.lines {
        let title = &line.title;
        let Some(info) = infos.get(&line.variant_id) else {
            changes.push(format!("{title} is no longer sold."));
            continue;
        };
        let was = line.quantity.max(1).cast_unsigned();
        let quantity = was.div_ceil(info.pack_size.max(1)) * info.pack_size.max(1);
        if quantity != was {
            changes.push(format!(
                "{title} now comes in packs of {}, so the quantity is {quantity}.",
                info.pack_size
            ));
        }
        let left = available
            .get(&VariantId(line.variant_id))
            .copied()
            .unwrap_or(0);
        if left < i64::from(quantity) {
            changes.push(format!("{title}: {} available now.", left.max(0)));
        }
        lines.push(AgainLine {
            variant_id: line.variant_id,
            quantity,
        });
    }
    let Some(now) = price_again(tx, vault, &head, &mut lines, &mut changes, &old).await? else {
        return Ok(Again { lines, changes });
    };
    for line in &now.lines {
        let before = old.lines.iter().find(|o| o.variant_id == line.variant_id);
        if before.is_some_and(|before| before.unit != line.unit) {
            changes.push(format!("{} has a new price.", line.title));
        }
    }
    Ok(Again { lines, changes })
}

/// Prices the lines, without those that have lost their price.
async fn price_again(
    tx: &mut TenantTx,
    vault: &Vault,
    head: &Head,
    lines: &mut Vec<AgainLine>,
    changes: &mut Vec<String>,
    old: &lynerrum_orders::Order,
) -> Result<Option<Quote>, TradeError> {
    for _ in 0..2 {
        if lines.is_empty() {
            return Ok(None);
        }
        let wanted: Vec<QuoteLineRequest> = lines
            .iter()
            .map(|line| QuoteLineRequest {
                variant_id: line.variant_id,
                quantity: line.quantity,
            })
            .collect();
        let asked = Asked {
            lines: &wanted,
            coupon: None,
            pincode: None,
            price_list: head.price_list_id,
        };
        // Only the price of each piece is compared, and extensions do not change that.
        match lynerrum_orders::price(tx, vault, &asked, &mut Rules::without()).await {
            Ok(priced) => return Ok(priced.map(|priced| priced.quote)),
            Err(OrderError::Pricing(PricingError::NotSold(gone))) => {
                lines.retain(|line| !gone.contains(&VariantId(line.variant_id)));
                for id in gone {
                    if let Some(line) = old.lines.iter().find(|line| line.variant_id == id.0) {
                        changes.push(format!("{} is no longer sold.", line.title));
                    }
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(tax_inclusive: bool) -> PriceList {
        PriceList {
            id: Uuid::nil(),
            name: "List".into(),
            currency: "INR".into(),
            kind: lynerrum_pricing::PriceListKind::Contract,
            tax_inclusive,
            active: true,
        }
    }

    fn steps(all: &[(u32, i64)]) -> Vec<Tier> {
        let tier = |(min_quantity, unit): &(u32, i64)| Tier {
            min_quantity: *min_quantity,
            unit: *unit,
        };
        all.iter().map(tier).collect()
    }

    fn shown(base: &[(u32, i64)], own: &[(u32, i64)], same_tax: bool) -> Vec<(u32, i64)> {
        let (shop, contract) = (list(true), list(same_tax));
        let (base, own) = (steps(base), steps(own));
        tiers(Some((&shop, &base)), Some((&contract, &own)), Currency::INR)
            .map(|(all, _)| all)
            .unwrap_or_default()
            .iter()
            .map(|tier| (tier.min_quantity, tier.unit.minor()))
            .collect()
    }

    #[test]
    fn the_contract_stands_above_the_shops_prices() {
        let base = [(1, 100), (10, 90), (50, 80)];
        assert_eq!(shown(&base, &[], true), base);
        assert_eq!(shown(&base, &[(1, 70)], true), [(1, 70)]);
        assert_eq!(
            shown(&base, &[(20, 60)], true),
            [(1, 100), (10, 90), (20, 60)]
        );
        assert_eq!(shown(&base, &[(20, 60)], false), [(20, 60)]);
        assert_eq!(shown(&[], &[], true), []);
    }
}
