// SPDX-License-Identifier: AGPL-3.0-only
//! What operators did. No role can change or delete a line.

use lynerrum_db::{DbError, PlatformTx};
use serde::Serialize;
use serde_json::Value;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::OperatorId;

/// Writes a line in the transaction of the change itself. `detail` may hold ids,
/// numbers and fixed words, never a name or an address.
pub async fn note(
    tx: &mut PlatformTx,
    who: Option<OperatorId>,
    action: &'static str,
    about: Option<Uuid>,
    detail: Value,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO tenancy.trail (operator_id, action, about, detail) VALUES ($1, $2, $3, $4)",
    )
    .bind(who.map(|who| who.0))
    .bind(action)
    .bind(about)
    .bind(detail)
    .execute(tx.conn())
    .await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, sqlx::FromRow, ToSchema)]
pub struct Line {
    pub id: i64,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub at: OffsetDateTime,
    /// Null for the worker and the command line.
    pub operator_id: Option<Uuid>,
    pub action: String,
    pub tenant_id: Option<Uuid>,
    #[schema(value_type = Object)]
    pub detail: Value,
}

/// The newest first.
pub async fn lines(
    tx: &mut PlatformTx,
    about: Option<Uuid>,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<Line>, DbError> {
    Ok(sqlx::query_as(
        "SELECT trail_id AS id, at, operator_id, action, about AS tenant_id, detail
         FROM tenancy.trail
         WHERE ($1::uuid IS NULL OR about = $1) AND ($2::bigint IS NULL OR trail_id < $2)
         ORDER BY trail_id DESC LIMIT $3",
    )
    .bind(about)
    .bind(before)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?)
}
