// SPDX-License-Identifier: AGPL-3.0-only
//! Lynerrum's HTTP API.
//!
//! Every request gets an id, which is in the `x-request-id` header, in the log and
//! in every error. Errors are [`Problem`]s: a stable `code`, a sentence for the
//! developer, and never anything about the database.

mod auth;
mod body;
mod catalog;
mod console;
mod cookie;
mod days;
mod edge;
mod extensions;
mod health;
mod identity;
mod journal;
mod limit;
mod links;
mod openapi;
mod orders;
mod payments;
mod pricing;
mod problem;
mod reports;
mod request_id;
mod reviews;
mod serve;
mod shop;
mod state;
mod stock;
mod storefront;
mod supply;
mod trade;

use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::get;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::timeout::TimeoutLayer;

pub use auth::PERMISSIONS;
pub use console::Console;
pub use edge::{BadNetwork, Network, Peer};
use problem::Problem;
pub use serve::{Connections, serve};
pub use state::{AppState, Settings};
pub use storefront::WebFiles;

/// The cookie of a customer who is signed in over HTTPS, for test data.
pub const CUSTOMER_COOKIE: &str = cookie::CUSTOMER.secure;

const MAX_BODY: usize = 64 * 1024;
/// Longer than any database wait, so it ends only requests whose body never comes.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health/live", get(health::live))
        .route("/health/ready", get(health::ready))
        .route("/openapi.json", get(openapi::document))
        .merge(catalog::routes())
        .merge(console::routes())
        .merge(extensions::routes())
        .merge(identity::routes())
        .merge(journal::routes())
        .merge(orders::routes())
        .merge(payments::routes())
        .merge(pricing::routes())
        .merge(reports::routes())
        .merge(reviews::routes())
        .merge(stock::routes())
        .merge(storefront::routes())
        .merge(supply::routes())
        .merge(trade::routes())
        .fallback(storefront::page)
        .method_not_allowed_fallback(async || Problem::method_not_allowed())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            storefront::embedded,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), edge::guard))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            console::watch,
        ))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(CatchPanicLayer::custom(problem::from_panic))
        .layer(middleware::from_fn_with_state(state.clone(), edge::headers))
        .layer(middleware::from_fn(request_id::add))
        .with_state(state)
}
