// SPDX-License-Identifier: AGPL-3.0-only
//! The shops of an installation, seen from outside: operators, plans, limits, usage,
//! export and deletion.
//!
//! Two kinds of functions live here. Those that take a [`PlatformTx`] are for the
//! operator's console and run as `lynerrum_console`, a role that can read no table of a
//! shop. Those that take a `TenantTx` answer for one shop and call functions of the
//! database that do the same.
//!
//! **Lock order.** The tenant, then its row in `tenancy.shop`, then the rest.
//!
//! [`PlatformTx`]: lynerrum_db::PlatformTx

pub mod dns;
pub mod erase;
pub mod export;
pub mod health;
pub mod limits;
pub mod operator;
pub mod plan;
pub mod shop;
pub mod trail;

use lynerrum_db::DbError;
use lynerrum_identity::IdentityError;
use lynerrum_vault::VaultError;

pub use operator::OperatorId;
pub use plan::{Limits, Plan};
pub use shop::{Claim, NewShop, ShopInfo, ShopState, Usage};

#[derive(Debug, thiserror::Error)]
pub enum TenancyError {
    /// Says which rule the input breaks, never the input.
    #[error("{0}")]
    Invalid(&'static str),
    #[error("no such shop, plan, domain or invitation")]
    Unknown,
    #[error("another shop has this short name")]
    SlugTaken,
    #[error("another shop answers at this address")]
    HostTaken,
    #[error("the DNS record was not found")]
    NotProved,
    #[error("the shop is being deleted")]
    Erasing,
    #[error("the plan has no room for more {0}")]
    Limit(&'static str),
    #[error("the plan does not include {0}")]
    NotInPlan(&'static str),
    #[error("an export is already waiting or ready")]
    ExportOpen,
    #[error("this key was used for another request")]
    KeyReused,
    /// The making of the shop was cut off, and too long ago to go on, or its owner has
    /// it already.
    #[error("the shop cannot be set up any more")]
    TooLate,
    /// Only the operator with this account; the caller must not learn more.
    #[error("this operator has accepted already")]
    OperatorExists,
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for TenancyError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}
