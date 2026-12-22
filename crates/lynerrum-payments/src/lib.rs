// SPDX-License-Identifier: AGPL-3.0-only
//! Money: payment attempts, gateways, refunds and a double-entry ledger.
//!
//! # A payment, step by step
//!
//! An order owes one amount, its *bill*. An *attempt* is one try at paying it.
//!
//! ```text
//! starting ──> pending ──> paid
//!     │           ├──────> failed ─────┐
//!     │           ├──────> abandoned ──┼──> paid   (the money came after all)
//!     └───────────┴──────> stuck ──────┘
//! ```
//!
//! ```text
//! // 1. In the transaction that places the order:
//! let next = start(tx, &vault, &NewPayment { .. }).await?;
//! // 2. After the commit, outside any transaction, if `next` is `Next::Open(order)`:
//! let id = gateways.open(&order).await?;
//! // 3. In a new transaction. The answer has all the browser needs:
//! let next = opened(tx, &vault, payment, &id).await?;
//! ```
//!
//! If step 2 or 3 fails, or the buyer repeats the checkout, [`resume`] returns what
//! remains to be done. For cash on delivery and credit, `next` is
//! [`Next::Nothing`]: the order goes ahead, and [`received`] is called when the money
//! comes.
//!
//! The browser never decides that something was paid. The gateway does: in a signed
//! message ([`hook::accept`]), or when Lynerrum asks it ([`Gateways::look`]).
//!
//! # How the orders module hears of it
//!
//! This crate knows an order only by its id and does not depend on the module that
//! owns orders. Instead, every change that matters to an order is an [`Outcome`]. It
//! is written to a table in the transaction that changes the payment *and* returned
//! to the caller. The caller passes it on, in the same transaction:
//!
//! ```text
//! let outcomes = hook::accept(tx, ..).await?;
//! for outcome in outcomes {
//!     let done = handle(tx, &outcome, async |tx| orders::on_payment(tx, &outcome).await).await?;
//!     // `Handled::Failed(error)`: log it. The worker will try again.
//! }
//! tx.commit().await?;
//! ```
//!
//! [`handle`] runs the reaction inside a savepoint. If it succeeds, the outcome is
//! marked as handled, so payment and order change together, exactly once. If it
//! fails, only the reaction is undone: that money arrived is still true and is still
//! recorded, and the outcome waits. The worker takes waiting outcomes with
//! [`pending`] and passes each to [`handle`] in the same way. Outcomes of one order
//! are always handled in the order in which they happened.
//!
//! What the orders module should do:
//!
//! | Outcome | Reaction |
//! |---|---|
//! | `Paid` | Claim the held stock and mark the order paid. If the hold has expired, reserve again; if that fails, call [`refund_unplaceable`] and cancel the order |
//! | `Failed` | Let go of the stock, or let the buyer try again with [`start`] |
//! | `Stuck` | Nothing. A person must look |
//! | `Refunded` | Show the refund; `full` says whether everything was returned |
//! | `RefundFailed` | Tell staff. The amount can be refunded again |
//! | `ChargedBack` | Tell staff, and send nothing more once [`Payment::left`] is zero. The bank took the money back |
//!
//! When an order expires or is cancelled before payment, call [`abandon`]. If the
//! money comes in spite of that, there will be a `Paid` outcome, and the rule above
//! returns it. A second payment for an order that is already paid is refunded here,
//! without an outcome, because the order need not know.
//!
//! # The ledger
//!
//! See [`ledger`]. This crate posts what money does: payments, refunds and
//! charge-backs. The orders module posts what goods do: [`ledger::sale`] when an
//! order is accepted and [`ledger::sale_returned`] when goods come back or an order
//! is cancelled after its sale. When both are complete, an order's `receivable` is
//! zero.
//!
//! **Lock order.** The bill, then the attempt, then the refund, then the rest, and
//! then the rows of other modules. A module that locks its own order row and then
//! calls this crate must call [`lock_order`] first. The gateway is never called
//! inside a transaction.
#![deny(clippy::float_arithmetic)]

mod attempt;
mod check;
mod gateway;
pub mod hook;
pub mod ledger;
mod outcome;
mod refund;
mod settings;

use lynerrum_db::DbError;
use lynerrum_journal::JournalError;
use lynerrum_kernel::{Currency, Money, MoneyError};
use lynerrum_vault::VaultError;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

pub use attempt::{
    Claimed, Method, NewPayment, Next, Payment, State, abandon, claimed, find, list, lock_order,
    opened, received, resume, start, test_outcome,
};
pub use check::{Check, Difference, checked, differences, due_checks};
pub use gateway::{Capture, GatewayError, Gateways, OpenOrder, RefundSeen, RefundStatus};
pub use outcome::{Handled, News, Outcome, handle, pending};
pub use refund::{
    DueRefund, NewRefund, Refund, RefundState, Unreturned, due_refunds, refund, refund_answer,
    refund_unplaceable, refunds, unreturned,
};
pub use settings::{RazorpayKeys, Settings, enabled_methods, save_settings, settings};

#[derive(Debug, thiserror::Error)]
pub enum PaymentError {
    #[error("the shop does not offer this way to pay")]
    NotOffered,
    #[error("an amount must be more than zero")]
    BadAmount,
    #[error("no such payment")]
    UnknownPayment,
    #[error("no such refund")]
    UnknownRefund,
    #[error("the order already has another amount to pay")]
    DifferentBill,
    #[error("the order is already paid")]
    AlreadyPaid,
    #[error("another payment for this order is still open")]
    AttemptOpen,
    /// The payment is not in a state that allows this.
    #[error("the payment is not in the right state for this")]
    WrongState,
    #[error("the payment uses another method")]
    WrongMethod,
    #[error("the signature is wrong")]
    BadSignature,
    #[error("only {left} minor units are left to refund")]
    TooMuch { left: i64 },
    #[error("this refund id was used for another refund")]
    RefundIdUsed,
    #[error("the gateway's keys are missing or malformed")]
    BadKeys,
    #[error("the parts do not add up")]
    DoesNotAddUp,
    #[error("too much for one answer: ask for a shorter time")]
    TooLong,
    #[error(transparent)]
    Money(#[from] MoneyError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Journal(JournalError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for PaymentError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

impl From<JournalError> for PaymentError {
    fn from(error: JournalError) -> Self {
        match error {
            JournalError::Db(error) => Self::Db(error),
            other => Self::Journal(other),
        }
    }
}

/// Reads an amount from the database.
fn money(amount: i64, currency: &str) -> Result<Money, PaymentError> {
    Ok(Money::new(amount, Currency::parse(currency)?))
}

fn bad_row(what: &'static str) -> PaymentError {
    sqlx::Error::Decode(what.into()).into()
}

/// The same id for the same words, so that doing something twice is noticed.
fn derived_id(parts: &[&str]) -> Uuid {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.len().to_be_bytes());
        hasher.update(part);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    let mut id = [0u8; 16];
    id.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(id).into_uuid()
}
