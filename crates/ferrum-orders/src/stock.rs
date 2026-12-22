// SPDX-License-Identifier: AGPL-3.0-only
//! Which units an order gets, and how they come back.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ferrum_db::TenantTx;
use ferrum_kernel::{HoldId, LocationId, Qty, VariantId};
use ferrum_stock::{Line, StockError, levels, locations};
use uuid::Uuid;

use crate::OrderError;

/// Longer than a buyer has to pay, so that money which comes at the last second still
/// finds its goods.
pub(crate) const HOLD: Duration = Duration::from_secs(40 * 60);
/// Between looking and taking, somebody else can empty a place while another still
/// has units. So look again, a few times.
const TRIES: usize = 3;

/// Sets units aside, from as few places as possible, and writes down where they come
/// from. On an error nothing has changed.
pub(crate) async fn hold(
    tx: &mut TenantTx,
    order: Uuid,
    wanted: &[(VariantId, u32)],
) -> Result<HoldId, OrderError> {
    let mut last = None;
    for _ in 0..TRIES {
        let lines = choose(tx, wanted).await?;
        sqlx::query("SAVEPOINT units").execute(tx.conn()).await?;
        match ferrum_stock::reserve(tx, &lines, HOLD).await {
            Ok(hold) => {
                sqlx::query("RELEASE SAVEPOINT units")
                    .execute(tx.conn())
                    .await?;
                remember(tx, order, &lines).await?;
                return Ok(hold);
            }
            Err(StockError::OutOfStock { variant, .. }) => {
                sqlx::query("ROLLBACK TO SAVEPOINT units")
                    .execute(tx.conn())
                    .await?;
                last = Some(variant);
            }
            Err(error) => return Err(error.into()),
        }
    }
    let variant = last.ok_or(OrderError::EmptyCart)?;
    let left = ferrum_stock::available(tx, &[variant]).await?;
    Err(OrderError::OutOfStock {
        variant,
        available: left.get(&variant).copied().unwrap_or(0),
    })
}

async fn choose(tx: &mut TenantTx, wanted: &[(VariantId, u32)]) -> Result<Vec<Line>, OrderError> {
    let closed: BTreeSet<LocationId> = locations(tx)
        .await?
        .into_iter()
        .filter(|location| !location.active)
        .map(|location| location.id)
        .collect();
    let ids: Vec<VariantId> = wanted.iter().map(|(variant, _)| *variant).collect();
    let mut places: BTreeMap<VariantId, Vec<(LocationId, i64)>> = BTreeMap::new();
    for place in levels(tx, &ids).await? {
        if place.level.available > 0 && !closed.contains(&place.location) {
            let known = places.entry(place.variant).or_default();
            known.push((place.location, place.level.available));
        }
    }
    let mut lines = Vec::with_capacity(wanted.len());
    for (variant, quantity) in wanted {
        let mut from = places.remove(variant).unwrap_or_default();
        // The smallest place that has all of it, or else the largest ones first.
        let all = i64::from(*quantity);
        from.sort_by_key(|(location, free)| {
            (
                *free < all,
                if *free < all { -free } else { *free },
                *location,
            )
        });
        let mut left = all;
        for (location, free) in &from {
            let take = left.min(*free);
            if take == 0 {
                break;
            }
            let qty = u32::try_from(take).ok().and_then(Qty::new);
            lines.push(Line {
                variant: *variant,
                location: *location,
                qty: qty.ok_or(OrderError::Broken("a quantity"))?,
            });
            left -= take;
        }
        if left > 0 {
            return Err(OrderError::OutOfStock {
                variant: *variant,
                available: all - left,
            });
        }
    }
    Ok(lines)
}

async fn remember(tx: &mut TenantTx, order: Uuid, lines: &[Line]) -> Result<(), OrderError> {
    let tenant = tx.tenant().0;
    // An order that is placed again after it expired has old ones.
    sqlx::query("DELETE FROM orders.allocation WHERE tenant_id = $1 AND order_id = $2")
        .bind(tenant)
        .bind(order)
        .execute(tx.conn())
        .await?;
    let variants: Vec<Uuid> = lines.iter().map(|line| line.variant.0).collect();
    let places: Vec<Uuid> = lines.iter().map(|line| line.location.0).collect();
    let quantities: Vec<i32> = lines
        .iter()
        .map(|line| line.qty.get().cast_signed())
        .collect();
    sqlx::query(
        "INSERT INTO orders.allocation (tenant_id, order_id, variant_id, location_id, quantity)
         SELECT $1, $2, * FROM unnest($3::uuid[], $4::uuid[], $5::integer[])",
    )
    .bind(tenant)
    .bind(order)
    .bind(variants)
    .bind(places)
    .bind(quantities)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Puts sold units back on sale, where they came from: these, or `None` for all that
/// are not back yet. The table remembers what is back, so nothing comes back twice.
pub(crate) async fn put_back(
    tx: &mut TenantTx,
    order: Uuid,
    units: Option<&BTreeMap<VariantId, u32>>,
) -> Result<(), OrderError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, Uuid, i32)> = sqlx::query_as(
        "SELECT variant_id, location_id, quantity - back FROM orders.allocation
         WHERE tenant_id = $1 AND order_id = $2 AND back < quantity
         ORDER BY variant_id, location_id",
    )
    .bind(tenant)
    .bind(order)
    .fetch_all(tx.conn())
    .await?;
    let mut left = units.cloned();
    for (variant, location, out) in rows {
        let mut take = out.cast_unsigned();
        if let Some(left) = &mut left {
            let wanted = left.entry(VariantId(variant)).or_default();
            take = take.min(*wanted);
            *wanted -= take;
        }
        let Some(qty) = Qty::new(take) else {
            continue;
        };
        let changed = sqlx::query(
            "UPDATE orders.allocation SET back = back + $5
             WHERE tenant_id = $1 AND order_id = $2 AND variant_id = $3 AND location_id = $4
               AND back + $5 <= quantity",
        )
        .bind(tenant)
        .bind(order)
        .bind(variant)
        .bind(location)
        .bind(take.cast_signed())
        .execute(tx.conn())
        .await?;
        if changed.rows_affected() != 1 {
            return Err(OrderError::Broken("units came back twice"));
        }
        let line = Line {
            variant: VariantId(variant),
            location: LocationId(location),
            qty,
        };
        ferrum_stock::receive(tx, line).await?;
    }
    if left.is_some_and(|left| left.values().any(|units| *units > 0)) {
        return Err(OrderError::Broken("more units came back than were sold"));
    }
    Ok(())
}
