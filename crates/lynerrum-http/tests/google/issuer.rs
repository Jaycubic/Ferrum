// SPDX-License-Identifier: AGPL-3.0-only
//! A stand-in for Google, built from its public documentation:
//! <https://developers.google.com/identity/openid-connect/openid-connect>,
//! <https://developers.google.com/identity/protocols/oauth2/web-server>.
//!
//! `signer.der` was made for these tests. It guards nothing.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lynerrum_identity::google::Google;
use lynerrum_net::Client;
use ring::rsa::PublicKeyComponents;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use ring::{digest, hmac, rand};
use serde_json::{Value, json};
use url::Url;

pub const CLIENT_ID: &str = "1234-example.apps.googleusercontent.com";
pub const CLIENT_SECRET: &str = "example-client-secret";

/// How a token is made wrong.
#[derive(Clone, Copy, PartialEq)]
pub enum Forge {
    Nothing,
    /// `alg: none`, without a signature.
    Unsigned,
    /// A keyed hash whose key is the public key, which everybody knows.
    PublicKeyAsSecret,
    /// The contents were changed after signing.
    Changed,
    /// Signed with a key that is not in the list.
    UnknownKey,
    NoKeyId,
    CriticalHeader,
}

struct Grant {
    challenge: String,
    redirect_uri: String,
    claims: Value,
    forge: Forge,
}

pub struct Book {
    grants: HashMap<String, Grant>,
    /// The id under which the key is listed, and with which tokens are signed.
    pub key_id: String,
    pub down: bool,
    pub token_calls: usize,
    pub key_calls: usize,
}

#[derive(Clone)]
pub struct Issuer {
    pub book: Arc<Mutex<Book>>,
    pub google: Google,
}

type Shared = State<Arc<Mutex<Book>>>;

fn signer() -> RsaKeyPair {
    RsaKeyPair::from_pkcs8(include_bytes!("signer.der")).unwrap()
}

fn b64(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn token(grant: &Grant, key_id: &str) -> String {
    let mut header = json!({ "alg": "RS256", "typ": "JWT", "kid": key_id });
    match grant.forge {
        Forge::Unsigned => header["alg"] = json!("none"),
        Forge::PublicKeyAsSecret => header["alg"] = json!("HS256"),
        Forge::UnknownKey => header["kid"] = json!("nobody-knows"),
        Forge::NoKeyId => drop(header.as_object_mut().unwrap().remove("kid")),
        Forge::CriticalHeader => header["crit"] = json!(["b64"]),
        Forge::Nothing | Forge::Changed => {}
    }
    let mut signed = format!(
        "{}.{}",
        b64(header.to_string()),
        b64(grant.claims.to_string())
    );
    let signer = signer();
    let signature = match grant.forge {
        Forge::Unsigned => Vec::new(),
        Forge::PublicKeyAsSecret => {
            let key = hmac::Key::new(hmac::HMAC_SHA256, signer.public().as_ref());
            hmac::sign(&key, signed.as_bytes()).as_ref().to_vec()
        }
        _ => {
            let mut signature = vec![0; signer.public().modulus_len()];
            let random = rand::SystemRandom::new();
            signer
                .sign(
                    &RSA_PKCS1_SHA256,
                    &random,
                    signed.as_bytes(),
                    &mut signature,
                )
                .unwrap();
            signature
        }
    };
    if grant.forge == Forge::Changed {
        let mut claims = grant.claims.clone();
        claims["sub"] = json!("somebody-else");
        signed = format!("{}.{}", b64(header.to_string()), b64(claims.to_string()));
    }
    format!("{signed}.{}", b64(signature))
}

async fn exchange(State(book): Shared, body: String) -> (StatusCode, Json<Value>) {
    let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let mut book = book.lock().unwrap();
    book.token_calls += 1;
    if book.down {
        return (StatusCode::BAD_GATEWAY, Json(json!({})));
    }
    let refused = (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "invalid_grant" })),
    );
    // A code works once.
    let Some(grant) = book.grants.remove(&form["code"]) else {
        return refused;
    };
    let hash = digest::digest(&digest::SHA256, form["code_verifier"].as_bytes());
    let good = form["grant_type"] == "authorization_code"
        && form["client_id"] == CLIENT_ID
        && form["client_secret"] == CLIENT_SECRET
        && form["redirect_uri"] == grant.redirect_uri
        && b64(hash) == grant.challenge;
    if !good {
        return refused;
    }
    let token = token(&grant, &book.key_id);
    let body = json!({
        "access_token": "not-used", "expires_in": 3599, "token_type": "Bearer",
        "scope": "openid", "id_token": token,
    });
    (StatusCode::OK, Json(body))
}

async fn keys(State(book): Shared) -> (StatusCode, Json<Value>) {
    let mut book = book.lock().unwrap();
    book.key_calls += 1;
    if book.down {
        return (StatusCode::BAD_GATEWAY, Json(json!({})));
    }
    let signer = signer();
    let public = PublicKeyComponents::<Vec<u8>>::from(signer.public());
    let key = json!({
        "kty": "RSA", "use": "sig", "alg": "RS256", "kid": book.key_id,
        "n": b64(public.n), "e": b64(public.e),
    });
    (StatusCode::OK, Json(json!({ "keys": [key] })))
}

/// Somebody whose address Google runs itself.
pub fn person(subject: &str, email: &str) -> Value {
    json!({
        "sub": subject, "email": email, "email_verified": true, "name": "Asha Rao",
        "hd": email.rsplit('@').next().unwrap(),
    })
}

/// Somebody who made a Google account with an address of another company.
pub fn outsider(subject: &str, email: &str) -> Value {
    let mut person = person(subject, email);
    person.as_object_mut().unwrap().remove("hd");
    person
}

pub fn now() -> i64 {
    let since = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
    i64::try_from(since.as_secs()).unwrap()
}

/// A parameter of the address that the browser is sent to.
pub fn param(url: &str, name: &str) -> String {
    let url = Url::parse(url).unwrap();
    let mut pairs = url.query_pairs();
    let pair = pairs.find(|(key, _)| key == name);
    pair.expect("the parameter is missing").1.into_owned()
}

impl Issuer {
    pub async fn start() -> Self {
        let book = Arc::new(Mutex::new(Book {
            grants: HashMap::new(),
            key_id: "key-1".to_owned(),
            down: false,
            token_calls: 0,
            key_calls: 0,
        }));
        let app = Router::new()
            .route("/token", post(exchange))
            .route("/certs", get(keys))
            .with_state(book.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            book,
            google: Google::at(Client::for_tests(), &base),
        }
    }

    /// The person agrees on Google's page. Returns the body that our page then sends.
    pub fn agree(&self, url: &str, person: &Value) -> Value {
        self.agree_with(url, person, Forge::Nothing, |_| {})
    }

    pub fn agree_with(
        &self,
        url: &str,
        person: &Value,
        forge: Forge,
        change: impl FnOnce(&mut Value),
    ) -> Value {
        let mut claims = json!({
            "iss": "https://accounts.google.com", "aud": CLIENT_ID, "azp": CLIENT_ID,
            "iat": now(), "exp": now() + 3_600, "nonce": param(url, "nonce"),
        });
        let all = claims.as_object_mut().unwrap();
        all.extend(person.as_object().unwrap().clone());
        change(&mut claims);
        let mut book = self.book.lock().unwrap();
        let code = format!("4/code-{}", uuid::Uuid::now_v7());
        let grant = Grant {
            challenge: param(url, "code_challenge"),
            redirect_uri: param(url, "redirect_uri"),
            claims,
            forge,
        };
        book.grants.insert(code.clone(), grant);
        json!({ "code": code, "state": param(url, "state") })
    }
}
