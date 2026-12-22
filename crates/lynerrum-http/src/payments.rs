// SPDX-License-Identifier: AGPL-3.0-only
//! Payment attempts, refunds, the ledger and incoming gateway messages.

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use lynerrum_db::{Db, TenantTx};
use lynerrum_payments::{Claimed, Outcome, PaymentError, RazorpayKeys, Settings, hook, ledger};
use lynerrum_vault::Vault;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{Auth, ORDERS_READ, REPORTS_READ, SETTINGS_READ, SETTINGS_WRITE};
use crate::body::{Page, idempotency_key, ids, limit, once_private, parse, query, read};
use crate::problem::Problem;
use crate::shop::Shop;
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(
    read_settings,
    write_settings,
    list,
    differences,
    balances,
    test_payment,
    razorpay_claim,
    razorpay_hook
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/settings/payments",
            get(read_settings).put(write_settings),
        )
        .route("/v1/payments", get(list))
        .route("/v1/payments/differences", get(differences))
        .route("/v1/ledger/balances", get(balances))
        .route("/shop/test-payments/{payment_id}", post(test_payment))
        .route("/shop/payments/{payment_id}/razorpay", post(razorpay_claim))
        .route("/hooks/razorpay/{tenant_id}", post(razorpay_hook))
}

/// Tells the orders module what happened to its money, in the same transaction.
/// Commit afterwards, whatever happened here: an outcome that is not handled now is
/// handled by the worker. See the documentation of `lynerrum_payments`.
async fn react(tx: &mut TenantTx, vault: &Vault, outcomes: &[Outcome]) -> Result<(), Problem> {
    Ok(lynerrum_orders::react(tx, vault, outcomes).await?)
}

impl From<PaymentError> for Problem {
    fn from(error: PaymentError) -> Self {
        let text = format!("This cannot be done: {error}.");
        match error {
            PaymentError::UnknownPayment | PaymentError::UnknownRefund => Self::not_found(),
            PaymentError::NotOffered => Self::refused("payment_method_not_offered", text),
            PaymentError::BadAmount => Self::refused("invalid_amount", text),
            PaymentError::BadKeys => Self::refused("invalid_gateway_keys", text),
            PaymentError::TooLong => Self::refused("too_long", text),
            PaymentError::TooMuch { .. } => Self::conflict("refund_too_large", text),
            PaymentError::AlreadyPaid => Self::conflict("already_paid", text),
            PaymentError::DifferentBill
            | PaymentError::AttemptOpen
            | PaymentError::WrongState
            | PaymentError::WrongMethod
            | PaymentError::RefundIdUsed => Self::conflict("payment_state", text),
            PaymentError::BadSignature => bad_signature(),
            PaymentError::Db(error) => error.into(),
            PaymentError::DoesNotAddUp
            | PaymentError::Money(_)
            | PaymentError::Vault(_)
            | PaymentError::Journal(_) => Self::internal(&error),
        }
    }
}

/// The same answer for a wrong signature and for a tenant that has no gateway, so
/// that strangers cannot find out which ids are tenants.
fn bad_signature() -> Problem {
    Problem::bad_request(
        "bad_signature",
        "The signature does not fit this message. Nothing was done.",
    )
}

/// An exact amount in minor units.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = Money)]
pub struct Amount {
    amount: i64,
    currency: &'static str,
}

impl From<lynerrum_kernel::Money> for Amount {
    fn from(money: lynerrum_kernel::Money) -> Self {
        Self {
            amount: money.minor(),
            currency: money.currency().code(),
        }
    }
}

/// How a shop takes money. Secrets are never sent back.
#[derive(Debug, Serialize, ToSchema)]
pub struct PaymentSettings {
    test: bool,
    cod: bool,
    credit: bool,
    razorpay: bool,
    #[schema(required)]
    razorpay_key_id: Option<String>,
    /// Where Razorpay must send its messages, on this server.
    razorpay_hook_path: String,
}

impl PaymentSettings {
    fn new(tenant: Uuid, settings: Settings) -> Self {
        Self {
            test: settings.test,
            cod: settings.cod,
            credit: settings.credit,
            razorpay: settings.razorpay,
            razorpay_key_id: settings.razorpay_key_id,
            razorpay_hook_path: format!("/hooks/razorpay/{tenant}"),
        }
    }
}

// No Debug: it holds secrets.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PaymentSettingsInput {
    test: bool,
    cod: bool,
    credit: bool,
    razorpay: bool,
    /// Leave it out to keep the saved keys.
    razorpay_keys: Option<Keys>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    #[schema(max_length = 128)]
    key_id: String,
    #[schema(max_length = 128)]
    secret: String,
    #[schema(min_length = 16, max_length = 128)]
    hook_secret: String,
}

/// How the shop takes money.
#[utoipa::path(get, path = "/v1/settings/payments", tag = "payments",
    responses(
        (status = 200, description = "What is switched on", body = PaymentSettings),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:read"])))]
pub async fn read_settings(
    State(db): State<Db>,
    auth: Auth,
) -> Result<Json<PaymentSettings>, Problem> {
    let scope = auth.require(SETTINGS_READ)?;
    let mut tx = db.tenant_tx(scope, "payments.settings").await?;
    let settings = lynerrum_payments::settings(&mut tx).await?;
    Ok(Json(PaymentSettings::new(scope.tenant().0, settings)))
}

/// Switches ways to pay on and off, and saves keys.
#[utoipa::path(put, path = "/v1/settings/payments", tag = "payments",
    request_body = PaymentSettingsInput,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "What is switched on now", body = PaymentSettings),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"])))]
pub async fn write_settings(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "payments.save_settings";
    let scope = auth.require_fresh(SETTINGS_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: PaymentSettingsInput = parse(&body)?;
    let new = Settings {
        test: input.test,
        cod: input.cod,
        credit: input.credit,
        razorpay: input.razorpay,
        razorpay_key_id: None,
    };
    let keys = input.razorpay_keys.map(|keys| RazorpayKeys {
        key_id: keys.key_id,
        secret: keys.secret,
        hook_secret: keys.hook_secret,
    });
    let actor = auth.staff().map(|staff| staff.0);
    let tenant = scope.tenant();
    let vault = state.vault.tenant(tenant);
    let tx = state.db.tenant_tx(scope, OP).await?;
    once_private(
        tx,
        &state.vault,
        OP,
        &key,
        SETTINGS_WRITE,
        &body,
        StatusCode::OK,
        async move |tx| {
            let saved =
                lynerrum_payments::save_settings(tx, &vault, &new, keys.as_ref(), actor).await?;
            Ok(PaymentSettings::new(tenant.0, saved))
        },
    )
    .await
}

/// One try at paying for an order.
#[derive(Debug, Serialize, ToSchema)]
pub struct Payment {
    id: Uuid,
    order_id: Uuid,
    #[schema(value_type = String)]
    method: &'static str,
    #[schema(value_type = String)]
    state: &'static str,
    amount: Amount,
    refunded: Amount,
    /// Taken back by the buyer's bank.
    charged_back: Amount,
    #[schema(required)]
    gateway_payment_id: Option<String>,
    /// The gateway's word for the last failure.
    #[schema(required)]
    failure: Option<String>,
    #[serde(serialize_with = "time::serde::rfc3339::serialize")]
    #[schema(value_type = String, format = DateTime)]
    created_at: OffsetDateTime,
    #[serde(serialize_with = "time::serde::rfc3339::option::serialize")]
    #[schema(value_type = Option<String>, format = DateTime, required)]
    settled_at: Option<OffsetDateTime>,
}

impl From<lynerrum_payments::Payment> for Payment {
    fn from(payment: lynerrum_payments::Payment) -> Self {
        Self {
            id: payment.id,
            order_id: payment.order,
            method: payment.method.as_str(),
            state: payment.state.as_str(),
            amount: payment.amount.into(),
            refunded: payment.refunded.into(),
            charged_back: payment.charged_back.into(),
            gateway_payment_id: payment.gateway_payment_id,
            failure: payment.failure,
            created_at: payment.created_at,
            settled_at: payment.settled_at,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaymentQuery {
    order_id: Option<Uuid>,
    state: Option<String>,
    after: Option<Uuid>,
    limit: Option<u32>,
}

/// Payments, the newest first.
#[utoipa::path(get, path = "/v1/payments", tag = "payments",
    params(
        ("order_id" = Option<Uuid>, Query), ("state" = Option<String>, Query),
        ("after" = Option<Uuid>, Query), ("limit" = Option<u32>, Query, minimum = 1, maximum = 100),
    ),
    responses(
        (status = 200, description = "One page", body = Page<Payment>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:read"])))]
pub async fn list(
    State(db): State<Db>,
    auth: Auth,
    asked: Result<Query<PaymentQuery>, QueryRejection>,
) -> Result<Json<Page<Payment>>, Problem> {
    let scope = auth.require(ORDERS_READ)?;
    let asked = query(asked)?;
    let limit = limit(asked.limit)?;
    let state = asked
        .state
        .map(|text| {
            lynerrum_payments::State::parse(&text)
                .ok_or_else(|| Problem::refused("invalid_query", "`state` is not a known state."))
        })
        .transpose()?;
    let mut tx = db.tenant_tx(scope, "payments.list").await?;
    let found =
        lynerrum_payments::list(&mut tx, asked.order_id, state, asked.after, limit + 1).await?;
    Ok(Json(page(
        found,
        limit,
        |p| p.id.to_string(),
        Payment::from,
    )))
}

/// Turns `limit + 1` rows into a page of `limit`, and knows by the extra row whether
/// more follow.
pub(crate) fn page<R, T>(
    mut rows: Vec<R>,
    limit: i64,
    cursor: impl Fn(&R) -> String,
    show: impl Fn(R) -> T,
) -> Page<T> {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = rows.last().filter(|_| more).map(cursor);
    Page {
        items: rows.into_iter().map(show).collect(),
        next,
    }
}

/// Something that the gateway and Lynerrum do not agree on. A person must look.
#[derive(Debug, Serialize, ToSchema)]
pub struct PaymentDifference {
    payment_id: Uuid,
    kind: String,
    /// The amount that the gateway named, in minor units.
    #[schema(required)]
    seen: Option<i64>,
    times: i32,
    #[serde(serialize_with = "time::serde::rfc3339::serialize")]
    #[schema(value_type = String, format = DateTime)]
    last_at: OffsetDateTime,
}

/// The latest 100 differences between the gateway and Lynerrum.
#[utoipa::path(get, path = "/v1/payments/differences", tag = "payments",
    responses(
        (status = 200, description = "The latest first", body = [PaymentDifference]),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["orders:read"])))]
pub async fn differences(
    State(db): State<Db>,
    auth: Auth,
) -> Result<Json<Vec<PaymentDifference>>, Problem> {
    let scope = auth.require(ORDERS_READ)?;
    let mut tx = db.tenant_tx(scope, "payments.differences").await?;
    let found = lynerrum_payments::differences(&mut tx, 100).await?;
    let show = |d: lynerrum_payments::Difference| PaymentDifference {
        payment_id: d.payment,
        kind: d.kind,
        seen: d.seen,
        times: d.times,
        last_at: d.last_at,
    };
    Ok(Json(found.into_iter().map(show).collect()))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountBalance {
    #[schema(value_type = String)]
    account: &'static str,
    /// Debits less credits.
    balance: Amount,
}

/// What each account of the ledger holds.
#[utoipa::path(get, path = "/v1/ledger/balances", tag = "payments",
    responses(
        (status = 200, description = "They add up to nothing", body = [AccountBalance]),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:read"])))]
pub async fn balances(
    State(db): State<Db>,
    auth: Auth,
) -> Result<Json<Vec<AccountBalance>>, Problem> {
    let scope = auth.require(REPORTS_READ)?;
    let mut tx = db.tenant_tx(scope, "ledger.balances").await?;
    let found = ledger::balances(&mut tx).await?;
    let show = |(account, balance): (ledger::Account, lynerrum_kernel::Money)| AccountBalance {
        account: account.as_str(),
        balance: balance.into(),
    };
    Ok(Json(found.into_iter().map(show).collect()))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PaymentResult {
    payment_id: Uuid,
    #[schema(value_type = String)]
    state: &'static str,
}

impl PaymentResult {
    async fn read(tx: &mut TenantTx, payment: Uuid) -> Result<Json<Self>, Problem> {
        let payment = lynerrum_payments::find(tx, payment).await?;
        Ok(Json(Self {
            payment_id: payment.id,
            state: payment.state.as_str(),
        }))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestOutcome {
    Paid,
    Failed,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TestPayment {
    outcome: TestOutcome,
}

/// Lets a payment of the test gateway succeed or fail. Only for shops that have it
/// switched on. Repeating it changes nothing.
#[utoipa::path(post, path = "/shop/test-payments/{payment_id}", tag = "shop",
    request_body = TestPayment,
    params(("payment_id" = Uuid, Path)),
    responses(
        (status = 200, description = "The payment now", body = PaymentResult),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn test_payment(
    State(db): State<Db>,
    State(vault): State<Vault>,
    shop: Shop,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<PaymentResult>, Problem> {
    let payment = ids(path)?;
    let input: TestPayment = parse(&read(body)?)?;
    let paid = matches!(input.outcome, TestOutcome::Paid);
    let mut tx = db.tenant_tx(&shop.scope, "payments.test").await?;
    let outcome = lynerrum_payments::test_outcome(&mut tx, payment, paid).await?;
    react(&mut tx, &vault, outcome.as_slice()).await?;
    let result = PaymentResult::read(&mut tx, payment).await?;
    tx.commit().await?;
    Ok(result)
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RazorpayClaim {
    #[schema(max_length = 64)]
    gateway_payment_id: String,
    #[schema(max_length = 64)]
    signature: String,
}

/// Takes what Razorpay's window gave to the browser, and asks Razorpay whether the
/// money was taken. Only that answer counts. Repeating it changes nothing.
#[utoipa::path(post, path = "/shop/payments/{payment_id}/razorpay", tag = "shop",
    request_body = RazorpayClaim,
    params(("payment_id" = Uuid, Path)),
    responses(
        (status = 200, description = "The payment now", body = PaymentResult),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn razorpay_claim(
    State(state): State<AppState>,
    shop: Shop,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<PaymentResult>, Problem> {
    let payment = ids(path)?;
    let input: RazorpayClaim = parse(&read(body)?)?;
    let vault = state.vault.tenant(shop.scope.tenant());
    let claim = Claimed {
        gateway_payment_id: &input.gateway_payment_id,
        signature: &input.signature,
    };
    let mut tx = state.db.tenant_tx(&shop.scope, "payments.claim").await?;
    let check = lynerrum_payments::claimed(&mut tx, &vault, payment, claim).await?;
    tx.commit().await?;

    let answer = match &check {
        Some(check) => Some(state.settings.gateways.look(check).await),
        None => None,
    };
    let mut tx = state.db.tenant_tx(&shop.scope, "payments.checked").await?;
    if let (Some(check), Some(answer)) = (check, answer) {
        let outcomes = lynerrum_payments::checked(&mut tx, &check, answer).await?;
        react(&mut tx, &state.vault, &outcomes).await?;
    }
    let result = PaymentResult::read(&mut tx, payment).await?;
    tx.commit().await?;
    Ok(result)
}

/// Takes a message from Razorpay.
#[utoipa::path(post, path = "/hooks/razorpay/{tenant_id}", tag = "hooks",
    request_body(content = String, content_type = "application/json"),
    params(
        ("tenant_id" = Uuid, Path),
        ("x-razorpay-signature" = String, Header, description = "HMAC-SHA256 of the body"),
        ("x-razorpay-event-id" = String, Header, description = "The same when the message is repeated"),
    ),
    responses(
        (status = 200, description = "Taken, or nothing to do"),
        (status = 400, description = "The signature is wrong", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Send it again", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn razorpay_hook(
    State(state): State<AppState>,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Problem> {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let tenant = ids(path).map_err(|_| bad_signature())?;
    let signature = header("x-razorpay-signature").ok_or_else(bad_signature)?;
    let scope = state.db.resolve_payment_hook(tenant).await?;
    let scope = scope.ok_or_else(bad_signature)?;
    let body = read(body)?;
    let vault = state.vault.tenant(scope.tenant());
    let message = hook::Message {
        body: &body,
        signature,
        event_id: header("x-razorpay-event-id"),
    };
    let mut tx = state.db.tenant_tx(&scope, "payments.hook").await?;
    let outcomes = hook::accept(&mut tx, &vault, message, OffsetDateTime::now_utc()).await?;
    react(&mut tx, &state.vault, &outcomes).await?;
    tx.commit().await?;
    Ok(StatusCode::OK)
}
