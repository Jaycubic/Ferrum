// SPDX-License-Identifier: AGPL-3.0-only
//! What happens to an order after it was placed.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_journal::{Data, Kind, append};
use lynerrum_kernel::{HoldId, Money, VariantId};
use lynerrum_payments::{Handled, Method, NewRefund, News, Outcome, PaymentError, ledger};
use lynerrum_pricing::PricingError;
use lynerrum_stock::StockError;
use lynerrum_vault::Vault;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::event::{SYSTEM, What, record, typed};
use crate::head::{Head, OrderState, PaymentState, lines};
use crate::mail::{Letter, send};
use crate::place::{accept, wanted};
use crate::{OrderError, invoice, stock};

/// Handles what the payments module says, in the transaction in which it says it.
/// Commit afterwards, whatever happened here: an outcome whose reaction failed waits,
/// and the worker tries again. All outcomes must be of one order; those of another
/// are left for the worker.
pub async fn react(
    tx: &mut TenantTx,
    vault: &Vault,
    outcomes: &[Outcome],
) -> Result<(), OrderError> {
    let first = outcomes.first().map(|outcome| outcome.order);
    for outcome in outcomes.iter().filter(|one| Some(one.order) == first) {
        let handled =
            lynerrum_payments::handle(tx, outcome, async |tx| on_payment(tx, vault, outcome).await);
        if let Handled::Failed(error) = handled.await? {
            tracing::error!(order = %outcome.order, %error, "a payment's outcome waits");
        }
    }
    Ok(())
}

/// Like [`react`], for a change that must not happen without its reaction.
pub(crate) async fn react_or_fail(
    tx: &mut TenantTx,
    vault: &Vault,
    outcome: Option<Outcome>,
) -> Result<(), OrderError> {
    let Some(outcome) = outcome else {
        return Ok(());
    };
    let handled = lynerrum_payments::handle(tx, &outcome, async |tx| {
        on_payment(tx, vault, &outcome).await
    });
    match handled.await? {
        // An earlier outcome waits for the worker, and this one behind it.
        Handled::Done | Handled::NotNow => Ok(()),
        Handled::Failed(error) => Err(error),
    }
}

/// The reaction to one outcome. Call it through [`lynerrum_payments::handle`].
pub async fn on_payment(
    tx: &mut TenantTx,
    vault: &Vault,
    outcome: &Outcome,
) -> Result<(), OrderError> {
    let mut head = match Head::lock(tx, outcome.order).await {
        Err(OrderError::NotFound) => {
            // A payment that another program started. There is nothing to change.
            tracing::warn!(order = %outcome.order, "a payment for an order that is not here");
            return Ok(());
        }
        other => other?,
    };
    let own = vault.tenant(tx.tenant());
    match outcome.news {
        News::Paid { .. } => paid(tx, vault, &mut head, outcome.payment).await,
        News::Failed => {
            if head.state()? != OrderState::PaymentPending {
                return Ok(());
            }
            free(tx, &head).await?;
            head.go(tx, OrderState::Expired, PaymentState::Failed)
                .await?;
            record(tx, &own, head.order_id, What::PaymentFailed, SYSTEM, None).await?;
            let data = Data::new().reference("number", &head.number);
            append(tx, Kind::OrderExpired, head.order_id, data).await?;
            Ok(())
        }
        News::Stuck => record(tx, &own, head.order_id, What::PaymentStuck, SYSTEM, None).await,
        News::Refunded {
            refund,
            amount,
            total,
            full,
        } => refunded(tx, vault, &mut head, refund, amount, total, full).await,
        News::RefundFailed { refund, .. } => {
            // The return waits again for somebody to refund it.
            let tenant = tx.tenant().0;
            sqlx::query(
                "UPDATE orders.return SET state = 'received', refund = NULL
                 WHERE tenant_id = $1 AND state = 'refunded' AND return_id = (
                     SELECT return_id FROM orders.refund WHERE tenant_id = $1 AND refund_id = $2)",
            )
            .bind(tenant)
            .bind(refund)
            .execute(tx.conn())
            .await?;
            record(tx, &own, head.order_id, What::RefundFailed, SYSTEM, None).await
        }
        News::ChargedBack { .. } => {
            record(tx, &own, head.order_id, What::ChargedBack, SYSTEM, None).await
        }
    }
}

/// Gives back what an unpaid order kept: the coupon first and then the units.
async fn free(tx: &mut TenantTx, head: &Head) -> Result<(), OrderError> {
    lynerrum_pricing::release_redemptions(tx, head.order_id).await?;
    if let Some(hold) = head.hold_id {
        lynerrum_stock::release(tx, HoldId(hold)).await?;
    }
    Ok(())
}

async fn paid(
    tx: &mut TenantTx,
    vault: &Vault,
    head: &mut Head,
    payment: Uuid,
) -> Result<(), OrderError> {
    let own = vault.tenant(tx.tenant());
    let state = head.state()?;
    if head.accepted_at.is_some() && state != OrderState::Cancelled {
        // Cash or credit: the goods went ahead of the money.
        head.go(tx, state, PaymentState::Paid).await?;
        record(tx, &own, head.order_id, What::Paid, SYSTEM, None).await?;
        let data = Data::new()
            .reference("number", &head.number)
            .money("total", head.total()?);
        append(tx, Kind::OrderPaid, head.order_id, data).await?;
        return Ok(());
    }
    if state == OrderState::PaymentPending {
        sqlx::query("SAVEPOINT in_time").execute(tx.conn()).await?;
        let done = accept(tx, vault, head, PaymentState::Paid, What::Paid, SYSTEM).await;
        match done {
            Err(OrderError::Stock(StockError::HoldExpired | StockError::HoldClosed)) => {
                sqlx::query("ROLLBACK TO SAVEPOINT in_time")
                    .execute(tx.conn())
                    .await?;
            }
            other => return other,
        }
    }
    let late = matches!(state, OrderState::PaymentPending | OrderState::Expired);
    if late && head.buyer.is_some() && again(tx, vault, head).await? {
        return Ok(());
    }
    // Nothing can be sent for this money, so it goes back. If it goes back at once
    // there is an outcome, which waits its turn behind this one.
    if state == OrderState::PaymentPending {
        lynerrum_pricing::release_redemptions(tx, head.order_id).await?;
    }
    lynerrum_payments::refund_unplaceable(tx, payment).await?;
    head.go(tx, OrderState::Cancelled, PaymentState::Paid)
        .await?;
    record(tx, &own, head.order_id, What::PaidTooLate, SYSTEM, None).await?;
    let data = Data::new()
        .reference("number", &head.number)
        .word("reason", "paid_too_late");
    append(tx, Kind::OrderCancelled, head.order_id, data).await?;
    send(tx, vault, head, Letter::Unplaceable).await
}

/// Places an order again whose time had ended, at its old price. Returns whether
/// there was stock for it.
async fn again(tx: &mut TenantTx, vault: &Vault, head: &mut Head) -> Result<bool, OrderError> {
    // The buyer has paid the price with the coupon. If its last use went to somebody
    // else meanwhile, the shop keeps its word all the same.
    for promotion in head.promotion_ids.clone() {
        sqlx::query("SAVEPOINT coupon").execute(tx.conn()).await?;
        match lynerrum_pricing::redeem(tx, &[promotion], head.order_id).await {
            Ok(()) => {}
            Err(PricingError::PromotionUsedUp | PricingError::NotFound) => {
                sqlx::query("ROLLBACK TO SAVEPOINT coupon")
                    .execute(tx.conn())
                    .await?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    let wanted = wanted(tx, head.order_id).await?;
    let hold = match stock::hold(tx, head.order_id, &wanted).await {
        Ok(hold) => hold,
        Err(OrderError::OutOfStock { .. }) => {
            lynerrum_pricing::release_redemptions(tx, head.order_id).await?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    let tenant = tx.tenant().0;
    sqlx::query("UPDATE orders.head SET hold_id = $3 WHERE tenant_id = $1 AND order_id = $2")
        .bind(tenant)
        .bind(head.order_id)
        .bind(hold.0)
        .execute(tx.conn())
        .await?;
    head.hold_id = Some(hold.0);
    accept(tx, vault, head, PaymentState::Paid, What::PaidLate, SYSTEM).await?;
    Ok(true)
}

async fn refunded(
    tx: &mut TenantTx,
    vault: &Vault,
    head: &mut Head,
    refund: Uuid,
    amount: Money,
    total: Money,
    full: bool,
) -> Result<(), OrderError> {
    let own = vault.tenant(tx.tenant());
    let tenant = tx.tenant().0;
    let changed = sqlx::query(
        "UPDATE orders.head SET refunded = $3
         WHERE tenant_id = $1 AND order_id = $2 AND refunded < $3",
    )
    .bind(tenant)
    .bind(head.order_id)
    .bind(total.minor())
    .execute(tx.conn())
    .await?;
    if changed.rows_affected() != 1 {
        return Err(OrderError::Broken("a refund lowered what was refunded"));
    }
    head.refunded = total.minor();

    let state = head.state()?;
    let payment = if full {
        PaymentState::Refunded
    } else {
        PaymentState::PartlyRefunded
    };
    let next = match state {
        OrderState::Paid | OrderState::Fulfilling | OrderState::Completed if full => {
            OrderState::Refunded
        }
        other => other,
    };
    head.go(tx, next, payment).await?;
    record(tx, &own, head.order_id, What::Refunded, SYSTEM, None).await?;
    let data = Data::new()
        .reference("number", &head.number)
        .id("refund_id", refund)
        .money("amount", amount)
        .flag("full", full);
    append(tx, Kind::OrderRefunded, head.order_id, data).await?;
    send(tx, vault, head, Letter::Refunded(amount)).await?;
    if head.accepted_at.is_none() {
        // It never became a sale, so there is no sale to take back.
        return Ok(());
    }
    let returned: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT l.variant_id, l.quantity FROM orders.refund AS r
         JOIN orders.return_line AS l ON l.tenant_id = $1 AND l.return_id = r.return_id
         WHERE r.tenant_id = $1 AND r.refund_id = $2",
    )
    .bind(tenant)
    .bind(refund)
    .fetch_all(tx.conn())
    .await?;
    let last = {
        let payment = lynerrum_payments::find(tx, head.payment_id).await?;
        let left = payment.amount.checked_sub(payment.charged_back)?;
        total.minor() >= left.minor() && total.checked_sub(amount)?.minor() < left.minor()
    };
    let returned = if returned.is_empty() && state == OrderState::Cancelled && last {
        // Only the last credit note of a cancelled sale names the units, so that no
        // unit is on two of them.
        whole(tx, head.order_id).await?
    } else {
        returned
            .into_iter()
            .map(|(variant, units)| (VariantId(variant), units.cast_unsigned()))
            .collect()
    };
    if let Some(goods) = invoice::credit(tx, &own, head, refund, Some(amount), &returned).await? {
        ledger::sale_returned(tx, refund, &goods).await?;
    }
    Ok(())
}

async fn whole(tx: &mut TenantTx, order: Uuid) -> Result<BTreeMap<VariantId, u32>, OrderError> {
    Ok(wanted(tx, order).await?.into_iter().collect())
}

/// Orders whose time to pay is over, oldest first. End each with [`expire`], in a
/// transaction of its own.
pub async fn due(tx: &mut TenantTx, limit: i64) -> Result<Vec<Uuid>, OrderError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT order_id FROM orders.head
         WHERE tenant_id = $1 AND state = 'payment_pending' AND expires_at <= now()
         ORDER BY expires_at LIMIT $2",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?)
}

/// Ends an order that was not paid in time, and gives back its units and coupon.
/// Returns `false` if there was nothing to end.
pub async fn expire(tx: &mut TenantTx, vault: &Vault, order: Uuid) -> Result<bool, OrderError> {
    let mut head = Head::lock(tx, order).await?;
    let tenant = tx.tenant().0;
    let due: bool = sqlx::query_scalar(
        "SELECT state = 'payment_pending' AND expires_at <= now() FROM orders.head
         WHERE tenant_id = $1 AND order_id = $2",
    )
    .bind(tenant)
    .bind(order)
    .fetch_one(tx.conn())
    .await?;
    if !due || is_paid(tx, &head).await? {
        // If the money came, its outcome will move the order.
        return Ok(false);
    }
    lynerrum_payments::abandon(tx, head.payment_id).await?;
    free(tx, &head).await?;
    head.go(tx, OrderState::Expired, PaymentState::None).await?;
    let own = vault.tenant(tx.tenant());
    record(tx, &own, order, What::Expired, SYSTEM, None).await?;
    let data = Data::new().reference("number", &head.number);
    append(tx, Kind::OrderExpired, order, data).await?;
    Ok(true)
}

async fn is_paid(tx: &mut TenantTx, head: &Head) -> Result<bool, OrderError> {
    if head.total == 0 {
        return Ok(false);
    }
    let payment = lynerrum_payments::find(tx, head.payment_id).await?;
    Ok(payment.state == lynerrum_payments::State::Paid)
}

/// Cancels an order from which nothing was sent. Units and coupon are free again,
/// and money that came goes back.
pub async fn cancel(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    reason: Option<&str>,
    actor: &str,
) -> Result<(), OrderError> {
    let reason = reason
        .map(|text| typed(text, "`reason` must have 1 to 1,000 characters"))
        .transpose()?;
    let mut head = Head::lock(tx, order).await?;
    let own = vault.tenant(tx.tenant());
    if lines(tx, order)
        .await?
        .iter()
        .any(|line| line.dispatched > 0)
    {
        return Err(OrderError::TooLate);
    }
    match head.state()? {
        OrderState::AwaitingApproval => {
            head.go(tx, OrderState::Cancelled, PaymentState::None)
                .await?;
        }
        OrderState::PaymentPending => {
            if is_paid(tx, &head).await? {
                return Err(OrderError::WrongState(
                    "the payment has just arrived. Try again in a moment",
                ));
            }
            lynerrum_payments::abandon(tx, head.payment_id).await?;
            free(tx, &head).await?;
            head.go(tx, OrderState::Cancelled, PaymentState::None)
                .await?;
        }
        OrderState::Paid => {
            // The gateway may take days to return the money. Until then the order looks
            // paid, but staff closed it already and said what became of the goods.
            if head.total > 0 {
                let payment = lynerrum_payments::find(tx, head.payment_id).await?;
                if payment.refund_total == payment.amount {
                    return Err(OrderError::WrongState("all of its money is being returned"));
                }
            }
            lynerrum_pricing::release_redemptions(tx, order).await?;
            stock::put_back(tx, order, None).await?;
            let payment = head.payment_state()?;
            head.go(tx, OrderState::Cancelled, payment).await?;
            if payment == PaymentState::Pending {
                close_unpaid(tx, vault, &mut head).await?;
            } else if head.total == 0 {
                let all = whole(tx, order).await?;
                invoice::credit(tx, &own, &head, order, None, &all).await?;
            } else {
                // The reaction to the refund writes the credit note.
                let outcome = lynerrum_payments::refund_unplaceable(tx, head.payment_id).await?;
                react_or_fail(tx, vault, outcome).await?;
            }
        }
        OrderState::Cancelled => return Err(OrderError::WrongState("it is already cancelled")),
        OrderState::Expired => {
            return Err(OrderError::WrongState("it ended because it was not paid"));
        }
        OrderState::Fulfilling | OrderState::Completed | OrderState::Refunded => {
            return Err(OrderError::TooLate);
        }
    }
    record(tx, &own, order, What::Cancelled, actor, reason.as_deref()).await?;
    let data = Data::new().reference("number", &head.number);
    append(tx, Kind::OrderCancelled, order, data).await?;
    send(tx, vault, &head, Letter::Cancelled(reason.as_deref())).await
}

/// Takes back a whole sale for which no money came: nobody owes it any more.
pub(crate) async fn close_unpaid(
    tx: &mut TenantTx,
    vault: &Vault,
    head: &mut Head,
) -> Result<(), OrderError> {
    if !lynerrum_payments::abandon(tx, head.payment_id).await? {
        return Err(OrderError::WrongState("the payment has just arrived"));
    }
    head.go(tx, OrderState::Cancelled, PaymentState::None)
        .await?;
    let own = vault.tenant(tx.tenant());
    let all = whole(tx, head.order_id).await?;
    if let Some(goods) = invoice::credit(tx, &own, head, head.order_id, None, &all).await? {
        ledger::sale_returned(tx, head.order_id, &goods).await?;
    }
    Ok(())
}

/// Goods that leave together.
#[derive(Clone, Debug)]
pub struct Parcel {
    /// Chosen by the caller.
    pub shipment: Uuid,
    pub carrier: String,
    pub tracking: Option<String>,
    pub lines: BTreeMap<VariantId, u32>,
}

fn label(text: &str, rule: &'static str) -> Result<String, OrderError> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 80 || text.chars().any(char::is_control) {
        return Err(OrderError::Invalid(rule));
    }
    Ok(text.to_owned())
}

/// Sends part or all of an order.
pub async fn dispatch(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    parcel: &Parcel,
    actor: &str,
) -> Result<(), OrderError> {
    let carrier = label(&parcel.carrier, "`carrier` must have 1 to 80 characters")?;
    let tracking = match parcel.tracking.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(text) => Some(label(text, "`tracking` may have at most 80 characters")?),
    };
    if parcel.lines.is_empty() || parcel.lines.values().any(|units| *units == 0) {
        return Err(OrderError::Invalid(
            "a parcel needs at least one unit of each line",
        ));
    }
    let mut head = Head::lock(tx, order).await?;
    if !matches!(head.state()?, OrderState::Paid | OrderState::Fulfilling) {
        return Err(OrderError::WrongState("this order has nothing to send now"));
    }
    if head.total > 0 {
        let payment = lynerrum_payments::find(tx, head.payment_id).await?;
        let paid = payment.state == lynerrum_payments::State::Paid;
        if paid && payment.left()?.minor() == 0 {
            return Err(OrderError::WrongState(
                if payment.charged_back.minor() > 0 {
                    "the buyer's bank took the money back"
                } else {
                    "all of its money is being returned"
                },
            ));
        }
    }
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO orders.shipment (tenant_id, shipment_id, order_id, carrier, tracking)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(tenant)
    .bind(parcel.shipment)
    .bind(order)
    .bind(&carrier)
    .bind(&tracking)
    .execute(tx.conn())
    .await?;
    for (variant, units) in &parcel.lines {
        let units = i32::try_from(*units).map_err(|_| OrderError::TooMany(*variant))?;
        // A refund with `restock` puts units on sale before the gateway answers. If it
        // refuses, the order is paid again, but its units may be somebody else's.
        let on_sale: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT FROM orders.line AS l
                 WHERE l.tenant_id = $1 AND l.order_id = $2 AND l.variant_id = $3
                   AND l.returned < (
                       SELECT sum(a.back) FROM orders.allocation AS a
                       WHERE a.tenant_id = $1 AND a.order_id = $2 AND a.variant_id = $3))",
        )
        .bind(tenant)
        .bind(order)
        .bind(variant.0)
        .fetch_one(tx.conn())
        .await?;
        if on_sale {
            return Err(OrderError::WrongState(
                "its units went back on sale with a refund. Refund the rest of the money",
            ));
        }
        let sent = sqlx::query(
            "UPDATE orders.line SET dispatched = dispatched + $4
             WHERE tenant_id = $1 AND order_id = $2 AND variant_id = $3
               AND $4 <= quantity - dispatched",
        )
        .bind(tenant)
        .bind(order)
        .bind(variant.0)
        .bind(units)
        .execute(tx.conn())
        .await?;
        if sent.rows_affected() != 1 {
            return Err(OrderError::TooMany(*variant));
        }
        sqlx::query(
            "INSERT INTO orders.shipment_line (tenant_id, shipment_id, variant_id, quantity)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(tenant)
        .bind(parcel.shipment)
        .bind(variant.0)
        .bind(units)
        .execute(tx.conn())
        .await?;
    }
    let payment = head.payment_state()?;
    head.go(tx, OrderState::Fulfilling, payment).await?;
    let own = vault.tenant(tx.tenant());
    record(tx, &own, order, What::Dispatched, actor, None).await?;
    let data = Data::new()
        .reference("number", &head.number)
        .id("shipment_id", parcel.shipment);
    append(tx, Kind::OrderDispatched, order, data).await?;
    let letter = Letter::Dispatched {
        carrier: &carrier,
        tracking: tracking.as_deref(),
    };
    send(tx, vault, &head, letter).await
}

/// Records that a parcel arrived. When everything has, the order is complete, and
/// cash on delivery counts as received. Repeating it changes nothing.
pub async fn deliver(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    shipment: Uuid,
    actor: &str,
) -> Result<(), OrderError> {
    let mut head = Head::lock(tx, order).await?;
    let tenant = tx.tenant().0;
    let before: Option<Option<OffsetDateTime>> = sqlx::query_scalar(
        "SELECT delivered_at FROM orders.shipment
         WHERE tenant_id = $1 AND order_id = $2 AND shipment_id = $3",
    )
    .bind(tenant)
    .bind(order)
    .bind(shipment)
    .fetch_optional(tx.conn())
    .await?;
    if before.ok_or(OrderError::NotFound)?.is_some() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE orders.shipment SET delivered_at = now()
         WHERE tenant_id = $1 AND shipment_id = $2 AND delivered_at IS NULL",
    )
    .bind(tenant)
    .bind(shipment)
    .execute(tx.conn())
    .await?;
    let own = vault.tenant(tx.tenant());
    record(tx, &own, order, What::Delivered, actor, None).await?;
    let data = Data::new()
        .reference("number", &head.number)
        .id("shipment_id", shipment);
    append(tx, Kind::OrderDelivered, order, data).await?;

    let open: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM orders.line
                        WHERE tenant_id = $1 AND order_id = $2 AND dispatched < quantity)
             OR EXISTS (SELECT FROM orders.shipment
                        WHERE tenant_id = $1 AND order_id = $2 AND delivered_at IS NULL)",
    )
    .bind(tenant)
    .bind(order)
    .fetch_one(tx.conn())
    .await?;
    if open || head.state()? != OrderState::Fulfilling {
        return Ok(());
    }
    let payment = head.payment_state()?;
    head.go(tx, OrderState::Completed, payment).await?;
    sqlx::query(
        "UPDATE orders.head SET completed_at = now() WHERE tenant_id = $1 AND order_id = $2",
    )
    .bind(tenant)
    .bind(order)
    .execute(tx.conn())
    .await?;
    record(tx, &own, order, What::Completed, actor, None).await?;
    let data = Data::new().reference("number", &head.number);
    append(tx, Kind::OrderCompleted, order, data).await?;
    if head.method()? == Method::Cod && payment == PaymentState::Pending {
        let outcome = lynerrum_payments::received(tx, head.payment_id).await?;
        react_or_fail(tx, vault, outcome).await?;
    }
    Ok(())
}

/// Records that money was handed over for an order on credit or with cash on
/// delivery. Repeating it changes nothing and answers `false`. Money of an
/// organisation goes through the trade module, which checks the bank's reference.
pub async fn payment_received(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
) -> Result<bool, OrderError> {
    let head = Head::lock(tx, order).await?;
    if !matches!(head.method()?, Method::Cod | Method::Credit) {
        return Err(OrderError::WrongState(
            "only the gateway can say that this order is paid",
        ));
    }
    match head.payment_state()? {
        PaymentState::Pending => {
            let outcome = lynerrum_payments::received(tx, head.payment_id).await?;
            react_or_fail(tx, vault, outcome).await?;
            Ok(true)
        }
        PaymentState::Paid => Ok(false),
        _ => Err(OrderError::WrongState("nothing is owed for this order")),
    }
}

/// Money to return for a reason other than a return of goods.
#[derive(Clone, Debug)]
pub struct RefundRequest {
    /// Chosen by the caller.
    pub refund: Uuid,
    /// `None` for the payment that settled the order. Another one is a second charge,
    /// whose refund the gateway refused.
    pub payment: Option<Uuid>,
    pub amount: Money,
    pub reason: String,
    /// Put all units back on sale. Only together with the last of the money. The units
    /// of a cancelled order are back already, so then this changes nothing.
    pub restock: bool,
    /// The member of staff, for the journal.
    pub staff: Option<Uuid>,
}

/// Returns part or all of the money. The gateway does it later; the credit note
/// follows when it has. If the gateway refuses, call it again, also for an order that
/// was cancelled.
pub async fn refund(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    request: &RefundRequest,
    actor: &str,
) -> Result<(), OrderError> {
    let reason = typed(&request.reason, "`reason` must have 1 to 1,000 characters")?;
    let head = Head::lock(tx, order).await?;
    if request.amount.currency() != head.currency()? {
        return Err(OrderError::Invalid("`amount` is in another currency"));
    }
    if let Some(payment) = request.payment.filter(|id| *id != head.payment_id) {
        return refund_second_charge(tx, vault, order, payment, request, &reason, actor).await;
    }
    let left = refundable(tx, &head).await?;
    if request.restock {
        if left != request.amount {
            return Err(OrderError::Invalid(
                "`restock` goes only with a refund of everything that is left. For some of the \
                 products, use a return",
            ));
        }
        if head.state()? != OrderState::Cancelled {
            stock::put_back(tx, order, None).await?;
        }
    }
    let own = vault.tenant(tx.tenant());
    record(tx, &own, order, What::RefundAsked, actor, Some(&reason)).await?;
    pay_back(tx, vault, &head, request, None).await
}

/// A second charge is no part of the sale: no credit note, and no units.
async fn refund_second_charge(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    payment: Uuid,
    request: &RefundRequest,
    reason: &str,
    actor: &str,
) -> Result<(), OrderError> {
    if request.restock {
        return Err(OrderError::Invalid(
            "`restock` does not go with the refund of a second charge",
        ));
    }
    let known = match lynerrum_payments::find(tx, payment).await {
        Err(PaymentError::UnknownPayment) => return Err(OrderError::NotFound),
        other => other?,
    };
    if known.order != order {
        return Err(OrderError::NotFound);
    }
    if known.state != lynerrum_payments::State::Paid {
        return Err(OrderError::NotPaid);
    }
    let own = vault.tenant(tx.tenant());
    record(tx, &own, order, What::RefundAsked, actor, Some(reason)).await?;
    send_back(tx, vault, payment, request).await
}

/// What can still be refunded, or why nothing can. A cancelled order can have money
/// that the gateway refused to return.
pub(crate) async fn refundable(tx: &mut TenantTx, head: &Head) -> Result<Money, OrderError> {
    if head.accepted_at.is_none() && head.state()? != OrderState::Cancelled {
        return Err(OrderError::WrongState("there is nothing to refund"));
    }
    left(tx, head).await?.ok_or(OrderError::NotPaid)
}

/// What can still be refunded, or `None` if no money came or all of it went back.
pub(crate) async fn left(tx: &mut TenantTx, head: &Head) -> Result<Option<Money>, OrderError> {
    let paid = matches!(
        head.payment_state()?,
        PaymentState::Paid | PaymentState::PartlyRefunded
    );
    if !paid || head.total == 0 {
        return Ok(None);
    }
    let payment = lynerrum_payments::find(tx, head.payment_id).await?;
    Ok(Some(payment.left()?))
}

pub(crate) async fn pay_back(
    tx: &mut TenantTx,
    vault: &Vault,
    head: &Head,
    request: &RefundRequest,
    returned: Option<Uuid>,
) -> Result<(), OrderError> {
    positive(request.amount)?;
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO orders.refund (tenant_id, refund_id, order_id, return_id, amount)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(tenant)
    .bind(request.refund)
    .bind(head.order_id)
    .bind(returned)
    .bind(request.amount.minor())
    .execute(tx.conn())
    .await?;
    send_back(tx, vault, head.payment_id, request).await
}

fn positive(amount: Money) -> Result<(), OrderError> {
    if amount.minor() <= 0 {
        return Err(OrderError::Invalid("`amount` must be more than zero"));
    }
    Ok(())
}

async fn send_back(
    tx: &mut TenantTx,
    vault: &Vault,
    payment: Uuid,
    request: &RefundRequest,
) -> Result<(), OrderError> {
    positive(request.amount)?;
    let new = NewRefund {
        refund: request.refund,
        payment,
        amount: request.amount,
        actor: request.staff,
    };
    let (_, outcome) = lynerrum_payments::refund(tx, &new).await?;
    react_or_fail(tx, vault, outcome).await
}

/// Adds a note that only staff can read.
pub async fn note(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    text: &str,
    actor: &str,
) -> Result<(), OrderError> {
    let text = typed(text, "`text` must have 1 to 1,000 characters")?;
    let head = Head::lock(tx, order).await?;
    let own = vault.tenant(tx.tenant());
    record(tx, &own, head.order_id, What::Note, actor, Some(&text)).await
}
