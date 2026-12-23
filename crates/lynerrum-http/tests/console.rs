// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_http::{AppState, Console, PERMISSIONS, Settings, WebFiles, router};
use lynerrum_identity::{Email, totp};
use lynerrum_tenancy::dns::Lookup;
use lynerrum_tenancy::operator;
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use sqlx::{Connection as _, PgConnection};
use tower::ServiceExt as _;
use uuid::Uuid;

const CONSOLE: &str = "console.example.test";
const WORD: &str = "correct horse battery staple";

struct Reply {
    status: u16,
    headers: HeaderMap,
    text: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap()
    }

    #[track_caller]
    fn ok(&self, status: u16) -> Value {
        assert_eq!(self.status, status, "{}", self.text);
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }

    #[track_caller]
    fn is(&self, status: u16, code: &str) {
        assert_eq!(
            (self.status, self.json()["code"].as_str()),
            (status, Some(code)),
            "{}",
            self.text
        );
    }

    fn cookie(&self) -> String {
        let cookie = self.headers["set-cookie"].to_str().unwrap();
        cookie.split(';').next().unwrap().to_owned()
    }
}

struct Site {
    t: TestDb,
    app: Router,
    vault: Vault,
    dns: Arc<Mutex<HashMap<String, String>>>,
    /// The operator's cookie, and the secret of the authenticator.
    cookie: String,
    secret: Vec<u8>,
}

fn base32(text: &str) -> Vec<u8> {
    let mut bits = String::new();
    for letter in text.chars() {
        let at = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".find(letter).unwrap();
        bits.push_str(&format!("{at:05b}"));
    }
    (0..bits.len() / 8)
        .map(|n| u8::from_str_radix(&bits[n * 8..n * 8 + 8], 2).unwrap())
        .collect()
}

impl Site {
    async fn new(sign_up: bool) -> Self {
        Self::with_web(sign_up, None).await
    }

    async fn with_web(sign_up: bool, web: Option<Arc<WebFiles>>) -> Self {
        let t = test_support::fresh().await;
        let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
        let dns: Arc<Mutex<HashMap<String, String>>> = Arc::default();
        let records = dns.clone();
        let console = Console {
            db: t.console.clone(),
            hosts: vec![CONSOLE.to_owned()],
            shop_domain: Some("shops.test".to_owned()),
            sign_up,
            grace_days: 30,
            dns: Lookup::new(move |name| {
                records
                    .lock()
                    .unwrap()
                    .get(name)
                    .cloned()
                    .into_iter()
                    .collect()
            }),
        };
        let settings = Settings {
            console: Some(Arc::new(console)),
            web,
            ..Settings::default()
        };
        let app = router(AppState::new(t.db.clone(), vault.clone(), settings));
        let mut site = Self {
            t,
            app,
            vault,
            dns,
            cookie: String::new(),
            secret: Vec::new(),
        };
        site.make_operator().await;
        site
    }

    async fn make_operator(&mut self) {
        let mut tx = self.t.owner.platform_tx().await.unwrap();
        let email = Email::parse("op@example.test").unwrap();
        let token = operator::create(&mut tx, &self.vault, &email)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let path = format!("/console/invites/{}", token.as_str());
        let word = json!({ "password": WORD });
        let new = self.send("POST", CONSOLE, &path, "", &word).await.ok(200);
        self.secret = base32(new["secret"].as_str().unwrap());
        let code = totp::code(&self.secret, totp::step_now() - 1);
        let path = format!("{path}/confirm");
        let reply = self
            .send("POST", CONSOLE, &path, "", &json!({ "code": code }))
            .await;
        reply.ok(204);
        self.cookie = reply.cookie();
    }

    async fn send_key(
        &self,
        method: &str,
        host: &str,
        path: &str,
        auth: &str,
        key: &str,
        body: &Value,
    ) -> Reply {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", host)
            .header("sec-fetch-site", "same-origin")
            .header("idempotency-key", key);
        if auth.starts_with("ly_") {
            request = request.header("authorization", format!("Bearer {auth}"));
        } else if !auth.is_empty() {
            request = request.header("cookie", auth);
        }
        let body = if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        };
        let response = self.app.clone().oneshot(request.body(body).unwrap()).await;
        let (parts, body) = response.unwrap().into_parts();
        let bytes = to_bytes(body, 64 << 20).await.unwrap();
        Reply {
            status: parts.status.as_u16(),
            headers: parts.headers,
            text: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    async fn send(&self, method: &str, host: &str, path: &str, auth: &str, body: &Value) -> Reply {
        let key = Uuid::now_v7().to_string();
        self.send_key(method, host, path, auth, &key, body).await
    }

    /// As the operator.
    async fn op(&self, method: &str, path: &str, body: &Value) -> Reply {
        self.send(method, CONSOLE, path, &self.cookie, body).await
    }

    async fn sql(&self, sql: &'static str) {
        // Row security binds the owner too, so this is the administrator.
        let mut admin = PgConnection::connect(&self.t.admin_url).await.unwrap();
        let done = sqlx::query(sql).execute(&mut admin).await.unwrap();
        assert!(done.rows_affected() > 0, "{sql} changed nothing");
    }

    /// A shop with an owner who is signed in: its id, host and cookie.
    async fn shop(&self, slug: &str) -> (String, String, String) {
        let new = json!({
            "slug": slug, "name": "A shop", "plan": "own",
            "owner_email": "owner@example.test", "host": null,
        });
        let made = self.op("POST", "/console/tenants", &new).await.ok(201);
        let url = made["invite_url"].as_str().unwrap();
        let host = format!("{slug}.shops.test");
        let token = url
            .strip_prefix(&format!("https://{host}/desk/invite/"))
            .unwrap();
        let path = format!("/v1/invites/{token}");
        let word = json!({ "password": WORD });
        let accepted = self.send("POST", &host, &path, "", &word).await;
        assert!(accepted.status < 300, "{}", accepted.text);
        let cookie = accepted.cookie();
        (
            made["tenant"]["id"].as_str().unwrap().to_owned(),
            host,
            cookie,
        )
    }
}

/// A small build of the web interface, with or without the landing page.
fn web(landing: bool) -> Option<Arc<WebFiles>> {
    let dir = std::env::temp_dir().join(format!("lynerrum-landing-{}", Uuid::now_v7()));
    std::fs::create_dir_all(dir.join("welcome")).unwrap();
    for name in ["index", "desk", "trade-desk", "operator"] {
        let html = format!(
            "<!doctype html><html data-app=\"{name}\"><head><!--lynerrum:head-->\
             <!--/lynerrum:head--></head><body><!--lynerrum:data--></body></html>"
        );
        std::fs::write(dir.join(format!("{name}.html")), html).unwrap();
    }
    std::fs::write(dir.join("welcome/mode.js"), "mode").unwrap();
    if landing {
        let html = "<!doctype html><html data-app=\"welcome\"><title>Lynerrum</title></html>";
        std::fs::write(dir.join("welcome.html"), html).unwrap();
    }
    let web = WebFiles::load(&dir).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    Some(Arc::new(web))
}

#[tokio::test]
async fn the_landing_page_is_at_the_consoles_host_only() {
    let site = Site::with_web(true, web(true)).await;
    let (_, host, _) = site.shop("a").await;
    let get = async |host: &str, path: &str| site.send("GET", host, path, "", &Value::Null).await;
    for path in ["/", "/welcome"] {
        let page = get(CONSOLE, path).await;
        assert_eq!(page.status, 200, "{path}");
        assert!(page.text.contains("data-app=\"welcome\""), "{path}");
        assert!(!page.text.contains("noindex"));
        assert!(!page.headers.contains_key("x-robots-tag"));
        assert_eq!(page.headers["content-type"], "text/html; charset=utf-8");
        let policy = page.headers["content-security-policy"].to_str().unwrap();
        for part in [
            "default-src 'none'",
            "script-src 'self';",
            "style-src 'self';",
            "frame-ancestors 'none'",
        ] {
            assert!(policy.contains(part), "{part} is not in {policy}");
        }
        // A shop has its own pages there.
        let page = get(&host, path).await;
        assert!(page.text.contains("data-app=\"index\""), "{path}");
    }
    let robots = get(CONSOLE, "/robots.txt").await;
    assert_eq!(robots.status, 200);
    assert!(robots.text.contains("Disallow: /console/\n"));
    assert!(robots.text.contains("Disallow: /operator\n"));
    assert!(!robots.text.contains("Disallow: /\n"));
    assert!(get(&host, "/robots.txt").await.text.contains("Sitemap: "));

    assert_eq!(get(CONSOLE, "/welcome/mode.js").await.text, "mode");
    let console = get(CONSOLE, "/operator").await;
    assert!(console.text.contains("data-app=\"operator\""));
    for host in [CONSOLE, &host] {
        get(host, "/welcome.html").await.is(404, "not_found");
    }
    get(CONSOLE, "/account").await.is(404, "not_found");
    get("unknown.example.test", "/").await.is(404, "not_found");
    let sent = site.send("POST", CONSOLE, "/", "", &json!({})).await;
    sent.is(404, "not_found");
}

#[tokio::test]
async fn a_build_without_a_landing_page_works_as_before() {
    let site = Site::with_web(true, web(false)).await;
    for path in ["/", "/welcome", "/robots.txt"] {
        site.send("GET", CONSOLE, path, "", &Value::Null)
            .await
            .is(404, "not_found");
    }
    let console = site
        .send("GET", CONSOLE, "/operator", "", &Value::Null)
        .await;
    assert_eq!(console.status, 200);
}

const ROUTES: [(&str, &str); 11] = [
    ("GET", "/console/session"),
    ("GET", "/console/tenants"),
    ("POST", "/console/tenants"),
    (
        "GET",
        "/console/tenants/018f0000-0000-7000-8000-000000000000",
    ),
    (
        "PUT",
        "/console/tenants/018f0000-0000-7000-8000-000000000000",
    ),
    (
        "POST",
        "/console/tenants/018f0000-0000-7000-8000-000000000000/domains",
    ),
    (
        "DELETE",
        "/console/tenants/018f0000-0000-7000-8000-000000000000/domains/a.test",
    ),
    ("GET", "/console/plans"),
    ("PUT", "/console/plans/x"),
    ("GET", "/console/health"),
    ("GET", "/console/trail"),
];

#[tokio::test]
async fn the_console_does_not_exist_at_a_shops_host() {
    let site = Site::new(true).await;
    let (_, host, staff) = site.shop("a").await;
    for (method, path) in ROUTES {
        // Even with a good session of an operator.
        for auth in [&site.cookie, &staff] {
            site.send(method, &host, path, auth, &json!({}))
                .await
                .is(404, "not_found");
        }
        site.send(method, CONSOLE, path, "", &json!({}))
            .await
            .is(401, "unauthorized");
        // The shop's owner is nobody here.
        site.send(method, CONSOLE, path, &staff, &json!({}))
            .await
            .is(401, "unauthorized");
    }
    site.send(
        "DELETE",
        &host,
        "/console/session",
        &site.cookie,
        &Value::Null,
    )
    .await
    .is(404, "not_found");
    for path in ["/console/session", "/console/signup", "/console/invites/x"] {
        site.send("POST", &host, path, "", &json!({}))
            .await
            .is(404, "not_found");
    }
    // And an operator is nobody in a shop.
    site.send("GET", &host, "/v1/staff", &site.cookie, &Value::Null)
        .await
        .is(401, "unauthorized");
}

#[tokio::test]
async fn operators_sign_in_with_a_password_and_a_code() {
    let site = Site::new(false).await;
    let sign_in = async |email: &str, password: &str, code: &str| {
        let body = json!({ "email": email, "password": password, "code": code });
        site.send("POST", CONSOLE, "/console/session", "", &body)
            .await
    };
    let email = "op@example.test";
    let code = totp::code(&site.secret, totp::step_now() + 1);
    sign_in(email, "not the password at all", &code)
        .await
        .is(401, "wrong_credentials");
    sign_in("other@example.test", WORD, &code)
        .await
        .is(401, "wrong_credentials");
    sign_in(email, WORD, "").await.is(401, "code_required");
    sign_in(email, WORD, "12").await.is(401, "wrong_code");
    let reply = sign_in(email, WORD, &code).await;
    assert_eq!(reply.ok(200)["email"], email);
    let cookie = reply.headers["set-cookie"].to_str().unwrap();
    for part in [
        "__Host-lynerrum_operator=",
        "HttpOnly",
        "Secure",
        "SameSite=Strict",
    ] {
        assert!(cookie.contains(part), "{part} in {cookie}");
    }
    sign_in(email, WORD, &code).await.is(401, "wrong_code");
    let cookie = reply.cookie();
    let send = async |method| {
        site.send(method, CONSOLE, "/console/session", &cookie, &Value::Null)
            .await
    };
    send("GET").await.ok(200);
    send("DELETE").await.ok(204);
    send("GET").await.is(401, "unauthorized");
}

#[tokio::test]
async fn an_old_sign_in_cannot_close_a_shop() {
    let site = Site::new(false).await;
    let (id, _, _) = site.shop("a").await;
    site.sql("UPDATE tenancy.operator_session SET fresh_until = now()")
        .await;
    let path = format!("/console/tenants/{id}");
    let close = json!({ "name": "A", "plan": "own", "state": "closing" });
    site.op("PUT", &path, &close)
        .await
        .is(403, "fresh_sign_in_required");
    site.op("PUT", "/console/plans/x", &json!({}))
        .await
        .is(403, "fresh_sign_in_required");
    site.op("GET", &path, &Value::Null).await.ok(200);
}

#[tokio::test]
async fn a_shop_is_made_once_for_each_key() {
    let site = Site::new(false).await;
    let new = json!({
        "slug": "a", "name": "A shop", "plan": "trial",
        "owner_email": "owner@example.test", "host": "www.a-shop.test",
    });
    let make = async |key: &str, body: &Value| {
        let path = "/console/tenants";
        site.send_key("POST", CONSOLE, path, &site.cookie, key, body)
            .await
    };
    let first = make("attempt-1", &new).await.ok(201);
    assert_eq!(first["tenant"]["domains"], json!(["a.shops.test"]));
    let waiting = &first["tenant"]["pending_domains"][0];
    assert_eq!(waiting["host"], "www.a-shop.test");
    assert_eq!(make("attempt-1", &new).await.ok(201), first);
    let mut other = new.clone();
    other["name"] = json!("Another");
    make("attempt-1", &other)
        .await
        .is(409, "idempotency_mismatch");
    make("attempt-2", &other).await.is(409, "slug_taken");
    other["slug"] = json!("b");
    other["plan"] = json!("none");
    make("attempt-3", &other).await.is(422, "invalid_body");
    let list = site
        .op("GET", "/console/tenants?q=A%20sho", &Value::Null)
        .await
        .ok(200);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    // Neither the answers nor the trail name the owner.
    let trail = site.op("GET", "/console/trail", &Value::Null).await;
    assert!(trail.text.contains("tenant.created"));
    assert!(!(list.to_string() + &trail.text).contains("owner@"));
}

/// Makes the shop `a`, always with the same key.
async fn make_again(site: &Site) -> Reply {
    let new = json!({
        "slug": "a", "name": "A shop", "plan": "trial",
        "owner_email": "owner@example.test", "host": null,
    });
    let path = "/console/tenants";
    site.send_key("POST", CONSOLE, path, &site.cookie, "attempt-1", &new)
        .await
}

/// As if the connection had ended before the last step of making the shop.
async fn cut_off(site: &Site) {
    site.sql("UPDATE directory.tenant SET handed_over_at = NULL WHERE slug = 'a'")
        .await;
    site.sql("UPDATE tenancy.request SET sealed_answer = NULL")
        .await;
}

/// An operator who breaks the connection at the right moment keeps no way into the shop.
#[tokio::test]
async fn a_cut_off_creation_is_no_way_past_the_owner() {
    let site = Site::new(false).await;
    make_again(&site).await.ok(201);
    cut_off(&site).await;
    // Nobody is there yet, so the repeat goes on.
    let made = make_again(&site).await.ok(201);
    cut_off(&site).await;
    let url = made["invite_url"].as_str().unwrap();
    let (_, token) = url.rsplit_once('/').unwrap();
    let path = format!("/v1/invites/{token}");
    let word = json!({ "password": WORD });
    let accepted = site.send("POST", "a.shops.test", &path, "", &word).await;
    accepted.ok(200);
    make_again(&site).await.is(409, "setup_over");
}

#[tokio::test]
async fn a_cut_off_creation_goes_on_for_an_hour_only() {
    let site = Site::new(false).await;
    make_again(&site).await.ok(201);
    cut_off(&site).await;
    site.sql("UPDATE directory.tenant SET created_at = now() - interval '61 minutes'")
        .await;
    make_again(&site).await.is(409, "setup_over");
}

#[tokio::test]
async fn a_suspended_shop_is_shut_and_a_closing_one_lets_its_staff_in() {
    let site = Site::new(false).await;
    let (id, host, staff) = site.shop("a").await;
    let scope = site.t.db.resolve_domain(&host).await.unwrap().unwrap();
    let key = site
        .t
        .owner
        .create_key(scope.tenant(), &PERMISSIONS)
        .await
        .unwrap();
    let doors = async || {
        let shopper = site
            .send("GET", &host, "/shop/info", "", &Value::Null)
            .await;
        let program = site
            .send("GET", &host, "/v1/staff", &key, &Value::Null)
            .await;
        let person = site
            .send("GET", &host, "/v1/staff", &staff, &Value::Null)
            .await;
        (shopper.status, program.status, person.status)
    };
    let set = async |state: &str| {
        let body = json!({ "name": "A", "plan": "own", "state": state });
        let path = format!("/console/tenants/{id}");
        site.op("PUT", &path, &body).await.ok(200)
    };
    assert_eq!(doors().await, (200, 200, 200));
    assert_eq!(set("suspended").await["state"], "suspended");
    assert_eq!(doors().await, (404, 401, 401));
    assert!(set("closing").await["delete_after"].is_string());
    assert_eq!(doors().await, (404, 401, 200));
    assert!(set("active").await["delete_after"].is_null());
    assert_eq!(doors().await, (200, 200, 200));
    let path = format!("/console/trail?tenant_id={id}");
    let trail = site.op("GET", &path, &Value::Null).await.ok(200);
    let actions: Vec<&str> = trail["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["action"].as_str().unwrap())
        .collect();
    assert!(actions.starts_with(&["tenant.kept"]), "{actions:?}");
    assert!(actions.contains(&"tenant.closed") && actions.contains(&"tenant.suspended"));
}

#[tokio::test]
async fn a_host_needs_its_dns_record() {
    let site = Site::new(false).await;
    let (id, _, _) = site.shop("a").await;
    let path = format!("/console/tenants/{id}/domains");
    let add = async |host: &str| site.op("POST", &path, &json!({ "host": host })).await;
    for bad in ["b.shops.test", CONSOLE, "10.0.0.1", "x"] {
        add(bad).await.is(422, "invalid_body");
    }
    let claim = add("home.example.test").await.ok(200);
    assert_eq!(claim["verified"], false);
    site.send("GET", "home.example.test", "/shop/info", "", &Value::Null)
        .await
        .is(404, "not_found");
    let text = |name: &str| claim[name].as_str().unwrap().to_owned();
    site.dns
        .lock()
        .unwrap()
        .insert(text("txt_name"), text("txt_value"));
    assert_eq!(add("home.example.test").await.ok(200)["verified"], true);
    let info = "/shop/info";
    site.send("GET", "home.example.test", info, "", &Value::Null)
        .await
        .ok(200);
    let gone = format!("{path}/home.example.test");
    site.op("DELETE", &gone, &Value::Null).await.ok(204);
    site.op("DELETE", &gone, &Value::Null)
        .await
        .is(404, "not_found");
    site.send("GET", "home.example.test", info, "", &Value::Null)
        .await
        .is(404, "not_found");
}

fn product(slug: &str) -> Value {
    json!({
        "slug": slug, "title": slug, "brand": null, "description": [], "category_ids": [],
        "attributes": [], "media_ids": [], "state": "active", "hsn": null,
        "tax_class": "standard", "country_of_origin": null, "maker": null,
        "variants": [{
            "sku": slug, "title": "One", "options": { "Size": "One" }, "barcode": null,
            "weight_grams": null, "pack_size": 1, "active": true,
        }],
    })
}

#[tokio::test]
async fn a_plan_limits_products_staff_and_requests() {
    let site = Site::new(false).await;
    let (id, host, staff) = site.shop("a").await;
    let (_, other_host, other_staff) = site.shop("b").await;
    let plan = json!({
        "name": "Small", "monthly": { "amount": 49900, "currency": "INR" }, "modules": [],
        "limits": { "products": 1, "staff": 1, "orders_per_month": 5, "api_requests_per_day": 1 },
    });
    site.op("PUT", "/console/plans/small", &plan).await.ok(200);
    let change = json!({ "name": "A", "plan": "small", "state": "active" });
    let path = format!("/console/tenants/{id}");
    site.op("PUT", &path, &change).await.ok(200);

    let add = async |host: &str, who: &str, slug: &str| {
        site.send("POST", host, "/v1/products", who, &product(slug))
            .await
    };
    add(&host, &staff, "one").await.ok(201);
    add(&host, &staff, "two").await.is(403, "plan_limit");
    // The neighbour is on another plan.
    add(&other_host, &other_staff, "one").await.ok(201);
    add(&other_host, &other_staff, "two").await.ok(201);
    let person = |name: &str| {
        json!({ "email": format!("{name}@example.test"), "name": name,
                "permissions": ["orders:read"] })
    };
    let invite = async |name: &str| {
        site.send("POST", &host, "/v1/staff", &staff, &person(name))
            .await
    };
    invite("one").await.ok(201);
    invite("two").await.is(403, "plan_limit");

    let scope = site.t.db.resolve_domain(&host).await.unwrap().unwrap();
    let key = site
        .t
        .owner
        .create_key(scope.tenant(), &PERMISSIONS)
        .await
        .unwrap();
    let ask = async || {
        site.send("GET", &host, "/v1/staff", &key, &Value::Null)
            .await
    };
    ask().await.is(403, "plan_limit");
    // People can still work in Desk.
    site.send("GET", &host, "/v1/staff", &staff, &Value::Null)
        .await
        .ok(200);
}

#[tokio::test]
async fn strangers_open_a_shop_only_where_that_is_switched_on() {
    let form = json!({ "shop_name": "New", "slug": "new", "email": "n@example.test" });
    let closed = Site::new(false).await;
    let path = "/console/signup";
    closed
        .send("POST", CONSOLE, path, "", &form)
        .await
        .is(404, "not_found");

    let open = Site::new(true).await;
    let reply = open.send("POST", CONSOLE, path, "", &form).await.ok(202);
    assert_eq!(reply, json!({ "host": "new.shops.test" }));
    open.send("POST", CONSOLE, path, "", &form)
        .await
        .is(409, "slug_taken");
    let list = open
        .op("GET", "/console/tenants", &Value::Null)
        .await
        .ok(200);
    assert_eq!(list["items"][0]["plan"], "trial");
    let mut owner = PgConnection::connect(&open.t.admin_url).await.unwrap();
    let mails: i64 = sqlx::query_scalar("SELECT count(*) FROM identity.mail")
        .fetch_one(&mut owner)
        .await
        .unwrap();
    assert_eq!(mails, 1);
    // One person cannot take many names.
    let mut last = 0;
    for n in 0..6 {
        let form = json!({ "shop_name": "N", "slug": format!("n{n}"), "email": "n@example.test" });
        last = open.send("POST", CONSOLE, path, "", &form).await.status;
    }
    assert_eq!(last, 429);
}

#[tokio::test]
async fn a_shop_takes_its_data_out_once_and_only_by_a_person() {
    let site = Site::new(false).await;
    let (_, host, staff) = site.shop("a").await;
    let (_, other_host, other_staff) = site.shop("b").await;
    let scope = site.t.db.resolve_domain(&host).await.unwrap().unwrap();
    let key = site
        .t
        .owner
        .create_key(scope.tenant(), &PERMISSIONS)
        .await
        .unwrap();
    let path = "/v1/takeouts";
    site.send("POST", &host, path, "", &Value::Null)
        .await
        .is(401, "unauthorized");
    site.send("POST", &host, path, &key, &Value::Null)
        .await
        .is(403, "staff_only");
    let weak = site
        .t
        .owner
        .create_key(scope.tenant(), &["reports:export"])
        .await
        .unwrap();
    site.send("POST", &host, path, &weak, &Value::Null)
        .await
        .is(403, "forbidden");
    let id = site
        .send("POST", &host, path, &staff, &Value::Null)
        .await
        .ok(201);
    let id = id["id"].as_str().unwrap().to_owned();
    assert!(
        lynerrum_tenancy::export::run(&site.t.worker, &site.vault, &scope)
            .await
            .unwrap()
    );
    let list = site
        .send("GET", &host, path, &staff, &Value::Null)
        .await
        .ok(200);
    assert_eq!(list[0]["state"], "ready");
    let download = format!("{path}/{id}/download");
    site.send("POST", &other_host, &download, &other_staff, &Value::Null)
        .await
        .is(404, "not_found");
    site.sql("UPDATE identity.staff_session SET fresh_until = now()")
        .await;
    site.send("POST", &host, &download, &staff, &Value::Null)
        .await
        .is(403, "fresh_sign_in_required");
    site.sql("UPDATE identity.staff_session SET fresh_until = now() + interval '5 min'")
        .await;
    let file = site
        .send("POST", &host, &download, &staff, &Value::Null)
        .await;
    assert_eq!(file.status, 200, "{}", file.text);
    assert_eq!(file.headers["cache-control"], "no-store");
    assert!(file.text.contains("owner@example.test"));
    assert!(!file.text.contains("password"));
    site.send("POST", &host, &download, &staff, &Value::Null)
        .await
        .is(404, "not_found");
}

#[tokio::test]
async fn health_shows_counts_and_no_person() {
    let site = Site::new(false).await;
    let (id, host, _) = site.shop("a").await;
    let before = site
        .op("GET", "/console/health", &Value::Null)
        .await
        .ok(200);
    assert!(before["worker_seen_at"].is_null());
    let scope = site.t.db.resolve_domain(&host).await.unwrap().unwrap();
    let mut tx = site.t.worker.tenant_tx(&scope, "test").await.unwrap();
    lynerrum_tenancy::limits::note_failure(&mut tx, "orders")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    lynerrum_tenancy::limits::beat(&site.t.worker, 12, 3, 1)
        .await
        .unwrap();
    let after = site.op("GET", "/console/health", &Value::Null).await;
    assert!(!after.text.contains('@'));
    let after = after.ok(200);
    assert!(after["worker_seen_at"].is_string());
    assert_eq!(after["failed_jobs"], 1);
    assert_eq!(
        after["tenants"][0],
        json!({ "tenant_id": id, "errors": 0, "failed_jobs": 1 })
    );
    assert_eq!(StatusCode::OK, 200);
}

#[tokio::test]
async fn every_console_route_is_in_the_document() {
    let site = Site::new(false).await;
    let document = site
        .send("GET", CONSOLE, "/openapi.json", "", &Value::Null)
        .await
        .ok(200);
    for path in [
        "/console/session",
        "/console/invites/{token}",
        "/console/invites/{token}/confirm",
        "/console/tenants",
        "/console/tenants/{id}",
        "/console/tenants/{id}/domains",
        "/console/tenants/{id}/domains/{host}",
        "/console/plans",
        "/console/plans/{code}",
        "/console/health",
        "/console/trail",
        "/console/signup",
        "/v1/takeouts",
        "/v1/takeouts/{id}/download",
        "/v1/reviews",
        "/v1/reviews/{id}",
        "/shop/me/reviews",
        "/shop/products/{slug}/reviews",
    ] {
        assert!(document["paths"][path].is_object(), "{path}");
    }
}

/// Signing out ends the session on the server and takes the cookie away, also when the
/// session has already ended or never was.
#[tokio::test]
async fn an_operator_can_always_sign_out() {
    let site = Site::new(false).await;
    for cookie in [site.cookie.as_str(), site.cookie.as_str(), ""] {
        let out = site
            .send("DELETE", CONSOLE, "/console/session", cookie, &Value::Null)
            .await;
        out.ok(204);
        assert_eq!(
            out.headers["set-cookie"],
            "__Host-lynerrum_operator=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict; Secure"
        );
        site.send("GET", CONSOLE, "/console/session", cookie, &Value::Null)
            .await
            .is(401, "unauthorized");
    }
}
