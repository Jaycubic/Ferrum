// SPDX-License-Identifier: AGPL-3.0-only
//! What a buyer sees and does. A buyer is whoever holds the order's token, or the
//! customer whose order it is.

use std::collections::BTreeMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use lynerrum_db::TenantTx;
use lynerrum_identity::{Email, customer};
use lynerrum_kernel::VariantId;
use lynerrum_orders::invoice::{self, Invoice, InvoiceKind};
use lynerrum_orders::{Audience, Filter, Order, Owner, Return};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{asked, one};
use crate::body::{Page, idempotency_key, ids, limit, once_private, parse, query, read};
use crate::problem::Problem;
use crate::shop::{Customer, MaybeCustomer};
use crate::state::AppState;

// No Debug: the token opens an order.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Token {
    token: Option<String>,
}

/// Finds the order, for somebody who may see it. Everybody else gets the same 404,
/// whether the number exists or not.
async fn own(
    tx: &mut TenantTx,
    state: &AppState,
    number: &str,
    token: Option<&str>,
    who: &MaybeCustomer,
) -> Result<Uuid, Problem> {
    if let Some(token) = token
        && let Some(id) = lynerrum_orders::find_by_token(tx, &state.vault, number, token).await?
    {
        return Ok(id);
    }
    if let Some(customer) = who.id
        && let Some(id) = lynerrum_orders::find(tx, number, Owner::Customer(customer)).await?
    {
        return Ok(id);
    }
    Err(Problem::not_found())
}

fn actor(who: &MaybeCustomer) -> String {
    match who.id {
        Some(id) => format!("customer:{}", id.0),
        None => "shopper".to_owned(),
    }
}

/// One order.
#[utoipa::path(get, path = "/shop/orders/{number}", tag = "shop",
    params(("number" = String, Path), ("token" = Option<String>, Query, description = "From the receipt link. Not needed for the signed-in customer's own orders")),
    responses(
        (status = 200, description = "The order", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn order(
    State(state): State<AppState>,
    who: MaybeCustomer,
    path: Result<Path<String>, PathRejection>,
    asked: Result<Query<Token>, QueryRejection>,
) -> Result<Json<Order>, Problem> {
    let number = ids(path)?;
    let token = query(asked)?.token;
    let mut tx = state.db.tenant_tx(&who.scope, "shop.order").await?;
    let id = own(&mut tx, &state, &number, token.as_deref(), &who).await?;
    Ok(Json(one(&mut tx, &state.vault, id, Audience::Buyer).await?))
}

/// Cancels an order of which nothing was sent yet. Money that was paid goes back.
#[utoipa::path(post, path = "/shop/orders/{number}/cancel", tag = "shop",
    params(
        ("number" = String, Path), ("token" = Option<String>, Query),
        ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters"),
    ),
    responses(
        (status = 200, description = "The order now", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn cancel(
    State(state): State<AppState>,
    who: MaybeCustomer,
    path: Result<Path<String>, PathRejection>,
    params: Result<Query<Token>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, Problem> {
    const OP: &str = "shop.order.cancel";
    let number = ids(path)?;
    let token = query(params)?.token;
    let key = idempotency_key(&headers)?;
    let mut tx = state.db.tenant_tx(&who.scope, OP).await?;
    let id = own(&mut tx, &state, &number, token.as_deref(), &who).await?;
    let request = asked(&number, b"");
    let vault = &state.vault;
    let actor = actor(&who);
    once_private(
        tx,
        vault,
        OP,
        &key,
        "buyer",
        &request,
        StatusCode::OK,
        async |tx| {
            lynerrum_orders::cancel(tx, vault, id, None, &actor).await?;
            one(tx, vault, id, Audience::Buyer).await
        },
    )
    .await
}

#[derive(Clone, Copy, Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = OrderUnits)]
pub struct Units {
    variant_id: Uuid,
    #[schema(minimum = 1)]
    quantity: u32,
}

/// The same product twice is a mistake that must not be guessed about.
pub fn units(lines: &[Units]) -> Result<BTreeMap<VariantId, u32>, Problem> {
    let units: BTreeMap<VariantId, u32> = lines
        .iter()
        .map(|line| (VariantId(line.variant_id), line.quantity))
        .collect();
    if units.len() != lines.len() {
        return Err(Problem::invalid_body("a product is in `lines` twice"));
    }
    Ok(units)
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewReturn {
    #[schema(min_items = 1)]
    pub lines: Vec<Units>,
    #[schema(min_length = 1, max_length = 1_000)]
    pub reason: String,
}

/// Asks to send products back.
#[utoipa::path(post, path = "/shop/orders/{number}/returns", tag = "shop",
    request_body = NewReturn,
    params(
        ("number" = String, Path), ("token" = Option<String>, Query),
        ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters"),
    ),
    responses(
        (status = 201, description = "The return, which the shop must approve", body = Return),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn request_return(
    State(state): State<AppState>,
    who: MaybeCustomer,
    path: Result<Path<String>, PathRejection>,
    params: Result<Query<Token>, QueryRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "shop.order.return";
    let number = ids(path)?;
    let token = query(params)?.token;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: NewReturn = parse(&body)?;
    let units = units(&input.lines)?;
    let mut tx = state.db.tenant_tx(&who.scope, OP).await?;
    let order = own(&mut tx, &state, &number, token.as_deref(), &who).await?;
    let request = asked(&number, &body);
    let vault = &state.vault;
    let actor = actor(&who);
    once_private(
        tx,
        vault,
        OP,
        &key,
        "buyer",
        &request,
        StatusCode::CREATED,
        async |tx| {
            let id = Uuid::now_v7();
            let reason = &input.reason;
            lynerrum_orders::request_return(tx, vault, order, id, &units, reason, &actor, false)
                .await?;
            one(tx, vault, order, Audience::Buyer)
                .await?
                .returns
                .into_iter()
                .find(|one| one.id == id)
                .ok_or_else(Problem::not_found)
        },
    )
    .await
}

/// The tax invoice, once the order was accepted.
#[utoipa::path(get, path = "/shop/orders/{number}/invoice", tag = "shop",
    params(("number" = String, Path), ("token" = Option<String>, Query)),
    responses(
        (status = 200, description = "The invoice", body = Invoice),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn invoice(
    State(state): State<AppState>,
    who: MaybeCustomer,
    path: Result<Path<String>, PathRejection>,
    params: Result<Query<Token>, QueryRejection>,
) -> Result<Json<Invoice>, Problem> {
    let number = ids(path)?;
    let token = query(params)?.token;
    let mut tx = state.db.tenant_tx(&who.scope, "shop.invoice").await?;
    let id = own(&mut tx, &state, &number, token.as_deref(), &who).await?;
    Ok(Json(the_invoice(&mut tx, &state, id).await?))
}

pub async fn the_invoice(
    tx: &mut TenantTx,
    state: &AppState,
    order: Uuid,
) -> Result<Invoice, Problem> {
    invoice::of_order(tx, &state.vault, order)
        .await?
        .into_iter()
        .find(|paper| paper.kind == InvoiceKind::Invoice)
        .ok_or_else(|| {
            Problem::conflict(
                "no_invoice",
                "There is no invoice yet. It is made when the order is paid or accepted.",
            )
        })
}

pub async fn the_credit_notes(
    tx: &mut TenantTx,
    state: &AppState,
    order: Uuid,
) -> Result<Vec<Invoice>, Problem> {
    let mut papers = invoice::of_order(tx, &state.vault, order).await?;
    papers.retain(|paper| paper.kind == InvoiceKind::CreditNote);
    Ok(papers)
}

/// The credit notes of refunds and of a cancelled sale, the oldest first.
#[utoipa::path(get, path = "/shop/orders/{number}/credit-notes", tag = "shop",
    params(("number" = String, Path), ("token" = Option<String>, Query)),
    responses(
        (status = 200, description = "The credit notes", body = Vec<Invoice>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn credit_notes(
    State(state): State<AppState>,
    who: MaybeCustomer,
    path: Result<Path<String>, PathRejection>,
    params: Result<Query<Token>, QueryRejection>,
) -> Result<Json<Vec<Invoice>>, Problem> {
    let number = ids(path)?;
    let token = query(params)?.token;
    let mut tx = state.db.tenant_tx(&who.scope, "shop.credit_notes").await?;
    let id = own(&mut tx, &state, &number, token.as_deref(), &who).await?;
    Ok(Json(the_credit_notes(&mut tx, &state, id).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageQuery {
    pub limit: Option<u32>,
    pub after: Option<Uuid>,
}

/// The signed-in customer's orders, the newest first, with those placed before the
/// account existed.
#[utoipa::path(get, path = "/shop/me/orders", tag = "shop",
    params(("limit" = Option<u32>, Query, minimum = 1, maximum = 100), ("after" = Option<Uuid>, Query)),
    responses(
        (status = 200, description = "One page", body = Page<Order>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn mine(
    State(state): State<AppState>,
    who: Customer,
    asked: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<Order>>, Problem> {
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let vault = &state.vault;
    let mut tx = state.db.tenant_tx(&who.scope, "shop.my_orders").await?;
    // Orders from before the account, if signing in proved that the address is theirs.
    let me = customer::get(&mut tx, vault, who.id).await?;
    lynerrum_orders::adopt(&mut tx, vault, who.id, &Email::parse(&me.email)?).await?;
    let filter = Filter {
        owner: Some(Owner::Customer(who.id)),
        after: asked.after,
        ..Filter::default()
    };
    let page = orders(&mut tx, vault, &filter, limit, Audience::Buyer).await?;
    tx.commit().await?;
    Ok(Json(page))
}

pub async fn orders(
    tx: &mut TenantTx,
    vault: &lynerrum_vault::Vault,
    filter: &Filter,
    limit: i64,
    audience: Audience,
) -> Result<Page<Order>, Problem> {
    let ids = lynerrum_orders::list(tx, vault, filter, limit + 1).await?;
    let page = crate::payments::page(ids, limit, Uuid::to_string, |id| id);
    Ok(Page {
        items: lynerrum_orders::details(tx, vault, &page.items, audience).await?,
        next: page.next,
    })
}
