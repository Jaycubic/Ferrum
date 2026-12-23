// SPDX-License-Identifier: AGPL-3.0-only
//! A stand-in for Razorpay, built from its public documentation:
//! <https://razorpay.com/docs/api/orders/create/>,
//! <https://razorpay.com/docs/api/orders/fetch-payments/>,
//! <https://razorpay.com/docs/api/refunds/create-normal/>,
//! <https://razorpay.com/docs/webhooks/payloads/payments/>.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use lynerrum_net::Client;
use lynerrum_payments::{Gateways, RazorpayKeys};
use ring::hmac;
use serde_json::{Value, json};
use url::Url;

pub const KEY_ID: &str = "rzp_test_example1";
pub const SECRET: &str = "example-key-secret";
pub const HOOK_SECRET: &str = "example-hook-secret";

pub fn keys() -> RazorpayKeys {
    RazorpayKeys {
        key_id: KEY_ID.to_owned(),
        secret: SECRET.to_owned(),
        hook_secret: HOOK_SECRET.to_owned(),
    }
}

pub fn sign(secret: &str, message: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, message);
    tag.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
pub struct Bank {
    pub orders: Vec<Value>,
    pub payments: Vec<Value>,
    pub refunds: Vec<Value>,
    /// Refund answers by idempotency key.
    seen: HashMap<String, Value>,
    /// Every call gets a 500, and nothing happens.
    pub down: bool,
    /// Refunds happen, but the answer is a 500.
    pub lose_answers: bool,
    /// Refunds get a 400.
    pub refuse_refunds: bool,
    /// The status that a new refund has.
    pub refund_status: Option<&'static str>,
    /// Forgets idempotency keys, as a gateway does after some time.
    pub forgetful: bool,
}

#[derive(Clone)]
pub struct Fake {
    pub bank: Arc<Mutex<Bank>>,
    pub gateways: Gateways,
}

type Answer = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn fault(status: u16, reason: &str) -> (StatusCode, Json<Value>) {
    let body = json!({ "error": {
        "code": "BAD_REQUEST_ERROR", "reason": reason,
        "description": "Text that may name Asha Example",
    }});
    (StatusCode::from_u16(status).unwrap(), Json(body))
}

fn enter(bank: &Bank, headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    let expected = format!("Basic {}", STANDARD.encode(format!("{KEY_ID}:{SECRET}")));
    if headers["authorization"] != expected.as_str() {
        return Err(fault(401, "wrong_keys"));
    }
    if bank.down {
        return Err(fault(500, "down"));
    }
    Ok(())
}

type Shared = State<Arc<Mutex<Bank>>>;

async fn create_order(State(bank): Shared, headers: HeaderMap, Json(body): Json<Value>) -> Answer {
    let mut bank = bank.lock().unwrap();
    enter(&bank, &headers)?;
    assert!(body["receipt"].as_str().unwrap().len() <= 40);
    if bank.orders.iter().any(|o| o["receipt"] == body["receipt"]) {
        return Err(fault(400, "receipt_used"));
    }
    let order = json!({
        "id": format!("order_{:06}", bank.orders.len() + 1), "entity": "order",
        "amount": body["amount"], "currency": body["currency"], "receipt": body["receipt"],
        "status": "created",
    });
    bank.orders.push(order.clone());
    Ok(Json(order))
}

async fn order_payments(
    State(bank): Shared,
    headers: HeaderMap,
    Path(order): Path<String>,
) -> Answer {
    let bank = bank.lock().unwrap();
    enter(&bank, &headers)?;
    let items: Vec<_> = bank
        .payments
        .iter()
        .filter(|p| p["order_id"] == order.as_str())
        .cloned()
        .collect();
    Ok(Json(
        json!({ "entity": "collection", "count": items.len(), "items": items }),
    ))
}

async fn capture(
    State(bank): Shared,
    headers: HeaderMap,
    Path(payment): Path<String>,
    Json(body): Json<Value>,
) -> Answer {
    let mut bank = bank.lock().unwrap();
    enter(&bank, &headers)?;
    let found = bank
        .payments
        .iter_mut()
        .find(|p| p["id"] == payment.as_str());
    let found = found.ok_or_else(|| fault(400, "unknown"))?;
    if found["status"] != "authorized" || found["amount"] != body["amount"] {
        return Err(fault(400, "not_authorized"));
    }
    found["status"] = json!("captured");
    Ok(Json(found.clone()))
}

async fn create_refund(
    State(bank): Shared,
    headers: HeaderMap,
    Path(payment): Path<String>,
    Json(body): Json<Value>,
) -> Answer {
    let mut bank = bank.lock().unwrap();
    enter(&bank, &headers)?;
    let key = headers["x-refund-idempotency"].to_str().unwrap().to_owned();
    assert!(key.len() >= 10);
    if let Some(earlier) = bank.seen.get(&key)
        && !bank.forgetful
    {
        return Ok(Json(earlier.clone()));
    }
    if bank.refuse_refunds {
        return Err(fault(400, "insufficient_balance"));
    }
    let sum = |rows: &[Value], field: &str| -> i64 {
        rows.iter()
            .filter(|r| r[field] == payment.as_str())
            .map(|r| r["amount"].as_i64().unwrap())
            .sum()
    };
    let paid = sum(&bank.payments, "id");
    let returned = sum(&bank.refunds, "payment_id");
    if returned + body["amount"].as_i64().unwrap() > paid {
        return Err(fault(400, "more_than_paid"));
    }
    let refund = json!({
        "id": format!("rfnd_{:06}", bank.refunds.len() + 1), "entity": "refund",
        "amount": body["amount"], "currency": "INR", "payment_id": payment,
        "receipt": body["receipt"], "status": bank.refund_status.unwrap_or("processed"),
    });
    bank.refunds.push(refund.clone());
    bank.seen.insert(key, refund.clone());
    if bank.lose_answers {
        return Err(fault(500, "lost"));
    }
    Ok(Json(refund))
}

async fn payment_refunds(
    State(bank): Shared,
    headers: HeaderMap,
    Path(payment): Path<String>,
) -> Answer {
    let bank = bank.lock().unwrap();
    enter(&bank, &headers)?;
    let items: Vec<_> = bank
        .refunds
        .iter()
        .filter(|r| r["payment_id"] == payment.as_str())
        .cloned()
        .collect();
    Ok(Json(json!({ "entity": "collection", "items": items })))
}

async fn one_refund(State(bank): Shared, headers: HeaderMap, Path(refund): Path<String>) -> Answer {
    let bank = bank.lock().unwrap();
    enter(&bank, &headers)?;
    let found = bank.refunds.iter().find(|r| r["id"] == refund.as_str());
    found
        .cloned()
        .map(Json)
        .ok_or_else(|| fault(404, "unknown"))
}

impl Fake {
    pub async fn start() -> Self {
        let bank = Arc::new(Mutex::new(Bank::default()));
        let app = Router::new()
            .route("/v1/orders", post(create_order))
            .route("/v1/orders/{id}/payments", get(order_payments))
            .route("/v1/payments/{id}/capture", post(capture))
            .route("/v1/payments/{id}/refund", post(create_refund))
            .route("/v1/payments/{id}/refunds", get(payment_refunds))
            .route("/v1/refunds/{id}", get(one_refund))
            .with_state(bank.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base: Url = base.parse().unwrap();
        Self {
            bank,
            gateways: Gateways::with_razorpay_at(Client::for_tests(), base),
        }
    }

    pub fn set(&self, change: impl FnOnce(&mut Bank)) {
        change(&mut self.bank.lock().unwrap());
    }

    /// The buyer pays. Returns the gateway's payment.
    pub fn pay(&self, gateway_order: &str, status: &str) -> Value {
        let mut bank = self.bank.lock().unwrap();
        let order = bank.orders.iter().find(|o| o["id"] == gateway_order);
        let order = order.unwrap().clone();
        let payment = json!({
            "id": format!("pay_{:06}", bank.payments.len() + 1), "entity": "payment",
            "amount": order["amount"], "currency": order["currency"], "status": status,
            "order_id": gateway_order, "method": "upi",
            // The gateway sends these. Lynerrum must not keep them.
            "email": "asha@example.test", "contact": "+919876543210", "vpa": "asha@example",
            "error_reason": if status == "failed" { json!("payment_failed") } else { Value::Null },
        });
        bank.payments.push(payment.clone());
        payment
    }
}

/// The body of a message about a payment.
pub fn payment_event(event: &str, payment: &Value, created_at: i64) -> Vec<u8> {
    json!({
        "entity": "event", "account_id": "acc_example", "event": event, "contains": ["payment"],
        "payload": { "payment": { "entity": payment } }, "created_at": created_at,
    })
    .to_string()
    .into_bytes()
}

pub fn refund_event(event: &str, refund: &Value, created_at: i64) -> Vec<u8> {
    json!({
        "entity": "event", "event": event, "contains": ["refund"],
        "payload": { "refund": { "entity": refund } }, "created_at": created_at,
    })
    .to_string()
    .into_bytes()
}

pub fn dispute_event(id: &str, payment: &Value, amount: i64, created_at: i64) -> Vec<u8> {
    json!({
        "entity": "event", "event": "payment.dispute.lost", "contains": ["payment", "dispute"],
        "payload": {
            "payment": { "entity": payment },
            "dispute": { "entity": {
                "id": id, "payment_id": payment["id"], "amount": amount, "currency": "INR",
                "amount_deducted": amount, "status": "lost",
            }},
        },
        "created_at": created_at,
    })
    .to_string()
    .into_bytes()
}
