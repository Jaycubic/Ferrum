// SPDX-License-Identifier: AGPL-3.0-only
//! What the shop's staff see and do.

use std::collections::BTreeMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use lynerrum_db::{TenantScope, TenantTx};
use lynerrum_identity::staff;
use lynerrum_kernel::Money;
use lynerrum_orders::invoice::Invoice;
use lynerrum_orders::{
    Audience, Decision, Event, Filter, Order, OrderState, Parcel, RefundRequest, Return,
    ReturnState,
};
use lynerrum_vault::Vault;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::buyer::{NewReturn, Units, orders, the_credit_notes, the_invoice, units};
use super::{asked, one};
use crate::auth::{Auth, CUSTOMERS_READ, ORDERS_READ, ORDERS_REFUND, ORDERS_WRITE};
use crate::body::{Page, idempotency_key, ids, limit, once_private, parse, query, read};
use crate::problem::Problem;
use crate::state::AppState;

/// Whoever packs orders needs the address, and whoever may read customers can look it
/// up. Others see an order without its buyer.
fn audience(auth: &Auth) -> Audience {
    let personal = auth.require(CUSTOMERS_READ).is_ok() || auth.require(ORDERS_WRITE).is_ok();
    Audience::Staff { personal }
}

/// Puts names in the place of ids.
async fn name_actors(
    tx: &mut TenantTx,
    vault: &Vault,
    events: impl Iterator<Item = &mut Event>,
) -> Result<(), Problem> {
    let staff: BTreeMap<String, String> = staff::list(tx, vault)
        .await?
        .into_iter()
        .map(|one| (one.id.0.to_string(), one.name))
        .collect();
    for event in events {
        let (kind, id) = event.actor.split_once(':').unwrap_or((&event.actor, ""));
        event.actor = match kind {
            "staff" => staff.get(id).map_or("Staff", String::as_str),
            "key" => "A program",
            "supplier" => "A supplier",
            "shopper" | "customer" => "The buyer",
            _ => "Lynerrum",
        }
        .to_owned();
    }
    Ok(())
}

async fn show(
    tx: &mut TenantTx,
    vault: &Vault,
    id: Uuid,
    audience: Audience,
) -> Result<Order, Problem> {
    let mut order = one(tx, vault, id, audience).await?;
    name_actors(tx, vault, order.events.iter_mut()).await?;
    Ok(order)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderQuery {
    state: Option<OrderState>,
    q: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    from: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    to: Option<OffsetDateTime>,
    #[serde(default)]
    refused_refunds: bool,
    limit: Option<u32>,
    after: Option<Uuid>,
}

/// Orders, the newest first.
#[utoipa::path(get, path = "/v1/orders", tag = "orders",
    params(
        ("state" = Option<OrderState>, Query),
        ("q" = Option<String>, Query, description = "The beginning of a number, or a whole email address"),
        ("from" = Option<String>, Query, description = "Placed at this time or later"),
        ("to" = Option<String>, Query, description = "Placed before this time"),
        ("refused_refunds" = Option<bool>, Query, description = "Only orders with a refund that the gateway refused and nobody asked for again"),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100), ("after" = Option<Uuid>, Query),
    ),
    responses(
        (status = 200, description = "One page", body = Page<Order>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:read"])))]
pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    asked: Result<Query<OrderQuery>, QueryRejection>,
) -> Result<Json<Page<Order>>, Problem> {
    let scope = auth.require(ORDERS_READ)?;
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    if asked.q.as_ref().is_some_and(|q| q.len() > 254) {
        return Err(Problem::refused("invalid_query", "`q` is too long."));
    }
    let audience = audience(&auth);
    if asked.q.as_ref().is_some_and(|q| q.contains('@'))
        && audience == (Audience::Staff { personal: false })
    {
        // Otherwise the answer would tell who is a customer.
        return Err(Problem::forbidden(CUSTOMERS_READ));
    }
    let filter = Filter {
        owner: None,
        state: asked.state,
        q: asked.q,
        from: asked.from,
        to: asked.to,
        refused_refunds: asked.refused_refunds,
        after: asked.after,
    };
    let mut tx = state.db.tenant_tx(scope, "orders.list").await?;
    let mut page = orders(&mut tx, &state.vault, &filter, limit, audience).await?;
    let events = page.items.iter_mut().flat_map(|order| &mut order.events);
    name_actors(&mut tx, &state.vault, events).await?;
    Ok(Json(page))
}

/// How many orders are in each state.
#[utoipa::path(get, path = "/v1/orders/counts", tag = "orders",
    responses(
        (status = 200, description = "Every state, also those without orders", body = BTreeMap<String, i64>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:read"])))]
pub async fn counts(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<BTreeMap<&'static str, i64>>, Problem> {
    let scope = auth.require(ORDERS_READ)?;
    let mut tx = state.db.tenant_tx(scope, "orders.counts").await?;
    Ok(Json(lynerrum_orders::counts(&mut tx).await?))
}

/// One order.
#[utoipa::path(get, path = "/v1/orders/{id}", tag = "orders",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The order", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:read"])))]
pub async fn order(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Order>, Problem> {
    let scope = auth.require(ORDERS_READ)?;
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(scope, "orders.get").await?;
    Ok(Json(
        show(&mut tx, &state.vault, id, audience(&auth)).await?,
    ))
}

/// Changes an order once for each key, and answers with the order.
#[allow(clippy::too_many_arguments)]
async fn act(
    state: &AppState,
    auth: &Auth,
    scope: &TenantScope,
    (op, status): (&'static str, StatusCode),
    headers: &HeaderMap,
    id: Uuid,
    body: &[u8],
    work: impl AsyncFnOnce(&mut TenantTx, &Vault, &str) -> Result<(), Problem>,
) -> Result<Response, Problem> {
    let key = idempotency_key(headers)?;
    let tx = state.db.tenant_tx(scope, op).await?;
    let vault = &state.vault;
    let actor = auth.actor();
    let request = asked(&id.to_string(), body);
    once_private(tx, vault, op, &key, &actor, &request, status, async |tx| {
        work(tx, vault, &actor).await?;
        show(tx, vault, id, audience(auth)).await
    })
    .await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewShipment {
    #[schema(max_length = 80)]
    carrier: String,
    #[schema(required, max_length = 80)]
    tracking: Option<String>,
    #[schema(min_items = 1)]
    lines: Vec<Units>,
}

/// Sends part or all of an order.
#[utoipa::path(post, path = "/v1/orders/{id}/shipments", tag = "orders",
    request_body = NewShipment,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The order now", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:write"])))]
pub async fn dispatch(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let scope = auth.require(ORDERS_WRITE)?;
    let id = ids(path)?;
    let body = read(body)?;
    let input: NewShipment = parse(&body)?;
    let parcel = Parcel {
        shipment: Uuid::now_v7(),
        carrier: input.carrier,
        tracking: input.tracking,
        lines: units(&input.lines)?,
    };
    let op = ("orders.dispatch", StatusCode::CREATED);
    act(
        &state,
        &auth,
        scope,
        op,
        &headers,
        id,
        &body,
        async |tx, vault, actor| Ok(lynerrum_orders::dispatch(tx, vault, id, &parcel, actor).await?),
    )
    .await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Delivered {
    shipment_id: Uuid,
}

/// Records that a parcel arrived. With cash on delivery the last one means that the
/// money came too.
#[utoipa::path(post, path = "/v1/orders/{id}/deliver", tag = "orders",
    request_body = Delivered,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The order now", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:write"])))]
pub async fn deliver(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let scope = auth.require(ORDERS_WRITE)?;
    let id = ids(path)?;
    let body = read(body)?;
    let Delivered { shipment_id } = parse(&body)?;
    let op = ("orders.deliver", StatusCode::OK);
    act(
        &state,
        &auth,
        scope,
        op,
        &headers,
        id,
        &body,
        async |tx, vault, actor| {
            Ok(lynerrum_orders::deliver(tx, vault, id, shipment_id, actor).await?)
        },
    )
    .await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Reason {
    /// The buyer reads it.
    #[schema(min_length = 1, max_length = 1_000)]
    reason: String,
}

/// Cancels an order of which nothing was sent. Units go back on sale and money goes
/// back to the buyer.
#[utoipa::path(post, path = "/v1/orders/{id}/cancel", tag = "orders",
    request_body = Reason,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The order now", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:write"])))]
pub async fn cancel(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let scope = auth.require(ORDERS_WRITE)?;
    let id = ids(path)?;
    let body = read(body)?;
    let Reason { reason } = parse(&body)?;
    let op = ("orders.cancel", StatusCode::OK);
    act(
        &state,
        &auth,
        scope,
        op,
        &headers,
        id,
        &body,
        async |tx, vault, actor| {
            Ok(lynerrum_orders::cancel(tx, vault, id, Some(&reason), actor).await?)
        },
    )
    .await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewRefund {
    amount: Money,
    #[schema(min_length = 1, max_length = 1_000)]
    reason: String,
    /// Puts all units back on sale. Only with everything that is left to refund.
    restock: bool,
    /// From `refused_refunds` of the order. Leave it out for the payment that settled
    /// the order.
    payment_id: Option<Uuid>,
}

/// Returns money for a reason other than a return, or asks again for a refund that the
/// gateway refused, also of a cancelled order.
#[utoipa::path(post, path = "/v1/orders/{id}/refunds", tag = "orders",
    request_body = NewRefund,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The order now. A gateway needs some time to return the money", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:refund"])))]
pub async fn refund(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let scope = auth.require_fresh(ORDERS_REFUND)?;
    let id = ids(path)?;
    let body = read(body)?;
    let input: NewRefund = parse(&body)?;
    let request = RefundRequest {
        refund: Uuid::now_v7(),
        payment: input.payment_id,
        amount: input.amount,
        reason: input.reason,
        restock: input.restock,
        staff: auth.staff().map(|staff| staff.0),
    };
    let op = ("orders.refund", StatusCode::CREATED);
    act(
        &state,
        &auth,
        scope,
        op,
        &headers,
        id,
        &body,
        async |tx, vault, actor| Ok(lynerrum_orders::refund(tx, vault, id, &request, actor).await?),
    )
    .await
}

#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MoneyReceived {
    /// What the bank calls the transfer. Needed for an order that an organisation
    /// bought on account, and only for that.
    #[schema(max_length = 100)]
    reference: Option<String>,
}

/// Records that the money for an order on credit, or for cash on delivery, is here.
/// The body may be left out for cash on delivery. A transfer that was recorded for
/// the organisation already answers 409 `reference_used`.
/// Staff need a fresh sign-in.
#[utoipa::path(post, path = "/v1/orders/{id}/payment-received", tag = "orders",
    request_body = Option<MoneyReceived>,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The order now", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:write"])))]
pub async fn payment_received(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let scope = auth.require_fresh(ORDERS_WRITE)?;
    let id = ids(path)?;
    let body = read(body)?;
    let input = if body.is_empty() {
        MoneyReceived::default()
    } else {
        parse(&body)?
    };
    let reference = input.reference.as_deref();
    let op = ("orders.payment_received", StatusCode::OK);
    act(
        &state,
        &auth,
        scope,
        op,
        &headers,
        id,
        &body,
        async |tx, vault, actor| {
            Ok(lynerrum_trade::receive_for_order(tx, vault, id, reference, actor).await?)
        },
    )
    .await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Note {
    #[schema(min_length = 1, max_length = 1_000)]
    text: String,
}

/// Adds a note to the list of events. The buyer never sees it.
#[utoipa::path(post, path = "/v1/orders/{id}/notes", tag = "orders",
    request_body = Note,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The order now", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:write"])))]
pub async fn note(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let scope = auth.require(ORDERS_WRITE)?;
    let id = ids(path)?;
    let body = read(body)?;
    let Note { text } = parse(&body)?;
    let op = ("orders.note", StatusCode::CREATED);
    act(
        &state,
        &auth,
        scope,
        op,
        &headers,
        id,
        &body,
        async |tx, vault, actor| Ok(lynerrum_orders::note(tx, vault, id, &text, actor).await?),
    )
    .await
}

/// Starts a return for goods that came back, also after the buyer's time is over.
#[utoipa::path(post, path = "/v1/orders/{id}/returns", tag = "orders",
    request_body = NewReturn,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The order now", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:write"])))]
pub async fn request_return(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let scope = auth.require(ORDERS_WRITE)?;
    let id = ids(path)?;
    let body = read(body)?;
    let input: NewReturn = parse(&body)?;
    let units = units(&input.lines)?;
    let op = ("orders.return", StatusCode::CREATED);
    act(
        &state,
        &auth,
        scope,
        op,
        &headers,
        id,
        &body,
        async |tx, vault, actor| {
            let new = Uuid::now_v7();
            let reason = &input.reason;
            lynerrum_orders::request_return(tx, vault, id, new, &units, reason, actor, true)
                .await?;
            Ok(())
        },
    )
    .await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReturnQuery {
    state: Option<ReturnState>,
    limit: Option<u32>,
    after: Option<Uuid>,
}

/// A return, with the order it belongs to.
#[derive(Debug, Serialize, ToSchema)]
pub struct ReturnRow {
    #[serde(flatten)]
    one: Return,
    order_id: Uuid,
    order_number: String,
}

impl ReturnRow {
    fn new((mut one, order_id, order_number): (Return, Uuid, String), personal: bool) -> Self {
        if !personal {
            // Free text can name anybody.
            one.reason.clear();
        }
        Self {
            one,
            order_id,
            order_number,
        }
    }
}

/// Returns, the newest first.
#[utoipa::path(get, path = "/v1/returns", tag = "orders",
    params(
        ("state" = Option<ReturnState>, Query),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100), ("after" = Option<Uuid>, Query),
    ),
    responses(
        (status = 200, description = "One page", body = Page<ReturnRow>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:read"])))]
pub async fn returns(
    State(state): State<AppState>,
    auth: Auth,
    asked: Result<Query<ReturnQuery>, QueryRejection>,
) -> Result<Json<Page<ReturnRow>>, Problem> {
    let scope = auth.require(ORDERS_READ)?;
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let personal = audience(&auth) == (Audience::Staff { personal: true });
    let mut tx = state.db.tenant_tx(scope, "orders.returns").await?;
    let found =
        lynerrum_orders::list_returns(&mut tx, &state.vault, asked.state, asked.after, limit + 1)
            .await?;
    Ok(Json(crate::payments::page(
        found,
        limit,
        |row| row.0.id.to_string(),
        |row| ReturnRow::new(row, personal),
    )))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReturnStep {
    /// `approved` or `rejected`, then `received`, then `refunded`.
    state: ReturnState,
    /// With `refunded`: how much to return. Leave it out only if there is nothing to
    /// return: the order was free, its money went back already, or nobody has paid and
    /// everything came back.
    refund: Option<Money>,
    /// With `received`: false if the goods cannot be sold again. Normally true.
    restock: Option<bool>,
}

/// Takes a return one step further. To refund, the caller also needs the permission
/// for refunds, and staff a fresh sign-in.
#[utoipa::path(put, path = "/v1/returns/{id}", tag = "orders",
    request_body = ReturnStep,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The return now", body = Return),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:write", "orders:refund"])))]
pub async fn decide(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "orders.return_step";
    let scope = auth.require(ORDERS_WRITE)?;
    let id = ids(path)?;
    let body = read(body)?;
    let input: ReturnStep = parse(&body)?;
    let decision = match (input.state, input.refund, input.restock) {
        (ReturnState::Approved, None, None) => Decision::Approve,
        (ReturnState::Rejected, None, None) => Decision::Reject,
        (ReturnState::Received, None, restock) => Decision::Receive {
            restock: restock.unwrap_or(true),
        },
        (ReturnState::Refunded, amount, None) => {
            auth.require_fresh(ORDERS_REFUND)?;
            Decision::Refund {
                amount,
                staff: auth.staff().map(|staff| staff.0),
            }
        }
        _ => {
            return Err(Problem::invalid_body(
                "`refund` goes only with `refunded` and `restock` only with `received`, and \
                 nobody can go back to `requested`",
            ));
        }
    };
    let key = idempotency_key(&headers)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    let vault = &state.vault;
    let actor = auth.actor();
    let request = asked(&id.to_string(), &body);
    once_private(
        tx,
        vault,
        OP,
        &key,
        &actor,
        &request,
        StatusCode::OK,
        async |tx| {
            lynerrum_orders::decide(tx, vault, id, decision, &actor).await?;
            Ok(lynerrum_orders::find_return(tx, vault, id).await?)
        },
    )
    .await
}

/// An invoice names the buyer.
fn may_read_papers(auth: &Auth) -> Result<&TenantScope, Problem> {
    let scope = auth.require(ORDERS_READ)?;
    if audience(auth) == (Audience::Staff { personal: false }) {
        return Err(Problem::forbidden(CUSTOMERS_READ));
    }
    Ok(scope)
}

/// The tax invoice, once the order was accepted. Besides `orders:read` it needs
/// `customers:read` or `orders:write`, because it names the buyer.
#[utoipa::path(get, path = "/v1/orders/{id}/invoice", tag = "orders",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The invoice", body = Invoice),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:read"])))]
pub async fn invoice(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Invoice>, Problem> {
    let scope = may_read_papers(&auth)?;
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(scope, "orders.invoice").await?;
    one(&mut tx, &state.vault, id, audience(&auth)).await?;
    Ok(Json(the_invoice(&mut tx, &state, id).await?))
}

/// The credit notes of an order, the oldest first. Needs the same as its invoice.
#[utoipa::path(get, path = "/v1/orders/{id}/credit-notes", tag = "orders",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The credit notes", body = Vec<Invoice>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:read"])))]
pub async fn credit_notes(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Vec<Invoice>>, Problem> {
    let scope = may_read_papers(&auth)?;
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(scope, "orders.credit_notes").await?;
    one(&mut tx, &state.vault, id, audience(&auth)).await?;
    Ok(Json(the_credit_notes(&mut tx, &state, id).await?))
}
