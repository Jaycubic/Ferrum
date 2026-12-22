// SPDX-License-Identifier: AGPL-3.0-only
//! Orders as a supplier of some of the products sees them: what to pack and where to
//! send it. No price, no email address and no line of anybody else.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_identity::Address;
use lynerrum_kernel::VariantId;
use lynerrum_vault::Vault;
use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::head::{Buyer, words};
use crate::{OrderError, Parcel, dispatch};

words! {
    SupplyState {
        New = "new",
        Dispatched = "dispatched",
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct SupplyLine {
    pub sku: String,
    pub title: String,
    pub quantity: i32,
}

// No Debug: it holds an address.
#[derive(Clone, Serialize, ToSchema)]
#[schema(as = SupplyOrder)]
pub struct Supply {
    pub id: Uuid,
    pub order_number: String,
    /// `dispatched` once all lines of this supplier are on their way.
    pub state: SupplyState,
    pub lines: Vec<SupplyLine>,
    pub ship_to: Address,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub placed_at: OffsetDateTime,
    #[serde(skip)]
    #[schema(ignore)]
    left: BTreeMap<VariantId, u32>,
}

#[derive(sqlx::FromRow)]
struct HeadRow {
    order_id: Uuid,
    number: String,
    buyer: Vec<u8>,
    placed_at: OffsetDateTime,
}

#[derive(sqlx::FromRow)]
struct LineRow {
    order_id: Uuid,
    variant_id: Uuid,
    sku: String,
    title: String,
    quantity: i32,
    dispatched: i32,
}

/// Accepted orders with any of these products, the newest first. What was sent more
/// than 30 days ago is left out, so that a supplier does not collect addresses; so is
/// everything of a buyer who asked to be forgotten.
pub async fn supply(
    tx: &mut TenantTx,
    vault: &Vault,
    products: &[Uuid],
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Supply>, OrderError> {
    find(tx, vault, products, None, after, limit).await
}

/// Sends everything of one order that this supplier has not sent yet.
pub async fn dispatch_supply(
    tx: &mut TenantTx,
    vault: &Vault,
    products: &[Uuid],
    order: Uuid,
    carrier: String,
    tracking: Option<String>,
    actor: &str,
) -> Result<Supply, OrderError> {
    let mut found = find(tx, vault, products, Some(order), None, 1).await?;
    let one = found.pop().ok_or(OrderError::NotFound)?;
    if one.left.is_empty() {
        return Err(OrderError::WrongState("your part of it was sent already"));
    }
    let parcel = Parcel {
        shipment: Uuid::now_v7(),
        carrier,
        tracking,
        lines: one.left,
    };
    // It locks the order and counts again, so the same goods are never sent twice.
    dispatch(tx, vault, order, &parcel, actor).await?;
    let mut found = find(tx, vault, products, Some(order), None, 1).await?;
    found.pop().ok_or(OrderError::NotFound)
}

async fn find(
    tx: &mut TenantTx,
    vault: &Vault,
    products: &[Uuid],
    only: Option<Uuid>,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Supply>, OrderError> {
    let tenant = tx.tenant();
    let heads: Vec<HeadRow> = sqlx::query_as(
        "SELECT h.order_id, h.number, h.buyer, h.placed_at
         FROM orders.head AS h
         WHERE h.tenant_id = $1 AND h.buyer IS NOT NULL
           AND h.state IN ('paid', 'fulfilling', 'completed')
           AND ($3::uuid IS NULL OR h.order_id = $3)
           AND ($4::uuid IS NULL OR h.order_id < $4)
           AND EXISTS (
               SELECT FROM orders.line AS l
               WHERE l.tenant_id = $1 AND l.order_id = h.order_id AND l.product_id = ANY ($2)
                 AND (l.dispatched < l.quantity OR EXISTS (
                     SELECT FROM orders.shipment AS s
                     JOIN orders.shipment_line AS p
                         ON p.tenant_id = $1 AND p.shipment_id = s.shipment_id
                     WHERE s.tenant_id = $1 AND s.order_id = h.order_id
                       AND p.variant_id = l.variant_id
                       AND s.dispatched_at > now() - interval '30 days')))
         ORDER BY h.order_id DESC LIMIT $5",
    )
    .bind(tenant.0)
    .bind(products)
    .bind(only)
    .bind(after)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let ids: Vec<Uuid> = heads.iter().map(|head| head.order_id).collect();
    let lines: Vec<LineRow> = sqlx::query_as(
        "SELECT order_id, variant_id, sku, title, quantity, dispatched
         FROM orders.line
         WHERE tenant_id = $1 AND order_id = ANY ($2) AND product_id = ANY ($3)
         ORDER BY order_id, line_no",
    )
    .bind(tenant.0)
    .bind(ids)
    .bind(products)
    .fetch_all(tx.conn())
    .await?;
    let mut of: BTreeMap<Uuid, (Vec<SupplyLine>, BTreeMap<VariantId, u32>)> = BTreeMap::new();
    for line in lines {
        let (shown, left) = of.entry(line.order_id).or_default();
        let units = u32::try_from(line.quantity - line.dispatched)
            .map_err(|_| OrderError::Broken("a line that was sent"))?;
        if units > 0 {
            left.insert(VariantId(line.variant_id), units);
        }
        shown.push(SupplyLine {
            sku: line.sku,
            title: line.title,
            quantity: line.quantity,
        });
    }
    let own = vault.tenant(tenant);
    heads
        .into_iter()
        .map(|head| {
            let (lines, left) = of.remove(&head.order_id).unwrap_or_default();
            let state = if left.is_empty() {
                SupplyState::Dispatched
            } else {
                SupplyState::New
            };
            Ok(Supply {
                id: head.order_id,
                order_number: head.number,
                state,
                lines,
                ship_to: Buyer::open(&own, &head.buyer)?.shipping,
                placed_at: head.placed_at,
                left,
            })
        })
        .collect()
}
