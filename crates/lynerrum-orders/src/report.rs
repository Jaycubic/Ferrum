// SPDX-License-Identifier: AGPL-3.0-only
//! Sums and lists for the shop's reports. Sales are read from the tax documents, so
//! they agree with the GST report: an order counts on the day of its invoice, and a
//! credit note takes away on its own day.

use lynerrum_db::TenantTx;
use lynerrum_kernel::Currency;
use lynerrum_vault::Vault;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::OrderError;
use crate::invoice::{InvoiceKind, TaxRow, open_buyer};

/// Days, both included, and the currency of the documents that count.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub from: Date,
    pub to: Date,
    pub currency: Currency,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct DaySales {
    pub day: Date,
    pub orders: i64,
    /// Sold less returned.
    pub units: i64,
    pub total: i64,
}

/// The days on which something was sold or credited, the oldest first.
pub async fn sales_by_day(tx: &mut TenantTx, span: Span) -> Result<Vec<DaySales>, OrderError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT i.issued_on AS day, count(*) FILTER (WHERE i.kind = 'invoice') AS orders,
                coalesce(sum(u.units * s.sign), 0)::bigint AS units,
                sum(i.total * s.sign)::bigint AS total
         FROM orders.invoice AS i
         CROSS JOIN LATERAL (SELECT CASE i.kind WHEN 'invoice' THEN 1 ELSE -1 END AS sign) AS s
         CROSS JOIN LATERAL (
             SELECT sum(quantity) AS units FROM orders.invoice_line
             WHERE tenant_id = $1 AND invoice_id = i.invoice_id AND variant_id IS NOT NULL
         ) AS u
         WHERE i.tenant_id = $1 AND i.issued_on BETWEEN $2 AND $3 AND i.currency = $4
         GROUP BY i.issued_on ORDER BY i.issued_on",
    )
    .bind(tenant)
    .bind(span.from)
    .bind(span.to)
    .bind(span.currency.code())
    .fetch_all(tx.conn())
    .await?)
}

#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct GroupSales {
    /// The product or its group. `None` for delivery.
    pub key: Option<Uuid>,
    /// What one of the documents calls it.
    pub title: String,
    /// Orders with something of it. One order can be in many groups.
    pub orders: i64,
    pub units: i64,
    pub total: i64,
}

/// Sales by product, or by the group that `groups` gives for a product. The largest
/// first.
pub async fn sales_by_product(
    tx: &mut TenantTx,
    span: Span,
    groups: &[(Uuid, Uuid)],
) -> Result<Vec<GroupSales>, OrderError> {
    let tenant = tx.tenant().0;
    let (products, keys): (Vec<Uuid>, Vec<Uuid>) = groups.iter().copied().unzip();
    Ok(sqlx::query_as(
        "SELECT CASE WHEN l.variant_id IS NOT NULL THEN coalesce(g.key, b.product_id) END AS key,
                max(l.description) AS title,
                count(DISTINCT i.order_id) FILTER (WHERE i.kind = 'invoice') AS orders,
                coalesce(sum(l.quantity * s.sign) FILTER (WHERE l.variant_id IS NOT NULL), 0)::bigint
                    AS units,
                sum(l.total * s.sign)::bigint AS total
         FROM orders.invoice AS i
         CROSS JOIN LATERAL (SELECT CASE i.kind WHEN 'invoice' THEN 1 ELSE -1 END AS sign) AS s
         JOIN orders.invoice_line AS l ON l.tenant_id = $1 AND l.invoice_id = i.invoice_id
         LEFT JOIN orders.line AS b
             ON b.tenant_id = $1 AND b.order_id = i.order_id AND b.variant_id = l.variant_id
         LEFT JOIN unnest($5::uuid[], $6::uuid[]) AS g(product_id, key)
             ON g.product_id = b.product_id
         WHERE i.tenant_id = $1 AND i.issued_on BETWEEN $2 AND $3 AND i.currency = $4
         GROUP BY 1 ORDER BY 5 DESC, 1",
    )
    .bind(tenant)
    .bind(span.from)
    .bind(span.to)
    .bind(span.currency.code())
    .bind(products)
    .bind(keys)
    .fetch_all(tx.conn())
    .await?)
}

/// Returns that wait for somebody in the shop: to be allowed, or to be refunded.
pub async fn returns_waiting(tx: &mut TenantTx) -> Result<i64, OrderError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM orders.return
         WHERE tenant_id = $1 AND state IN ('requested', 'received')",
    )
    .bind(tenant)
    .fetch_one(tx.conn())
    .await?)
}

/// One order for a spreadsheet, without the buyer.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct OrderRow {
    pub order_id: Uuid,
    pub number: String,
    pub placed_at: OffsetDateTime,
    pub state: String,
    pub payment_state: String,
    pub method: String,
    pub organisation_name: Option<String>,
    pub po_number: Option<String>,
    pub currency: String,
    pub subtotal: i64,
    pub discount: i64,
    pub shipping: i64,
    pub tax: i64,
    pub total: i64,
    pub refunded: i64,
}

/// Orders placed from `from` until just before `to`, the oldest first, after the
/// order `after`.
pub async fn order_rows(
    tx: &mut TenantTx,
    from: OffsetDateTime,
    to: OffsetDateTime,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<OrderRow>, OrderError> {
    // An order's id holds the time when it was made, a moment before it was placed,
    // so the primary key finds a range of days.
    let margin = time::Duration::HOUR;
    let first = after.unwrap_or_else(|| first_id(from - margin));
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT order_id, number, placed_at, state, payment_state, method, organisation_name,
                po_number, currency, subtotal, discount, shipping, tax, total, refunded
         FROM orders.head
         WHERE tenant_id = $1 AND order_id > $2 AND order_id < $3
           AND placed_at >= $4 AND placed_at < $5
         ORDER BY order_id LIMIT $6",
    )
    .bind(tenant)
    .bind(first)
    .bind(first_id(to + margin))
    .bind(from)
    .bind(to)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?)
}

/// Lower than every UUID of version 7 made at this moment or later.
#[must_use]
pub fn first_id(at: OffsetDateTime) -> Uuid {
    let ms = u128::try_from(at.unix_timestamp_nanos() / 1_000_000).unwrap_or(0);
    Uuid::from_u128(ms << 80)
}

/// One tax document for a spreadsheet. The buyer's GSTIN is there, because a GST
/// return names it, and nothing else of the buyer.
#[derive(Clone, Debug)]
pub struct TaxDocument {
    pub id: Uuid,
    pub issued_on: Date,
    pub kind: InvoiceKind,
    pub number: String,
    pub order_number: String,
    pub gstin: Option<String>,
    pub place_of_supply: String,
    /// By rate. The amounts of a credit note are above zero too.
    pub rows: Vec<TaxRow>,
}

type Document = (Uuid, Date, String, String, String, Vec<u8>, String);

/// The tax documents of these days, the oldest first, after the document `after`.
pub async fn tax_documents(
    tx: &mut TenantTx,
    vault: &Vault,
    span: Span,
    after: Option<(Date, Uuid)>,
    limit: i64,
) -> Result<Vec<TaxDocument>, OrderError> {
    let vault = vault.tenant(tx.tenant());
    let tenant = tx.tenant().0;
    let (after_day, after_id) = after.unwrap_or((span.from, Uuid::nil()));
    let documents: Vec<Document> = sqlx::query_as(
        "SELECT invoice_id, issued_on, kind, number, order_number, buyer, place_of_supply
         FROM orders.invoice
         WHERE tenant_id = $1 AND issued_on BETWEEN $2 AND $3 AND currency = $4
           AND (issued_on, invoice_id) > ($2, $5)
         ORDER BY issued_on, invoice_id LIMIT $6",
    )
    .bind(tenant)
    .bind(after_day)
    .bind(span.to)
    .bind(span.currency.code())
    .bind(after_id)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let ids: Vec<Uuid> = documents.iter().map(|one| one.0).collect();
    let lines: Vec<(Uuid, i32, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT invoice_id, rate_bp, sum(taxable)::bigint, sum(cgst)::bigint,
                sum(sgst)::bigint, sum(igst)::bigint
         FROM orders.invoice_line
         WHERE tenant_id = $1 AND invoice_id = ANY ($2)
         GROUP BY invoice_id, rate_bp ORDER BY invoice_id, rate_bp",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    let mut rows: std::collections::BTreeMap<Uuid, Vec<TaxRow>> = std::collections::BTreeMap::new();
    for (id, rate_bp, taxable, cgst, sgst, igst) in lines {
        rows.entry(id).or_default().push(TaxRow {
            rate_bp,
            taxable,
            cgst,
            sgst,
            igst,
        });
    }
    documents
        .into_iter()
        .map(
            |(id, issued_on, kind, number, order_number, buyer, place_of_supply)| {
                Ok(TaxDocument {
                    id,
                    issued_on,
                    kind: InvoiceKind::parse(&kind)
                        .ok_or(OrderError::Broken("an invoice's kind"))?,
                    number,
                    order_number,
                    gstin: open_buyer(&vault, &buyer)?.gstin,
                    place_of_supply,
                    rows: rows.remove(&id).unwrap_or_default(),
                })
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_in_the_order_of_time() {
        let now = OffsetDateTime::now_utc();
        let id = Uuid::now_v7();
        assert!(first_id(now - time::Duration::SECOND) < id);
        assert!(id < first_id(now + time::Duration::SECOND * 5));
    }
}
