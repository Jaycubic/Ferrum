// SPDX-License-Identifier: AGPL-3.0-only
//! GST tax invoices and credit notes.
//!
//! Each shop has two series for each financial year, April to March in India:
//! `INV/26-27/000001` and `CRN/26-27/000001`. The law wants the numbers of a series
//! consecutive and at most 16 characters long. A number is taken by updating the
//! row of its series, in the transaction that writes the document. The row stays
//! locked until the commit, so a transaction that fails gives its number back and
//! nobody can have taken the next one. A document can never be changed; the database
//! refuses it.
//!
//! The seller's details are those of the moment when the order was placed. Goods that
//! stay within a state carry CGST and SGST, others IGST.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_identity::Address;
use lynerrum_journal::{Data, Kind as JournalKind, append};
use lynerrum_kernel::{Currency, Money, VariantId};
use lynerrum_payments::ledger::Goods;
use lynerrum_vault::{TenantVault, Vault};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use time::Date;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::OrderError;
use crate::head::{self, Buyer, Head, Seller, words};
use crate::money::{Split, share, sum};

pub(crate) const BUYER: &str = "orders.invoice_buyer";

words! {
    InvoiceKind {
        Invoice = "invoice",
        CreditNote = "credit_note",
    }
}

/// The buyer on a tax document.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct InvoiceBuyer {
    pub name: String,
    pub address: Address,
    #[schema(required)]
    pub gstin: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct InvoiceLine {
    pub description: String,
    #[schema(required)]
    pub hsn: Option<String>,
    /// 0 on a credit note that lowers a price and takes no goods back.
    pub quantity: i32,
    pub taxable: Money,
    pub rate_bp: i32,
    pub cgst: Money,
    pub sgst: Money,
    pub igst: Money,
    pub total: Money,
}

/// A tax invoice or a credit note, as it was issued.
#[derive(Clone, Serialize, ToSchema)]
pub struct Invoice {
    pub kind: InvoiceKind,
    pub number: String,
    #[schema(value_type = String, format = Date)]
    #[serde(serialize_with = "day")]
    pub date: Date,
    /// The invoice that a credit note corrects.
    #[schema(required)]
    pub refers_to: Option<String>,
    pub order_number: String,
    pub seller: Seller,
    pub buyer: InvoiceBuyer,
    pub place_of_supply: String,
    pub lines: Vec<InvoiceLine>,
    pub taxable: Money,
    pub cgst: Money,
    pub sgst: Money,
    pub igst: Money,
    pub total: Money,
}

fn day<S: serde::Serializer>(date: &Date, serializer: S) -> Result<S::Ok, S::Error> {
    // `Date` displays as 2026-04-01.
    serializer.collect_str(date)
}

struct Row {
    line_no: i32,
    variant: Option<Uuid>,
    description: String,
    hsn: Option<String>,
    quantity: i32,
    rate_bp: i32,
    split: Split,
}

/// `INV/26-27/000001`, never longer than 16 characters.
fn number(kind: InvoiceKind, year: i32, seq: i64) -> Result<String, OrderError> {
    let series = match kind {
        InvoiceKind::Invoice => "INV",
        InvoiceKind::CreditNote => "CRN",
    };
    let (from, to) = (year % 100, (year + 1) % 100);
    match seq {
        1..=999_999 => Ok(format!("{series}/{from:02}-{to:02}/{seq:06}")),
        // Past a million there is only room without the punctuation.
        1_000_000..=99_999_999 => Ok(format!("{series}{from:02}{to:02}/{seq:08}")),
        _ => Err(OrderError::NumbersUsedUp),
    }
}

async fn write(
    tx: &mut TenantTx,
    vault: &TenantVault,
    head: &Head,
    kind: InvoiceKind,
    source: Uuid,
    rows: &[Row],
) -> Result<(), OrderError> {
    let currency = head.currency()?;
    let add = |pick: fn(&Split) -> Money| sum(rows.iter().map(|row| pick(&row.split)), currency);
    let (taxable, cgst) = (add(|s| s.taxable)?, add(|s| s.cgst)?);
    let (sgst, igst) = (add(|s| s.sgst)?, add(|s| s.igst)?);
    let total = add(|s| s.total)?;
    let buyer = invoice_buyer(tx, vault, head).await?;
    let business = buyer.gstin.is_some();
    let json = serde_json::to_vec(&buyer).map_err(|_| OrderError::Broken("a buyer"))?;
    let sealed = vault.seal(BUYER, &json)?;
    let id = Uuid::now_v7();
    let tenant = tx.tenant().0;

    // From here on everybody else who issues such a document waits for the commit.
    // The date is read after the wait, so dates never run against the numbers, and it
    // stays inside the year of the number.
    let (year, seq): (i32, i64) = sqlx::query_as(
        "INSERT INTO orders.invoice_series AS s (tenant_id, kind, year, last)
         VALUES ($1, $2,
                 extract(year FROM (clock_timestamp() AT TIME ZONE 'Asia/Kolkata') - interval '3 months')::integer,
                 1)
         ON CONFLICT (tenant_id, kind, year) DO UPDATE SET last = s.last + 1
         RETURNING year, last",
    )
    .bind(tenant)
    .bind(kind.as_str())
    .fetch_one(tx.conn())
    .await?;
    let number = number(kind, year, seq)?;
    sqlx::query(
        "INSERT INTO orders.invoice
             (tenant_id, invoice_id, order_id, kind, year, seq, number, source, issued_on,
              order_number, seller, buyer, business, place_of_supply, currency, taxable, cgst,
              sgst, igst, total)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, LEAST((clock_timestamp() AT TIME ZONE 'Asia/Kolkata')::date, make_date($5 + 1, 3, 31)), $9,
                 $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)",
    )
    .bind(tenant)
    .bind(id)
    .bind(head.order_id)
    .bind(kind.as_str())
    .bind(year)
    .bind(seq)
    .bind(&number)
    .bind(source)
    .bind(&head.number)
    .bind(&head.seller)
    .bind(sealed)
    .bind(business)
    .bind(&head.place_of_supply)
    .bind(currency.code())
    .bind(taxable.minor())
    .bind(cgst.minor())
    .bind(sgst.minor())
    .bind(igst.minor())
    .bind(total.minor())
    .execute(tx.conn())
    .await?;
    for row in rows {
        sqlx::query(
            "INSERT INTO orders.invoice_line
                 (tenant_id, invoice_id, line_no, variant_id, description, hsn, quantity, rate_bp,
                  taxable, cgst, sgst, igst, total)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        )
        .bind(tenant)
        .bind(id)
        .bind(row.line_no)
        .bind(row.variant)
        .bind(&row.description)
        .bind(&row.hsn)
        .bind(row.quantity)
        .bind(row.rate_bp)
        .bind(row.split.taxable.minor())
        .bind(row.split.cgst.minor())
        .bind(row.split.sgst.minor())
        .bind(row.split.igst.minor())
        .bind(row.split.total.minor())
        .execute(tx.conn())
        .await?;
    }
    let data = Data::new()
        .id("invoice_id", id)
        .word("document", kind.as_str())
        .reference("number", &number)
        .money("total", total);
    append(tx, JournalKind::InvoiceIssued, head.order_id, data).await?;
    Ok(())
}

/// The buyer of the order. After an erasure, the one on its invoice, which the law
/// keeps: a later credit note must name the same person.
async fn invoice_buyer(
    tx: &mut TenantTx,
    vault: &TenantVault,
    head: &Head,
) -> Result<InvoiceBuyer, OrderError> {
    if let Some(sealed) = &head.buyer {
        let buyer = Buyer::open(vault, sealed)?;
        let address = buyer.billing.unwrap_or(buyer.shipping);
        return Ok(InvoiceBuyer {
            name: address.name.clone(),
            address,
            gstin: buyer.gstin,
        });
    }
    let tenant = tx.tenant().0;
    let sealed: Vec<u8> = sqlx::query_scalar(
        "SELECT buyer FROM orders.invoice
         WHERE tenant_id = $1 AND order_id = $2 AND kind = 'invoice'",
    )
    .bind(tenant)
    .bind(head.order_id)
    .fetch_one(tx.conn())
    .await?;
    open_buyer(vault, &sealed)
}

pub(crate) fn open_buyer(vault: &TenantVault, sealed: &[u8]) -> Result<InvoiceBuyer, OrderError> {
    serde_json::from_slice(&vault.open(BUYER, sealed)?).map_err(|_| OrderError::Broken("a buyer"))
}

fn goods(head: &Head, rows: &[Row]) -> Result<Goods, OrderError> {
    let currency = head.currency()?;
    let of = |shipping: bool| {
        let rows = rows.iter().filter(|row| row.variant.is_none() == shipping);
        sum(rows.map(|row| row.split.taxable), currency)
    };
    let taxes = rows
        .iter()
        .map(|row| row.split.tax())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Goods {
        order: head.order_id,
        party: head.organisation_id,
        net: of(false)?,
        shipping: of(true)?,
        tax: sum(taxes, currency)?,
        total: sum(rows.iter().map(|row| row.split.total), currency)?,
    })
}

/// Issues the tax invoice of an order. Returns the same amounts for the ledger.
pub(crate) async fn issue(
    tx: &mut TenantTx,
    vault: &TenantVault,
    head: &Head,
) -> Result<Goods, OrderError> {
    let currency = head.currency()?;
    let interstate = head.interstate();
    let whole = |amount: i64, tax: i64| -> Result<Split, OrderError> {
        let (amount, tax) = (Money::new(amount, currency), Money::new(tax, currency));
        let total = if head.tax_inclusive {
            amount
        } else {
            amount.checked_add(tax)?
        };
        Split::of(total, tax, interstate)
    };
    let mut rows = Vec::new();
    for line in head::lines(tx, head.order_id).await? {
        rows.push(Row {
            line_no: line.line_no,
            variant: Some(line.variant_id),
            split: whole(line.total, line.tax)?,
            description: line.title,
            hsn: line.hsn,
            quantity: line.quantity,
            rate_bp: line.tax_rate_bp,
        });
    }
    if head.shipping > 0 {
        rows.push(Row {
            line_no: rows.last().map_or(0, |row| row.line_no) + 1,
            variant: None,
            description: "Delivery".to_owned(),
            hsn: None,
            quantity: 1,
            rate_bp: head.shipping_rate_bp,
            split: whole(head.shipping, head.shipping_tax)?,
        });
    }
    let goods = goods(head, &rows)?;
    if goods.total.minor() != head.total {
        return Err(OrderError::Broken("the lines of an order do not add up"));
    }
    write(tx, vault, head, InvoiceKind::Invoice, head.order_id, &rows).await?;
    Ok(goods)
}

type Stored = (
    i32,
    Option<Uuid>,
    String,
    Option<String>,
    i32,
    i64,
    i64,
    i64,
    i64,
    i64,
    i64,
);

/// Issues a credit note for `amount`, or for everything that is not credited yet. It
/// takes from the lines of the returned goods first, and then from the others.
/// Returns the amounts for the ledger, or `None` when nothing is left to credit.
pub(crate) async fn credit(
    tx: &mut TenantTx,
    vault: &TenantVault,
    head: &Head,
    source: Uuid,
    amount: Option<Money>,
    returned: &BTreeMap<VariantId, u32>,
) -> Result<Option<Goods>, OrderError> {
    let currency = head.currency()?;
    let tenant = tx.tenant().0;
    let stored: Vec<Stored> = sqlx::query_as(
        "SELECT l.line_no, l.variant_id, l.description, l.hsn, l.rate_bp, l.taxable, l.cgst,
                l.sgst, l.igst, l.total,
                COALESCE((SELECT sum(c.total) FROM orders.invoice_line AS c
                          JOIN orders.invoice AS n
                              ON n.tenant_id = $1 AND n.invoice_id = c.invoice_id
                          WHERE c.tenant_id = $1 AND n.order_id = $2 AND n.kind = 'credit_note'
                            AND c.line_no = l.line_no), 0)::bigint
         FROM orders.invoice_line AS l
         JOIN orders.invoice AS i ON i.tenant_id = $1 AND i.invoice_id = l.invoice_id
         WHERE l.tenant_id = $1 AND i.order_id = $2 AND i.kind = 'invoice'
         ORDER BY l.line_no",
    )
    .bind(tenant)
    .bind(head.order_id)
    .fetch_all(tx.conn())
    .await?;
    let came_back =
        |variant: Option<Uuid>| variant.and_then(|id| returned.get(&VariantId(id)).copied());
    let left: Vec<i64> = stored.iter().map(|row| row.9 - row.10).collect();
    let first: Vec<i64> = stored
        .iter()
        .zip(&left)
        .map(|(row, left)| if came_back(row.1).is_some() { *left } else { 0 })
        .collect();
    let all: i64 = left.iter().sum();
    let wanted = amount.map_or(all, |amount| amount.minor().min(all));
    if wanted == 0 {
        return Ok(None);
    }
    let from_first = wanted.min(first.iter().sum());
    let mut parts = share(from_first, &first)?;
    let rest: Vec<i64> = left
        .iter()
        .zip(&parts)
        .map(|(left, part)| left - part)
        .collect();
    for (part, more) in parts.iter_mut().zip(share(wanted - from_first, &rest)?) {
        *part += more;
    }

    let mut rows = Vec::new();
    for (row, part) in stored.into_iter().zip(parts) {
        let units = came_back(row.1);
        if part == 0 && units.is_none() {
            continue;
        }
        let money = |minor| Money::new(minor, currency);
        let whole = Split {
            taxable: money(row.5),
            cgst: money(row.6),
            sgst: money(row.7),
            igst: money(row.8),
            total: money(row.9),
        };
        rows.push(Row {
            line_no: row.0,
            variant: row.1,
            description: row.2,
            hsn: row.3,
            quantity: units.unwrap_or(0).cast_signed(),
            rate_bp: row.4,
            split: whole.credit(row.10, part)?,
        });
    }
    let goods = goods(head, &rows)?;
    write(tx, vault, head, InvoiceKind::CreditNote, source, &rows).await?;
    Ok(Some(goods))
}

#[derive(sqlx::FromRow)]
struct Document {
    invoice_id: Uuid,
    kind: String,
    number: String,
    issued_on: Date,
    order_number: String,
    seller: Json<Seller>,
    buyer: Vec<u8>,
    place_of_supply: String,
    currency: String,
    taxable: i64,
    cgst: i64,
    sgst: i64,
    igst: i64,
    total: i64,
}

#[derive(sqlx::FromRow)]
struct DocumentLine {
    invoice_id: Uuid,
    description: String,
    hsn: Option<String>,
    quantity: i32,
    rate_bp: i32,
    taxable: i64,
    cgst: i64,
    sgst: i64,
    igst: i64,
    total: i64,
}

/// The tax documents of an order: its invoice, and then the credit notes in their
/// order. Empty until the order is a sale.
pub async fn of_order(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
) -> Result<Vec<Invoice>, OrderError> {
    let vault = vault.tenant(tx.tenant());
    let tenant = tx.tenant().0;
    let documents: Vec<Document> = sqlx::query_as(
        "SELECT invoice_id, kind, number, issued_on, order_number, seller, buyer,
                place_of_supply, currency, taxable, cgst, sgst, igst, total
         FROM orders.invoice WHERE tenant_id = $1 AND order_id = $2
         ORDER BY kind DESC, year, seq",
    )
    .bind(tenant)
    .bind(order)
    .fetch_all(tx.conn())
    .await?;
    let ids: Vec<Uuid> = documents.iter().map(|one| one.invoice_id).collect();
    let mut lines: BTreeMap<Uuid, Vec<DocumentLine>> = BTreeMap::new();
    let stored: Vec<DocumentLine> = sqlx::query_as(
        "SELECT invoice_id, description, hsn, quantity, rate_bp, taxable, cgst, sgst, igst, total
         FROM orders.invoice_line WHERE tenant_id = $1 AND invoice_id = ANY ($2)
         ORDER BY line_no",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    for line in stored {
        lines.entry(line.invoice_id).or_default().push(line);
    }
    let corrected = documents.first().map(|one| one.number.clone());
    documents
        .into_iter()
        .map(|one| {
            let currency = Currency::parse(&one.currency)?;
            let money = |minor| Money::new(minor, currency);
            let kind =
                InvoiceKind::parse(&one.kind).ok_or(OrderError::Broken("an invoice's kind"))?;
            let lines = lines.remove(&one.invoice_id).unwrap_or_default();
            Ok(Invoice {
                kind,
                number: one.number,
                date: one.issued_on,
                refers_to: corrected
                    .clone()
                    .filter(|_| kind == InvoiceKind::CreditNote),
                order_number: one.order_number,
                seller: one.seller.0,
                buyer: open_buyer(&vault, &one.buyer)?,
                place_of_supply: one.place_of_supply,
                lines: lines
                    .into_iter()
                    .map(|line| InvoiceLine {
                        description: line.description,
                        hsn: line.hsn,
                        quantity: line.quantity,
                        taxable: money(line.taxable),
                        rate_bp: line.rate_bp,
                        cgst: money(line.cgst),
                        sgst: money(line.sgst),
                        igst: money(line.igst),
                        total: money(line.total),
                    })
                    .collect(),
                taxable: money(one.taxable),
                cgst: money(one.cgst),
                sgst: money(one.sgst),
                igst: money(one.igst),
                total: money(one.total),
            })
        })
        .collect()
}

/// The tax of one rate between two days, credit notes taken off.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct TaxRow {
    pub rate_bp: i32,
    pub taxable: i64,
    pub cgst: i64,
    pub sgst: i64,
    pub igst: i64,
}

/// What a GST return needs: sums by rate, for documents issued from `from` to `to`,
/// both included, in one currency.
pub async fn tax_by_rate(
    tx: &mut TenantTx,
    from: Date,
    to: Date,
    currency: Currency,
) -> Result<Vec<TaxRow>, OrderError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT l.rate_bp, sum(l.taxable * s.sign)::bigint AS taxable,
                sum(l.cgst * s.sign)::bigint AS cgst, sum(l.sgst * s.sign)::bigint AS sgst,
                sum(l.igst * s.sign)::bigint AS igst
         FROM orders.invoice AS i
         CROSS JOIN LATERAL (SELECT CASE i.kind WHEN 'invoice' THEN 1 ELSE -1 END AS sign) AS s
         JOIN orders.invoice_line AS l ON l.tenant_id = $1 AND l.invoice_id = i.invoice_id
         WHERE i.tenant_id = $1 AND i.issued_on BETWEEN $2 AND $3 AND i.currency = $4
         GROUP BY l.rate_bp ORDER BY l.rate_bp",
    )
    .bind(tenant)
    .bind(from)
    .bind(to)
    .bind(currency.code())
    .fetch_all(tx.conn())
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_fits_in_sixteen_characters() {
        let of = |kind, year, seq| number(kind, year, seq).unwrap();
        assert_eq!(of(InvoiceKind::Invoice, 2026, 1), "INV/26-27/000001");
        assert_eq!(of(InvoiceKind::CreditNote, 2099, 42), "CRN/99-00/000042");
        assert_eq!(
            of(InvoiceKind::Invoice, 2026, 1_000_000),
            "INV2627/01000000"
        );
        for seq in [1, 999_999, 1_000_000, 99_999_999] {
            assert!(of(InvoiceKind::Invoice, 2026, seq).len() <= 16);
        }
        assert!(number(InvoiceKind::Invoice, 2026, 100_000_000).is_err());
    }
}
