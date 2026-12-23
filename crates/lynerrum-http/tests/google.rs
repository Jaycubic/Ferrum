// SPDX-License-Identifier: AGPL-3.0-only
//! Signing in with Google, against a stand-in that signs real tokens.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "google/issuer.rs"]
mod issuer;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request};
use issuer::{CLIENT_ID, CLIENT_SECRET, Forge, Issuer, now, outsider, param, person};
use lynerrum_db::TenantScope;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_http::{AppState, PERMISSIONS, Settings, router};
use lynerrum_identity::{Email, mail, staff, totp};
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use sqlx::{Connection as _, PgConnection};
use tower::ServiceExt as _;

const A: &str = "a.test";
const B: &str = "b.test";
const OWNER: &str = "olive@example.test";
const ASHA: &str = "asha@example.test";
const PASSWORD: &str = "teal ladder orbit";
const SETTING: &str = "/v1/settings/google-sign-in";
const START: &str = "/shop/session/google/start";
const FINISH: &str = "/shop/session/google";
const DESK_START: &str = "/v1/session/google/start";
const DESK_FINISH: &str = "/v1/session/google";

struct World {
    t: TestDb,
    app: Router,
    vault: Vault,
    issuer: Issuer,
    a: TenantScope,
    b: TenantScope,
    /// The cookie of shop A's owner.
    owner: String,
}

struct Reply {
    status: u16,
    headers: HeaderMap,
    body: Value,
}

impl Reply {
    #[track_caller]
    fn is(self, status: u16) -> Self {
        assert_eq!(self.status, status, "{}", self.body);
        self
    }

    #[track_caller]
    fn refused(&self, status: u16, code: &str) {
        let got = (self.status, self.body["code"].as_str());
        assert_eq!(got, (status, Some(code)), "{}", self.body);
    }

    /// The whole line that sets this cookie.
    fn set(&self, name: &str) -> &str {
        let all = self.headers.get_all("set-cookie").iter();
        all.map(|value| value.to_str().unwrap())
            .find(|line| line.starts_with(&format!("{name}=")))
            .expect("the cookie is not set")
    }

    fn cookie(&self, name: &str) -> String {
        self.set(name).split(';').next().unwrap().to_owned()
    }

    fn customer(&self) -> String {
        self.cookie("__Host-lynerrum_customer")
    }
}

fn setting() -> Value {
    json!({ "enabled": true, "client_id": CLIENT_ID, "client_secret": CLIENT_SECRET })
}

/// Two shops. The first offers Google, and has an owner.
async fn world() -> World {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    t.owner.add_domain(a.tenant(), A).await.unwrap();
    t.owner.add_domain(b.tenant(), B).await.unwrap();
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    let issuer = Issuer::start().await;
    let settings = Settings {
        google: issuer.google.clone(),
        ..Settings::default()
    };
    let app = router(AppState::new(t.db.clone(), vault.clone(), settings));
    let mut w = World {
        t,
        app,
        vault,
        issuer,
        a,
        b,
        owner: String::new(),
    };
    w.owner = w.accepted(&w.a, A, OWNER).await;
    w.call("PUT", A, &w.owner, SETTING, setting()).await.is(200);
    w
}

impl World {
    async fn send(&self, request: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 1 << 20).await.unwrap();
        Reply {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    /// What a page of the shop itself sends.
    async fn call(&self, method: &str, host: &str, cookie: &str, path: &str, body: Value) -> Reply {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", host)
            .header("sec-fetch-site", "same-origin")
            .header("origin", format!("https://{host}"))
            .header("cookie", cookie);
        let body = if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        };
        self.send(request.body(body).unwrap()).await
    }

    async fn post(&self, cookie: &str, path: &str, body: Value) -> Reply {
        self.call("POST", A, cookie, path, body).await
    }

    async fn get(&self, cookie: &str, path: &str) -> Reply {
        self.call("GET", A, cookie, path, Value::Null).await
    }

    /// Goes to Google: the address there, and the cookie of this browser.
    async fn start(&self) -> (String, String) {
        let reply = self
            .post("", START, json!({ "return_to": "/account" }))
            .await;
        let reply = reply.is(200);
        let url = reply.body["url"].as_str().unwrap().to_owned();
        (url, reply.cookie("__Host-lynerrum_google"))
    }

    async fn desk_start(&self) -> (String, String) {
        let body = json!({ "return_to": "/desk/orders" });
        let reply = self.post("", DESK_START, body).await.is(200);
        let url = reply.body["url"].as_str().unwrap().to_owned();
        (url, reply.cookie("__Host-lynerrum_desk_google"))
    }

    /// The whole way of a customer.
    async fn shopper(&self, person: &Value) -> Reply {
        let (url, browser) = self.start().await;
        self.post(&browser, FINISH, self.issuer.agree(&url, person))
            .await
    }

    /// The whole way of somebody at the Desk.
    async fn desk(&self, person: &Value) -> Reply {
        let (url, browser) = self.desk_start().await;
        self.post(&browser, DESK_FINISH, self.issuer.agree(&url, person))
            .await
    }

    async fn sql(&self, sql: &'static str) {
        sqlx::raw_sql(sql)
            .execute(&mut self.admin().await)
            .await
            .unwrap();
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&mut self.admin().await)
            .await
            .unwrap()
    }

    async fn admin(&self) -> PgConnection {
        let name = self.t.app_url.rsplit('/').next().unwrap();
        let (server, _) = self.t.admin_url.rsplit_once('/').unwrap();
        PgConnection::connect(&format!("{server}/{name}"))
            .await
            .unwrap()
    }

    async fn invited(&self, scope: &TenantScope, email: &str) -> String {
        let all: Vec<String> = PERMISSIONS.iter().map(|&p| p.to_owned()).collect();
        let mut tx = self.t.owner.tenant_tx(scope, "test").await.unwrap();
        let email = Email::parse(email).unwrap();
        let token = staff::invite_owner(&mut tx, &self.vault, &email, &all)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        format!("/v1/invites/{}", token.as_str())
    }

    /// Somebody at the Desk who has chosen a password, as a cookie.
    async fn accepted(&self, scope: &TenantScope, host: &str, email: &str) -> String {
        let invite = self.invited(scope, email).await;
        let body = json!({ "password": PASSWORD });
        let reply = self.call("POST", host, "", &invite, body).await.is(200);
        reply.cookie("__Host-lynerrum_staff")
    }

    /// The code in the newest mail to this address.
    async fn mailed(&self, email: &str) -> Option<String> {
        let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
        let mut code = None;
        while let Some(next) = mail::next(&mut tx, &self.vault).await.unwrap() {
            mail::sent(&mut tx, next.id).await.unwrap();
            if next.to == email {
                code = next.subject.split(' ').next().map(str::to_owned);
            }
        }
        tx.commit().await.unwrap();
        code
    }

    /// A customer who signed in with a mailed code: cookie and id.
    async fn by_code(&self, email: &str) -> (String, Value) {
        let ask = json!({ "email": email });
        self.post("", "/shop/session/code", ask).await.is(204);
        let code = self.mailed(email).await.unwrap();
        let body = json!({ "email": email, "code": code });
        let reply = self.post("", "/shop/session", body).await.is(200);
        (reply.customer(), reply.body["id"].clone())
    }
}

fn with(mut body: Value, name: &str, value: &str) -> Value {
    body[name] = json!(value);
    body
}

// ------------------------------------------------------------------- customers

#[tokio::test]
async fn a_customer_signs_in_and_comes_back_to_the_same_account() {
    let w = world().await;
    let info = w.get("", "/shop/info").await.is(200).body;
    assert_eq!(info["sign_in"], json!({ "google": true }));

    let asked = w
        .post("", START, json!({ "return_to": "/account?a=b" }))
        .await;
    let asked = asked.is(200);
    let set = asked.set("__Host-lynerrum_google");
    for part in [
        "; Path=/",
        "; HttpOnly",
        "; Secure",
        "; SameSite=Strict",
        "; Max-Age=600",
    ] {
        assert!(set.contains(part), "{part} is not in {set}");
    }
    let url = asked.body["url"].as_str().unwrap();
    assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    for (name, value) in [
        ("client_id", CLIENT_ID),
        ("redirect_uri", "https://a.test/sign-in/google"),
        ("response_type", "code"),
        ("scope", "openid email profile"),
        ("code_challenge_method", "S256"),
    ] {
        assert_eq!(param(url, name), value, "{name}");
    }
    // The browser's own secret is not in the address.
    let browser = asked.cookie("__Host-lynerrum_google");
    assert!(!url.contains(browser.split_once('=').unwrap().1));

    let body = w.issuer.agree(url, &person("sub-1", "Asha@Example.test"));
    let done = w.post(&browser, FINISH, body).await.is(200);
    assert_eq!(done.body["customer"]["email"], ASHA);
    assert_eq!(done.body["customer"]["name"], "Asha Rao");
    assert_eq!(done.body["return_to"], "/account?a=b");
    assert!(done.set("__Host-lynerrum_google").contains("Max-Age=0"));
    let set = done.set("__Host-lynerrum_customer");
    for part in ["; Path=/", "; HttpOnly", "; Secure"] {
        assert!(set.contains(part), "{part} is not in {set}");
    }
    let me = w.get(&done.customer(), "/shop/me").await.is(200).body;
    assert_eq!(me["id"], done.body["customer"]["id"]);
    assert_eq!(
        w.count("SELECT count(*) FROM identity.google_flow").await,
        0
    );

    // Google's id decides, not the address, which may change.
    let moved = w.shopper(&person("sub-1", "asha.new@example.test")).await;
    assert_eq!(moved.is(200).body["customer"]["id"], me["id"]);
    assert_eq!(w.count("SELECT count(*) FROM identity.customer").await, 1);
}

#[tokio::test]
async fn an_address_that_google_runs_opens_the_account_it_already_has() {
    let w = world().await;
    let (_, id) = w.by_code(ASHA).await;
    let reply = w.shopper(&person("sub-1", ASHA)).await.is(200);
    assert_eq!(reply.body["customer"]["id"], id);
    // No such address can exist at Gmail: it allows no hyphen.
    let gmail = w.shopper(&outsider("sub-2", "no-person@gmail.com")).await;
    gmail.is(200);
}

/// Google checked this address when the account was made, perhaps years ago.
#[tokio::test]
async fn any_other_address_needs_a_mailed_code_the_first_time() {
    let w = world().await;
    let (_, id) = w.by_code(ASHA).await;
    let (url, browser) = w.start().await;
    let body = w.issuer.agree(&url, &outsider("sub-1", ASHA));
    let asked = w.post(&browser, FINISH, body.clone()).await;
    asked.refused(409, "code_required");
    assert!(!asked.headers.contains_key("set-cookie"));
    assert_eq!(
        w.count("SELECT count(*) FROM identity.google_customer")
            .await,
        0
    );
    let code = w.mailed(ASHA).await.unwrap();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    let reply = w.post(&browser, FINISH, with(body.clone(), "email_code", wrong));
    reply.await.refused(401, "wrong_code");
    // Another browser cannot go on with it.
    let right = with(body, "email_code", &code);
    let other = w.start().await.1;
    let reply = w.post(&other, FINISH, right.clone()).await;
    reply.refused(401, "google_sign_in");
    let done = w.post(&browser, FINISH, right.clone()).await.is(200);
    assert_eq!(done.body["customer"]["id"], id);
    // Google was asked once for all of this.
    assert_eq!(w.issuer.book.lock().unwrap().token_calls, 1);
    let again = w.post(&browser, FINISH, right).await;
    again.refused(401, "google_sign_in");
    // From now on Google's id is enough.
    w.shopper(&outsider("sub-1", ASHA)).await.is(200);
}

#[tokio::test]
async fn guessing_the_mailed_code_is_stopped() {
    let w = world().await;
    let (url, browser) = w.start().await;
    let body = w.issuer.agree(&url, &outsider("sub-1", ASHA));
    let asked = w.post(&browser, FINISH, body.clone()).await;
    asked.refused(409, "code_required");
    let code = w.mailed(ASHA).await.unwrap();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for _ in 0..5 {
        let reply = w.post(&browser, FINISH, with(body.clone(), "email_code", wrong));
        reply.await.refused(401, "wrong_code");
    }
    let late = w
        .post(&browser, FINISH, with(body, "email_code", &code))
        .await;
    late.refused(401, "google_sign_in");
}

/// A company gives an address to somebody new, with a Google account of their own.
#[tokio::test]
async fn an_address_that_changed_hands_takes_the_account_from_the_old_holder() {
    let w = world().await;
    let old = w.shopper(&person("old", ASHA)).await.is(200);
    let new = w.shopper(&person("new", ASHA)).await.is(200);
    assert_eq!(old.body["customer"]["id"], new.body["customer"]["id"]);
    let kept = w.get(&old.customer(), "/shop/me").await;
    kept.refused(401, "unauthorized");
    w.get(&new.customer(), "/shop/me").await.is(200);
    // The old holder, whose Google account has another address by now, gets a new account.
    let back = w.shopper(&person("old", "asha.old@example.test")).await;
    assert_ne!(
        back.is(200).body["customer"]["id"],
        new.body["customer"]["id"]
    );
}

#[tokio::test]
async fn a_token_that_is_wrong_in_any_way_signs_nobody_in() {
    let w = world().await;
    type Change = fn(&mut Value);
    let same: Change = |_| {};
    let cases: [(&str, Forge, Change); 21] = [
        ("alg none", Forge::Unsigned, same),
        ("alg HS256", Forge::PublicKeyAsSecret, same),
        ("changed", Forge::Changed, same),
        ("unknown kid", Forge::UnknownKey, same),
        ("no kid", Forge::NoKeyId, same),
        ("crit", Forge::CriticalHeader, same),
        ("issuer", Forge::Nothing, |c| {
            c["iss"] = json!("https://accounts.google.com.evil.test");
        }),
        ("audience", Forge::Nothing, |c| {
            c["aud"] = json!("9-other.apps.googleusercontent.com");
        }),
        ("two audiences", Forge::Nothing, |c| {
            c["aud"] = json!([CLIENT_ID, "x"]);
        }),
        ("party", Forge::Nothing, |c| {
            c["azp"] = json!("9-other.apps.googleusercontent.com");
        }),
        ("nonce", Forge::Nothing, |c| c["nonce"] = json!("x")),
        ("no nonce", Forge::Nothing, |c| c["nonce"] = Value::Null),
        ("expired", Forge::Nothing, |c| c["exp"] = json!(now() - 120)),
        ("no end", Forge::Nothing, |c| c["exp"] = Value::Null),
        ("future", Forge::Nothing, |c| c["iat"] = json!(now() + 600)),
        ("unverified", Forge::Nothing, |c| {
            c["email_verified"] = json!(false);
        }),
        ("verified as text", Forge::Nothing, |c| {
            c["email_verified"] = json!("true");
        }),
        ("verified missing", Forge::Nothing, |c| {
            drop(c.as_object_mut().unwrap().remove("email_verified"));
        }),
        ("no address", Forge::Nothing, |c| c["email"] = Value::Null),
        ("bad address", Forge::Nothing, |c| {
            c["email"] = json!("a\nb@x.test")
        }),
        ("no subject", Forge::Nothing, |c| c["sub"] = json!("")),
    ];
    for (name, forge, change) in cases {
        let (url, browser) = w.start().await;
        let asha = person("sub-1", ASHA);
        let body = w.issuer.agree_with(&url, &asha, forge, change);
        let reply = w.post(&browser, FINISH, body).await;
        assert_eq!(reply.body["code"], "google_sign_in", "{name}");
        assert_eq!(reply.status, 401, "{name}");
        assert!(!reply.headers.contains_key("set-cookie"), "{name}");
        // The limits are not what this test is about.
        w.sql("DELETE FROM identity.google_flow").await;
    }
    assert_eq!(w.count("SELECT count(*) FROM identity.customer").await, 0);

    // The other way in which Google writes its name, and a clock that is a little late.
    let (url, browser) = w.start().await;
    let asha = person("sub-1", ASHA);
    let body = w.issuer.agree_with(&url, &asha, Forge::Nothing, |c| {
        c["iss"] = json!("accounts.google.com");
        c["exp"] = json!(now() - 30);
        c["iat"] = json!(now() + 30);
    });
    w.post(&browser, FINISH, body).await.is(200);
}

#[tokio::test]
async fn a_sign_in_belongs_to_one_browser_one_shop_and_one_moment() {
    let w = world().await;
    let asha = person("sub-1", ASHA);
    let refused = async |cookie: &str, body: Value| {
        let reply = w.post(cookie, FINISH, body).await;
        reply.refused(401, "google_sign_in");
        assert!(!reply.headers.contains_key("set-cookie"));
    };
    let (url, browser) = w.start().await;
    let body = w.issuer.agree(&url, &asha);
    let (_, other) = w.start().await;
    refused("", body.clone()).await;
    refused(&other, body.clone()).await;
    refused(&browser, with(body.clone(), "state", &"A".repeat(43))).await;
    refused(&browser, with(body.clone(), "state", "")).await;
    // None of that used it up.
    let before = w.issuer.book.lock().unwrap().token_calls;
    assert_eq!(before, 0);
    w.post(&browser, FINISH, body.clone()).await.is(200);
    refused(&browser, body).await;

    // A wrong code ends it: the right one is not taken after it.
    let (url, browser) = w.start().await;
    let body = w.issuer.agree(&url, &asha);
    refused(&browser, with(body.clone(), "code", "4/guess")).await;
    refused(&browser, body).await;

    // Twice at the same moment.
    let (url, browser) = w.start().await;
    let body = w.issuer.agree(&url, &asha);
    let (one, two) = tokio::join!(
        w.post(&browser, FINISH, body.clone()),
        w.post(&browser, FINISH, body)
    );
    let mut both = [one.status, two.status];
    both.sort_unstable();
    assert_eq!(both, [200, 401]);

    // After ten minutes.
    let (url, browser) = w.start().await;
    let body = w.issuer.agree(&url, &asha);
    w.sql("UPDATE identity.google_flow SET expires_at = now()")
        .await;
    refused(&browser, body).await;

    // At another shop, which has the same client at Google.
    let theirs = w.accepted(&w.b, B, OWNER).await;
    w.call("PUT", B, &theirs, SETTING, setting()).await.is(200);
    let (url, browser) = w.start().await;
    let body = w.issuer.agree(&url, &asha);
    let reply = w.call("POST", B, &browser, FINISH, body).await;
    reply.refused(401, "google_sign_in");
}

#[tokio::test]
async fn customers_and_staff_cannot_use_each_others_sign_in() {
    let w = world().await;
    let olive = person("sub-1", OWNER);
    let value = |cookie: &str| cookie.split_once('=').unwrap().1.to_owned();
    let (url, browser) = w.start().await;
    let desk = format!("__Host-lynerrum_desk_google={}", value(&browser));
    let reply = w
        .post(&desk, DESK_FINISH, w.issuer.agree(&url, &olive))
        .await;
    reply.refused(401, "google_sign_in");
    let (url, browser) = w.desk_start().await;
    let shop = format!("__Host-lynerrum_google={}", value(&browser));
    let reply = w.post(&shop, FINISH, w.issuer.agree(&url, &olive)).await;
    reply.refused(401, "google_sign_in");
    assert_eq!(w.count("SELECT count(*) FROM identity.customer").await, 0);
}

#[tokio::test]
async fn a_shop_that_does_not_offer_google_has_no_such_routes() {
    let w = world().await;
    let start = json!({ "return_to": "/" });
    let (url, browser) = w.start().await;
    let body = w.issuer.agree(&url, &person("sub-1", ASHA));
    let off = json!({ "enabled": false, "client_id": CLIENT_ID });
    w.call("PUT", A, &w.owner, SETTING, off).await.is(200);
    for host in [A, B] {
        let info = w.call("GET", host, "", "/shop/info", Value::Null).await;
        assert_eq!(info.is(200).body["sign_in"], json!({ "google": false }));
        let options = w.call("GET", host, "", "/v1/session/options", Value::Null);
        assert_eq!(options.await.is(200).body, json!({ "google": false }));
        for path in [START, DESK_START] {
            let reply = w.call("POST", host, "", path, start.clone()).await;
            reply.refused(404, "not_found");
        }
    }
    // Also for whoever was on the way.
    let reply = w.post(&browser, FINISH, body).await;
    reply.refused(404, "not_found");
}

#[tokio::test]
async fn nobody_is_sent_to_another_website() {
    let w = world().await;
    for path in [
        "https://evil.test/",
        "//evil.test",
        "/\\evil.test",
        "account",
        "",
    ] {
        for start in [START, DESK_START] {
            let reply = w.post("", start, json!({ "return_to": path })).await;
            reply.refused(422, "invalid_body");
        }
    }
    // Another website cannot start or finish one in a visitor's browser.
    for path in [START, FINISH, DESK_START, DESK_FINISH] {
        let request = Request::post(path)
            .header("host", A)
            .header("cookie", "a=b")
            .header("origin", "https://evil.test")
            .header("sec-fetch-site", "cross-site")
            .body(Body::from("{}"))
            .unwrap();
        w.send(request).await.is(403);
    }
    // A host that is not the shop's never gets into an address.
    let reply = w.call("POST", "evil.test", "", START, json!({ "return_to": "/" }));
    reply.await.refused(404, "not_found");
}

#[tokio::test]
async fn a_website_in_front_of_the_shop_gets_its_customers_back() {
    const SITE: &str = "https://www.host.test/shop/google";
    let w = world().await;
    let mut change = setting();
    change["shop_redirect_uri"] = json!(SITE);
    let saved = w.call("PUT", A, &w.owner, SETTING, change).await.is(200);
    assert_eq!(saved.body["shop_redirect_uri"], SITE);
    // Its server calls the shop, so there is no browser that names an origin.
    let request = Request::post(START)
        .header("host", A)
        .body(Body::from(json!({ "return_to": "/shop" }).to_string()))
        .unwrap();
    let begun = w.send(request).await.is(200);
    let url = begun.body["url"].as_str().unwrap();
    assert_eq!(param(url, "redirect_uri"), SITE);
    let browser = begun.cookie("__Host-lynerrum_google");
    let body = w.issuer.agree(url, &person("sub-1", ASHA));
    let done = w.post(&browser, FINISH, body).await.is(200);
    assert_eq!(done.body["return_to"], "/shop");
    // Visitors of the shop's own pages, and staff, come back to those.
    let own = param(&w.start().await.0, "redirect_uri");
    assert_eq!(own, "https://a.test/sign-in/google");
    let desk = param(&w.desk_start().await.0, "redirect_uri");
    assert_eq!(desk, "https://a.test/desk/sign-in/google");
}

#[tokio::test]
async fn googles_keys_are_kept_and_asked_for_again_with_care() {
    let w = world().await;
    let asha = person("sub-1", ASHA);
    w.shopper(&asha).await.is(200);
    w.shopper(&asha).await.is(200);
    let calls = || w.issuer.book.lock().unwrap().key_calls;
    assert_eq!(calls(), 1);
    // Tokens that name unknown keys make no more calls within a minute.
    for _ in 0..3 {
        let (url, browser) = w.start().await;
        let body = w.issuer.agree_with(&url, &asha, Forge::UnknownKey, |_| {});
        let reply = w.post(&browser, FINISH, body).await;
        reply.refused(401, "google_sign_in");
    }
    assert_eq!(calls(), 1);

    w.issuer.book.lock().unwrap().down = true;
    let reply = w.shopper(&asha).await;
    reply.refused(503, "google_unavailable");
}

#[tokio::test]
async fn export_names_the_link_and_erasure_removes_it() {
    let w = world().await;
    // A sign-in that waits for a code holds the same address.
    let (url, browser) = w.start().await;
    let body = w.issuer.agree(&url, &outsider("sub-2", ASHA));
    let asked = w.post(&browser, FINISH, body).await;
    asked.refused(409, "code_required");
    let asha = w.shopper(&person("sub-1", ASHA)).await.is(200).customer();

    let all = w.get(&asha, "/shop/me/export").await.is(200).body;
    assert_eq!(all["google_accounts"].as_array().unwrap().len(), 1);
    assert!(all["google_accounts"][0]["linked_at"].is_string());

    let dump: String = sqlx::query_scalar(
        "SELECT concat((SELECT string_agg(x::text, ' ') FROM identity.google_setting AS x),
                       (SELECT string_agg(x::text, ' ') FROM identity.google_flow AS x),
                       (SELECT string_agg(x::text, ' ') FROM identity.google_customer AS x))",
    )
    .fetch_one(&mut w.admin().await)
    .await
    .unwrap();
    assert!(dump.contains(CLIENT_ID));
    let state = param(&url, "state");
    let nonce = param(&url, "nonce");
    let token = browser.split_once('=').unwrap().1;
    for secret in ["sub-1", "sub-2", ASHA, CLIENT_SECRET, &state, &nonce, token] {
        let hex: String = secret.bytes().map(|b| format!("{b:02x}")).collect();
        assert!(!dump.contains(secret) && !dump.contains(&hex), "{secret}");
    }

    let gone = w.call("DELETE", A, &asha, "/shop/me", Value::Null).await;
    gone.is(204);
    let left = "SELECT (SELECT count(*) FROM identity.google_customer)
                     + (SELECT count(*) FROM identity.google_flow)";
    assert_eq!(w.count(left).await, 0);
}

// ----------------------------------------------------------------------- staff

#[tokio::test]
async fn staff_sign_in_but_the_session_is_not_fresh() {
    let w = world().await;
    let options = w.get("", "/v1/session/options").await.is(200).body;
    assert_eq!(options, json!({ "google": true }));
    let done = w.desk(&person("sub-1", OWNER)).await.is(200);
    assert_eq!(done.body["return_to"], "/desk/orders");
    assert_eq!(done.body["session"]["staff"]["email"], OWNER);
    assert!(
        done.set("__Host-lynerrum_desk_google")
            .contains("Max-Age=0")
    );
    let set = done.set("__Host-lynerrum_staff");
    for part in ["; Path=/", "; HttpOnly", "; Secure", "; SameSite=Strict"] {
        assert!(set.contains(part), "{part} is not in {set}");
    }
    let cookie = done.cookie("__Host-lynerrum_staff");
    w.get(&cookie, SETTING).await.is(200);
    let change = async || w.call("PUT", A, &cookie, SETTING, setting()).await;
    let stale = change().await;
    assert_eq!(stale.status, 403, "{}", stale.body);
    let password = json!({ "password": PASSWORD });
    let fresh = w.post(&cookie, "/v1/session/fresh", password).await;
    assert!(fresh.status < 300, "{}", fresh.body);
    change().await.is(200);

    // Google's id decides from now on, and a second one does not get in.
    let moved = person("sub-1", "olive.new@example.test");
    w.desk(&moved).await.is(200);
    let second = w.desk(&person("sub-2", OWNER)).await;
    second.refused(401, "google_not_accepted");
    // A new invitation may go to a new person, so it ends the link.
    w.accepted(&w.a, A, OWNER).await;
    w.desk(&person("sub-2", OWNER)).await.is(200);
    let old = w.desk(&moved).await;
    old.refused(401, "google_not_accepted");
}

/// Whoever may not learns nothing about who works here.
#[tokio::test]
async fn google_never_makes_staff_and_says_the_same_to_all_who_may_not() {
    let w = world().await;
    w.invited(&w.a, "invited@example.test").await;
    w.accepted(&w.a, A, "left@example.test").await;
    w.accepted(&w.b, B, "theirs@example.test").await;
    w.desk(&person("sub-left", "left@example.test"))
        .await
        .is(200);
    let staff = "SELECT count(*) FROM identity.staff";
    let before = w.count(staff).await;
    // Everybody but the owner has left.
    let all = w.get(&w.owner, "/v1/staff").await.is(200).body;
    let all = all["items"].as_array().or(all.as_array()).unwrap().clone();
    let left = all.iter().find(|s| s["email"] == "left@example.test");
    let id = left.unwrap()["id"].as_str().unwrap().to_owned();
    let mut tx = w.admin().await;
    sqlx::query("UPDATE identity.staff SET active = false WHERE staff_id = $1::uuid")
        .bind(&id)
        .execute(&mut tx)
        .await
        .unwrap();

    let mut answers = Vec::new();
    for person in [
        person("sub-1", "nobody@example.test"),
        person("sub-2", "invited@example.test"),
        person("sub-3", "theirs@example.test"),
        person("sub-left", "left@example.test"),
        person("sub-4", "left@example.test"),
        // Works here, but Google does not run the address.
        outsider("sub-5", OWNER),
    ] {
        let reply = w.desk(&person).await;
        reply.refused(401, "google_not_accepted");
        assert!(!reply.headers.contains_key("set-cookie"));
        let mut body = reply.body;
        body.as_object_mut().unwrap().remove("request_id");
        answers.push(body);
    }
    assert!(answers.iter().all(|answer| *answer == answers[0]));
    assert_eq!(w.count(staff).await, before);
    let linked = "SELECT count(*) FROM identity.google_staff";
    assert_eq!(w.count(linked).await, 1);
}

#[tokio::test]
async fn an_authenticator_is_still_asked_for_and_guessing_is_stopped() {
    let w = world().await;
    let password = json!({ "password": PASSWORD });
    let begun = w.post(&w.owner, "/v1/session/two-factor", password).await;
    let secret = base32(begun.is(200).body["secret"].as_str().unwrap());
    let now = totp::step_now();
    let first = json!({ "code": totp::code(&secret, now) });
    let confirm = "/v1/session/two-factor/confirm";
    w.post(&w.owner, confirm, first).await.is(200);

    let olive = person("sub-1", OWNER);
    let (url, browser) = w.desk_start().await;
    let body = w.issuer.agree(&url, &olive);
    let asked = w.post(&browser, DESK_FINISH, body.clone()).await;
    asked.refused(401, "code_required");
    assert!(!asked.headers.contains_key("set-cookie"));
    // The link waits for the authenticator as well.
    let linked = "SELECT count(*) FROM identity.google_staff";
    assert_eq!(w.count(linked).await, 0);
    let wrong = with(body.clone(), "two_factor_code", "000000x");
    let reply = w.post(&browser, DESK_FINISH, wrong).await;
    reply.refused(401, "wrong_code");
    let right = with(body, "two_factor_code", &totp::code(&secret, now + 1));
    w.post(&browser, DESK_FINISH, right.clone()).await.is(200);
    assert_eq!(w.count(linked).await, 1);
    let again = w.post(&browser, DESK_FINISH, right).await;
    again.refused(401, "google_sign_in");

    // The same count as for passwords: ten, of which three are used.
    for _ in 0..7 {
        w.desk(&olive).await.refused(401, "code_required");
    }
    w.desk(&olive).await.refused(429, "too_many_requests");
    let body = json!({ "email": OWNER, "password": PASSWORD });
    let reply = w.post("", "/v1/session", body).await;
    reply.refused(429, "too_many_requests");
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

// -------------------------------------------------------------------- settings

#[tokio::test]
async fn the_setting_is_guarded_and_never_shows_its_secret() {
    let w = world().await;
    let theirs = w.accepted(&w.b, B, OWNER).await;
    let empty = w.call("GET", B, &theirs, SETTING, Value::Null).await;
    assert_eq!(
        empty.is(200).body,
        json!({
            "enabled": false, "client_id": null, "secret_set": false,
            "shop_redirect_uri": "https://b.test/sign-in/google",
            "shop_redirect_uri_set": false,
            "desk_redirect_uri": "https://b.test/desk/sign-in/google",
        })
    );
    let shown = w.get(&w.owner, SETTING).await.is(200).body;
    assert_eq!(shown["secret_set"], true);
    assert_eq!(shown["client_id"], CLIENT_ID);
    assert!(!shown.to_string().contains(CLIENT_SECRET));

    for (method, body) in [("GET", Value::Null), ("PUT", setting())] {
        let stranger = w.call(method, A, "", SETTING, body.clone()).await;
        stranger.refused(401, "unauthorized");
        let weak = w.t.owner.create_key(w.a.tenant(), &["stock:read"]);
        let request = Request::builder()
            .method(method)
            .uri(SETTING)
            .header("host", A)
            .header("authorization", format!("Bearer {}", weak.await.unwrap()))
            .body(Body::from(body.to_string()))
            .unwrap();
        w.send(request).await.refused(403, "forbidden");
    }

    let put = async |body: Value| w.call("PUT", A, &w.owner, SETTING, body).await;
    // The secret stays when it is left out, but not for another client.
    put(json!({ "enabled": true, "client_id": CLIENT_ID }))
        .await
        .is(200);
    w.shopper(&person("sub-1", ASHA)).await.is(200);
    let other = "9-other.apps.googleusercontent.com";
    for bad in [
        json!({ "enabled": true, "client_id": other }),
        json!({ "enabled": true, "client_id": "x", "client_secret": CLIENT_SECRET }),
        with(setting(), "client_secret", "short"),
        with(setting(), "shop_redirect_uri", "http://www.host.test/a"),
        with(setting(), "shop_redirect_uri", "https://www.host.test/a?b"),
        with(setting(), "more", "x"),
    ] {
        put(bad).await.refused(422, "invalid_body");
    }
    // The journal says that it changed, and holds neither the secret nor the client.
    let events: String = sqlx::query_scalar(
        "SELECT string_agg(e::text, ' ') FROM journal.event AS e WHERE kind = 'settings.changed'",
    )
    .fetch_one(&mut w.admin().await)
    .await
    .unwrap();
    assert!(events.contains("google_sign_in"), "{events}");
    assert!(!events.contains(CLIENT_SECRET) && !events.contains(CLIENT_ID));
}
