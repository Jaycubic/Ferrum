// SPDX-License-Identifier: AGPL-3.0-only
//! What buyers say about products.

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, put};
use axum::{Json, Router};
use lynerrum_catalog::ProductState;
use lynerrum_db::TenantTx;
use lynerrum_identity::customer;
use lynerrum_reviews::{
    Decision, FullReview, NewReview, Reason, Review, ReviewError, State as Shown,
};
use serde::Deserialize;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{Auth, ORDERS_READ, ORDERS_WRITE};
use crate::body::{Page, idempotency_key, ids, limit, once_private, parse, query, read};
use crate::problem::Problem;
use crate::shop::{Customer, Shop};
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(of_product, write, mine, list, decide))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/shop/products/{slug}/reviews", get(of_product).post(write))
        .route("/shop/me/reviews", get(mine))
        .route("/v1/reviews", get(list))
        .route("/v1/reviews/{id}", put(decide))
}

impl From<ReviewError> for Problem {
    fn from(error: ReviewError) -> Self {
        match error {
            ReviewError::Invalid(reason) => Self::invalid_body(reason),
            ReviewError::Unknown => Self::not_found(),
            ReviewError::Twice => Self::conflict(
                "already_reviewed",
                "You have reviewed this product. `GET /shop/me/reviews` shows what became of it.",
            ),
            ReviewError::Supplied => Self::conflict(
                "supplied_by_another",
                "Another organisation supplies one of these products. Take it from that one first.",
            ),
            ReviewError::Vault(error) => Self::internal(&error),
            ReviewError::Journal(error) => error.into(),
            ReviewError::Db(error) => error.into(),
        }
    }
}

async fn active_product(
    tx: &mut TenantTx,
    slug: &str,
) -> Result<lynerrum_catalog::Product, Problem> {
    lynerrum_catalog::product_by_slug(tx, slug)
        .await?
        .filter(|product| product.state == ProductState::Active)
        .ok_or_else(Problem::not_found)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Paging {
    after: Option<Uuid>,
    limit: Option<u32>,
}

fn page<T>(mut items: Vec<T>, limit: i64, id: impl Fn(&T) -> Uuid) -> Page<T> {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = items.len() > limit;
    items.truncate(limit);
    let next = items
        .last()
        .filter(|_| more)
        .map(|last| id(last).to_string());
    Page { items, next }
}

/// The published reviews of a product, the newest first. All text is plain text.
#[utoipa::path(get, path = "/shop/products/{slug}/reviews", tag = "shop",
    params(("slug" = String, Path), ("after" = Option<String>, Query), ("limit" = Option<u32>, Query)),
    responses(
        (status = 200, description = "Reviews", body = Page<Review>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn of_product(
    State(state): State<AppState>,
    shop: Shop,
    path: Result<Path<String>, PathRejection>,
    paging: Result<Query<Paging>, QueryRejection>,
) -> Result<Json<Page<Review>>, Problem> {
    let slug = ids(path)?;
    let paging = query(paging)?;
    let limit = limit(paging.limit)?;
    let mut tx = state
        .db
        .tenant_tx(&shop.scope, "reviews.of_product")
        .await?;
    let product = active_product(&mut tx, &slug).await?.id;
    let vault = &state.vault;
    let found =
        lynerrum_reviews::published(&mut tx, vault, product, paging.after, limit + 1).await?;
    Ok(Json(page(found, limit, |review| review.id)))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewInput {
    /// 1 to 5.
    rating: i16,
    title: String,
    text: String,
}

/// Reviews a product that was delivered to you. One review for each product. It waits
/// until the shop has looked at it.
#[utoipa::path(post, path = "/shop/products/{slug}/reviews", tag = "shop",
    request_body = ReviewInput,
    params(("slug" = String, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The review", body = FullReview),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn write(
    State(state): State<AppState>,
    customer: Customer,
    path: Result<Path<String>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "reviews.write";
    let slug = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: ReviewInput = parse(&body)?;
    let mut request = slug.clone().into_bytes();
    request.push(0);
    request.extend_from_slice(&body);
    let tx = state.db.tenant_tx(&customer.scope, OP).await?;
    let (vault, actor) = (&state.vault, customer.actor());
    let created = StatusCode::CREATED;
    once_private(tx, vault, OP, &key, &actor, &request, created, async |tx| {
        let product = active_product(tx, &slug).await?;
        // The product, not its variants: the size that was bought may be gone by now.
        let order = lynerrum_orders::delivered(tx, customer.id, product.id).await?;
        let order = order.ok_or_else(Problem::not_delivered)?;
        let name = customer::get(tx, vault, customer.id).await?.name;
        let new = NewReview {
            product: product.id,
            order,
            rating: input.rating,
            title: input.title,
            text: input.text,
        };
        Ok(lynerrum_reviews::add(tx, vault, customer.id, &name, &new).await?)
    })
    .await
}

/// Your own reviews. For a hidden one, `reason` says why.
#[utoipa::path(get, path = "/shop/me/reviews", tag = "shop",
    responses(
        (status = 200, description = "Reviews", body = Vec<FullReview>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn mine(
    State(state): State<AppState>,
    customer: Customer,
) -> Result<Json<Vec<FullReview>>, Problem> {
    let mut tx = state.db.tenant_tx(&customer.scope, "reviews.mine").await?;
    let mine = lynerrum_reviews::of_customer(&mut tx, &state.vault, customer.id).await?;
    Ok(Json(mine))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    state: Option<Shown>,
    after: Option<Uuid>,
    limit: Option<u32>,
}

/// Reviews for the shop to look at, the newest first.
#[utoipa::path(get, path = "/v1/reviews", tag = "reviews",
    params(("state" = Option<Shown>, Query), ("after" = Option<String>, Query), ("limit" = Option<u32>, Query)),
    responses(
        (status = 200, description = "Reviews", body = Page<FullReview>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:read"]), ("staff" = ["orders:read"])))]
pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    search: Result<Query<Search>, QueryRejection>,
) -> Result<Json<Page<FullReview>>, Problem> {
    let scope = auth.require(ORDERS_READ)?;
    let search = query(search)?;
    let limit = limit(search.limit)?;
    let mut tx = state.db.tenant_tx(scope, "reviews.list").await?;
    let vault = &state.vault;
    let found =
        lynerrum_reviews::list(&mut tx, vault, search.state, search.after, limit + 1).await?;
    Ok(Json(page(found, limit, |review| review.review.id)))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Published,
    Rejected,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewDecision {
    state: Verdict,
    /// Needed to hide a review, and shown to its writer. A low rating is no reason.
    reason: Option<Reason>,
    /// The shop's public answer. Null removes it.
    reply: Option<String>,
}

/// Shows or hides a review. Its words and stars cannot be changed.
#[utoipa::path(put, path = "/v1/reviews/{id}", tag = "reviews",
    request_body = ReviewDecision,
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "Decided", body = FullReview),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:write"]), ("staff" = ["orders:write"])))]
pub async fn decide(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<FullReview>, Problem> {
    let scope = auth.require(ORDERS_WRITE)?;
    let id = ids(path)?;
    let input: ReviewDecision = parse(&read(body)?)?;
    let decision = match (input.state, input.reason) {
        (Verdict::Published, None) => Decision::Publish,
        (Verdict::Rejected, Some(reason)) => Decision::Hide(reason),
        (Verdict::Published, Some(_)) => {
            return Err(Problem::invalid_body("`reason` is only for `rejected`"));
        }
        (Verdict::Rejected, None) => {
            return Err(Problem::invalid_body("`rejected` needs a `reason`"));
        }
    };
    let mut tx = state.db.tenant_tx(scope, "reviews.decide").await?;
    let vault = &state.vault;
    let (reply, actor) = (input.reply.as_deref(), auth.actor());
    let review = lynerrum_reviews::decide(&mut tx, vault, id, decision, reply, &actor).await?;
    tx.commit().await?;
    Ok(Json(review))
}
