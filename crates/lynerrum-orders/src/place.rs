// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use lynerrum_identity::CustomerId;
use lynerrum_journal::{Data, Kind, append};
use lynerrum_kernel::{Money, VariantId};
use lynerrum_payments::{Method, NewPayment, Next, enabled_methods, ledger};
use lynerrum_pricing::{PricingError, Quote, QuoteLineRequest, VerifyError};
use lynerrum_storefront::PaymentMethod;
use lynerrum_vault::Vault;
use sqlx::types::Json;
use uuid::Uuid;

use crate::event::{What, record, typed};
use crate::head::{Buyer, Head, OrderState, PaymentState, Seller, email_index};
use crate::price::{Asked, Rules, price_with};
use crate::secret::{Secret, order_number};
use crate::{OrderError, PAY_WITHIN, invoice, mail, stock};

pub(crate) const TOKEN: &str = "orders.token";

/// The organisation that buys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Party {
    pub id: Uuid,
    pub name: String,
}

/// An order to place. See the crate documentation.
pub struct NewOrder {
    /// Chosen by the caller, as a UUID of version 7.
    pub order: Uuid,
    /// What and how many. There is no field for a price.
    pub lines: Vec<QuoteLineRequest>,
    pub coupon: Option<String>,
    /// The organisation's contract list.
    pub price_list: Option<Uuid>,
    pub buyer: Buyer,
    pub customer: Option<CustomerId>,
    pub organisation: Option<Party>,
    pub po_number: Option<String>,
    pub method: Method,
    /// What the organisation may still owe. Needed for [`Method::Credit`]; the caller
    /// holds the lock on the organisation.
    pub credit_left: Option<Money>,
    /// Somebody must [`approve`] it first.
    pub needs_approval: bool,
    /// The total the buyer saw. It limits what the order may cost, and never sets it.
    pub agreed: Money,
    /// The signed quote the buyer saw. If it is given, the order must cost exactly
    /// that, and the quote must not have expired.
    pub quote: Option<Quote>,
    /// Who places it: `shopper`, `customer:<id>`, `staff:<id>` or `key:<id>`.
    pub actor: String,
    /// The start of links in mails, such as `https://shop.example.test`.
    pub shop_url: Option<String>,
}

impl NewOrder {
    pub(crate) fn asked(&self) -> Asked<'_> {
        Asked {
            lines: &self.lines,
            coupon: self.coupon.as_deref(),
            pincode: Some(self.buyer.shipping.pincode.trim()),
            price_list: self.price_list,
        }
    }
}

/// An order that was placed.
pub struct Placed {
    pub order: Uuid,
    pub payment: Uuid,
    pub number: String,
    /// Opens the order to whoever holds it. It is in the mail to the buyer too.
    pub token: Secret,
    pub state: OrderState,
    /// What it costs, with delivery and tax.
    pub total: Money,
    /// The goods after discounts, without delivery.
    pub goods: Money,
    /// What has to happen before the buyer can pay; see [`lynerrum_payments`]. Commit
    /// before acting on it.
    pub next: Next,
}

/// Places an order: prices it again, lets the shop's rules look at it, takes the
/// coupon and the stock, writes everything down and starts the payment. It is all or
/// nothing: on an error, drop the transaction. `rules` comes from [`crate::ask`]; no
/// extension runs in here.
pub async fn place(
    tx: &mut TenantTx,
    vault: &Vault,
    new: &NewOrder,
    rules: &Rules,
) -> Result<Placed, OrderError> {
    let buyer = new.buyer.clone().checked()?;
    let po_number = match new.po_number.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(text) if text.chars().count() <= 40 && !text.chars().any(char::is_control) => {
            Some(text.to_owned())
        }
        Some(_) => {
            return Err(OrderError::Invalid(
                "`po_number` may have at most 40 characters",
            ));
        }
    };
    if new.lines.is_empty() {
        return Err(OrderError::EmptyCart);
    }
    let own = vault.tenant(tx.tenant());

    let asked = new.asked();
    let priced = price_with(tx, vault, &asked, rules).await?;
    let quote = priced.quote;
    let delivery = priced.delivery.ok_or(OrderError::NoDelivery)?;
    let settings = lynerrum_storefront::settings(tx).await?;
    if !offered(
        tx,
        new,
        &settings.payment_methods,
        delivery.cash_on_delivery,
    )
    .await?
    {
        return Err(OrderError::NotOffered);
    }
    agree(vault, tx, new, &quote)?;
    if new.method == Method::Credit {
        let left = new.credit_left.ok_or(OrderError::CreditExceeded)?;
        // Also refuses another currency.
        if new.organisation.is_none() || left.checked_sub(quote.total)?.minor() < 0 {
            return Err(OrderError::CreditExceeded);
        }
    }
    let refusals = rules.refusals(&quote, &asked)?;
    if !refusals.is_empty() {
        return Err(OrderError::Refused(refusals));
    }

    let state_code = match &settings.legal.gstin {
        // A GSTIN begins with the state it is registered in.
        Some(gstin) => gstin.chars().take(2).collect(),
        None => delivery.origin_state,
    };
    let seller = Seller {
        legal: settings.legal,
        state_code,
    };
    let token = Secret::generate()?;
    let payment = Uuid::now_v7();
    let tenant = tx.tenant().0;
    let sealed = buyer.seal(&own)?;
    let index = email_index(&own, &buyer.email)?;
    let token_hash = token.hash(&own, TOKEN)?;
    let token_sealed = own.seal(TOKEN, token.as_str().as_bytes())?;
    let (party, party_name) = match &new.organisation {
        Some(party) => (Some(party.id), Some(&party.name)),
        None => (None, None),
    };
    let number = loop {
        let number = order_number()?;
        let written = sqlx::query(
            "INSERT INTO orders.head
                 (tenant_id, order_id, number, state, payment_state, method, payment_id, currency,
                  tax_inclusive, subtotal, discount, shipping, shipping_rate_bp, shipping_tax,
                  tax, total, steps, promotion_ids, customer_id, organisation_id,
                  organisation_name, po_number, buyer, email_index, place_of_supply, seller,
                  shop_name, shop_url, return_days, token_hash, token_sealed)
             VALUES ($1, $2, $3, 'awaiting_approval', 'none', $4, $5, $6, $7, $8, $9, $10, $11,
                     $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26,
                     $27, $28, $29)
             ON CONFLICT (tenant_id, number) DO NOTHING",
        )
        .bind(tenant)
        .bind(new.order)
        .bind(&number)
        .bind(new.method.as_str())
        .bind(payment)
        .bind(quote.total.currency().code())
        .bind(quote.tax_inclusive)
        .bind(quote.subtotal.minor())
        // A quote may show a discount with either sign; here it is what comes off.
        .bind(quote.discount.minor().abs())
        .bind(quote.shipping.minor())
        .bind(rate(quote.shipping_tax_rate_bp)?)
        .bind(quote.shipping_tax.minor())
        .bind(quote.tax.minor())
        .bind(quote.total.minor())
        .bind(Json(&quote.steps))
        .bind(&quote.promotion_ids)
        .bind(new.customer.map(|id| id.0))
        .bind(party)
        .bind(party_name)
        .bind(&po_number)
        .bind(&sealed)
        .bind(&index)
        .bind(&buyer.shipping.state_code)
        .bind(Json(&seller))
        .bind(&settings.name)
        .bind(&new.shop_url)
        .bind(i32::from(settings.return_days))
        .bind(&token_hash)
        .bind(&token_sealed)
        .execute(tx.conn())
        .await?;
        if written.rows_affected() == 1 {
            break number;
        }
    };
    write_lines(tx, new.order, &quote).await?;
    record(tx, &own, new.order, What::Placed, &new.actor, None).await?;
    let data = Data::new()
        .reference("number", &number)
        .maybe_id("customer_id", new.customer.map(|id| id.0))
        .maybe_id("organisation_id", party)
        .word("method", new.method.as_str())
        .money("total", quote.total);
    append(tx, Kind::OrderPlaced, new.order, data).await?;

    let mut head = Head::lock(tx, new.order).await?;
    let next = if new.needs_approval {
        mail::send(tx, vault, &head, mail::Letter::Waiting).await?;
        Next::Nothing
    } else {
        begin(tx, vault, &mut head, &new.actor).await?
    };
    Ok(Placed {
        order: new.order,
        payment,
        number,
        token,
        state: head.state()?,
        total: quote.total,
        goods: quote.subtotal.checked_sub(Money::new(
            quote.discount.minor().abs(),
            quote.discount.currency(),
        ))?,
        next,
    })
}

/// Whether the shop takes this way to pay for this order.
async fn offered(
    tx: &mut TenantTx,
    new: &NewOrder,
    shown: &[PaymentMethod],
    cash: bool,
) -> Result<bool, OrderError> {
    if !enabled_methods(tx).await?.contains(&new.method) {
        return Ok(false);
    }
    Ok(match new.method {
        // Only an organisation has credit, so the public page need not list it.
        Method::Credit => new.organisation.is_some(),
        Method::Cod => cash,
        Method::Test => shown.contains(&PaymentMethod::Test),
        Method::Razorpay => shown.contains(&PaymentMethod::Razorpay),
    })
}

/// Holds the price now against what the buyer saw.
fn agree(vault: &Vault, tx: &TenantTx, new: &NewOrder, now: &Quote) -> Result<(), OrderError> {
    let changed = || Err(OrderError::PriceChanged(Box::new(now.clone())));
    if let Some(seen) = &new.quote {
        let key = lynerrum_pricing::public_key(&vault.tenant(tx.tenant()))?;
        match lynerrum_pricing::verify_quote(&key, seen, now.created_at) {
            Ok(()) => {}
            Err(VerifyError::BadSignature) => return Err(OrderError::BadQuote),
            Err(VerifyError::Expired) => return changed(),
        }
        let same = seen.total == now.total
            && seen.tax == now.tax
            && seen.shipping == now.shipping
            && seen.lines == now.lines;
        if !same {
            return changed();
        }
    }
    // A lower total is good news and stops nobody.
    if new.agreed.currency() != now.total.currency() || new.agreed.minor() < now.total.minor() {
        return changed();
    }
    Ok(())
}

fn rate(bp: u32) -> Result<i32, OrderError> {
    i32::try_from(bp).map_err(|_| OrderError::Broken("a tax rate"))
}

async fn write_lines(tx: &mut TenantTx, order: Uuid, quote: &Quote) -> Result<(), OrderError> {
    let ids: Vec<VariantId> = quote
        .lines
        .iter()
        .map(|l| VariantId(l.variant_id))
        .collect();
    let infos = lynerrum_catalog::variants(tx, &ids).await?;
    let tenant = tx.tenant().0;
    for (no, line) in (1i32..).zip(&quote.lines) {
        let info = infos
            .iter()
            .find(|info| info.id.0 == line.variant_id)
            .ok_or(OrderError::NotFound)?;
        sqlx::query(
            "INSERT INTO orders.line
                 (tenant_id, order_id, line_no, variant_id, product_id, sku, title, hsn, quantity,
                  unit, total, tax_rate_bp, tax)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        )
        .bind(tenant)
        .bind(order)
        .bind(no)
        .bind(line.variant_id)
        .bind(info.product_id)
        .bind(&line.sku)
        .bind(&line.title)
        .bind(&info.hsn)
        .bind(line.quantity.cast_signed())
        .bind(line.unit.minor())
        .bind(line.total.minor())
        .bind(rate(line.tax_rate_bp)?)
        .bind(line.tax.minor())
        .execute(tx.conn())
        .await?;
    }
    Ok(())
}

/// Takes the coupon and the stock, and starts the payment. An order that needs no
/// payment first is a sale at once.
async fn begin(
    tx: &mut TenantTx,
    vault: &Vault,
    head: &mut Head,
    actor: &str,
) -> Result<Next, OrderError> {
    lynerrum_pricing::redeem(tx, &head.promotion_ids, head.order_id).await?;
    let wanted = wanted(tx, head.order_id).await?;
    let hold = stock::hold(tx, head.order_id, &wanted).await?;
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE orders.head
         SET hold_id = $3, expires_at = now() + make_interval(secs => $4)
         WHERE tenant_id = $1 AND order_id = $2",
    )
    .bind(tenant)
    .bind(head.order_id)
    .bind(hold.0)
    .bind(PAY_WITHIN.as_seconds_f64())
    .execute(tx.conn())
    .await?;
    head.hold_id = Some(hold.0);

    let method = head.method()?;
    if head.total == 0 {
        // Nothing to pay: the payments module knows nothing of this order.
        accept(tx, vault, head, PaymentState::Paid, What::Paid, actor).await?;
        return Ok(Next::Nothing);
    }
    let payment = NewPayment {
        payment: head.payment_id,
        order: head.order_id,
        party: head.organisation_id,
        method,
        amount: head.total()?,
    };
    let own = vault.tenant(tx.tenant());
    let next = lynerrum_payments::start(tx, &own, &payment).await?;
    match method {
        Method::Cod | Method::Credit => {
            accept(
                tx,
                vault,
                head,
                PaymentState::Pending,
                What::Approved,
                actor,
            )
            .await?;
        }
        Method::Test | Method::Razorpay => {
            head.go(tx, OrderState::PaymentPending, PaymentState::Pending)
                .await?;
        }
    }
    Ok(next)
}

pub(crate) async fn wanted(
    tx: &mut TenantTx,
    order: Uuid,
) -> Result<Vec<(VariantId, u32)>, OrderError> {
    let lines = crate::head::lines(tx, order).await?;
    Ok(lines
        .iter()
        .map(|line| (VariantId(line.variant_id), line.quantity.cast_unsigned()))
        .collect())
}

/// Makes the order a sale: held stock becomes sold stock, the sale goes to the ledger
/// and the invoice gets its number. The hold must still stand.
pub(crate) async fn accept(
    tx: &mut TenantTx,
    vault: &Vault,
    head: &mut Head,
    payment: PaymentState,
    what: What,
    actor: &str,
) -> Result<(), OrderError> {
    let hold = head
        .hold_id
        .ok_or(OrderError::Broken("a sale without stock"))?;
    lynerrum_stock::claim(tx, lynerrum_kernel::HoldId(hold)).await?;
    head.go(tx, OrderState::Paid, payment).await?;
    let tenant = tx.tenant().0;
    head.accepted_at = Some(
        sqlx::query_scalar(
            "UPDATE orders.head SET accepted_at = now(), expires_at = NULL
             WHERE tenant_id = $1 AND order_id = $2 AND accepted_at IS NULL RETURNING accepted_at",
        )
        .bind(tenant)
        .bind(head.order_id)
        .fetch_optional(tx.conn())
        .await?
        .ok_or(OrderError::Broken("an order was sold twice"))?,
    );
    let own = vault.tenant(tx.tenant());
    if payment == PaymentState::Paid {
        record(tx, &own, head.order_id, what, actor, None).await?;
        let data = Data::new()
            .reference("number", &head.number)
            .money("total", head.total()?);
        append(tx, Kind::OrderPaid, head.order_id, data).await?;
    }
    mail::send(tx, vault, head, mail::Letter::Confirmed).await?;
    // The invoice's number is the last thing anybody waits for.
    let goods = invoice::issue(tx, &own, head).await?;
    if head.total > 0 {
        ledger::sale(tx, &goods).await?;
    }
    Ok(())
}

/// Lets an order that waited go ahead at the prices it was placed with. Stock and
/// coupons are taken now, so this can fail like [`place`]. For credit, pass what the
/// organisation may still owe, and hold the lock on the organisation.
pub async fn approve(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    credit_left: Option<Money>,
    actor: &str,
) -> Result<Next, OrderError> {
    let mut head = Head::lock(tx, order).await?;
    if head.state()? != OrderState::AwaitingApproval {
        return Err(OrderError::WrongState("somebody has already decided"));
    }
    if head.method()? == Method::Credit {
        let left = credit_left.ok_or(OrderError::CreditExceeded)?;
        if left.checked_sub(head.total()?)?.minor() < 0 {
            return Err(OrderError::CreditExceeded);
        }
    }
    let own = vault.tenant(tx.tenant());
    record(tx, &own, order, What::Approved, actor, None).await?;
    let data = Data::new().reference("number", &head.number);
    append(tx, Kind::OrderApproved, order, data).await?;
    begin(tx, vault, &mut head, actor).await
}

/// Ends an order that waited for approval.
pub async fn reject(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    note: &str,
    actor: &str,
) -> Result<(), OrderError> {
    let note = typed(note, "`note` must have 1 to 1,000 characters")?;
    let mut head = Head::lock(tx, order).await?;
    if head.state()? != OrderState::AwaitingApproval {
        return Err(OrderError::WrongState("somebody has already decided"));
    }
    head.go(tx, OrderState::Cancelled, PaymentState::None)
        .await?;
    let own = vault.tenant(tx.tenant());
    record(tx, &own, order, What::Rejected, actor, Some(&note)).await?;
    let data = Data::new().reference("number", &head.number);
    append(tx, Kind::OrderRejected, order, data).await?;
    mail::send(tx, vault, &head, mail::Letter::Cancelled(Some(&note))).await
}

impl OrderError {
    /// Whether the coupon, and not the rest of the order, is what failed.
    #[must_use]
    pub fn is_coupon(&self) -> bool {
        matches!(
            self,
            Self::Pricing(PricingError::CouponNotValid | PricingError::PromotionUsedUp)
        )
    }
}
