// SPDX-License-Identifier: AGPL-3.0-only
//! Deletes a closed shop, completely.
//!
//! The database finds the tables itself, so a module that is added later is covered
//! without a change here. It also decides whether the time has come: the worker's role
//! cannot delete a shop that is open, or one day early.
//!
//! Invoices and the ledger are the exception: tax law wants them for years. They move to
//! a table that only the owner's role can read, with the buyer's details still sealed,
//! and go when their time is over.

use lynerrum_db::{DbError, PlatformTx, TenantScope, TenantTx, WorkerDb};
use lynerrum_kernel::TenantId;
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{TenancyError, export, trail};

/// Rows in one transaction, so that nobody waits long for a table.
const BATCH: i32 = 1_000;

/// True if this shop is to be deleted now. After that nobody can call it back.
async fn begin(tx: &mut TenantTx) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar("SELECT tenancy.begin_erase()")
        .fetch_one(tx.conn())
        .await?)
}

/// Deletes the shop if its time has come, and returns the number of rows. If this is
/// interrupted, the next call goes on.
pub async fn run(db: &WorkerDb, scope: &TenantScope) -> Result<Option<u64>, DbError> {
    let mut tx = db.tenant_tx(scope, "tenancy.begin_erase").await?;
    let due = begin(&mut tx).await?;
    if !due {
        return Ok(None);
    }
    let tables: Vec<String> = sqlx::query_scalar("SELECT tenancy.tenant_tables()")
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    let mut gone = 0;
    // Twice, for rows that something wrote while the first pass was under way.
    for table in tables.iter().chain(&tables) {
        loop {
            let mut tx = db.tenant_tx(scope, "tenancy.erase").await?;
            let count: i64 = sqlx::query_scalar("SELECT tenancy.erase_from($1, $2)")
                .bind(table)
                .bind(BATCH)
                .fetch_one(tx.conn())
                .await?;
            tx.commit().await?;
            gone += count.unsigned_abs();
            if count == 0 {
                break;
            }
        }
    }
    let mut tx = db.tenant_tx(scope, "tenancy.end_erase").await?;
    sqlx::query("SELECT tenancy.end_erase()")
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    tracing::info!(tenant = %scope.tenant(), rows = gone, "a closed shop was deleted");
    Ok(Some(gone))
}

/// One record of a deleted shop that the law still wants.
#[derive(Clone, Debug)]
pub struct Kept {
    /// Pass the last one as `after` to read on.
    pub id: i64,
    /// `{"table": "...", "row": {...}, "keep_until": "..."}`
    pub line: Value,
}

/// Notes in the trail that somebody reads the records of a deleted shop. Call it, and
/// commit, before [`kept`].
pub async fn note_reading(tx: &mut PlatformTx, shop: Uuid) -> Result<(), TenancyError> {
    trail::note(tx, None, "tenant.records_read", Some(shop), json!({})).await?;
    Ok(())
}

/// Records of a deleted shop, in the order in which they were kept. Only the owner's
/// connection can read them.
pub async fn kept(
    tx: &mut PlatformTx,
    vault: &Vault,
    shop: Uuid,
    after: i64,
    limit: i64,
) -> Result<Vec<Kept>, TenancyError> {
    let rows: Vec<(i64, String, Value, String)> = sqlx::query_as(
        "SELECT record_id, relation, content, keep_until::text FROM tenancy.kept_record
         WHERE about = $1 AND record_id > $2 ORDER BY record_id LIMIT $3",
    )
    .bind(shop)
    .bind(after)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let keys = vault.tenant(TenantId(shop));
    rows.into_iter()
        .map(|(id, table, row, until)| {
            let row = export::readable(&keys, &table, row)?;
            let line = json!({ "table": table, "row": row, "keep_until": until });
            Ok(Kept { id, line })
        })
        .collect()
}
