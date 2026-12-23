// SPDX-License-Identifier: AGPL-3.0-only
//! What staff decide about organisations.

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use lynerrum_kernel::Money;
use lynerrum_trade::{
    By, Member, MemberInput, Organisation, OrganisationInput, OrganisationState, Transfer,
};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::{Auth, TRADE_READ, TRADE_WRITE};
use crate::body::{Page, idempotency_key, ids, limit, once_private, parse, query, read};
use crate::catalog::with_path;
use crate::orders::PageQuery;
use crate::problem::Problem;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrganisationQuery {
    state: Option<OrganisationState>,
    limit: Option<u32>,
    after: Option<Uuid>,
}

/// Organisations, the newest first.
#[utoipa::path(get, path = "/v1/organisations", tag = "trade",
    params(
        ("state" = Option<OrganisationState>, Query),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100),
        ("after" = Option<Uuid>, Query, description = "`next` of the page before"),
    ),
    responses(
        (status = 200, description = "One page", body = Page<Organisation>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:read"]), ("staff" = ["trade:read"])))]
pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    asked: Result<Query<OrganisationQuery>, QueryRejection>,
) -> Result<Json<Page<Organisation>>, Problem> {
    let scope = auth.require(TRADE_READ)?;
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let mut tx = state.db.tenant_tx(scope, "trade.organisations").await?;
    let (only, after) = (asked.state, asked.after);
    let found =
        lynerrum_trade::organisations(&mut tx, &state.vault, only, after, limit + 1).await?;
    let cursor = |one: &Organisation| one.id.to_string();
    Ok(Json(crate::payments::page(found, limit, cursor, |one| one)))
}

/// Opens an account for a business. Staff need a fresh sign-in, because it sets credit.
#[utoipa::path(post, path = "/v1/organisations", tag = "trade",
    request_body = OrganisationInput,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The organisation, without members", body = Organisation),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:write"]), ("staff" = ["trade:write"])))]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "trade.create";
    let scope = auth.require_fresh(TRADE_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: OrganisationInput = parse(&body)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor) = (&state.vault, auth.actor());
    let created = StatusCode::CREATED;
    once_private(tx, vault, OP, &key, &actor, &body, created, async |tx| {
        Ok(lynerrum_trade::create(tx, vault, &input).await?)
    })
    .await
}

#[utoipa::path(get, path = "/v1/organisations/{id}", tag = "trade",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The organisation", body = Organisation),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:read"]), ("staff" = ["trade:read"])))]
pub async fn one(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Organisation>, Problem> {
    let scope = auth.require(TRADE_READ)?;
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(scope, "trade.organisation").await?;
    Ok(Json(
        lynerrum_trade::organisation(&mut tx, &state.vault, id).await?,
    ))
}

/// Changes the contract: prices, credit, terms, and whether the account is open.
/// Staff need a fresh sign-in, because credit is money.
#[utoipa::path(put, path = "/v1/organisations/{id}", tag = "trade",
    request_body = OrganisationInput,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The organisation now", body = Organisation),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:write"]), ("staff" = ["trade:write"])))]
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "trade.update";
    let scope = auth.require_fresh(TRADE_WRITE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: OrganisationInput = parse(&body)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor, asked) = (&state.vault, auth.actor(), with_path(&id, &body));
    once_private(
        tx,
        vault,
        OP,
        &key,
        &actor,
        &asked,
        StatusCode::OK,
        async |tx| Ok(lynerrum_trade::update(tx, vault, id, &input).await?),
    )
    .await
}

#[utoipa::path(get, path = "/v1/organisations/{id}/members", tag = "trade",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "All members", body = Vec<Member>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:read"]), ("staff" = ["trade:read"])))]
pub async fn members(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Vec<Member>>, Problem> {
    let scope = auth.require(TRADE_READ)?;
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(scope, "trade.members").await?;
    let all = lynerrum_trade::members(&mut tx, &state.vault, By::Staff(id)).await?;
    Ok(Json(all))
}

/// Adds a person by email address, and mails them.
#[utoipa::path(post, path = "/v1/organisations/{id}/members", tag = "trade",
    request_body = MemberInput,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The member", body = Member),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:write"]), ("staff" = ["trade:write"])))]
pub async fn add_member(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "trade.add_member";
    let scope = auth.require(TRADE_WRITE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: MemberInput = parse(&body)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor, asked) = (&state.vault, auth.actor(), with_path(&id, &body));
    let created = StatusCode::CREATED;
    once_private(tx, vault, OP, &key, &actor, &asked, created, async |tx| {
        Ok(lynerrum_trade::add_member(tx, vault, By::Staff(id), &input).await?)
    })
    .await
}

/// Ends a membership. The last admin cannot be removed.
#[utoipa::path(delete, path = "/v1/organisations/{id}/members/{member_id}", tag = "trade",
    params(("id" = Uuid, Path), ("member_id" = Uuid, Path)),
    responses(
        (status = 204, description = "Not a member any more"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:write"]), ("staff" = ["trade:write"])))]
pub async fn remove_member(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let scope = auth.require(TRADE_WRITE)?;
    let (id, member) = ids(path)?;
    let mut tx = state.db.tenant_tx(scope, "trade.remove_member").await?;
    lynerrum_trade::remove_member(&mut tx, By::Staff(id), member).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreditReceived {
    amount: Money,
    /// What the bank calls the transfer. Each counts once, here and on orders together.
    #[schema(max_length = 100)]
    reference: String,
}

/// Transfers that the organisation made, the newest first.
#[utoipa::path(get, path = "/v1/organisations/{id}/payments", tag = "trade",
    params(
        ("id" = Uuid, Path),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100),
        ("after" = Option<Uuid>, Query, description = "`next` of the page before"),
    ),
    responses(
        (status = 200, description = "One page", body = Page<Transfer>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:read"]), ("staff" = ["trade:read"])))]
pub async fn payments(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    asked: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<Transfer>>, Problem> {
    let scope = auth.require(TRADE_READ)?;
    let id = ids(path)?;
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let mut tx = state.db.tenant_tx(scope, "trade.payments").await?;
    let found = lynerrum_trade::received(&mut tx, &state.vault, id, asked.after, limit + 1).await?;
    let cursor = |one: &Transfer| one.id.to_string();
    Ok(Json(crate::payments::page(found, limit, cursor, |one| one)))
}

// No Debug: the reason may name a person.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReversalInput {
    #[schema(min_length = 1, max_length = 1_000)]
    reason: String,
}

/// Takes back a payment that was typed wrongly. The ledger gets a second entry that
/// undoes the first; nothing is edited. Then record the right one, also with the same
/// reference. Staff need a fresh sign-in.
#[utoipa::path(post, path = "/v1/organisations/{id}/payments/{payment_id}/reverse", tag = "trade",
    request_body = ReversalInput,
    params(("id" = Uuid, Path), ("payment_id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The organisation now", body = Organisation),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:write"]), ("staff" = ["trade:write"])))]
pub async fn reverse(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "trade.reverse";
    let scope = auth.require_fresh(TRADE_WRITE)?;
    let (id, payment) = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let ReversalInput { reason } = parse(&body)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor) = (&state.vault, auth.actor());
    let asked = with_path(&format!("{id}/{payment}"), &body);
    let ok = StatusCode::OK;
    once_private(tx, vault, OP, &key, &actor, &asked, ok, async |tx| {
        Ok(lynerrum_trade::reverse(tx, vault, id, payment, &reason, &actor).await?)
    })
    .await
}

/// Records a transfer towards everything the organisation owes. A transfer for one
/// order is recorded with `POST /v1/orders/{id}/payment-received` instead.
/// Staff need a fresh sign-in.
#[utoipa::path(post, path = "/v1/organisations/{id}/payments", tag = "trade",
    request_body = CreditReceived,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The organisation now", body = Organisation),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["trade:write"]), ("staff" = ["trade:write"])))]
pub async fn receive(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "trade.receive";
    let scope = auth.require_fresh(TRADE_WRITE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let CreditReceived { amount, reference } = parse(&body)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor, asked) = (&state.vault, auth.actor(), with_path(&id, &body));
    let created = StatusCode::CREATED;
    once_private(tx, vault, OP, &key, &actor, &asked, created, async |tx| {
        Ok(lynerrum_trade::receive(tx, vault, id, amount, &reference, &actor).await?)
    })
    .await
}
