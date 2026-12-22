// SPDX-License-Identifier: AGPL-3.0-only
//! What the trade module asks about the orders of an organisation.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_identity::CustomerId;
use lynerrum_kernel::{Currency, Money, VariantId};
use lynerrum_payments::Method;
use lynerrum_vault::Vault;
use uuid::Uuid;

use crate::OrderError;
use crate::head::OrderState;
use crate::place::TOKEN;
use crate::secret::Secret;

/// Enough of an order to decide who may do what with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Brief {
    /// Who placed it. `None` for a guest, and once the person was erased.
    pub customer: Option<CustomerId>,
    pub organisation: Option<Uuid>,
    pub state: OrderState,
    pub method: Method,
    pub total: Money,
}

/// `None` if there is no such order. The state may change at once: only
/// [`crate::approve`] and its like, which lock the order, may rely on it.
pub async fn brief(tx: &mut TenantTx, order: Uuid) -> Result<Option<Brief>, OrderError> {
    type Row = (Option<Uuid>, Option<Uuid>, String, String, i64, String);
    let tenant = tx.tenant().0;
    let row: Option<Row> = sqlx::query_as(
        "SELECT customer_id, organisation_id, state, method, total, currency
         FROM orders.head WHERE tenant_id = $1 AND order_id = $2",
    )
    .bind(tenant)
    .bind(order)
    .fetch_optional(tx.conn())
    .await?;
    row.map(|(customer, organisation, state, method, total, currency)| {
        Ok(Brief {
            customer: customer.map(CustomerId),
            organisation,
            state: OrderState::parse(&state).ok_or(OrderError::Broken("an order's state"))?,
            method: Method::parse(&method).ok_or(OrderError::Broken("a payment method"))?,
            total: Money::new(total, Currency::parse(&currency)?),
        })
    })
    .transpose()
}

/// How a statement names an order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub number: String,
    pub po_number: Option<String>,
}

pub async fn references(
    tx: &mut TenantTx,
    orders: &[Uuid],
) -> Result<BTreeMap<Uuid, Reference>, OrderError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT order_id, number, po_number FROM orders.head
         WHERE tenant_id = $1 AND order_id = ANY ($2)",
    )
    .bind(tenant)
    .bind(orders)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, number, po_number)| (id, Reference { number, po_number }))
        .collect())
}

/// How many of each product the organisation took the last time it bought it.
pub async fn last_ordered(
    tx: &mut TenantTx,
    organisation: Uuid,
    variants: &[VariantId],
) -> Result<BTreeMap<VariantId, i32>, OrderError> {
    let ids: Vec<Uuid> = variants.iter().map(|id| id.0).collect();
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT DISTINCT ON (l.variant_id) l.variant_id, l.quantity
         FROM orders.head AS h
         JOIN orders.line AS l ON l.tenant_id = $1 AND l.order_id = h.order_id
         WHERE h.tenant_id = $1 AND h.organisation_id = $2 AND h.accepted_at IS NOT NULL
           AND l.variant_id = ANY ($3)
         ORDER BY l.variant_id, h.placed_at DESC, h.order_id DESC",
    )
    .bind(tenant)
    .bind(organisation)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(variant, quantity)| (VariantId(variant), quantity))
        .collect())
}

/// The secret that opens an order. The caller has checked that whoever asks may have
/// it.
pub async fn token_of(tx: &mut TenantTx, vault: &Vault, order: Uuid) -> Result<Secret, OrderError> {
    const BROKEN: OrderError = OrderError::Broken("an order's token");
    let tenant = tx.tenant();
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT token_sealed FROM orders.head WHERE tenant_id = $1 AND order_id = $2",
    )
    .bind(tenant.0)
    .bind(order)
    .fetch_optional(tx.conn())
    .await?;
    let plain = vault
        .tenant(tenant)
        .open(TOKEN, &sealed.ok_or(OrderError::NotFound)?)?;
    let text = String::from_utf8(plain).map_err(|_| BROKEN)?;
    Secret::parse(&text).ok_or(BROKEN)
}
