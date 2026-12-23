// SPDX-License-Identifier: AGPL-3.0-only
//! How the installation does. Counts only: nothing here names a person or says what
//! an error was about.

use std::time::Instant;

use lynerrum_db::{DbError, PlatformTx};
use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

const MOST_TENANTS: i64 = 50;

#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct Queues {
    /// Events that no seal covers yet.
    pub events: i64,
    pub webhooks: i64,
    pub mails: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, sqlx::FromRow, ToSchema)]
pub struct Trouble {
    pub tenant_id: Uuid,
    /// Answers of 500 and above, today and yesterday.
    pub errors: i64,
    pub failed_jobs: i64,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Health {
    pub database_ms: u64,
    /// Null if no worker ever ran.
    #[serde(serialize_with = "time::serde::rfc3339::option::serialize")]
    #[schema(value_type = Option<String>, format = DateTime, required)]
    pub worker_seen_at: Option<OffsetDateTime>,
    /// How long the last round over all shops took.
    pub worker_round_ms: Option<i64>,
    /// All queues together, as last counted.
    pub queue_depth: i64,
    pub queues: Queues,
    /// Today and yesterday.
    pub failed_jobs: i64,
    /// Shops with errors, the worst first.
    pub tenants: Vec<Trouble>,
    pub version: &'static str,
}

pub async fn health(tx: &mut PlatformTx) -> Result<Health, DbError> {
    let asked = Instant::now();
    let beat: Option<(OffsetDateTime, i64)> =
        sqlx::query_as("SELECT seen_at, round_ms FROM tenancy.beat")
            .fetch_optional(tx.conn())
            .await?;
    let database_ms = u64::try_from(asked.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (events, webhooks, mails): (i64, i64, i64) = sqlx::query_as(
        "SELECT COALESCE(sum(events), 0)::bigint, COALESCE(sum(webhooks), 0)::bigint,
                COALESCE(sum(mails), 0)::bigint
         FROM tenancy.usage",
    )
    .fetch_one(tx.conn())
    .await?;
    let failed_jobs: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(count), 0)::bigint FROM tenancy.failure
         WHERE job <> 'http' AND day >= current_date - 1",
    )
    .fetch_one(tx.conn())
    .await?;
    let tenants: Vec<Trouble> = sqlx::query_as(
        "SELECT tenant_id, COALESCE(sum(count) FILTER (WHERE job = 'http'), 0)::bigint AS errors,
                COALESCE(sum(count) FILTER (WHERE job <> 'http'), 0)::bigint AS failed_jobs
         FROM tenancy.failure WHERE day >= current_date - 1
         GROUP BY tenant_id ORDER BY sum(count) DESC, tenant_id LIMIT $1",
    )
    .bind(MOST_TENANTS)
    .fetch_all(tx.conn())
    .await?;
    Ok(Health {
        database_ms,
        worker_seen_at: beat.map(|beat| beat.0),
        worker_round_ms: beat.map(|beat| beat.1),
        queue_depth: events.saturating_add(webhooks).saturating_add(mails),
        queues: Queues {
            events,
            webhooks,
            mails,
        },
        failed_jobs,
        tenants,
        version: env!("CARGO_PKG_VERSION"),
    })
}
