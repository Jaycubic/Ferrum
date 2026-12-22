// SPDX-License-Identifier: AGPL-3.0-only
//! Money, quantities and identifiers. No I/O and no clock.
#![deny(clippy::float_arithmetic)]

mod id;
mod money;
mod place;
mod qty;

pub use id::{HoldId, LocationId, TenantId, VariantId};
pub use money::{Currency, Money, MoneyError};
pub use place::{PlaceError, check_place};
pub use qty::Qty;
