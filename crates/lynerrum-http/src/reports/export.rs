// SPDX-License-Identifier: AGPL-3.0-only
//! Lists for spreadsheets. A list can be long, so it is read and sent in parts. Each
//! part is a short transaction of its own: a slow reader holds no connection, and a
//! list is not a picture of one moment.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{IntoResponse as _, Response};
use http_body_util::channel::Channel;
use lynerrum_db::{TenantScope, TenantTx};
use lynerrum_identity::customer;
use lynerrum_journal::{Data, Kind};
use lynerrum_kernel::Currency;
use lynerrum_orders::invoice::InvoiceKind;
use lynerrum_orders::report::{self, Span};
use lynerrum_storefront::{day_start, local_date};
use time::format_description::well_known::Rfc3339;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::auth::{Auth, CUSTOMERS_READ, REPORTS_EXPORT};
use crate::body::query;
use crate::days::Days;
use crate::limit::CALLER_EXPORT;
use crate::problem::Problem;
use crate::reports::csv::{Line, header};
use crate::state::AppState;

/// Rows read at once.
const PART: i64 = 500;
/// Parts that may wait for a slow reader.
const WAITING: usize = 2;
/// How long a reader may take for one part.
const PATIENCE: Duration = Duration::from_secs(60);

/// Reads one list after another part. It ends with an empty answer.
trait List: Send + 'static {
    const NAME: &'static str;
    const COLUMNS: &'static [&'static str];

    /// The next rows, or `None` after the last.
    fn part(
        &mut self,
        state: &AppState,
        tx: &mut TenantTx,
    ) -> impl Future<Output = Result<Option<String>, Problem>> + Send;
}

/// The end of the answer was cut off, so that nobody takes half a list for all of it.
#[derive(Debug)]
struct CutOff;

impl std::fmt::Display for CutOff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the list could not be read to its end")
    }
}

impl std::error::Error for CutOff {}

async fn send<L: List>(state: AppState, auth: &Auth, mut list: L) -> Result<Response, Problem> {
    let scope = auth.require_fresh(REPORTS_EXPORT)?.clone();
    let actor = auth.actor();
    state.limits.check(CALLER_EXPORT, actor.as_str())?;
    // The first part is read before anything is sent, so most errors are still an
    // answer of their own.
    let mut tx = state.db.tenant_tx(&scope, "reports.export").await?;
    let first = list.part(&state, &mut tx).await?;
    // The actor is `staff:` or `key:` and an id.
    let by = actor.rsplit(':').next().and_then(|id| id.parse().ok());
    let data = Data::new()
        .word("list", L::NAME)
        .flag("by_program", auth.staff().is_none())
        .maybe_id("by", by);
    lynerrum_journal::append(&mut tx, Kind::DataExported, Uuid::now_v7(), data).await?;
    tx.commit().await?;

    let (mut sender, body) = Channel::<Bytes, CutOff>::new(WAITING);
    tokio::spawn(async move {
        let mut next = Some(header(L::COLUMNS) + first.as_deref().unwrap_or_default());
        let mut more = first.is_some();
        while let Some(text) = next.take() {
            let sent = tokio::time::timeout(PATIENCE, sender.send_data(Bytes::from(text))).await;
            if !matches!(sent, Ok(Ok(()))) {
                // Nobody reads any more.
                sender.abort(CutOff);
                return;
            }
            if more {
                match read(&state, &scope, &mut list).await {
                    Ok(part) => {
                        more = part.is_some();
                        next = part;
                    }
                    Err(_) => {
                        tracing::error!(list = L::NAME, "an export broke off");
                        sender.abort(CutOff);
                        return;
                    }
                }
            }
        }
    });
    let file = format!("attachment; filename=\"{}.csv\"", L::NAME);
    let headers = [
        (CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
        (CONTENT_DISPOSITION, file),
        (CACHE_CONTROL, "no-store".to_owned()),
    ];
    Ok((headers, Body::new(body)).into_response())
}

async fn read<L: List>(
    state: &AppState,
    scope: &TenantScope,
    list: &mut L,
) -> Result<Option<String>, Problem> {
    let mut tx = state.db.tenant_tx(scope, "reports.export").await?;
    list.part(state, &mut tx).await
}

fn moment(at: OffsetDateTime) -> Result<String, Problem> {
    at.replace_nanosecond(0)
        .unwrap_or(at)
        .format(&Rfc3339)
        .map_err(|error| Problem::internal(&error))
}

/// The moments when the first day begins and the last one is over.
fn moments((from, to): (Date, Date)) -> (OffsetDateTime, OffsetDateTime) {
    (day_start(from), day_start(to.next_day().unwrap_or(to)))
}

struct Orders {
    from: OffsetDateTime,
    to: OffsetDateTime,
    after: Option<Uuid>,
}

impl List for Orders {
    const NAME: &'static str = "orders";
    const COLUMNS: &'static [&'static str] = &[
        "number",
        "placed_at",
        "day",
        "state",
        "payment_state",
        "payment_method",
        "organisation",
        "po_number",
        "currency",
        "subtotal",
        "discount",
        "shipping",
        "tax",
        "total",
        "refunded",
    ];

    async fn part(&mut self, _: &AppState, tx: &mut TenantTx) -> Result<Option<String>, Problem> {
        let rows = report::order_rows(tx, self.from, self.to, self.after, PART).await?;
        let Some(last) = rows.last() else {
            return Ok(None);
        };
        self.after = Some(last.order_id);
        let mut text = String::new();
        for row in rows {
            let currency =
                Currency::parse(&row.currency).map_err(|error| Problem::internal(&error))?;
            let line = Line::default()
                .text(&row.number)
                .text(&moment(row.placed_at)?)
                .text(&local_date(row.placed_at).to_string())
                .text(&row.state)
                .text(&row.payment_state)
                .text(&row.method)
                .maybe(row.organisation_name.as_deref())
                .maybe(row.po_number.as_deref())
                .text(currency.code())
                .amount(row.subtotal, currency)
                .amount(row.discount, currency)
                .amount(row.shipping, currency)
                .amount(row.tax, currency)
                .amount(row.total, currency)
                .amount(row.refunded, currency);
            text.push_str(&line.end());
        }
        Ok(Some(text))
    }
}

/// Orders by the day they were placed, without the buyers' names and addresses.
#[utoipa::path(get, path = "/v1/exports/orders.csv", tag = "reports",
    params(
        ("from" = Option<String>, Query, description = "A day, such as 2026-04-01. Without it, the first of the month"),
        ("to" = Option<String>, Query, description = "Included. At most 366 days in all"),
    ),
    responses(
        (status = 200, description = "CSV in UTF-8", body = String, content_type = "text/csv"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:export"]), ("staff" = ["reports:export"])))]
pub async fn orders(
    State(state): State<AppState>,
    auth: Auth,
    asked: Result<Query<Days>, QueryRejection>,
) -> Result<Response, Problem> {
    auth.require_fresh(REPORTS_EXPORT)?;
    let (from, to) = moments(query(asked)?.range()?);
    let list = Orders {
        from,
        to,
        after: None,
    };
    send(state, &auth, list).await
}

struct Customers {
    from: OffsetDateTime,
    to: OffsetDateTime,
    /// The newest come first.
    before: Uuid,
}

impl List for Customers {
    const NAME: &'static str = "customers";
    const COLUMNS: &'static [&'static str] = &[
        "id",
        "email",
        "name",
        "phone",
        "marketing_consent",
        "created_at",
    ];

    async fn part(
        &mut self,
        state: &AppState,
        tx: &mut TenantTx,
    ) -> Result<Option<String>, Problem> {
        let found = customer::list(tx, &state.vault, None, Some(self.before), PART).await?;
        let Some(last) = found.last() else {
            return Ok(None);
        };
        self.before = last.id.0;
        // Ids follow the time, so everybody after the last one is older still.
        if found.iter().all(|one| one.created_at < self.from) {
            return Ok(None);
        }
        let mut text = String::new();
        for one in found {
            if one.created_at < self.from || one.created_at >= self.to {
                continue;
            }
            let consent = if one.marketing_consent { "yes" } else { "no" };
            let line = Line::default()
                .text(&one.id.0.to_string())
                .text(&one.email)
                .text(&one.name)
                .maybe(one.phone.as_deref())
                .text(consent)
                .text(&moment(one.created_at)?);
            text.push_str(&line.end());
        }
        Ok(Some(text))
    }
}

/// Customers by the day they first came, the newest first. It also needs
/// `customers:read`, because it names people.
#[utoipa::path(get, path = "/v1/exports/customers.csv", tag = "reports",
    params(
        ("from" = Option<String>, Query, description = "A day, such as 2026-04-01. Without it, the first of the month"),
        ("to" = Option<String>, Query, description = "Included. At most 366 days in all"),
    ),
    responses(
        (status = 200, description = "CSV in UTF-8", body = String, content_type = "text/csv"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:export", "customers:read"]), ("staff" = ["reports:export", "customers:read"])))]
pub async fn customers(
    State(state): State<AppState>,
    auth: Auth,
    asked: Result<Query<Days>, QueryRejection>,
) -> Result<Response, Problem> {
    auth.require_fresh(REPORTS_EXPORT)?;
    auth.require(CUSTOMERS_READ)?;
    let (from, to) = moments(query(asked)?.range()?);
    let list = Customers {
        from,
        to,
        // An id is made a moment before its row.
        before: report::first_id(to + time::Duration::HOUR),
    };
    send(state, &auth, list).await
}

#[derive(Default)]
struct Products {
    after: Option<String>,
}

impl List for Products {
    const NAME: &'static str = "products";
    /// The names that `POST /v1/imports/products` reads, so that a list can be
    /// changed and sent back.
    const COLUMNS: &'static [&'static str] = &[
        "product_slug",
        "sku",
        "title",
        "brand",
        "hsn",
        "tax_class",
        "variant_title",
        "pack_size",
        "price",
    ];

    async fn part(&mut self, _: &AppState, tx: &mut TenantTx) -> Result<Option<String>, Problem> {
        let found = lynerrum_catalog::variants_page(tx, None, self.after.as_deref(), PART).await?;
        let Some(last) = found.last() else {
            return Ok(None);
        };
        self.after = Some(last.sku.clone());
        let base = lynerrum_pricing::base_list(tx).await?;
        let currency =
            Currency::parse(&base.currency).map_err(|error| Problem::internal(&error))?;
        let ids: Vec<_> = found.iter().map(|one| one.id).collect();
        let prices = lynerrum_pricing::tiers(tx, base.id, &ids).await?;
        let mut text = String::new();
        for one in found {
            let line = Line::default()
                .text(&one.product_slug)
                .text(&one.sku)
                .text(&one.product_title)
                .maybe(one.brand.as_deref())
                .maybe(one.hsn.as_deref())
                .text(&one.tax_class)
                .text(&one.title)
                .number(i64::from(one.pack_size));
            let price = prices.get(&one.id).and_then(|tiers| tiers.first());
            let line = match price {
                Some(tier) => line.amount(tier.unit, currency),
                None => line.text(""),
            };
            text.push_str(&line.end());
        }
        Ok(Some(text))
    }
}

/// All products as they are now, by SKU, with the price of one unit. `from` and `to`
/// are allowed and change nothing.
#[utoipa::path(get, path = "/v1/exports/products.csv", tag = "reports",
    params(("from" = Option<String>, Query), ("to" = Option<String>, Query)),
    responses(
        (status = 200, description = "CSV in UTF-8", body = String, content_type = "text/csv"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:export"]), ("staff" = ["reports:export"])))]
pub async fn products(
    State(state): State<AppState>,
    auth: Auth,
    asked: Result<Query<Days>, QueryRejection>,
) -> Result<Response, Problem> {
    auth.require_fresh(REPORTS_EXPORT)?;
    query(asked)?;
    send(state, &auth, Products::default()).await
}

struct Gst {
    span: Span,
    after: Option<(Date, Uuid)>,
}

impl List for Gst {
    const NAME: &'static str = "gst";
    const COLUMNS: &'static [&'static str] = &[
        "date",
        "document",
        "number",
        "order_number",
        "buyer_gstin",
        "place_of_supply",
        "rate_percent",
        "taxable",
        "cgst",
        "sgst",
        "igst",
    ];

    async fn part(
        &mut self,
        state: &AppState,
        tx: &mut TenantTx,
    ) -> Result<Option<String>, Problem> {
        let found = report::tax_documents(tx, &state.vault, self.span, self.after, PART).await?;
        let Some(last) = found.last() else {
            return Ok(None);
        };
        self.after = Some((last.issued_on, last.id));
        let currency = self.span.currency;
        let mut text = String::new();
        for one in found {
            let sign = match one.kind {
                InvoiceKind::Invoice => 1,
                InvoiceKind::CreditNote => -1,
            };
            for row in one.rows {
                let line = Line::default()
                    .text(&one.issued_on.to_string())
                    .text(one.kind.as_str())
                    .text(&one.number)
                    .text(&one.order_number)
                    .maybe(one.gstin.as_deref())
                    .text(&one.place_of_supply)
                    // Hundredths of a percent, whatever the currency is.
                    .amount(i64::from(row.rate_bp), Currency::INR)
                    .amount(row.taxable * sign, currency)
                    .amount(row.cgst * sign, currency)
                    .amount(row.sgst * sign, currency)
                    .amount(row.igst * sign, currency);
                text.push_str(&line.end());
            }
        }
        Ok(Some(text))
    }
}

/// Every tax document by its day, with one line for each rate. Amounts of credit
/// notes are below zero, so each column adds up to the GST report.
#[utoipa::path(get, path = "/v1/exports/gst.csv", tag = "reports",
    params(
        ("from" = Option<String>, Query, description = "A day, such as 2026-04-01. Without it, the first of the month"),
        ("to" = Option<String>, Query, description = "Included. At most 366 days in all"),
    ),
    responses(
        (status = 200, description = "CSV in UTF-8", body = String, content_type = "text/csv"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:export"]), ("staff" = ["reports:export"])))]
pub async fn gst(
    State(state): State<AppState>,
    auth: Auth,
    asked: Result<Query<Days>, QueryRejection>,
) -> Result<Response, Problem> {
    let scope = auth.require_fresh(REPORTS_EXPORT)?;
    let (from, to) = query(asked)?.range()?;
    let mut tx = state.db.tenant_tx(scope, "reports.currency").await?;
    let currency = super::currency(&mut tx).await?;
    drop(tx);
    let span = Span { from, to, currency };
    send(state, &auth, Gst { span, after: None }).await
}
