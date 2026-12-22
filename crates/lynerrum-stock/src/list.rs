// SPDX-License-Identifier: AGPL-3.0-only
//! Stock of many products in one query. Reading takes no locks, so a level can be
//! out of date a moment later. Only [`crate::reserve`] promises anything.

use std::collections::{BTreeMap, BTreeSet};

use lynerrum_db::TenantTx;
use lynerrum_kernel::{LocationId, VariantId};
use uuid::Uuid;

use crate::{Level, StockError};

/// One product in one place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub variant: VariantId,
    pub location: LocationId,
    /// Null when stock was received at a place that was never named.
    pub location_name: Option<String>,
    pub level: Level,
}

type Row = (Uuid, Uuid, Option<String>, i64, i64, i64);

fn place((variant, location, location_name, received, available, held): Row) -> Place {
    Place {
        variant: VariantId(variant),
        location: LocationId(location),
        location_name,
        level: Level {
            received,
            available,
            held,
            sold: received - available - held,
        },
    }
}

fn raw(variants: &[VariantId]) -> Vec<Uuid> {
    variants.iter().map(|v| v.0).collect()
}

/// Every place where any of these products was ever received, in the order of
/// `(variant, location)`.
pub async fn levels(tx: &mut TenantTx, variants: &[VariantId]) -> Result<Vec<Place>, StockError> {
    page(tx, Some(variants), None, None, i64::MAX).await
}

/// Up to `limit` places after `after`, in the order of `(variant, location)`: of
/// these products or of all, and with at most `low` units available if that is given.
pub async fn page(
    tx: &mut TenantTx,
    variants: Option<&[VariantId]>,
    low: Option<i64>,
    after: Option<(VariantId, LocationId)>,
    limit: i64,
) -> Result<Vec<Place>, StockError> {
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT p.variant_id, p.location_id, l.name, p.received, p.waiting + u.free,
                p.bulk_held + u.held
         FROM stock.pool AS p
         LEFT JOIN stock.location AS l ON l.tenant_id = $1 AND l.id = p.location_id
         CROSS JOIN LATERAL (
             SELECT count(*) FILTER (WHERE hold_id IS NULL) AS free, count(hold_id) AS held
             FROM stock.unit
             WHERE tenant_id = $1 AND variant_id = p.variant_id AND location_id = p.location_id
         ) AS u
         WHERE p.tenant_id = $1
           AND ($2::uuid[] IS NULL OR p.variant_id = ANY ($2))
           AND ($3::bigint IS NULL OR p.waiting + u.free <= $3)
           AND ($4::uuid IS NULL OR (p.variant_id, p.location_id) > ($4, $5))
         ORDER BY p.variant_id, p.location_id
         LIMIT $6",
    )
    .bind(tenant)
    .bind(variants.map(raw))
    .bind(low)
    .bind(after.map(|(variant, _)| variant.0))
    .bind(after.map(|(_, location)| location.0))
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().map(place).collect())
}

/// How many places have at most `low` units available of something. Counting stops at
/// 1,000: nobody works through more at once.
pub async fn count_low(tx: &mut TenantTx, low: i64) -> Result<i64, StockError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM (
             SELECT 1 FROM stock.pool AS p
             CROSS JOIN LATERAL (
                 SELECT count(*) AS free FROM stock.unit
                 WHERE tenant_id = $1 AND variant_id = p.variant_id
                   AND location_id = p.location_id AND hold_id IS NULL
             ) AS u
             WHERE p.tenant_id = $1 AND p.waiting + u.free <= $2
             LIMIT 1000
         ) AS low",
    )
    .bind(tenant)
    .bind(low)
    .fetch_one(tx.conn())
    .await?)
}

/// What a buyer can still get of each product, over all places in use. Products
/// that were never received are left out.
pub async fn available(
    tx: &mut TenantTx,
    variants: &[VariantId],
) -> Result<BTreeMap<VariantId, i64>, StockError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT p.variant_id, sum(p.waiting + u.free)::bigint
         FROM stock.pool AS p
         LEFT JOIN stock.location AS l ON l.tenant_id = $1 AND l.id = p.location_id
         CROSS JOIN LATERAL (
             SELECT count(*) AS free FROM stock.unit
             WHERE tenant_id = $1 AND variant_id = p.variant_id AND location_id = p.location_id
               AND hold_id IS NULL
         ) AS u
         WHERE p.tenant_id = $1 AND p.variant_id = ANY ($2) AND l.active IS NOT FALSE
         GROUP BY p.variant_id",
    )
    .bind(tenant)
    .bind(raw(variants))
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().map(|(v, n)| (VariantId(v), n)).collect())
}

/// Which of these products can be bought now. Cheaper than [`available`], because
/// it stops at the first free unit.
pub async fn in_stock(
    tx: &mut TenantTx,
    variants: &[VariantId],
) -> Result<BTreeSet<VariantId>, StockError> {
    find_in_stock(tx, Some(raw(variants))).await
}

/// Every product that can be bought now.
pub async fn all_in_stock(tx: &mut TenantTx) -> Result<BTreeSet<VariantId>, StockError> {
    find_in_stock(tx, None).await
}

async fn find_in_stock(
    tx: &mut TenantTx,
    variants: Option<Vec<Uuid>>,
) -> Result<BTreeSet<VariantId>, StockError> {
    let tenant = tx.tenant().0;
    let found: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT p.variant_id
         FROM stock.pool AS p
         LEFT JOIN stock.location AS l ON l.tenant_id = $1 AND l.id = p.location_id
         WHERE p.tenant_id = $1
           AND ($2::uuid[] IS NULL OR p.variant_id = ANY ($2))
           AND l.active IS NOT FALSE
           AND (p.waiting > 0 OR EXISTS (
               SELECT FROM stock.unit AS u
               WHERE u.tenant_id = $1 AND u.variant_id = p.variant_id
                 AND u.location_id = p.location_id AND u.hold_id IS NULL
           ))",
    )
    .bind(tenant)
    .bind(variants)
    .fetch_all(tx.conn())
    .await?;
    Ok(found.into_iter().map(VariantId).collect())
}
