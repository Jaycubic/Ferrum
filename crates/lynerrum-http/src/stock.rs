// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use lynerrum_db::Db;
use lynerrum_kernel::{HoldId, LocationId, Qty, VariantId};
use lynerrum_stock::{LOW, Level, Line, Location};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{Auth, STOCK_READ, STOCK_WRITE};
use crate::body::{Page, idempotency_key, ids, limit, once, parse, query, read};
use crate::catalog::{changed, matching_products, with_path};
use crate::problem::Problem;
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(
    receive,
    hold,
    release,
    level,
    list,
    places,
    create_place,
    update_place
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/stock/receipts", post(receive))
        .route("/v1/stock/holds", post(hold))
        .route("/v1/stock/holds/{hold_id}", delete(release))
        .route("/v1/stock/levels/{variant_id}/{location_id}", get(level))
        .route("/v1/stock", get(list))
        .route("/v1/locations", get(places).post(create_place))
        .route("/v1/locations/{id}", put(update_place))
}

const HOLD_TIME: Duration = Duration::from_secs(600);

/// Some units of one product in one place.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StockLine {
    variant_id: Uuid,
    location_id: Uuid,
    #[schema(minimum = 1, maximum = 1_000_000)]
    quantity: u32,
}

/// What a buyer wants set aside: all of it or nothing.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewHold {
    #[schema(min_items = 1, max_items = 200)]
    lines: Vec<StockLine>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Hold {
    hold_id: Uuid,
    /// After this moment the stock is offered to others again.
    #[serde(serialize_with = "time::serde::rfc3339::serialize")]
    #[schema(value_type = String, format = DateTime)]
    expires_at: OffsetDateTime,
}

/// `received` is always the sum of the other three.
#[derive(Debug, Serialize, ToSchema)]
pub struct StockLevel {
    variant_id: Uuid,
    location_id: Uuid,
    received: i64,
    available: i64,
    held: i64,
    sold: i64,
}

impl StockLevel {
    fn new(variant: VariantId, location: LocationId, level: Level) -> Self {
        Self {
            variant_id: variant.0,
            location_id: location.0,
            received: level.received,
            available: level.available,
            held: level.held,
            sold: level.sold,
        }
    }
}

impl TryFrom<&StockLine> for Line {
    type Error = Problem;

    fn try_from(line: &StockLine) -> Result<Self, Problem> {
        let qty = Qty::new(line.quantity).ok_or_else(|| {
            Problem::invalid_body(format!("`quantity` must be from 1 to {}", Qty::MAX))
        })?;
        Ok(Self {
            variant: VariantId(line.variant_id),
            location: LocationId(line.location_id),
            qty,
        })
    }
}

/// Records stock that arrived.
#[utoipa::path(post, path = "/v1/stock/receipts", tag = "stock",
    request_body = StockLine,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The new level", body = StockLevel),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["stock:write"])))]
pub async fn receive(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "stock.receive";
    let scope = auth.require(STOCK_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let line = Line::try_from(&parse::<StockLine>(&body)?)?;

    let tx = db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, &body, async move |tx| {
        let level = lynerrum_stock::receive(tx, line).await?;
        Ok(StockLevel::new(line.variant, line.location, level))
    })
    .await
}

/// Sets stock aside for one buyer for 10 minutes.
#[utoipa::path(post, path = "/v1/stock/holds", tag = "stock",
    request_body = NewHold,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The stock is set aside", body = Hold),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["stock:write"])))]
pub async fn hold(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "stock.hold";
    let scope = auth.require(STOCK_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let lines = parse::<NewHold>(&body)?
        .lines
        .iter()
        .map(Line::try_from)
        .collect::<Result<Vec<_>, _>>()?;

    let tx = db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, &body, async move |tx| {
        let hold = lynerrum_stock::reserve(tx, &lines, HOLD_TIME).await?;
        Ok(Hold {
            hold_id: hold.0,
            expires_at: lynerrum_stock::hold_expiry(tx, hold).await?,
        })
    })
    .await
}

/// Gives held stock back. Repeating it is harmless.
#[utoipa::path(delete, path = "/v1/stock/holds/{hold_id}", tag = "stock",
    params(("hold_id" = Uuid, Path)),
    responses(
        (status = 204, description = "The stock is available again"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["stock:write"])))]
pub async fn release(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let scope = auth.require(STOCK_WRITE)?;
    let hold = HoldId(ids(path)?);
    let mut tx = db.tenant_tx(scope, "stock.release").await?;
    lynerrum_stock::release(&mut tx, hold).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Stock of one product in one place. All zeros if there has never been any.
#[utoipa::path(get, path = "/v1/stock/levels/{variant_id}/{location_id}", tag = "stock",
    params(("variant_id" = Uuid, Path), ("location_id" = Uuid, Path)),
    responses(
        (status = 200, description = "The level now", body = StockLevel),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["stock:read"])))]
pub async fn level(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<Json<StockLevel>, Problem> {
    let scope = auth.require(STOCK_READ)?;
    let (variant, location) = ids(path)?;
    let (variant, location) = (VariantId(variant), LocationId(location));
    let mut tx = db.tenant_tx(scope, "stock.level").await?;
    let level = lynerrum_stock::level(&mut tx, variant, location).await?;
    Ok(Json(StockLevel::new(variant, location, level)))
}

/// A place that holds stock.
#[derive(Debug, Serialize, ToSchema)]
pub struct StockLocation {
    id: Uuid,
    name: String,
    /// Six digits.
    pincode: String,
    /// The two digits that begin a GSTIN there: 27 is Maharashtra.
    state_code: String,
    /// Stock in a place that is not active is not offered to shoppers.
    active: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LocationInput {
    name: String,
    pincode: String,
    state_code: String,
    active: bool,
}

impl LocationInput {
    fn at(self, id: Uuid) -> Location {
        Location {
            id: LocationId(id),
            name: self.name,
            pincode: self.pincode,
            state_code: self.state_code,
            active: self.active,
        }
    }
}

impl From<Location> for StockLocation {
    fn from(l: Location) -> Self {
        Self {
            id: l.id.0,
            name: l.name,
            pincode: l.pincode,
            state_code: l.state_code,
            active: l.active,
        }
    }
}

/// The places that hold stock, by name.
#[utoipa::path(get, path = "/v1/locations", tag = "stock",
    responses(
        (status = 200, description = "All places", body = Vec<StockLocation>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["stock:read"])))]
pub async fn places(State(db): State<Db>, auth: Auth) -> Result<Json<Vec<StockLocation>>, Problem> {
    let scope = auth.require(STOCK_READ)?;
    let mut tx = db.tenant_tx(scope, "stock.places").await?;
    let places = lynerrum_stock::locations(&mut tx).await?;
    Ok(Json(places.into_iter().map(Into::into).collect()))
}

#[utoipa::path(post, path = "/v1/locations", tag = "stock",
    request_body = LocationInput,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The new place", body = StockLocation),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["stock:write"])))]
pub async fn create_place(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "stock.create_place";
    let scope = auth.require(STOCK_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let place = parse::<LocationInput>(&body)?.at(Uuid::now_v7());
    let tx = db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, &body, async move |tx| {
        lynerrum_stock::create_location(tx, &place).await?;
        Ok(StockLocation::from(place))
    })
    .await
}

#[utoipa::path(put, path = "/v1/locations/{id}", tag = "stock",
    request_body = LocationInput,
    params(("id" = Uuid, Path),
        ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The changed place", body = StockLocation),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["stock:write"])))]
pub async fn update_place(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "stock.update_place";
    let scope = auth.require(STOCK_WRITE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let place = parse::<LocationInput>(&body)?.at(id);
    let tx = db.tenant_tx(scope, OP).await?;
    let request = with_path(&id, &body);
    changed(
        once(tx, OP, &key, &request, async move |tx| {
            lynerrum_stock::update_location(tx, &place).await?;
            Ok(StockLocation::from(place))
        })
        .await,
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StockFilter {
    q: Option<String>,
    low: Option<String>,
    limit: Option<u32>,
    after: Option<String>,
}

/// One product in one place.
#[derive(Debug, Serialize, ToSchema)]
pub struct StockRow {
    variant_id: Uuid,
    sku: String,
    title: String,
    location_id: Uuid,
    location: String,
    available: i64,
    held: i64,
    sold: i64,
}

/// Stock of all products that were ever received, or of those that match `q`.
#[utoipa::path(get, path = "/v1/stock", tag = "stock",
    params(
        ("q" = Option<String>, Query, description = "Words, a SKU or part of one"),
        ("low" = Option<String>, Query, description = "`true` for 5 or fewer available, or a number of your own"),
        ("limit" = Option<u32>, Query, description = "1 to 100, normally 50"),
        ("after" = Option<String>, Query, description = "`next` of the page before"),
    ),
    responses(
        (status = 200, description = "One page", body = Page<StockRow>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["stock:read"])))]
pub async fn list(
    State(db): State<Db>,
    auth: Auth,
    filter: Result<Query<StockFilter>, QueryRejection>,
) -> Result<Json<Page<StockRow>>, Problem> {
    let scope = auth.require(STOCK_READ)?;
    let filter = query(filter)?;
    let limit = limit(filter.limit)?;
    let bad = |what: &str| Problem::refused("invalid_query", format!("`{what}` does not fit."));
    let low = match filter.low.as_deref() {
        None | Some("" | "false") => None,
        Some("true") => Some(LOW),
        Some(number) => Some(number.parse().map_err(|_| bad("low"))?),
    };
    let after = filter.after.as_deref().map(|cursor| {
        let (variant, location) = cursor.split_once('_')?;
        let id = |text| Uuid::parse_str(text).ok();
        Some((VariantId(id(variant)?), LocationId(id(location)?)))
    });
    let after = after
        .map(|cursor| cursor.ok_or_else(|| bad("after")))
        .transpose()?;

    let mut tx = db.tenant_tx(scope, "stock.list").await?;
    let wanted = match matching_products(&mut tx, filter.q.as_deref()).await? {
        None => None,
        Some(products) => {
            let variants = lynerrum_catalog::variants_of(&mut tx, &products).await?;
            Some(variants.into_iter().map(|v| v.id).collect::<Vec<_>>())
        }
    };
    let mut places =
        lynerrum_stock::page(&mut tx, wanted.as_deref(), low, after, limit + 1).await?;
    let more = i64::try_from(places.len()).is_ok_and(|found| found > limit);
    if more {
        places.pop();
    }
    let ids: Vec<VariantId> = places.iter().map(|p| p.variant).collect();
    let names = lynerrum_catalog::variants(&mut tx, &ids).await?;
    let next = places
        .last()
        .filter(|_| more)
        .map(|last| format!("{}_{}", last.variant, last.location));
    let items = places
        .into_iter()
        .map(|place| {
            let known = names.iter().find(|v| v.id == place.variant);
            StockRow {
                variant_id: place.variant.0,
                // Stock can be received by an application that keeps its own catalogue.
                sku: known.map(|v| v.sku.clone()).unwrap_or_default(),
                title: known.map_or_else(|| "Not in the catalogue".into(), |v| v.full_title()),
                location_id: place.location.0,
                location: place
                    .location_name
                    .unwrap_or_else(|| "Unnamed place".into()),
                available: place.level.available,
                held: place.level.held,
                sold: place.level.sold,
            }
        })
        .collect();
    Ok(Json(Page { items, next }))
}
