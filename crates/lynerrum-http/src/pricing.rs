// SPDX-License-Identifier: AGPL-3.0-only
//! Price lists, promotions, history and signed quotes.

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use lynerrum_catalog::VariantInfo;
use lynerrum_db::Db;
use lynerrum_kernel::{Currency, Money, VariantId};
use lynerrum_pricing::{
    PriceList, PriceListInput, PricePoint, PricingError, Promotion, PromotionInput, Quote,
    QuoteContext, QuoteRequest, TaxClass, Tier,
};
use lynerrum_vault::Vault;
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{Auth, PRICES_READ, PRICES_WRITE};
use crate::body::{Page, idempotency_key, ids, limit, once, parse, query, read};
use crate::catalog::{changed, matching_products, sentence, with_path};
use crate::edge::{ClientAddress, visitor};
use crate::limit::ADDRESS_COUPON;
use crate::problem::Problem;
use crate::shop::Shop;
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(
    lists,
    create_list,
    update_list,
    prices,
    set_prices,
    history,
    promotions,
    create_promotion,
    update_promotion,
    tax_classes,
    quote,
    quote_key
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/price-lists", get(lists).post(create_list))
        .route("/v1/price-lists/{id}", put(update_list))
        .route("/v1/price-lists/{id}/prices", get(prices))
        .route("/v1/price-lists/{id}/prices/{variant_id}", put(set_prices))
        .route("/v1/variants/{id}/price-history", get(history))
        .route("/v1/promotions", get(promotions).post(create_promotion))
        .route("/v1/promotions/{id}", put(update_promotion))
        .route("/v1/tax-classes", get(tax_classes))
        .route("/v1/quotes", post(quote))
        .route("/shop/quote-key", get(quote_key))
}

impl From<PricingError> for Problem {
    fn from(error: PricingError) -> Self {
        let detail = format!("{}.", sentence(&error.to_string()));
        match error {
            PricingError::Invalid(_) | PricingError::TooLarge => Self::invalid_body(error),
            PricingError::NotFound => Self::not_found(),
            PricingError::NotSold(variants) => {
                let problem = Self::conflict(
                    "not_sold",
                    format!("{} of the products cannot be bought.", variants.len()),
                );
                match variants.first() {
                    Some(first) => problem.about(*first),
                    None => problem,
                }
            }
            PricingError::PackSize(lines) => match lines.first() {
                Some((variant, pack)) => Self::refused(
                    "pack_size",
                    format!("This product is sold in packs of {pack}."),
                )
                .about(*variant),
                None => Self::refused("pack_size", detail),
            },
            PricingError::CouponNotValid => Self::refused("coupon_not_valid", detail),
            PricingError::PromotionUsedUp => Self::conflict("promotion_used_up", detail),
            PricingError::BaseExists => Self::conflict("base_exists", detail),
            PricingError::CodeTaken => Self::conflict("code_taken", detail),
            PricingError::NotAllowed(_) => Self::conflict("not_allowed", detail),
            PricingError::Catalog(error) => error.into(),
            PricingError::Vault(_) | PricingError::Broken(_) => Self::internal(&error),
            PricingError::Db(error) => error.into(),
        }
    }
}

/// The base list first. A new shop has one from the start.
#[utoipa::path(get, path = "/v1/price-lists", tag = "prices",
    responses(
        (status = 200, description = "All lists", body = Vec<PriceList>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:read"])))]
pub async fn lists(State(db): State<Db>, auth: Auth) -> Result<Json<Vec<PriceList>>, Problem> {
    let scope = auth.require(PRICES_READ)?;
    let mut tx = db.tenant_tx(scope, "pricing.lists").await?;
    let lists = lynerrum_pricing::lists(&mut tx).await?;
    // It may just have made the base list.
    tx.commit().await?;
    Ok(Json(lists))
}

#[utoipa::path(post, path = "/v1/price-lists", tag = "prices",
    request_body = PriceListInput,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The new list", body = PriceList),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:write"])))]
pub async fn create_list(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "pricing.create_list";
    let scope = auth.require(PRICES_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: PriceListInput = parse(&body)?;
    let tx = db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, &body, async move |tx| {
        Ok(lynerrum_pricing::create_list(tx, &input).await?)
    })
    .await
}

/// Currency and tax can change only before the list has its first price.
#[utoipa::path(put, path = "/v1/price-lists/{id}", tag = "prices",
    request_body = PriceListInput,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The changed list", body = PriceList),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:write"])))]
pub async fn update_list(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "pricing.update_list";
    let scope = auth.require(PRICES_WRITE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: PriceListInput = parse(&body)?;
    let tx = db.tenant_tx(scope, OP).await?;
    changed(
        once(tx, OP, &key, &with_path(&id, &body), async move |tx| {
            Ok(lynerrum_pricing::update_list(tx, id, &input).await?)
        })
        .await,
    )
}

/// The price of one unit from this quantity on.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PriceTierInput {
    #[schema(minimum = 1, maximum = 1_000_000)]
    min_quantity: u32,
    unit: Money,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PricesInput {
    /// Each with a larger quantity and a lower price than the one before. None takes
    /// the variant off this list.
    #[schema(max_items = 20)]
    tiers: Vec<PriceTierInput>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PriceRow {
    variant_id: Uuid,
    sku: String,
    title: String,
    tiers: Vec<PriceTierInput>,
}

impl PriceRow {
    fn new(info: &VariantInfo, tiers: &[Tier], currency: Currency) -> Self {
        Self {
            variant_id: info.id.0,
            sku: info.sku.clone(),
            title: info.full_title(),
            tiers: tiers
                .iter()
                .map(|t| PriceTierInput {
                    min_quantity: t.min_quantity,
                    unit: Money::new(t.unit, currency),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceFilter {
    q: Option<String>,
    limit: Option<u32>,
    after: Option<String>,
}

/// All variants by SKU with their prices on this list. Those without a price have no
/// tiers.
#[utoipa::path(get, path = "/v1/price-lists/{id}/prices", tag = "prices",
    params(
        ("id" = Uuid, Path),
        ("q" = Option<String>, Query, description = "Words, a SKU or part of one"),
        ("limit" = Option<u32>, Query, description = "1 to 100, normally 50"),
        ("after" = Option<String>, Query, description = "`next` of the page before"),
    ),
    responses(
        (status = 200, description = "One page", body = Page<PriceRow>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:read"])))]
pub async fn prices(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    filter: Result<Query<PriceFilter>, QueryRejection>,
) -> Result<Json<Page<PriceRow>>, Problem> {
    let scope = auth.require(PRICES_READ)?;
    let id = ids(path)?;
    let filter = query(filter)?;
    let limit = limit(filter.limit)?;
    let mut tx = db.tenant_tx(scope, "pricing.prices").await?;
    let currency = currency_of(&mut tx, id).await?;
    let products = matching_products(&mut tx, filter.q.as_deref()).await?;
    let mut variants = lynerrum_catalog::variants_page(
        &mut tx,
        products.as_deref(),
        filter.after.as_deref(),
        limit + 1,
    )
    .await?;
    let more = i64::try_from(variants.len()).is_ok_and(|found| found > limit);
    if more {
        variants.pop();
    }
    let found: Vec<VariantId> = variants.iter().map(|v| v.id).collect();
    let tiers = lynerrum_pricing::tiers(&mut tx, id, &found).await?;
    let none = Vec::new();
    Ok(Json(Page {
        items: variants
            .iter()
            .map(|v| PriceRow::new(v, tiers.get(&v.id).unwrap_or(&none), currency))
            .collect(),
        next: variants.last().filter(|_| more).map(|v| v.sku.clone()),
    }))
}

async fn currency_of(tx: &mut lynerrum_db::TenantTx, list: Uuid) -> Result<Currency, Problem> {
    let lists = lynerrum_pricing::lists(tx).await?;
    let list = lists.iter().find(|known| known.id == list);
    Ok(list.ok_or_else(Problem::not_found)?.currency()?)
}

/// Replaces a variant's prices on one list. The change goes into the price history,
/// which nobody can edit.
#[utoipa::path(put, path = "/v1/price-lists/{id}/prices/{variant_id}", tag = "prices",
    request_body = PricesInput,
    params(("id" = Uuid, Path), ("variant_id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The new prices", body = PriceRow),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:write"])))]
pub async fn set_prices(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "pricing.set_prices";
    let scope = auth.require(PRICES_WRITE)?;
    let (list, variant) = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: PricesInput = parse(&body)?;
    let tx = db.tenant_tx(scope, OP).await?;
    let request = with_path(&format_args!("{list}/{variant}"), &body);
    changed(
        once(tx, OP, &key, &request, async move |tx| {
            let currency = currency_of(tx, list).await?;
            if input.tiers.iter().any(|t| t.unit.currency() != currency) {
                return Err(Problem::invalid_body(format!(
                    "prices on this list are in {}",
                    currency.code()
                )));
            }
            let tiers: Vec<Tier> = input
                .tiers
                .iter()
                .map(|t| Tier {
                    min_quantity: t.min_quantity,
                    unit: t.unit.minor(),
                })
                .collect();
            let info = lynerrum_pricing::set_tiers(tx, list, VariantId(variant), &tiers).await?;
            Ok(PriceRow::new(&info, &tiers, currency))
        })
        .await,
    )
}

/// What one unit cost on the base list and since when, newest first.
#[utoipa::path(get, path = "/v1/variants/{id}/price-history", tag = "prices",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "At most 200 changes", body = Vec<PricePoint>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:read"])))]
pub async fn history(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Vec<PricePoint>>, Problem> {
    let scope = auth.require(PRICES_READ)?;
    let id = ids(path)?;
    let mut tx = db.tenant_tx(scope, "pricing.history").await?;
    let history = lynerrum_pricing::price_history(&mut tx, VariantId(id)).await?;
    Ok(Json(history))
}

/// Newest first.
#[utoipa::path(get, path = "/v1/promotions", tag = "prices",
    responses(
        (status = 200, description = "All promotions", body = Vec<Promotion>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:read"])))]
pub async fn promotions(State(db): State<Db>, auth: Auth) -> Result<Json<Vec<Promotion>>, Problem> {
    let scope = auth.require(PRICES_READ)?;
    let mut tx = db.tenant_tx(scope, "pricing.promotions").await?;
    Ok(Json(lynerrum_pricing::promotions(&mut tx).await?))
}

#[utoipa::path(post, path = "/v1/promotions", tag = "prices",
    request_body = PromotionInput,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The new promotion", body = Promotion),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:write"])))]
pub async fn create_promotion(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "pricing.create_promotion";
    let scope = auth.require(PRICES_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: PromotionInput = parse(&body)?;
    let tx = db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, &body, async move |tx| {
        Ok(lynerrum_pricing::create_promotion(tx, &input).await?)
    })
    .await
}

/// Once a promotion has begun, only its name, end, limit and state can change.
#[utoipa::path(put, path = "/v1/promotions/{id}", tag = "prices",
    request_body = PromotionInput,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The changed promotion", body = Promotion),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:write"])))]
pub async fn update_promotion(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "pricing.update_promotion";
    let scope = auth.require(PRICES_WRITE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: PromotionInput = parse(&body)?;
    let tx = db.tenant_tx(scope, OP).await?;
    changed(
        once(tx, OP, &key, &with_path(&id, &body), async move |tx| {
            Ok(lynerrum_pricing::update_promotion(tx, id, &input).await?)
        })
        .await,
    )
}

/// What a product's `tax_class` can be.
#[utoipa::path(get, path = "/v1/tax-classes", tag = "prices",
    responses(
        (status = 200, description = "The classes", body = Vec<TaxClass>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:read"])))]
pub async fn tax_classes(State(db): State<Db>, auth: Auth) -> Result<Json<Vec<TaxClass>>, Problem> {
    let scope = auth.require(PRICES_READ)?;
    let mut tx = db.tenant_tx(scope, "pricing.tax_classes").await?;
    Ok(Json(lynerrum_pricing::tax_classes(&mut tx).await?))
}

/// Prices a cart for a shopper without a contract, and signs the answer. The caller
/// says what and how many, never what it costs. Delivery is not included yet. Quotes
/// with a coupon count towards the limit that keeps people from guessing codes.
#[utoipa::path(post, path = "/v1/quotes", tag = "prices",
    request_body = QuoteRequest,
    responses(
        (status = 200, description = "Holds for 15 minutes", body = Quote),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["prices:read"])))]
pub async fn quote(
    State(state): State<AppState>,
    auth: Auth,
    client: Option<Extension<ClientAddress>>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Quote>, Problem> {
    let scope = auth.require(PRICES_READ)?;
    let request: QuoteRequest = parse(&read(body)?)?;
    if let (Some(_), Some(Extension(ClientAddress(client)))) = (&request.coupon, client) {
        state.limits.check(ADDRESS_COUPON, visitor(client))?;
    }
    let mut tx = state.db.tenant_tx(scope, "pricing.quote").await?;
    let context = QuoteContext::shopper(lynerrum_pricing::now(&mut tx).await?);
    let quote = lynerrum_pricing::price_cart(&mut tx, &state.vault, &request, context).await?;
    Ok(Json(quote))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct QuoteKey {
    #[schema(example = "Ed25519")]
    algorithm: &'static str,
    /// 32 bytes in base64url.
    public_key: String,
}

/// The key that checks this shop's quotes.
#[utoipa::path(get, path = "/shop/quote-key", tag = "shop",
    responses(
        (status = 200, description = "The key", body = QuoteKey),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn quote_key(State(vault): State<Vault>, shop: Shop) -> Result<Json<QuoteKey>, Problem> {
    let public_key = lynerrum_pricing::public_key(&vault.tenant(shop.scope.tenant()))?;
    Ok(Json(QuoteKey {
        algorithm: "Ed25519",
        public_key,
    }))
}
