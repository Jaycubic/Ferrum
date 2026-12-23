// SPDX-License-Identifier: AGPL-3.0-only
//! Suppliers: which products each of them sends, and the orders for these.
//!
//! No request of a supplier names an organisation or a product. Both follow from who
//! is signed in, so nobody can ask for the orders of somebody else.

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use lynerrum_db::TenantTx;
use lynerrum_identity::CustomerId;
use lynerrum_orders::Supply;
use lynerrum_trade::{Kind, OrganisationState, TradeError};
use lynerrum_vault::Vault;
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{Auth, TRADE_READ, TRADE_WRITE};
use crate::body::{Page, idempotency_key, ids, limit, once_private, parse, query, read};
use crate::catalog::with_path;
use crate::orders::PageQuery;
use crate::problem::Problem;
use crate::shop::Customer;
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(supplies, set_supplies, orders, dispatch))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/organisations/{id}/supplies",
            get(supplies).put(set_supplies),
        )
        .route("/trade/supply/orders", get(orders))
        .route("/trade/supply/orders/{id}/dispatch", post(dispatch))
}

/// The products that a supplier sends.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Supplies {
    #[schema(max_items = 1_000)]
    product_ids: Vec<Uuid>,
}

fn supplies_goods(kind: Kind) -> bool {
    matches!(kind, Kind::Supplier | Kind::Both)
}

/// The products that this organisation sends to buyers.
#[utoipa::path(get, path = "/v1/organisations/{id}/supplies", tag = "trade",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "Its products", body = Supplies),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:read"]), ("staff" = ["trade:read"])))]
pub async fn supplies(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Supplies>, Problem> {
    let scope = auth.require(TRADE_READ)?;
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(scope, "supply.products").await?;
    lynerrum_trade::organisation(&mut tx, &state.vault, id).await?;
    let product_ids = lynerrum_reviews::supplies(&mut tx, id).await?;
    Ok(Json(Supplies { product_ids }))
}

/// Says which products this organisation sends, all at once. Its members then see the
/// orders for these products and the addresses they go to. Each product has at most
/// one supplier.
#[utoipa::path(put, path = "/v1/organisations/{id}/supplies", tag = "trade",
    request_body = Supplies,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "Its products now", body = Supplies),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:write"]), ("staff" = ["trade:write"])))]
pub async fn set_supplies(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "supply.set";
    let scope = auth.require(TRADE_WRITE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let Supplies { mut product_ids } = parse(&body)?;
    product_ids.sort_unstable();
    product_ids.dedup();
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor, asked) = (&state.vault, auth.actor(), with_path(&id, &body));
    let ok = StatusCode::OK;
    once_private(tx, vault, OP, &key, &actor, &asked, ok, async |tx| {
        let organisation = lynerrum_trade::organisation(tx, vault, id).await?;
        if !product_ids.is_empty() && !supplies_goods(organisation.kind) {
            return Err(Problem::invalid_body("this organisation is not a supplier"));
        }
        let known = lynerrum_catalog::labels(tx, &product_ids).await?;
        if known.len() != product_ids.len() {
            return Err(Problem::invalid_body(
                "`product_ids` has an unknown product",
            ));
        }
        let product_ids = lynerrum_reviews::set_supplies(tx, id, &product_ids).await?;
        Ok(Supplies { product_ids })
    })
    .await
}

/// The supplier that somebody works for, and its products.
async fn supplier(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
) -> Result<(Uuid, Vec<Uuid>), Problem> {
    let (organisation, _) = lynerrum_trade::me(tx, vault, who).await?;
    if organisation.state != OrganisationState::Active {
        return Err(TradeError::NotActive.into());
    }
    if !supplies_goods(organisation.kind) {
        return Err(Problem::not_allowed(
            "not_a_supplier",
            "This organisation does not supply goods to the shop.",
        ));
    }
    let products = lynerrum_reviews::supplies(tx, organisation.id).await?;
    Ok((organisation.id, products))
}

/// Accepted orders with products of this supplier, the newest first. It shows only the
/// supplier's own lines, and no price. Orders sent more than 30 days ago are left out.
#[utoipa::path(get, path = "/trade/supply/orders", tag = "wholesale",
    params(("limit" = Option<u32>, Query, minimum = 1, maximum = 100), ("after" = Option<Uuid>, Query)),
    responses(
        (status = 200, description = "One page", body = Page<Supply>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn orders(
    State(state): State<AppState>,
    who: Customer,
    asked: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<Supply>>, Problem> {
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let vault = &state.vault;
    let mut tx = state.db.tenant_tx(&who.scope, "supply.orders").await?;
    let (_, products) = supplier(&mut tx, vault, who.id).await?;
    let found = lynerrum_orders::supply(&mut tx, vault, &products, asked.after, limit + 1).await?;
    let cursor = |one: &Supply| one.id.to_string();
    Ok(Json(crate::payments::page(found, limit, cursor, |one| one)))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SupplyDispatch {
    #[schema(max_length = 80)]
    carrier: String,
    #[schema(required, max_length = 80)]
    tracking: Option<String>,
}

/// Says that everything of this supplier in the order is on its way. The buyer gets
/// the usual mail.
#[utoipa::path(post, path = "/trade/supply/orders/{id}/dispatch", tag = "wholesale",
    request_body = SupplyDispatch,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The order now", body = Supply),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn dispatch(
    State(state): State<AppState>,
    who: Customer,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "supply.dispatch";
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let SupplyDispatch { carrier, tracking } = parse(&body)?;
    let tx = state.db.tenant_tx(&who.scope, OP).await?;
    let (vault, actor, asked) = (&state.vault, who.actor(), with_path(&id, &body));
    let ok = StatusCode::OK;
    once_private(tx, vault, OP, &key, &actor, &asked, ok, async |tx| {
        let (own, products) = supplier(tx, vault, who.id).await?;
        // The history of the order names the organisation, not the person.
        let by = format!("supplier:{own}");
        let sent =
            lynerrum_orders::dispatch_supply(tx, vault, &products, id, carrier, tracking, &by);
        Ok(sent.await?)
    })
    .await
}
