// SPDX-License-Identifier: AGPL-3.0-only
//! Which products a supplier sends. The caller checks that the organisation is one
//! that supplies, and that the products exist.

use lynerrum_db::TenantTx;
use lynerrum_journal::{Data, Kind, append};
use uuid::Uuid;

use crate::ReviewError;

pub const MAX_SUPPLIES: usize = 1_000;

/// The products of a supplier, in the order of their ids.
pub async fn supplies(tx: &mut TenantTx, organisation: Uuid) -> Result<Vec<Uuid>, ReviewError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT product_id FROM reviews.supply
         WHERE tenant_id = $1 AND organisation_id = $2 ORDER BY product_id",
    )
    .bind(tenant)
    .bind(organisation)
    .fetch_all(tx.conn())
    .await?)
}

/// Replaces the whole list. A product of another supplier is refused: it must be taken
/// from that one first, so that nobody loses it by accident.
pub async fn set_supplies(
    tx: &mut TenantTx,
    organisation: Uuid,
    products: &[Uuid],
) -> Result<Vec<Uuid>, ReviewError> {
    let mut products = products.to_vec();
    // The same order for everybody, so that two changes at once do not deadlock.
    products.sort_unstable();
    products.dedup();
    if products.len() > MAX_SUPPLIES {
        return Err(ReviewError::Invalid(
            "`product_ids` may have at most 1,000 entries",
        ));
    }
    let tenant = tx.tenant().0;
    sqlx::query(
        "DELETE FROM reviews.supply
         WHERE tenant_id = $1 AND organisation_id = $2 AND product_id <> ALL ($3)",
    )
    .bind(tenant)
    .bind(organisation)
    .bind(&products)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO reviews.supply (tenant_id, product_id, organisation_id)
         SELECT $1, product, $2 FROM unnest($3::uuid[]) AS product ORDER BY product
         ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(organisation)
    .bind(&products)
    .execute(tx.conn())
    .await?;
    let now = supplies(tx, organisation).await?;
    if now != products {
        return Err(ReviewError::Supplied);
    }
    // It decides who sees the addresses of buyers, so it leaves a trace.
    let count = i64::try_from(now.len()).unwrap_or(i64::MAX);
    let data = Data::new().count("products", count);
    append(tx, Kind::SupplierChanged, organisation, data).await?;
    Ok(now)
}
