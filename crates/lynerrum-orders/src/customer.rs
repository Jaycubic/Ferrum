// SPDX-License-Identifier: AGPL-3.0-only
//! What orders mean for the people who bought.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_identity::{CustomerId, Email};
use lynerrum_kernel::{Currency, Money};
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::head::email_index;
use crate::view::{Audience, details};
use crate::{OrderError, invoice};

/// How much a customer has bought.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bought {
    /// Orders that became a sale and were not cancelled.
    pub orders: i64,
    /// What they cost, less refunds.
    pub spent: Money,
}

/// For each of `customers`, in the same order. Amounts in another currency than
/// `currency` are left out.
pub async fn bought(
    tx: &mut TenantTx,
    customers: &[CustomerId],
    currency: Currency,
) -> Result<Vec<Bought>, OrderError> {
    let ids: Vec<Uuid> = customers.iter().map(|id| id.0).collect();
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, i64, i64)> = sqlx::query_as(
        "SELECT customer_id, count(*),
                COALESCE(sum(total - refunded) FILTER (WHERE currency = $3), 0)::bigint
         FROM orders.head
         WHERE tenant_id = $1 AND customer_id = ANY ($2)
           AND accepted_at IS NOT NULL AND state <> 'cancelled'
         GROUP BY customer_id",
    )
    .bind(tenant)
    .bind(&ids)
    .bind(currency.code())
    .fetch_all(tx.conn())
    .await?;
    let known: BTreeMap<Uuid, (i64, i64)> = rows
        .into_iter()
        .map(|(id, orders, spent)| (id, (orders, spent)))
        .collect();
    Ok(ids
        .iter()
        .map(|id| {
            let (orders, spent) = known.get(id).copied().unwrap_or_default();
            Bought {
                orders,
                spent: Money::new(spent, currency),
            }
        })
        .collect())
}

/// Gives a customer the orders that were placed with their address before they signed
/// in. While the address is only claimed, by a user of a host, it gives nothing.
pub async fn adopt(
    tx: &mut TenantTx,
    vault: &Vault,
    customer: CustomerId,
    email: &Email,
) -> Result<u64, OrderError> {
    if !lynerrum_identity::customer::address_proven(tx, customer).await? {
        return Ok(0);
    }
    let index = email_index(&vault.tenant(tx.tenant()), email.as_str())?;
    let tenant = tx.tenant().0;
    let found = sqlx::query(
        "UPDATE orders.head SET customer_id = $2
         WHERE tenant_id = $1 AND email_index = $3 AND customer_id IS NULL
           AND organisation_id IS NULL",
    )
    .bind(tenant)
    .bind(customer.0)
    .bind(index)
    .execute(tx.conn())
    .await?;
    Ok(found.rows_affected())
}

async fn all(tx: &mut TenantTx, customer: CustomerId) -> Result<Vec<Uuid>, OrderError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT order_id FROM orders.head WHERE tenant_id = $1 AND customer_id = $2
         ORDER BY placed_at, order_id",
    )
    .bind(tenant)
    .bind(customer.0)
    .fetch_all(tx.conn())
    .await?)
}

/// Everything held about a customer's orders, with their invoices and the cart.
pub async fn export(
    tx: &mut TenantTx,
    vault: &Vault,
    customer: CustomerId,
) -> Result<Value, OrderError> {
    let broken = |_| OrderError::Broken("an order");
    let ids = all(tx, customer).await?;
    let mut orders = Vec::with_capacity(ids.len());
    for order in details(tx, vault, &ids, Audience::Buyer).await? {
        let invoices = invoice::of_order(tx, vault, order.id).await?;
        orders.push(json!({
            "order": serde_json::to_value(&order).map_err(broken)?,
            "documents": serde_json::to_value(&invoices).map_err(broken)?,
        }));
    }
    let tenant = tx.tenant().0;
    let cart: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT l.variant_id, l.quantity FROM orders.cart_line AS l
         JOIN orders.cart AS c ON c.tenant_id = $1 AND c.cart_id = l.cart_id
         WHERE l.tenant_id = $1 AND c.customer_id = $2 ORDER BY l.added_at",
    )
    .bind(tenant)
    .bind(customer.0)
    .fetch_all(tx.conn())
    .await?;
    let cart: Vec<Value> = cart
        .into_iter()
        .map(|(variant, quantity)| json!({ "variant_id": variant, "quantity": quantity }))
        .collect();
    Ok(json!({ "orders": orders, "cart": cart }))
}

/// Forgets a customer: the cart, and in orders the contact details, the link to the
/// account and all free text. Invoices stay as they are, because tax law asks a shop
/// to keep them. An order that is still on its way needs its address, so while there
/// is one this answers [`OrderError::WrongState`].
pub async fn erase(
    tx: &mut TenantTx,
    vault: &Vault,
    customer: CustomerId,
    email: &Email,
) -> Result<(), OrderError> {
    adopt(tx, vault, customer, email).await?;
    let tenant = tx.tenant().0;
    // One order after another, and always in the same order.
    let states: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT order_id, state FROM orders.head WHERE tenant_id = $1 AND customer_id = $2
         ORDER BY order_id FOR UPDATE",
    )
    .bind(tenant)
    .bind(customer.0)
    .fetch_all(tx.conn())
    .await?;
    let open = |state: &str| {
        matches!(
            state,
            "awaiting_approval" | "payment_pending" | "paid" | "fulfilling"
        )
    };
    if states.iter().any(|(_, state)| open(state)) {
        return Err(OrderError::WrongState(
            "an order is still on its way. Cancel it, or ask again when it has arrived",
        ));
    }
    let ids: Vec<Uuid> = states.into_iter().map(|(id, _)| id).collect();
    for sql in [
        "UPDATE orders.head SET buyer = NULL, email_index = NULL, customer_id = NULL
         WHERE tenant_id = $1 AND order_id = ANY ($2)",
        "UPDATE orders.event SET note = NULL
         WHERE tenant_id = $1 AND order_id = ANY ($2) AND note IS NOT NULL",
        "UPDATE orders.return SET reason = NULL WHERE tenant_id = $1 AND order_id = ANY ($2)",
    ] {
        sqlx::query(sql)
            .bind(tenant)
            .bind(&ids)
            .execute(tx.conn())
            .await?;
    }
    sqlx::query("DELETE FROM orders.cart WHERE tenant_id = $1 AND customer_id = $2")
        .bind(tenant)
        .bind(customer.0)
        .execute(tx.conn())
        .await?;
    Ok(())
}
