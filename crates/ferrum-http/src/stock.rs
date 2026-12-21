// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use ferrum_db::idempotency::{self, Begin, IdempotencyKey, Stored};
use ferrum_db::{Db, TenantTx};
use ferrum_kernel::{HoldId, LocationId, Qty, VariantId};
use ferrum_stock::{Level, Line};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::{Auth, STOCK_READ, STOCK_WRITE};
use crate::problem::Problem;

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

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Problem> {
    serde_json::from_slice(body).map_err(|error| {
        if error.is_data() {
            Problem::invalid_body(error)
        } else {
            Problem::invalid_json(&error)
        }
    })
}

fn read(body: Result<Bytes, BytesRejection>) -> Result<Bytes, Problem> {
    body.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Problem::body_too_large()
        } else {
            Problem::unreadable_body()
        }
    })
}

/// A path with something other than ids in it names nothing.
fn ids<T>(path: Result<Path<T>, PathRejection>) -> Result<T, Problem> {
    path.map(|Path(ids)| ids).map_err(|_| Problem::not_found())
}

fn idempotency_key(headers: &HeaderMap) -> Result<IdempotencyKey, Problem> {
    headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .and_then(IdempotencyKey::parse)
        .ok_or_else(Problem::idempotency_key_required)
}

/// Does `work` once for each key. A repeat gets the first answer again. If the
/// work fails, nothing is recorded and the key can be used again.
async fn once<T: Serialize>(
    mut tx: TenantTx,
    op: &'static str,
    key: &IdempotencyKey,
    request: &[u8],
    work: impl AsyncFnOnce(&mut TenantTx) -> Result<T, Problem>,
) -> Result<Response, Problem> {
    let stored = match idempotency::begin(&mut tx, op, key, request).await? {
        Begin::Replay(stored) => stored,
        Begin::Mismatch => return Err(Problem::idempotency_mismatch()),
        Begin::Fresh => {
            let done = work(&mut tx).await?;
            let stored = Stored {
                status: StatusCode::CREATED.as_u16(),
                body: serde_json::to_value(done).map_err(|error| Problem::internal(&error))?,
            };
            idempotency::finish(&mut tx, op, key, &stored).await?;
            tx.commit().await?;
            stored
        }
    };
    let status = StatusCode::from_u16(stored.status).map_err(|error| Problem::internal(&error))?;
    Ok((status, Json(stored.body)).into_response())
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
        let level = ferrum_stock::receive(tx, line).await?;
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
        let hold = ferrum_stock::reserve(tx, &lines, HOLD_TIME).await?;
        Ok(Hold {
            hold_id: hold.0,
            expires_at: ferrum_stock::hold_expiry(tx, hold).await?,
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
    ferrum_stock::release(&mut tx, hold).await?;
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
    let level = ferrum_stock::level(&mut tx, variant, location).await?;
    Ok(Json(StockLevel::new(variant, location, level)))
}
