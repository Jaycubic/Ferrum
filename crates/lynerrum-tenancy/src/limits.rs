// SPDX-License-Identifier: AGPL-3.0-only
//! Holds a shop to its plan, and counts what it uses.

use lynerrum_db::{DbError, TenantTx, WorkerDb};

use crate::TenancyError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    Products,
    Staff,
    Orders,
    /// In bytes.
    Storage,
}

impl Resource {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Products => "products",
            Self::Staff => "staff",
            Self::Orders => "orders",
            Self::Storage => "storage",
        }
    }
}

/// Call it in the transaction that adds `more` of something, before adding it. A shop
/// without a limit costs one short read. For products and staff the count is exact;
/// for orders and files it is at most some minutes old, because buyers must not wait
/// for each other.
pub async fn take(tx: &mut TenantTx, what: Resource, more: i64) -> Result<(), TenancyError> {
    let room: bool = sqlx::query_scalar("SELECT tenancy.take($1, $2)")
        .bind(what.as_str())
        .bind(more)
        .fetch_one(tx.conn())
        .await?;
    if room {
        Ok(())
    } else {
        Err(TenancyError::Limit(what.as_str()))
    }
}

/// A part of Lynerrum that a plan can leave out. Reviews and trade cannot be left out yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Module {
    Extensions,
}

impl Module {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Extensions => "extensions",
        }
    }
}

/// Refuses if the shop's plan does not include this. Call it before something new is
/// added or switched on. What runs already goes on after a change of plan, like
/// everything else above a limit: a rule that forbids an order must not vanish.
pub async fn needs(tx: &mut TenantTx, what: Module) -> Result<(), TenancyError> {
    let included: bool = sqlx::query_scalar("SELECT tenancy.has_module($1)")
        .bind(what.as_str())
        .fetch_one(tx.conn())
        .await?;
    if included {
        Ok(())
    } else {
        Err(TenancyError::NotInPlan(what.as_str()))
    }
}

/// Adds requests made with a key, and answers of 500 and above. False once the plan's
/// requests of today are used up.
pub async fn count_requests(
    tx: &mut TenantTx,
    requests: i64,
    errors: i64,
) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar("SELECT tenancy.count_requests($1, $2)")
        .bind(requests)
        .bind(errors)
        .fetch_one(tx.conn())
        .await?)
}

/// What the worker counted for one shop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counted {
    pub products: i64,
    pub staff: i64,
    pub orders_30_days: i64,
    pub storage_bytes: i64,
    pub events: i64,
    pub webhooks: i64,
    pub mails: i64,
}

/// For the worker. Locks the shop's numbers and says whether it is time to count
/// again. Then count and call [`set_usage`] in the same transaction.
pub async fn due(tx: &mut TenantTx) -> Result<bool, DbError> {
    let due: Option<bool> = sqlx::query_scalar("SELECT tenancy.lock_usage()")
        .fetch_one(tx.conn())
        .await?;
    Ok(due.unwrap_or(false))
}

pub async fn set_usage(tx: &mut TenantTx, now: Counted) -> Result<(), DbError> {
    sqlx::query("SELECT tenancy.set_usage($1, $2, $3, $4, $5, $6, $7)")
        .bind(now.products)
        .bind(now.staff)
        .bind(now.orders_30_days)
        .bind(now.storage_bytes)
        .bind(now.events)
        .bind(now.webhooks)
        .bind(now.mails)
        .execute(tx.conn())
        .await?;
    Ok(())
}

/// Notes that a job of the worker failed for this shop. `job` is a fixed name.
pub async fn note_failure(tx: &mut TenantTx, job: &'static str) -> Result<(), DbError> {
    sqlx::query("SELECT tenancy.note_failure($1)")
        .bind(job)
        .execute(tx.conn())
        .await?;
    Ok(())
}

/// Says that the worker lives. The console shows when it last did.
pub async fn beat(
    db: &WorkerDb,
    round_ms: i64,
    jobs_done: i64,
    tenants_failed: i64,
) -> Result<(), DbError> {
    let mut tx = db.platform_tx().await?;
    sqlx::query("SELECT tenancy.beat($1, $2, $3)")
        .bind(round_ms)
        .bind(jobs_done)
        .bind(tenants_failed)
        .execute(tx.conn())
        .await?;
    tx.commit().await
}
