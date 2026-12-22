// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use lynerrum_db::{DbError, TenantTx};
use lynerrum_kernel::{HoldId, LocationId, Qty, VariantId};
use lynerrum_stock::{Line, StockError, level, receive, reserve};

const TTL: Duration = Duration::from_secs(600);
const STRIPES: i32 = 8;

/// A way to reserve one unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// One row, updated on a condition.
    Counter,
    /// What `lynerrum-stock` does: one row for each unit about to be sold.
    Units,
    /// The quantity split over [`STRIPES`] rows.
    Stripes,
}

impl Strategy {
    pub const ALL: [Self; 3] = [Self::Counter, Self::Units, Self::Stripes];

    pub fn name(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Units => "units",
            Self::Stripes => "stripes",
        }
    }

    pub async fn stock(
        self,
        tx: &mut TenantTx,
        (variant, location): (VariantId, LocationId),
        qty: Qty,
    ) -> Result<(), StockError> {
        let tenant = tx.tenant().0;
        let query = match self {
            Self::Units => {
                let line = Line {
                    variant,
                    location,
                    qty,
                };
                return receive(tx, line).await.map(|_| ());
            }
            Self::Counter => sqlx::query(
                "INSERT INTO bench.counter (tenant_id, variant_id, location_id, available)
                 VALUES ($1, $2, $3, $4)",
            ),
            Self::Stripes => sqlx::query(
                "INSERT INTO bench.stripe
                     (tenant_id, variant_id, location_id, stripe_no, available)
                 SELECT $1, $2, $3, n, $4 / $5 + (n < $4 % $5)::int
                 FROM generate_series(0, $5 - 1) AS n",
            ),
        };
        let query = query
            .bind(tenant)
            .bind(variant.0)
            .bind(location.0)
            .bind(i64::from(qty.get()));
        let query = if self == Self::Stripes {
            query.bind(STRIPES)
        } else {
            query
        };
        query.execute(tx.conn()).await?;
        Ok(())
    }

    /// Units the database says are held.
    pub async fn held(
        self,
        tx: &mut TenantTx,
        (variant, location): (VariantId, LocationId),
    ) -> Result<i64, StockError> {
        let tenant = tx.tenant().0;
        let sql = match self {
            Self::Units => return Ok(level(tx, variant, location).await?.held),
            Self::Counter => {
                "SELECT coalesce(sum(quantity), 0)::bigint FROM bench.counter_line
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3"
            }
            Self::Stripes => {
                "SELECT coalesce(sum(quantity), 0)::bigint FROM bench.stripe_line
                 WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3"
            }
        };
        Ok(sqlx::query_scalar(sql)
            .bind(tenant)
            .bind(variant.0)
            .bind(location.0)
            .fetch_one(tx.conn())
            .await?)
    }

    /// Reserves one unit. `false` means out of stock.
    pub async fn take(
        self,
        tx: &mut TenantTx,
        (variant, location): (VariantId, LocationId),
    ) -> Result<bool, StockError> {
        match self {
            Self::Units => {
                let Some(qty) = Qty::new(1) else {
                    return Ok(false);
                };
                let line = Line {
                    variant,
                    location,
                    qty,
                };
                match reserve(tx, &[line], TTL).await {
                    Ok(_) => Ok(true),
                    Err(StockError::OutOfStock { .. }) => Ok(false),
                    Err(error) => Err(error),
                }
            }
            Self::Counter => {
                let hold = insert_hold(tx).await?;
                Ok(take_from_counter(tx, hold, variant, location).await?)
            }
            Self::Stripes => {
                let hold = insert_hold(tx).await?;
                if take_from_one_stripe(tx, hold, variant, location).await? {
                    return Ok(true);
                }
                Ok(take_from_all_stripes(tx, hold, variant, location).await?)
            }
        }
    }
}

/// The same hold row `lynerrum_stock::reserve` writes.
async fn insert_hold(tx: &mut TenantTx) -> Result<HoldId, DbError> {
    let hold = HoldId::generate();
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO stock.hold (tenant_id, hold_id, expires_at)
         VALUES ($1, $2, clock_timestamp() + make_interval(secs => $3))",
    )
    .bind(tenant)
    .bind(hold.0)
    .bind(TTL.as_secs_f64())
    .execute(tx.conn())
    .await?;
    Ok(hold)
}

async fn take_from_counter(
    tx: &mut TenantTx,
    hold: HoldId,
    variant: VariantId,
    location: LocationId,
) -> Result<bool, DbError> {
    let tenant = tx.tenant().0;
    let taken = sqlx::query(
        "WITH taken AS (
             UPDATE bench.counter SET available = available - 1, held = held + 1
             WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3 AND available >= 1
             RETURNING 1
         )
         INSERT INTO bench.counter_line (tenant_id, hold_id, variant_id, location_id, quantity)
         SELECT $1, $4, $2, $3, 1 FROM taken",
    )
    .bind(tenant)
    .bind(variant.0)
    .bind(location.0)
    .bind(hold.0)
    .execute(tx.conn())
    .await?;
    Ok(taken.rows_affected() == 1)
}

/// Any stripe that is not locked and not empty.
async fn take_from_one_stripe(
    tx: &mut TenantTx,
    hold: HoldId,
    variant: VariantId,
    location: LocationId,
) -> Result<bool, DbError> {
    let tenant = tx.tenant().0;
    let taken = sqlx::query(
        "WITH free AS MATERIALIZED (
             SELECT stripe_no FROM bench.stripe
             WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3 AND available >= 1
             LIMIT 1
             FOR UPDATE SKIP LOCKED
         ), taken AS (
             UPDATE bench.stripe AS s SET available = s.available - 1, held = s.held + 1
             FROM free
             WHERE s.tenant_id = $1 AND s.variant_id = $2 AND s.location_id = $3
               AND s.stripe_no = free.stripe_no AND s.available >= 1
             RETURNING s.stripe_no
         )
         INSERT INTO bench.stripe_line
             (tenant_id, hold_id, variant_id, location_id, stripe_no, quantity)
         SELECT $1, $4, $2, $3, stripe_no, 1 FROM taken",
    )
    .bind(tenant)
    .bind(variant.0)
    .bind(location.0)
    .bind(hold.0)
    .execute(tx.conn())
    .await?;
    Ok(taken.rows_affected() == 1)
}

/// Waits for every stripe, then takes from the fullest.
async fn take_from_all_stripes(
    tx: &mut TenantTx,
    hold: HoldId,
    variant: VariantId,
    location: LocationId,
) -> Result<bool, DbError> {
    let tenant = tx.tenant().0;
    let stripes: Vec<(i16, i64)> = sqlx::query_as(
        "SELECT stripe_no, available FROM bench.stripe
         WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
         ORDER BY stripe_no
         FOR UPDATE",
    )
    .bind(tenant)
    .bind(variant.0)
    .bind(location.0)
    .fetch_all(tx.conn())
    .await?;
    let fullest = stripes.into_iter().max_by_key(|&(_, available)| available);
    let Some((stripe, 1..)) = fullest else {
        return Ok(false);
    };
    sqlx::query(
        "WITH taken AS (
             UPDATE bench.stripe SET available = available - 1, held = held + 1
             WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3 AND stripe_no = $4
             RETURNING stripe_no
         )
         INSERT INTO bench.stripe_line
             (tenant_id, hold_id, variant_id, location_id, stripe_no, quantity)
         SELECT $1, $5, $2, $3, stripe_no, 1 FROM taken",
    )
    .bind(tenant)
    .bind(variant.0)
    .bind(location.0)
    .bind(stripe)
    .bind(hold.0)
    .execute(tx.conn())
    .await?;
    Ok(true)
}
