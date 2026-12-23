// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use lynerrum_db::TenantScope;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_http::{AppState, PERMISSIONS, Settings, router};
use lynerrum_identity::{Email, mail, staff, totp};
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const A: &str = "a.test";
const B: &str = "b.test";
const OWNER: &str = "olive@example.test";
const PASSWORD: &str = "teal ladder orbit";

struct World {
    t: TestDb,
    app: Router,
    vault: Vault,
    a: TenantScope,
    b: TenantScope,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Reply {
    #[track_caller]
    fn is(self, status: u16) -> Self {
        assert_eq!(self.status.as_u16(), status, "{}", self.body);
        self
    }

    #[track_caller]
    fn refused(&self, status: u16, code: &str) {
        assert_eq!(
            (self.status.as_u16(), self.body["code"].as_str()),
            (status, Some(code)),
            "{}",
            self.body
        );
    }

    /// The new cookie, as the browser would send it back.
    fn cookie(&self) -> String {
        let set = self.headers["set-cookie"].to_str().unwrap();
        set.split(';').next().unwrap().to_owned()
    }
}

/// Two shops, `a.test` and `b.test`.
async fn world() -> World {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    t.owner.add_domain(a.tenant(), A).await.unwrap();
    t.owner.add_domain(b.tenant(), B).await.unwrap();
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    let state = AppState::new(t.db.clone(), vault.clone(), Settings::default());
    World {
        app: router(state),
        t,
        vault,
        a,
        b,
    }
}

/// What a page of the shop itself sends: `auth` is a cookie, or a key.
fn request(method: &str, host: &str, auth: &str, path: &str, body: &Value) -> Request<Body> {
    let request = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).unwrap())
        .uri(path)
        .header("host", host)
        .header("sec-fetch-site", "same-origin")
        .header("idempotency-key", Uuid::now_v7().to_string());
    let request = match auth {
        "" => request,
        key if key.starts_with("ly_") => request.header("authorization", format!("Bearer {key}")),
        cookie => request.header("cookie", cookie),
    };
    let body = if body.is_null() {
        Body::empty()
    } else {
        Body::from(body.to_string())
    };
    request.body(body).unwrap()
}

impl World {
    async fn send(&self, request: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 1 << 20).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn call(&self, method: &str, host: &str, auth: &str, path: &str, body: Value) -> Reply {
        self.send(request(method, host, auth, path, &body)).await
    }

    async fn get(&self, host: &str, auth: &str, path: &str) -> Reply {
        self.call("GET", host, auth, path, Value::Null).await
    }

    async fn post(&self, host: &str, auth: &str, path: &str, body: Value) -> Reply {
        self.call("POST", host, auth, path, body).await
    }

    async fn sql(&self, sql: &'static str) {
        // Row security binds the owner too, so this is the administrator.
        let mut admin = self.admin().await;
        sqlx::raw_sql(sql).execute(&mut admin).await.unwrap();
    }

    async fn admin(&self) -> sqlx::PgConnection {
        use sqlx::Connection as _;
        let name = self.t.app_url.rsplit('/').next().unwrap();
        let (server, _) = self.t.admin_url.rsplit_once('/').unwrap();
        sqlx::PgConnection::connect(&format!("{server}/{name}"))
            .await
            .unwrap()
    }

    /// The link the operator prints for the first owner of a shop.
    async fn invite(&self, scope: &TenantScope, email: &str) -> String {
        let all: Vec<String> = PERMISSIONS.iter().map(|&p| p.to_owned()).collect();
        let mut tx = self.t.owner.tenant_tx(scope, "test").await.unwrap();
        let email = Email::parse(email).unwrap();
        let token = staff::invite_owner(&mut tx, &self.vault, &email, &all)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        format!("/v1/invites/{}", token.as_str())
    }

    /// An owner who is signed in to a shop, as a cookie.
    async fn owner(&self, scope: &TenantScope, host: &str) -> String {
        let invite = self.invite(scope, OWNER).await;
        let accepted = self
            .post(host, "", &invite, json!({ "password": PASSWORD }))
            .await;
        accepted.is(200).cookie()
    }

    async fn sign_in(&self, email: &str, password: &str, code: Option<&str>) -> Reply {
        let mut body = json!({ "email": email, "password": password });
        if let Some(code) = code {
            body["code"] = json!(code);
        }
        self.post(A, "", "/v1/session", body).await
    }

    /// Adds a colleague with these permissions and signs them in: cookie and id.
    async fn colleague(&self, owner: &str, email: &str, permissions: &[&str]) -> (String, String) {
        let body = json!({ "email": email, "name": "Kiran", "permissions": permissions });
        let added = self.post(A, owner, "/v1/staff", body).await.is(201).body;
        let link = added["invite_url"].as_str().unwrap();
        let token = link.strip_prefix("https://a.test/desk/invite/").unwrap();
        let accepted = self
            .post(
                A,
                "",
                &format!("/v1/invites/{token}"),
                json!({ "password": PASSWORD }),
            )
            .await
            .is(200);
        let id = added["staff"]["id"].as_str().unwrap().to_owned();
        (accepted.cookie(), id)
    }

    /// The newest mail to somebody, as the worker sees it.
    async fn mail(&self, scope: &TenantScope) -> mail::Mail {
        let mut tx = self.t.worker.tenant_tx(scope, "test").await.unwrap();
        let mut newest = None;
        while let Some(next) = mail::next(&mut tx, &self.vault).await.unwrap() {
            mail::sent(&mut tx, next.id).await.unwrap();
            newest = Some(next);
        }
        tx.commit().await.unwrap();
        newest.expect("no mail waits")
    }

    async fn code(&self, email: &str) -> String {
        self.post(A, "", "/shop/session/code", json!({ "email": email }))
            .await
            .is(204);
        let mail = self.mail(&self.a).await;
        assert_eq!(mail.to, email);
        mail.subject.split(' ').next().unwrap().to_owned()
    }

    /// A customer who is signed in to shop A, as a cookie.
    async fn customer(&self, email: &str) -> String {
        let code = self.code(email).await;
        let body = json!({ "email": email, "code": code });
        let reply = self.post(A, "", "/shop/session", body).await;
        reply.is(200).cookie()
    }
}

fn key_input(permissions: &[&str]) -> Value {
    json!({ "label": "Till", "permissions": permissions })
}

// ----------------------------------------------------------------------- staff

#[tokio::test]
async fn an_invited_owner_signs_in_and_out() {
    let w = world().await;
    let invite = w.invite(&w.a, OWNER).await;
    let accepted = w
        .post(A, "", &invite, json!({ "password": PASSWORD }))
        .await
        .is(200);
    assert_eq!(accepted.body["staff"]["email"], OWNER);
    let set = accepted.headers["set-cookie"].to_str().unwrap();
    assert!(set.starts_with("__Host-lynerrum_staff="), "{set}");
    for part in ["; Path=/", "; HttpOnly", "; Secure", "; SameSite=Strict"] {
        assert!(set.contains(part), "{part} is missing");
    }

    let signed_in = w.sign_in(" Olive@Example.test ", PASSWORD, None).await;
    let cookie = signed_in.is(200).cookie();
    let session = w.get(A, &cookie, "/v1/session").await.is(200).body;
    assert_eq!(session["shop"]["name"], "a");
    assert!(session["fresh_until"].is_string());
    let out = w
        .call("DELETE", A, &cookie, "/v1/session", Value::Null)
        .await;
    assert!(
        out.is(204).headers["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    w.get(A, &cookie, "/v1/session")
        .await
        .refused(401, "unauthorized");
}

#[tokio::test]
async fn an_invitation_works_once_and_only_at_its_shop() {
    let w = world().await;
    let invite = w.invite(&w.a, OWNER).await;
    let body = json!({ "password": PASSWORD });
    w.post(B, "", &invite, body.clone())
        .await
        .refused(404, "not_found");
    let weak = json!({ "password": "Password2026!" });
    w.post(A, "", &invite, weak)
        .await
        .refused(422, "weak_password");
    let (one, two) = tokio::join!(
        w.post(A, "", &invite, body.clone()),
        w.post(A, "", &invite, body.clone())
    );
    let mut both = [one.status.as_u16(), two.status.as_u16()];
    both.sort_unstable();
    assert_eq!(both, [200, 404]);
}

/// T15: whoever tries addresses learns nothing about which are known.
#[tokio::test]
async fn unknown_address_and_wrong_password_look_the_same() {
    let w = world().await;
    w.owner(&w.a, A).await;
    // Invited, but without a password yet.
    w.invite(&w.a, "new@example.test").await;
    let mut answers = Vec::new();
    for email in [OWNER, "nobody@example.test", "new@example.test"] {
        let reply = w.sign_in(email, "not the right words", None).await;
        reply.refused(401, "wrong_credentials");
        let mut body = reply.body;
        body.as_object_mut().unwrap().remove("request_id");
        answers.push(body);
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0], answers[2]);
}

/// T15: guessing is stopped for the account, whatever address the guesses come from.
#[tokio::test]
async fn guessing_a_password_is_stopped() {
    let w = world().await;
    w.owner(&w.a, A).await;
    for _ in 0..10 {
        let wrong = w.sign_in(OWNER, "not the right words", None).await;
        wrong.refused(401, "wrong_credentials");
    }
    let stopped = w.sign_in(OWNER, PASSWORD, None).await;
    stopped.refused(429, "too_many_requests");
    let wait: u64 = stopped.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    // Somebody else can still try.
    let other = w.sign_in("other@example.test", PASSWORD, None).await;
    other.refused(401, "wrong_credentials");
}

/// T16: a session that somebody planted or saw does not survive signing in.
#[tokio::test]
async fn signing_in_never_keeps_the_browsers_old_session() {
    let w = world().await;
    let before = w.owner(&w.a, A).await;
    let planted = format!("__Host-lynerrum_staff={}", "A".repeat(43));
    for old in [&planted, &before] {
        let body = json!({ "email": OWNER, "password": PASSWORD });
        let new = w.post(A, old, "/v1/session", body).await.is(200).cookie();
        assert_ne!(*old, new);
        w.get(A, old, "/v1/session")
            .await
            .refused(401, "unauthorized");
        w.get(A, &new, "/v1/session").await.is(200);
    }
}

/// T1: the address decides the shop, and nothing of one shop works at another's.
#[tokio::test]
async fn a_key_or_session_of_one_shop_is_useless_at_another() {
    let w = world().await;
    let staff = w.owner(&w.a, A).await;
    let customer = w.customer("asha@example.test").await;
    let key = w.post(A, &staff, "/v1/api-keys", key_input(&["settings:read"]));
    let key = key.await.is(201).body["key"].as_str().unwrap().to_owned();
    for (auth, path) in [
        (&staff, "/v1/session"),
        (&staff, "/v1/staff"),
        (&customer, "/shop/me"),
        (&key, "/v1/api-keys"),
    ] {
        w.get(A, auth, path).await.is(200);
        w.get(B, auth, path).await.refused(401, "unauthorized");
    }
    // At an address of no shop, a key works and a session does not.
    w.get("api.test", &key, "/v1/api-keys").await.is(200);
    w.get("api.test", &staff, "/v1/staff")
        .await
        .refused(401, "unauthorized");
}

#[tokio::test]
async fn ids_of_another_shop_are_unknown() {
    let w = world().await;
    let (ours, theirs) = (w.owner(&w.a, A).await, w.owner(&w.b, B).await);
    let customer = w.customer("asha@example.test").await;
    let customer = w.get(A, &customer, "/shop/me").await.is(200).body["id"].clone();
    let staff = w.get(A, &ours, "/v1/staff").await.is(200).body[0]["id"].clone();
    let key = w.post(A, &ours, "/v1/api-keys", key_input(&["stock:read"]));
    let key = key.await.is(201).body["id"].clone();
    let path = |start: &str, id: &Value| format!("{start}/{}", id.as_str().unwrap());
    let change = json!({ "name": "X", "permissions": [], "active": false });
    let customer = path("/v1/customers", &customer);
    let staff = path("/v1/staff", &staff);
    let key = path("/v1/api-keys", &key);
    let invite = format!("{staff}/invite");
    for (method, path, body) in [
        ("GET", &customer, Value::Null),
        ("DELETE", &customer, Value::Null),
        ("PUT", &staff, change),
        ("POST", &invite, Value::Null),
        ("DELETE", &key, Value::Null),
    ] {
        let reply = w.call(method, B, &theirs, path, body).await;
        reply.refused(404, "not_found");
    }
    assert_eq!(
        w.get(B, &theirs, "/v1/customers").await.is(200).body["items"],
        json!([])
    );
    assert_eq!(
        w.get(B, &theirs, "/v1/api-keys").await.is(200).body,
        json!([])
    );
    w.get(A, &ours, &customer).await.is(200);
}

#[tokio::test]
async fn every_staff_route_checks_who_calls_and_what_they_may_do() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let (nobody, _) = w.colleague(&owner, "kiran@example.test", &[]).await;
    let id = Uuid::now_v7();
    for (method, path, body) in [
        ("GET", "/v1/staff".to_owned(), Value::Null),
        ("POST", "/v1/staff".to_owned(), json!({})),
        ("PUT", format!("/v1/staff/{id}"), json!({})),
        ("POST", format!("/v1/staff/{id}/invite"), Value::Null),
        ("GET", "/v1/api-keys".to_owned(), Value::Null),
        ("POST", "/v1/api-keys".to_owned(), json!({})),
        ("DELETE", format!("/v1/api-keys/{id}"), Value::Null),
        ("GET", "/v1/customers".to_owned(), Value::Null),
        ("GET", format!("/v1/customers/{id}"), Value::Null),
        ("DELETE", format!("/v1/customers/{id}"), Value::Null),
    ] {
        let stranger = w.call(method, A, "", &path, body.clone()).await;
        stranger.refused(401, "unauthorized");
        let powerless = w.call(method, A, &nobody, &path, body).await;
        powerless.refused(403, "forbidden");
    }
    for path in [
        "/v1/session/fresh",
        "/v1/session/password",
        "/v1/session/two-factor",
    ] {
        let body = json!({ "password": PASSWORD });
        w.post(A, "", path, body).await.refused(401, "unauthorized");
    }
}

#[tokio::test]
async fn authenticator_and_recovery_codes_work_once() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let other = w.sign_in(OWNER, PASSWORD, None).await.is(200).cookie();
    let wrong = json!({ "password": "not the right words" });
    w.post(A, &owner, "/v1/session/two-factor", wrong)
        .await
        .refused(401, "wrong_credentials");
    let begun = w.post(
        A,
        &owner,
        "/v1/session/two-factor",
        json!({ "password": PASSWORD }),
    );
    let secret = unbase32(begun.await.is(200).body["secret"].as_str().unwrap());
    let now = totp::step_now();
    let confirm = "/v1/session/two-factor/confirm";
    let bad = w
        .post(A, &owner, confirm, json!({ "code": "000000x" }))
        .await;
    bad.refused(401, "wrong_code");
    let first = totp::code(&secret, now);
    let confirmed = w.post(A, &owner, confirm, json!({ "code": first })).await;
    let recovery = confirmed.is(200).body["recovery_codes"].clone();
    // Turning it on signs out everywhere else.
    w.get(A, &other, "/v1/session")
        .await
        .refused(401, "unauthorized");
    w.get(A, &owner, "/v1/session").await.is(200);

    w.sign_in(OWNER, PASSWORD, None)
        .await
        .refused(401, "code_required");
    // A wrong password says nothing about the code.
    w.sign_in(OWNER, "not the right words", Some(&first))
        .await
        .refused(401, "wrong_credentials");
    // The code that confirmed it is used up.
    w.sign_in(OWNER, PASSWORD, Some(&first))
        .await
        .refused(401, "wrong_code");
    let next = totp::code(&secret, now + 1);
    let (one, two) = tokio::join!(
        w.sign_in(OWNER, PASSWORD, Some(&next)),
        w.sign_in(OWNER, PASSWORD, Some(&next))
    );
    let mut both = [one.status.as_u16(), two.status.as_u16()];
    both.sort_unstable();
    assert_eq!(both, [200, 401]);

    assert_eq!(recovery.as_array().unwrap().len(), 10);
    let typed = recovery[0]
        .as_str()
        .unwrap()
        .to_uppercase()
        .replace('-', " ");
    w.sign_in(OWNER, PASSWORD, Some(&typed)).await.is(200);
    w.sign_in(OWNER, PASSWORD, Some(&typed))
        .await
        .refused(401, "wrong_code");
}

fn unbase32(text: &str) -> Vec<u8> {
    let (mut out, mut buffer, mut bits) = (Vec::new(), 0u32, 0);
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            _ => c - b'2' + 26,
        };
        buffer = buffer << 5 | u32::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    out
}

/// T16: what a colleague may do ends at the moment it is taken away.
#[tokio::test]
async fn new_permissions_and_passwords_sign_out_everywhere() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let (kiran, id) = w
        .colleague(&owner, "kiran@example.test", &["customers:read"])
        .await;
    let path = format!("/v1/staff/{id}");
    let same = json!({ "name": "Kiran R", "permissions": ["customers:read"], "active": true });
    let changed = w.call("PUT", A, &owner, &path, same).await.is(200);
    assert_eq!(changed.body["name"], "Kiran R");
    w.get(A, &kiran, "/v1/customers").await.is(200);
    let less = json!({ "name": "Kiran R", "permissions": [], "active": true });
    w.call("PUT", A, &owner, &path, less).await.is(200);
    w.get(A, &kiran, "/v1/session")
        .await
        .refused(401, "unauthorized");

    let other = w.sign_in(OWNER, PASSWORD, None).await.is(200).cookie();
    let new = "violet kettle sprint";
    let change = json!({ "password": PASSWORD, "new_password": new });
    let changed = w.post(A, &owner, "/v1/session/password", change).await;
    let kept = changed.is(200).cookie();
    for old in [&owner, &other] {
        w.get(A, old, "/v1/session")
            .await
            .refused(401, "unauthorized");
    }
    w.get(A, &kept, "/v1/session").await.is(200);
    w.sign_in(OWNER, PASSWORD, None)
        .await
        .refused(401, "wrong_credentials");
    w.sign_in(OWNER, new, None).await.is(200);

    // Switched off: no session, no password, no new link.
    let (kiran2, id2) = w.colleague(&kept, "mina@example.test", &[]).await;
    let off = json!({ "name": "Mina", "permissions": [], "active": false });
    let path = format!("/v1/staff/{id2}");
    w.call("PUT", A, &kept, &path, off).await.is(200);
    w.get(A, &kiran2, "/v1/session")
        .await
        .refused(401, "unauthorized");
    w.sign_in("mina@example.test", PASSWORD, None)
        .await
        .refused(401, "wrong_credentials");
}

/// T16: a stolen session cannot make itself a key, and needs the password again.
#[tokio::test]
async fn serious_changes_need_a_fresh_sign_in() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let input = key_input(&["settings:read", "settings:write"]);
    let made = w.post(A, &owner, "/v1/api-keys", input.clone()).await;
    let key = made.is(201).body["key"].as_str().unwrap().to_owned();
    w.sql("UPDATE identity.staff_session SET fresh_until = now()")
        .await;
    let session = w.get(A, &owner, "/v1/session").await.is(200);
    assert_eq!(session.body["fresh_until"], Value::Null);
    let person = json!({ "email": "x@example.test", "name": "X", "permissions": [] });
    for (path, body) in [("/v1/api-keys", input.clone()), ("/v1/staff", person)] {
        w.post(A, &owner, path, body)
            .await
            .refused(403, "fresh_sign_in_required");
    }
    let id = Uuid::now_v7();
    for (method, path) in [
        ("PUT", "/v1/settings/shop".to_owned()),
        ("PUT", "/v1/settings/embedding".to_owned()),
        ("POST", "/v1/extensions?name=a&hook=discount".to_owned()),
        ("PUT", format!("/v1/extensions/{id}")),
        ("DELETE", format!("/v1/extensions/{id}")),
        ("DELETE", format!("/v1/customers/{id}")),
    ] {
        let reply = w.call(method, A, &owner, &path, json!({})).await;
        reply.refused(403, "fresh_sign_in_required");
    }
    // A key has no password, so its permission is enough.
    w.post(A, &key, "/v1/api-keys", input.clone()).await.is(201);
    let wrong = json!({ "password": "not the right words" });
    w.post(A, &owner, "/v1/session/fresh", wrong)
        .await
        .refused(401, "wrong_credentials");
    let right = json!({ "password": PASSWORD });
    w.post(A, &owner, "/v1/session/fresh", right).await.is(200);
    w.post(A, &owner, "/v1/api-keys", input).await.is(201);
}

/// T16: nobody hands out, or takes away, more than they have.
#[tokio::test]
async fn nobody_deals_in_permissions_they_lack() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let mine = ["staff:manage", "settings:write"];
    let (kiran, kiran_id) = w.colleague(&owner, "kiran@example.test", &mine).await;
    let staff = w.get(A, &owner, "/v1/staff").await.is(200).body;
    let owner_id = staff[0]["id"].as_str().unwrap();

    let more = json!({ "email": "x@example.test", "name": "X", "permissions": ["orders:refund"] });
    w.post(A, &kiran, "/v1/staff", more)
        .await
        .refused(403, "forbidden");
    let key = key_input(&["orders:refund"]);
    w.post(A, &kiran, "/v1/api-keys", key)
        .await
        .refused(403, "forbidden");
    let raise = json!({ "name": "K", "permissions": PERMISSIONS, "active": true });
    let path = format!("/v1/staff/{kiran_id}");
    w.call("PUT", A, &kiran, &path, raise)
        .await
        .refused(403, "forbidden");
    // The owner may do more than Kiran, so Kiran may not touch the owner.
    let off = json!({ "name": "O", "permissions": [], "active": false });
    let path = format!("/v1/staff/{owner_id}");
    w.call("PUT", A, &kiran, &path, off)
        .await
        .refused(403, "forbidden");
    let path = format!("/v1/staff/{owner_id}/invite");
    w.post(A, &kiran, &path, Value::Null)
        .await
        .refused(403, "forbidden");
    let unknown = json!({ "email": "x@example.test", "name": "X", "permissions": ["all"] });
    w.post(A, &owner, "/v1/staff", unknown)
        .await
        .refused(422, "invalid_body");
}

#[tokio::test]
async fn two_managers_cannot_remove_each_other() {
    let w = world().await;
    let olive = w.owner(&w.a, A).await;
    let (kiran, kiran_id) = w
        .colleague(&olive, "kiran@example.test", &PERMISSIONS)
        .await;
    let staff = w.get(A, &olive, "/v1/staff").await.is(200).body;
    let olive_id = staff[0]["id"].as_str().unwrap();
    let off = json!({ "name": "Gone", "permissions": [], "active": false });
    let (path_kiran, path_olive) = (
        format!("/v1/staff/{kiran_id}"),
        format!("/v1/staff/{olive_id}"),
    );
    let (one, two) = tokio::join!(
        w.call("PUT", A, &olive, &path_kiran, off.clone()),
        w.call("PUT", A, &kiran, &path_olive, off.clone())
    );
    let done = [&one, &two].iter().filter(|r| r.status == 200).count();
    assert_eq!(done, 1, "{} {}", one.body, two.body);
    let mut admin = w.admin().await;
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM identity.staff WHERE active AND 'staff:manage' = ANY (permissions)",
    )
    .fetch_one(&mut admin)
    .await
    .unwrap();
    assert_eq!(left, 1);
}

/// T16 and T10: another website cannot use the visitor's cookies.
#[tokio::test]
async fn requests_from_other_websites_are_refused() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let body = key_input(&["settings:read"]);
    let forged = |headers: &[(&'static str, &str)]| {
        let mut request = request("POST", A, &owner, "/v1/api-keys", &body);
        request.headers_mut().remove("sec-fetch-site");
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        request
    };
    for headers in [
        &[][..],
        &[("sec-fetch-site", "cross-site")],
        &[
            ("sec-fetch-site", "same-site"),
            ("origin", "https://b.test"),
        ],
        &[("origin", "https://evil.test")],
        &[("origin", "null")],
    ] {
        w.send(forged(headers)).await.refused(403, "cross_site");
    }
    // Agreed on beforehand for elements, but then the cookie does not count.
    let element = forged(&[("sec-fetch-site", "cross-site"), ("x-lynerrum-embed", "t")]);
    w.send(element).await.refused(401, "unauthorized");
    w.send(forged(&[("origin", "https://a.test")]))
        .await
        .is(201);
}

#[tokio::test]
async fn answers_tell_browsers_to_be_careful() {
    let w = world().await;
    for path in ["/v1/session", "/health/live", "/nothing"] {
        let headers = w.get(A, "", path).await.headers;
        for (name, value) in [
            ("strict-transport-security", "max-age=63072000"),
            ("referrer-policy", "same-origin"),
            ("x-frame-options", "DENY"),
            ("content-security-policy", "frame-ancestors 'none'"),
            ("cross-origin-resource-policy", "same-origin"),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "no-store"),
        ] {
            assert_eq!(headers[name], value, "{path}");
        }
        assert!(headers.contains_key("permissions-policy"));
        assert!(!headers.contains_key("access-control-allow-origin"));
    }
}

/// Signing out ends the session on the server and takes the cookie away with the
/// attributes it was set with, also when the session has already ended.
#[tokio::test]
async fn anybody_can_always_sign_out() {
    let w = world().await;
    let staff = w.owner(&w.a, A).await;
    let customer = w.customer("asha@example.test").await;
    let gone = "Path=/; Max-Age=0; HttpOnly; SameSite";
    for (cookie, path, look, cleared) in [
        (
            &staff,
            "/v1/session",
            "/v1/session",
            vec![format!("__Host-lynerrum_staff=; {gone}=Strict; Secure")],
        ),
        (
            &customer,
            "/shop/session",
            "/shop/me",
            vec![
                format!("__Host-lynerrum_customer=; {gone}=Lax; Secure"),
                format!("__Host-lynerrum_host_customer=; {gone}=None; Partitioned; Secure"),
            ],
        ),
    ] {
        for auth in [cookie.as_str(), cookie.as_str(), ""] {
            let out = w.call("DELETE", A, auth, path, Value::Null).await.is(204);
            let mut set: Vec<&str> = out
                .headers
                .get_all("set-cookie")
                .iter()
                .map(|value| value.to_str().unwrap())
                .collect();
            set.sort_unstable();
            assert_eq!(set, cleared, "{path}");
            w.get(A, auth, look).await.refused(401, "unauthorized");
        }
    }
    let mut admin = w.admin().await;
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM identity.staff_session)
              + (SELECT count(*) FROM identity.customer_session)",
    )
    .fetch_one(&mut admin)
    .await
    .unwrap();
    assert_eq!(left, 0);
}

// ------------------------------------------------------------------- customers

/// T15: the same answer, the same row and the same mail for every address.
#[tokio::test]
async fn asking_for_a_code_says_nothing_about_the_address() {
    let w = world().await;
    w.customer("asha@example.test").await;
    for email in ["asha@example.test", "stranger@example.test"] {
        let reply = w
            .post(A, "", "/shop/session/code", json!({ "email": email }))
            .await
            .is(204);
        assert_eq!(reply.body, Value::Null);
        let mail = w.mail(&w.a).await;
        assert_eq!(mail.to, email);
        assert!(mail.text.contains("Your code for a is"));
        let wrong = json!({ "email": email, "code": "12345" });
        w.post(A, "", "/shop/session", wrong)
            .await
            .refused(401, "wrong_code");
    }
}

/// T15: five guesses for each code, also when they arrive together.
#[tokio::test]
async fn guessing_a_code_is_stopped_after_five() {
    let w = world().await;
    let email = "asha@example.test";
    let code = w.code(email).await;
    let wrong = if code == "000000" { "000001" } else { "000000" };
    let guess = |code: &str| {
        let body = json!({ "email": email, "code": code });
        w.post(A, "", "/shop/session", body)
    };
    let all = tokio::join!(
        guess(wrong),
        guess(wrong),
        guess(wrong),
        guess(wrong),
        guess(wrong)
    );
    for reply in [all.0, all.1, all.2, all.3, all.4] {
        reply.refused(401, "wrong_code");
    }
    guess(&code).await.refused(401, "wrong_code");
    // A new code starts again, until there are too many of those.
    let again = w.code(email).await;
    guess(&again).await.is(200);
    for _ in 0..2 {
        w.code(email).await;
    }
    w.post(A, "", "/shop/session/code", json!({ "email": email }))
        .await
        .refused(429, "too_many_requests");
}

#[tokio::test]
async fn a_code_signs_in_once_and_not_after_ten_minutes() {
    let w = world().await;
    let email = "asha@example.test";
    let body = json!({ "email": email, "code": w.code(email).await });
    let (one, two) = tokio::join!(
        w.post(A, "", "/shop/session", body.clone()),
        w.post(A, "", "/shop/session", body.clone())
    );
    let mut both = [one.status.as_u16(), two.status.as_u16()];
    both.sort_unstable();
    assert_eq!(both, [200, 401]);
    let body = json!({ "email": email, "code": w.code(email).await });
    w.sql("UPDATE identity.customer_code SET expires_at = now()")
        .await;
    w.post(A, "", "/shop/session", body)
        .await
        .refused(401, "wrong_code");
}

#[tokio::test]
async fn idle_and_old_sessions_end() {
    let w = world().await;
    let (staff, customer) = (
        w.owner(&w.a, A).await,
        w.customer("asha@example.test").await,
    );
    for (auth, path, idle, old) in [
        (
            &staff,
            "/v1/session",
            "UPDATE identity.staff_session SET last_seen_at = now() - interval '2 hours'",
            "UPDATE identity.staff_session SET last_seen_at = now(), expires_at = now()",
        ),
        (
            &customer,
            "/shop/me",
            "UPDATE identity.customer_session SET last_seen_at = now() - interval '30 days'",
            "UPDATE identity.customer_session SET last_seen_at = now(), expires_at = now()",
        ),
    ] {
        w.get(A, auth, path).await.is(200);
        for sql in [idle, old] {
            w.sql(sql).await;
            w.get(A, auth, path).await.refused(401, "unauthorized");
        }
    }
}

fn address() -> Value {
    json!({
        "name": "Asha Rao", "phone": "98000 00001", "line1": "12 Lake Road", "line2": null,
        "city": "Mysuru", "state_code": "29", "pincode": "570001",
    })
}

#[tokio::test]
async fn a_customer_keeps_a_profile_and_addresses() {
    let w = world().await;
    let asha = w.customer("asha@example.test").await;
    let ben = w.customer("ben@example.test").await;
    let change = json!({ "name": "Asha Rao", "phone": "98000 00001", "marketing_consent": true });
    let me = w
        .call("PUT", A, &asha, "/shop/me", change)
        .await
        .is(200)
        .body;
    assert_eq!(
        (&me["name"], &me["phone"], &me["organisation"]),
        (&json!("Asha Rao"), &json!("+919800000001"), &Value::Null)
    );
    let id = Uuid::now_v7();
    let path = format!("/shop/me/addresses/{id}");
    let saved = w.call("PUT", A, &asha, &path, address()).await.is(200).body;
    assert_eq!(
        (&saved["id"], &saved["city"]),
        (&json!(id), &json!("Mysuru"))
    );
    let mut bad = address();
    bad["pincode"] = json!("0123");
    w.call("PUT", A, &asha, &path, bad)
        .await
        .refused(422, "invalid_body");
    let mut bad = address();
    bad["country"] = json!("IN");
    w.call("PUT", A, &asha, &path, bad)
        .await
        .refused(422, "invalid_body");

    // Ben cannot see it, and deleting it finds nothing.
    let of = "/shop/me/addresses";
    assert_eq!(w.get(A, &ben, of).await.is(200).body, json!([]));
    w.call("DELETE", A, &ben, &path, Value::Null)
        .await
        .refused(404, "not_found");
    let ashas = w.get(A, &asha, of).await.is(200).body;
    assert_eq!(ashas.as_array().unwrap().len(), 1);
    w.call("DELETE", A, &asha, &path, Value::Null).await.is(204);
    for path in ["/shop/me", of, "/shop/me/export"] {
        w.get(A, "", path).await.refused(401, "unauthorized");
    }
}

#[tokio::test]
async fn staff_find_customers_by_whole_address_or_number() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    for (email, phone) in [
        ("asha@example.test", "9800000001"),
        ("ben@example.test", "9800000002"),
    ] {
        let cookie = w.customer(email).await;
        let change = json!({ "name": "N", "phone": phone, "marketing_consent": false });
        w.call("PUT", A, &cookie, "/shop/me", change).await.is(200);
    }
    for (query, expected) in [
        ("", vec!["ben@example.test", "asha@example.test"]),
        ("?q=ASHA@example.test", vec!["asha@example.test"]),
        ("?q=098000-00002", vec!["ben@example.test"]),
        ("?q=asha", vec![]),
    ] {
        let page = w.get(A, &owner, &format!("/v1/customers{query}")).await;
        let page = page.is(200).body;
        let found: Vec<&str> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["email"].as_str().unwrap())
            .collect();
        assert_eq!(found, expected, "{query}");
    }
    let first = w.get(A, &owner, "/v1/customers?limit=1").await.is(200).body;
    assert_eq!(
        first["items"][0]["spent"],
        json!({ "amount": 0, "currency": "INR" })
    );
    let next = first["next"].as_str().unwrap();
    let rest = format!("/v1/customers?limit=1&after={next}");
    let second = w.get(A, &owner, &rest);
    assert_eq!(
        second.await.is(200).body["items"][0]["email"],
        "asha@example.test"
    );
    for bad in ["?limit=0", "?limit=101", "?after=x", "?page=2"] {
        w.get(A, &owner, &format!("/v1/customers{bad}"))
            .await
            .refused(422, "invalid_query");
    }
}

#[tokio::test]
async fn export_shows_everything_and_erasure_leaves_nothing() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let email = "asha@example.test";
    let asha = w.customer(email).await;
    for consent in [true, false] {
        let change = json!({ "name": "Asha Rao", "phone": null, "marketing_consent": consent });
        w.call("PUT", A, &asha, "/shop/me", change).await.is(200);
    }
    let path = format!("/shop/me/addresses/{}", Uuid::now_v7());
    w.call("PUT", A, &asha, &path, address()).await.is(200);
    // A code and its mail that still wait.
    let body = json!({ "email": email });
    w.post(A, "", "/shop/session/code", body).await.is(204);

    let all = w.get(A, &asha, "/shop/me/export").await.is(200).body;
    assert_eq!(all["profile"]["email"], email);
    assert_eq!(all["addresses"][0]["address"]["city"], "Mysuru");
    let consents = all["marketing_consent_history"].as_array().unwrap();
    assert_eq!(consents.len(), 2);
    assert!(
        consents[0]["wording"]
            .as_str()
            .unwrap()
            .contains("news and offers")
    );

    let gone = w.call("DELETE", A, &asha, "/shop/me", Value::Null).await;
    gone.is(204);
    w.get(A, &asha, "/shop/me")
        .await
        .refused(401, "unauthorized");
    let mut admin = w.admin().await;
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM identity.customer) + (SELECT count(*) FROM identity.address)
              + (SELECT count(*) FROM identity.consent) + (SELECT count(*) FROM identity.mail)
              + (SELECT count(*) FROM identity.customer_code)
              + (SELECT count(*) FROM identity.host_user)
              + (SELECT count(*) FROM identity.customer_session)",
    )
    .fetch_one(&mut admin)
    .await
    .unwrap();
    assert_eq!(left, 0);
    let found = w.get(A, &owner, "/v1/customers").await.is(200).body;
    assert_eq!(found["items"], json!([]));

    // Staff can do it for somebody who asks by telephone.
    let ben = w.customer("ben@example.test").await;
    let id = w.get(A, &ben, "/shop/me").await.is(200).body["id"].clone();
    let path = format!("/v1/customers/{}", id.as_str().unwrap());
    w.call("DELETE", A, &owner, &path, Value::Null)
        .await
        .is(204);
    w.get(A, &ben, "/shop/me")
        .await
        .refused(401, "unauthorized");
}

// --------------------------------------------------------- a host's own users

impl World {
    /// A token that the host's server gets for its user, with a key from the owner.
    async fn host_token(&self, owner: &str, subject: &str, email: &str) -> String {
        let new = key_input(&["customers:write"]);
        let made = self.post(A, owner, "/v1/api-keys", new).await.is(201);
        let key = made.body["key"].as_str().unwrap();
        let body = json!({ "subject": subject, "email": email, "name": "Asha Rao" });
        let made = self.post(A, key, "/v1/host-sessions", body).await.is(201);
        made.body["token"].as_str().unwrap().to_owned()
    }

    async fn host_sign_in(&self, host: &str, token: &str, code: Option<&str>) -> Reply {
        let body = json!({ "token": token, "code": code });
        self.post(host, "", "/shop/session/host", body).await
    }
}

#[tokio::test]
async fn the_session_shows_the_shops_own_name() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let path = "/v1/settings/shop";
    let mut settings = w.get(A, &owner, path).await.is(200).body;
    settings["name"] = json!("Teal Tools");
    // A new shop has not said yet what the law asks for, and cannot save without it.
    settings["legal"] = json!({
        "business_name": "Example Traders", "address": "1 Example Road, Mumbai 400001",
        "gstin": null, "support_email": "help@example.test",
        "support_phone": "+91 22 5550 0100",
        "grievance_officer": "Grievance Desk, grievance@example.test",
    });
    w.call("PUT", A, &owner, path, settings).await.is(200);
    let session = w.get(A, &owner, "/v1/session").await.is(200).body;
    assert_eq!(session["shop"]["name"], "Teal Tools");
}

/// The cookie that a sign-in set, among those it took away.
fn new_cookie(reply: &Reply) -> String {
    let set: Vec<&str> = reply
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap())
        .filter(|value| !value.contains("Max-Age=0"))
        .collect();
    assert_eq!(set.len(), 1, "{set:?}");
    set[0].to_owned()
}

#[tokio::test]
async fn a_hosts_user_signs_in_with_a_token_once() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let email = "asha@example.test";
    let token = w.host_token(&owner, "u-1", email).await;
    let signed_in = w.host_sign_in(A, &token, None).await.is(200);
    assert_eq!(signed_in.body["email"], email);
    let set = new_cookie(&signed_in);
    for part in [
        "__Host-lynerrum_host_customer=",
        "; HttpOnly",
        "; Secure",
        "; SameSite=None",
        "; Partitioned",
    ] {
        assert!(set.contains(part), "{part} is missing in {set}");
    }
    let cookie = set.split(';').next().unwrap();
    let me = w.get(A, cookie, "/shop/me").await.is(200).body;
    w.get(B, cookie, "/shop/me")
        .await
        .refused(401, "unauthorized");

    // The subject decides, even when the host sends another address.
    let again = w.host_token(&owner, "u-1", "new@example.test").await;
    let again = w.host_sign_in(A, &again, None).await.is(200);
    assert_eq!(again.body["id"], me["id"]);

    // Signed out, and the token cannot bring the session back.
    w.call("DELETE", A, cookie, "/shop/session", Value::Null)
        .await
        .is(204);
    w.get(A, cookie, "/shop/me")
        .await
        .refused(401, "unauthorized");
    w.host_sign_in(A, &token, None)
        .await
        .refused(401, "host_token");
}

/// T16: staff who may change customers cannot act as one of them.
#[tokio::test]
async fn staff_cannot_make_a_host_token() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let (clerk, _) = w
        .colleague(&owner, "kiran@example.test", &["customers:write"])
        .await;
    let user = json!({ "subject": "u-1", "email": "asha@example.test", "name": "Asha" });
    for staff in [&owner, &clerk] {
        w.post(A, staff, "/v1/host-sessions", user.clone())
            .await
            .refused(403, "key_required");
    }
    // A key needs the permission as before.
    let new = key_input(&["customers:read"]);
    let made = w.post(A, &owner, "/v1/api-keys", new).await.is(201);
    let key = made.body["key"].as_str().unwrap();
    w.post(A, key, "/v1/host-sessions", user)
        .await
        .refused(403, "forbidden");
}

#[tokio::test]
async fn a_host_token_used_twice_at_once_works_once() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let token = w.host_token(&owner, "u-1", "asha@example.test").await;
    let (one, two) = tokio::join!(
        w.host_sign_in(A, &token, None),
        w.host_sign_in(A, &token, None)
    );
    let mut both = [one.status.as_u16(), two.status.as_u16()];
    both.sort_unstable();
    assert_eq!(both, [200, 401]);
}

#[tokio::test]
async fn foreign_old_and_changed_host_tokens_are_refused() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let token = w.host_token(&owner, "u-1", "asha@example.test").await;
    w.host_sign_in(B, &token, None)
        .await
        .refused(401, "host_token");
    let middle = token.len() / 2;
    let other = if token.as_bytes()[middle] == b'A' {
        "B"
    } else {
        "A"
    };
    let changed = format!("{}{other}{}", &token[..middle], &token[middle + 1..]);
    for bad in [changed.as_str(), &token[1..], "", "x"] {
        w.host_sign_in(A, bad, None)
            .await
            .refused(401, "host_token");
    }
    // Made as the server makes one, but eleven minutes ago.
    let then = time::OffsetDateTime::now_utc() - time::Duration::minutes(11);
    let user = lynerrum_storefront::HostUser::new(
        "u-1".into(),
        "asha@example.test".into(),
        "Asha".into(),
        then,
    );
    let keys = w.vault.tenant(w.a.tenant());
    let old = lynerrum_storefront::seal_host_user(&keys, &user.unwrap()).unwrap();
    w.host_sign_in(A, &old, None)
        .await
        .refused(401, "host_token");
    w.host_sign_in(A, &token, None).await.is(200);
}

/// T16: a host that does not check addresses cannot give its users other people's
/// accounts.
#[tokio::test]
async fn a_host_cannot_open_an_account_by_its_address() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let email = "asha@example.test";
    let asha = w.customer(email).await;
    let id = w.get(A, &asha, "/shop/me").await.is(200).body["id"].clone();

    let token = w.host_token(&owner, "u-1", email).await;
    w.host_sign_in(A, &token, None)
        .await
        .refused(409, "code_required");
    // A wrong code counts, and leaves the token good.
    let code = w.code(email).await;
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for _ in 0..2 {
        let refused = w.host_sign_in(A, &token, Some(wrong)).await;
        refused.refused(401, "wrong_code");
    }
    let linked = w.host_sign_in(A, &token, Some(&code)).await.is(200);
    assert_eq!(linked.body["id"], id);
    // From now on the subject is enough.
    let token = w.host_token(&owner, "u-1", email).await;
    w.host_sign_in(A, &token, None).await.is(200);

    // Another user of the host needs a code too, until the shop trusts its host.
    let token = w.host_token(&owner, "u-2", email).await;
    w.host_sign_in(A, &token, None)
        .await
        .refused(409, "code_required");
    let setting = "/v1/settings/host-sign-in";
    let off = w.get(A, &owner, setting).await.is(200).body;
    assert_eq!(off, json!({ "trust_email": false }));
    w.get(A, "", setting).await.refused(401, "unauthorized");
    let (nobody, _) = w.colleague(&owner, "kiran@example.test", &[]).await;
    let on = json!({ "trust_email": true });
    let refused = w.call("PUT", A, &nobody, setting, on.clone()).await;
    refused.refused(403, "forbidden");
    w.call("PUT", A, &owner, setting, on).await.is(200);
    let trusted = w.host_sign_in(A, &token, None).await.is(200);
    assert_eq!(trusted.body["id"], id);
}

/// T16: nobody can wait in an account that they made with somebody else's address.
#[tokio::test]
async fn the_owner_of_an_address_takes_the_account_from_a_hosts_user() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let email = "asha@example.test";
    let token = w.host_token(&owner, "mallory", email).await;
    let set = new_cookie(&w.host_sign_in(A, &token, None).await.is(200));
    let mallory = set.split(';').next().unwrap();
    let path = format!("/shop/me/addresses/{}", Uuid::now_v7());
    w.call("PUT", A, mallory, &path, address()).await.is(200);

    let asha = w.customer(email).await;
    w.get(A, mallory, "/shop/me")
        .await
        .refused(401, "unauthorized");
    let left = w.get(A, &asha, "/shop/me/addresses").await.is(200).body;
    assert_eq!(left, json!([]));
    let token = w.host_token(&owner, "mallory", email).await;
    w.host_sign_in(A, &token, None)
        .await
        .refused(409, "code_required");
}

/// Whoever copies the database reads no name, address, code, key or password in it.
#[tokio::test]
async fn a_stolen_database_names_nobody_and_opens_nothing() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let person = json!({ "email": "kiran@example.test", "name": "Kiran Shah", "permissions": [] });
    let added = w.post(A, &owner, "/v1/staff", person).await.is(201).body;
    let key = w
        .post(A, &owner, "/v1/api-keys", key_input(&["stock:read"]))
        .await;
    let key = key.is(201).body["key"].as_str().unwrap().to_owned();
    let asha = w.customer("asha@example.test").await;
    let change = json!({ "name": "Asha Rao", "phone": "9800000001", "marketing_consent": true });
    w.call("PUT", A, &asha, "/shop/me", change).await.is(200);
    let path = format!("/shop/me/addresses/{}", Uuid::now_v7());
    w.call("PUT", A, &asha, &path, address()).await.is(200);
    let host = w
        .host_token(&owner, "subject-77", "chen@example.test")
        .await;
    w.host_sign_in(A, &host, None).await.is(200);
    let waiting = json!({ "email": "ben@example.test" });
    w.post(A, "", "/shop/session/code", waiting).await.is(204);

    let mut admin = w.admin().await;
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT format('%I.%I', schemaname, tablename) FROM pg_tables
         WHERE schemaname IN ('identity', 'platform', 'directory')",
    )
    .fetch_all(&mut admin)
    .await
    .unwrap();
    let mut dump = String::new();
    for table in tables {
        let sql = format!("SELECT coalesce(string_agg(x::text, ' '), '') FROM {table} AS x");
        let rows: String = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&mut admin)
            .await
            .unwrap();
        dump.push_str(&rows);
    }
    let dump = dump.to_lowercase();
    assert!(dump.contains("stock:read"), "the dump is empty");
    let token = |cookie: &str| cookie.split_once('=').unwrap().1.to_owned();
    let link = added["invite_url"].as_str().unwrap();
    let invite = link.rsplit('/').next().unwrap().to_owned();
    for secret in [
        "example.test",
        "olive",
        "kiran",
        "asha rao",
        "9800000001",
        "lake road",
        "mysuru",
        "argon2",
        "subject-77",
        &host,
        PASSWORD,
        &key,
        &invite,
        &token(&owner),
        &token(&asha),
    ] {
        let secret = secret.to_lowercase();
        let hex: String = secret.bytes().map(|b| format!("{b:02x}")).collect();
        assert!(!dump.contains(&secret), "{secret} is readable");
        assert!(!dump.contains(&hex), "{secret} is readable as bytes");
    }
}

#[tokio::test]
async fn a_repeat_gets_the_same_private_answer_and_only_its_owner() {
    let w = world().await;
    let owner = w.owner(&w.a, A).await;
    let (kiran, _) = w
        .colleague(
            &owner,
            "kiran@example.test",
            &["settings:write", "stock:read"],
        )
        .await;
    let ask = |auth: &str| {
        let mut request = request("POST", A, auth, "/v1/api-keys", &key_input(&["stock:read"]));
        let headers = request.headers_mut();
        headers.insert("idempotency-key", "attempt-0001".parse().unwrap());
        w.send(request)
    };
    let first = ask(&owner).await.is(201).body;
    assert_eq!(ask(&owner).await.is(201).body, first);
    ask(&kiran).await.refused(409, "idempotency_mismatch");
    let path = format!("/v1/api-keys/{}", first["id"].as_str().unwrap());
    w.call("DELETE", A, &owner, &path, Value::Null)
        .await
        .is(204);
    let key = first["key"].as_str().unwrap();
    w.get(A, key, "/v1/api-keys")
        .await
        .refused(401, "unauthorized");
    w.call("DELETE", A, &owner, &path, Value::Null)
        .await
        .refused(404, "not_found");
}
