// SPDX-License-Identifier: AGPL-3.0-only

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::{HeaderMap, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use lynerrum_db::idempotency::{self, Begin, IdempotencyKey, Stored};
use lynerrum_db::{TenantScope, TenantTx};
use lynerrum_identity::Address;
use lynerrum_kernel::Money;
use lynerrum_orders::{
    Audience, Buyer, NewOrder, Order, OrderError, OrderState, Rules, cart as carts,
};
use lynerrum_payments::{Method, Next};
use lynerrum_pricing::Quote;
use lynerrum_tenancy::limits::Resource;
use lynerrum_vault::TenantVault;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use super::cart::{Visitor, actor, shop_url};
use super::{ORDERING, consult, one};
use crate::body::{idempotency_key, parse, read};
use crate::console::room;
use crate::problem::Problem;
use crate::state::AppState;

const OP: &str = "orders.checkout";
const PURPOSE: &str = "http.checkout";
/// Prices can change between asking the shop's rules and placing the order.
const TRIES: usize = 3;

// No Debug: it names a person.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckoutRequest {
    #[schema(max_length = 254)]
    email: String,
    shipping: Address,
    #[schema(required)]
    billing: Option<Address>,
    #[schema(required)]
    gstin: Option<String>,
    #[schema(value_type = String)]
    payment_method: String,
    /// The total the buyer saw. If it has risen, the answer is 409 `price_changed`.
    expected_total: Money,
    /// The signed quote the buyer saw. With it, the order must cost exactly that.
    quote: Option<Quote>,
    #[schema(max_length = 40)]
    po_number: Option<String>,
}

/// What the browser must do next.
#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum NextStep {
    Done,
    Redirect {
        url: String,
    },
    Razorpay {
        /// For `POST /shop/payments/{payment_id}/razorpay`.
        payment_id: Uuid,
        key_id: String,
        gateway_order_id: String,
        amount: Money,
    },
    Approval,
}

#[derive(Serialize, ToSchema)]
pub struct CheckoutResult {
    pub order: Order,
    pub next: NextStep,
}

/// What a repeated request needs to answer the same. Stored sealed.
#[derive(Clone, Serialize, Deserialize)]
struct Receipt {
    order: Uuid,
    token: String,
}

impl Receipt {
    fn seal(&self, vault: &TenantVault) -> Result<Value, Problem> {
        let plain = serde_json::to_vec(self).map_err(|error| Problem::internal(&error))?;
        let sealed = vault
            .seal(PURPOSE, &plain)
            .map_err(|error| Problem::internal(&error))?;
        Ok(Value::String(STANDARD.encode(sealed)))
    }

    fn open(vault: &TenantVault, stored: &Value) -> Result<Self, Problem> {
        let sealed = stored.as_str().and_then(|text| STANDARD.decode(text).ok());
        let plain = vault
            .open(PURPOSE, &sealed.unwrap_or_default())
            .map_err(|error| Problem::internal(&error))?;
        serde_json::from_slice(&plain).map_err(|error| Problem::internal(&error))
    }
}

/// Orders what is in the visitor's cart. The server prices it again; nothing the
/// browser sends can set a price. A repeated request with the same key gives the same
/// order, and starts the payment again if that failed.
#[utoipa::path(post, path = "/shop/checkout", tag = "shop",
    request_body = CheckoutRequest,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The order, with its token", body = CheckoutResult),
        (status = 409, description = "Among others `price_changed`, with the new quote", body = Problem, content_type = "application/problem+json"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn checkout(
    State(state): State<AppState>,
    visitor: Visitor,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<CheckoutResult>), Problem> {
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: CheckoutRequest = parse(&body)?;
    let vault = state.vault.tenant(visitor.scope.tenant());
    let mut asked = actor(&visitor).into_bytes();
    asked.push(0);
    asked.extend_from_slice(&body);
    let asked = vault
        .index(PURPOSE, &asked)
        .map_err(|error| Problem::internal(&error))?;

    let receipt = match receipt(&state, &visitor, &key, &asked).await? {
        Some(receipt) => receipt,
        None => {
            let placed = place(&state, &visitor, &headers, &input, &key, &asked).await;
            if let Err(OrderError::PriceChanged(_)) = &placed {
                remember(&state, &visitor, &input.shipping.pincode).await?;
            }
            placed?
        }
    };
    let next = pay(&state, &visitor.scope, receipt.order, &receipt.token).await?;
    let mut tx = state.db.tenant_tx(&visitor.scope, "checkout.show").await?;
    let mut order = one(&mut tx, &state.vault, receipt.order, Audience::Buyer).await?;
    order.token = Some(receipt.token);
    Ok((StatusCode::CREATED, Json(CheckoutResult { order, next })))
}

/// What an earlier request with this key did. A new order must fit in the shop's plan.
async fn receipt(
    state: &AppState,
    visitor: &Visitor,
    key: &IdempotencyKey,
    asked: &[u8],
) -> Result<Option<Receipt>, Problem> {
    // Dropped without a commit, so the key stays free.
    let mut tx = state.db.tenant_tx(&visitor.scope, OP).await?;
    let known = known(&mut tx, state, key, asked).await?;
    if known.is_none() {
        // Before anything is locked, and not for an order that is placed already.
        room(&mut tx, Resource::Orders, 1).await?;
    }
    Ok(known)
}

async fn known(
    tx: &mut TenantTx,
    state: &AppState,
    key: &IdempotencyKey,
    asked: &[u8],
) -> Result<Option<Receipt>, Problem> {
    let vault = state.vault.tenant(tx.tenant());
    match idempotency::begin(tx, OP, key, asked).await? {
        Begin::Fresh => Ok(None),
        Begin::Replay(stored) => Receipt::open(&vault, &stored.body).map(Some),
        Begin::Mismatch => Err(Problem::idempotency_mismatch()),
    }
}

/// Either the order cannot be placed, or the request itself cannot be answered.
type Placing = Result<Receipt, OrderError>;

async fn place(
    state: &AppState,
    visitor: &Visitor,
    headers: &HeaderMap,
    input: &CheckoutRequest,
    key: &IdempotencyKey,
    asked: &[u8],
) -> Placing {
    let mut again = OrderError::AskAgain;
    for _ in 0..TRIES {
        // The shop's rules may run for seconds, so they come first, while nothing is
        // locked.
        let mut tx = state.db.tenant_tx(&visitor.scope, "checkout.read").await?;
        let new = order(&mut tx, state, visitor, headers, input).await?;
        tx.commit().await?;
        let rules = match &new {
            Some((_, new)) => ask(state, visitor, new).await?,
            None => Rules::default(),
        };

        match write(state, visitor, headers, input, key, asked, &rules).await {
            Err(OrderError::AskAgain) => again = OrderError::AskAgain,
            done => return done,
        }
    }
    Err(again)
}

/// What the shop's rules say about the order. No transaction is open while they run.
async fn ask(state: &AppState, visitor: &Visitor, new: &NewOrder) -> Result<Rules, OrderError> {
    let mut rules = Rules::default();
    loop {
        let mut tx = state.db.tenant_tx(&visitor.scope, "checkout.ask").await?;
        match lynerrum_orders::ask(&mut tx, &state.vault, new, &mut rules).await {
            // Perhaps the same request, sent twice, has just emptied the cart.
            Err(OrderError::EmptyCart) => return Ok(rules),
            asked => asked?,
        }
        tx.commit().await?;
        if !consult(&mut rules, ORDERING).await? {
            return Ok(rules);
        }
    }
}

async fn write(
    state: &AppState,
    visitor: &Visitor,
    headers: &HeaderMap,
    input: &CheckoutRequest,
    key: &IdempotencyKey,
    asked: &[u8],
    rules: &Rules,
) -> Placing {
    let mut tx = state.db.tenant_tx(&visitor.scope, OP).await?;
    let vault = state.vault.tenant(tx.tenant());
    match idempotency::begin(&mut tx, OP, key, asked).await? {
        Begin::Fresh => {}
        Begin::Replay(stored) => {
            return Receipt::open(&vault, &stored.body)
                .map_err(|_| OrderError::Broken("a stored answer"));
        }
        Begin::Mismatch => return Err(OrderError::WrongState("this key is in use")),
    }
    let Some((cart, new)) = order(&mut tx, state, visitor, headers, input).await? else {
        return Err(OrderError::EmptyCart);
    };
    carts::clear(&mut tx, cart).await?;
    let placed = lynerrum_orders::place(&mut tx, &state.vault, &new, rules).await?;
    let receipt = Receipt {
        order: placed.order,
        token: placed.token.as_str().to_owned(),
    };
    let stored = Stored {
        status: StatusCode::CREATED.as_u16(),
        body: receipt
            .seal(&vault)
            .map_err(|_| OrderError::Broken("an answer"))?,
    };
    idempotency::finish(&mut tx, OP, key, &stored).await?;
    tx.commit().await?;
    Ok(receipt)
}

/// The visitor's cart, locked, and the order it would make.
async fn order(
    tx: &mut TenantTx,
    state: &AppState,
    visitor: &Visitor,
    headers: &HeaderMap,
    input: &CheckoutRequest,
) -> Result<Option<(Uuid, NewOrder)>, OrderError> {
    let token = visitor.token.as_ref();
    let cart = carts::locate(tx, &state.vault, token, visitor.customer).await?;
    let Some(cart) = cart else {
        return Ok(None);
    };
    let (lines, coupon) = carts::contents(tx, cart).await?;
    let method = Method::parse(&input.payment_method).ok_or(OrderError::NotOffered)?;
    let url = shop_url(tx, state, headers)
        .await
        .map_err(|_| OrderError::Broken("the shop's address"))?;
    let new = NewOrder {
        order: Uuid::now_v7(),
        lines,
        coupon,
        price_list: None,
        buyer: Buyer {
            email: input.email.clone(),
            shipping: input.shipping.clone(),
            billing: input.billing.clone(),
            gstin: input.gstin.clone(),
        },
        customer: visitor.customer,
        organisation: None,
        po_number: input.po_number.clone(),
        method,
        credit_left: None,
        needs_approval: false,
        agreed: input.expected_total,
        quote: input.quote.clone(),
        actor: match visitor.customer {
            Some(id) => format!("customer:{}", id.0),
            None => "shopper".to_owned(),
        },
        shop_url: url,
    };
    Ok(Some((cart, new)))
}

/// The buyer saw a total without delivery, perhaps. From now on the cart shows it.
async fn remember(state: &AppState, visitor: &Visitor, pincode: &str) -> Result<(), Problem> {
    let mut tx = state.db.tenant_tx(&visitor.scope, "cart.pincode").await?;
    let token = visitor.token.as_ref();
    if let Some(cart) = carts::locate(&mut tx, &state.vault, token, visitor.customer).await? {
        carts::set_pincode(&mut tx, cart, Some(pincode.trim())).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Announces the payment to the gateway, after the order was committed, and says how
/// the buyer can pay.
pub async fn pay(
    state: &AppState,
    scope: &TenantScope,
    order: Uuid,
    token: &str,
) -> Result<NextStep, Problem> {
    let mut tx = state.db.tenant_tx(scope, "checkout.pay").await?;
    let vault = state.vault.tenant(tx.tenant());
    let order = one(&mut tx, &state.vault, order, Audience::Buyer).await?;
    match order.state {
        OrderState::PaymentPending => {}
        OrderState::AwaitingApproval => return Ok(NextStep::Approval),
        _ => return Ok(NextStep::Done),
    }
    let mut next = lynerrum_payments::resume(&mut tx, &vault, order.payment).await?;
    drop(tx);
    if let Next::Open(open) = &next {
        let id = state.settings.gateways.open(open).await.map_err(|error| {
            tracing::warn!(%error, "the gateway did not open a payment");
            Problem::gateway_unavailable()
        })?;
        let mut tx = state.db.tenant_tx(scope, "checkout.opened").await?;
        next = lynerrum_payments::opened(&mut tx, &vault, order.payment, &id).await?;
        tx.commit().await?;
    }
    Ok(match next {
        Next::Razorpay {
            key_id,
            gateway_order_id,
            amount,
        } => NextStep::Razorpay {
            payment_id: order.payment,
            key_id,
            gateway_order_id,
            amount,
        },
        Next::Test => NextStep::Redirect {
            // The token has only letters that need no escaping.
            url: format!(
                "/pay/test/{}?order={}&token={token}",
                order.payment, order.number
            ),
        },
        Next::Nothing => NextStep::Done,
        Next::Open(_) => return Err(Problem::gateway_unavailable()),
    })
}
