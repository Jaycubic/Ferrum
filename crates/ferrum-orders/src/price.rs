// SPDX-License-Identifier: AGPL-3.0-only

use ferrum_db::TenantTx;
use ferrum_extensions::{
    Cart, Discount, Refusal, proposed_discounts, proposed_shipping, validate_cart,
};
use ferrum_kernel::{Money, Qty, VariantId};
use ferrum_pricing::{
    ProposedDiscount, Quote, QuoteContext, QuoteLineRequest, QuoteRequest, price_cart,
};
use ferrum_storefront::{Delivery, delivery};
use ferrum_vault::Vault;
use uuid::Uuid;

use crate::{NewOrder, OrderError};

/// What a cart or an order wants priced. No price can be put in here.
#[derive(Clone, Debug)]
pub struct Asked<'a> {
    pub lines: &'a [QuoteLineRequest],
    pub coupon: Option<&'a str>,
    /// Adds the cost of delivery to there.
    pub pincode: Option<&'a str>,
    /// The contract list of the buyer's organisation.
    pub price_list: Option<Uuid>,
}

#[derive(Clone, Debug)]
pub struct Priced {
    pub quote: Quote,
    /// `None` without a pincode, and when the shop does not deliver there.
    pub delivery: Option<Delivery>,
}

/// What an extension was asked about.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    lines: Vec<(VariantId, Qty, Money, Money)>,
    coupon: Option<String>,
    pincode: Option<String>,
    shipping: Option<Money>,
}

impl From<&Cart> for Seen {
    fn from(cart: &Cart) -> Self {
        let line = |l: &ferrum_extensions::CartLine| (l.variant, l.quantity, l.unit, l.total);
        Self {
            lines: cart.lines.iter().map(line).collect(),
            coupon: cart.coupon.clone(),
            pincode: cart.pincode.clone(),
            shipping: cart.shipping,
        }
    }
}

/// What the shop's own rules answered about one cart. [`ask`] collects it before the
/// order is placed, because an extension may run for a second and nobody else may
/// wait for it. An answer counts only for exactly the goods and prices it was given
/// for.
#[derive(Default)]
pub struct Rules {
    discounts: Option<(Seen, Vec<Discount>)>,
    shipping: Option<(Seen, Option<Money>)>,
    checked: Option<(Seen, Vec<Refusal>)>,
    total: Option<Money>,
}

/// Asks the extensions now, or repeats what they said before.
enum Ask<'a> {
    Now(&'a mut Rules),
    Before(&'a Rules),
}

fn same<'a, T>(known: Option<&'a (Seen, T)>, cart: &Cart) -> Result<&'a T, OrderError> {
    known
        .filter(|(seen, _)| *seen == Seen::from(cart))
        .map(|(_, answer)| answer)
        .ok_or(OrderError::AskAgain)
}

impl Ask<'_> {
    async fn discounts(
        &mut self,
        tx: &mut TenantTx,
        cart: &Cart,
    ) -> Result<Vec<Discount>, OrderError> {
        match self {
            Self::Now(rules) => {
                let answer = proposed_discounts(tx, cart).await?;
                rules.discounts = Some((cart.into(), answer.clone()));
                Ok(answer)
            }
            Self::Before(rules) => same(rules.discounts.as_ref(), cart).cloned(),
        }
    }

    async fn shipping(
        &mut self,
        tx: &mut TenantTx,
        cart: &Cart,
    ) -> Result<Option<Money>, OrderError> {
        match self {
            Self::Now(rules) => {
                let answer = proposed_shipping(tx, cart).await?.map(|one| one.cost);
                rules.shipping = Some((cart.into(), answer));
                Ok(answer)
            }
            Self::Before(rules) => same(rules.shipping.as_ref(), cart).copied(),
        }
    }
}

/// Runs the shop's extensions for an order that is about to be placed. Do this in a
/// short transaction of its own, commit it, and then call [`crate::place`]. If that
/// answers [`OrderError::AskAgain`], prices changed in between: do both again.
pub async fn ask(tx: &mut TenantTx, vault: &Vault, new: &NewOrder) -> Result<Rules, OrderError> {
    let mut rules = Rules::default();
    if new.lines.is_empty() {
        return Err(OrderError::EmptyCart);
    }
    let asked = new.asked();
    let priced = price_by(tx, vault, &asked, &mut Ask::Now(&mut rules)).await?;
    let cart = for_extensions(&priced.quote, &asked, Some(priced.quote.shipping))?;
    let refusals = validate_cart(tx, &cart).await?;
    rules.checked = Some(((&cart).into(), refusals));
    rules.total = Some(priced.quote.total);
    Ok(rules)
}

impl Rules {
    /// What the order costs, with delivery and tax, if nothing changes until it is
    /// placed.
    #[must_use]
    pub fn total(&self) -> Option<Money> {
        self.total
    }

    /// Why the shop's rules refuse this order; empty if they do not.
    pub(crate) fn refusals(
        &self,
        quote: &Quote,
        asked: &Asked<'_>,
    ) -> Result<Vec<Refusal>, OrderError> {
        let cart = for_extensions(quote, asked, Some(quote.shipping))?;
        same(self.checked.as_ref(), &cart).cloned()
    }
}

/// Prices goods as they cost now, with the discounts and the delivery cost that the
/// shop's extensions propose. The cart shows this and an order is placed with this,
/// so they cannot disagree. Extensions run in here, so hold no lock that others wait
/// for.
pub async fn price(
    tx: &mut TenantTx,
    vault: &Vault,
    asked: &Asked<'_>,
) -> Result<Priced, OrderError> {
    price_by(tx, vault, asked, &mut Ask::Now(&mut Rules::default())).await
}

/// Like [`price`], but runs nothing.
pub(crate) async fn price_with(
    tx: &mut TenantTx,
    vault: &Vault,
    asked: &Asked<'_>,
    rules: &Rules,
) -> Result<Priced, OrderError> {
    price_by(tx, vault, asked, &mut Ask::Before(rules)).await
}

async fn price_by(
    tx: &mut TenantTx,
    vault: &Vault,
    asked: &Asked<'_>,
    ask: &mut Ask<'_>,
) -> Result<Priced, OrderError> {
    let now = ferrum_pricing::now(tx).await?;
    let request = QuoteRequest {
        lines: asked.lines.to_vec(),
        coupon: asked.coupon.map(str::to_owned),
        pincode: asked.pincode.map(str::to_owned),
    };
    let mut context = QuoteContext {
        price_list: asked.price_list,
        ..QuoteContext::shopper(now)
    };
    let mut quote = price_cart(tx, vault, &request, context.clone()).await?;

    let proposed = ask
        .discounts(tx, &for_extensions(&quote, asked, None)?)
        .await?;
    if !proposed.is_empty() {
        context.proposed = few(proposed)?;
        quote = price_cart(tx, vault, &request, context.clone()).await?;
    }

    let delivery = match asked.pincode {
        Some(pincode) => delivery(tx, pincode, now).await?,
        None => None,
    };
    if let Some(delivery) = &delivery {
        let goods = quote.subtotal.checked_sub(quote.discount)?;
        let mut cost = delivery.cost_for(goods);
        let cart = for_extensions(&quote, asked, Some(cost))?;
        if let Some(lower) = ask.shipping(tx, &cart).await? {
            cost = lower;
        }
        if cost.minor() > 0 {
            context.shipping = Some(cost);
            quote = price_cart(tx, vault, &request, context).await?;
        }
    }
    Ok(Priced { quote, delivery })
}

/// What an extension may know: nothing about who buys.
fn for_extensions(
    quote: &Quote,
    asked: &Asked<'_>,
    shipping: Option<Money>,
) -> Result<Cart, OrderError> {
    let lines = quote
        .lines
        .iter()
        .map(|line| {
            Ok(ferrum_extensions::CartLine {
                variant: VariantId(line.variant_id),
                sku: line.sku.clone(),
                quantity: Qty::new(line.quantity).ok_or(OrderError::Broken("a quantity"))?,
                unit: line.unit,
                total: line.total,
            })
        })
        .collect::<Result<_, OrderError>>()?;
    Ok(Cart {
        currency: quote.total.currency(),
        lines,
        coupon: asked.coupon.map(str::to_owned),
        pincode: asked.pincode.map(str::to_owned),
        shipping,
    })
}

/// A quote takes ten proposed discounts. More than that are put together, the later
/// ones as one discount on the whole order.
fn few(discounts: Vec<Discount>) -> Result<Vec<ProposedDiscount>, OrderError> {
    const APART: usize = 9;
    let mut few: Vec<ProposedDiscount> = Vec::new();
    for discount in discounts {
        let amount = discount.amount.minor();
        if few.len() <= APART {
            few.push(ProposedDiscount {
                label: discount.label,
                amount,
                variant_id: (few.len() < APART).then_some(discount.variant.0),
            });
        } else if let Some(last) = few.last_mut() {
            last.amount = last
                .amount
                .checked_add(amount)
                .ok_or(OrderError::Broken("a discount"))?;
        }
    }
    Ok(few)
}
