// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use lynerrum_kernel::HoldId;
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
    settle(tx, &[hold.0], Outcome::Sold).await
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
    settle(tx, &[hold.0], Outcome::Returned).await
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
        settle(tx, &holds, Outcome::Returned).await?;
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Sold,
    Returned,
}

/// Ends what these holds keep, one product and place at a time, in the lock order
/// everybody uses. The holds must be locked and no longer `held`.
async fn settle(tx: &mut TenantTx, holds: &[Uuid], outcome: Outcome) -> Result<(), StockError> {
    let tenant = tx.tenant().0;
    let lines: Vec<(Uuid, Uuid, i64)> = sqlx::query_as(
        "SELECT variant_id, location_id, sum(bulk)::bigint FROM stock.hold_line
         WHERE tenant_id = $1 AND hold_id = ANY($2)
         GROUP BY variant_id, location_id
         ORDER BY variant_id, location_id",
    )
    .bind(tenant)
    .bind(holds)
    .fetch_all(tx.conn())
    .await?;

    for (variant, location, bulk) in lines {
        if bulk > 0 {
            let returned = if outcome == Outcome::Returned {
                bulk
            } else {
                0
            };
            sqlx::query(
                "UPDATE stock.pool
                 SET bulk_held = bulk_held - $4, waiting = waiting + $5
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3",
            )
            .bind(tenant)
            .bind(variant)
            .bind(location)
            .bind(bulk)
            .bind(returned)
            .execute(tx.conn())
            .await?;
        }
        let end_units = match outcome {
            Outcome::Sold => {
                "WITH mine AS MATERIALIZED (
                     SELECT unit_no FROM stock.unit
                     WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
                       AND hold_id = ANY($4)
                     ORDER BY unit_no
                     FOR UPDATE
                 )
                 DELETE FROM stock.unit
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
                   AND unit_no = ANY (ARRAY(SELECT unit_no FROM mine))"
            }
            Outcome::Returned => {
                "WITH mine AS MATERIALIZED (
                     SELECT unit_no FROM stock.unit
                     WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
                       AND hold_id = ANY($4)
                     ORDER BY unit_no
                     FOR UPDATE
                 )
                 UPDATE stock.unit SET hold_id = NULL
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
                   AND unit_no = ANY (ARRAY(SELECT unit_no FROM mine))"
            }
        };
        sqlx::query(end_units)
            .bind(tenant)
            .bind(variant)
            .bind(location)
            .bind(holds)
            .execute(tx.conn())
            .await?;
    }
    Ok(())
}
