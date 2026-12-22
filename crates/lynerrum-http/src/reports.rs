// SPDX-License-Identifier: AGPL-3.0-only
//! What Desk shows on its first screen, reports, exports and compliance. It has no
//! tables: each module reads its own.

mod compliance;
mod csv;
mod export;

use std::collections::BTreeMap;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use lynerrum_db::TenantTx;
use lynerrum_kernel::{Currency, Money, MoneyError};
use lynerrum_orders::OrderState;
use lynerrum_orders::report::{DaySales, GroupSales, Span};
use serde::{Deserialize, Serialize};
use time::{Date, Duration};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{Auth, REPORTS_READ};
use crate::body::query;
use crate::days;
use crate::problem::Problem;
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(
    today,
    sales,
    gst,
    compliance::compliance,
    export::orders,
    export::customers,
    export::products,
    export::gst,
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/reports/today", get(today))
        .route("/v1/reports/sales", get(sales))
        .route("/v1/reports/gst", get(gst))
        .route("/v1/reports/compliance", get(compliance::compliance))
        .route("/v1/exports/orders.csv", get(export::orders))
        .route("/v1/exports/customers.csv", get(export::customers))
        .route("/v1/exports/products.csv", get(export::products))
        .route("/v1/exports/gst.csv", get(export::gst))
}

async fn currency(tx: &mut TenantTx) -> Result<Currency, Problem> {
    Ok(lynerrum_storefront::settings(tx).await?.currency()?)
}

fn too_large(error: &MoneyError) -> Problem {
    Problem::internal(error)
}

fn sum(amounts: impl Iterator<Item = i64>, currency: Currency) -> Result<Money, Problem> {
    let mut total = Money::new(0, currency);
    for amount in amounts {
        total = total
            .checked_add(Money::new(amount, currency))
            .map_err(|error| too_large(&error))?;
    }
    Ok(total)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SalesDay {
    #[schema(example = "2026-04-01")]
    date: String,
    total: Money,
    orders: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Today {
    /// Orders that are paid or accepted and not sent completely.
    to_dispatch: i64,
    /// Returns to allow or to refund.
    returns_waiting: i64,
    /// Places with few units of something. It stops counting at 1,000.
    low_stock: i64,
    reviews_waiting: i64,
    /// Businesses that asked for a trade account.
    approvals_waiting: i64,
    sales_today: Money,
    orders_today: i64,
    /// Today is the last one.
    sales_7_days: Vec<SalesDay>,
}

/// Every day from `from` to `to`, also those without sales.
fn every_day(from: Date, to: Date, found: &[DaySales]) -> Vec<DaySales> {
    let known: BTreeMap<Date, DaySales> = found.iter().map(|one| (one.day, *one)).collect();
    let mut days = Vec::new();
    let mut next = Some(from);
    while let Some(day) = next.filter(|day| *day <= to) {
        days.push(known.get(&day).copied().unwrap_or(DaySales {
            day,
            orders: 0,
            units: 0,
            total: 0,
        }));
        next = day.next_day();
    }
    days
}

/// What waits, and the sales of a week. Sales are invoices less credit notes, tax
/// included, on the days of the shop.
#[utoipa::path(get, path = "/v1/reports/today", tag = "reports",
    responses(
        (status = 200, description = "Now", body = Today),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:read"]), ("staff" = ["reports:read"])))]
pub async fn today(State(state): State<AppState>, auth: Auth) -> Result<Json<Today>, Problem> {
    let scope = auth.require(REPORTS_READ)?;
    let mut tx = state.db.tenant_tx(scope, "reports.today").await?;
    let tx = &mut tx;
    let to = days::today();
    let from = to - Duration::days(6);
    let currency = currency(tx).await?;
    let span = Span { from, to, currency };
    let found = lynerrum_orders::report::sales_by_day(tx, span).await?;
    let week = every_day(from, to, &found);
    let now = week.last().map_or((0, 0), |day| (day.total, day.orders));
    let orders = lynerrum_orders::counts(tx).await?;
    let count = |state: OrderState| orders.get(state.as_str()).copied().unwrap_or(0);
    Ok(Json(Today {
        to_dispatch: count(OrderState::Paid) + count(OrderState::Fulfilling),
        returns_waiting: lynerrum_orders::report::returns_waiting(tx).await?,
        low_stock: lynerrum_stock::count_low(tx, lynerrum_stock::LOW).await?,
        reviews_waiting: lynerrum_reviews::waiting(tx).await?,
        approvals_waiting: lynerrum_trade::applications_waiting(tx).await?,
        sales_today: Money::new(now.0, currency),
        orders_today: now.1,
        sales_7_days: week
            .into_iter()
            .map(|day| SalesDay {
                date: day.day.to_string(),
                total: Money::new(day.total, currency),
                orders: day.orders,
            })
            .collect(),
    }))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SalesBy {
    #[default]
    Day,
    Product,
    Category,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SalesQuery {
    from: Option<String>,
    to: Option<String>,
    #[serde(default)]
    by: SalesBy,
}

#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct SalesRow {
    /// A day, or the id of a product or category. `delivery` is what buyers paid for
    /// delivery, `none` are products without a category, and `other` is everything
    /// after the first 500 rows.
    key: String,
    label: String,
    orders: i64,
    /// Sold less returned.
    units: i64,
    total: Money,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SalesReport {
    rows: Vec<SalesRow>,
    total: Money,
}

const MAX_ROWS: usize = 500;

/// Sales with tax, after discounts, less credit notes. An order counts on the day of
/// its invoice. Rows by product and category begin with the largest; an order with
/// several of them counts once in each.
#[utoipa::path(get, path = "/v1/reports/sales", tag = "reports",
    params(
        ("from" = Option<String>, Query, description = "A day, such as 2026-04-01. Without it, the first of the month"),
        ("to" = Option<String>, Query, description = "Included. At most 366 days in all"),
        ("by" = Option<SalesBy>, Query),
    ),
    responses(
        (status = 200, description = "The rows add up to `total`", body = SalesReport),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:read"]), ("staff" = ["reports:read"])))]
pub async fn sales(
    State(state): State<AppState>,
    auth: Auth,
    asked: Result<Query<SalesQuery>, QueryRejection>,
) -> Result<Json<SalesReport>, Problem> {
    let scope = auth.require(REPORTS_READ)?;
    let asked = query(asked)?;
    let (from, to) = days::range(asked.from.as_deref(), asked.to.as_deref())?;
    let mut tx = state.db.tenant_tx(scope, "reports.sales").await?;
    let tx = &mut tx;
    let currency = currency(tx).await?;
    let span = Span { from, to, currency };
    let rows = match asked.by {
        SalesBy::Day => {
            let found = lynerrum_orders::report::sales_by_day(tx, span).await?;
            let row = |day: DaySales| SalesRow {
                key: day.day.to_string(),
                label: day.day.to_string(),
                orders: day.orders,
                units: day.units,
                total: Money::new(day.total, currency),
            };
            every_day(from, to, &found).into_iter().map(row).collect()
        }
        SalesBy::Product => {
            let found = lynerrum_orders::report::sales_by_product(tx, span, &[]).await?;
            let shown: Vec<Uuid> = found.iter().take(MAX_ROWS).filter_map(|r| r.key).collect();
            let titles: BTreeMap<Uuid, String> = lynerrum_catalog::labels(tx, &shown)
                .await?
                .into_iter()
                .map(|label| (label.id, label.title))
                .collect();
            grouped(found, &titles, currency)?
        }
        SalesBy::Category => by_category(tx, span).await?,
    };
    let total = sum(rows.iter().map(|row| row.total.minor()), currency)?;
    Ok(Json(SalesReport { rows, total }))
}

/// A product counts for its first category only, so that the rows add up.
async fn by_category(tx: &mut TenantTx, span: Span) -> Result<Vec<SalesRow>, Problem> {
    let sold = lynerrum_orders::report::sales_by_product(tx, span, &[]).await?;
    let products: Vec<Uuid> = sold.iter().filter_map(|row| row.key).collect();
    let first: BTreeMap<Uuid, Option<Uuid>> = lynerrum_catalog::labels(tx, &products)
        .await?
        .into_iter()
        .map(|label| (label.id, label.category_id))
        .collect();
    let groups: Vec<(Uuid, Uuid)> = products
        .iter()
        .map(|id| {
            let category = first.get(id).copied().flatten();
            (*id, category.unwrap_or(Uuid::nil()))
        })
        .collect();
    let found = lynerrum_orders::report::sales_by_product(tx, span, &groups).await?;
    let names = lynerrum_catalog::categories(tx).await?;
    let names = names.into_iter().map(|one| (one.id, one.name)).collect();
    grouped(found, &names, span.currency)
}

fn grouped(
    mut found: Vec<GroupSales>,
    names: &BTreeMap<Uuid, String>,
    currency: Currency,
) -> Result<Vec<SalesRow>, Problem> {
    let rest = found.split_off(found.len().min(MAX_ROWS));
    let mut rows: Vec<SalesRow> = found
        .into_iter()
        .map(|row| {
            let (key, label) = match row.key {
                None => ("delivery".to_owned(), "Delivery".to_owned()),
                Some(id) if id.is_nil() => ("none".to_owned(), "No category".to_owned()),
                Some(id) => (id.to_string(), names.get(&id).cloned().unwrap_or(row.title)),
            };
            SalesRow {
                key,
                label,
                orders: row.orders,
                units: row.units,
                total: Money::new(row.total, currency),
            }
        })
        .collect();
    if !rest.is_empty() {
        rows.push(SalesRow {
            key: "other".to_owned(),
            label: format!("{} more", rest.len()),
            orders: rest.iter().map(|row| row.orders).sum(),
            units: rest.iter().map(|row| row.units).sum(),
            total: sum(rest.iter().map(|row| row.total), currency)?,
        });
    }
    Ok(rows)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GstQuery {
    month: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GstRow {
    /// In hundredths of a percent.
    rate_bp: i32,
    taxable: Money,
    cgst: Money,
    sgst: Money,
    igst: Money,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GstReport {
    #[schema(example = "2026-04")]
    month: String,
    rows: Vec<GstRow>,
    taxable: Money,
    /// CGST, SGST and IGST together.
    tax: Money,
}

/// The tax of a month by rate: goods and delivery on invoices, less credit notes. A
/// credit note counts in its own month, so a row can be below zero.
#[utoipa::path(get, path = "/v1/reports/gst", tag = "reports",
    params(("month" = String, Query, description = "Such as 2026-04")),
    responses(
        (status = 200, description = "By rate", body = GstReport),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:read"]), ("staff" = ["reports:read"])))]
pub async fn gst(
    State(state): State<AppState>,
    auth: Auth,
    asked: Result<Query<GstQuery>, QueryRejection>,
) -> Result<Json<GstReport>, Problem> {
    let scope = auth.require(REPORTS_READ)?;
    let GstQuery { month } = query(asked)?;
    let (from, to) = days::month(&month)?;
    let mut tx = state.db.tenant_tx(scope, "reports.gst").await?;
    let currency = currency(&mut tx).await?;
    let found = lynerrum_orders::invoice::tax_by_rate(&mut tx, from, to, currency).await?;
    let money = |minor| Money::new(minor, currency);
    let taxes = found.iter().flat_map(|row| [row.cgst, row.sgst, row.igst]);
    Ok(Json(GstReport {
        month,
        taxable: sum(found.iter().map(|row| row.taxable), currency)?,
        tax: sum(taxes, currency)?,
        rows: found
            .iter()
            .map(|row| GstRow {
                rate_bp: row.rate_bp,
                taxable: money(row.taxable),
                cgst: money(row.cgst),
                sgst: money(row.sgst),
                igst: money(row.igst),
            })
            .collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_shown_is_still_counted() {
        let one = |n: u128| GroupSales {
            key: Some(Uuid::from_u128(n)),
            title: format!("Product {n}"),
            orders: 1,
            units: 2,
            total: 3,
        };
        let found: Vec<GroupSales> = (1..=510).map(one).collect();
        let rows = grouped(found, &BTreeMap::new(), Currency::INR).unwrap();
        assert_eq!(rows.len(), MAX_ROWS + 1);
        let last = rows.last().unwrap();
        assert_eq!(
            (last.key.as_str(), last.orders, last.units),
            ("other", 10, 20)
        );
        assert_eq!(last.total.minor(), 30);
    }
}
