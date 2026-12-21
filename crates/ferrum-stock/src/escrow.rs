// SPDX-License-Identifier: AGPL-3.0-only

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

use ferrum_db::TenantTx;
use ferrum_kernel::{HoldId, LocationId, VariantId};

use crate::{Level, Line, MAX_LINES, STRIPES, StockError};

/// Adds stock, spread evenly over the stripes. Returns the new level.
pub async fn receive(tx: &mut TenantTx, line: Line) -> Result<Level, StockError> {
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO stock.stripe AS s
             (tenant_id, variant_id, location_id, stripe_no, received, available)
         SELECT $1, $2, $3, n, share, share
         FROM generate_series(0, $5::int - 1) AS n
         CROSS JOIN LATERAL (
             SELECT $4::bigint / $5::int + (n < $4::bigint % $5::int)::int
         ) AS x (share)
         ORDER BY n
         ON CONFLICT (tenant_id, variant_id, location_id, stripe_no) DO UPDATE
         SET received = s.received + excluded.received,
             available = s.available + excluded.available",
    )
    .bind(tenant)
    .bind(line.variant.0)
    .bind(line.location.0)
    .bind(i64::from(line.qty.get()))
    .bind(i32::from(STRIPES))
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
    let (received, available, held, sold) = sqlx::query_as(
        "SELECT coalesce(sum(received), 0)::bigint, coalesce(sum(available), 0)::bigint,
                coalesce(sum(held), 0)::bigint, coalesce(sum(sold), 0)::bigint
         FROM stock.stripe
         WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3",
    )
    .bind(tenant)
    .bind(variant.0)
    .bind(location.0)
    .fetch_one(tx.conn())
    .await?;
    Ok(Level {
        received,
        available,
        held,
        sold,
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
        if !take_from_one(tx, hold, variant, location, quantity).await? {
            take_from_all(tx, hold, variant, location, quantity).await?;
        }
    }
    Ok(hold)
}

/// The fast path: any one stripe that is free and holds enough.
///
/// `false` does not mean "out of stock". Stripes may be locked, or may have
/// changed while they were read.
async fn take_from_one(
    tx: &mut TenantTx,
    hold: HoldId,
    variant: VariantId,
    location: LocationId,
    quantity: i64,
) -> Result<bool, StockError> {
    let tenant = tx.tenant().0;
    let inserted = sqlx::query(
        "WITH free AS MATERIALIZED (
             SELECT stripe_no FROM stock.stripe
             WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3 AND available >= $4
             LIMIT 1
             FOR UPDATE SKIP LOCKED
         ), taken AS (
             UPDATE stock.stripe AS s
             SET available = s.available - $4, held = s.held + $4
             FROM free
             WHERE s.tenant_id = $1 AND s.variant_id = $2 AND s.location_id = $3
               AND s.stripe_no = free.stripe_no AND s.available >= $4
             RETURNING s.stripe_no
         )
         INSERT INTO stock.hold_line
             (tenant_id, hold_id, variant_id, location_id, stripe_no, quantity)
         SELECT $1, $5, $2, $3, stripe_no, $4 FROM taken",
    )
    .bind(tenant)
    .bind(variant.0)
    .bind(location.0)
    .bind(quantity)
    .bind(hold.0)
    .execute(tx.conn())
    .await?;
    Ok(inserted.rows_affected() == 1)
}

/// The slow path: wait for every stripe, then gather what is needed. Only this
/// path may say "out of stock".
async fn take_from_all(
    tx: &mut TenantTx,
    hold: HoldId,
    variant: VariantId,
    location: LocationId,
    quantity: i64,
) -> Result<(), StockError> {
    let tenant = tx.tenant().0;
    let mut stripes: Vec<(i16, i64)> = sqlx::query_as(
        "SELECT stripe_no, available FROM stock.stripe
         WHERE tenant_id = $1 AND variant_id = $2 AND location_id = $3
         ORDER BY stripe_no
         FOR UPDATE",
    )
    .bind(tenant)
    .bind(variant.0)
    .bind(location.0)
    .fetch_all(tx.conn())
    .await?;

    // Fullest first, so the hold uses as few stripes as possible.
    stripes.sort_by_key(|&(stripe, available)| (Reverse(available), stripe));
    let mut missing = quantity;
    let (mut numbers, mut amounts) = (Vec::new(), Vec::new());
    for (stripe, available) in stripes {
        let amount = available.min(missing);
        if amount == 0 {
            break;
        }
        numbers.push(stripe);
        amounts.push(amount);
        missing -= amount;
    }
    if missing > 0 {
        return Err(StockError::OutOfStock { variant, location });
    }

    sqlx::query(
        "WITH taken AS (
             UPDATE stock.stripe AS s
             SET available = s.available - t.amount, held = s.held + t.amount
             FROM unnest($4::smallint[], $5::bigint[]) AS t (stripe_no, amount)
             WHERE s.tenant_id = $1 AND s.variant_id = $2 AND s.location_id = $3
               AND s.stripe_no = t.stripe_no
             RETURNING s.stripe_no, t.amount
         )
         INSERT INTO stock.hold_line
             (tenant_id, hold_id, variant_id, location_id, stripe_no, quantity)
         SELECT $1, $6, $2, $3, stripe_no, amount FROM taken",
    )
    .bind(tenant)
    .bind(variant.0)
    .bind(location.0)
    .bind(&numbers)
    .bind(&amounts)
    .bind(hold.0)
    .execute(tx.conn())
    .await?;
    Ok(())
}
