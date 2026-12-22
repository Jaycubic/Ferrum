// SPDX-License-Identifier: AGPL-3.0-only
//! Wholesale organisations, contracts, approvals and credit.

mod buyer;
mod desk;

use axum::Router;
use axum::routing::{get, post, put};
use lynerrum_trade::TradeError;
use utoipa::OpenApi;

use crate::problem::Problem;
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(
    desk::list,
    desk::create,
    desk::one,
    desk::update,
    desk::members,
    desk::add_member,
    desk::remove_member,
    desk::payments,
    desk::receive,
    desk::reverse,
    buyer::apply,
    buyer::me,
    buyer::catalog,
    buyer::lines,
    buyer::quote,
    buyer::orders,
    buyer::place,
    buyer::order,
    buyer::repeat,
    buyer::pay,
    buyer::approvals,
    buyer::decide,
    buyer::statement,
    buyer::members,
    buyer::add_member,
    buyer::change_member,
    buyer::remove_member,
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/organisations", get(desk::list).post(desk::create))
        .route("/v1/organisations/{id}", get(desk::one).put(desk::update))
        .route(
            "/v1/organisations/{id}/members",
            get(desk::members).post(desk::add_member),
        )
        .route(
            "/v1/organisations/{id}/members/{member_id}",
            axum::routing::delete(desk::remove_member),
        )
        .route(
            "/v1/organisations/{id}/payments",
            get(desk::payments).post(desk::receive),
        )
        .route(
            "/v1/organisations/{id}/payments/{payment_id}/reverse",
            post(desk::reverse),
        )
        .route("/trade/apply", post(buyer::apply))
        .route("/trade/me", get(buyer::me))
        .route("/trade/catalog", get(buyer::catalog))
        .route("/trade/lines", post(buyer::lines))
        .route("/trade/quote", post(buyer::quote))
        .route("/trade/orders", get(buyer::orders).post(buyer::place))
        .route("/trade/orders/{id}", get(buyer::order))
        .route("/trade/orders/{id}/repeat", post(buyer::repeat))
        .route("/trade/orders/{id}/pay", post(buyer::pay))
        .route("/trade/approvals", get(buyer::approvals))
        .route("/trade/approvals/{order_id}", post(buyer::decide))
        .route("/trade/statement", get(buyer::statement))
        .route(
            "/trade/members",
            get(buyer::members).post(buyer::add_member),
        )
        .route(
            "/trade/members/{id}",
            put(buyer::change_member).delete(buyer::remove_member),
        )
}

impl From<TradeError> for Problem {
    fn from(error: TradeError) -> Self {
        let text = format!("This cannot be done: {error}.");
        match error {
            TradeError::Invalid(rule) => Self::invalid_body(rule),
            TradeError::NoOrganisation => Self::not_allowed(
                "no_organisation",
                "This account does not belong to a trade organisation.",
            ),
            TradeError::AddressNotProven => Self::not_allowed(
                "address_not_proven",
                "Sign in with a code mailed to your address first, and then ask again.",
            ),
            TradeError::NotActive => Self::not_allowed(
                "organisation_not_active",
                "The shop has not opened this trade account, or has suspended it.",
            ),
            TradeError::NotABuyer => Self::not_allowed("not_a_buyer", text),
            TradeError::Role(_) => Self::not_allowed("role", text),
            TradeError::OwnOrder => Self::not_allowed("own_order", text),
            TradeError::OverLimit => Self::not_allowed("over_limit", text),
            TradeError::LastAdmin => Self::conflict(
                "last_admin",
                "Nobody else could manage the members any more. Make somebody else an admin first.",
            ),
            TradeError::AlreadyMember => Self::conflict("already_member", text),
            TradeError::CannotAdd => Self::conflict("cannot_add", text),
            TradeError::TooManyMembers => Self::conflict("too_many_members", text),
            TradeError::BelowMinimum(_) => Self::refused("below_minimum", text),
            TradeError::ReferenceUsed => Self::conflict("reference_used", text),
            TradeError::PaidAnOrder => Self::conflict("order_payment", text),
            TradeError::Reversed => Self::conflict("already_reversed", text),
            TradeError::MoneyOwed => Self::conflict("money_owed", text),
            TradeError::NotFound => Self::not_found(),
            TradeError::Order(error) => error.into(),
            TradeError::Payment(error) => error.into(),
            TradeError::Pricing(error) => error.into(),
            TradeError::Catalog(error) => error.into(),
            TradeError::Stock(error) => error.into(),
            TradeError::Storefront(error) => error.into(),
            TradeError::Identity(error) => error.into(),
            TradeError::Journal(error) => error.into(),
            TradeError::Db(error) => error.into(),
            TradeError::Broken(_) | TradeError::Money(_) | TradeError::Vault(_) => {
                Self::internal(&error)
            }
        }
    }
}
