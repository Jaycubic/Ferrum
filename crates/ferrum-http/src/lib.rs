// SPDX-License-Identifier: AGPL-3.0-only
//! Ferrum's HTTP API.
//!
//! Every request gets an id, which is in the `x-request-id` header, in the log and
//! in every error. Errors are [`Problem`]s: a stable `code`, a sentence for the
//! developer, and never anything about the database.

mod auth;
mod health;
mod openapi;
mod problem;
mod request_id;
mod stock;

use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{delete, get, post};
use ferrum_db::Db;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::timeout::TimeoutLayer;

pub use auth::PERMISSIONS;
use problem::Problem;

const MAX_BODY: usize = 64 * 1024;
/// Longer than any database wait, so it ends only requests whose body never comes.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

pub fn router(db: Db) -> Router {
    Router::new()
        .route("/health/live", get(health::live))
        .route("/health/ready", get(health::ready))
        .route("/openapi.json", get(openapi::document))
        .route("/v1/stock/receipts", post(stock::receive))
        .route("/v1/stock/holds", post(stock::hold))
        .route("/v1/stock/holds/{hold_id}", delete(stock::release))
        .route(
            "/v1/stock/levels/{variant_id}/{location_id}",
            get(stock::level),
        )
        .fallback(async || Problem::not_found())
        .method_not_allowed_fallback(async || Problem::method_not_allowed())
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(CatchPanicLayer::custom(problem::from_panic))
        .layer(middleware::from_fn(request_id::add))
        .with_state(db)
}
