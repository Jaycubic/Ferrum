// SPDX-License-Identifier: AGPL-3.0-only
//! Counts what shops use, makes their exports, and deletes those that are closed.

use std::time::Duration;

use lynerrum_db::{DbError, TenantScope};
use lynerrum_tenancy::limits::{self, Counted};
use lynerrum_tenancy::{erase, export};

use super::{JobError, Tools};

/// Returns how many things it did.
pub async fn run(tools: &Tools, scope: &TenantScope) -> Result<u64, JobError> {
    if let Some(rows) = erase::run(&tools.db, scope).await? {
        return Ok(rows);
    }
    count(tools, scope).await?;
    let exported = export::run(&tools.db, &tools.vault, scope).await?;
    Ok(u64::from(exported))
}

/// Counts again if the last count is some minutes old.
async fn count(tools: &Tools, scope: &TenantScope) -> Result<(), JobError> {
    let mut tx = tools.db.tenant_tx(scope, "tenancy.usage").await?;
    // This locks the numbers. A product that is being added waits for the count, or
    // the count waits for it.
    if !limits::due(&mut tx).await? {
        return Ok(());
    }
    let (products, storage_bytes) = lynerrum_catalog::usage(&mut tx).await?;
    let (orders_30_days, events, webhooks) = lynerrum_journal::usage(&mut tx).await?;
    let now = Counted {
        products,
        staff: lynerrum_identity::staff::count(&mut tx).await?,
        orders_30_days,
        storage_bytes,
        events,
        webhooks,
        mails: lynerrum_identity::mail::waiting(&mut tx).await?,
    };
    limits::set_usage(&mut tx, now).await?;
    tx.commit().await?;
    Ok(())
}

/// Counts a failure for the console. If that fails too, the log is all there is.
pub async fn note_failure(tools: &Tools, scope: &TenantScope, job: &'static str) {
    let noted = async {
        let mut tx = tools.db.tenant_tx(scope, "tenancy.note_failure").await?;
        limits::note_failure(&mut tx, job).await?;
        tx.commit().await
    };
    if let Err(error) = noted.await {
        tracing::warn!(%error, "a failure could not be counted");
    }
}

/// Tells the console that the worker finished a round.
pub async fn beat(tools: &Tools, took: Duration, done: u64, failed: u64) -> Result<(), DbError> {
    let number = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    let took = i64::try_from(took.as_millis()).unwrap_or(i64::MAX);
    limits::beat(&tools.db, took, number(done), number(failed)).await
}
