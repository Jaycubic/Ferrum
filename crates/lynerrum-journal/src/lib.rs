// SPDX-License-Identifier: AGPL-3.0-only
//! What happened in a shop, written once and checkable by anyone.
//!
//! # Writing
//!
//! A module calls [`append`] in the transaction that makes a change, so the change
//! and its event are recorded together or not at all. Event data is built from
//! typed parts, [`Data`], which take ids, amounts, counts and fixed words but no
//! free text, so that personal data stays out. A new kind of event is a new line in
//! [`Kind`].
//!
//! # Sealing
//!
//! The worker calls [`seal_batch`]. Under one lock per tenant it takes the committed
//! events that have no number yet, numbers them from where the last seal ended, and
//! writes a seal: a hash over the previous seal and the new events, signed with the
//! tenant's `journal` key.
//!
//! Events get their numbers here and not in [`append`], and that is what keeps the
//! chain whole. A number taken before a commit could belong to a transaction that is
//! still running, or that never commits, and a seal would have to guess which. An
//! event that is not yet committed is simply not seen, and goes into the next batch.
//! An event whose transaction began after another had committed always has the higher
//! number.
//!
//! # The canonical form
//!
//! All hashes are SHA-256. Hashes are written as lower-case hexadecimal, ids as
//! lower-case UUIDs, and times in UTC as `2026-01-31T09:30:00.123456Z`, always with
//! six digits after the point.
//!
//! The hash of an event is over this JSON, as RFC 8785 writes it: keys sorted, no
//! spaces. Numbers are whole.
//!
//! ```json
//! {"at":"2026-01-31T09:30:00.000000Z","data":{"units":2},"entity_id":"…","kind":"order.placed","seq":1}
//! ```
//!
//! The hash of a seal is over these lines, each ended by a line feed:
//!
//! ```text
//! lynerrum journal seal v1
//! <tenant id>
//! <seal number, from 1>
//! <first seq>
//! <last seq>
//! <sealed at>
//! <hash of the previous seal, or 64 zeros>
//! <hash of each event, one per line, in order of seq>
//! ```
//!
//! The signature is Ed25519 over the 32 bytes of the seal's hash. The test
//! `the_canonical_form_has_not_changed` in `chain.rs` is a worked example.
//!
//! # What a check can show
//!
//! [`Checker`] finds changed, removed, reordered and inserted events and seals. It
//! cannot know that the *newest* seals were cut off: compare the last seal with one
//! kept elsewhere, such as an earlier export. Events not yet sealed, for a few
//! seconds, are protected only by the database.
//!
//! # Webhooks
//!
//! [`seal_batch`] also queues a delivery to each subscribed webhook, in the same
//! transaction, so an event is queued exactly once. The worker claims deliveries
//! with [`webhook::claim`], sends them outside any transaction with
//! [`webhook::send`], and records the result with [`webhook::record`]. A receiver
//! may still see an event twice, when an answer is lost, and must use its id.
//!
//! **Lock order.** The chain lock, then events, then webhooks, then deliveries.
#![deny(clippy::float_arithmetic)]

mod chain;
mod event;
mod store;
pub mod webhook;

use lynerrum_db::DbError;
use lynerrum_vault::VaultError;

pub use chain::{Checker, Event, Finding, Header, Record, Seal, Summary, check_lines};
pub use event::{Data, Kind};
pub use store::{
    Entry, append, entries, export_header, export_seal, public_key, seal_batch, seals, usage,
    verify_step,
};

#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    /// A programming mistake: this field or value could hold personal data.
    #[error("event data may not have {0}")]
    Refused(&'static str),
    #[error("no such webhook")]
    UnknownWebhook,
    #[error("a shop may have at most {} webhooks", webhook::MAX_WEBHOOKS)]
    TooManyWebhooks,
    #[error("`events` must name 1 to {} known events, each once", Kind::PUBLIC.len())]
    BadEvents,
    #[error("the webhook is switched off")]
    Inactive,
    #[error(transparent)]
    Url(#[from] lynerrum_net::NetError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for JournalError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}
