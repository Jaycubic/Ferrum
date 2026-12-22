// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Instant;

use axum::extract::{MatchedPath, Request};
use axum::http::HeaderValue;
use axum::http::header::{CACHE_CONTROL, X_CONTENT_TYPE_OPTIONS};
use axum::middleware::Next;
use axum::response::Response;
use tracing::Instrument as _;
use uuid::Uuid;

use crate::problem::Problem;

/// Names the request, logs its outcome, and finishes its response. The id is
/// always new: one from the caller could make two requests look like one.
pub async fn add(request: Request, next: Next) -> Response {
    let id = Uuid::now_v7();
    // The route, not the path, so that the log has no ids from callers.
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("none", MatchedPath::as_str);
    let span = tracing::info_span!("request", %id, method = %request.method(), route);
    let began = Instant::now();

    let response = next.run(request).instrument(span.clone()).await;
    let mut response = Problem::finish(response, id);
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&id.to_string()) {
        headers.insert("x-request-id", value);
    }
    // Public pictures and files say themselves how long they may be kept.
    headers
        .entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    span.in_scope(|| {
        tracing::info!(
            status = response.status().as_u16(),
            ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            "request handled"
        );
    });
    response
}
