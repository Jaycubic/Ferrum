// SPDX-License-Identifier: AGPL-3.0-only
//! Carts, checkout, orders, returns and tax invoices.
//!
//! # Placing an order
//!
//! [`place`] is the only way an order comes into being, for a shopper and for an
//! organisation:
//!
//! ```text
//! pub async fn ask(tx: &mut TenantTx, vault: &Vault, new: &NewOrder, rules: &mut Rules)
//!     -> Result<(), OrderError>;
//! pub async fn place(tx: &mut TenantTx, vault: &Vault, new: &NewOrder, rules: &Rules)
//!     -> Result<Placed, OrderError>;
//!
//! pub struct NewOrder {
//!     pub order: Uuid,                     // version 7, chosen by the caller
//!     pub lines: Vec<QuoteLineRequest>,    // what and how many, never a price
//!     pub coupon: Option<String>,
//!     pub price_list: Option<Uuid>,        // the organisation's contract list
//!     pub buyer: Buyer,                    // email, addresses, GSTIN
//!     pub customer: Option<CustomerId>,
//!     pub organisation: Option<Party>,     // its id and name
//!     pub po_number: Option<String>,
//!     pub method: Method,
//!     pub credit_left: Option<Money>,      // needed for `Method::Credit`
//!     pub needs_approval: bool,
//!     pub agreed: Money,                   // the total the buyer saw
//!     pub quote: Option<Quote>,            // the signed quote the buyer saw
//!     pub actor: String,
//!     pub shop_url: Option<String>,        // the start of links in mails
//! }
//! ```
//!
//! The shop's extensions may run for seconds, and no transaction may be open meanwhile.
//! So call [`ask`] in a transaction of its own, commit that, and call [`Rules::run`].
//! While that answers true, do both again; then call [`place`] in the next transaction.
//! If prices changed in between, [`place`] answers [`OrderError::AskAgain`]: begin again
//! with new [`Rules`].
//!
//! **For the trade module.** Credit needs no trait: lock the organisation's row,
//! compute its limit less [`lynerrum_payments::ledger::on_account`], and pass the rest as
//! `credit_left`. An order that costs more is refused with
//! [`OrderError::CreditExceeded`]. With `needs_approval` the order waits: it holds no
//! stock, uses no coupon and owes nothing until [`approve`], which takes
//! `credit_left` again; [`reject`] ends it. [`details`] and [`find`] with an
//! [`Owner`] give an organisation its own orders.
//!
//! # States
//!
//! ```text
//! awaiting_approval ──> payment_pending ──> paid ──> fulfilling ──> completed
//!        │   └─(credit, cash)──────────────^  │           │            │
//!        │              │    ^─(paid late)─┐  │           └────────────┴──> refunded
//!        └──> cancelled <────┴── expired <─┴──┴──> cancelled
//! ```
//!
//! `paid` means that the goods can be packed: the money came, or the order was
//! accepted on credit or for cash on delivery. That moment is the sale: held stock
//! becomes sold stock, the ledger is posted, and the tax invoice gets its number,
//! all in one transaction. Every change is a conditional update on the state that
//! was read under a lock, and adds a line to a list of events that only grows.
//!
//! # Money that goes back
//!
//! The payments module returns it; when it has, [`on_payment`] writes the credit note
//! and the ledger's `sale_returned` for the same amount. So at the end of every path
//! an order's `receivable` is zero.
//!
//! # Lock order
//!
//! Everything that changes an order takes its locks in this order. Two transactions
//! therefore never wait for each other in a circle.
//!
//! 1. the idempotency key, then the cart;
//! 2. the organisation (trade module);
//! 3. the order's bill and payments ([`lynerrum_payments::lock_order`]);
//! 4. the order's row, and with it everything that belongs to the order;
//! 5. promotions, by id;
//! 6. stock: the hold, then each `(variant, location)` in order;
//! 7. the invoice series.
//!
//! The bill and the row of a new order are visible to nobody, so [`place`] may write
//! them at any point. One transaction changes one order: a caller with outcomes for
//! several handles each in a transaction of its own.
//!
//! No extension runs while any of these locks is held, except the lock on the cart of
//! the one buyer who looks at it. No network call is ever made in here. The caller commits and then asks the gateway.
#![deny(clippy::float_arithmetic)]

pub mod cart;
mod change;
mod customer;
mod event;
mod head;
pub mod invoice;
mod mail;
mod money;
mod place;
mod price;
pub mod report;
mod returns;
mod secret;
mod stock;
mod supply;
mod trade;
mod view;

use lynerrum_catalog::CatalogError;
use lynerrum_db::DbError;
use lynerrum_extensions::{ExtensionError, Refusal};
use lynerrum_identity::IdentityError;
use lynerrum_journal::JournalError;
use lynerrum_kernel::{MoneyError, VariantId};
use lynerrum_payments::PaymentError;
use lynerrum_pricing::{PricingError, Quote};
use lynerrum_stock::StockError;
use lynerrum_storefront::StorefrontError;
use lynerrum_vault::VaultError;

pub use change::{
    Parcel, RefundRequest, cancel, deliver, dispatch, due, expire, note, on_payment,
    payment_received, react, refund,
};
pub use customer::{Bought, adopt, bought, erase, export};
pub use head::{Buyer, OrderState, PaymentState};
pub use place::{NewOrder, Party, Placed, approve, place, reject};
pub use price::{Asked, Priced, Rules, ask, price};
pub use returns::{Decision, decide, find_return, list_returns, request_return};
pub use secret::Secret;
pub use supply::{Supply, SupplyLine, SupplyState, dispatch_supply, supply};
pub use trade::{Brief, Reference, brief, last_ordered, references, token_of};
pub use view::{
    Audience, Event, Filter, Order, OrderLine, Organisation, Owner, Quantity, RefusedRefund,
    Return, ReturnState, Shipment, counts, delivered, details, find, find_by_token, list,
};

/// Sealed columns that hold a buyer's details or words and no secret, with the purpose
/// each is sealed for. A shop that takes its data with it gets these in plain text.
/// The tokens that open an order stay out.
pub const READABLE: [(&str, &str, &str); 4] = [
    ("orders.head", "buyer", head::BUYER),
    ("orders.event", "note", event::NOTE),
    ("orders.return", "reason", event::NOTE),
    ("orders.invoice", "buyer", invoice::BUYER),
];

/// How long a buyer has to pay.
pub const PAY_WITHIN: time::Duration = time::Duration::minutes(30);

#[derive(Debug, thiserror::Error)]
pub enum OrderError {
    /// The input breaks a rule. The text says which, for the caller.
    #[error("{0}")]
    Invalid(&'static str),
    #[error("the cart is empty")]
    EmptyCart,
    /// It costs something else than the buyer saw. Here is what it costs now.
    #[error("the total has changed")]
    PriceChanged(Box<Quote>),
    /// Prices changed after the shop's extensions were asked. Call [`ask`] again.
    #[error("prices changed a moment ago")]
    AskAgain,
    #[error("the quote is not one of this shop's")]
    BadQuote,
    #[error("the shop does not deliver to this pincode")]
    NoDelivery,
    #[error("the shop does not offer this way to pay for this order")]
    NotOffered,
    /// The shop's own rules, from its extensions.
    #[error("the shop's rules refuse this order")]
    Refused(Vec<Refusal>),
    #[error("only {available} are left")]
    OutOfStock { variant: VariantId, available: i64 },
    #[error("the credit limit does not allow this order")]
    CreditExceeded,
    #[error("no such order, shipment or return")]
    NotFound,
    /// The order is in a state that does not allow this. The text says why.
    #[error("{0}")]
    WrongState(&'static str),
    #[error("goods have left, so the order cannot be cancelled")]
    TooLate,
    #[error("the order is not paid yet")]
    NotPaid,
    #[error("the time to return this order is over")]
    ReturnsClosed,
    #[error("no more of this product can be sent or returned")]
    TooMany(VariantId),
    #[error("too many invoices in one year")]
    NumbersUsedUp,
    #[error("stored data does not make sense: {0}")]
    Broken(&'static str),
    #[error(transparent)]
    Pricing(PricingError),
    #[error(transparent)]
    Stock(StockError),
    #[error(transparent)]
    Payment(PaymentError),
    #[error(transparent)]
    Extension(ExtensionError),
    #[error(transparent)]
    Storefront(StorefrontError),
    #[error(transparent)]
    Identity(IdentityError),
    #[error(transparent)]
    Journal(JournalError),
    #[error(transparent)]
    Catalog(CatalogError),
    #[error(transparent)]
    Money(#[from] MoneyError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for OrderError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

/// Database errors keep their kind, so that `Busy` stays something to try again.
macro_rules! from_module {
    ($($error:ident => $variant:ident,)*) => {$(
        impl From<$error> for OrderError {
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
    PricingError => Pricing,
    StockError => Stock,
    PaymentError => Payment,
    ExtensionError => Extension,
    StorefrontError => Storefront,
    IdentityError => Identity,
    JournalError => Journal,
    CatalogError => Catalog,
}
