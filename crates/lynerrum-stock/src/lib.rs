// SPDX-License-Identifier: AGPL-3.0-only
//! Stock that cannot be oversold.
//!
//! Units about to be sold are rows, one each. A buyer locks any free one and skips
//! those that are locked, so buyers of the same product rarely wait for each other.
//! Everything else is a number in the product's pool row, which becomes unit rows
//! a batch at a time. See docs/architecture.md.
//!
//! **Lock order.** To avoid deadlocks, every function here locks holds first, and
//! then, for each product and place in `(variant, location)` order, the pool row
//! and then unit rows in `unit_no` order. Call at most one of `reserve`, `claim`,
//! `release` and `expire_due` in a transaction.
#![deny(clippy::float_arithmetic)]

mod escrow;
mod hold;
mod list;
mod location;

use lynerrum_db::DbError;
use lynerrum_kernel::{LocationId, Qty, VariantId};

pub use escrow::{level, receive, reserve};
pub use hold::{claim, expire_due, hold_expiry, release};
pub use list::{Place, all_in_stock, available, count_low, in_stock, levels, page};
pub use location::{Location, create_location, locations, update_location};

/// The most lines one hold may have.
pub const MAX_LINES: usize = 200;
/// Stock is called low when this many units or fewer are available in one place.
pub const LOW: i64 = 5;

/// Some units of one product in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub variant: VariantId,
    pub location: LocationId,
    pub qty: Qty,
}

/// Stock of one product in one place. `received` is always the sum of the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub received: i64,
    pub available: i64,
    pub held: i64,
    pub sold: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum StockError {
    #[error("not enough stock of variant {variant} at location {location}")]
    OutOfStock {
        variant: VariantId,
        location: LocationId,
    },
    #[error("a hold needs at least one line")]
    EmptyCart,
    #[error("a hold may have at most {MAX_LINES} lines")]
    TooManyLines,
    #[error("no such hold")]
    UnknownHold,
    #[error("the hold has expired")]
    HoldExpired,
    /// Claimed when asked to release, or released when asked to claim.
    #[error("the hold is already closed")]
    HoldClosed,
    #[error("no such location")]
    UnknownLocation,
    #[error("another location has this name")]
    NameTaken,
    #[error("{0}")]
    BadLocation(&'static str),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for StockError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}
