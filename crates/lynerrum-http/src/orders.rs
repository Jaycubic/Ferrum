// SPDX-License-Identifier: AGPL-3.0-only
//! Carts, checkout, orders and returns.

mod buyer;
mod cart;
mod checkout;
mod desk;

use std::time::Duration;

use axum::Router;
use axum::routing::{get, post, put};
use lynerrum_db::TenantTx;
use lynerrum_extensions::ExtensionError;
use lynerrum_orders::{Audience, Order, OrderError, Rules};
use lynerrum_vault::Vault;
use utoipa::OpenApi;
use uuid::Uuid;

use crate::problem::Problem;
use crate::state::AppState;

pub(crate) use buyer::{PageQuery, orders as page_of};
pub(crate) use cart::shop_url;
pub(crate) use checkout::{CheckoutResult, NextStep, pay};

#[derive(OpenApi)]
#[openapi(paths(
    cart::read,
    cart::set_line,
    cart::set_coupon,
    cart::set_pincode,
    checkout::checkout,
    buyer::order,
    buyer::cancel,
    buyer::request_return,
    buyer::invoice,
    buyer::credit_notes,
    buyer::mine,
    desk::list,
    desk::counts,
    desk::order,
    desk::dispatch,
    desk::deliver,
    desk::cancel,
    desk::refund,
    desk::payment_received,
    desk::note,
    desk::request_return,
    desk::returns,
    desk::decide,
    desk::invoice,
    desk::credit_notes,
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/shop/cart", get(cart::read))
        .route("/shop/cart/lines/{variant_id}", put(cart::set_line))
        .route("/shop/cart/coupon", put(cart::set_coupon))
        .route("/shop/cart/pincode", put(cart::set_pincode))
        .route("/shop/checkout", post(checkout::checkout))
        .route("/shop/orders/{number}", get(buyer::order))
        .route("/shop/orders/{number}/cancel", post(buyer::cancel))
        .route("/shop/orders/{number}/returns", post(buyer::request_return))
        .route("/shop/orders/{number}/invoice", get(buyer::invoice))
        .route(
            "/shop/orders/{number}/credit-notes",
            get(buyer::credit_notes),
        )
        .route("/shop/me/orders", get(buyer::mine))
        .route("/v1/orders", get(desk::list))
        .route("/v1/orders/counts", get(desk::counts))
        .route("/v1/orders/{id}", get(desk::order))
        .route("/v1/orders/{id}/shipments", post(desk::dispatch))
        .route("/v1/orders/{id}/deliver", post(desk::deliver))
        .route("/v1/orders/{id}/cancel", post(desk::cancel))
        .route("/v1/orders/{id}/refunds", post(desk::refund))
        .route(
            "/v1/orders/{id}/payment-received",
            post(desk::payment_received),
        )
        .route("/v1/orders/{id}/notes", post(desk::note))
        .route("/v1/orders/{id}/returns", post(desk::request_return))
        .route("/v1/orders/{id}/invoice", get(desk::invoice))
        .route("/v1/orders/{id}/credit-notes", get(desk::credit_notes))
        .route("/v1/returns", get(desk::returns))
        .route("/v1/returns/{id}", put(desk::decide))
}

impl From<OrderError> for Problem {
    fn from(error: OrderError) -> Self {
        let text = format!("This cannot be done: {error}.");
        match error {
            OrderError::Invalid(_) => Self::invalid_body(error),
            OrderError::EmptyCart => Self::conflict("cart_empty", "There is nothing in the cart."),
            OrderError::PriceChanged(quote) => Self::price_changed(*quote),
            OrderError::AskAgain => Self::busy(),
            OrderError::BadQuote => Self::refused("bad_quote", text),
            OrderError::NoDelivery => Self::refused(
                "not_deliverable",
                "The shop does not deliver to this pincode.",
            ),
            OrderError::NotOffered => Self::refused("payment_method_not_offered", text),
            OrderError::Refused(refusals) => {
                let words: Vec<&str> = refusals.iter().map(|one| one.message.as_str()).collect();
                let problem = Self::conflict("refused_by_shop", words.join(" "));
                match refusals.iter().find_map(|one| one.variant) {
                    Some(variant) => problem.about(variant),
                    None => problem,
                }
            }
            OrderError::OutOfStock { variant, available } => Self::conflict(
                "out_of_stock",
                format!("There is not enough of this product: {available} left. Nothing was held."),
            )
            .about(variant),
            OrderError::CreditExceeded => Self::conflict("credit_exceeded", text),
            OrderError::NotFound => Self::not_found(),
            OrderError::WrongState(_) => Self::conflict("order_state", text),
            OrderError::TooLate => Self::conflict("too_late", text),
            OrderError::NotPaid => Self::conflict("not_paid", text),
            OrderError::ReturnsClosed => Self::conflict("returns_closed", text),
            OrderError::TooMany(variant) => Self::conflict("too_many_units", text).about(variant),
            OrderError::Identity(error) => error.into(),
            OrderError::Pricing(error) => error.into(),
            OrderError::Stock(error) => error.into(),
            OrderError::Payment(error) => error.into(),
            OrderError::Extension(error) => error.into(),
            OrderError::Storefront(error) => error.into(),
            OrderError::Journal(error) => error.into(),
            OrderError::Catalog(error) => error.into(),
            OrderError::Db(error) => error.into(),
            OrderError::NumbersUsedUp
            | OrderError::Broken(_)
            | OrderError::Money(_)
            | OrderError::Vault(_) => Self::internal(&error),
        }
    }
}

/// How often a buyer looks whether it is their turn, and how long they wait between.
type Patience = (u32, Duration);
/// An order needs the rules.
pub(crate) const ORDERING: Patience = (20, Duration::from_millis(50));
/// A cart can be shown without them.
const LOOKING: Patience = (3, Duration::from_millis(25));

/// Lets the shop's extensions answer what waits in `rules`; false if nothing did. A shop
/// runs one hook at a time, so other buyers of the same shop may be first. Hold no
/// transaction: a shop with slow extensions would soon have every connection.
pub(crate) async fn consult(
    rules: &mut Rules,
    (mut times, pause): Patience,
) -> Result<bool, OrderError> {
    loop {
        match rules.run().await {
            Err(OrderError::Extension(ExtensionError::Busy)) if times > 0 => {
                times -= 1;
                tokio::time::sleep(pause).await;
            }
            done => return done,
        }
    }
}

pub(crate) async fn one(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    audience: Audience,
) -> Result<Order, Problem> {
    lynerrum_orders::details(tx, vault, &[order], audience)
        .await?
        .pop()
        .ok_or_else(Problem::not_found)
}

/// What a request asks for, with the path in front, so that a key used for one order
/// cannot answer for another.
fn asked(path: &str, body: &[u8]) -> Vec<u8> {
    let mut asked = path.as_bytes().to_vec();
    asked.push(0);
    asked.extend_from_slice(body);
    asked
}
