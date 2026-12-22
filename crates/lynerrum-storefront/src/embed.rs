// SPDX-License-Identifier: AGPL-3.0-only
//! Tokens that let another site show parts of a shop, and that sign a host
//! application's user in.
//!
//! An embed token is public: anyone who opens the host's page can read it. So it
//! allows little, for one origin and a short time. A host session token stands for
//! a person, so its contents are sealed.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lynerrum_vault::TenantVault;
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{StorefrontError, check, invalid};

/// Products, prices and delivery promises.
pub const CATALOG: &str = "catalog";
/// A cart without a person.
pub const CART: &str = "cart";

pub const EMBED_LIFETIME: Duration = Duration::minutes(15);
pub const HOST_LIFETIME: Duration = Duration::minutes(10);

const EMBED: &str = "embed-token.v1";
const HOST: &str = "host-session.v1";
/// Longer than any token made here.
const MAX_TOKEN: usize = 2_048;

/// What an embed token allows, and where.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmbedToken {
    pub origin: String,
    pub scopes: Vec<String>,
    /// Seconds since 1970.
    pub expires: i64,
}

/// A user of a host application, as its server described them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostUser {
    /// The host's own name for this user. It never changes.
    pub subject: String,
    pub email: String,
    pub name: String,
    /// The customer they are in this shop, once that is known.
    pub customer: Option<Uuid>,
    /// Seconds since 1970.
    pub expires: i64,
}

/// Personal data stays out of logs.
impl std::fmt::Debug for HostUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostUser(..)")
    }
}

impl HostUser {
    pub fn new(
        subject: String,
        email: String,
        name: String,
        now: OffsetDateTime,
    ) -> Result<Self, StorefrontError> {
        check::text("subject", &subject, 200)?;
        check::email("email", &email)?;
        check::text("name", &name, 100)?;
        Ok(Self {
            subject,
            email: email.to_ascii_lowercase(),
            name,
            customer: None,
            expires: (now + HOST_LIFETIME).unix_timestamp(),
        })
    }
}

/// An origin exactly as a browser sends it: `https://` and a host in lower case,
/// with a port only if it is unusual. Plain HTTP is for one's own machine.
pub fn check_origin(origin: &str) -> Result<(), StorefrontError> {
    let good = || {
        let (host, secure) = match origin.strip_prefix("https://") {
            Some(host) => (host, true),
            None => (origin.strip_prefix("http://")?, false),
        };
        let (name, port) = match host.split_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (host, None),
        };
        let usual = if secure { 443 } else { 80 };
        if let Some(port) = port {
            let number: u16 = port.parse().ok()?;
            if number == usual || number.to_string() != port {
                return None;
            }
        }
        let labels = name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
        let local = matches!(name, "localhost" | "127.0.0.1");
        (labels && name.len() <= 253 && (secure || local)).then_some(())
    };
    good().ok_or_else(|| {
        invalid(format!(
            "`{}` is not an origin such as https://www.example.test",
            origin.chars().take(80).collect::<String>().escape_debug()
        ))
    })
}

/// Signs what a site may do. Only origins that the shop has listed may get one:
/// the caller checks that.
pub fn seal_embed(vault: &TenantVault, token: &EmbedToken) -> Result<String, StorefrontError> {
    let body = serde_json::to_vec(token).map_err(|_| invalid("the token cannot be written"))?;
    let mac = vault.index(EMBED, &body)?;
    Ok(format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(body),
        URL_SAFE_NO_PAD.encode(mac)
    ))
}

/// Reads a token that this shop signed and that has not ended. The caller must
/// still compare the origin with the one the browser sent, and with the shop's
/// list.
#[must_use]
pub fn open_embed(vault: &TenantVault, token: &str, now: OffsetDateTime) -> Option<EmbedToken> {
    if token.len() > MAX_TOKEN {
        return None;
    }
    let (body, mac) = token.split_once('.')?;
    let body = URL_SAFE_NO_PAD.decode(body).ok()?;
    let mac = URL_SAFE_NO_PAD.decode(mac).ok()?;
    let right = vault.index(EMBED, &body).ok()?;
    // Takes the same time wherever the first difference is.
    let differ = right.iter().zip(&mac).fold(0, |all, (a, b)| all | (a ^ b));
    if mac.len() != right.len() || differ != 0 {
        return None;
    }
    let token: EmbedToken = serde_json::from_slice(&body).ok()?;
    (token.expires > now.unix_timestamp()).then_some(token)
}

pub fn seal_host_user(vault: &TenantVault, user: &HostUser) -> Result<String, StorefrontError> {
    let body = serde_json::to_vec(user).map_err(|_| invalid("the token cannot be written"))?;
    Ok(URL_SAFE_NO_PAD.encode(vault.seal(HOST, &body)?))
}

#[must_use]
pub fn open_host_user(vault: &TenantVault, token: &str, now: OffsetDateTime) -> Option<HostUser> {
    if token.len() > MAX_TOKEN {
        return None;
    }
    let sealed = URL_SAFE_NO_PAD.decode(token).ok()?;
    let user: HostUser = serde_json::from_slice(&vault.open(HOST, &sealed).ok()?).ok()?;
    (user.expires > now.unix_timestamp()).then_some(user)
}

#[cfg(test)]
mod tests {
    use lynerrum_kernel::TenantId;
    use lynerrum_vault::Vault;

    use super::*;

    fn vaults() -> (TenantVault, TenantVault) {
        let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
        let of = |n| vault.tenant(TenantId(Uuid::from_u128(n)));
        (of(1), of(2))
    }

    fn token(now: OffsetDateTime) -> EmbedToken {
        EmbedToken {
            origin: "https://www.example.test".into(),
            scopes: vec![CATALOG.into()],
            expires: (now + EMBED_LIFETIME).unix_timestamp(),
        }
    }

    #[test]
    fn an_embed_token_is_good_for_one_tenant_and_a_short_time() {
        let (a, b) = vaults();
        let now = OffsetDateTime::now_utc();
        let text = seal_embed(&a, &token(now)).unwrap();
        assert_eq!(open_embed(&a, &text, now), Some(token(now)));
        assert_eq!(open_embed(&b, &text, now), None);
        assert_eq!(open_embed(&a, &text, now + EMBED_LIFETIME), None);
    }

    #[test]
    fn a_changed_embed_token_is_refused() {
        let (a, _) = vaults();
        let now = OffsetDateTime::now_utc();
        let text = seal_embed(&a, &token(now)).unwrap();
        let (_, mac) = text.split_once('.').unwrap();
        let mut more = token(now);
        more.scopes.push(CART.into());
        let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&more).unwrap());
        for bad in [
            format!("{body}.{mac}"),
            format!("{body}."),
            format!("{body}.{}", &mac[..20]),
            text.replace('.', ""),
            String::new(),
            ".".into(),
            "x".repeat(5_000),
        ] {
            assert_eq!(open_embed(&a, &bad, now), None, "{bad}");
        }
    }

    #[test]
    fn a_host_token_hides_the_person_and_ends() {
        let (a, b) = vaults();
        let now = OffsetDateTime::now_utc();
        let user = HostUser::new("u-1".into(), "Asha@example.test".into(), "Asha".into(), now);
        let user = user.unwrap();
        let text = seal_host_user(&a, &user).unwrap();
        let bytes = URL_SAFE_NO_PAD.decode(&text).unwrap();
        assert!(!bytes.windows(4).any(|part| part == b"asha"));
        assert_eq!(
            open_host_user(&a, &text, now).unwrap().email,
            "asha@example.test"
        );
        assert!(open_host_user(&b, &text, now).is_none());
        assert!(open_host_user(&a, &text, now + HOST_LIFETIME).is_none());
        assert_eq!(format!("{user:?}"), "HostUser(..)");
        // The two kinds of token cannot stand in for each other.
        assert!(open_embed(&a, &text, now).is_none());
    }

    #[test]
    fn origins_are_exact() {
        for good in [
            "https://example.test",
            "https://www.example.test:8443",
            "http://localhost:3000",
            "http://127.0.0.1:3000",
        ] {
            assert!(check_origin(good).is_ok(), "{good}");
        }
        for bad in [
            "*",
            "null",
            "",
            "https://",
            "https://*.example.test",
            "http://example.test",
            "https://example.test/",
            "https://example.test:443",
            "https://Example.test",
            "https://a.test; script-src *",
            "https://a.test https://b.test",
            "https://user@example.test",
            "https://a.test:99999",
            "https://a.test:",
            "https://a..test",
            "https://a.test:080",
            "javascript://x",
            "https://a.test\n",
        ] {
            assert!(check_origin(bad).is_err(), "{bad}");
        }
    }
}
