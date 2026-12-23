// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use lynerrum_db::Db;

use crate::problem::Problem;

/// Load balancers rarely wait longer than this.
const PATIENCE: Duration = Duration::from_secs(2);

/// The process runs. It says nothing about the database, because restarting Lynerrum
/// does not repair one.
#[utoipa::path(get, path = "/health/live", tag = "health",
    responses((status = 200, description = "Lynerrum runs")))]
pub async fn live() -> StatusCode {
    StatusCode::OK
}

/// Lynerrum can do its work: the database answers and has every table it needs.
#[utoipa::path(get, path = "/health/ready", tag = "health", responses(
    (status = 200, description = "The database answers and is up to date"),
    (status = 503, description = "It does not", body = Problem, content_type = "application/problem+json"),
))]
pub async fn ready(State(db): State<Db>) -> Result<StatusCode, Problem> {
    match tokio::time::timeout(PATIENCE, db.ready()).await {
        Ok(Ok(())) => Ok(StatusCode::OK),
        Ok(Err(error)) => {
            tracing::warn!(%error, "not ready");
            Err(Problem::not_ready())
        }
        Err(_) => {
            tracing::warn!("not ready: the database is slow to answer");
            Err(Problem::not_ready())
        }
    }
}
