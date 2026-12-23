// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use lynerrum_extensions::{Answers, Cart, Discount, Failure, Hook, Refusal, Work};
use lynerrum_kernel::{Money, Qty, VariantId};
use lynerrum_pricing::{
    ProposedDiscount, Quote, QuoteContext, QuoteLineRequest, QuoteRequest, price_cart,
};
use lynerrum_storefront::{Delivery, delivery};
use lynerrum_vault::Vault;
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
        let line = |l: &lynerrum_extensions::CartLine| (l.variant, l.quantity, l.unit, l.total);
        Self {
            lines: cart.lines.iter().map(line).collect(),
            coupon: cart.coupon.clone(),
            pincode: cart.pincode.clone(),
            shipping: cart.shipping,
        }
    }
}

/// Answers for one cart. Prices can change while the rules run, so there may be more
/// than one question for each hook, but not without end.
const MAX_ANSWERS: usize = 12;

/// What the shop's own rules answered about one cart. They are extensions and may run
/// for a second, so nobody may wait for them, and a server has few connections to hold
/// meanwhile. Therefore [`ask`], [`price`] and [`crate::cart::read`] only note the next
/// question. Commit, let [`Rules::run`] answer it, and call them again until nothing
/// waits. An answer counts only for exactly the goods and prices it was given for.
#[derive(Default)]
pub struct Rules {
    known: Vec<(Hook, Seen, Answers)>,
    waiting: Option<Work>,
    failures: Vec<Failure>,
    total: Option<Money>,
    without: bool,
    skipped: bool,
}

/// Notes a question that has no answer yet, or repeats only what was said before.
enum Ask<'a> {
    Now(&'a mut Rules),
    Before(&'a Rules),
}

impl Ask<'_> {
    async fn answers(
        &mut self,
        tx: &mut TenantTx,
        hook: Hook,
        cart: &Cart,
    ) -> Result<Answers, OrderError> {
        let rules = match self {
            Self::Now(rules) => rules,
            Self::Before(rules) => return rules.known(hook, cart).cloned(),
        };
        if let Ok(known) = rules.known(hook, cart) {
            return Ok(known.clone());
        }
        match lynerrum_extensions::prepare(tx, hook, cart).await? {
            Some(_) if rules.without => {
                rules.skipped = true;
                Ok(Answers::default())
            }
            Some(work) => {
                rules.waiting = Some(work);
                Err(OrderError::AskAgain)
            }
            None => {
                let nothing = Answers::default();
                rules.known.push((hook, cart.into(), nothing.clone()));
                Ok(nothing)
            }
        }
    }
}

/// Collects what the shop's extensions say about an order that is about to be placed.
/// Commit, and call [`Rules::run`]; if that ran something, do both again. Then call
/// [`crate::place`]. If that answers [`OrderError::AskAgain`], prices changed in
/// between: begin again with new rules.
pub async fn ask(
    tx: &mut TenantTx,
    vault: &Vault,
    new: &NewOrder,
    rules: &mut Rules,
) -> Result<(), OrderError> {
    if new.lines.is_empty() {
        return Err(OrderError::EmptyCart);
    }
    let asked = new.asked();
    let Some(priced) = price(tx, vault, &asked, rules).await? else {
        return Ok(());
    };
    let cart = for_extensions(&priced.quote, &asked, Some(priced.quote.shipping))?;
    let checked = Ask::Now(rules).answers(tx, Hook::Validate, &cart).await;
    if rules.pause(checked)?.is_some() {
        rules.total = Some(priced.quote.total);
    }
    Ok(())
}

impl Rules {
    /// For whoever needs only what goods cost before the shop's own offers.
    #[must_use]
    pub fn without() -> Self {
        Self {
            without: true,
            ..Self::default()
        }
    }

    /// From now on the shop's extensions are not asked. That is good enough to show a
    /// cart. An order cannot be placed with it: [`crate::place`] answers
    /// [`OrderError::AskAgain`].
    pub fn go_without(&mut self) {
        self.waiting = None;
        self.without = true;
    }

    /// Whether an extension was left out because of that.
    pub(crate) fn skipped(&self) -> bool {
        self.skipped
    }

    /// Lets the extensions answer what waits; false if nothing did. It may take seconds,
    /// so hold no transaction. After [`lynerrum_extensions::ExtensionError::Busy`] the
    /// question still waits, and this can be called again.
    pub async fn run(&mut self) -> Result<bool, OrderError> {
        let Some(work) = &self.waiting else {
            return Ok(false);
        };
        if self.known.len() >= MAX_ANSWERS {
            return Err(OrderError::AskAgain);
        }
        let mut answers = work.run().await?;
        self.failures.append(&mut answers.failures);
        self.known.push((work.hook(), work.cart().into(), answers));
        self.waiting = None;
        Ok(true)
    }

    /// Writes down which extensions failed, for the shop to see.
    async fn record(&mut self, tx: &mut TenantTx) -> Result<(), OrderError> {
        let failures = std::mem::take(&mut self.failures);
        Ok(lynerrum_extensions::record(tx, &failures).await?)
    }

    fn known(&self, hook: Hook, cart: &Cart) -> Result<&Answers, OrderError> {
        let seen = Seen::from(cart);
        self.known
            .iter()
            .find(|(of, about, _)| *of == hook && *about == seen)
            .map(|(_, _, answers)| answers)
            .ok_or(OrderError::AskAgain)
    }

    /// `None` if a question stopped the work.
    fn pause<T>(&self, done: Result<T, OrderError>) -> Result<Option<T>, OrderError> {
        match done {
            Err(OrderError::AskAgain) if self.waiting.is_some() => Ok(None),
            done => done.map(Some),
        }
    }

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
        Ok(self.known(Hook::Validate, &cart)?.refusals.clone())
    }
}

/// Prices goods as they cost now, with the discounts and the delivery cost that the
/// shop's extensions propose. The cart shows this and an order is placed with this,
/// so they cannot disagree. `None` while a question waits in `rules`.
pub async fn price(
    tx: &mut TenantTx,
    vault: &Vault,
    asked: &Asked<'_>,
    rules: &mut Rules,
) -> Result<Option<Priced>, OrderError> {
    rules.record(tx).await?;
    let priced = price_by(tx, vault, asked, &mut Ask::Now(rules)).await;
    rules.pause(priced)
}

/// Like [`price`], but asks nothing new.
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
    let now = lynerrum_pricing::now(tx).await?;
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

    let cart = for_extensions(&quote, asked, None)?;
    let proposed = ask.answers(tx, Hook::Discount, &cart).await?.discounts;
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
        if let Some(lower) = ask.answers(tx, Hook::Shipping, &cart).await?.shipping {
            cost = lower.cost;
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
            Ok(lynerrum_extensions::CartLine {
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
