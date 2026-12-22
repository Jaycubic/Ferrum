// SPDX-License-Identifier: AGPL-3.0-only
//! Reacts to what happened to payments, ends orders that nobody paid, and throws old
//! carts away.

use lynerrum_db::TenantScope;

use super::{JobError, Tools};

/// How many in one round for a tenant, each in a transaction of its own.
const BATCH: i64 = 50;
const PURGE: i64 = 500;

/// Returns how many things it did.
pub async fn run(tools: &Tools, scope: &TenantScope) -> Result<u64, JobError> {
    let mut done = 0;

    // Money first: an order whose payment has come must not be ended.
    let mut tx = tools.db.tenant_tx(scope, "orders.pending").await?;
    let outcomes = lynerrum_payments::pending(&mut tx, BATCH).await?;
    drop(tx);
    for outcome in outcomes {
        let mut tx = tools.db.tenant_tx(scope, "orders.react").await?;
        lynerrum_orders::react(&mut tx, &tools.vault, std::slice::from_ref(&outcome)).await?;
        tx.commit().await?;
        done += 1;
    }

    let mut tx = tools.db.tenant_tx(scope, "orders.due").await?;
    let due = lynerrum_orders::due(&mut tx, BATCH).await?;
    drop(tx);
    for order in due {
        let mut tx = tools.db.tenant_tx(scope, "orders.expire").await?;
        let ended = lynerrum_orders::expire(&mut tx, &tools.vault, order).await?;
        tx.commit().await?;
        done += u64::from(ended);
    }

    let mut tx = tools.db.tenant_tx(scope, "orders.purge_carts").await?;
    done += lynerrum_orders::cart::purge(&mut tx, PURGE).await?;
    tx.commit().await?;
    Ok(done)
}
