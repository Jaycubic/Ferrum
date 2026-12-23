// SPDX-License-Identifier: AGPL-3.0-only
//! Rules that a tenant adds.

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use lynerrum_db::Db;
use lynerrum_extensions::{
    Cart, CartLine, Extension, ExtensionError, Hook, MAX_LINES, MAX_WASM, NewExtension, OnError,
};
use lynerrum_kernel::{Currency, Money, Qty, VariantId};
use lynerrum_tenancy::limits::{self, Module};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{Auth, EXTENSIONS_MANAGE};
use crate::body::{idempotency_key, ids, once, parse, read};
use crate::limit::{TENANT_TRIAL, TENANT_UPLOAD};
use crate::problem::Problem;
use crate::state::AppState;
use crate::storefront::{changed, query};

#[derive(OpenApi)]
#[openapi(paths(list, add, change, remove, try_out))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/extensions",
            get(list).merge(post(add).layer(DefaultBodyLimit::max(MAX_WASM))),
        )
        .route("/v1/extensions/{id}", put(change).delete(remove))
        .route("/v1/extensions/{id}/try", post(try_out))
}

impl From<ExtensionError> for Problem {
    fn from(error: ExtensionError) -> Self {
        match error {
            ExtensionError::Invalid(reason) => Self::invalid_body(reason),
            ExtensionError::Refused(fault) => Self::refused(
                "extension_refused",
                format!("The module was refused: {fault}."),
            ),
            ExtensionError::NotFound => Self::not_found(),
            ExtensionError::NameTaken => {
                Self::conflict("name_taken", "An extension with this name exists.")
            }
            error @ ExtensionError::TooMany(_) => {
                Self::conflict("too_many_extensions", format!("There are enough: {error}."))
            }
            ExtensionError::Busy => Self::busy(),
            ExtensionError::Db(error) => error.into(),
        }
    }
}

/// All extensions of the shop, oldest first.
#[utoipa::path(get, path = "/v1/extensions", tag = "extensions",
    responses(
        (status = 200, description = "The extensions", body = Vec<Extension>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["extensions:manage"])))]
pub async fn list(State(db): State<Db>, auth: Auth) -> Result<Json<Vec<Extension>>, Problem> {
    let scope = auth.require(EXTENSIONS_MANAGE)?;
    let mut tx = db.tenant_tx(scope, "extension.list").await?;
    Ok(Json(lynerrum_extensions::list(&mut tx).await?))
}

fn word<T: for<'a> Deserialize<'a>>(name: &str, value: String) -> Result<T, Problem> {
    serde_json::from_value(Value::String(value))
        .map_err(|_| Problem::refused("invalid_query", format!("`{name}` is not a known value.")))
}

/// Adds an extension, switched off. The body is the `.wasm` file, of 1 MB at most.
/// Staff need a sign-in of the last ten minutes.
#[utoipa::path(post, path = "/v1/extensions", tag = "extensions",
    request_body(content = Vec<u8>, content_type = "application/wasm"),
    params(
        ("name" = String, Query, description = "1 to 60 characters"),
        ("hook" = Hook, Query),
        ("on_error" = Option<OnError>, Query, description = "Only for `validate`. The default is `refuse`"),
        ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters"),
    ),
    responses(
        (status = 201, description = "The extension", body = Extension),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["extensions:manage"])))]
pub async fn add(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
    uri: Uri,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "extension.add";
    let scope = auth.require_fresh(EXTENSIONS_MANAGE)?;
    let key = idempotency_key(&headers)?;
    let [name, hook, on_error] = query(&uri, ["name", "hook", "on_error"])?;
    let missing = || Problem::refused("invalid_query", "`name` and `hook` are required.");
    let name = name.ok_or_else(missing)?;
    let hook: Hook = word("hook", hook.ok_or_else(missing)?)?;
    let on_error: Option<OnError> = on_error.map(|v| word("on_error", v)).transpose()?;
    let body = body.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ExtensionError::Refused(lynerrum_extensions::Fault::TooLarge).into()
        } else {
            Problem::unreadable_body()
        }
    })?;
    // The query is part of the request, so it is part of what a repeat must match.
    let request = [uri.query().unwrap_or_default().as_bytes(), b"\n", &body].concat();
    state.limits.check(TENANT_UPLOAD, scope.tenant())?;
    // Before the module is checked, which takes processor time.
    let mut tx = state.db.tenant_tx(scope, "extension.plan").await?;
    limits::needs(&mut tx, Module::Extensions).await?;
    tx.commit().await?;
    let module = lynerrum_extensions::check(body.to_vec()).await?;

    let tx = state.db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, &request, async move |tx| {
        let new = NewExtension {
            name: &name,
            hook,
            on_error,
        };
        Ok(lynerrum_extensions::create(tx, &new, &module).await?)
    })
    .await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ExtensionChange {
    active: bool,
    /// Only `validate` may `refuse`. Left out, it stays as it is.
    on_error: Option<OnError>,
}

/// Switches an extension on or off, and forgets its last error. Staff need a sign-in of
/// the last ten minutes.
#[utoipa::path(put, path = "/v1/extensions/{id}", tag = "extensions",
    request_body = ExtensionChange,
    params(("id" = Uuid, Path),
        ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The extension", body = Extension),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["extensions:manage"])))]
pub async fn change(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "extension.change";
    let scope = auth.require_fresh(EXTENSIONS_MANAGE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let wanted: ExtensionChange = parse(&body)?;
    let request = [id.as_bytes(), body.as_ref()].concat();
    let tx = db.tenant_tx(scope, OP).await?;
    let response = once(tx, OP, &key, &request, async move |tx| {
        if wanted.active {
            limits::needs(tx, Module::Extensions).await?;
        }
        Ok(lynerrum_extensions::update(tx, id, wanted.active, wanted.on_error).await?)
    })
    .await?;
    Ok(changed(response))
}

#[utoipa::path(delete, path = "/v1/extensions/{id}", tag = "extensions",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "It is gone"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["extensions:manage"])))]
pub async fn remove(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let scope = auth.require_fresh(EXTENSIONS_MANAGE)?;
    let id = ids(path)?;
    let mut tx = db.tenant_tx(scope, "extension.remove").await?;
    lynerrum_extensions::delete(&mut tx, id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A made-up cart. Prices come from the caller, so a rule can be tried for prices
/// that do not exist yet.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ExtensionTrial {
    #[schema(min_items = 1, max_items = 200)]
    lines: Vec<TrialLine>,
    coupon: Option<String>,
    pincode: Option<String>,
    shipping: Option<Money>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TrialLine {
    variant_id: Uuid,
    #[serde(default)]
    sku: String,
    #[schema(minimum = 1, maximum = 1_000_000)]
    quantity: u32,
    unit: Money,
}

impl TryFrom<ExtensionTrial> for Cart {
    type Error = Problem;

    fn try_from(trial: ExtensionTrial) -> Result<Self, Problem> {
        if trial.lines.is_empty() || trial.lines.len() > MAX_LINES {
            return Err(Problem::invalid_body(format!(
                "`lines` must have 1 to {MAX_LINES} entries"
            )));
        }
        let long = |text: &Option<String>| text.as_ref().is_some_and(|t| t.len() > 100);
        if long(&trial.coupon)
            || long(&trial.pincode)
            || trial.lines.iter().any(|line| line.sku.len() > 100)
        {
            return Err(Problem::invalid_body(
                "a text is longer than 100 characters",
            ));
        }
        let lines = trial
            .lines
            .into_iter()
            .map(|line| {
                let quantity = Qty::new(line.quantity).ok_or_else(|| {
                    Problem::invalid_body(format!("`quantity` must be from 1 to {}", Qty::MAX))
                })?;
                Ok(CartLine {
                    variant: VariantId(line.variant_id),
                    sku: line.sku,
                    quantity,
                    unit: line.unit,
                    total: line.unit.times(quantity).map_err(Problem::invalid_body)?,
                })
            })
            .collect::<Result<Vec<_>, Problem>>()?;
        Ok(Self {
            currency: lines
                .first()
                .map_or(Currency::INR, |line| line.unit.currency()),
            lines,
            coupon: trial.coupon,
            pincode: trial.pincode,
            shipping: trial.shipping,
        })
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TrialResult {
    /// The answer of the extension, if it was JSON.
    #[schema(value_type = Option<Object>)]
    output: Option<Value>,
    fuel_used: u64,
    /// Why Lynerrum would not use this answer.
    error: Option<String>,
}

/// Runs an extension with a made-up cart. Nothing is changed. It answers 503 `busy` while
/// the shop's extensions run for a buyer.
#[utoipa::path(post, path = "/v1/extensions/{id}/try", tag = "extensions",
    request_body = ExtensionTrial,
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "What happened", body = TrialResult),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["extensions:manage"])))]
pub async fn try_out(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<TrialResult>, Problem> {
    let scope = auth.require(EXTENSIONS_MANAGE)?;
    let id = ids(path)?;
    let cart = Cart::try_from(parse::<ExtensionTrial>(&read(body)?)?)?;
    state.limits.check(TENANT_TRIAL, scope.tenant())?;
    // The transaction ends here: a trial holds no connection.
    let extension = {
        let mut tx = state.db.tenant_tx(scope, "extension.try").await?;
        limits::needs(&mut tx, Module::Extensions).await?;
        lynerrum_extensions::load(&mut tx, id).await?
    };
    let trial = lynerrum_extensions::try_out(&extension, &cart).await?;
    Ok(Json(TrialResult {
        output: trial.output,
        fuel_used: trial.fuel_used,
        error: trial.error.map(|fault| fault.to_string()),
    }))
}
