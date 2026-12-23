// SPDX-License-Identifier: AGPL-3.0-only
//! The journal, its seals, and webhooks.

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lynerrum_db::Db;
use lynerrum_journal::{JournalError, webhook};
use lynerrum_vault::Vault;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{Auth, REPORTS_READ, WEBHOOKS_MANAGE};
use crate::body::{Page, idempotency_key, ids, limit, once_private, parse, query, read};
use crate::payments::page;
use crate::problem::Problem;
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(
    entries,
    seals,
    key,
    list_webhooks,
    create_webhook,
    update_webhook,
    delete_webhook,
    test_webhook,
    deliveries
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/journal", get(entries))
        .route("/v1/journal/seals", get(seals))
        .route("/v1/journal/key", get(key))
        .route("/v1/webhooks", get(list_webhooks).post(create_webhook))
        .route(
            "/v1/webhooks/{webhook_id}",
            put(update_webhook).delete(delete_webhook),
        )
        .route("/v1/webhooks/{webhook_id}/test", post(test_webhook))
        .route("/v1/webhooks/{webhook_id}/deliveries", get(deliveries))
}

impl From<JournalError> for Problem {
    fn from(error: JournalError) -> Self {
        let text = format!("This cannot be done: {error}.");
        match error {
            JournalError::UnknownWebhook => Self::not_found(),
            JournalError::TooManyWebhooks => Self::conflict("too_many_webhooks", text),
            JournalError::Inactive => Self::conflict("webhook_inactive", text),
            JournalError::BadEvents => Self::refused("invalid_events", text),
            JournalError::Url(_) => Self::refused("invalid_url", text),
            JournalError::Db(error) => error.into(),
            JournalError::Refused(_) | JournalError::Vault(_) => Self::internal(&error),
        }
    }
}

/// Something that happened.
#[derive(Debug, Serialize, ToSchema)]
pub struct JournalEntry {
    /// Its place in the sealed chain. Null for a few seconds, until it is sealed.
    #[schema(required)]
    seq: Option<i64>,
    #[serde(serialize_with = "time::serde::rfc3339::serialize")]
    #[schema(value_type = String, format = DateTime)]
    at: OffsetDateTime,
    kind: String,
    entity_id: Uuid,
    #[schema(value_type = Object)]
    data: Value,
    sealed: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryQuery {
    entity_id: Option<Uuid>,
    after: Option<i64>,
    limit: Option<u32>,
}

/// What happened in the shop, the newest first.
#[utoipa::path(get, path = "/v1/journal", tag = "journal",
    params(
        ("entity_id" = Option<Uuid>, Query, description = "Only what happened to this order, product and so on"),
        ("after" = Option<i64>, Query), ("limit" = Option<u32>, Query, minimum = 1, maximum = 100),
    ),
    responses(
        (status = 200, description = "One page", body = Page<JournalEntry>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:read"])))]
pub async fn entries(
    State(db): State<Db>,
    auth: Auth,
    asked: Result<Query<EntryQuery>, QueryRejection>,
) -> Result<Json<Page<JournalEntry>>, Problem> {
    let scope = auth.require(REPORTS_READ)?;
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let mut tx = db.tenant_tx(scope, "journal.entries").await?;
    let found = lynerrum_journal::entries(&mut tx, asked.entity_id, asked.after, limit + 1).await?;
    let show = |entry: lynerrum_journal::Entry| JournalEntry {
        sealed: entry.seq.is_some(),
        seq: entry.seq,
        at: entry.at,
        kind: entry.kind,
        entity_id: entry.entity_id,
        data: entry.data,
    };
    Ok(Json(page(found, limit, |e| e.position.to_string(), show)))
}

/// A signature over a run of entries and over the seal before it.
#[derive(Debug, Serialize, ToSchema)]
pub struct JournalSeal {
    seal_no: i64,
    first_seq: i64,
    last_seq: i64,
    hash: String,
    previous_hash: String,
    #[schema(format = DateTime)]
    sealed_at: String,
    signature: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealQuery {
    after: Option<i64>,
    limit: Option<u32>,
}

/// The seals, the newest first. Keep the newest hash somewhere else: it shows later
/// whether the end of the journal was cut off.
#[utoipa::path(get, path = "/v1/journal/seals", tag = "journal",
    params(("after" = Option<i64>, Query), ("limit" = Option<u32>, Query, minimum = 1, maximum = 100)),
    responses(
        (status = 200, description = "One page", body = Page<JournalSeal>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:read"])))]
pub async fn seals(
    State(db): State<Db>,
    auth: Auth,
    asked: Result<Query<SealQuery>, QueryRejection>,
) -> Result<Json<Page<JournalSeal>>, Problem> {
    let scope = auth.require(REPORTS_READ)?;
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let mut tx = db.tenant_tx(scope, "journal.seals").await?;
    let found = lynerrum_journal::seals(&mut tx, asked.after, limit + 1).await?;
    let show = |seal: lynerrum_journal::Seal| JournalSeal {
        seal_no: seal.seal_no,
        first_seq: seal.first_seq,
        last_seq: seal.last_seq,
        hash: seal.hash,
        previous_hash: seal.previous_hash,
        sealed_at: seal.sealed_at,
        signature: seal.signature,
    };
    Ok(Json(page(found, limit, |s| s.seal_no.to_string(), show)))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct JournalKey {
    #[schema(value_type = String)]
    algorithm: &'static str,
    /// Base64url without padding.
    public_key: String,
}

/// The key that the seals are signed with.
#[utoipa::path(get, path = "/v1/journal/key", tag = "journal",
    responses(
        (status = 200, description = "The public key", body = JournalKey),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:read"])))]
pub async fn key(State(vault): State<Vault>, auth: Auth) -> Result<Json<JournalKey>, Problem> {
    let scope = auth.require(REPORTS_READ)?;
    let key = lynerrum_journal::public_key(&vault.tenant(scope.tenant()))?;
    Ok(Json(JournalKey {
        algorithm: "Ed25519",
        public_key: URL_SAFE_NO_PAD.encode(key),
    }))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Webhook {
    id: Uuid,
    url: String,
    events: Vec<String>,
    active: bool,
    #[schema(required)]
    last_status: Option<i32>,
    /// Failed attempts since the last one that worked.
    failures: i32,
}

impl From<webhook::Webhook> for Webhook {
    fn from(webhook: webhook::Webhook) -> Self {
        Self {
            id: webhook.id,
            url: webhook.url,
            events: webhook.events,
            active: webhook.active,
            last_status: webhook.last_status,
            failures: webhook.failures,
        }
    }
}

// No Debug: it holds the secret.
#[derive(Serialize, ToSchema)]
pub struct NewWebhook {
    webhook: Webhook,
    /// Shown this once. It checks the `lynerrum-signature` header.
    secret: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookInput {
    /// Begins with https:// and leads to the public internet.
    #[schema(max_length = 2048)]
    url: String,
    #[schema(min_items = 1)]
    events: Vec<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookChange {
    #[schema(max_length = 2048)]
    url: String,
    #[schema(min_items = 1)]
    events: Vec<String>,
    active: bool,
}

/// The shop's webhooks.
#[utoipa::path(get, path = "/v1/webhooks", tag = "webhooks",
    responses(
        (status = 200, description = "All of them, at most 20", body = [Webhook]),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["webhooks:manage"])))]
pub async fn list_webhooks(
    State(db): State<Db>,
    auth: Auth,
) -> Result<Json<Vec<Webhook>>, Problem> {
    let scope = auth.require(WEBHOOKS_MANAGE)?;
    let mut tx = db.tenant_tx(scope, "webhooks.list").await?;
    let found = webhook::list(&mut tx).await?;
    Ok(Json(found.into_iter().map(Webhook::from).collect()))
}

/// Adds a webhook. The answer has its secret, which cannot be read again.
#[utoipa::path(post, path = "/v1/webhooks", tag = "webhooks",
    request_body = WebhookInput,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The webhook and its secret", body = NewWebhook),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["webhooks:manage"])))]
pub async fn create_webhook(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "webhooks.create";
    let scope = auth.require_fresh(WEBHOOKS_MANAGE)?;
    let idempotency = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: WebhookInput = parse(&body)?;
    let vault = state.vault.tenant(scope.tenant());
    let client = state.settings.outbound.clone();
    let actor = auth.staff().map(|staff| staff.0);
    let tx = state.db.tenant_tx(scope, OP).await?;
    once_private(
        tx,
        &state.vault,
        OP,
        &idempotency,
        WEBHOOKS_MANAGE,
        &body,
        StatusCode::CREATED,
        async move |tx| {
            let (webhook, secret) =
                webhook::create(tx, &vault, &client, &input.url, &input.events, actor).await?;
            Ok(NewWebhook {
                webhook: webhook.into(),
                secret,
            })
        },
    )
    .await
}

/// Changes a webhook. Its secret stays the same.
#[utoipa::path(put, path = "/v1/webhooks/{webhook_id}", tag = "webhooks",
    request_body = WebhookChange,
    params(
        ("webhook_id" = Uuid, Path),
        ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters"),
    ),
    responses(
        (status = 200, description = "The webhook now", body = Webhook),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["webhooks:manage"])))]
pub async fn update_webhook(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "webhooks.update";
    let scope = auth.require_fresh(WEBHOOKS_MANAGE)?;
    let id = ids(path)?;
    let idempotency = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: WebhookChange = parse(&body)?;
    let client = state.settings.outbound.clone();
    let actor = auth.staff().map(|staff| staff.0);
    // The same key and body for another webhook is another request.
    let request = [id.as_bytes().as_slice(), &body].concat();
    let tx = state.db.tenant_tx(scope, OP).await?;
    once_private(
        tx,
        &state.vault,
        OP,
        &idempotency,
        WEBHOOKS_MANAGE,
        &request,
        StatusCode::OK,
        async move |tx| {
            let changed = webhook::update(
                tx,
                &client,
                id,
                &input.url,
                &input.events,
                input.active,
                actor,
            )
            .await?;
            Ok(Webhook::from(changed))
        },
    )
    .await
}

/// Deletes a webhook, with its secret and its log.
#[utoipa::path(delete, path = "/v1/webhooks/{webhook_id}", tag = "webhooks",
    params(("webhook_id" = Uuid, Path)),
    responses(
        (status = 204, description = "It is gone"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["webhooks:manage"])))]
pub async fn delete_webhook(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let scope = auth.require(WEBHOOKS_MANAGE)?;
    let id = ids(path)?;
    let mut tx = db.tenant_tx(scope, "webhooks.delete").await?;
    webhook::delete(&mut tx, id, auth.staff().map(|staff| staff.0)).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct QueuedTest {
    delivery_id: Uuid,
}

/// Sends a message of kind `webhook.test` within seconds. The deliveries show how it
/// went.
#[utoipa::path(post, path = "/v1/webhooks/{webhook_id}/test", tag = "webhooks",
    params(("webhook_id" = Uuid, Path)),
    responses(
        (status = 201, description = "It will be sent", body = QueuedTest),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["webhooks:manage"])))]
pub async fn test_webhook(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Response, Problem> {
    let scope = auth.require(WEBHOOKS_MANAGE)?;
    let id = ids(path)?;
    let mut tx = db.tenant_tx(scope, "webhooks.test").await?;
    let delivery_id = webhook::queue_test(&mut tx, id).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(QueuedTest { delivery_id })).into_response())
}

/// One message to one webhook.
#[derive(Debug, Serialize, ToSchema)]
pub struct WebhookDelivery {
    /// The receiver sees it as `lynerrum-event-id`.
    id: Uuid,
    kind: String,
    /// `queued`, `done`, or `dead` when Lynerrum has given up.
    state: String,
    tries: i32,
    #[schema(required)]
    last_status: Option<i32>,
    #[schema(required)]
    last_error: Option<String>,
    #[serde(serialize_with = "time::serde::rfc3339::serialize")]
    #[schema(value_type = String, format = DateTime)]
    created_at: OffsetDateTime,
    #[serde(serialize_with = "time::serde::rfc3339::option::serialize")]
    #[schema(value_type = Option<String>, format = DateTime, required)]
    next_try_at: Option<OffsetDateTime>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryQuery {
    after: Option<Uuid>,
    limit: Option<u32>,
}

/// What was sent to a webhook, the newest first.
#[utoipa::path(get, path = "/v1/webhooks/{webhook_id}/deliveries", tag = "webhooks",
    params(
        ("webhook_id" = Uuid, Path),
        ("after" = Option<Uuid>, Query), ("limit" = Option<u32>, Query, minimum = 1, maximum = 100),
    ),
    responses(
        (status = 200, description = "One page", body = Page<WebhookDelivery>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["webhooks:manage"])))]
pub async fn deliveries(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    asked: Result<Query<DeliveryQuery>, QueryRejection>,
) -> Result<Json<Page<WebhookDelivery>>, Problem> {
    let scope = auth.require(WEBHOOKS_MANAGE)?;
    let id = ids(path)?;
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let mut tx = db.tenant_tx(scope, "webhooks.deliveries").await?;
    let found = webhook::deliveries(&mut tx, id, asked.after, limit + 1).await?;
    let show = |d: webhook::Delivery| WebhookDelivery {
        id: d.id,
        kind: d.kind,
        state: d.state,
        tries: d.tries,
        last_status: d.last_status,
        last_error: d.last_error,
        created_at: d.created_at,
        next_try_at: d.next_try_at,
    };
    Ok(Json(page(found, limit, |d| d.id.to_string(), show)))
}
