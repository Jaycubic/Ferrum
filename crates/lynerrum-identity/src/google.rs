// SPDX-License-Identifier: AGPL-3.0-only
//! Signing in with Google, for customers and for staff.
//!
//! The authorization code flow with PKCE. Each shop has its own client at Google.
//!
//! ```text
//! begin     a row, a cookie for this browser, and the address at Google
//! receive   Google's code came back: takes the row, once
//! claim     outside any transaction: the code for a signed statement, checked
//! shopper   or `staff`: the statement for a session
//! ```
//!
//! A second code may be needed, from a mail or an authenticator. Google's own code works
//! once, so the statement then waits in the row, sealed, and `receive` returns it when
//! the same code comes again from the same browser.
//!
//! **Whose account it is.** Google's id for a person, the subject, never changes hands.
//! An email address can. So a linked subject decides, whatever address comes with it.
//! For a subject that is new here the address decides, and Google knows whose it is
//! today only if it runs the mailbox: gmail.com, or a domain of Google Workspace. For
//! every other address a customer must also show a code mailed to it, and staff must
//! sign in with their password instead.

mod client;
mod id_token;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lynerrum_db::TenantTx;
use lynerrum_vault::{TenantVault, Vault, VaultError};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

pub use client::Google;
pub use id_token::Claim;

use crate::{CustomerId, Email, IdentityError, StaffId, Token, customer, open_text, staff};

const SECRET: &str = "identity.google.secret";
const STATE: &str = "identity.google.state";
const BROWSER: &str = "identity.google.browser";
const DETAILS: &str = "identity.google.details";
const CODE: &str = "identity.google.code";
const CLAIM: &str = "identity.google.claim";
const SUBJECT: &str = "identity.google.subject";
/// How long somebody may take at Google.
pub const FLOW_SECONDS: i32 = 600;
/// Second codes that may be tried with one of Google's.
const MAX_ATTEMPTS: i32 = 6;
const MAX_CODE: usize = 2_048;
const MAX_PATH: usize = 500;

#[derive(Debug, thiserror::Error)]
pub enum GoogleError {
    /// The shop does not offer it.
    #[error("sign-in with Google is off")]
    Off,
    /// The word is for the log. Whoever asked learns only that they must begin again.
    #[error("refused: {0}")]
    Refused(&'static str),
    #[error("Google does not answer: {0}")]
    Unavailable(&'static str),
    #[error(transparent)]
    Identity(#[from] IdentityError),
}

impl From<sqlx::Error> for GoogleError {
    fn from(error: sqlx::Error) -> Self {
        Self::Identity(error.into())
    }
}

impl From<VaultError> for GoogleError {
    fn from(error: VaultError) -> Self {
        Self::Identity(error.into())
    }
}

/// Who signs in. What began for one cannot end as the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience {
    Shopper,
    Staff,
}

impl Audience {
    fn as_str(self) -> &'static str {
        match self {
            Self::Shopper => "shopper",
            Self::Staff => "staff",
        }
    }
}

// -------------------------------------------------------------------- settings

/// A shop's client at Google. The secret is never part of it.
pub struct Setting {
    pub enabled: bool,
    pub client_id: String,
    pub shop_redirect_uri: Option<String>,
}

pub struct NewSetting {
    pub enabled: bool,
    pub client_id: String,
    /// `None` keeps the one that is stored.
    pub client_secret: Option<String>,
    pub shop_redirect_uri: Option<String>,
}

impl NewSetting {
    fn check(&self) -> Result<(), IdentityError> {
        let id = self
            .client_id
            .strip_suffix(".apps.googleusercontent.com")
            .is_some_and(|start| {
                !start.is_empty()
                    && start
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            });
        if !id || self.client_id.len() > 200 {
            return Err(IdentityError::Invalid(
                "`client_id` must end with .apps.googleusercontent.com",
            ));
        }
        if let Some(secret) = &self.client_secret
            && !((8..=256).contains(&secret.len()) && secret.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(IdentityError::Invalid(
                "`client_secret` must have 8 to 256 visible ASCII characters",
            ));
        }
        if let Some(address) = &self.shop_redirect_uri {
            // Google compares letter by letter, so only the exact form is taken.
            let good = address.len() <= MAX_PATH
                && Url::parse(address).is_ok_and(|url| {
                    url.scheme() == "https"
                        && url.as_str() == address
                        && url.domain().is_some_and(|host| host.contains('.'))
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.query().is_none()
                        && url.fragment().is_none()
                });
            if !good {
                return Err(IdentityError::Invalid(
                    "`shop_redirect_uri` must be a full https:// address in lower case, without ? or #",
                ));
            }
        }
        Ok(())
    }
}

pub async fn setting(tx: &mut TenantTx) -> Result<Option<Setting>, IdentityError> {
    let row: Option<(bool, String, Option<String>)> = sqlx::query_as(
        "SELECT enabled, client_id, shop_redirect_uri FROM identity.google_setting
         WHERE tenant_id = $1",
    )
    .bind(tx.tenant().0)
    .fetch_optional(tx.conn())
    .await?;
    Ok(row.map(|(enabled, client_id, shop_redirect_uri)| Setting {
        enabled,
        client_id,
        shop_redirect_uri,
    }))
}

/// Whether the shop offers it.
pub async fn enabled(tx: &mut TenantTx) -> Result<bool, IdentityError> {
    Ok(setting(tx).await?.is_some_and(|setting| setting.enabled))
}

/// Saves the shop's client. The caller writes the journal.
pub async fn save(
    tx: &mut TenantTx,
    vault: &Vault,
    new: &NewSetting,
) -> Result<Setting, IdentityError> {
    new.check()?;
    let tenant = tx.tenant();
    if let Some(secret) = &new.client_secret {
        sqlx::query(
            "INSERT INTO identity.google_setting
                 (tenant_id, enabled, client_id, sealed_client_secret, shop_redirect_uri)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (tenant_id) DO UPDATE
             SET enabled = $2, client_id = $3, sealed_client_secret = $4, shop_redirect_uri = $5,
                 updated_at = now()",
        )
        .bind(tenant.0)
        .bind(new.enabled)
        .bind(&new.client_id)
        .bind(vault.tenant(tenant).seal(SECRET, secret.as_bytes())?)
        .bind(&new.shop_redirect_uri)
        .execute(tx.conn())
        .await?;
    } else {
        // A secret belongs to one client, so another client needs another secret.
        let kept = sqlx::query(
            "UPDATE identity.google_setting
             SET enabled = $2, shop_redirect_uri = $4, updated_at = now()
             WHERE tenant_id = $1 AND client_id = $3",
        )
        .bind(tenant.0)
        .bind(new.enabled)
        .bind(&new.client_id)
        .bind(&new.shop_redirect_uri)
        .execute(tx.conn())
        .await?;
        if kept.rows_affected() == 0 {
            return Err(IdentityError::Invalid(
                "a new `client_id` needs its `client_secret`",
            ));
        }
    }
    setting(tx).await?.ok_or(IdentityError::Unknown)
}

// ------------------------------------------------------------------- the flow

#[derive(Serialize, Deserialize)]
struct Details {
    nonce: String,
    verifier: String,
    redirect_uri: String,
    return_to: String,
}

/// What the browser needs: where to go, and what to come back with.
pub struct Begun {
    pub url: String,
    /// For an `HttpOnly` cookie. Google never sees it.
    pub browser: Token,
}

/// Whether this is a path on the same website, and not a way to another one.
#[must_use]
pub fn is_local_path(path: &str) -> bool {
    let end = path.find(['?', '#']).unwrap_or(path.len());
    path.len() <= MAX_PATH
        && path.starts_with('/')
        && !path[..end].contains("//")
        && path.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
}

/// Starts a sign-in. `redirect_uri` must come from the shop's settings or its known
/// addresses, never from what a visitor sent.
pub async fn begin(
    tx: &mut TenantTx,
    vault: &Vault,
    audience: Audience,
    redirect_uri: String,
    return_to: &str,
) -> Result<Begun, GoogleError> {
    if !is_local_path(return_to) {
        return Err(IdentityError::Invalid("`return_to` must be a path on this website").into());
    }
    let setting = setting(tx).await?.filter(|setting| setting.enabled);
    let setting = setting.ok_or(GoogleError::Off)?;
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let (state, browser) = (Token::generate()?, Token::generate()?);
    let details = Details {
        nonce: Token::generate()?.as_str().to_owned(),
        verifier: Token::generate()?.as_str().to_owned(),
        redirect_uri,
        return_to: return_to.to_owned(),
    };
    let challenge = URL_SAFE_NO_PAD.encode(digest(&SHA256, details.verifier.as_bytes()));
    let url = client::authorize_url(
        &setting.client_id,
        &details.redirect_uri,
        state.as_str(),
        &details.nonce,
        &challenge,
    );
    sqlx::query(
        "INSERT INTO identity.google_flow
             (tenant_id, state_hash, browser_hash, audience, sealed_details, expires_at)
         VALUES ($1, $2, $3, $4, $5, now() + make_interval(secs => $6))",
    )
    .bind(tenant.0)
    .bind(state.hash(&keys, STATE)?)
    .bind(browser.hash(&keys, BROWSER)?)
    .bind(audience.as_str())
    .bind(seal(&keys, DETAILS, &details)?)
    .bind(f64::from(FLOW_SECONDS))
    .execute(tx.conn())
    .await?;
    Ok(Begun { url, browser })
}

fn seal(keys: &TenantVault, purpose: &str, value: &impl Serialize) -> Result<Vec<u8>, VaultError> {
    let plain = serde_json::to_vec(value).map_err(|_| VaultError::Crypto)?;
    keys.seal(purpose, &plain)
}

fn unseal<T: for<'de> Deserialize<'de>>(
    keys: &TenantVault,
    purpose: &str,
    sealed: &[u8],
) -> Result<T, VaultError> {
    serde_json::from_slice(&keys.open(purpose, sealed)?).map_err(|_| VaultError::CannotOpen)
}

/// A sign-in whose code has arrived.
pub struct Flow {
    state_hash: Vec<u8>,
    pub return_to: String,
}

/// What Google wants to see for its code. It has no `Debug`, because it holds secrets.
pub struct Exchange {
    client_id: String,
    client_secret: String,
    redirect_uri: String,
    verifier: String,
    nonce: String,
}

pub enum Received {
    /// Ask Google who it is, after committing.
    Ask(Exchange),
    /// Google has already said it, and the second code was awaited.
    Known(Claim),
}

/// Takes the row of a sign-in for the code that came with it. Commit, also after an
/// error: from now on no other code is taken, and the attempt is counted.
pub async fn receive(
    tx: &mut TenantTx,
    vault: &Vault,
    audience: Audience,
    browser: Option<&Token>,
    state: &str,
    code: &str,
) -> Result<(Flow, Received), GoogleError> {
    const GONE: GoogleError = GoogleError::Refused("no such sign-in");
    let (Some(browser), Some(state)) = (browser, Token::parse(state)) else {
        return Err(GONE);
    };
    if code.is_empty() || code.len() > MAX_CODE || !code.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(GoogleError::Refused("form of the code"));
    }
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let row: Option<(bool, String, Vec<u8>)> = sqlx::query_as(
        "SELECT enabled, client_id, sealed_client_secret FROM identity.google_setting
         WHERE tenant_id = $1",
    )
    .bind(tenant.0)
    .fetch_optional(tx.conn())
    .await?;
    let (_, client_id, client_secret) = row.filter(|row| row.0).ok_or(GoogleError::Off)?;
    let state_hash = state.hash(&keys, STATE)?;
    // One statement, so that the same code at the same moment is taken once.
    let row: Option<(Vec<u8>, Option<Vec<u8>>)> = sqlx::query_as(
        "UPDATE identity.google_flow SET code_hash = $5, attempts = attempts + 1
         WHERE tenant_id = $1 AND state_hash = $2 AND browser_hash = $3 AND audience = $4
           AND expires_at > now() AND attempts < $6
           AND (code_hash IS NULL OR (code_hash = $5 AND sealed_claim IS NOT NULL))
         RETURNING sealed_details, sealed_claim",
    )
    .bind(tenant.0)
    .bind(&state_hash)
    .bind(browser.hash(&keys, BROWSER)?)
    .bind(audience.as_str())
    .bind(keys.index(CODE, code.as_bytes())?.to_vec())
    .bind(MAX_ATTEMPTS)
    .fetch_optional(tx.conn())
    .await?;
    let (details, claim) = row.ok_or(GONE)?;
    let details: Details = unseal(&keys, DETAILS, &details)?;
    let received = match claim {
        Some(claim) => Received::Known(unseal(&keys, CLAIM, &claim)?),
        None => Received::Ask(Exchange {
            client_id,
            client_secret: open_text(&keys, SECRET, &client_secret)?,
            redirect_uri: details.redirect_uri,
            verifier: details.verifier,
            nonce: details.nonce,
        }),
    };
    let flow = Flow {
        state_hash,
        return_to: details.return_to,
    };
    Ok((flow, received))
}

/// Keeps what Google said until the second code comes. Commit.
pub async fn wait(
    tx: &mut TenantTx,
    vault: &Vault,
    flow: &Flow,
    claim: &Claim,
) -> Result<(), GoogleError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    sqlx::query(
        "UPDATE identity.google_flow SET sealed_claim = $3, email_index = $4
         WHERE tenant_id = $1 AND state_hash = $2",
    )
    .bind(tenant.0)
    .bind(&flow.state_hash)
    .bind(seal(&keys, CLAIM, claim)?)
    .bind(claim.address()?.index(&keys)?)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Uses the sign-in up. Of two that come together, one finds nothing.
async fn finish(tx: &mut TenantTx, flow: &Flow) -> Result<(), GoogleError> {
    let used = sqlx::query(
        "DELETE FROM identity.google_flow
         WHERE tenant_id = $1 AND state_hash = $2 AND expires_at > now()",
    )
    .bind(tx.tenant().0)
    .bind(&flow.state_hash)
    .execute(tx.conn())
    .await?;
    if used.rows_affected() == 1 {
        Ok(())
    } else {
        Err(GoogleError::Refused("used twice"))
    }
}

impl Claim {
    /// The address that Google has verified.
    pub fn address(&self) -> Result<Email, GoogleError> {
        Email::parse(&self.email).map_err(|_| GoogleError::Refused("form of the address"))
    }

    fn index(&self, keys: &TenantVault) -> Result<Vec<u8>, VaultError> {
        Ok(keys.index(SUBJECT, self.subject.as_bytes())?.to_vec())
    }
}

// ------------------------------------------------------------------- customers

pub enum Shopper {
    Done(CustomerId, Token),
    /// Google cannot know whose address it is today. Mail a code to it, [`wait`], commit.
    CodeRequired,
    /// Commit, or the attempt is not counted.
    WrongCode,
}

/// Signs a customer in, and makes the account the first time. Roll back after an error.
pub async fn shopper(
    tx: &mut TenantTx,
    vault: &Vault,
    flow: &Flow,
    claim: &Claim,
    email_code: Option<&str>,
    old: Option<&Token>,
) -> Result<Shopper, GoogleError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let subject = claim.index(&keys)?;
    let known: Option<Uuid> = sqlx::query_scalar(
        "SELECT customer_id FROM identity.google_customer
         WHERE tenant_id = $1 AND subject_index = $2",
    )
    .bind(tenant.0)
    .bind(&subject)
    .fetch_optional(tx.conn())
    .await?;
    let id = match known {
        Some(id) => CustomerId(id),
        None => {
            let email = claim.address()?;
            if !claim.authoritative {
                let Some(code) = email_code else {
                    return Ok(Shopper::CodeRequired);
                };
                if !customer::redeem(tx, &keys, &email, code).await? {
                    return Ok(Shopper::WrongCode);
                }
            }
            let name = crate::name(&claim.name).unwrap_or_default();
            let id = customer::find_or_create(tx, vault, &email, &name).await?;
            link(tx, &subject, id).await?;
            id
        }
    };
    finish(tx, flow).await?;
    if let Some(old) = old {
        customer::close_session(tx, vault, old).await?;
    }
    let token = customer::open_session(tx, vault, id).await?;
    Ok(Shopper::Done(id, token))
}

/// Links a Google account whose address was just proven. An address belongs to one Google
/// account at a time, so another one that was linked has lost it, and loses the account.
async fn link(tx: &mut TenantTx, subject: &[u8], id: CustomerId) -> Result<(), GoogleError> {
    let tenant = tx.tenant().0;
    let before = sqlx::query(
        "DELETE FROM identity.google_customer
         WHERE tenant_id = $1 AND customer_id = $2 AND subject_index <> $3",
    )
    .bind(tenant)
    .bind(id.0)
    .bind(subject)
    .execute(tx.conn())
    .await?;
    if before.rows_affected() > 0 {
        sqlx::query(
            "DELETE FROM identity.customer_session WHERE tenant_id = $1 AND customer_id = $2",
        )
        .bind(tenant)
        .bind(id.0)
        .execute(tx.conn())
        .await?;
    }
    // The same person in two windows makes the same link twice.
    sqlx::query(
        "INSERT INTO identity.google_customer (tenant_id, subject_index, customer_id)
         VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(subject)
    .bind(id.0)
    .execute(tx.conn())
    .await?;
    Ok(())
}

// ----------------------------------------------------------------------- staff

/// Signs a member of staff in. It never makes one. The person must be active and have
/// chosen a password, and an authenticator is asked for as after a password:
/// [`IdentityError::CodeRequired`] and [`IdentityError::WrongCode`] come only when Google's
/// part is right, and then [`wait`] and commit. Everybody else gets
/// [`IdentityError::WrongSignIn`].
///
/// The session is not fresh: whoever refunds or exports must still show the password.
pub async fn staff(
    tx: &mut TenantTx,
    vault: &Vault,
    flow: &Flow,
    claim: &Claim,
    code: Option<&str>,
    old: Option<&Token>,
) -> Result<Token, GoogleError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let subject = claim.index(&keys)?;
    let linked: Option<Uuid> = sqlx::query_scalar(
        "SELECT staff_id FROM identity.google_staff
         WHERE tenant_id = $1 AND subject_index = $2",
    )
    .bind(tenant.0)
    .bind(&subject)
    .fetch_optional(tx.conn())
    .await?;
    let id = match linked {
        Some(id) => id,
        // Somebody who already has a Google account here keeps that one: an address that
        // went to a new colleague must not open the old one's account.
        None if claim.authoritative => sqlx::query_scalar(
            "SELECT s.staff_id FROM identity.staff AS s
             WHERE s.tenant_id = $1 AND s.email_index = $2 AND NOT EXISTS (
                 SELECT FROM identity.google_staff AS g
                 WHERE g.tenant_id = $1 AND g.staff_id = s.staff_id)",
        )
        .bind(tenant.0)
        .bind(claim.address()?.index(&keys)?)
        .fetch_optional(tx.conn())
        .await?
        .ok_or(IdentityError::WrongSignIn)?,
        None => return Err(IdentityError::WrongSignIn.into()),
    };
    let token = staff::open_google_session(tx, vault, StaffId(id), code, old).await?;
    sqlx::query(
        "INSERT INTO identity.google_staff (tenant_id, subject_index, staff_id)
         VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(tenant.0)
    .bind(&subject)
    .bind(id)
    .execute(tx.conn())
    .await?;
    finish(tx, flow).await?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_of_this_website_are_returned_to() {
        for good in ["/", "/account", "/p/x?next=https://a.test//b", "/a#//b"] {
            assert!(is_local_path(good), "{good}");
        }
        for bad in [
            "",
            "account",
            "//evil.test",
            "/\\evil.test",
            "https://evil.test/",
            "/.//evil.test",
            "/a\nb",
            "/a b",
            "/\u{e9}",
            "javascript:alert(1)",
        ] {
            assert!(!is_local_path(bad), "{bad}");
        }
        assert!(!is_local_path(&format!("/{}", "a".repeat(MAX_PATH))));
    }

    #[test]
    fn a_client_must_look_like_one() {
        let new = |id: &str, secret: &str, address: Option<&str>| NewSetting {
            enabled: true,
            client_id: id.to_owned(),
            client_secret: Some(secret.to_owned()),
            shop_redirect_uri: address.map(str::to_owned),
        };
        const ID: &str = "1-a.apps.googleusercontent.com";
        const ADDRESS: &str = "https://www.example.test/shop/google";
        assert!(new(ID, "12345678", None).check().is_ok());
        assert!(new(ID, "12345678", Some(ADDRESS)).check().is_ok());
        for id in [
            "",
            "1",
            ".apps.googleusercontent.com",
            "a b.apps.googleusercontent.com",
        ] {
            assert!(new(id, "12345678", None).check().is_err(), "{id}");
        }
        assert!(new(ID, "short", None).check().is_err());
        for address in [
            "http://www.example.test/a",
            "https://www.example.test",
            "https://WWW.example.test/a",
            "https://u:p@www.example.test/a",
            "https://www.example.test/a?b=c",
            "https://www.example.test/a#b",
            "https://localhost/a",
            "https://10.0.0.1/a",
            "/a",
        ] {
            assert!(
                new(ID, "12345678", Some(address)).check().is_err(),
                "{address}"
            );
        }
    }
}
