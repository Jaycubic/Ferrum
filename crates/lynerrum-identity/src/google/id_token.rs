// SPDX-License-Identifier: AGPL-3.0-only
//! Google's ID token: a signed statement about who signed in.
//!
//! Only RS256 is read. The token names the algorithm itself, so taking its word would
//! let a forger choose `none`, or a keyed hash made with the public key.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Google writes its name in both ways.
const ISSUERS: [&str; 2] = ["https://accounts.google.com", "accounts.google.com"];
/// Clocks differ a little.
const LEEWAY: i64 = 60;
const MAX_TOKEN: usize = 8 * 1024;
const MAX_KEYS: usize = 20;

/// A key that Google signs with.
#[derive(Clone, Debug)]
pub(super) struct Key {
    pub id: String,
    n: Vec<u8>,
    e: Vec<u8>,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    kid: Option<String>,
    alg: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    n: Option<String>,
    e: Option<String>,
}

/// The keys in Google's list that can sign an ID token. `None` if it is no such list.
pub(super) fn keys(json: &[u8]) -> Option<Vec<Key>> {
    let list: Jwks = serde_json::from_slice(json).ok()?;
    let part = |text: Option<String>| {
        let bytes = URL_SAFE_NO_PAD.decode(text?).ok()?;
        let zeros = bytes.iter().take_while(|byte| **byte == 0).count();
        Some(bytes.get(zeros..)?.to_vec())
    };
    let keys: Vec<Key> = list
        .keys
        .into_iter()
        .filter(|key| {
            key.kty == "RSA"
                && key.alg.as_deref().is_none_or(|alg| alg == "RS256")
                && key.usage.as_deref().is_none_or(|usage| usage == "sig")
        })
        .filter_map(|key| {
            Some(Key {
                id: key.kid?,
                n: part(key.n)?,
                e: part(key.e)?,
            })
        })
        .take(MAX_KEYS)
        .collect();
    (!keys.is_empty()).then_some(keys)
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: String,
    /// Names extensions that a reader must understand. There are none here.
    crit: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Payload {
    iss: String,
    aud: String,
    azp: Option<String>,
    sub: String,
    exp: i64,
    iat: i64,
    nonce: Option<String>,
    email: Option<String>,
    #[serde(default)]
    email_verified: bool,
    hd: Option<String>,
    name: Option<String>,
}

/// What Google says about somebody. It has no `Debug`, because it names a person.
#[derive(Serialize, Deserialize)]
pub struct Claim {
    pub(super) subject: String,
    pub(super) email: String,
    pub(super) name: String,
    /// Google runs the mailbox itself, so it knows whose it is *now*. For any other
    /// address it only knows whose it was when the Google account was made.
    pub(super) authoritative: bool,
}

fn json<T: DeserializeOwned>(part: &str) -> Option<T> {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).ok()?).ok()
}

/// An ID token that has been taken apart and not yet believed.
pub(super) struct Unchecked<'a> {
    signed: &'a str,
    payload: &'a str,
    signature: Vec<u8>,
    pub key_id: String,
}

/// Takes a token apart. `None` for anything but one signed with RS256.
pub(super) fn open(token: &str) -> Option<Unchecked<'_>> {
    if token.len() > MAX_TOKEN {
        return None;
    }
    let (signed, signature) = token.rsplit_once('.')?;
    let (header, payload) = signed.split_once('.')?;
    let header: Header = json(header)?;
    if header.alg != "RS256" || header.crit.is_some() {
        return None;
    }
    Some(Unchecked {
        signed,
        payload,
        signature: URL_SAFE_NO_PAD.decode(signature).ok()?,
        key_id: header.kid,
    })
}

/// What the token must have been made for.
pub(super) struct Expected<'a> {
    pub client_id: &'a str,
    pub nonce: &'a str,
    pub now: i64,
}

impl Unchecked<'_> {
    /// Checks everything. The error is a fixed word for the log.
    pub fn check(&self, key: &Key, expected: &Expected<'_>) -> Result<Claim, &'static str> {
        let public = RsaPublicKeyComponents {
            n: &key.n,
            e: &key.e,
        };
        public
            .verify(
                &RSA_PKCS1_2048_8192_SHA256,
                self.signed.as_bytes(),
                &self.signature,
            )
            .map_err(|_| "signature")?;
        let said: Payload = json(self.payload).ok_or("payload")?;
        if !ISSUERS.contains(&said.iss.as_str()) {
            return Err("issuer");
        }
        if said.aud != expected.client_id
            || said.azp.is_some_and(|party| party != expected.client_id)
        {
            return Err("audience");
        }
        if said.exp.saturating_add(LEEWAY) <= expected.now {
            return Err("expired");
        }
        if said.iat.saturating_sub(LEEWAY) > expected.now {
            return Err("from the future");
        }
        if said.nonce.as_deref() != Some(expected.nonce) {
            return Err("nonce");
        }
        if said.sub.is_empty() || said.sub.len() > 255 || !said.sub.is_ascii() {
            return Err("subject");
        }
        let email = said.email.filter(|_| said.email_verified);
        let email = email.ok_or("unverified address")?.to_ascii_lowercase();
        let own = email.ends_with("@gmail.com") || said.hd.is_some_and(|domain| !domain.is_empty());
        Ok(Claim {
            subject: said.sub,
            authoritative: own,
            name: said.name.unwrap_or_default(),
            email,
        })
    }
}
