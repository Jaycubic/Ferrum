// SPDX-License-Identifier: AGPL-3.0-only
//! Carts, checkout, orders and returns over HTTP, with a stand-in for the gateway.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../lynerrum-payments/tests/fake/mod.rs"]
mod fake;
#[path = "google/issuer.rs"]
mod issuer;
#[path = "orders/reports.rs"]
mod reports;
#[path = "orders/rules.rs"]
mod rules;
#[path = "orders/trade.rs"]
mod trade;

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use fake::{Fake, payment_event};
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{TenantScope, TenantTx};
use lynerrum_http::{AppState, PERMISSIONS, Settings, WebFiles, router};
use lynerrum_identity::{Email, NewPassword, customer, mail, staff};
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use sqlx::Connection as _;
use time::OffsetDateTime;
use tokio::task::JoinSet;
use tower::ServiceExt as _;
use uuid::Uuid;

const DELIVERY: i64 = 5_000;

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Reply {
    fn ok(self) -> Value {
        assert!(self.status.is_success(), "{} {}", self.status, self.body);
        self.body
    }

    fn is(&self, status: u16, code: &str) {
        assert_eq!(self.status.as_u16(), status, "{}", self.body);
        assert_eq!(self.body["code"], code, "{}", self.body);
        assert_eq!(self.headers["content-type"], "application/problem+json");
    }

    /// The cookie that this answer sets.
    fn cookie(&self) -> String {
        let all = self.headers["set-cookie"].to_str().unwrap();
        all.split(';').next().unwrap().to_owned()
    }
}

struct Shop {
    t: Arc<TestDb>,
    a: TenantScope,
    app: Router,
    vault: Vault,
    fake: Fake,
    host: String,
    key: String,
    variants: Vec<String>,
}

impl Shop {
    async fn new(units: i64) -> Self {
        Self::with_web(units, None).await
    }

    async fn with_web(units: i64, web: Option<Arc<WebFiles>>) -> Self {
        let t = Arc::new(test_support::fresh().await);
        let fake = Fake::start().await;
        let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
        let settings = Settings {
            gateways: fake.gateways.clone(),
            web,
            ..Settings::default()
        };
        let app = router(AppState::new(t.db.clone(), vault.clone(), settings));
        Self::open(t, app, vault, fake, "a", units).await
    }

    async fn neighbour(&self) -> Self {
        let (t, app) = (Arc::clone(&self.t), self.app.clone());
        let (vault, fake) = (self.vault.clone(), self.fake.clone());
        Self::open(t, app, vault, fake, "b", 5).await
    }

    async fn open(
        t: Arc<TestDb>,
        app: Router,
        vault: Vault,
        fake: Fake,
        slug: &str,
        units: i64,
    ) -> Self {
        let a = t.tenant(slug).await;
        let host = format!("{slug}.example.test");
        t.owner.add_domain(a.tenant(), &host).await.unwrap();
        let key = t.owner.create_key(a.tenant(), &PERMISSIONS).await.unwrap();
        let mut shop = Self {
            t,
            a,
            app,
            vault,
            fake,
            host,
            key,
            variants: Vec::new(),
        };
        let settings = json!({
            "name": "Example Shop", "tagline": null, "logo_id": null, "currency": "INR",
            "locale": "en-IN", "return_days": 7,
            "theme": { "accent": "#003366", "font": "anek", "radius": 8, "mode": "light",
                       "density": "comfortable" },
            "legal": {
                "business_name": "Example Traders", "address": "1 Example Road, Mumbai 400001",
                "gstin": null, "support_email": "help@example.test",
                "support_phone": "+91 98765 43210", "grievance_officer": "Grievance Desk",
            },
            "payment_methods": ["test", "razorpay", "cod"], "home": [],
        });
        shop.staff("PUT", "/v1/settings/shop", &settings).await.ok();
        let zone = json!({
            "prefixes": ["4"], "min_days": 1, "max_days": 3, "cost": inr(DELIVERY),
            "free_above": null, "cash_on_delivery": true,
        });
        let rules = json!({ "origin_state": "27", "zones": [zone] });
        shop.staff("PUT", "/v1/settings/delivery", &rules)
            .await
            .ok();
        let methods = json!({
            "test": true, "cod": true, "credit": true, "razorpay": true,
            "razorpay_keys": { "key_id": fake::KEY_ID, "secret": fake::SECRET,
                               "hook_secret": fake::HOOK_SECRET },
        });
        shop.staff("PUT", "/v1/settings/payments", &methods)
            .await
            .ok();
        let variant = |sku: &str, size: &str| {
            json!({
                "sku": sku, "title": size, "options": { "Size": size }, "barcode": null,
                "weight_grams": 200, "pack_size": 1, "active": true,
            })
        };
        let product = json!({
            "slug": "shirt", "title": "Shirt", "brand": "Loomcraft",
            "description": [{ "type": "paragraph", "text": "Soft and strong." }],
            "category_ids": [], "attributes": [], "media_ids": [],
            "variants": [variant("SH-S", "S"), variant("SH-M", "M")],
            "state": "active", "hsn": "6109", "tax_class": "standard",
            "country_of_origin": "India", "maker": null,
        });
        let product = shop.staff("POST", "/v1/products", &product).await.ok();
        let place = json!({ "name": "Store", "pincode": "400001", "state_code": "27",
                            "active": true });
        let place = shop.staff("POST", "/v1/locations", &place).await.ok();
        let lists = shop
            .staff("GET", "/v1/price-lists", &Value::Null)
            .await
            .ok();
        let list = lists[0]["id"].as_str().unwrap().to_owned();
        for one in product["variants"].as_array().unwrap() {
            let id = one["id"].as_str().unwrap().to_owned();
            let tier = json!({ "min_quantity": 1, "unit": inr(100_000) });
            let path = format!("/v1/price-lists/{list}/prices/{id}");
            shop.staff("PUT", &path, &json!({ "tiers": [tier] }))
                .await
                .ok();
            let mut tx = shop.tx().await;
            let line = lynerrum_stock::Line {
                variant: lynerrum_kernel::VariantId(id.parse().unwrap()),
                location: lynerrum_kernel::LocationId(
                    place["id"].as_str().unwrap().parse().unwrap(),
                ),
                qty: lynerrum_kernel::Qty::new(units.try_into().unwrap()).unwrap(),
            };
            lynerrum_stock::receive(&mut tx, line).await.unwrap();
            tx.commit().await.unwrap();
            shop.variants.push(id);
        }
        shop
    }

    async fn tx(&self) -> TenantTx {
        self.t.db.tenant_tx(&self.a, "test").await.unwrap()
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &Value,
    ) -> Reply {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", &self.host);
        let mut names = Vec::new();
        for (name, value) in headers {
            names.push(*name);
            request = request.header(*name, *value);
        }
        if names.contains(&"x-lynerrum-embed") {
            request = request.header("sec-fetch-site", "cross-site");
        } else if names.contains(&"cookie") {
            request = request.header("sec-fetch-site", "same-origin");
        }
        if !names.contains(&"idempotency-key") {
            request = request.header("idempotency-key", Uuid::now_v7().to_string());
        }
        let body = if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        };
        let request = request.body(body).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 1 << 22).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn staff(&self, method: &str, path: &str, body: &Value) -> Reply {
        self.with_key(&self.key, method, path, body).await
    }

    async fn with_key(&self, key: &str, method: &str, path: &str, body: &Value) -> Reply {
        let bearer = format!("Bearer {key}");
        self.send(method, path, &[("authorization", &bearer)], body)
            .await
    }

    async fn visit(&self, cookie: &str, method: &str, path: &str, body: &Value) -> Reply {
        self.send(method, path, &[("cookie", cookie)], body).await
    }

    /// A visitor with this many of the first product in the cart. Returns the cookie.
    async fn cart(&self, quantity: i64) -> String {
        let path = format!("/shop/cart/lines/{}", self.variants[0]);
        let reply = self
            .send("PUT", &path, &[], &json!({ "quantity": quantity }))
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply.cookie()
    }

    async fn checkout(&self, cookie: &str, key: &str, body: &Value) -> Reply {
        let headers = [("cookie", cookie), ("idempotency-key", key)];
        self.send("POST", "/shop/checkout", &headers, body).await
    }

    /// Orders one unit in a new cart. Returns the answer of the checkout.
    async fn order(&self, method: &str) -> Value {
        let cookie = self.cart(1).await;
        let body = request(method, 100_000 + DELIVERY);
        self.checkout(&cookie, &Uuid::now_v7().to_string(), &body)
            .await
            .ok()
    }

    async fn pays(&self, result: &Value, outcome: &str) -> Reply {
        let url = result["next"]["url"].as_str().unwrap();
        let payment = url.split(['/', '?']).nth(3).unwrap();
        let path = format!("/shop/test-payments/{payment}");
        self.send("POST", &path, &[], &json!({ "outcome": outcome }))
            .await
    }

    async fn paid(&self) -> Value {
        let result = self.order("test").await;
        self.pays(&result, "paid").await.ok();
        self.look(&result["order"]).await
    }

    /// The order as its buyer sees it.
    async fn look(&self, order: &Value) -> Value {
        self.send("GET", &link(order, ""), &[], &Value::Null)
            .await
            .ok()
            .clone()
    }

    async fn count(&self, sql: &'static str) -> i64 {
        let mut tx = self.t.owner.tenant_tx(&self.a, "test").await.unwrap();
        sqlx::query_scalar(sql).fetch_one(tx.conn()).await.unwrap()
    }

    async fn staff_cookie(&self, permissions: &[&str]) -> String {
        let mut tx = self.tx().await;
        let email = Email::parse("meera@example.test").unwrap();
        let all: Vec<String> = permissions.iter().map(|p| (*p).to_owned()).collect();
        let invite = staff::invite_owner(&mut tx, &self.vault, &email, &all)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let password = NewPassword::new("seven green mangoes".to_owned(), &email).unwrap();
        let password = staff::HashedPassword::new(password).await.unwrap();
        let mut tx = self.tx().await;
        let (_, token) = staff::accept(&mut tx, &self.vault, &invite, password)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        format!("__Host-lynerrum_staff={}", token.unwrap().as_str())
    }

    async fn sign_ins_are_fresh(&self, fresh: bool) {
        let mut admin = sqlx::PgConnection::connect(&self.t.admin_url)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE identity.staff_session SET fresh_until = now()
                 + CASE WHEN $1 THEN interval '1 minute' ELSE interval '-1 minute' END",
        )
        .bind(fresh)
        .execute(&mut admin)
        .await
        .unwrap();
    }

    async fn customer_cookie(&self, email: &str) -> String {
        let mut tx = self.tx().await;
        let email = Email::parse(email).unwrap();
        let id = customer::find_or_create(&mut tx, &self.vault, &email, "Asha")
            .await
            .unwrap();
        let token = customer::open_session(&mut tx, &self.vault, id)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        format!("__Host-lynerrum_customer={}", token.as_str())
    }

    /// Signs in with a code from the mail, in a browser that has this cookie.
    async fn code_cookie(&self, browser: &str, email: &str) -> String {
        let ask = json!({ "email": email });
        let asked = self
            .visit(browser, "POST", "/shop/session/code", &ask)
            .await;
        assert_eq!(asked.status, StatusCode::NO_CONTENT, "{}", asked.body);
        let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
        let mut code = String::new();
        while let Some(mail) = mail::next(&mut tx, &self.vault).await.unwrap() {
            mail::sent(&mut tx, mail.id).await.unwrap();
            if mail.to == email {
                code = mail.subject.split(' ').next().unwrap().to_owned();
            }
        }
        tx.commit().await.unwrap();
        let body = json!({ "email": email, "code": code });
        let reply = self.visit(browser, "POST", "/shop/session", &body).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply.cookie()
    }

    /// A user of a host that sends this address without checking it, as a cookie.
    async fn claimant(&self, email: &str) -> String {
        let user = json!({ "subject": "mallory", "email": email, "name": "Mallory" });
        let made = self.staff("POST", "/v1/host-sessions", &user).await.ok();
        let body = json!({ "token": made["token"], "code": null });
        let reply = self.visit("a=b", "POST", "/shop/session/host", &body).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let mut set = reply.headers.get_all("set-cookie").iter();
        let set = set.find(|v| !v.to_str().unwrap().contains("Max-Age=0"));
        let set = set.unwrap().to_str().unwrap();
        set.split(';').next().unwrap().to_owned()
    }

    async fn hook(&self, body: &[u8], signature: &str, event: &str) -> Reply {
        let request = Request::post(format!("/hooks/razorpay/{}", self.a.tenant().0))
            .header("x-razorpay-event-id", event)
            .header("x-razorpay-signature", signature)
            .body(Body::from(body.to_vec()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 1 << 20).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }
}

fn inr(amount: i64) -> Value {
    json!({ "amount": amount, "currency": "INR" })
}

fn link(order: &Value, more: &str) -> String {
    let text = |name: &str| order[name].as_str().unwrap().to_owned();
    // A later answer has no token, so tests keep the first one in `order`.
    format!(
        "/shop/orders/{}{more}?token={}",
        text("number"),
        text("token")
    )
}

fn request(method: &str, total: i64) -> Value {
    json!({
        "email": "asha@example.test",
        "shipping": {
            "name": "Asha Example", "phone": "+91 98765 43210", "line1": "2 Sample Street",
            "line2": null, "city": "Mumbai", "state_code": "27", "pincode": "400001",
        },
        "billing": null, "gstin": null, "payment_method": method, "expected_total": inr(total),
    })
}

#[tokio::test]
async fn a_visitor_fills_a_cart_and_orders() {
    let shop = Shop::new(5).await;
    let empty = shop.send("GET", "/shop/cart", &[], &Value::Null).await;
    assert!(!empty.headers.contains_key("set-cookie"));
    assert_eq!(empty.ok()["lines"], json!([]));

    let path = format!("/shop/cart/lines/{}", shop.variants[0]);
    let first = shop
        .send("PUT", &path, &[], &json!({ "quantity": 1 }))
        .await;
    let set = first.headers["set-cookie"].to_str().unwrap().to_owned();
    for part in [
        "__Host-lynerrum_cart=",
        "HttpOnly",
        "Secure",
        "SameSite=Lax",
    ] {
        assert!(set.contains(part), "{set}");
    }
    let cookie = first.cookie();
    let cart = shop
        .visit(&cookie, "PUT", &path, &json!({ "quantity": 2 }))
        .await
        .ok();
    assert_eq!(cart["quote"]["total"], inr(200_000));
    assert_eq!(cart["lines"][0]["product_slug"], "shirt");
    shop.visit(&cookie, "PUT", &path, &json!({ "quantity": 6 }))
        .await
        .is(409, "out_of_stock");
    shop.visit(
        &cookie,
        "PUT",
        "/shop/cart/coupon",
        &json!({ "code": "NOPE" }),
    )
    .await
    .is(422, "coupon_not_valid");

    // The buyer agreed to a total without delivery: they see the new one first.
    let key = Uuid::now_v7().to_string();
    let changed = shop
        .checkout(&cookie, &key, &request("test", 200_000))
        .await;
    changed.is(409, "price_changed");
    assert_eq!(changed.body["quote"]["total"], inr(200_000 + DELIVERY));
    let cart = shop
        .visit(&cookie, "GET", "/shop/cart", &Value::Null)
        .await
        .ok();
    assert_eq!(cart["quote"]["total"], inr(200_000 + DELIVERY));

    let mut body = request("test", 200_000 + DELIVERY);
    body["quote"] = cart["quote"].clone();
    let result = shop.checkout(&cookie, &key, &body).await;
    assert_eq!(result.status, StatusCode::CREATED, "{}", result.body);
    let order = result.body["order"].clone();
    assert_eq!(order["state"], "payment_pending");
    assert_eq!(result.body["next"]["type"], "redirect");
    shop.pays(&result.body, "paid").await.ok();
    let now = shop.look(&order).await;
    assert_eq!(
        (&now["state"], &now["total"]),
        (&json!("paid"), &order["total"])
    );
    let cart = shop
        .visit(&cookie, "GET", "/shop/cart", &Value::Null)
        .await
        .ok();
    assert_eq!(cart["lines"], json!([]));
    let invoice = shop
        .send("GET", &link(&order, "/invoice"), &[], &Value::Null)
        .await
        .ok();
    assert_eq!(invoice["total"], order["total"]);
    assert_eq!(invoice["seller"]["state_code"], "27");
    shop.checkout(&cookie, &Uuid::now_v7().to_string(), &body)
        .await
        .is(409, "cart_empty");
}

/// T3 and T4: a double click, and a repeat after the answer was lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_double_click_places_one_order() {
    let shop = Arc::new(Shop::new(5).await);
    let cookie = shop.cart(1).await;
    let key = Uuid::now_v7().to_string();
    let body = request("cod", 100_000 + DELIVERY);
    let mut clicks = JoinSet::new();
    for _ in 0..8 {
        let (shop, cookie) = (Arc::clone(&shop), cookie.clone());
        let (key, body) = (key.clone(), body.clone());
        clicks.spawn(async move {
            for _ in 0..30 {
                let reply = shop.checkout(&cookie, &key, &body).await;
                if reply.status != StatusCode::SERVICE_UNAVAILABLE {
                    return reply.ok();
                }
            }
            panic!("still busy");
        });
    }
    let mut numbers = std::collections::BTreeSet::new();
    while let Some(result) = clicks.join_next().await {
        let result = result.unwrap();
        numbers.insert(result["order"]["number"].as_str().unwrap().to_owned());
        assert!(result["order"]["token"].is_string());
    }
    assert_eq!(numbers.len(), 1);
    assert_eq!(shop.count("SELECT count(*) FROM orders.head").await, 1);
    assert_eq!(shop.count("SELECT count(*) FROM orders.invoice").await, 1);
    // The same key for something else, and by somebody else.
    shop.checkout(&cookie, &key, &request("test", 100_000 + DELIVERY))
        .await
        .is(409, "idempotency_mismatch");
    let other = shop.cart(1).await;
    shop.checkout(&other, &key, &body)
        .await
        .is(409, "idempotency_mismatch");
}

/// T5 and T7.
#[tokio::test]
async fn a_price_from_the_browser_is_never_used() {
    let shop = Shop::new(5).await;
    let cookie = shop.cart(1).await;
    let key = || Uuid::now_v7().to_string();
    for (field, value) in [
        (
            "lines",
            json!([{ "variant_id": shop.variants[0], "quantity": 1, "unit": 1 }]),
        ),
        ("total", inr(1)),
        ("price", inr(1)),
        ("customer", json!(Uuid::now_v7())),
        ("needs_approval", json!(false)),
        ("price_list", json!(Uuid::now_v7())),
    ] {
        let mut body = request("test", 1);
        body[field] = value;
        shop.checkout(&cookie, &key(), &body)
            .await
            .is(422, "invalid_body");
    }
    shop.checkout(&cookie, &key(), &request("test", 1))
        .await
        .is(409, "price_changed");
    let cart = shop
        .visit(&cookie, "GET", "/shop/cart", &Value::Null)
        .await
        .ok();
    let mut body = request("test", 1);
    body["quote"] = cart["quote"].clone();
    body["quote"]["total"] = inr(1);
    shop.checkout(&cookie, &key(), &body)
        .await
        .is(422, "bad_quote");
    shop.checkout(&cookie, &key(), &request("credit", 200_000))
        .await
        .is(422, "payment_method_not_offered");
    let path = format!("/shop/cart/lines/{}", shop.variants[0]);
    let priced = json!({ "quantity": 1, "unit": inr(1) });
    shop.visit(&cookie, "PUT", &path, &priced)
        .await
        .is(422, "invalid_body");
    assert_eq!(shop.count("SELECT count(*) FROM orders.head").await, 0);
    // What the buyer agreed to is only a limit.
    let result = shop
        .checkout(&cookie, &key(), &request("test", 999_999_999))
        .await
        .ok();
    assert_eq!(result["order"]["total"], inr(100_000 + DELIVERY));
}

/// T4 and T6, from the cart to the bank and back.
#[tokio::test]
async fn a_gateway_payment_from_checkout_to_refund() {
    let shop = Shop::new(5).await;
    let cookie = shop.cart(1).await;
    let key = Uuid::now_v7().to_string();
    let body = request("razorpay", 100_000 + DELIVERY);
    // The gateway is down. The order stands, and the same request goes on with it.
    shop.fake.set(|bank| bank.down = true);
    shop.checkout(&cookie, &key, &body)
        .await
        .is(503, "gateway_unavailable");
    shop.fake.set(|bank| bank.down = false);
    let result = shop.checkout(&cookie, &key, &body).await.ok();
    assert_eq!(shop.count("SELECT count(*) FROM orders.head").await, 1);
    let next = &result["next"];
    assert_eq!(next["type"], "razorpay");
    assert_eq!(next["amount"], inr(100_000 + DELIVERY));
    let order = &result["order"];

    let gateway_order = next["gateway_order_id"].as_str().unwrap();
    let theirs = shop.fake.pay(gateway_order, "captured");
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let message = payment_event("payment.captured", &theirs, now);
    let signature = fake::sign(fake::HOOK_SECRET, &message);
    let forged = fake::sign("another-secret-word", &message);
    shop.hook(&message, &forged, "evt_1")
        .await
        .is(400, "bad_signature");
    assert_eq!(shop.look(order).await["state"], "payment_pending");
    let mut wrong = theirs.clone();
    wrong["amount"] = json!(1);
    let cheap = payment_event("payment.captured", &wrong, now);
    let cheap_signature = fake::sign(fake::HOOK_SECRET, &cheap);
    shop.hook(&cheap, &cheap_signature, "evt_2").await;
    assert_eq!(shop.look(order).await["state"], "payment_pending");
    for _ in 0..3 {
        let reply = shop.hook(&message, &signature, "evt_3").await;
        assert_eq!(reply.status, StatusCode::OK);
    }
    let paid = shop.look(order).await;
    assert_eq!(
        (&paid["state"], &paid["payment_state"]),
        (&json!("paid"), &json!("paid"))
    );
    assert_eq!(shop.count("SELECT count(*) FROM orders.invoice").await, 1);

    // The buyer cancels, and the worker sends the money back once.
    shop.send("POST", &link(order, "/cancel"), &[], &Value::Null)
        .await
        .ok();
    assert_eq!(shop.look(order).await["state"], "cancelled");
    for _ in 0..2 {
        send_refunds(&shop).await;
    }
    let end = shop.look(order).await;
    assert_eq!(end["payment_state"], "refunded");
    assert_eq!(end["refunded"], end["total"]);
    assert_eq!(shop.fake.bank.lock().unwrap().refunds.len(), 1);
    let notes = shop
        .send("GET", &link(order, "/credit-notes"), &[], &Value::Null)
        .await
        .ok();
    assert_eq!(notes[0]["total"], end["total"]);
}

fn staff_routes(id: Uuid) -> Vec<(&'static str, String, &'static str)> {
    let one = format!("/v1/orders/{id}");
    vec![
        ("GET", "/v1/orders".into(), "orders:read"),
        ("GET", "/v1/orders/counts".into(), "orders:read"),
        ("GET", one.clone(), "orders:read"),
        ("GET", format!("{one}/invoice"), "orders:read"),
        ("GET", format!("{one}/credit-notes"), "orders:read"),
        ("GET", "/v1/returns".into(), "orders:read"),
        ("POST", format!("{one}/shipments"), "orders:write"),
        ("POST", format!("{one}/deliver"), "orders:write"),
        ("POST", format!("{one}/cancel"), "orders:write"),
        ("POST", format!("{one}/payment-received"), "orders:write"),
        ("POST", format!("{one}/notes"), "orders:write"),
        ("POST", format!("{one}/returns"), "orders:write"),
        ("PUT", format!("/v1/returns/{id}"), "orders:write"),
        ("POST", format!("{one}/refunds"), "orders:refund"),
    ]
}

#[tokio::test]
async fn every_staff_route_needs_a_login_and_its_permission() {
    let shop = Shop::new(5).await;
    for (method, path, permission) in staff_routes(Uuid::now_v7()) {
        shop.send(method, &path, &[], &json!({}))
            .await
            .is(401, "unauthorized");
        let others: Vec<&str> = PERMISSIONS
            .into_iter()
            .filter(|one| *one != permission)
            .collect();
        let tenant = shop.a.tenant();
        let key = shop.t.owner.create_key(tenant, &others).await.unwrap();
        shop.with_key(&key, method, &path, &json!({}))
            .await
            .is(403, "forbidden");
    }
    shop.send("GET", "/shop/me/orders", &[], &Value::Null)
        .await
        .is(401, "unauthorized");
}

/// T1: a neighbour with every permission, the right ids and the right tokens.
#[tokio::test]
async fn another_shop_sees_and_changes_nothing() {
    let shop = Shop::new(5).await;
    let b = shop.neighbour().await;
    let result = shop.order("test").await;
    shop.pays(&result, "paid").await.ok();
    let order = &result["order"];
    let id: Uuid = order["id"].as_str().unwrap().parse().unwrap();
    let bodies = |path: &str| match path.rsplit('/').next().unwrap() {
        "shipments" => json!({ "carrier": "Post", "tracking": null,
            "lines": [{ "variant_id": shop.variants[0], "quantity": 1 }] }),
        "deliver" => json!({ "shipment_id": Uuid::now_v7() }),
        "cancel" => json!({ "reason": "x" }),
        "notes" => json!({ "text": "x" }),
        "refunds" => json!({ "amount": inr(1), "reason": "x", "restock": false }),
        "returns" => json!({ "reason": "x",
            "lines": [{ "variant_id": shop.variants[0], "quantity": 1 }] }),
        "payment-received" => Value::Null,
        _ => json!({ "state": "approved" }),
    };
    for (method, path, _) in staff_routes(id) {
        if ["/v1/orders", "/v1/returns"].contains(&path.as_str()) {
            let list = b.staff(method, &path, &Value::Null).await.ok();
            assert_eq!(list["items"], json!([]));
        } else if path == "/v1/orders/counts" {
            assert_eq!(b.staff(method, &path, &Value::Null).await.ok()["paid"], 0);
        } else {
            let body = if method == "GET" {
                Value::Null
            } else {
                bodies(&path)
            };
            b.staff(method, &path, &body).await.is(404, "not_found");
        }
    }
    for more in ["", "/invoice", "/credit-notes"] {
        b.send("GET", &link(order, more), &[], &Value::Null)
            .await
            .is(404, "not_found");
    }
    b.send("POST", &link(order, "/cancel"), &[], &Value::Null)
        .await
        .is(404, "not_found");
    let cookie = shop.cart(1).await;
    let cart = b
        .visit(&cookie, "GET", "/shop/cart", &Value::Null)
        .await
        .ok();
    assert_eq!(cart["lines"], json!([]));
    assert_eq!(shop.look(order).await["state"], "paid");
}

#[tokio::test]
async fn an_order_opens_only_with_its_token_or_to_its_customer() {
    let shop = Shop::new(5).await;
    let result = shop.order("cod").await;
    let order = &result["order"];
    let path = format!("/shop/orders/{}", order["number"].as_str().unwrap());
    let wrong = format!("{path}?token={}", "A".repeat(32));
    for path in [&path, &wrong, &"/shop/orders/F-AAA-AAA-AAA".to_owned()] {
        shop.send("GET", path, &[], &Value::Null)
            .await
            .is(404, "not_found");
    }
    let ravi = shop.customer_cookie("ravi@example.test").await;
    shop.visit(&ravi, "GET", &path, &Value::Null)
        .await
        .is(404, "not_found");
    let theirs = shop
        .visit(&ravi, "GET", "/shop/me/orders", &Value::Null)
        .await
        .ok();
    assert_eq!(theirs["items"], json!([]));
    // The buyer ordered as a guest, and proves the address later.
    let asha = shop.customer_cookie("asha@example.test").await;
    let mine = shop
        .visit(&asha, "GET", "/shop/me/orders", &Value::Null)
        .await
        .ok();
    assert_eq!(mine["items"][0]["number"], order["number"]);
    assert!(mine["items"][0].get("token").is_none());
    shop.visit(&asha, "GET", &path, &Value::Null).await.ok();
    let all = shop.staff("GET", "/v1/customers", &Value::Null).await.ok();
    let row = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["email"] == "asha@example.test")
        .unwrap()
        .clone();
    assert_eq!(
        (&row["orders"], &row["spent"]),
        (&json!(1), &order["total"])
    );
    let export = shop
        .visit(&asha, "GET", "/shop/me/export", &Value::Null)
        .await
        .ok();
    assert_eq!(export["orders"][0]["order"]["number"], order["number"]);
}

#[tokio::test]
async fn the_desk_sends_takes_back_and_refunds() {
    let shop = Shop::new(5).await;
    let result = shop.order("test").await;
    shop.pays(&result, "paid").await.ok();
    let order = &result["order"];
    let at = format!("/v1/orders/{}", order["id"].as_str().unwrap());
    let lines = json!([{ "variant_id": shop.variants[0], "quantity": 1 }]);
    let ask = json!({ "lines": lines, "reason": "Too small" });
    shop.send("POST", &link(order, "/returns"), &[], &ask)
        .await
        .is(409, "order_state");
    let parcel = json!({ "carrier": "Example Post", "tracking": "EP1", "lines": lines });
    let sent = shop
        .staff("POST", &format!("{at}/shipments"), &parcel)
        .await
        .ok();
    assert_eq!(sent["state"], "fulfilling");
    shop.staff("POST", &format!("{at}/shipments"), &parcel)
        .await
        .is(409, "too_many_units");
    shop.staff("POST", &format!("{at}/cancel"), &json!({ "reason": "x" }))
        .await
        .is(409, "too_late");
    let shipment = json!({ "shipment_id": sent["shipments"][0]["id"] });
    let done = shop
        .staff("POST", &format!("{at}/deliver"), &shipment)
        .await
        .ok();
    assert_eq!(done["state"], "completed");
    let noted = shop
        .staff(
            "POST",
            &format!("{at}/notes"),
            &json!({ "text": "Called twice" }),
        )
        .await
        .ok();
    assert!(noted.to_string().contains("Called twice"));
    assert!(!shop.look(order).await.to_string().contains("Called twice"));

    let back = shop
        .send("POST", &link(order, "/returns"), &[], &ask)
        .await
        .ok();
    let step = format!("/v1/returns/{}", back["id"].as_str().unwrap());
    let go = |body: Value| {
        let (shop, step) = (&shop, step.clone());
        async move { shop.staff("PUT", &step, &body).await }
    };
    go(json!({ "state": "received" }))
        .await
        .is(409, "order_state");
    go(json!({ "state": "requested" }))
        .await
        .is(422, "invalid_body");
    go(json!({ "state": "approved" })).await.ok();
    go(json!({ "state": "received" })).await.ok();
    let waiting = shop
        .staff("GET", "/v1/returns?state=received", &Value::Null)
        .await
        .ok();
    assert_eq!(waiting["items"][0]["order_number"], order["number"]);
    let closed = go(json!({ "state": "refunded", "refund": inr(100_000) }))
        .await
        .ok();
    assert_eq!(closed["state"], "refunded");
    send_refunds(&shop).await;
    let end = shop.look(order).await;
    assert_eq!(end["refunded"], inr(100_000));
    assert_eq!(end["payment_state"], "partly_refunded");
}

/// A review needs a parcel with this product that arrived at this customer.
#[tokio::test]
async fn whoever_received_a_product_can_review_it() {
    let shop = Shop::new(5).await;
    let asha = shop.customer_cookie("asha@example.test").await;
    let path = format!("/shop/cart/lines/{}", shop.variants[0]);
    shop.visit(&asha, "PUT", &path, &json!({ "quantity": 1 }))
        .await
        .ok();
    let key = Uuid::now_v7().to_string();
    let body = request("cod", 100_000 + DELIVERY);
    let result = shop.checkout(&asha, &key, &body).await.ok();
    let reviews = "/shop/products/shirt/reviews";
    let review = json!({ "rating": 5, "title": "Fine", "text": "Good" });
    let write = async |cookie: &str| shop.visit(cookie, "POST", reviews, &review).await;
    write(&asha).await.is(403, "not_delivered");

    let at = format!("/v1/orders/{}", result["order"]["id"].as_str().unwrap());
    let lines = json!([{ "variant_id": shop.variants[0], "quantity": 1 }]);
    let parcel = json!({ "carrier": "Example Post", "tracking": null, "lines": lines });
    let sent = shop
        .staff("POST", &format!("{at}/shipments"), &parcel)
        .await
        .ok();
    write(&asha).await.is(403, "not_delivered");
    let arrived = json!({ "shipment_id": sent["shipments"][0]["id"] });
    shop.staff("POST", &format!("{at}/deliver"), &arrived)
        .await
        .ok();

    let other = shop.customer_cookie("bilal@example.test").await;
    write(&other).await.is(403, "not_delivered");
    let today = shop
        .staff("GET", "/v1/reports/today", &Value::Null)
        .await
        .ok();
    assert_eq!(today["reviews_waiting"], 0);
    assert_eq!(write(&asha).await.status, StatusCode::CREATED);
    write(&asha).await.is(409, "already_reviewed");
    let today = shop
        .staff("GET", "/v1/reports/today", &Value::Null)
        .await
        .ok();
    assert_eq!(today["reviews_waiting"], 1);
}

/// The plan stops new orders of both kinds and leaves the stock alone.
#[tokio::test]
async fn a_full_plan_takes_no_more_orders() {
    let shop = Shop::new(5).await;
    let cookie = shop.cart(1).await;
    let key = Uuid::now_v7().to_string();
    let body = request("cod", 100_000 + DELIVERY);
    let first = shop.checkout(&cookie, &key, &body).await.ok();
    let mut admin = sqlx::PgConnection::connect(&shop.t.admin_url)
        .await
        .unwrap();
    for sql in [
        "INSERT INTO tenancy.plan (code, name, monthly, currency, orders_per_month)
         VALUES ('one', 'One', 0, 'INR', 1)",
        "UPDATE tenancy.shop SET plan = 'one' WHERE tenant_id = $1::uuid",
        "UPDATE tenancy.usage SET orders_30_days = 1 WHERE tenant_id = $1::uuid",
    ] {
        let mut query = sqlx::query(sql);
        if sql.contains("$1") {
            query = query.bind(shop.a.tenant().0);
        }
        query.execute(&mut admin).await.unwrap();
    }
    let next = shop.cart(1).await;
    let fresh = Uuid::now_v7().to_string();
    shop.checkout(&next, &fresh, &body)
        .await
        .is(403, "plan_limit");
    // The order that was placed still answers.
    let again = shop.checkout(&cookie, &key, &body).await.ok();
    assert_eq!(again["order"]["id"], first["order"]["id"]);
    let (_, admin_cookie, _) = trade::school(&shop, 1_000_000).await;
    shop.visit(
        &admin_cookie,
        "POST",
        "/trade/orders",
        &trade::order(&shop, 1, 100_000 + DELIVERY),
    )
    .await
    .is(403, "plan_limit");
    assert_eq!(shop.count("SELECT count(*) FROM orders.head").await, 1);
}

/// The state decides which tax the invoice shows, so a buyer cannot choose freely.
#[tokio::test]
async fn a_state_that_cannot_be_right_is_refused() {
    let shop = Shop::new(5).await;
    let cookie = shop.cart(1).await;
    for state in ["29", "28", "99"] {
        let mut body = request("test", 100_000 + DELIVERY);
        body["shipping"]["state_code"] = json!(state);
        let reply = shop
            .checkout(&cookie, &Uuid::now_v7().to_string(), &body)
            .await;
        reply.is(422, "invalid_body");
        assert!(reply.body["detail"].to_string().contains("state_code"));
    }
    assert_eq!(shop.count("SELECT count(*) FROM orders.head").await, 0);
}

/// Money on delivery is recorded by hand, so a stolen session must not do it.
#[tokio::test]
async fn staff_record_money_only_after_a_fresh_sign_in() {
    let shop = Shop::new(5).await;
    let order = shop.order("cod").await["order"].clone();
    let at = format!(
        "/v1/orders/{}/payment-received",
        order["id"].as_str().unwrap()
    );
    let cookie = shop.staff_cookie(&PERMISSIONS).await;
    shop.sign_ins_are_fresh(false).await;
    shop.visit(&cookie, "POST", &at, &Value::Null)
        .await
        .is(403, "fresh_sign_in_required");
    assert_eq!(shop.look(&order).await["payment_state"], "pending");
    shop.sign_ins_are_fresh(true).await;
    let after = shop.visit(&cookie, "POST", &at, &Value::Null).await.ok();
    assert_eq!(after["payment_state"], "paid");
}

#[tokio::test]
async fn staff_refund_only_after_a_fresh_sign_in() {
    let shop = Shop::new(5).await;
    let order = shop.paid().await;
    let at = format!("/v1/orders/{}/refunds", order["id"].as_str().unwrap());
    let body = json!({ "amount": inr(500), "reason": "A dent", "restock": false });
    let key = shop.t.owner.create_key(shop.a.tenant(), &PERMISSIONS);
    let key = key.await.unwrap();
    for amount in [
        json!({ "amount": 500, "currency": "USD" }),
        inr(0),
        inr(-1),
        inr(i64::MAX),
    ] {
        let wrong = json!({ "amount": amount, "reason": "A dent", "restock": false });
        let refused = shop.with_key(&key, "POST", &at, &wrong).await;
        assert!(refused.status.is_client_error(), "{amount}");
    }
    let cookie = shop.staff_cookie(&PERMISSIONS).await;
    let mut tx = shop.t.owner.tenant_tx(&shop.a, "test").await.unwrap();
    sqlx::query("UPDATE identity.staff_session SET fresh_until = now() - interval '1 minute'")
        .execute(tx.conn())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    shop.visit(&cookie, "POST", &at, &body)
        .await
        .is(403, "fresh_sign_in_required");
    let fresh = shop.staff_cookie(&PERMISSIONS).await;
    let after = shop.visit(&fresh, "POST", &at, &body).await.ok();
    // The gateway returns the money later, when the worker asks it to.
    assert_eq!(after["refunded"], inr(0));
    send_refunds(&shop).await;
    let one = format!("/v1/orders/{}", order["id"].as_str().unwrap());
    let after = shop.visit(&fresh, "GET", &one, &Value::Null).await.ok();
    assert_eq!(after["refunded"], inr(500));
    // Staff read a name in the list of events, and the buyer does not.
    assert!(after["events"].to_string().contains("meera"));
}

#[tokio::test]
async fn personal_data_needs_its_permission() {
    let shop = Shop::new(5).await;
    let order = shop.paid().await;
    let tenant = shop.a.tenant();
    let key = shop
        .t
        .owner
        .create_key(tenant, &["orders:read"])
        .await
        .unwrap();
    let at = format!("/v1/orders/{}", order["id"].as_str().unwrap());
    for path in [at.as_str(), "/v1/orders"] {
        let seen = shop.with_key(&key, "GET", path, &Value::Null).await.ok();
        let text = seen.to_string();
        for hidden in ["asha", "Asha", "Sample Street", "98765"] {
            assert!(!text.contains(hidden), "{hidden} in {path}");
        }
        assert!(text.contains("Mumbai"));
    }
    for path in [
        format!("{at}/invoice"),
        "/v1/orders?q=asha%40example.test".to_owned(),
    ] {
        shop.with_key(&key, "GET", &path, &Value::Null)
            .await
            .is(403, "forbidden");
    }
    let found = shop
        .staff("GET", "/v1/orders?q=asha%40example.test", &Value::Null)
        .await
        .ok();
    assert_eq!(found["items"][0]["shipping"]["line1"], "2 Sample Street");
}

#[tokio::test]
async fn a_customer_is_erased_after_the_parcel_arrived() {
    let shop = Shop::new(5).await;
    let asha = shop.customer_cookie("asha@example.test").await;
    let path = format!("/shop/cart/lines/{}", shop.variants[0]);
    shop.visit(&asha, "PUT", &path, &json!({ "quantity": 1 }))
        .await
        .ok();
    let body = request("cod", 100_000 + DELIVERY);
    let key = Uuid::now_v7().to_string();
    let result = shop.checkout(&asha, &key, &body).await.ok();
    shop.visit(&asha, "DELETE", "/shop/me", &Value::Null)
        .await
        .is(409, "order_state");
    shop.send(
        "POST",
        &link(&result["order"], "/cancel"),
        &[],
        &Value::Null,
    )
    .await
    .ok();
    let gone = shop.visit(&asha, "DELETE", "/shop/me", &Value::Null).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.body);
    let left = shop.look(&result["order"]).await;
    assert_eq!(
        (&left["email"], &left["total"]),
        (&json!(""), &inr(105_000))
    );
}

/// Pages of products and categories come from the catalogue.
#[tokio::test]
async fn product_and_category_pages_exist() {
    let dir = std::env::temp_dir().join(format!("lynerrum-orders-{}", Uuid::now_v7()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    for name in ["index", "desk", "trade-desk", "operator"] {
        let html = format!(
            "<!doctype html>\n<html lang=\"en-IN\" data-app=\"{name}\">\n<head>\n\
             <!--lynerrum:head--><title>x</title><!--/lynerrum:head-->\n</head>\n<body>\
             <div id=\"root\"></div><!--lynerrum:data-->\n</body></html>"
        );
        std::fs::write(dir.join(format!("{name}.html")), html).unwrap();
    }
    let web = WebFiles::load(&dir).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let shop = Shop::with_web(5, Some(Arc::new(web))).await;
    let category = json!({ "name": "Shirts", "slug": "shirts", "parent_id": null, "position": 1 });
    shop.staff("POST", "/v1/categories", &category).await.ok();
    let page = async |path: &str| {
        let request = Request::get(path).header("host", &shop.host);
        let request = request.body(Body::empty()).unwrap();
        let response = shop.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    };
    let (status, html) = page("/p/shirt").await;
    assert_eq!(status, 200);
    assert!(html.contains("Soft and strong."), "{html}");
    assert!(!html.contains("aggregateRating"), "{html}");
    let product: Uuid = {
        let mut tx = shop.tx().await;
        let found = lynerrum_catalog::product_by_slug(&mut tx, "shirt").await;
        found.unwrap().unwrap().id
    };
    for (email, rating) in [("one@example.test", 4), ("two@example.test", 5)] {
        shop.customer_cookie(email).await;
        let mut tx = shop.tx().await;
        let email = Email::parse(email).unwrap();
        let who = customer::find_or_create(&mut tx, &shop.vault, &email, "Asha")
            .await
            .unwrap();
        let new = lynerrum_reviews::NewReview {
            product,
            order: Uuid::now_v7(),
            rating,
            title: "Fine".into(),
            text: "Good".into(),
        };
        let made = lynerrum_reviews::add(&mut tx, &shop.vault, who, "Asha Rao", &new)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let path = format!("/v1/reviews/{}", made.review.id);
        let shown = json!({ "state": "published", "reason": null, "reply": null });
        shop.staff("PUT", &path, &shown).await.ok();
    }
    let (_, html) = page("/p/shirt").await;
    assert!(html.contains("\"ratingValue\":\"4.5\""), "{html}");
    assert!(html.contains("\"reviewCount\":2"), "{html}");
    let (status, html) = page("/c/shirts").await;
    assert_eq!(status, 200);
    assert!(html.contains("Shirts"), "{html}");
    for path in ["/p/unknown", "/c/unknown"] {
        assert_eq!(page(path).await.0, 404, "{path}");
    }
    assert!(page("/sitemap.xml").await.1.contains("/p/shirt"));
}

/// T16: naming an address opens nothing that belongs to it.
#[tokio::test]
async fn a_claimed_address_brings_no_orders() {
    let shop = Shop::new(5).await;
    let placed = shop.paid().await;
    let mallory = shop.claimant("asha@example.test").await;
    let see = async |cookie: &str, path: &str| {
        let reply = shop.visit(cookie, "GET", path, &Value::Null).await;
        reply.ok()
    };
    assert_eq!(see(&mallory, "/shop/me/orders").await["items"], json!([]));
    assert_eq!(see(&mallory, "/shop/me/export").await["orders"], json!([]));
    // Erasing the account leaves the order alone too.
    let gone = shop
        .visit(&mallory, "DELETE", "/shop/me", &Value::Null)
        .await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.body);

    // Whoever shows that the address is theirs gets the order.
    shop.claimant("asha@example.test").await;
    let asha = shop.customer_cookie("asha@example.test").await;
    let theirs = see(&asha, "/shop/me/orders").await;
    assert_eq!(theirs["items"][0]["id"], placed["id"]);
}

/// A shop whose pages are on another website: mails must lead there.
#[tokio::test]
async fn links_in_mails_lead_to_the_shops_public_address() {
    const SETTING: &str = "/v1/settings/public-address";
    const SITE: &str = "https://www.host.test/shop";
    let shop = Shop::new(5).await;
    let mailed = async || {
        let mut tx = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
        let mut all = String::new();
        while let Some(mail) = mail::next(&mut tx, &shop.vault).await.unwrap() {
            mail::sent(&mut tx, mail.id).await.unwrap();
            all.push_str(&mail.text);
        }
        tx.commit().await.unwrap();
        all
    };
    let begins = |base: &str, order: &Value| {
        let text = |name: &str| order[name].as_str().unwrap().to_owned();
        format!(
            " {base}/orders/{}?token={}\n",
            text("number"),
            text("token")
        )
    };
    let none = shop.staff("GET", SETTING, &Value::Null).await.ok();
    assert_eq!(none, json!({ "address": null }));
    let first = shop.order("cod").await["order"].clone();
    let own = begins("https://a.example.test", &first);
    assert!(mailed().await.contains(&own));

    for bad in [
        "http://www.host.test/shop",
        "https://u:p@www.host.test",
        "https://a.test/?b",
    ] {
        let body = json!({ "address": bad });
        shop.staff("PUT", SETTING, &body)
            .await
            .is(422, "invalid_body");
    }
    let wanted = json!({ "address": SITE });
    assert_eq!(shop.staff("PUT", SETTING, &wanted).await.ok(), wanted);
    assert_eq!(shop.staff("GET", SETTING, &Value::Null).await.ok(), wanted);
    let changes = "SELECT count(*) FROM journal.event WHERE kind = 'settings.changed'
                   AND data::text LIKE '%public_address%'";
    assert_eq!(shop.count(changes).await, 1);
    let second = shop.order("cod").await["order"].clone();
    assert!(mailed().await.contains(&begins(SITE, &second)));
    // Also about an order from before.
    shop.send("POST", &link(&first, "/cancel"), &[], &Value::Null)
        .await
        .ok();
    let text = mailed().await;
    assert!(text.contains(&begins(SITE, &first)), "{text}");

    // Another shop has none of it, and without it all is as before.
    let other = shop.neighbour().await;
    assert_eq!(other.staff("GET", SETTING, &Value::Null).await.ok(), none);
    let nothing = json!({ "address": null });
    shop.staff("PUT", SETTING, &nothing).await.ok();
    let third = shop.order("cod").await["order"].clone();
    let own = begins("https://a.example.test", &third);
    assert!(mailed().await.contains(&own));
}

/// Whoever fills a cart first and signs in then loses nothing: the cart becomes the
/// account's, or joins the one that the account already has.
#[tokio::test]
async fn a_cart_survives_signing_in_with_a_code() {
    let shop = Shop::new(5).await;
    let email = "asha@example.test";
    let see = async |cookies: &str| {
        let reply = shop.visit(cookies, "GET", "/shop/cart", &Value::Null).await;
        reply.ok()["lines"].clone()
    };
    let visitor = shop.cart(2).await;
    let asha = shop.code_cookie(&visitor, email).await;
    let lines = see(&format!("{asha}; {visitor}")).await;
    assert_eq!(lines[0]["quantity"], 2);
    // From now on it belongs to the account, on every device, and not to the browser.
    assert_eq!(see(&asha).await[0]["quantity"], 2);
    assert_eq!(see(&visitor).await, json!([]));

    // Another device with a cart of its own: one more of the same, and a second product.
    let other = shop.cart(1).await;
    let path = format!("/shop/cart/lines/{}", shop.variants[1]);
    let more = json!({ "quantity": 3 });
    shop.visit(&other, "PUT", &path, &more).await.ok();
    let asha = shop.code_cookie(&other, email).await;
    see(&format!("{asha}; {other}")).await;
    let lines = see(&asha).await;
    let quantity = |variant: &str| {
        let all = lines.as_array().unwrap().iter();
        let line = all.clone().find(|line| line["variant_id"] == variant);
        line.unwrap()["quantity"].as_i64().unwrap()
    };
    assert_eq!(lines.as_array().unwrap().len(), 2);
    assert_eq!(quantity(&shop.variants[0]), 3);
    assert_eq!(quantity(&shop.variants[1]), 3);
}

#[tokio::test]
async fn a_cart_survives_signing_in_with_google() {
    let issuer = issuer::Issuer::start().await;
    let mut shop = Shop::new(5).await;
    let settings = Settings {
        google: issuer.google.clone(),
        ..Settings::default()
    };
    shop.app = router(AppState::new(
        shop.t.db.clone(),
        shop.vault.clone(),
        settings,
    ));
    let setting = json!({
        "enabled": true, "client_id": issuer::CLIENT_ID,
        "client_secret": issuer::CLIENT_SECRET,
    });
    let path = "/v1/settings/google-sign-in";
    shop.staff("PUT", path, &setting).await.ok();

    let asha = issuer::person("sub-1", "asha@example.test");
    // The second time, the account has a cart already.
    for total in [2, 4] {
        let visitor = shop.cart(2).await;
        let start = json!({ "return_to": "/cart" });
        let begun = shop
            .visit(&visitor, "POST", "/shop/session/google/start", &start)
            .await;
        let browser = format!("{visitor}; {}", begun.cookie());
        let body = issuer.agree(begun.ok()["url"].as_str().unwrap(), &asha);
        let done = shop
            .visit(&browser, "POST", "/shop/session/google", &body)
            .await;
        let customer = done.cookie();
        assert_eq!(done.ok()["return_to"], "/cart");
        for cookies in [format!("{customer}; {visitor}"), customer] {
            let cart = shop
                .visit(&cookies, "GET", "/shop/cart", &Value::Null)
                .await;
            assert_eq!(cart.ok()["lines"][0]["quantity"], total);
        }
    }
}

/// Another site shows the cart with a token of this shop. Only the cart's cookie
/// passes, in a form that browsers accept there.
#[tokio::test]
async fn an_embedded_cart_has_its_own_cookie() {
    const SITE: &str = "https://blog.example.test";
    let shop = Shop::new(5).await;
    let origins = json!({ "origins": [SITE] });
    shop.staff("PUT", "/v1/settings/embedding", &origins)
        .await
        .ok();
    let ask = json!({ "origin": SITE, "scopes": ["cart"] });
    let made = shop.staff("POST", "/v1/embed-tokens", &ask).await.ok();
    let token = made["token"].as_str().unwrap();
    let path = format!("/shop/cart/lines/{}", shop.variants[0]);
    let site = [("origin", SITE), ("x-lynerrum-embed", token)];
    let first = shop
        .send("PUT", &path, &site, &json!({ "quantity": 2 }))
        .await;
    let set = first.headers["set-cookie"].to_str().unwrap();
    for part in ["SameSite=None", "Secure", "Partitioned", "HttpOnly"] {
        assert!(set.contains(part), "{set}");
    }
    let customer = shop.customer_cookie("asha@example.test").await;
    let cookies = format!("{customer}; {}", first.cookie());
    let again = [site[0], site[1], ("cookie", cookies.as_str())];
    let cart = shop
        .send("GET", "/shop/cart", &again, &Value::Null)
        .await
        .ok();
    assert_eq!(cart["lines"][0]["quantity"], 2);
    shop.send(
        "POST",
        "/shop/checkout",
        &again,
        &request("cod", 200_000 + DELIVERY),
    )
    .await
    .is(409, "cart_empty");
    // The customer's cookie was not used, so the cart still belongs to nobody.
    let theirs = shop
        .visit(&customer, "GET", "/shop/cart", &Value::Null)
        .await
        .ok();
    assert_eq!(theirs["lines"], json!([]));
}

/// The worker's part of a refund: asks the gateway, and tells the order.
async fn send_refunds(shop: &Shop) {
    let own = shop.vault.tenant(shop.a.tenant());
    let mut tx = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
    let due = lynerrum_payments::due_refunds(&mut tx, &own, 10)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    for due in due {
        let answer = shop.fake.gateways.refund(&due).await;
        let mut tx = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
        let outcome = lynerrum_payments::refund_answer(&mut tx, due.refund, answer)
            .await
            .unwrap();
        lynerrum_orders::react(&mut tx, &shop.vault, outcome.as_slice())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}
