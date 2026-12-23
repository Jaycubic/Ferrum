// SPDX-License-Identifier: AGPL-3.0-only
//! Payments, the journal and webhooks over HTTP.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use lynerrum_db::TenantScope;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_http::{AppState, Settings, router};
use lynerrum_kernel::{Currency, Money};
use lynerrum_payments::{Method, NewPayment, Next, opened, start};
use lynerrum_vault::{TenantVault, Vault};
use ring::hmac;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const PAYMENTS: &str = "/v1/settings/payments";
const HOOKS: &str = "/v1/webhooks";
const SECRET: &str = "example-key-secret";
const HOOK_SECRET: &str = "example-hook-secret";
const HOST: &str = "shop.example.test";

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

struct Shop {
    t: TestDb,
    a: TenantScope,
    app: Router,
    key: String,
    vault: Vault,
}

async fn shop() -> Shop {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    t.owner.add_domain(a.tenant(), HOST).await.unwrap();
    let all = lynerrum_http::PERMISSIONS;
    let key = t.owner.create_key(a.tenant(), &all).await.unwrap();
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    let app = router(AppState::new(
        t.db.clone(),
        vault.clone(),
        Settings::default(),
    ));
    Shop {
        t,
        a,
        app,
        key,
        vault,
    }
}

async fn send(app: &Router, request: Request<Body>) -> Reply {
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.unwrap();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

fn assert_problem(reply: &Reply, status: u16, code: &str) {
    assert_eq!(reply.status.as_u16(), status, "{}", reply.body);
    assert_eq!(reply.headers["content-type"], "application/problem+json");
    assert_eq!(reply.body["code"], code, "{}", reply.body);
}

fn staff_routes(id: Uuid) -> Vec<(&'static str, String, Value, &'static str)> {
    let hook = json!({ "url": "https://hooks.example.test/", "events": ["order.paid"] });
    let mut change = hook.clone();
    change["active"] = json!(true);
    let one = format!("{HOOKS}/{id}");
    let none = Value::Null;
    vec![
        ("GET", PAYMENTS.into(), none.clone(), "settings:read"),
        ("PUT", PAYMENTS.into(), all_methods(), "settings:write"),
        ("GET", "/v1/payments".into(), none.clone(), "orders:read"),
        (
            "GET",
            "/v1/payments/differences".into(),
            none.clone(),
            "orders:read",
        ),
        (
            "GET",
            "/v1/ledger/balances".into(),
            none.clone(),
            "reports:read",
        ),
        ("GET", "/v1/journal".into(), none.clone(), "reports:read"),
        (
            "GET",
            "/v1/journal/seals".into(),
            none.clone(),
            "reports:read",
        ),
        (
            "GET",
            "/v1/journal/key".into(),
            none.clone(),
            "reports:read",
        ),
        ("GET", HOOKS.into(), none.clone(), "webhooks:manage"),
        ("POST", HOOKS.into(), hook, "webhooks:manage"),
        ("PUT", one.clone(), change, "webhooks:manage"),
        ("DELETE", one.clone(), none.clone(), "webhooks:manage"),
        (
            "POST",
            format!("{one}/test"),
            none.clone(),
            "webhooks:manage",
        ),
        ("GET", format!("{one}/deliveries"), none, "webhooks:manage"),
    ]
}

fn all_methods() -> Value {
    json!({
        "test": true, "cod": true, "credit": true, "razorpay": true,
        "razorpay_keys": {
            "key_id": "rzp_test_example1", "secret": SECRET, "hook_secret": HOOK_SECRET,
        },
    })
}

async fn call(app: &Router, key: Option<&str>, method: &str, path: &str, body: &Value) -> Reply {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("idempotency-key", Uuid::now_v7().to_string());
    if let Some(key) = key {
        request = request.header("authorization", format!("Bearer {key}"));
    }
    let body = if body.is_null() {
        Body::empty()
    } else {
        Body::from(body.to_string())
    };
    send(app, request.body(body).unwrap()).await
}

impl Shop {
    async fn staff(&self, method: &str, path: &str, body: &Value) -> Reply {
        call(&self.app, Some(&self.key), method, path, body).await
    }

    async fn visitor(&self, path: &str, body: &Value) -> Reply {
        let request = Request::post(path)
            .header("host", HOST)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        send(&self.app, request).await
    }

    async fn gateway(&self, tenant: Uuid, body: &str, signature: Option<&str>) -> Reply {
        let mut request = Request::post(format!("/hooks/razorpay/{tenant}"))
            .header("x-razorpay-event-id", Uuid::now_v7().to_string());
        if let Some(signature) = signature {
            request = request.header("x-razorpay-signature", signature);
        }
        send(
            &self.app,
            request.body(Body::from(body.to_owned())).unwrap(),
        )
        .await
    }

    fn sealed(&self) -> TenantVault {
        self.vault.tenant(self.a.tenant())
    }

    async fn payment(&self, method: Method) -> NewPayment {
        let new = NewPayment {
            payment: Uuid::now_v7(),
            order: Uuid::now_v7(),
            party: None,
            method,
            amount: Money::new(1_000, Currency::INR),
        };
        let mut tx = self.t.db.tenant_tx(&self.a, "test").await.unwrap();
        start(&mut tx, &self.sealed(), &new).await.unwrap();
        tx.commit().await.unwrap();
        new
    }
}

fn sign(secret: &str, body: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, body.as_bytes());
    tag.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn every_staff_route_needs_a_login_and_its_permission() {
    let shop = shop().await;
    for (method, path, body, permission) in staff_routes(Uuid::now_v7()) {
        let reply = call(&shop.app, None, method, &path, &body).await;
        assert_problem(&reply, 401, "unauthorized");
        let others: Vec<&str> = lynerrum_http::PERMISSIONS
            .into_iter()
            .filter(|p| *p != permission)
            .collect();
        let key = shop.t.owner.create_key(shop.a.tenant(), &others).await;
        let reply = call(&shop.app, Some(&key.unwrap()), method, &path, &body).await;
        assert_problem(&reply, 403, "forbidden");
        let key = shop
            .t
            .owner
            .create_key(shop.a.tenant(), &[permission])
            .await;
        let reply = call(&shop.app, Some(&key.unwrap()), method, &path, &body).await;
        let known = !path.contains("/v1/webhooks/");
        assert_eq!(reply.status.is_success(), known, "{method} {path}");
        if !known {
            assert_problem(&reply, 404, "not_found");
        }
    }
}

#[tokio::test]
async fn payment_settings_never_show_a_secret() {
    let shop = shop().await;
    let nothing = shop.staff("GET", PAYMENTS, &Value::Null).await;
    let path = format!("/hooks/razorpay/{}", shop.a.tenant().0);
    let mut expected = json!({
        "test": false, "cod": false, "credit": false, "razorpay": false,
        "razorpay_key_id": null, "razorpay_hook_path": path,
    });
    assert_eq!(nothing.body, expected);

    let mut replies = vec![shop.staff("PUT", PAYMENTS, &all_methods()).await];
    replies.push(shop.staff("GET", PAYMENTS, &Value::Null).await);
    replies.push(shop.staff("GET", "/v1/journal", &Value::Null).await);
    for reply in &replies {
        assert_eq!(reply.status, 200);
        let text = reply.body.to_string();
        assert!(!text.contains(SECRET) && !text.contains(HOOK_SECRET));
    }
    for method in ["test", "cod", "credit", "razorpay"] {
        expected[method] = json!(true);
    }
    expected["razorpay_key_id"] = json!("rzp_test_example1");
    assert_eq!(replies[0].body, expected);
    assert_eq!(replies[1].body, expected);
    let entry = &replies[2].body["items"][0];
    assert_eq!(entry["kind"], "gateway.changed");
    assert_eq!(
        (&entry["seq"], &entry["sealed"]),
        (&Value::Null, &json!(false))
    );

    // Neither the request nor the answer that is kept for a repeat holds them.
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let kept: String = sqlx::query_scalar(
        "SELECT string_agg(row_to_json(i)::text, '') FROM platform.idempotency AS i",
    )
    .fetch_one(tx.conn())
    .await
    .unwrap();
    assert!(!kept.contains("rzp_test") && !kept.contains(SECRET));
}

#[tokio::test]
async fn settings_and_webhooks_check_what_they_are_given() {
    let shop = shop().await;
    let mut unknown = all_methods();
    unknown["paypal"] = json!(true);
    let reply = shop.staff("PUT", PAYMENTS, &unknown).await;
    assert_problem(&reply, 422, "invalid_body");
    let mut weak = all_methods();
    weak["razorpay_keys"]["hook_secret"] = json!("short");
    let reply = shop.staff("PUT", PAYMENTS, &weak).await;
    assert_problem(&reply, 422, "invalid_gateway_keys");
    assert!(!reply.body.to_string().contains("short"));

    for (url, events, code) in [
        (
            "http://hooks.example.test/",
            json!(["order.paid"]),
            "invalid_url",
        ),
        ("https://10.0.0.1/", json!(["order.paid"]), "invalid_url"),
        ("https://hooks.example.test/", json!([]), "invalid_events"),
        (
            "https://hooks.example.test/",
            json!(["staff.changed"]),
            "invalid_events",
        ),
    ] {
        let body = json!({ "url": url, "events": events });
        let reply = shop.staff("POST", HOOKS, &body).await;
        assert_problem(&reply, 422, code);
    }
    for path in [
        "/v1/payments?limit=0",
        "/v1/payments?limit=101",
        "/v1/payments?state=lost",
        "/v1/payments?tenant=x",
        "/v1/journal?limit=1000",
        "/v1/journal?after=x",
        "/v1/journal/seals?limit=0",
    ] {
        let reply = shop.staff("GET", path, &Value::Null).await;
        assert_problem(&reply, 422, "invalid_query");
    }
}

#[tokio::test]
async fn a_webhook_lives_and_its_secret_is_shown_once() {
    let shop = shop().await;
    let body = json!({ "url": "https://hooks.example.test/", "events": ["order.paid"] });
    let request = |key: &str| {
        Request::post(HOOKS)
            .header("authorization", format!("Bearer {}", shop.key))
            .header("idempotency-key", key)
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let made = send(&shop.app, request("attempt-1")).await;
    assert_eq!(made.status, 201, "{}", made.body);
    // A repeat of the same request, whose answer may have been lost, shows it again.
    let again = send(&shop.app, request("attempt-1")).await;
    assert_eq!(made.body, again.body);
    let secret = made.body["secret"].as_str().unwrap();
    assert!(secret.starts_with("whsec_"));
    let id = made.body["webhook"]["id"].as_str().unwrap();
    let one = format!("{HOOKS}/{id}");

    let list = shop.staff("GET", HOOKS, &Value::Null).await;
    assert_eq!(list.body, json!([made.body["webhook"]]));
    let change = json!({
        "url": "https://hooks.example.test/two", "events": ["order.placed"], "active": true,
    });
    let changed = shop.staff("PUT", &one, &change).await;
    assert_eq!(changed.body["url"], "https://hooks.example.test/two");
    assert!(changed.body.get("secret").is_none());

    let test = shop
        .staff("POST", &format!("{one}/test"), &Value::Null)
        .await;
    assert_eq!(test.status, 201);
    let log = shop
        .staff("GET", &format!("{one}/deliveries"), &Value::Null)
        .await;
    assert_eq!(log.body["items"][0]["id"], test.body["delivery_id"]);
    assert_eq!(log.body["items"][0]["state"], "queued");
    assert_eq!(shop.staff("DELETE", &one, &Value::Null).await.status, 204);
    let gone = shop.staff("DELETE", &one, &Value::Null).await;
    assert_problem(&gone, 404, "not_found");
}

/// T1: another tenant's things are not found, by whichever route.
#[tokio::test]
async fn another_tenant_sees_nothing_of_this_one() {
    let shop = shop().await;
    shop.staff("PUT", PAYMENTS, &all_methods()).await;
    let body = json!({ "url": "https://hooks.example.test/", "events": ["order.paid"] });
    let made = shop.staff("POST", HOOKS, &body).await;
    let hook: Uuid = made.body["webhook"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let payment = shop.payment(Method::Test).await;
    let path = format!("/shop/test-payments/{}", payment.payment);
    let paid = shop.visitor(&path, &json!({ "outcome": "paid" })).await;
    assert_eq!(paid.status, 200, "{}", paid.body);

    let b = shop.t.tenant("b").await;
    let key = shop
        .t
        .owner
        .create_key(b.tenant(), &lynerrum_http::PERMISSIONS);
    let key = key.await.unwrap();
    for (method, path, body, _) in staff_routes(hook) {
        if path.contains("/v1/webhooks/") {
            let reply = call(&shop.app, Some(&key), method, &path, &body).await;
            assert_problem(&reply, 404, "not_found");
        } else if method == "GET" {
            let mine = shop.staff(method, &path, &body).await;
            assert_eq!(mine.status, 200);
            let theirs = call(&shop.app, Some(&key), method, &path, &body).await;
            let empty = [json!([]), json!({ "items": [], "next": null })];
            match path.as_str() {
                PAYMENTS => assert_eq!(theirs.body["razorpay_key_id"], Value::Null),
                "/v1/journal/key" => assert_ne!(theirs.body, mine.body),
                _ => assert!(empty.contains(&theirs.body), "{path}: {}", theirs.body),
            }
        }
    }
    // Nor does the other shop's address reach this one's payments.
    shop.t
        .owner
        .add_domain(b.tenant(), "b.example.test")
        .await
        .unwrap();
    for (path, body) in [
        (path, json!({ "outcome": "failed" })),
        (
            format!("/shop/payments/{}/razorpay", payment.payment),
            json!({ "gateway_payment_id": "pay_1", "signature": "00" }),
        ),
    ] {
        let request = Request::post(path)
            .header("host", "b.example.test")
            .body(Body::from(body.to_string()))
            .unwrap();
        assert_problem(&send(&shop.app, request).await, 404, "not_found");
    }
}

#[tokio::test]
async fn payments_are_listed_in_pages() {
    let shop = shop().await;
    shop.staff("PUT", PAYMENTS, &all_methods()).await;
    let mut made = Vec::new();
    for _ in 0..3 {
        made.push(shop.payment(Method::Cod).await);
    }
    let first = shop
        .staff("GET", "/v1/payments?limit=2", &Value::Null)
        .await;
    assert_eq!(first.body["items"].as_array().unwrap().len(), 2);
    assert_eq!(first.body["items"][0]["id"], json!(made[2].payment));
    assert_eq!(
        first.body["items"][0]["amount"],
        json!({ "amount": 1000, "currency": "INR" })
    );
    let next = first.body["next"].as_str().unwrap();
    let path = format!("/v1/payments?limit=2&after={next}");
    let second = shop.staff("GET", &path, &Value::Null).await;
    assert_eq!(second.body["items"][0]["id"], json!(made[0].payment));
    assert_eq!(second.body["next"], Value::Null);
    let path = format!("/v1/payments?state=pending&order_id={}", made[1].order);
    let one = shop.staff("GET", &path, &Value::Null).await;
    assert_eq!(one.body["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_test_payment_can_be_made_only_where_it_is_switched_on() {
    let shop = shop().await;
    let mut settings = all_methods();
    shop.staff("PUT", PAYMENTS, &settings).await;
    let payment = shop.payment(Method::Test).await;
    let real = shop.payment(Method::Razorpay).await;
    let path = format!("/shop/test-payments/{}", payment.payment);
    let paid = json!({ "outcome": "paid" });
    let refused = shop
        .visitor(&path, &json!({ "outcome": "paid", "amount": 1 }))
        .await;
    assert_problem(&refused, 422, "invalid_body");
    let refused = shop
        .visitor(&format!("/shop/test-payments/{}", real.payment), &paid)
        .await;
    assert_problem(&refused, 404, "not_found");

    settings["test"] = json!(false);
    shop.staff("PUT", PAYMENTS, &settings).await;
    assert_problem(&shop.visitor(&path, &paid).await, 404, "not_found");
    settings["test"] = json!(true);
    shop.staff("PUT", PAYMENTS, &settings).await;
    for _ in 0..2 {
        let reply = shop.visitor(&path, &paid).await;
        let expected = json!({ "payment_id": payment.payment, "state": "paid" });
        assert_eq!(reply.body, expected);
    }
    let balances = shop.staff("GET", "/v1/ledger/balances", &Value::Null).await;
    let sum: i64 = balances
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["balance"]["amount"].as_i64().unwrap())
        .sum();
    assert_eq!((sum, balances.body.as_array().unwrap().len()), (0, 2));
}

/// T6 at the route: no login, but nothing happens without the right signature, and
/// the answer does not say which tenants exist.
#[tokio::test]
async fn the_gateways_messages_need_a_signature() {
    let shop = shop().await;
    shop.staff("PUT", PAYMENTS, &all_methods()).await;
    let new = shop.payment(Method::Razorpay).await;
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let next = opened(&mut tx, &shop.sealed(), new.payment, "order_example1").await;
    assert!(matches!(next.unwrap(), Next::Razorpay { .. }));
    tx.commit().await.unwrap();
    let body = json!({
        "event": "payment.captured",
        "created_at": time::OffsetDateTime::now_utc().unix_timestamp(),
        "payload": { "payment": { "entity": {
            "id": "pay_example1", "order_id": "order_example1", "status": "captured",
            "amount": 1000, "currency": "INR",
        }}},
    })
    .to_string();
    let right = sign(HOOK_SECRET, &body);
    let tenant = shop.a.tenant().0;
    let b = shop.t.tenant("b").await;
    let refusals = [
        shop.gateway(tenant, &body, None).await,
        shop.gateway(tenant, &body, Some("00")).await,
        shop.gateway(tenant, &body, Some(&sign(SECRET, &body)))
            .await,
        shop.gateway(tenant, &body.replace("1000", "2000"), Some(&right))
            .await,
        shop.gateway(b.tenant().0, &body, Some(&right)).await,
        shop.gateway(Uuid::now_v7(), &body, Some(&right)).await,
    ];
    let mut first = None;
    for mut reply in refusals {
        assert_problem(&reply, 400, "bad_signature");
        reply.body["request_id"] = Value::Null;
        assert_eq!(*first.get_or_insert(reply.body.clone()), reply.body);
    }
    let path = format!("/v1/payments?order_id={}", new.order);
    let known = shop.staff("GET", &path, &Value::Null).await;
    assert_eq!(known.body["items"][0]["state"], "pending");

    for _ in 0..2 {
        assert_eq!(shop.gateway(tenant, &body, Some(&right)).await.status, 200);
    }
    let known = shop.staff("GET", &path, &Value::Null).await;
    assert_eq!(known.body["items"][0]["state"], "paid");
    let nonsense = "not json";
    let signature = sign(HOOK_SECRET, nonsense);
    let reply = shop.gateway(tenant, nonsense, Some(&signature)).await;
    assert_eq!(reply.status, 200);
}

#[tokio::test]
async fn openapi_describes_every_route_of_money() {
    let shop = shop().await;
    let request = Request::get("/openapi.json").body(Body::empty()).unwrap();
    let doc = send(&shop.app, request).await.body;
    for (path, method) in [
        (PAYMENTS, "get"),
        (PAYMENTS, "put"),
        ("/v1/payments", "get"),
        ("/v1/payments/differences", "get"),
        ("/v1/ledger/balances", "get"),
        ("/shop/test-payments/{payment_id}", "post"),
        ("/shop/payments/{payment_id}/razorpay", "post"),
        ("/hooks/razorpay/{tenant_id}", "post"),
        ("/v1/journal", "get"),
        ("/v1/journal/seals", "get"),
        ("/v1/journal/key", "get"),
        (HOOKS, "get"),
        (HOOKS, "post"),
        ("/v1/webhooks/{webhook_id}", "put"),
        ("/v1/webhooks/{webhook_id}", "delete"),
        ("/v1/webhooks/{webhook_id}/test", "post"),
        ("/v1/webhooks/{webhook_id}/deliveries", "get"),
    ] {
        assert!(doc["paths"][path][method].is_object(), "{method} {path}");
    }
    assert_eq!(
        doc["components"]["schemas"]["Money"]["properties"]["amount"]["format"],
        "int64"
    );
}
