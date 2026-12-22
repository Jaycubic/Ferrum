// SPDX-License-Identifier: AGPL-3.0-only
//! Wholesale. A business applies, the shop agrees prices and credit with it, and its
//! people order for it.
//!
//! # Who may do what
//!
//! A person buys for one organisation only, so nobody ever names an organisation in a
//! request: it follows from who is signed in. A `buyer` orders. An `approver` also
//! decides about orders that wait. An `admin` also manages the members. An order above
//! the limit of the member who places it waits until somebody else approves it, and
//! nobody approves their own.
//!
//! Only an `active` organisation gets prices, credit and orders. One that is
//! suspended can still read its orders and its statement, so that it can pay.
//!
//! # Credit
//!
//! What an organisation owes is in the ledger and nowhere else, so credit comes back
//! exactly when a payment, a cancellation or a return is posted there, and the ledger
//! writes each of those down once. Whoever spends credit first locks the
//! organisation's row ([`place`] and [`decide`] do), so two orders cannot both take
//! the last of it. A payment or a return may come at any moment: it only makes room.
//!
//! # Lock order
//!
//! The organisation's row comes after the idempotency key and before everything that
//! the orders module locks. Every function here that changes something takes it first.
#![deny(clippy::float_arithmetic)]

mod buy;
mod credit;
mod member;
mod organisation;
mod paste;

use lynerrum_catalog::CatalogError;
use lynerrum_db::DbError;
use lynerrum_identity::IdentityError;
use lynerrum_journal::JournalError;
use lynerrum_kernel::{Money, MoneyError};
use lynerrum_orders::OrderError;
use lynerrum_payments::PaymentError;
use lynerrum_pricing::PricingError;
use lynerrum_stock::StockError;
use lynerrum_storefront::StorefrontError;
use lynerrum_vault::VaultError;

pub use buy::{
    Again, AgainLine, Decision, Row, RowTier, Wish, ask, catalog, decide, own_order, place, quote,
    repeat,
};
pub use credit::{
    Due, Entry, MAX_DAYS, Reversal, Statement, Transfer, receive, receive_for_order, received,
    reverse, statement,
};
pub use member::{
    By, MAX_MEMBERS, Member, MemberInput, Membership, Role, add_member, change_member,
    erase_customer, export, me, members, memberships, remove_member,
};
pub use organisation::{
    Application, Kind, Organisation, OrganisationInput, OrganisationState, applications_waiting,
    apply, create, organisation, organisations, update,
};
pub use paste::{Pasted, PastedLine, paste};

/// Sealed columns that hold a business's or a person's details and no secret, with the
/// purpose each is sealed for. A shop that takes its data with it gets these in plain
/// text.
pub const READABLE: [(&str, &str, &str); 5] = [
    organisation::READABLE[0],
    organisation::READABLE[1],
    member::READABLE[0],
    member::READABLE[1],
    credit::READABLE,
];

#[derive(Debug, thiserror::Error)]
pub enum TradeError {
    /// The input breaks a rule. The text says which, for the caller.
    #[error("{0}")]
    Invalid(&'static str),
    #[error("this person buys for no organisation")]
    NoOrganisation,
    /// It waits for the shop's agreement, or is suspended.
    #[error("the organisation is not active")]
    NotActive,
    #[error("the organisation supplies the shop and does not buy from it")]
    NotABuyer,
    #[error("only {0} may do this")]
    Role(&'static str),
    #[error("nobody can approve their own order")]
    OwnOrder,
    #[error("the order is above what this person may approve")]
    OverLimit,
    #[error("the organisation would have no admin any more")]
    LastAdmin,
    /// A host said it, and nobody has shown it. Staff would take it for the truth.
    #[error("the email address of this account is not confirmed")]
    AddressNotProven,
    #[error("this person already belongs to the organisation")]
    AlreadyMember,
    /// Says no more, or it would tell whom somebody else buys for.
    #[error("this person cannot be added")]
    CannotAdd,
    #[error("the organisation has too many members")]
    TooManyMembers,
    #[error("the goods cost less than the contract's minimum order")]
    BelowMinimum(Money),
    #[error("a payment with this reference is already recorded")]
    ReferenceUsed,
    /// Money for one order goes back with a refund of that order.
    #[error("this payment was for one order. Refund the order instead")]
    PaidAnOrder,
    #[error("this payment was taken back already")]
    Reversed,
    #[error("the organisation still owes money")]
    MoneyOwed,
    #[error("no such organisation, member or order")]
    NotFound,
    #[error("stored data does not make sense: {0}")]
    Broken(&'static str),
    #[error(transparent)]
    Order(OrderError),
    #[error(transparent)]
    Payment(PaymentError),
    #[error(transparent)]
    Pricing(PricingError),
    #[error(transparent)]
    Catalog(CatalogError),
    #[error(transparent)]
    Stock(StockError),
    #[error(transparent)]
    Storefront(StorefrontError),
    #[error(transparent)]
    Identity(IdentityError),
    #[error(transparent)]
    Journal(JournalError),
    #[error(transparent)]
    Money(#[from] MoneyError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for TradeError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

/// Database errors keep their kind, so that `Busy` stays something to try again.
macro_rules! from_module {
    ($($error:ident => $variant:ident,)*) => {$(
        impl From<$error> for TradeError {
            fn from(error: $error) -> Self {
                match error {
                    $error::Db(error) => Self::Db(error),
                    other => Self::$variant(other),
                }
            }
        }
    )*};
}
from_module! {
    OrderError => Order,
    PaymentError => Payment,
    PricingError => Pricing,
    CatalogError => Catalog,
    StockError => Stock,
    StorefrontError => Storefront,
    IdentityError => Identity,
    JournalError => Journal,
}

/// An enum of fixed words, as they are in the database and in JSON.
macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $text:literal,)* }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
        $(#[$doc])*
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant,)* }

        impl $name {
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text,)* }
            }

            #[must_use]
            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)* _ => None }
            }
        }
    };
}
pub(crate) use words;
