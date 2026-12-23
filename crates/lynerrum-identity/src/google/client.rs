// SPDX-License-Identifier: AGPL-3.0-only
//! The calls to Google. Never make them inside a transaction.
//!
//! <https://developers.google.com/identity/openid-connect/openid-connect>

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lynerrum_net::{Call, Client, Method};
use serde::Deserialize;
use time::OffsetDateTime;
use tokio::sync::Mutex;
use url::{Url, form_urlencoded};

use super::id_token::{self, Expected, Key};
use super::{Claim, Exchange, GoogleError};

const AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const KEYS: &str = "https://www.googleapis.com/oauth2/v3/certs";
const MAX_ANSWER: usize = 64 * 1024;
/// Google announces new keys well before it uses them.
const KEYS_ARE_NEW: Duration = Duration::from_secs(3_600);
/// While the list cannot be fetched, the last one still counts for this long.
const KEYS_ARE_USABLE: Duration = Duration::from_secs(24 * 3_600);
/// However many tokens name an unknown key, Google is asked this often at most.
const ASK_AGAIN: Duration = Duration::from_secs(60);

/// The way to Google. Cloning it is cheap, and clones share the keys.
#[derive(Clone)]
pub struct Google {
    client: Client,
    token: String,
    keys: String,
    cache: Arc<Mutex<Cache>>,
}

#[derive(Default)]
struct Cache {
    keys: Vec<Key>,
    fetched: Option<Instant>,
    asked: Option<Instant>,
}

impl fmt::Debug for Google {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Google(..)")
    }
}

impl Default for Google {
    fn default() -> Self {
        Self::new(Client::default())
    }
}

impl Google {
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client,
            token: TOKEN.to_owned(),
            keys: KEYS.to_owned(),
            cache: Arc::default(),
        }
    }

    /// Asks a stand-in at `base` for tokens and keys. For tests only.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn at(client: Client, base: &str) -> Self {
        Self {
            token: format!("{base}/token"),
            keys: format!("{base}/certs"),
            ..Self::new(client)
        }
    }

    /// Changes Google's code for its statement about who signed in, and checks that.
    pub async fn claim(&self, exchange: &Exchange, code: &str) -> Result<Claim, GoogleError> {
        #[derive(Deserialize)]
        struct Tokens {
            id_token: String,
        }

        let form = form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", code)
            .append_pair("client_id", &exchange.client_id)
            .append_pair("client_secret", &exchange.client_secret)
            .append_pair("redirect_uri", &exchange.redirect_uri)
            .append_pair("code_verifier", &exchange.verifier)
            .finish();
        let answer = self
            .ask(Method::Post, &self.token, form.into_bytes())
            .await?;
        let tokens: Tokens = serde_json::from_slice(&answer).map_err(|_| no("token answer"))?;
        let token = id_token::open(&tokens.id_token).ok_or(no("token form"))?;
        let key = self.key(&token.key_id).await?;
        let expected = Expected {
            client_id: &exchange.client_id,
            nonce: &exchange.nonce,
            now: OffsetDateTime::now_utc().unix_timestamp(),
        };
        token.check(&key, &expected).map_err(no)
    }

    /// The body of a good answer.
    async fn ask(&self, method: Method, url: &str, body: Vec<u8>) -> Result<Vec<u8>, GoogleError> {
        let silent = |error: lynerrum_net::NetError| GoogleError::Unavailable(error.code());
        let url: Url = self.client.check_url(url).map_err(silent)?;
        let headers = match method {
            Method::Get => Vec::new(),
            Method::Post => vec![(
                "content-type",
                "application/x-www-form-urlencoded".to_owned(),
            )],
        };
        let call = Call {
            method,
            url: &url,
            headers,
            body,
            max_answer: MAX_ANSWER,
        };
        let answer = self.client.send(call).await.map_err(silent)?;
        match answer.status {
            200 => Ok(answer.body),
            // A code that is wrong, old or used, or a wrong client secret.
            400..=499 => Err(no("Google refused")),
            _ => Err(GoogleError::Unavailable("status")),
        }
    }

    /// The key with this id. Whoever comes while the list is fetched waits for it.
    async fn key(&self, id: &str) -> Result<Key, GoogleError> {
        let within = |at: Option<Instant>, time| at.is_some_and(|at| at.elapsed() < time);
        let mut cache = self.cache.lock().await;
        let find = |cache: &Cache| cache.keys.iter().find(|key| key.id == id).cloned();
        let known = find(&cache);
        if let Some(key) = &known
            && within(cache.fetched, KEYS_ARE_NEW)
        {
            return Ok(key.clone());
        }
        let known = known.filter(|_| within(cache.fetched, KEYS_ARE_USABLE));
        if within(cache.asked, ASK_AGAIN) {
            return known.ok_or(no("unknown key"));
        }
        cache.asked = Some(Instant::now());
        let fetched = self.ask(Method::Get, &self.keys, Vec::new()).await;
        match fetched.map(|body| id_token::keys(&body)) {
            Ok(Some(keys)) => {
                cache.keys = keys;
                cache.fetched = Some(Instant::now());
                find(&cache).ok_or(no("unknown key"))
            }
            failed => {
                // Nobody signed in with an unknown key, so the next one may ask at once.
                cache.asked = None;
                match (known, failed) {
                    (Some(key), _) => Ok(key),
                    (None, Err(error)) => Err(error),
                    (None, Ok(_)) => Err(GoogleError::Unavailable("key list")),
                }
            }
        }
    }
}

fn no(reason: &'static str) -> GoogleError {
    GoogleError::Refused(reason)
}

/// The page at Google where somebody chooses an account.
pub(super) fn authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    challenge: &str,
) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", "openid email profile")
        .append_pair("state", state)
        .append_pair("nonce", nonce)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("prompt", "select_account")
        .finish();
    format!("{AUTHORIZE}?{query}")
}
