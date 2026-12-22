// SPDX-License-Identifier: AGPL-3.0-only
//! What the people of an organisation do. None of these requests names the
//! organisation: it follows from who is signed in.

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use lynerrum_db::TenantTx;
use lynerrum_db::idempotency::{self, Begin, IdempotencyKey, Stored};
use lynerrum_identity::Address;
use lynerrum_kernel::Money;
use lynerrum_orders::{Audience, Filter, Order, OrderError, OrderState, Owner, Rules};
use lynerrum_payments::Method;
use lynerrum_pricing::{Quote, QuoteLineRequest, QuoteRequest};
use lynerrum_tenancy::limits::Resource;
use lynerrum_trade::{
    Again, Application, By, Decision, Entry, Member, MemberInput, Organisation, Pasted, Role, Row,
    TradeError, Wish,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::body::{Page, idempotency_key, ids, limit, once_private, parse, query, read};
use crate::catalog::{matching_products, with_path};
use crate::days::Days;
use crate::limit::CUSTOMER_INVITE;
use crate::orders::{
    CheckoutResult, NextStep, ORDERING, PageQuery, consult, one, page_of, shop_url,
};
use crate::problem::Problem;
use crate::shop::Customer;
use crate::state::AppState;

/// Asks for a trade account. Staff decide about it.
#[utoipa::path(post, path = "/trade/apply", tag = "wholesale",
    request_body = Application,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The organisation, in state `pending`", body = Organisation),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn apply(
    State(state): State<AppState>,
    who: Customer,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "trade.apply";
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let form: Application = parse(&body)?;
    let tx = state.db.tenant_tx(&who.scope, OP).await?;
    let (vault, actor) = (&state.vault, who.actor());
    let created = StatusCode::CREATED;
    once_private(tx, vault, OP, &key, &actor, &body, created, async |tx| {
        Ok(lynerrum_trade::apply(tx, vault, who.id, &form).await?)
    })
    .await
}

// No Debug: it names a person.
#[derive(Serialize, ToSchema)]
pub struct TradeMe {
    organisation: Organisation,
    member: Member,
}

/// The organisation of whoever is signed in. 403 `no_organisation` without one.
#[utoipa::path(get, path = "/trade/me", tag = "wholesale",
    responses(
        (status = 200, description = "The organisation and the caller's part in it", body = TradeMe),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn me(State(state): State<AppState>, who: Customer) -> Result<Json<TradeMe>, Problem> {
    let mut tx = state.db.tenant_tx(&who.scope, "trade.me").await?;
    let (organisation, member) = lynerrum_trade::me(&mut tx, &state.vault, who.id).await?;
    Ok(Json(TradeMe {
        organisation,
        member,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogQuery {
    q: Option<String>,
    limit: Option<u32>,
    after: Option<String>,
}

/// What the organisation can buy, at its own prices, by SKU.
#[utoipa::path(get, path = "/trade/catalog", tag = "wholesale",
    params(
        ("q" = Option<String>, Query, description = "Words, a SKU or part of one"),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100),
        ("after" = Option<String>, Query, description = "`next` of the page before"),
    ),
    responses(
        (status = 200, description = "One page. It can be shorter than `limit` although more follow", body = Page<Row>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn catalog(
    State(state): State<AppState>,
    who: Customer,
    asked: Result<Query<CatalogQuery>, QueryRejection>,
) -> Result<Json<Page<Row>>, Problem> {
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let mut tx = state.db.tenant_tx(&who.scope, "trade.catalog").await?;
    let found = matching_products(&mut tx, asked.q.as_deref()).await?;
    let (items, next) =
        lynerrum_trade::catalog(&mut tx, who.id, found.as_deref(), asked.after, limit).await?;
    Ok(Json(Page { items, next }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PastedText {
    #[schema(max_length = 20_000)]
    text: String,
}

/// Finds the products of pasted lines, each with a SKU and a quantity.
#[utoipa::path(post, path = "/trade/lines", tag = "wholesale",
    request_body = PastedText,
    responses(
        (status = 200, description = "What was found, and what was not", body = Pasted),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn lines(
    State(state): State<AppState>,
    who: Customer,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Pasted>, Problem> {
    let PastedText { text } = parse(&read(body)?)?;
    let mut tx = state.db.tenant_tx(&who.scope, "trade.lines").await?;
    Ok(Json(lynerrum_trade::paste(&mut tx, who.id, &text).await?))
}

/// Prices goods on the organisation's contract. With a pincode the delivery is
/// included, and then the total is what an order costs.
#[utoipa::path(post, path = "/trade/quote", tag = "wholesale",
    request_body = QuoteRequest,
    responses(
        (status = 200, description = "The prices now", body = Quote),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn quote(
    State(state): State<AppState>,
    who: Customer,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Quote>, Problem> {
    let request: QuoteRequest = parse(&read(body)?)?;
    let mut rules = Rules::default();
    loop {
        let mut tx = state.db.tenant_tx(&who.scope, "trade.quote").await?;
        let vault = &state.vault;
        let quote = lynerrum_trade::quote(&mut tx, vault, who.id, &request, &mut rules).await?;
        tx.commit().await?;
        if let Some(quote) = quote {
            return Ok(Json(quote));
        }
        // A quote has no place to say that offers are missing, so it never leaves them
        // out: then the answer is `busy`.
        consult(&mut rules, ORDERING).await?;
    }
}

// ---------------------------------------------------------------------- orders

const ORDER: &str = "trade.order";
/// Prices can change between asking the shop's rules and placing the order.
const TRIES: usize = 3;

// No Debug: it names a person.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TradeOrder {
    #[schema(min_items = 1, max_items = 200)]
    lines: Vec<QuoteLineRequest>,
    shipping: Address,
    #[schema(required, max_length = 40)]
    po_number: Option<String>,
    /// `credit`, `test` or `razorpay`.
    #[schema(value_type = String)]
    payment_method: String,
    /// The total the buyer saw. If it has risen, the answer is 409 `price_changed`.
    expected_total: Money,
}

/// Orders for the organisation. The server makes the prices, the tax, the smallest
/// order and the credit; nothing in the request can set them. An order above the
/// member's limit waits for approval. A repeated request with the same key gives the
/// same order.
#[utoipa::path(post, path = "/trade/orders", tag = "wholesale",
    request_body = TradeOrder,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The order, with its token", body = CheckoutResult),
        (status = 409, description = "Among others `price_changed`, with the new quote, `out_of_stock` and `credit_exceeded`", body = Problem, content_type = "application/problem+json"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn place(
    State(state): State<AppState>,
    who: Customer,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<CheckoutResult>), Problem> {
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: TradeOrder = parse(&body)?;
    let method = Method::parse(&input.payment_method).ok_or(OrderError::NotOffered)?;
    let asked = state
        .vault
        .tenant(who.scope.tenant())
        .index(ORDER, &with_path(&who.actor(), &body))
        .map_err(|error| Problem::internal(&error))?;
    let mut wish = Wish {
        order: Uuid::now_v7(),
        lines: input.lines,
        shipping: input.shipping,
        po_number: input.po_number,
        method,
        agreed: input.expected_total,
        shop_url: None,
    };
    let order = placed(&state, &who, &headers, &mut wish, &key, &asked).await?;
    let (next, token) = pay_for(&state, &who, order).await?;
    let mut tx = state.db.tenant_tx(&who.scope, "trade.show").await?;
    let mut order = one(&mut tx, &state.vault, order, Audience::Buyer).await?;
    order.token = Some(token);
    Ok((StatusCode::CREATED, Json(CheckoutResult { order, next })))
}

/// What an earlier request with this key ordered.
async fn earlier(
    tx: &mut TenantTx,
    key: &IdempotencyKey,
    asked: &[u8],
) -> Result<Option<Uuid>, Problem> {
    match idempotency::begin(tx, ORDER, key, asked).await? {
        Begin::Fresh => Ok(None),
        Begin::Replay(stored) => serde_json::from_value(stored.body)
            .map(Some)
            .map_err(|error| Problem::internal(&error)),
        Begin::Mismatch => Err(Problem::idempotency_mismatch()),
    }
}

async fn placed(
    state: &AppState,
    who: &Customer,
    headers: &HeaderMap,
    wish: &mut Wish,
    key: &IdempotencyKey,
    asked: &[u8],
) -> Result<Uuid, Problem> {
    // Dropped without a commit, so the key stays free. An order that is placed
    // already is not asked about again: its stock may be gone by now.
    let mut tx = state.db.tenant_tx(&who.scope, ORDER).await?;
    if let Some(order) = earlier(&mut tx, key, asked).await? {
        return Ok(order);
    }
    crate::console::room(&mut tx, Resource::Orders, 1).await?;
    drop(tx);
    for _ in 0..TRIES {
        // The shop's rules may run for seconds, so they come first, while no
        // transaction is open.
        let mut rules = Rules::default();
        loop {
            let mut tx = state.db.tenant_tx(&who.scope, "trade.ask").await?;
            wish.shop_url = shop_url(&mut tx, state, headers).await?;
            lynerrum_trade::ask(&mut tx, &state.vault, who.id, wish, &mut rules).await?;
            tx.commit().await?;
            if !consult(&mut rules, ORDERING).await? {
                break;
            }
        }

        let mut tx = state.db.tenant_tx(&who.scope, ORDER).await?;
        if let Some(order) = earlier(&mut tx, key, asked).await? {
            return Ok(order);
        }
        match lynerrum_trade::place(&mut tx, &state.vault, who.id, wish, &rules).await {
            Err(TradeError::Order(OrderError::AskAgain)) => {}
            Err(error) => return Err(error.into()),
            Ok(placed) => {
                let stored = Stored {
                    status: StatusCode::CREATED.as_u16(),
                    body: Value::String(placed.order.to_string()),
                };
                idempotency::finish(&mut tx, ORDER, key, &stored).await?;
                tx.commit().await?;
                return Ok(placed.order);
            }
        }
    }
    Err(Problem::busy())
}

/// How this order can be paid now, and the token that opens it.
async fn pay_for(
    state: &AppState,
    who: &Customer,
    order: Uuid,
) -> Result<(NextStep, String), Problem> {
    let mut tx = state.db.tenant_tx(&who.scope, "trade.token").await?;
    let token = lynerrum_orders::token_of(&mut tx, &state.vault, order).await?;
    drop(tx);
    let next = crate::orders::pay(state, &who.scope, order, token.as_str()).await?;
    Ok((next, token.as_str().to_owned()))
}

/// The organisation's orders, the newest first.
#[utoipa::path(get, path = "/trade/orders", tag = "wholesale",
    params(("limit" = Option<u32>, Query, minimum = 1, maximum = 100), ("after" = Option<Uuid>, Query)),
    responses(
        (status = 200, description = "One page", body = Page<Order>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn orders(
    State(state): State<AppState>,
    who: Customer,
    asked: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<Order>>, Problem> {
    let asked = query(asked)?;
    let mut tx = state.db.tenant_tx(&who.scope, "trade.orders").await?;
    let (organisation, _) = lynerrum_trade::me(&mut tx, &state.vault, who.id).await?;
    those(&mut tx, &state, organisation.id, None, &asked).await
}

async fn those(
    tx: &mut TenantTx,
    state: &AppState,
    organisation: Uuid,
    only: Option<OrderState>,
    asked: &PageQuery,
) -> Result<Json<Page<Order>>, Problem> {
    let filter = Filter {
        owner: Some(Owner::Organisation(organisation)),
        state: only,
        after: asked.after,
        ..Filter::default()
    };
    let limit = limit(asked.limit)?;
    Ok(Json(
        page_of(tx, &state.vault, &filter, limit, Audience::Buyer).await?,
    ))
}

#[utoipa::path(get, path = "/trade/orders/{id}", tag = "wholesale",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The order", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn order(
    State(state): State<AppState>,
    who: Customer,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Order>, Problem> {
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(&who.scope, "trade.one_order").await?;
    lynerrum_trade::own_order(&mut tx, who.id, id).await?;
    Ok(Json(one(&mut tx, &state.vault, id, Audience::Buyer).await?))
}

/// The lines of an earlier order as they can be bought now. It orders nothing, so it
/// takes no `Idempotency-Key`.
#[utoipa::path(post, path = "/trade/orders/{id}/repeat", tag = "wholesale",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The lines, and what has changed", body = Again),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn repeat(
    State(state): State<AppState>,
    who: Customer,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Again>, Problem> {
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(&who.scope, "trade.repeat").await?;
    let again = lynerrum_trade::repeat(&mut tx, &state.vault, who.id, id).await?;
    tx.commit().await?;
    Ok(Json(again))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TradePayment {
    next: NextStep,
}

/// How an order can be paid that is not on account, such as after its approval.
/// Repeating it gives the same payment, so it takes no `Idempotency-Key`.
#[utoipa::path(post, path = "/trade/orders/{id}/pay", tag = "wholesale",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "What to do next", body = TradePayment),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn pay(
    State(state): State<AppState>,
    who: Customer,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<TradePayment>, Problem> {
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(&who.scope, "trade.pay").await?;
    lynerrum_trade::own_order(&mut tx, who.id, id).await?;
    drop(tx);
    let (next, _) = pay_for(&state, &who, id).await?;
    Ok(Json(TradePayment { next }))
}

// ------------------------------------------------------------------- approvals

/// Orders that wait for an approver or an admin.
#[utoipa::path(get, path = "/trade/approvals", tag = "wholesale",
    params(("limit" = Option<u32>, Query, minimum = 1, maximum = 100), ("after" = Option<Uuid>, Query)),
    responses(
        (status = 200, description = "One page", body = Page<Order>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn approvals(
    State(state): State<AppState>,
    who: Customer,
    asked: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<Order>>, Problem> {
    let asked = query(asked)?;
    let mut tx = state.db.tenant_tx(&who.scope, "trade.approvals").await?;
    let (organisation, member) = lynerrum_trade::me(&mut tx, &state.vault, who.id).await?;
    if member.role == Role::Buyer {
        return Err(TradeError::Role("an approver or an admin").into());
    }
    let waiting = Some(OrderState::AwaitingApproval);
    those(&mut tx, &state, organisation.id, waiting, &asked).await
}

// No Debug: the note may name a person.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalInput {
    decision: Decision,
    /// Needed to reject; the buyer gets it.
    #[schema(max_length = 1_000)]
    note: Option<String>,
}

/// Approves or rejects an order of somebody else.
#[utoipa::path(post, path = "/trade/approvals/{order_id}", tag = "wholesale",
    request_body = ApprovalInput,
    params(("order_id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The order now", body = Order),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn decide(
    State(state): State<AppState>,
    who: Customer,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "trade.decide";
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let ApprovalInput { decision, note } = parse(&body)?;
    let tx = state.db.tenant_tx(&who.scope, OP).await?;
    let (vault, actor, asked) = (&state.vault, who.actor(), with_path(&id, &body));
    once_private(
        tx,
        vault,
        OP,
        &key,
        &actor,
        &asked,
        StatusCode::OK,
        async |tx| {
            lynerrum_trade::decide(tx, vault, who.id, id, decision, note.as_deref()).await?;
            one(tx, vault, id, Audience::Buyer).await
        },
    )
    .await
}

// ------------------------------------------------------------------- statement

#[derive(Debug, Serialize, ToSchema)]
pub struct StatementDue {
    #[schema(example = "2026-04-30")]
    date: String,
    amount: Money,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TradeStatement {
    opening: Money,
    entries: Vec<Entry>,
    closing: Money,
    /// When `closing` must be paid.
    due: Vec<StatementDue>,
}

/// What the organisation bought and paid. Both days are included; without them it is
/// this month until today.
#[utoipa::path(get, path = "/trade/statement", tag = "wholesale",
    params(
        ("from" = Option<String>, Query, description = "A day, such as 2026-04-01"),
        ("to" = Option<String>, Query, description = "At most 366 days in all"),
    ),
    responses(
        (status = 200, description = "The statement", body = TradeStatement),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn statement(
    State(state): State<AppState>,
    who: Customer,
    asked: Result<Query<Days>, QueryRejection>,
) -> Result<Json<TradeStatement>, Problem> {
    let (from, to) = query(asked)?.range()?;
    let mut tx = state.db.tenant_tx(&who.scope, "trade.statement").await?;
    let found = lynerrum_trade::statement(&mut tx, who.id, from, to).await?;
    let due = |one: lynerrum_trade::Due| StatementDue {
        date: one.date.to_string(),
        amount: one.amount,
    };
    Ok(Json(TradeStatement {
        opening: found.opening,
        entries: found.entries,
        closing: found.closing,
        due: found.due.into_iter().map(due).collect(),
    }))
}

// --------------------------------------------------------------------- members

/// Everybody who buys for the organisation. Admins only.
#[utoipa::path(get, path = "/trade/members", tag = "wholesale",
    responses(
        (status = 200, description = "All members", body = Vec<Member>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn members(
    State(state): State<AppState>,
    who: Customer,
) -> Result<Json<Vec<Member>>, Problem> {
    let mut tx = state.db.tenant_tx(&who.scope, "trade.own_members").await?;
    let all = lynerrum_trade::members(&mut tx, &state.vault, By::Admin(who.id)).await?;
    Ok(Json(all))
}

/// Adds a person by email address, and mails them. Admins only.
#[utoipa::path(post, path = "/trade/members", tag = "wholesale",
    request_body = MemberInput,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The member", body = Member),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn add_member(
    State(state): State<AppState>,
    who: Customer,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "trade.own_add_member";
    state.limits.check(CUSTOMER_INVITE, who.id)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: MemberInput = parse(&body)?;
    let tx = state.db.tenant_tx(&who.scope, OP).await?;
    let (vault, actor) = (&state.vault, who.actor());
    let created = StatusCode::CREATED;
    once_private(tx, vault, OP, &key, &actor, &body, created, async |tx| {
        Ok(lynerrum_trade::add_member(tx, vault, By::Admin(who.id), &input).await?)
    })
    .await
}

/// Changes a member's name, role or limit. The address stays. Admins only.
#[utoipa::path(put, path = "/trade/members/{id}", tag = "wholesale",
    request_body = MemberInput,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The member now", body = Member),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn change_member(
    State(state): State<AppState>,
    who: Customer,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "trade.own_change_member";
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: MemberInput = parse(&body)?;
    let tx = state.db.tenant_tx(&who.scope, OP).await?;
    let (vault, actor, asked) = (&state.vault, who.actor(), with_path(&id, &body));
    once_private(
        tx,
        vault,
        OP,
        &key,
        &actor,
        &asked,
        StatusCode::OK,
        async |tx| {
            Ok(lynerrum_trade::change_member(tx, vault, By::Admin(who.id), id, &input).await?)
        },
    )
    .await
}

/// Ends a membership. The last admin cannot be removed. Admins only.
#[utoipa::path(delete, path = "/trade/members/{id}", tag = "wholesale",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "Not a member any more"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn remove_member(
    State(state): State<AppState>,
    who: Customer,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let id = ids(path)?;
    let mut tx = state
        .db
        .tenant_tx(&who.scope, "trade.own_remove_member")
        .await?;
    lynerrum_trade::remove_member(&mut tx, By::Admin(who.id), id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
