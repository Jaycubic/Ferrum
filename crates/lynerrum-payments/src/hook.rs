// SPDX-License-Identifier: AGPL-3.0-only
//! Messages that Razorpay sends.
//!
//! - Signature, event id, repeats and order of arrival:
//!   <https://razorpay.com/docs/webhooks/validate-test/>
//! - Payments: <https://razorpay.com/docs/webhooks/payloads/payments/>
//! - Refunds: <https://razorpay.com/docs/webhooks/payloads/refunds/>
//! - Disputes: <https://razorpay.com/docs/webhooks/payloads/disputes/>
//!
//! The signature covers the body only, not the header with the event id. So a body
//! seen before is refused under any id, and nothing here depends on the order in
//! which messages come: each only moves a payment or refund forward.

use lynerrum_db::TenantTx;
use lynerrum_journal::{Data, Kind, append};
use lynerrum_vault::TenantVault;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::attempt::{Arrived, find, lock, settle, signature_is_right};
use crate::check::note_difference;
use crate::ledger;
use crate::outcome::{News, Outcome, announce};
use crate::refund::{finish, refuse, stop_unsent};
use crate::settings::hook_secret;
use crate::{PaymentError, derived_id, money};

/// Razorpay repeats a message for a day when it gets no answer. The window is longer
/// on purpose: `check.rs` stops asking a day after a payment began, and nobody asks
/// about disputes, so what is refused here may be money that nobody learns of. An old
/// message does no harm, because each counts once: the event ids are kept for longer
/// than the window, and a gateway's payment is booked once whatever the message.
const OLDEST: i64 = 3 * 24 * 3600;
/// Clocks may differ by this much.
const NEWEST: i64 = 300;
const MAX_EVENT_ID: usize = 128;

/// A message as it arrived.
#[derive(Clone, Copy)]
pub struct Message<'a> {
    /// The body, byte for byte.
    pub body: &'a [u8],
    /// `x-razorpay-signature`
    pub signature: &'a str,
    /// `x-razorpay-event-id`
    pub event_id: Option<&'a str>,
}

// The gateway may add fields at any time, so unknown ones are allowed, and only what
// is used is read.
#[derive(Deserialize)]
struct Event {
    event: String,
    created_at: i64,
    #[serde(default)]
    payload: Payload,
}

#[derive(Default, Deserialize)]
struct Payload {
    payment: Option<Wrapped<Paid>>,
    refund: Option<Wrapped<Returned>>,
    dispute: Option<Wrapped<Dispute>>,
}

#[derive(Deserialize)]
struct Wrapped<T> {
    entity: T,
}

#[derive(Deserialize)]
struct Paid {
    id: String,
    amount: i64,
    currency: String,
    status: String,
    order_id: Option<String>,
    error_reason: Option<String>,
}

#[derive(Deserialize)]
struct Returned {
    id: String,
    payment_id: String,
    amount: i64,
    receipt: Option<String>,
}

#[derive(Deserialize)]
struct Dispute {
    id: String,
    payment_id: String,
    currency: String,
    amount_deducted: i64,
}

/// Checks a message and acts on it. The only error for a bad message is
/// [`PaymentError::BadSignature`]; a message with a right signature that is old,
/// repeated, or about something unknown does nothing. Pass the outcomes to
/// [`crate::handle`], and commit.
pub async fn accept(
    tx: &mut TenantTx,
    vault: &TenantVault,
    message: Message<'_>,
    now: OffsetDateTime,
) -> Result<Vec<Outcome>, PaymentError> {
    let secret = hook_secret(tx, vault).await?;
    if !signature_is_right(&secret, message.body, message.signature) {
        return Err(PaymentError::BadSignature);
    }
    let Ok(event) = serde_json::from_slice::<Event>(message.body) else {
        tracing::warn!(tenant = %tx.tenant(), "a signed gateway message could not be read");
        return Ok(Vec::new());
    };
    let age = now.unix_timestamp().saturating_sub(event.created_at);
    if !(-NEWEST..=OLDEST).contains(&age) {
        tracing::warn!(tenant = %tx.tenant(), age, "a gateway message outside the time window");
        return Ok(Vec::new());
    }
    if !first_time(tx, message).await? {
        return Ok(Vec::new());
    }
    let Payload {
        payment,
        refund,
        dispute,
    } = event.payload;
    let outcome = match event.event.as_str() {
        "payment.captured" | "order.paid" => match payment {
            Some(paid) if paid.entity.status == "captured" => captured(tx, &paid.entity).await?,
            _ => None,
        },
        "payment.authorized" | "payment.failed" => {
            if let Some(paid) = payment {
                look_soon(tx, &paid.entity).await?;
            }
            None
        }
        "refund.processed" | "refund.failed" => match refund {
            Some(refund) => returned(tx, &refund.entity, event.event == "refund.processed").await?,
            None => None,
        },
        "payment.dispute.lost" => match dispute {
            Some(dispute) => return charged_back(tx, &dispute.entity).await,
            None => None,
        },
        _ => None,
    };
    Ok(outcome.into_iter().collect())
}

/// Whether neither this id nor this body was acted on before. A copy that arrives at
/// the same moment waits here for the first.
async fn first_time(tx: &mut TenantTx, message: Message<'_>) -> Result<bool, PaymentError> {
    let hash = Sha256::digest(message.body).to_vec();
    let id = match message.event_id {
        Some(id) if (1..=MAX_EVENT_ID).contains(&id.len()) => id.to_owned(),
        _ => format!("body {}", derived_id(&[message.signature])),
    };
    let tenant = tx.tenant().0;
    let new = sqlx::query(
        "INSERT INTO payments.hook_event (tenant_id, event_id, body_hash) VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(id)
    .bind(hash)
    .execute(tx.conn())
    .await?;
    Ok(new.rows_affected() == 1)
}

async fn by_gateway_order(
    tx: &mut TenantTx,
    gateway_order_id: Option<&str>,
) -> Result<Option<Uuid>, PaymentError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT payment_id FROM payments.attempt WHERE tenant_id = $1 AND gateway_order_id = $2",
    )
    .bind(tenant)
    .bind(gateway_order_id)
    .fetch_optional(tx.conn())
    .await?)
}

async fn by_gateway_payment(
    tx: &mut TenantTx,
    gateway_payment_id: &str,
) -> Result<Option<Uuid>, PaymentError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT payment_id FROM payments.attempt WHERE tenant_id = $1 AND gateway_payment_id = $2",
    )
    .bind(tenant)
    .bind(gateway_payment_id)
    .fetch_optional(tx.conn())
    .await?)
}

async fn captured(tx: &mut TenantTx, paid: &Paid) -> Result<Option<Outcome>, PaymentError> {
    // The account may also serve other shops and programs.
    let Some(payment) = by_gateway_order(tx, paid.order_id.as_deref()).await? else {
        return Ok(None);
    };
    let arrived = Arrived {
        gateway_payment_id: Some(&paid.id),
        amount: paid.amount,
        currency: &paid.currency,
    };
    settle(tx, payment, &arrived).await
}

/// After a failure the buyer may try again in the same window, and an approval is not
/// yet money. So neither decides anything; Lynerrum only asks sooner.
async fn look_soon(tx: &mut TenantTx, paid: &Paid) -> Result<(), PaymentError> {
    let Some(payment) = by_gateway_order(tx, paid.order_id.as_deref()).await? else {
        return Ok(());
    };
    let reason = paid
        .error_reason
        .as_deref()
        .filter(|r| r.len() <= 64 && r.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE payments.attempt SET failure = COALESCE($3, failure), next_check_at = now()
         WHERE tenant_id = $1 AND payment_id = $2 AND state = 'pending'",
    )
    .bind(tenant)
    .bind(payment)
    .bind(reason)
    .execute(tx.conn())
    .await?;
    Ok(())
}

async fn returned(
    tx: &mut TenantTx,
    seen: &Returned,
    done: bool,
) -> Result<Option<Outcome>, PaymentError> {
    let Some(payment) = by_gateway_payment(tx, &seen.payment_id).await? else {
        return Ok(None);
    };
    // The receipt is the refund's id. It also finds a refund whose first answer was
    // lost, so that Lynerrum does not know the gateway's id yet.
    let receipt = seen.receipt.as_deref().and_then(|r| r.parse::<Uuid>().ok());
    let tenant = tx.tenant().0;
    let mine: Option<Uuid> = sqlx::query_scalar(
        "SELECT refund_id FROM payments.refund
         WHERE tenant_id = $1 AND payment_id = $2 AND amount = $3
           AND (refund_id = $4 OR gateway_refund_id = $5)",
    )
    .bind(tenant)
    .bind(payment)
    .bind(seen.amount)
    .bind(receipt)
    .bind(&seen.id)
    .fetch_optional(tx.conn())
    .await?;
    match (mine, done) {
        (Some(refund), true) => finish(tx, refund, Some(&seen.id)).await,
        (Some(refund), false) => refuse(tx, refund, "failed at the gateway").await,
        (None, true) => {
            // Somebody refunded it in the gateway's own dashboard.
            note_difference(tx, payment, "refunded_elsewhere", Some(seen.amount)).await?;
            Ok(None)
        }
        (None, false) => Ok(None),
    }
}

/// The buyer's bank took the money back.
async fn charged_back(tx: &mut TenantTx, dispute: &Dispute) -> Result<Vec<Outcome>, PaymentError> {
    let Some(payment) = by_gateway_payment(tx, &dispute.payment_id).await? else {
        return Ok(Vec::new());
    };
    lock(tx, payment).await?;
    let payment = find(tx, payment).await?;
    if dispute.currency != payment.amount.currency().code()
        || !(1..=payment.amount.minor()).contains(&dispute.amount_deducted)
    {
        let seen = Some(dispute.amount_deducted);
        note_difference(tx, payment.id, "amount", seen).await?;
        return Ok(Vec::new());
    }
    let amount = money(dispute.amount_deducted, &dispute.currency)?;
    let source = derived_id(&["dispute", &dispute.id]);
    if !ledger::charge_back(tx, source, &payment, amount).await? {
        return Ok(Vec::new());
    }
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE payments.attempt SET charged_back = LEAST(amount, charged_back + $3)
         WHERE tenant_id = $1 AND payment_id = $2",
    )
    .bind(tenant)
    .bind(payment.id)
    .bind(amount.minor())
    .execute(tx.conn())
    .await?;
    let data = Data::new()
        .id("payment_id", payment.id)
        .money("amount", amount);
    append(tx, Kind::PaymentCharged, payment.order, data).await?;
    let mut outcomes = vec![announce(tx, &payment, News::ChargedBack { amount }).await?];
    let payment = find(tx, payment.id).await?;
    outcomes.extend(stop_unsent(tx, &payment).await?);
    Ok(outcomes)
}

/// Deletes up to `limit` records of messages too old to be accepted again. Returns
/// how many.
pub async fn purge(tx: &mut TenantTx, limit: i64) -> Result<u64, PaymentError> {
    let tenant = tx.tenant().0;
    let deleted = sqlx::query(
        "DELETE FROM payments.hook_event
         WHERE tenant_id = $1 AND event_id = ANY (ARRAY(
             SELECT event_id FROM payments.hook_event
             WHERE tenant_id = $1 AND received_at <= now() - make_interval(secs => $2)
             ORDER BY received_at
             LIMIT $3
         ))",
    )
    .bind(tenant)
    // Received at the earliest moment allowed, acceptable until the latest.
    .bind(OLDEST + 2 * NEWEST)
    .bind(limit)
    .execute(tx.conn())
    .await?;
    Ok(deleted.rows_affected())
}
