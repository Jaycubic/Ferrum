// SPDX-License-Identifier: AGPL-3.0-only
//! The people who run the installation. They are not staff of any shop: they have
//! their own table, their own cookie and their own role in the database, and only
//! somebody with a shell on the server can make one.
//!
//! An authenticator is not a choice here. An account without one cannot sign in.

use lynerrum_db::PlatformTx;
use lynerrum_identity::staff::{HashedPassword, NewTotp};
use lynerrum_identity::{Email, IdentityError, Token, password_matches, totp};
use lynerrum_vault::{TenantVault, Vault, VaultError};
use serde::Serialize;
use serde_json::json;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{TenancyError, trail};

const EMAIL: &str = "tenancy.operator.email";
const PASSWORD: &str = "tenancy.operator.password";
const TOTP: &str = "tenancy.operator.totp";
const INVITE: &str = "tenancy.operator.invite";
const SESSION: &str = "tenancy.operator.session";

pub const INVITE_HOURS: i32 = 24;
/// However busy the operator is.
pub const SESSION_HOURS: i32 = 4;
/// Without any request.
pub const IDLE_MINUTES: i32 = 30;
/// How long the sign-in is recent enough for what cannot be undone easily.
pub const FRESH_MINUTES: i32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, ToSchema)]
#[serde(transparent)]
pub struct OperatorId(pub Uuid);

fn open_text(vault: &TenantVault, purpose: &str, sealed: &[u8]) -> Result<String, TenancyError> {
    String::from_utf8(vault.open(purpose, sealed)?).map_err(|_| VaultError::CannotOpen.into())
}

/// Makes an operator and returns the token of the invitation. If the invitation was
/// not accepted yet, a new one replaces it. For the command line only: it runs as the
/// owner of the database.
pub async fn create(
    tx: &mut PlatformTx,
    vault: &Vault,
    email: &Email,
) -> Result<Token, TenancyError> {
    let keys = vault.platform();
    let row: Option<(Uuid, bool)> = sqlx::query_as(
        "INSERT INTO tenancy.operator (operator_id, email_index, sealed_email)
         VALUES ($1, $2, $3)
         ON CONFLICT (email_index) DO UPDATE SET email_index = EXCLUDED.email_index
         RETURNING operator_id, sealed_password IS NOT NULL",
    )
    .bind(Uuid::now_v7())
    .bind(email.index(&keys)?)
    .bind(keys.seal(EMAIL, email.as_str().as_bytes())?)
    .fetch_optional(tx.conn())
    .await?;
    let (id, accepted) = row.ok_or(TenancyError::Unknown)?;
    if accepted {
        return Err(TenancyError::OperatorExists);
    }
    invite(tx, &keys, id, "operator.created").await
}

/// For an operator who lost the password or the authenticator: takes both away, ends
/// every session, and returns the token of a new invitation. For the command line only.
pub async fn reset(
    tx: &mut PlatformTx,
    vault: &Vault,
    email: &Email,
) -> Result<Token, TenancyError> {
    let keys = vault.platform();
    let id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE tenancy.operator SET sealed_password = NULL, sealed_totp = NULL, active = true
         WHERE email_index = $1 RETURNING operator_id",
    )
    .bind(email.index(&keys)?)
    .fetch_optional(tx.conn())
    .await?;
    let id = id.ok_or(TenancyError::Unknown)?;
    end_all(tx, id).await?;
    invite(tx, &keys, id, "operator.reset").await
}

/// Locks an operator out. The row stays, because the trail refers to it.
pub async fn remove(tx: &mut PlatformTx, vault: &Vault, email: &Email) -> Result<(), TenancyError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE tenancy.operator SET active = false, sealed_password = NULL, sealed_totp = NULL
         WHERE email_index = $1 AND active RETURNING operator_id",
    )
    .bind(email.index(&vault.platform())?)
    .fetch_optional(tx.conn())
    .await?;
    let id = id.ok_or(TenancyError::Unknown)?;
    end_all(tx, id).await?;
    sqlx::query("DELETE FROM tenancy.operator_invite WHERE operator_id = $1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    trail::note(
        tx,
        None,
        "operator.removed",
        None,
        json!({ "operator": id }),
    )
    .await?;
    Ok(())
}

async fn end_all(tx: &mut PlatformTx, id: Uuid) -> Result<(), TenancyError> {
    sqlx::query("DELETE FROM tenancy.operator_session WHERE operator_id = $1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    Ok(())
}

async fn invite(
    tx: &mut PlatformTx,
    keys: &TenantVault,
    id: Uuid,
    action: &'static str,
) -> Result<Token, TenancyError> {
    let token = Token::generate()?;
    sqlx::query(
        "INSERT INTO tenancy.operator_invite (operator_id, token_hash, expires_at)
         VALUES ($1, $2, now() + make_interval(hours => $3))
         ON CONFLICT (operator_id) DO UPDATE SET token_hash = EXCLUDED.token_hash,
             expires_at = EXCLUDED.expires_at, sealed_password = NULL, sealed_totp = NULL",
    )
    .bind(id)
    .bind(token.hash(keys, INVITE)?)
    .bind(INVITE_HOURS)
    .execute(tx.conn())
    .await?;
    trail::note(tx, None, action, None, json!({ "operator": id })).await?;
    Ok(token)
}

/// The address that an invitation is for, if it can still be accepted. Ask this
/// before the slow work of hashing a password.
pub async fn invited(
    tx: &mut PlatformTx,
    vault: &Vault,
    token: &Token,
) -> Result<Email, TenancyError> {
    let keys = vault.platform();
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT o.sealed_email FROM tenancy.operator_invite AS i
         JOIN tenancy.operator AS o USING (operator_id)
         WHERE i.token_hash = $1 AND i.expires_at > now() AND o.active",
    )
    .bind(token.hash(&keys, INVITE)?)
    .fetch_optional(tx.conn())
    .await?;
    let sealed = sealed.ok_or(TenancyError::Unknown)?;
    Ok(Email::parse(&open_text(&keys, EMAIL, &sealed)?)?)
}

/// Keeps the chosen password with the invitation and returns the secret for the
/// authenticator. Nothing counts before [`confirm`].
pub async fn accept(
    tx: &mut PlatformTx,
    vault: &Vault,
    token: &Token,
    password: &HashedPassword,
) -> Result<NewTotp, TenancyError> {
    let email = invited(tx, vault, token).await?;
    let keys = vault.platform();
    let mut secret = [0u8; totp::SECRET_LEN];
    getrandom::fill(&mut secret).map_err(|_| VaultError::Crypto)?;
    let kept = sqlx::query(
        "UPDATE tenancy.operator_invite SET sealed_password = $2, sealed_totp = $3
         WHERE token_hash = $1 AND expires_at > now()",
    )
    .bind(token.hash(&keys, INVITE)?)
    .bind(keys.seal(PASSWORD, password.as_str().as_bytes())?)
    .bind(keys.seal(TOTP, &secret)?)
    .execute(tx.conn())
    .await?;
    if kept.rows_affected() == 0 {
        return Err(TenancyError::Unknown);
    }
    Ok(NewTotp {
        secret: totp::base32(&secret),
        uri: totp::uri(&secret, "Lynerrum operator", email.as_str()),
    })
}

/// Uses the invitation up with the first right code, and signs in.
pub async fn confirm(
    tx: &mut PlatformTx,
    vault: &Vault,
    token: &Token,
    code: &str,
) -> Result<Token, TenancyError> {
    let keys = vault.platform();
    let hash = token.hash(&keys, INVITE)?;
    // Both are empty until a password was chosen.
    let row: Option<(Uuid, Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT operator_id, sealed_password, sealed_totp FROM tenancy.operator_invite
         WHERE sealed_password IS NOT NULL AND sealed_totp IS NOT NULL AND token_hash = $1 AND expires_at > now() FOR UPDATE",
    )
    .bind(&hash)
    .fetch_optional(tx.conn())
    .await?;
    let Some((id, password, sealed_totp)) = row else {
        return Err(TenancyError::Unknown);
    };
    let secret = keys.open(TOTP, &sealed_totp)?;
    let step = right_step(&secret, code, 0)?;
    let changed = sqlx::query(
        "UPDATE tenancy.operator SET sealed_password = $2, sealed_totp = $3, totp_step = $4
         WHERE operator_id = $1 AND active",
    )
    .bind(id)
    .bind(password)
    .bind(sealed_totp)
    .bind(step)
    .execute(tx.conn())
    .await?;
    if changed.rows_affected() == 0 {
        return Err(TenancyError::Unknown);
    }
    sqlx::query("DELETE FROM tenancy.operator_invite WHERE operator_id = $1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    let who = OperatorId(id);
    trail::note(tx, Some(who), "operator.accepted", None, json!({})).await?;
    open_session(tx, &keys, who).await
}

fn right_step(secret: &[u8], code: &str, last: i64) -> Result<i64, TenancyError> {
    let last = u64::try_from(last).unwrap_or(u64::MAX);
    totp::matching_step(secret, code.trim(), totp::step_now(), last)
        .and_then(|step| i64::try_from(step).ok())
        .ok_or_else(|| IdentityError::WrongCode.into())
}

/// What a sign-in found. It holds a password hash, so it has no `Debug`.
pub struct Login {
    found: Option<(OperatorId, Vec<u8>, String)>,
}

/// An operator whose password was right.
pub struct Checked {
    id: OperatorId,
    sealed_password: Vec<u8>,
}

impl Login {
    /// Slow on purpose: call it outside any transaction. It takes as long for an
    /// address that nobody has.
    pub async fn check(self, password: String) -> Result<Checked, TenancyError> {
        let (known, hash) = match self.found {
            Some((id, sealed_password, hash)) => (
                Some(Checked {
                    id,
                    sealed_password,
                }),
                Some(hash),
            ),
            None => (None, None),
        };
        let right = password_matches(password, hash).await?;
        known
            .filter(|_| right)
            .ok_or_else(|| IdentityError::WrongSignIn.into())
    }
}

pub async fn login(
    tx: &mut PlatformTx,
    vault: &Vault,
    email: &Email,
) -> Result<Login, TenancyError> {
    let keys = vault.platform();
    let row: Option<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT operator_id, sealed_password FROM tenancy.operator
         WHERE email_index = $1 AND active AND sealed_password IS NOT NULL",
    )
    .bind(email.index(&keys)?)
    .fetch_optional(tx.conn())
    .await?;
    let found = match row {
        Some((id, sealed)) => {
            let hash = open_text(&keys, PASSWORD, &sealed)?;
            Some((OperatorId(id), sealed, hash))
        }
        None => None,
    };
    Ok(Login { found })
}

/// Uses the code up and opens a session.
pub async fn finish_login(
    tx: &mut PlatformTx,
    vault: &Vault,
    checked: &Checked,
    code: &str,
) -> Result<Token, TenancyError> {
    let keys = vault.platform();
    // The lock makes a second sign-in with the same code wait, and then fail.
    let row: Option<(Vec<u8>, i64)> = sqlx::query_as(
        "SELECT sealed_totp, totp_step FROM tenancy.operator
         WHERE operator_id = $1 AND sealed_password = $2 AND active FOR UPDATE",
    )
    .bind(checked.id.0)
    .bind(&checked.sealed_password)
    .fetch_optional(tx.conn())
    .await?;
    let (sealed_totp, last) = row.ok_or(IdentityError::WrongSignIn)?;
    if code.trim().is_empty() {
        return Err(IdentityError::CodeRequired.into());
    }
    let step = right_step(&keys.open(TOTP, &sealed_totp)?, code, last)?;
    sqlx::query("UPDATE tenancy.operator SET totp_step = $2 WHERE operator_id = $1")
        .bind(checked.id.0)
        .bind(step)
        .execute(tx.conn())
        .await?;
    trail::note(tx, Some(checked.id), "operator.signed_in", None, json!({})).await?;
    open_session(tx, &keys, checked.id).await
}

async fn open_session(
    tx: &mut PlatformTx,
    keys: &TenantVault,
    id: OperatorId,
) -> Result<Token, TenancyError> {
    sqlx::query(
        "DELETE FROM tenancy.operator_session
         WHERE expires_at < now() OR last_seen_at < now() - make_interval(mins => $1)",
    )
    .bind(IDLE_MINUTES)
    .execute(tx.conn())
    .await?;
    let token = Token::generate()?;
    sqlx::query(
        "INSERT INTO tenancy.operator_session (token_hash, operator_id, fresh_until, expires_at)
         VALUES ($1, $2, now() + make_interval(mins => $3), now() + make_interval(hours => $4))",
    )
    .bind(token.hash(keys, SESSION)?)
    .bind(id.0)
    .bind(FRESH_MINUTES)
    .bind(SESSION_HOURS)
    .execute(tx.conn())
    .await?;
    Ok(token)
}

/// An operator who is signed in.
#[derive(Clone, Copy, Debug)]
pub struct Session {
    pub operator: OperatorId,
    pub fresh: bool,
}

pub async fn session(
    tx: &mut PlatformTx,
    vault: &Vault,
    token: &Token,
) -> Result<Option<Session>, TenancyError> {
    let row: Option<(Uuid, bool)> = sqlx::query_as(
        "UPDATE tenancy.operator_session AS s SET last_seen_at = now()
         FROM tenancy.operator AS o
         WHERE s.token_hash = $1 AND s.expires_at > now()
           AND s.last_seen_at > now() - make_interval(mins => $2)
           AND o.operator_id = s.operator_id AND o.active
         RETURNING s.operator_id, s.fresh_until > now()",
    )
    .bind(token.hash(&vault.platform(), SESSION)?)
    .bind(IDLE_MINUTES)
    .fetch_optional(tx.conn())
    .await?;
    Ok(row.map(|(id, fresh)| Session {
        operator: OperatorId(id),
        fresh,
    }))
}

pub async fn end_session(
    tx: &mut PlatformTx,
    vault: &Vault,
    token: &Token,
) -> Result<(), TenancyError> {
    sqlx::query("DELETE FROM tenancy.operator_session WHERE token_hash = $1")
        .bind(token.hash(&vault.platform(), SESSION)?)
        .execute(tx.conn())
        .await?;
    Ok(())
}

/// The operator's own address, for the console to show.
pub async fn email(
    tx: &mut PlatformTx,
    vault: &Vault,
    id: OperatorId,
) -> Result<String, TenancyError> {
    let sealed: Vec<u8> =
        sqlx::query_scalar("SELECT sealed_email FROM tenancy.operator WHERE operator_id = $1")
            .bind(id.0)
            .fetch_one(tx.conn())
            .await?;
    open_text(&vault.platform(), EMAIL, &sealed)
}
