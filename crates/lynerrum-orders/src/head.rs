// SPDX-License-Identifier: AGPL-3.0-only
//! An order's own row, as the functions that change an order see it.

use lynerrum_db::TenantTx;
use lynerrum_identity::{Address, Email};
use lynerrum_kernel::{Currency, Money};
use lynerrum_payments::Method;
use lynerrum_storefront::Legal;
use lynerrum_vault::TenantVault;
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::OrderError;

pub(crate) const BUYER: &str = "orders.buyer";
const EMAIL: &str = "orders.email";

macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($(#[$inner:meta])* $variant:ident = $text:literal,)* }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$inner])* $variant,)* }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant,)*];

            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text,)* }
            }

            #[must_use]
            pub fn parse(text: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|one| one.as_str() == text)
            }
        }
    };
}
pub(crate) use words;

words! {
    /// See the picture in the crate documentation.
    OrderState {
        AwaitingApproval = "awaiting_approval",
        PaymentPending = "payment_pending",
        /// To be packed: paid, or accepted on credit or for cash on delivery.
        Paid = "paid",
        /// Part or all of it is on the way.
        Fulfilling = "fulfilling",
        /// Everything was delivered.
        Completed = "completed",
        Expired = "expired",
        Cancelled = "cancelled",
        /// All the money went back.
        Refunded = "refunded",
    }
}

words! {
    PaymentState {
        None = "none",
        Pending = "pending",
        Paid = "paid",
        Failed = "failed",
        PartlyRefunded = "partly_refunded",
        Refunded = "refunded",
    }
}

/// Who buys, and where it goes. Kept sealed.
#[derive(Clone, Serialize, Deserialize)]
pub struct Buyer {
    pub email: String,
    pub shipping: Address,
    pub billing: Option<Address>,
    pub gstin: Option<String>,
}

impl Buyer {
    /// Everything in its one form, or the rule it breaks.
    pub(crate) fn checked(self) -> Result<Self, OrderError> {
        let gstin = match self.gstin.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(text) => {
                let text = text.to_ascii_uppercase();
                lynerrum_storefront::check_gstin("gstin", &text)
                    .map_err(|_| OrderError::Invalid("`gstin` is not a GST number"))?;
                Some(text)
            }
        };
        Ok(Self {
            email: Email::parse(&self.email)?.as_str().to_owned(),
            shipping: self.shipping.checked()?,
            billing: self.billing.map(Address::checked).transpose()?,
            gstin,
        })
    }

    pub(crate) fn seal(&self, vault: &TenantVault) -> Result<Vec<u8>, OrderError> {
        let json = serde_json::to_vec(self).map_err(|_| OrderError::Broken("a buyer"))?;
        Ok(vault.seal(BUYER, &json)?)
    }

    pub(crate) fn open(vault: &TenantVault, sealed: &[u8]) -> Result<Self, OrderError> {
        serde_json::from_slice(&vault.open(BUYER, sealed)?)
            .map_err(|_| OrderError::Broken("a buyer"))
    }
}

/// Finds orders by email address without storing one that can be read.
pub(crate) fn email_index(vault: &TenantVault, email: &str) -> Result<Vec<u8>, OrderError> {
    let email = email.trim().to_ascii_lowercase();
    Ok(vault.index(EMAIL, email.as_bytes())?.to_vec())
}

/// Who sells, frozen when the order is placed.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Seller {
    #[serde(flatten)]
    pub legal: Legal,
    /// The first two digits of the GSTIN, or else the state goods leave from.
    pub state_code: String,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Head {
    pub order_id: Uuid,
    pub number: String,
    state: String,
    payment_state: String,
    method: String,
    pub payment_id: Uuid,
    currency: String,
    pub tax_inclusive: bool,
    pub shipping: i64,
    pub shipping_rate_bp: i32,
    pub shipping_tax: i64,
    pub total: i64,
    pub refunded: i64,
    pub promotion_ids: Vec<Uuid>,
    pub organisation_id: Option<Uuid>,
    pub buyer: Option<Vec<u8>>,
    pub place_of_supply: String,
    pub seller: Json<Seller>,
    pub shop_name: String,
    pub shop_url: Option<String>,
    pub return_days: i32,
    pub token_sealed: Vec<u8>,
    pub hold_id: Option<Uuid>,
    pub accepted_at: Option<OffsetDateTime>,
}

impl Head {
    /// Locks an order: its money first, and then its row. See the crate
    /// documentation.
    pub(crate) async fn lock(tx: &mut TenantTx, order: Uuid) -> Result<Self, OrderError> {
        lynerrum_payments::lock_order(tx, order).await?;
        let tenant = tx.tenant().0;
        sqlx::query_as(
            "SELECT order_id, number, state, payment_state, method, payment_id, currency,
                    tax_inclusive, shipping, shipping_rate_bp, shipping_tax, total, refunded,
                    promotion_ids, organisation_id, buyer, place_of_supply, seller, shop_name,
                    shop_url, return_days, token_sealed, hold_id, accepted_at
             FROM orders.head WHERE tenant_id = $1 AND order_id = $2 FOR UPDATE",
        )
        .bind(tenant)
        .bind(order)
        .fetch_optional(tx.conn())
        .await?
        .ok_or(OrderError::NotFound)
    }

    pub(crate) fn state(&self) -> Result<OrderState, OrderError> {
        OrderState::parse(&self.state).ok_or(OrderError::Broken("an order's state"))
    }

    pub(crate) fn payment_state(&self) -> Result<PaymentState, OrderError> {
        PaymentState::parse(&self.payment_state).ok_or(OrderError::Broken("a payment state"))
    }

    pub(crate) fn method(&self) -> Result<Method, OrderError> {
        Method::parse(&self.method).ok_or(OrderError::Broken("a payment method"))
    }

    pub(crate) fn currency(&self) -> Result<Currency, OrderError> {
        Ok(Currency::parse(&self.currency)?)
    }

    pub(crate) fn total(&self) -> Result<Money, OrderError> {
        Ok(Money::new(self.total, self.currency()?))
    }

    pub(crate) fn interstate(&self) -> bool {
        self.seller.state_code != self.place_of_supply
    }

    /// Moves the order on, from exactly the state that was read under the lock.
    pub(crate) async fn go(
        &mut self,
        tx: &mut TenantTx,
        state: OrderState,
        payment: PaymentState,
    ) -> Result<(), OrderError> {
        let tenant = tx.tenant().0;
        let changed = sqlx::query(
            "UPDATE orders.head SET state = $5, payment_state = $6
             WHERE tenant_id = $1 AND order_id = $2 AND state = $3 AND payment_state = $4",
        )
        .bind(tenant)
        .bind(self.order_id)
        .bind(&self.state)
        .bind(&self.payment_state)
        .bind(state.as_str())
        .bind(payment.as_str())
        .execute(tx.conn())
        .await?;
        if changed.rows_affected() != 1 {
            return Err(OrderError::Broken("an order changed under its lock"));
        }
        state.as_str().clone_into(&mut self.state);
        payment.as_str().clone_into(&mut self.payment_state);
        Ok(())
    }
}

/// One product of an order.
#[derive(Clone, sqlx::FromRow)]
pub(crate) struct Line {
    pub line_no: i32,
    pub variant_id: Uuid,
    pub title: String,
    pub hsn: Option<String>,
    pub quantity: i32,
    pub total: i64,
    pub tax_rate_bp: i32,
    pub tax: i64,
    pub dispatched: i32,
    pub returned: i32,
}

/// The lines of an order, which its lock covers.
pub(crate) async fn lines(tx: &mut TenantTx, order: Uuid) -> Result<Vec<Line>, OrderError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT line_no, variant_id, title, hsn, quantity, total, tax_rate_bp, tax, dispatched,
                returned
         FROM orders.line WHERE tenant_id = $1 AND order_id = $2 ORDER BY line_no",
    )
    .bind(tenant)
    .bind(order)
    .fetch_all(tx.conn())
    .await?)
}
