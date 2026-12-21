// SPDX-License-Identifier: AGPL-3.0-only

use ferrum_db::TenantTx;
use ferrum_kernel::HoldId;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::StockError;

/// Turns held stock into sold stock. Call it in the transaction that records the
/// paid order. Claiming a claimed hold again changes nothing and succeeds.
pub async fn claim(tx: &mut TenantTx, hold: HoldId) -> Result<(), StockError> {
    match lock(tx, hold).await?.as_str() {
        "held" => {}
        "claimed" => return Ok(()),
        "expired" => return Err(StockError::HoldExpired),
        _ => return Err(StockError::HoldClosed),
    }
    let tenant = tx.tenant().0;
    let claimed = sqlx::query(
        "UPDATE stock.hold SET state = 'claimed'
         WHERE tenant_id = $1 AND hold_id = $2
           AND state = 'held' AND expires_at > clock_timestamp()",
    )
    .bind(tenant)
    .bind(hold.0)
    .execute(tx.conn())
    .await?;
    if claimed.rows_affected() == 0 {
        // Past its time; the worker has yet to return the stock.
        return Err(StockError::HoldExpired);
    }
    lock_stripes(tx, &[hold.0]).await?;
    sqlx::query(
        "UPDATE stock.stripe AS s
         SET held = s.held - l.quantity, sold = s.sold + l.quantity
         FROM stock.hold_line AS l
         WHERE l.tenant_id = $1 AND l.hold_id = $2
           AND s.tenant_id = l.tenant_id AND s.variant_id = l.variant_id
           AND s.location_id = l.location_id AND s.stripe_no = l.stripe_no",
    )
    .bind(tenant)
    .bind(hold.0)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Gives held stock back. Releasing a hold whose stock is already back changes
/// nothing and succeeds.
pub async fn release(tx: &mut TenantTx, hold: HoldId) -> Result<(), StockError> {
    match lock(tx, hold).await?.as_str() {
        "held" => {}
        "claimed" => return Err(StockError::HoldClosed),
        _ => return Ok(()),
    }
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE stock.hold SET state = 'released'
         WHERE tenant_id = $1 AND hold_id = $2 AND state = 'held'",
    )
    .bind(tenant)
    .bind(hold.0)
    .execute(tx.conn())
    .await?;
    give_back(tx, &[hold.0]).await
}

/// Gives back the stock of holds that are past their time, oldest first and at
/// most `limit` of them. Returns how many. Holds in use elsewhere are left for the
/// next call.
pub async fn expire_due(tx: &mut TenantTx, limit: i64) -> Result<u64, StockError> {
    let tenant = tx.tenant().0;
    // now() is the start of this transaction, so it can use the index and never
    // expires a hold early.
    let holds: Vec<Uuid> = sqlx::query_scalar(
        "WITH due AS MATERIALIZED (
             SELECT hold_id FROM stock.hold
             WHERE tenant_id = $1 AND state = 'held' AND expires_at <= now()
             ORDER BY expires_at
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         UPDATE stock.hold AS h SET state = 'expired'
         FROM due
         WHERE h.tenant_id = $1 AND h.hold_id = due.hold_id AND h.state = 'held'
         RETURNING h.hold_id",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    if !holds.is_empty() {
        give_back(tx, &holds).await?;
    }
    Ok(holds.len() as u64)
}

/// When a hold ends, or ended.
pub async fn hold_expiry(tx: &mut TenantTx, hold: HoldId) -> Result<OffsetDateTime, StockError> {
    let tenant = tx.tenant().0;
    sqlx::query_scalar("SELECT expires_at FROM stock.hold WHERE tenant_id = $1 AND hold_id = $2")
        .bind(tenant)
        .bind(hold.0)
        .fetch_optional(tx.conn())
        .await?
        .ok_or(StockError::UnknownHold)
}

/// Locks a hold and returns its state.
async fn lock(tx: &mut TenantTx, hold: HoldId) -> Result<String, StockError> {
    let tenant = tx.tenant().0;
    sqlx::query_scalar(
        "SELECT state FROM stock.hold WHERE tenant_id = $1 AND hold_id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(hold.0)
    .fetch_optional(tx.conn())
    .await?
    .ok_or(StockError::UnknownHold)
}

/// Locks every stripe these holds use, in the one order everybody uses.
async fn lock_stripes(tx: &mut TenantTx, holds: &[Uuid]) -> Result<(), StockError> {
    let tenant = tx.tenant().0;
    sqlx::query(
        "SELECT FROM stock.stripe AS s
         JOIN (
             SELECT DISTINCT variant_id, location_id, stripe_no FROM stock.hold_line
             WHERE tenant_id = $1 AND hold_id = ANY($2)
         ) AS l USING (variant_id, location_id, stripe_no)
         WHERE s.tenant_id = $1
         ORDER BY s.variant_id, s.location_id, s.stripe_no
         FOR UPDATE OF s",
    )
    .bind(tenant)
    .bind(holds)
    .execute(tx.conn())
    .await?;
    Ok(())
}

async fn give_back(tx: &mut TenantTx, holds: &[Uuid]) -> Result<(), StockError> {
    lock_stripes(tx, holds).await?;
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE stock.stripe AS s
         SET held = s.held - l.quantity, available = s.available + l.quantity
         FROM (
             SELECT variant_id, location_id, stripe_no, sum(quantity)::bigint AS quantity
             FROM stock.hold_line
             WHERE tenant_id = $1 AND hold_id = ANY($2)
             GROUP BY variant_id, location_id, stripe_no
         ) AS l
         WHERE s.tenant_id = $1 AND s.variant_id = l.variant_id
           AND s.location_id = l.location_id AND s.stripe_no = l.stripe_no",
    )
    .bind(tenant)
    .bind(holds)
    .execute(tx.conn())
    .await?;
    Ok(())
}
