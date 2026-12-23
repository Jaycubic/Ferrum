// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use lynerrum_kernel::{Money, VariantId};
use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{PricingError, find_base};

/// When a price for one unit began.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct PricePoint {
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub at: OffsetDateTime,
    /// Null when the product was no longer for sale.
    pub unit: Option<Money>,
}

/// The base list's prices of one variant, newest first, 200 at most.
pub async fn price_history(
    tx: &mut TenantTx,
    variant: VariantId,
) -> Result<Vec<PricePoint>, PricingError> {
    if lynerrum_catalog::variants(tx, &[variant]).await?.is_empty() {
        return Err(PricingError::NotFound);
    }
    let Some(base) = find_base(tx).await? else {
        return Ok(Vec::new());
    };
    let tenant = tx.tenant().0;
    let rows: Vec<(OffsetDateTime, Option<i64>)> = sqlx::query_as(
        "SELECT at, unit FROM pricing.price_history
         WHERE tenant_id = $1 AND price_list_id = $2 AND variant_id = $3
         ORDER BY seq DESC LIMIT 200",
    )
    .bind(tenant)
    .bind(base.id)
    .bind(variant.0)
    .fetch_all(tx.conn())
    .await?;
    let currency = base.currency()?;
    Ok(rows
        .into_iter()
        .map(|(at, unit)| PricePoint {
            at,
            unit: unit.map(|unit| Money::new(unit, currency)),
        })
        .collect())
}

/// When each present price began, and the lowest of the 30 days before that.
#[derive(sqlx::FromRow)]
pub(crate) struct Past {
    pub variant_id: Uuid,
    pub since: OffsetDateTime,
    pub lowest: Option<i64>,
}

/// Looks at the history of one list. `lowest` is null unless the product was on sale
/// 30 days before the present price began: with less history there is no honest
/// "lowest of 30 days".
pub(crate) async fn past(
    tx: &mut TenantTx,
    list: Uuid,
    variants: &[Uuid],
) -> Result<Vec<Past>, PricingError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT w.id AS variant_id, present.at AS since,
                CASE WHEN before.unit IS NOT NULL THEN least(before.unit, (
                    SELECT min(h.unit) FROM pricing.price_history AS h
                    WHERE h.tenant_id = $1 AND h.price_list_id = $2 AND h.variant_id = w.id
                      AND h.seq > before.seq AND h.seq < present.seq
                )) END AS lowest
         FROM unnest($3::uuid[]) AS w (id)
         JOIN LATERAL (
             SELECT h.seq, h.at FROM pricing.price_history AS h
             WHERE h.tenant_id = $1 AND h.price_list_id = $2 AND h.variant_id = w.id
             ORDER BY h.seq DESC LIMIT 1
         ) AS present ON true
         LEFT JOIN LATERAL (
             SELECT h.seq, h.unit FROM pricing.price_history AS h
             WHERE h.tenant_id = $1 AND h.price_list_id = $2 AND h.variant_id = w.id
               AND h.seq < present.seq AND h.at <= present.at - interval '30 days'
             ORDER BY h.seq DESC LIMIT 1
         ) AS before ON true",
    )
    .bind(tenant)
    .bind(list)
    .bind(variants)
    .fetch_all(tx.conn())
    .await?)
}
