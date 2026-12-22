// SPDX-License-Identifier: AGPL-3.0-only
//! The list of what happened to an order.

use lynerrum_db::TenantTx;
use lynerrum_vault::TenantVault;
use uuid::Uuid;

use crate::OrderError;

pub(crate) const NOTE: &str = "orders.note";
/// Who acts when nobody asked: a gateway's message or the passing of time.
pub(crate) const SYSTEM: &str = "system";

/// What happened, and how it reads.
macro_rules! happened {
    ($($name:ident = $word:literal, $text:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum What { $($name,)* }

        impl What {
            fn word(self) -> &'static str {
                match self { $(Self::$name => $word,)* }
            }
        }

        /// How an event reads. What a newer program wrote reads as its own word.
        pub(crate) fn text(word: &str) -> &str {
            match word { $($word => $text,)* other => other }
        }
    };
}
happened! {
    Placed = "placed", "Order placed";
    Approved = "approved", "Approved";
    Rejected = "rejected", "Not approved";
    Paid = "paid", "Payment received";
    PaidLate = "paid_late", "Payment received late, and the order placed again";
    PaidTooLate = "paid_too_late", "Payment received too late. It is being returned";
    PaymentFailed = "payment_failed", "Payment failed";
    PaymentStuck = "payment_stuck", "The gateway gives no clear answer about the payment";
    Expired = "expired", "Not paid in time";
    Dispatched = "dispatched", "Parcel dispatched";
    Delivered = "delivered", "Parcel delivered";
    Completed = "completed", "Everything delivered";
    Cancelled = "cancelled", "Order cancelled";
    ReturnRequested = "return_requested", "Return asked for";
    ReturnApproved = "return_approved", "Return approved";
    ReturnRejected = "return_rejected", "Return refused";
    ReturnReceived = "return_received", "Return arrived";
    ReturnWrittenOff = "return_written_off", "Return arrived, not fit for sale";
    ReturnClosed = "return_closed", "Return closed";
    RefundAsked = "refund_asked", "Refund on its way";
    Refunded = "refunded", "Refund done";
    RefundFailed = "refund_failed", "The gateway refused the refund";
    ChargedBack = "charged_back", "The bank took the payment back";
    Note = "note", "Note";
}

/// Not for the buyer's eyes.
pub(crate) const INTERNAL: &[&str] = &["note", "payment_stuck", "refund_failed", "charged_back"];

pub(crate) async fn record(
    tx: &mut TenantTx,
    vault: &TenantVault,
    order: Uuid,
    what: What,
    actor: &str,
    note: Option<&str>,
) -> Result<(), OrderError> {
    let note = match note {
        Some(note) => Some(vault.seal(NOTE, note.as_bytes())?),
        None => None,
    };
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO orders.event (tenant_id, order_id, kind, actor, note)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(tenant)
    .bind(order)
    .bind(what.word())
    .bind(actor)
    .bind(note)
    .execute(tx.conn())
    .await?;
    Ok(())
}

pub(crate) fn open_note(vault: &TenantVault, sealed: &[u8]) -> Result<String, OrderError> {
    String::from_utf8(vault.open(NOTE, sealed)?).map_err(|_| OrderError::Broken("a note"))
}

pub(crate) fn seal_note(vault: &TenantVault, note: &str) -> Result<Vec<u8>, OrderError> {
    Ok(vault.seal(NOTE, note.as_bytes())?)
}

/// Text that a person typed: on one or more lines, and not too long.
pub(crate) fn typed(text: &str, rule: &'static str) -> Result<String, OrderError> {
    let text = text.trim();
    let odd = |c: char| c.is_control() && c != '\n';
    if text.is_empty() || text.chars().count() > 1_000 || text.chars().any(odd) {
        return Err(OrderError::Invalid(rule));
    }
    Ok(text.to_owned())
}
