// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::time::Duration;

use lynerrum_db::{DbError, TenantTx};
use lynerrum_kernel::{HoldId, LocationId, VariantId};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use crate::{Level, Line, MAX_LINES, StockError};

/// Unit rows made at a time.
const BATCH: i64 = 1_000;
/// Quantities above this are taken from the pool as a number, not as unit rows.
const LARGEST_FROM_UNITS: i64 = 100;
/// How often to look for units again before asking the buyer to try later.
const ATTEMPTS: u32 = 3;

/// Adds stock. Returns the new level.
pub async fn receive(tx: &mut TenantTx, line: Line) -> Result<Level, StockError> {
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO stock.pool AS p (tenant_id, variant_id, location_id, received, waiting)
         VALUES ($1, $2, $3, $4, $4)
         ON CONFLICT (tenant_id, variant_id, location_id) DO UPDATE
         SET received = p.received + excluded.received,
             waiting = p.waiting + excluded.waiting",
    )
    .bind(tenant)
    .bind(line.variant.0)
    .bind(line.location.0)
    .bind(i64::from(line.qty.get()))
    .execute(tx.conn())
    .await?;
    level(tx, line.variant, line.location).await
}

/// The stock of one product in one place. All zero if none was ever received.
pub async fn level(
    tx: &mut TenantTx,
    variant: VariantId,
    location: LocationId,
) -> Result<Level, StockError> {
    let tenant = tx.tenant().0;
    let found: Option<(i64, i64, i64)> = sqlx::query_as(
        "SELECT p.received, p.waiting + u.free, p.bulk_held + u.held
         FROM stock.pool AS p
         CROSS JOIN LATERAL (
             SELECT count(*) FILTER (WHERE hold_id IS NULL) AS free, count(hold_id) AS held
             FROM stock.unit
             WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
         ) AS u
         WHERE p.tenant_id = $1 AND p.variant_id = $2 AND p.location_id = $3",
    )
    .bind(tenant)
    .bind(variant.0)
    .bind(location.0)
    .fetch_optional(tx.conn())
    .await?;
    let (received, available, held) = found.unwrap_or_default();
    Ok(Level {
        received,
        available,
        held,
        // Units leave these tables only by being sold.
        sold: received - available - held,
    })
}

/// Sets stock aside for `ttl`. It is all or nothing: on an error, drop the
/// transaction, because earlier lines may already have been taken in it.
pub async fn reserve(
    tx: &mut TenantTx,
    lines: &[Line],
    ttl: Duration,
) -> Result<HoldId, StockError> {
    if lines.is_empty() {
        return Err(StockError::EmptyCart);
    }
    if lines.len() > MAX_LINES {
        return Err(StockError::TooManyLines);
    }
    // One entry per product and place, in the order all buyers lock them.
    let mut wanted: BTreeMap<(VariantId, LocationId), i64> = BTreeMap::new();
    for line in lines {
        *wanted.entry((line.variant, line.location)).or_default() += i64::from(line.qty.get());
    }

    let hold = HoldId::generate();
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO stock.hold (tenant_id, hold_id, expires_at)
         VALUES ($1, $2, clock_timestamp() + make_interval(secs => $3))",
    )
    .bind(tenant)
    .bind(hold.0)
    .bind(ttl.as_secs_f64())
    .execute(tx.conn())
    .await?;

    for ((variant, location), quantity) in wanted {
        let want = Want {
            tenant,
            hold: hold.0,
            variant,
            location,
            quantity,
        };
        want.take(tx.conn()).await?;
    }
    Ok(hold)
}

/// One product in one place, wanted for one hold.
struct Want {
    tenant: Uuid,
    hold: Uuid,
    variant: VariantId,
    location: LocationId,
    quantity: i64,
}

impl Want {
    async fn take(&self, conn: &mut PgConnection) -> Result<(), StockError> {
        let from_units = self.quantity <= LARGEST_FROM_UNITS;
        if from_units && self.take_free_units(conn).await? {
            return Ok(());
        }
        // No luck does not mean "out of stock": units may be locked, or still a
        // number in the pool. Holding the pool row, find out.
        let mut waiting = self.lock_pool(conn).await?;
        if from_units {
            // Whoever held the pool row before may have just added units.
            if self.take_free_units(conn).await? {
                return Ok(());
            }
            if waiting > 0 {
                waiting -= self.add_units(conn, waiting.min(BATCH)).await?;
                if self.take_free_units(conn).await? {
                    return Ok(());
                }
            }
        }
        self.gather(conn, waiting).await
    }

    /// The fast path: any free units nobody has locked. Takes all or none.
    async fn take_free_units(&self, conn: &mut PgConnection) -> Result<bool, StockError> {
        // A failed attempt can leave locks behind: on the units it did find, and on
        // units taken by someone else a moment ago. The savepoint lets go of them,
        // because waiting for the pool row while keeping them would deadlock.
        let mut attempt = conn.begin().await?;
        let taken = self.try_free_units(&mut attempt).await?;
        if taken {
            attempt.commit().await?;
        } else {
            attempt.rollback().await?;
        }
        Ok(taken)
    }

    // The unit numbers are passed on as an array, here and elsewhere, so that each is
    // an index lookup. A join compares every pair, because PostgreSQL expects this
    // table to be almost empty.
    async fn try_free_units(&self, conn: &mut PgConnection) -> Result<bool, StockError> {
        let inserted = sqlx::query(
            "WITH free AS MATERIALIZED (
                 SELECT unit_no FROM stock.unit
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
                   AND hold_id IS NULL
                 LIMIT $4
                 FOR UPDATE SKIP LOCKED
             ), taken AS (
                 UPDATE stock.unit SET hold_id = $5
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
                   AND unit_no = ANY (ARRAY(SELECT unit_no FROM free))
                   AND (SELECT count(*) FROM free) = $4
                 RETURNING 1
             )
             INSERT INTO stock.hold_line
                 (tenant_id, hold_id, variant_id, location_id, quantity, bulk)
             SELECT $1, $5, $2, $3, $4, 0
             WHERE (SELECT count(*) FROM taken) = $4",
        )
        .bind(self.tenant)
        .bind(self.variant.0)
        .bind(self.location.0)
        .bind(self.quantity)
        .bind(self.hold)
        .execute(conn)
        .await?;
        Ok(inserted.rows_affected() == 1)
    }

    /// Returns how many units are still a number.
    async fn lock_pool(&self, conn: &mut PgConnection) -> Result<i64, StockError> {
        sqlx::query_scalar(
            "SELECT waiting FROM stock.pool
             WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
             FOR NO KEY UPDATE",
        )
        .bind(self.tenant)
        .bind(self.variant.0)
        .bind(self.location.0)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| self.out_of_stock())
    }

    /// Turns `count` waiting units into rows. Needs the pool row locked.
    async fn add_units(&self, conn: &mut PgConnection, count: i64) -> Result<i64, StockError> {
        sqlx::query(
            "WITH pool AS (
                 UPDATE stock.pool
                 SET waiting = waiting - $4, next_unit = next_unit + $4
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
                 RETURNING next_unit
             )
             INSERT INTO stock.unit (tenant_id, variant_id, location_id, unit_no)
             SELECT $1, $2, $3, n
             FROM pool, generate_series(pool.next_unit - $4, pool.next_unit - 1) AS n",
        )
        .bind(self.tenant)
        .bind(self.variant.0)
        .bind(self.location.0)
        .bind(count)
        .execute(conn)
        .await?;
        Ok(count)
    }

    /// Takes from the pool's number first and waits for units to make up the rest.
    /// Only this may say "out of stock". Needs the pool row locked.
    async fn gather(&self, conn: &mut PgConnection, waiting: i64) -> Result<(), StockError> {
        let bulk = self.quantity.min(waiting);
        if bulk > 0 {
            sqlx::query(
                "UPDATE stock.pool
                 SET waiting = waiting - $4, bulk_held = bulk_held + $4
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3",
            )
            .bind(self.tenant)
            .bind(self.variant.0)
            .bind(self.location.0)
            .bind(bulk)
            .execute(&mut *conn)
            .await?;
        }
        let units = self.quantity - bulk;
        if units > 0 {
            self.wait_for_units(conn, units).await?;
        }
        sqlx::query(
            "INSERT INTO stock.hold_line
                 (tenant_id, hold_id, variant_id, location_id, quantity, bulk)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(self.tenant)
        .bind(self.hold)
        .bind(self.variant.0)
        .bind(self.location.0)
        .bind(self.quantity)
        .bind(bulk)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Takes units, waiting for locked ones. A statement sees only the units that
    /// were free when it began, so after waiting in vain, look again: others may
    /// have been given back meanwhile.
    async fn wait_for_units(&self, conn: &mut PgConnection, units: i64) -> Result<(), StockError> {
        for _ in 0..ATTEMPTS {
            let mut attempt = conn.begin().await?;
            if self.try_locked_units(&mut attempt, units).await? == units {
                attempt.commit().await?;
                return Ok(());
            }
            attempt.rollback().await?;
            if self.count_free_units(conn, units).await? < units {
                return Err(self.out_of_stock());
            }
        }
        Err(DbError::Busy.into())
    }

    async fn try_locked_units(
        &self,
        conn: &mut PgConnection,
        units: i64,
    ) -> Result<i64, StockError> {
        let taken = sqlx::query(
            "WITH free AS MATERIALIZED (
                 SELECT unit_no FROM stock.unit
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
                   AND hold_id IS NULL
                 ORDER BY unit_no
                 LIMIT $4
                 FOR UPDATE
             )
             UPDATE stock.unit SET hold_id = $5
             WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
               AND unit_no = ANY (ARRAY(SELECT unit_no FROM free))",
        )
        .bind(self.tenant)
        .bind(self.variant.0)
        .bind(self.location.0)
        .bind(units)
        .bind(self.hold)
        .execute(conn)
        .await?;
        Ok(taken.rows_affected().cast_signed())
    }

    /// Counts free units, locked or not, but no further than `enough`.
    async fn count_free_units(
        &self,
        conn: &mut PgConnection,
        enough: i64,
    ) -> Result<i64, StockError> {
        let free = sqlx::query_scalar(
            "SELECT count(*) FROM (
                 SELECT FROM stock.unit
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
                   AND hold_id IS NULL
                 LIMIT $4
             ) AS free",
        )
        .bind(self.tenant)
        .bind(self.variant.0)
        .bind(self.location.0)
        .bind(enough)
        .fetch_one(conn)
        .await?;
        Ok(free)
    }

    fn out_of_stock(&self) -> StockError {
        StockError::OutOfStock {
            variant: self.variant,
            location: self.location,
        }
    }
}
