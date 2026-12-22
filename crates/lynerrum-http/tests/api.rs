// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use lynerrum_db::Db;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_http::{AppState, Settings, router};
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tower::ServiceExt as _;
use uuid::Uuid;

const RECEIPTS: &str = "/v1/stock/receipts";
const HOLDS: &str = "/v1/stock/holds";

struct Shop {
    t: TestDb,
    app: Router,
    key: String,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

fn state(db: Db) -> AppState {
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    AppState::new(db, vault, Settings::default())
}

async fn shop() -> Shop {
    let t = test_support::fresh().await;
    let app = router(state(t.db.clone()));
    let key = new_key(&t, "a", &["stock:read", "stock:write"]).await;
    Shop { t, app, key }
}

async fn new_key(t: &TestDb, slug: &str, permissions: &[&str]) -> String {
    let tenant = t.owner.create_tenant(slug).await.unwrap();
    t.owner.create_key(tenant, permissions).await.unwrap()
}

async fn send(app: &Router, request: Request<Body>) -> Reply {
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    Reply {
        status: parts.status,
        headers: parts.headers,
        body,
    }
}

fn request(method: &str, path: &str, key: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {key}"))
}

async fn get(app: &Router, key: &str, path: &str) -> Reply {
    send(app, request("GET", path, key).body(Body::empty()).unwrap()).await
}

async fn delete(app: &Router, key: &str, path: &str) -> Reply {
    send(
        app,
        request("DELETE", path, key).body(Body::empty()).unwrap(),
    )
    .await
}

async fn post(app: &Router, key: &str, path: &str, attempt: &str, body: impl Into<Body>) -> Reply {
    let request = request("POST", path, key)
        .header("content-type", "application/json")
        .header("idempotency-key", attempt)
        .body(body.into())
        .unwrap();
    send(app, request).await
}

fn line(variant: Uuid, location: Uuid, quantity: u32) -> Value {
    json!({ "variant_id": variant, "location_id": location, "quantity": quantity })
}

impl Shop {
    async fn receive(&self, quantity: u32) -> (Uuid, Uuid) {
        let (variant, location) = (Uuid::now_v7(), Uuid::now_v7());
        let body = line(variant, location, quantity).to_string();
        let attempt = variant.to_string();
        let reply = post(&self.app, &self.key, RECEIPTS, &attempt, body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
        (variant, location)
    }

    async fn hold(&self, attempt: &str, body: &Value) -> Reply {
        post(&self.app, &self.key, HOLDS, attempt, body.to_string()).await
    }

    async fn level(&self, (variant, location): (Uuid, Uuid)) -> Value {
        let path = format!("/v1/stock/levels/{variant}/{location}");
        let reply = get(&self.app, &self.key, &path).await;
        assert_eq!(reply.status, StatusCode::OK);
        reply.body
    }
}

/// Checks the shape every error has, and that nothing internal shows.
fn assert_problem(reply: &Reply, status: StatusCode, code: &str) {
    assert_eq!(reply.status, status, "{}", reply.body);
    assert_eq!(reply.headers["content-type"], "application/problem+json");
    assert_eq!(reply.body["code"], code);
    assert_eq!(reply.body["status"], status.as_u16());
    assert!(!reply.body["detail"].as_str().unwrap().is_empty());
    let id = reply.body["request_id"].as_str().unwrap();
    assert_eq!(reply.headers["x-request-id"], id);
    let text = reply.body.to_string().to_lowercase();
    for word in ["sql", "postgres", "lynerrum_app", "relation", "127.0.0.1"] {
        assert!(!text.contains(word), "{word} in {text}");
    }
}

/// The body without the one field that always differs.
fn without_id(mut body: Value) -> Value {
    body.as_object_mut().unwrap().remove("request_id").unwrap();
    body
}

#[tokio::test]
async fn missing_and_bad_keys_get_401() {
    let shop = shop().await;
    let path = format!("/v1/stock/levels/{}/{}", Uuid::now_v7(), Uuid::now_v7());
    let missing = Request::get(&path).body(Body::empty()).unwrap();
    let missing = send(&shop.app, missing).await;
    let wrong_scheme = Request::get(&path)
        .header("authorization", format!("Basic {}", shop.key))
        .body(Body::empty())
        .unwrap();
    let wrong_scheme = send(&shop.app, wrong_scheme).await;
    let unknown = format!("ly_{}", "A".repeat(43));
    let unknown = get(&shop.app, &unknown, &path).await;
    let malformed = get(&shop.app, "nonsense", &path).await;
    for reply in [&missing, &wrong_scheme, &unknown, &malformed] {
        assert_problem(reply, StatusCode::UNAUTHORIZED, "unauthorized");
        assert_eq!(reply.headers["www-authenticate"], "Bearer");
        assert_eq!(
            without_id(reply.body.clone()),
            without_id(missing.body.clone())
        );
    }
}

#[tokio::test]
async fn missing_permission_gets_403() {
    let shop = shop().await;
    let reader = new_key(&shop.t, "reader", &["stock:read"]).await;
    let writer = new_key(&shop.t, "writer", &["stock:write"]).await;
    let body = line(Uuid::now_v7(), Uuid::now_v7(), 1).to_string();
    let hold = format!("{HOLDS}/{}", Uuid::now_v7());
    let level = format!("/v1/stock/levels/{}/{}", Uuid::now_v7(), Uuid::now_v7());
    for reply in [
        post(&shop.app, &reader, RECEIPTS, "attempt-1", body.clone()).await,
        post(&shop.app, &reader, HOLDS, "attempt-1", body).await,
        delete(&shop.app, &reader, &hold).await,
        get(&shop.app, &writer, &level).await,
    ] {
        assert_problem(&reply, StatusCode::FORBIDDEN, "forbidden");
    }
}

#[tokio::test]
async fn other_tenants_hold_gets_404() {
    let shop = shop().await;
    let place = shop.receive(5).await;
    let hold = shop
        .hold(
            "order-0001",
            &json!({ "lines": [line(place.0, place.1, 2)] }),
        )
        .await;
    let theirs = format!("{HOLDS}/{}", hold.body["hold_id"].as_str().unwrap());
    let nobodys = format!("{HOLDS}/{}", Uuid::now_v7());

    let other = new_key(&shop.t, "b", &["stock:read", "stock:write"]).await;
    let theirs = delete(&shop.app, &other, &theirs).await;
    let nobodys = delete(&shop.app, &other, &nobodys).await;
    assert_problem(&theirs, StatusCode::NOT_FOUND, "not_found");
    assert_eq!(without_id(theirs.body), without_id(nobodys.body));
    assert_eq!(shop.level(place).await["held"], 2);
}

#[tokio::test]
async fn post_without_idempotency_key_gets_400() {
    let shop = shop().await;
    let body = line(Uuid::now_v7(), Uuid::now_v7(), 1).to_string();
    for path in [RECEIPTS, HOLDS] {
        let request = request("POST", path, &shop.key)
            .body(Body::from(body.clone()))
            .unwrap();
        let reply = send(&shop.app, request).await;
        assert_problem(&reply, StatusCode::BAD_REQUEST, "idempotency_key_required");
        let reply = post(&shop.app, &shop.key, path, "short", body.clone()).await;
        assert_problem(&reply, StatusCode::BAD_REQUEST, "idempotency_key_required");
    }
}

#[tokio::test]
async fn replay_returns_the_same_hold() {
    let shop = shop().await;
    let place = shop.receive(5).await;
    let body = json!({ "lines": [line(place.0, place.1, 2)] });
    let first = shop.hold("order-0001", &body).await;
    let second = shop.hold("order-0001", &body).await;
    assert_eq!(first.status, StatusCode::CREATED);
    assert_eq!(second.status, StatusCode::CREATED);
    assert_eq!(first.body, second.body);
    let level = shop.level(place).await;
    assert_eq!(
        (&level["held"], &level["available"]),
        (&json!(2), &json!(3))
    );
}

#[tokio::test]
async fn same_key_other_body_gets_409() {
    let shop = shop().await;
    let place = shop.receive(5).await;
    let one = json!({ "lines": [line(place.0, place.1, 1)] });
    let two = json!({ "lines": [line(place.0, place.1, 2)] });
    assert_eq!(shop.hold("order-0001", &one).await.status, 201);
    let reply = shop.hold("order-0001", &two).await;
    assert_problem(&reply, StatusCode::CONFLICT, "idempotency_mismatch");
    assert_eq!(shop.level(place).await["held"], 1);
}

#[tokio::test]
async fn unknown_field_gets_422() {
    let shop = shop().await;
    let mut good = line(Uuid::now_v7(), Uuid::now_v7(), 1);
    let cart = json!({ "lines": [good], "price": 1 });
    let reply = shop.hold("order-0001", &cart).await;
    assert_problem(&reply, StatusCode::UNPROCESSABLE_ENTITY, "invalid_body");
    assert!(reply.body["detail"].as_str().unwrap().contains("price"));

    good["price"] = json!(1);
    let reply = shop.hold("order-0001", &json!({ "lines": [good] })).await;
    assert_problem(&reply, StatusCode::UNPROCESSABLE_ENTITY, "invalid_body");
}

#[tokio::test]
async fn impossible_quantities_and_carts_get_422() {
    let shop = shop().await;
    let (v, l) = (Uuid::now_v7(), Uuid::now_v7());
    let mut negative = line(v, l, 1);
    negative["quantity"] = json!(-1);
    let mut fraction = line(v, l, 1);
    fraction["quantity"] = json!(1.5);
    let many = vec![line(v, l, 1); 201];
    for lines in [
        json!([line(v, l, 0)]),
        json!([line(v, l, 1_000_001)]),
        json!([negative]),
        json!([fraction]),
        json!([]),
        json!(many),
    ] {
        let reply = shop.hold("order-0001", &json!({ "lines": lines })).await;
        assert_problem(&reply, StatusCode::UNPROCESSABLE_ENTITY, "invalid_body");
    }
}

#[tokio::test]
async fn oversized_body_gets_413() {
    let shop = shop().await;
    let body = " ".repeat(64 * 1024 + 1);
    let reply = post(&shop.app, &shop.key, HOLDS, "order-0001", body).await;
    assert_problem(&reply, StatusCode::PAYLOAD_TOO_LARGE, "body_too_large");
}

#[tokio::test]
async fn deeply_nested_json_gets_4xx() {
    let shop = shop().await;
    for body in [
        "[".repeat(10_000),
        format!("{{\"lines\":{}", "[".repeat(10_000)),
    ] {
        let reply = post(&shop.app, &shop.key, HOLDS, "order-0001", body).await;
        assert!(reply.status.is_client_error());
        let code = reply.body["code"].as_str().unwrap().to_owned();
        assert_problem(&reply, reply.status, &code);
    }
    let live = Request::get("/health/live").body(Body::empty()).unwrap();
    assert_eq!(send(&shop.app, live).await.status, StatusCode::OK);
}

#[tokio::test]
async fn out_of_stock_gets_409_and_names_the_line() {
    let shop = shop().await;
    let plenty = shop.receive(5).await;
    let scarce = shop.receive(1).await;
    let body = json!({ "lines": [line(plenty.0, plenty.1, 1), line(scarce.0, scarce.1, 2)] });
    let reply = shop.hold("order-0001", &body).await;
    assert_problem(&reply, StatusCode::CONFLICT, "out_of_stock");
    assert_eq!(reply.body["variant_id"], json!(scarce.0));
    assert_eq!(reply.body["location_id"], json!(scarce.1));
    assert_eq!(shop.level(plenty).await["held"], 0);

    // The refusal was not recorded, so the same attempt works once stock arrives.
    let more = line(scarce.0, scarce.1, 1).to_string();
    let received = post(&shop.app, &shop.key, RECEIPTS, "delivery-2", more).await;
    assert_eq!(received.status, StatusCode::CREATED);
    assert_eq!(shop.hold("order-0001", &body).await.status, 201);
}

#[tokio::test]
async fn releasing_a_hold_returns_the_stock() {
    let shop = shop().await;
    let place = shop.receive(5).await;
    let hold = shop
        .hold(
            "order-0001",
            &json!({ "lines": [line(place.0, place.1, 2)] }),
        )
        .await;
    assert!(hold.body["expires_at"].as_str().unwrap().ends_with('Z'));
    let path = format!("{HOLDS}/{}", hold.body["hold_id"].as_str().unwrap());
    for _ in 0..2 {
        let reply = delete(&shop.app, &shop.key, &path).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert_eq!(reply.body, Value::Null);
    }
    let level = shop.level(place).await;
    assert_eq!(
        level,
        json!({
            "variant_id": place.0, "location_id": place.1,
            "received": 5, "available": 5, "held": 0, "sold": 0,
        })
    );
}

#[tokio::test]
async fn busy_stock_gets_503_and_retry_after() {
    let shop = shop().await;
    let place = shop.receive(1).await;
    let hold = json!({ "lines": [line(place.0, place.1, 1)] });
    // Somebody else keeps the data to themselves.
    let mut blocker = shop.t.owner.pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE stock.hold IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let reply = shop.hold("order-0001", &hold).await;
    assert_problem(&reply, StatusCode::SERVICE_UNAVAILABLE, "busy");
    assert_eq!(reply.headers["retry-after"], "1");
}

#[tokio::test]
async fn unknown_paths_and_methods_get_problems() {
    let shop = shop().await;
    let reply = get(&shop.app, &shop.key, "/v1/nothing").await;
    assert_problem(&reply, StatusCode::NOT_FOUND, "not_found");
    let reply = get(&shop.app, &shop.key, HOLDS).await;
    assert_problem(&reply, StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed");
    let reply = get(&shop.app, &shop.key, "/v1/stock/levels/1/2").await;
    assert_problem(&reply, StatusCode::NOT_FOUND, "not_found");
}

#[tokio::test]
async fn openapi_describes_every_route() {
    let shop = shop().await;
    let doc = Request::get("/openapi.json").body(Body::empty()).unwrap();
    let doc = send(&shop.app, doc).await;
    assert_eq!(doc.status, StatusCode::OK);
    for (path, method) in [
        ("/health/live", "get"),
        ("/health/ready", "get"),
        (RECEIPTS, "post"),
        (HOLDS, "post"),
        ("/v1/stock/holds/{hold_id}", "delete"),
        ("/v1/stock/levels/{variant_id}/{location_id}", "get"),
    ] {
        assert!(
            doc.body["paths"][path][method].is_object(),
            "{method} {path}"
        );
    }
    let cart = &doc.body["components"]["schemas"]["NewHold"];
    assert_eq!(cart["additionalProperties"], json!(false));
}

/// Passes connections on to the test database until its tasks are dropped.
async fn proxy(url: &str) -> (String, JoinSet<()>) {
    let (login, rest) = url.split_once('@').unwrap();
    let (target, name) = rest.split_once('/').unwrap();
    let target = target.to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        let mut open = JoinSet::new();
        loop {
            let (mut near, _) = listener.accept().await.unwrap();
            let mut far = TcpStream::connect(&target).await.unwrap();
            open.spawn(async move {
                let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
            });
        }
    });
    (format!("{login}@{address}/{name}"), tasks)
}

#[tokio::test]
async fn database_down_gives_ready_503_without_details() {
    let t = test_support::fresh().await;
    let (url, tasks) = proxy(&t.app_url).await;
    let app = router(state(Db::connect(&url, 2).await.unwrap()));
    let ready = || Request::get("/health/ready").body(Body::empty()).unwrap();
    assert_eq!(send(&app, ready()).await.status, StatusCode::OK);

    drop(tasks);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let asked = Instant::now();
    let reply = send(&app, ready()).await;
    assert!(asked.elapsed() < Duration::from_secs(4));
    assert_problem(&reply, StatusCode::SERVICE_UNAVAILABLE, "not_ready");
    let live = Request::get("/health/live").body(Body::empty()).unwrap();
    assert_eq!(send(&app, live).await.status, StatusCode::OK);
}
