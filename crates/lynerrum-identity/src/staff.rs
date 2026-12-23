// SPDX-License-Identifier: AGPL-3.0-only
//! Members of staff.
//!
//! Checking a password is slow, so it happens between two transactions: find the
//! login, check it, then open the session. The second transaction makes sure that
//! the password is still the one that was checked.

use lynerrum_db::TenantTx;
use lynerrum_vault::{TenantVault, Vault};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Email, IdentityError, NewPassword, StaffId, Token, open_text, password, token, totp};

pub(crate) const EMAIL: &str = "identity.staff.email";
pub(crate) const NAME: &str = "identity.staff.name";
const PASSWORD: &str = "identity.staff.password";
const TOTP: &str = "identity.staff.totp";
const SESSION: &str = "identity.staff.session";
const INVITE: &str = "identity.staff.invite";
const RECOVERY: &str = "identity.staff.recovery";
/// Whoever has this can give permissions, so somebody must always have it.
const MANAGE: &str = "staff:manage";
const RECOVERY_CODES: usize = 10;
/// How long a session cookie lasts, however busy its owner is.
pub const SESSION_HOURS: i32 = 12;
pub const INVITE_DAYS: i32 = 3;

/// A member of staff. It has no `Debug`, because it names a person.
pub struct Staff {
    pub id: StaffId,
    pub email: String,
    pub name: String,
    pub permissions: Vec<String>,
    pub two_factor: bool,
    pub active: bool,
    pub last_seen_at: Option<OffsetDateTime>,
}

type Row = (
    Uuid,
    Vec<u8>,
    Vec<u8>,
    Vec<String>,
    bool,
    bool,
    Option<OffsetDateTime>,
);

fn staff(
    (id, email, name, permissions, two_factor, active, last_seen_at): Row,
    vault: &TenantVault,
) -> Result<Staff, IdentityError> {
    Ok(Staff {
        id: StaffId(id),
        email: open_text(vault, EMAIL, &email)?,
        name: open_text(vault, NAME, &name)?,
        permissions,
        two_factor,
        active,
        last_seen_at,
    })
}

pub async fn list(tx: &mut TenantTx, vault: &Vault) -> Result<Vec<Staff>, IdentityError> {
    let tenant = tx.tenant();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT staff_id, sealed_email, sealed_name, permissions, sealed_totp IS NOT NULL,
                active, last_seen_at
         FROM identity.staff WHERE tenant_id = $1 ORDER BY staff_id LIMIT 1000",
    )
    .bind(tenant.0)
    .fetch_all(tx.conn())
    .await?;
    let vault = vault.tenant(tenant);
    rows.into_iter().map(|row| staff(row, &vault)).collect()
}

/// How many people can sign in or are invited.
pub async fn count(tx: &mut TenantTx) -> Result<i64, IdentityError> {
    let tenant = tx.tenant().0;
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM identity.staff WHERE tenant_id = $1 AND active")
            .bind(tenant)
            .fetch_one(tx.conn())
            .await?,
    )
}

/// Whether somebody has chosen a password here, so that the shop is no longer empty.
pub async fn anybody_in_charge(tx: &mut TenantTx) -> Result<bool, IdentityError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM identity.staff
                        WHERE tenant_id = $1 AND sealed_password IS NOT NULL)",
    )
    .bind(tenant)
    .fetch_one(tx.conn())
    .await?)
}

pub async fn get(tx: &mut TenantTx, vault: &Vault, id: StaffId) -> Result<Staff, IdentityError> {
    let tenant = tx.tenant();
    let row: Option<Row> = sqlx::query_as(
        "SELECT staff_id, sealed_email, sealed_name, permissions, sealed_totp IS NOT NULL,
                active, last_seen_at
         FROM identity.staff WHERE tenant_id = $1 AND staff_id = $2",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_optional(tx.conn())
    .await?;
    staff(row.ok_or(IdentityError::Unknown)?, &vault.tenant(tenant))
}

// ------------------------------------------------------------------ signing in

/// What is needed to check a password. Made for unknown addresses too, so that
/// they take as long and look the same.
pub struct Login {
    found: Option<(StaffId, Vec<u8>, String)>,
}

/// A password that was right a moment ago.
pub struct Checked {
    id: StaffId,
    sealed_password: Vec<u8>,
}

impl Checked {
    #[must_use]
    pub fn staff(&self) -> StaffId {
        self.id
    }
}

impl Login {
    /// Slow on purpose: call it outside any transaction.
    pub async fn check(self, password: String) -> Result<Checked, IdentityError> {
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
        let right = password::matches(password, hash).await?;
        known.filter(|_| right).ok_or(IdentityError::WrongSignIn)
    }
}

pub async fn login(
    tx: &mut TenantTx,
    vault: &Vault,
    email: &Email,
) -> Result<Login, IdentityError> {
    let tenant = tx.tenant();
    let vault = vault.tenant(tenant);
    let row: Option<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT staff_id, sealed_password FROM identity.staff
         WHERE tenant_id = $1 AND email_index = $2 AND active AND sealed_password IS NOT NULL",
    )
    .bind(tenant.0)
    .bind(email.index(&vault)?)
    .fetch_optional(tx.conn())
    .await?;
    found(row, &vault)
}

/// The same for somebody who is signed in and must show the password again.
pub async fn login_again(
    tx: &mut TenantTx,
    vault: &Vault,
    id: StaffId,
) -> Result<Login, IdentityError> {
    let tenant = tx.tenant();
    let row: Option<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT staff_id, sealed_password FROM identity.staff
         WHERE tenant_id = $1 AND staff_id = $2 AND active AND sealed_password IS NOT NULL",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_optional(tx.conn())
    .await?;
    found(row, &vault.tenant(tenant))
}

fn found(row: Option<(Uuid, Vec<u8>)>, vault: &TenantVault) -> Result<Login, IdentityError> {
    let found = match row {
        Some((id, sealed)) => {
            let hash = open_text(vault, PASSWORD, &sealed)?;
            Some((StaffId(id), sealed, hash))
        }
        None => None,
    };
    Ok(Login { found })
}

/// Locks the person's row, makes sure the checked password still holds, and uses up
/// the code if they have an authenticator.
async fn prove(
    tx: &mut TenantTx,
    vault: &TenantVault,
    checked: &Checked,
    code: Option<&str>,
) -> Result<(), IdentityError> {
    let tenant = tx.tenant().0;
    let row: Option<(Option<Vec<u8>>, i64)> = sqlx::query_as(
        "SELECT sealed_totp, totp_step FROM identity.staff
         WHERE tenant_id = $1 AND staff_id = $2 AND sealed_password = $3 AND active
         FOR UPDATE",
    )
    .bind(tenant)
    .bind(checked.id.0)
    .bind(&checked.sealed_password)
    .fetch_optional(tx.conn())
    .await?;
    let Some((sealed_totp, last_step)) = row else {
        return Err(IdentityError::WrongSignIn);
    };
    let Some(sealed_totp) = sealed_totp else {
        return Ok(());
    };
    let code = code
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .ok_or(IdentityError::CodeRequired)?;
    if code.len() == 6 {
        let secret = vault.open(TOTP, &sealed_totp)?;
        return use_totp(tx, checked.id, &secret, code, last_step).await;
    }
    let used = sqlx::query(
        "DELETE FROM identity.recovery_code
         WHERE tenant_id = $1 AND staff_id = $2 AND code_hash = $3",
    )
    .bind(tenant)
    .bind(checked.id.0)
    .bind(recovery_hash(vault, checked.id, code)?)
    .execute(tx.conn())
    .await?;
    if used.rows_affected() == 1 {
        Ok(())
    } else {
        Err(IdentityError::WrongCode)
    }
}

async fn use_totp(
    tx: &mut TenantTx,
    id: StaffId,
    secret: &[u8],
    code: &str,
    last_step: i64,
) -> Result<(), IdentityError> {
    let last_step = u64::try_from(last_step).unwrap_or(u64::MAX);
    let step = totp::matching_step(secret, code, totp::step_now(), last_step)
        .and_then(|step| i64::try_from(step).ok())
        .ok_or(IdentityError::WrongCode)?;
    let tenant = tx.tenant().0;
    let used = sqlx::query(
        "UPDATE identity.staff SET totp_step = $3
         WHERE tenant_id = $1 AND staff_id = $2 AND totp_step < $3",
    )
    .bind(tenant)
    .bind(id.0)
    .bind(step)
    .execute(tx.conn())
    .await?;
    if used.rows_affected() == 1 {
        Ok(())
    } else {
        Err(IdentityError::WrongCode)
    }
}

fn recovery_hash(vault: &TenantVault, id: StaffId, code: &str) -> Result<Vec<u8>, IdentityError> {
    let mut value = id.0.as_bytes().to_vec();
    // People leave out the hyphens, or type capitals.
    value.extend(
        code.bytes()
            .filter(u8::is_ascii_alphanumeric)
            .map(|b| b.to_ascii_lowercase()),
    );
    Ok(vault.index(RECOVERY, &value)?.to_vec())
}

/// Opens a new session. `old` is whatever session the browser had: it ends here, so
/// nobody who planted or saw it can use the new one.
pub async fn open_session(
    tx: &mut TenantTx,
    vault: &Vault,
    checked: &Checked,
    code: Option<&str>,
    old: Option<&Token>,
) -> Result<Token, IdentityError> {
    let keys = vault.tenant(tx.tenant());
    prove(tx, &keys, checked, code).await?;
    if let Some(old) = old {
        close_session(tx, vault, old).await?;
    }
    insert_session(tx, &keys, checked.id).await
}

/// The same for somebody whom Google vouches for, in place of the password. They must have
/// chosen a password before. The session is not fresh.
pub(crate) async fn open_google_session(
    tx: &mut TenantTx,
    vault: &Vault,
    id: StaffId,
    code: Option<&str>,
    old: Option<&Token>,
) -> Result<Token, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let sealed_password: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT sealed_password FROM identity.staff
         WHERE tenant_id = $1 AND staff_id = $2 AND active AND sealed_password IS NOT NULL",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_optional(tx.conn())
    .await?;
    let checked = Checked {
        id,
        sealed_password: sealed_password.ok_or(IdentityError::WrongSignIn)?,
    };
    let token = open_session(tx, vault, &checked, code, old).await?;
    sqlx::query(
        "UPDATE identity.staff_session SET fresh_until = now()
         WHERE tenant_id = $1 AND token_hash = $2",
    )
    .bind(tenant.0)
    .bind(token.hash(&keys, SESSION)?)
    .execute(tx.conn())
    .await?;
    Ok(token)
}

async fn insert_session(
    tx: &mut TenantTx,
    vault: &TenantVault,
    id: StaffId,
) -> Result<Token, IdentityError> {
    let tenant = tx.tenant().0;
    let token = Token::generate()?;
    sqlx::query(
        "UPDATE identity.staff SET last_seen_at = now() WHERE tenant_id = $1 AND staff_id = $2",
    )
    .bind(tenant)
    .bind(id.0)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO identity.staff_session
             (tenant_id, token_hash, staff_id, fresh_until, expires_at)
         VALUES ($1, $2, $3, now() + interval '10 minutes', now() + make_interval(hours => $4))",
    )
    .bind(tenant)
    .bind(token.hash(vault, SESSION)?)
    .bind(id.0)
    .bind(SESSION_HOURS)
    .execute(tx.conn())
    .await?;
    Ok(token)
}

/// Who holds a session, and what they may do at this moment.
#[derive(Clone, Debug)]
pub struct Session {
    pub staff: StaffId,
    pub permissions: Vec<String>,
    pub fresh_until: OffsetDateTime,
    /// The password was shown within the last ten minutes.
    pub fresh: bool,
}

/// Finds a session and notes that it is in use. It ends after two hours without
/// use, after 12 hours in any case, and when its owner is switched off.
pub async fn session(
    tx: &mut TenantTx,
    vault: &Vault,
    token: &Token,
) -> Result<Option<Session>, IdentityError> {
    let tenant = tx.tenant();
    let hash = token.hash(&vault.tenant(tenant), SESSION)?;
    let row: Option<(Uuid, Vec<String>, OffsetDateTime, bool, bool)> = sqlx::query_as(
        "SELECT p.staff_id, p.permissions, s.fresh_until, s.fresh_until > now(),
                s.last_seen_at < now() - interval '1 minute'
         FROM identity.staff_session AS s
         JOIN identity.staff AS p ON p.tenant_id = s.tenant_id AND p.staff_id = s.staff_id
         WHERE s.tenant_id = $1 AND s.token_hash = $2 AND p.active
           AND s.expires_at > now() AND s.last_seen_at > now() - interval '2 hours'",
    )
    .bind(tenant.0)
    .bind(&hash)
    .fetch_optional(tx.conn())
    .await?;
    let Some((id, permissions, fresh_until, fresh, note)) = row else {
        return Ok(None);
    };
    if note {
        sqlx::query(
            "UPDATE identity.staff SET last_seen_at = now() WHERE tenant_id = $1 AND staff_id = $2",
        )
        .bind(tenant.0)
        .bind(id)
        .execute(tx.conn())
        .await?;
        sqlx::query(
            "UPDATE identity.staff_session SET last_seen_at = now()
             WHERE tenant_id = $1 AND token_hash = $2",
        )
        .bind(tenant.0)
        .bind(&hash)
        .execute(tx.conn())
        .await?;
    }
    Ok(Some(Session {
        staff: StaffId(id),
        permissions,
        fresh_until,
        fresh,
    }))
}

/// Allows refunds and exports for ten more minutes, after the password again.
pub async fn refresh(
    tx: &mut TenantTx,
    vault: &Vault,
    checked: &Checked,
    code: Option<&str>,
    token: &Token,
) -> Result<(), IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    prove(tx, &keys, checked, code).await?;
    let done = sqlx::query(
        "UPDATE identity.staff_session SET fresh_until = now() + interval '10 minutes'
         WHERE tenant_id = $1 AND token_hash = $2 AND staff_id = $3",
    )
    .bind(tenant.0)
    .bind(token.hash(&keys, SESSION)?)
    .bind(checked.id.0)
    .execute(tx.conn())
    .await?;
    if done.rows_affected() == 1 {
        Ok(())
    } else {
        Err(IdentityError::WrongSignIn)
    }
}

pub async fn close_session(
    tx: &mut TenantTx,
    vault: &Vault,
    token: &Token,
) -> Result<(), IdentityError> {
    let tenant = tx.tenant();
    sqlx::query("DELETE FROM identity.staff_session WHERE tenant_id = $1 AND token_hash = $2")
        .bind(tenant.0)
        .bind(token.hash(&vault.tenant(tenant), SESSION)?)
        .execute(tx.conn())
        .await?;
    Ok(())
}

async fn close_all(tx: &mut TenantTx, id: StaffId) -> Result<(), IdentityError> {
    let tenant = tx.tenant().0;
    sqlx::query("DELETE FROM identity.staff_session WHERE tenant_id = $1 AND staff_id = $2")
        .bind(tenant)
        .bind(id.0)
        .execute(tx.conn())
        .await?;
    Ok(())
}

/// Sets a new password, ends every session, and opens a new one for the caller.
pub async fn change_password(
    tx: &mut TenantTx,
    vault: &Vault,
    checked: &Checked,
    code: Option<&str>,
    new: HashedPassword,
) -> Result<Token, IdentityError> {
    let keys = vault.tenant(tx.tenant());
    prove(tx, &keys, checked, code).await?;
    store_password(tx, &keys, checked.id, new).await?;
    close_all(tx, checked.id).await?;
    insert_session(tx, &keys, checked.id).await
}

/// A new password, ready to store.
pub struct HashedPassword(String);

impl HashedPassword {
    /// For another store of passwords, which must seal it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Slow on purpose: call it outside any transaction.
    pub async fn new(password: NewPassword) -> Result<Self, IdentityError> {
        password.hash().await.map(Self)
    }
}

async fn store_password(
    tx: &mut TenantTx,
    vault: &TenantVault,
    id: StaffId,
    new: HashedPassword,
) -> Result<(), IdentityError> {
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE identity.staff SET sealed_password = $3 WHERE tenant_id = $1 AND staff_id = $2",
    )
    .bind(tenant)
    .bind(id.0)
    .bind(vault.seal(PASSWORD, new.0.as_bytes())?)
    .execute(tx.conn())
    .await?;
    Ok(())
}

// --------------------------------------------------------------- authenticator

/// The secret to put into an authenticator. It counts only after [`confirm_totp`].
pub struct NewTotp {
    pub secret: String,
    pub uri: String,
}

/// Makes a secret for somebody who has just shown the password. Whoever has an
/// authenticator already must show a code from it as well.
pub async fn begin_totp(
    tx: &mut TenantTx,
    vault: &Vault,
    checked: &Checked,
    code: Option<&str>,
    shop: &str,
) -> Result<NewTotp, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    prove(tx, &keys, checked, code).await?;
    let mut secret = [0u8; totp::SECRET_LEN];
    getrandom::fill(&mut secret).map_err(|_| lynerrum_vault::VaultError::Crypto)?;
    let sealed_email: Vec<u8> = sqlx::query_scalar(
        "UPDATE identity.staff SET sealed_new_totp = $3
         WHERE tenant_id = $1 AND staff_id = $2 RETURNING sealed_email",
    )
    .bind(tenant.0)
    .bind(checked.id.0)
    .bind(keys.seal(TOTP, &secret)?)
    .fetch_one(tx.conn())
    .await?;
    Ok(NewTotp {
        secret: totp::base32(&secret),
        uri: totp::uri(&secret, shop, &open_text(&keys, EMAIL, &sealed_email)?),
    })
}

/// Turns the authenticator on after its first right code. Ends every other session,
/// and returns codes for the day the telephone is lost.
pub async fn confirm_totp(
    tx: &mut TenantTx,
    vault: &Vault,
    id: StaffId,
    code: &str,
    keep: &Token,
) -> Result<Vec<String>, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let waiting: Option<Option<Vec<u8>>> = sqlx::query_scalar(
        "SELECT sealed_new_totp FROM identity.staff
         WHERE tenant_id = $1 AND staff_id = $2 AND active FOR UPDATE",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_optional(tx.conn())
    .await?;
    let sealed = waiting.flatten().ok_or(IdentityError::WrongCode)?;
    // A new secret starts with no code used.
    use_totp(tx, id, &keys.open(TOTP, &sealed)?, code.trim(), 0).await?;
    sqlx::query(
        "UPDATE identity.staff SET sealed_totp = sealed_new_totp, sealed_new_totp = NULL
         WHERE tenant_id = $1 AND staff_id = $2",
    )
    .bind(tenant.0)
    .bind(id.0)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "DELETE FROM identity.staff_session
         WHERE tenant_id = $1 AND staff_id = $2 AND token_hash <> $3",
    )
    .bind(tenant.0)
    .bind(id.0)
    .bind(keep.hash(&keys, SESSION)?)
    .execute(tx.conn())
    .await?;
    forget_recovery_codes(tx, id).await?;
    let mut codes = Vec::with_capacity(RECOVERY_CODES);
    let mut hashes = Vec::with_capacity(RECOVERY_CODES);
    for _ in 0..RECOVERY_CODES {
        let code = token::recovery_code()?;
        hashes.push(recovery_hash(&keys, id, &code)?);
        codes.push(code);
    }
    sqlx::query(
        "INSERT INTO identity.recovery_code (tenant_id, staff_id, code_hash)
         SELECT $1, $2, unnest($3::bytea[])",
    )
    .bind(tenant.0)
    .bind(id.0)
    .bind(hashes)
    .execute(tx.conn())
    .await?;
    Ok(codes)
}

async fn forget_recovery_codes(tx: &mut TenantTx, id: StaffId) -> Result<(), IdentityError> {
    let tenant = tx.tenant().0;
    sqlx::query("DELETE FROM identity.recovery_code WHERE tenant_id = $1 AND staff_id = $2")
        .bind(tenant)
        .bind(id.0)
        .execute(tx.conn())
        .await?;
    Ok(())
}

// ------------------------------------------------------- inviting and changing

/// Refuses to let somebody deal in a permission they do not have themselves.
fn within(granter: &[String], permissions: &[String]) -> Result<(), IdentityError> {
    match permissions.iter().find(|p| !granter.contains(p)) {
        Some(missing) => Err(IdentityError::Beyond(missing.clone())),
        None => Ok(()),
    }
}

/// Adds a member of staff, who sets their own password through the invitation.
/// Inviting somebody again who never accepted replaces the invitation.
pub async fn invite(
    tx: &mut TenantTx,
    vault: &Vault,
    granter: &[String],
    email: &Email,
    name: &str,
    permissions: &[String],
) -> Result<(Staff, Token), IdentityError> {
    within(granter, permissions)?;
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let index = email.index(&keys)?;
    let sealed_name = keys.seal(NAME, name.as_bytes())?;
    sqlx::query(
        "INSERT INTO identity.staff
             (tenant_id, staff_id, email_index, sealed_email, sealed_name, permissions)
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (tenant_id, email_index) DO NOTHING",
    )
    .bind(tenant.0)
    .bind(Uuid::now_v7())
    .bind(&index)
    .bind(keys.seal(EMAIL, email.as_str().as_bytes())?)
    .bind(&sealed_name)
    .bind(permissions)
    .execute(tx.conn())
    .await?;
    let (id, had, waiting): (Uuid, Vec<String>, bool) = sqlx::query_as(
        "SELECT staff_id, permissions, sealed_password IS NULL FROM identity.staff
         WHERE tenant_id = $1 AND email_index = $2 FOR UPDATE",
    )
    .bind(tenant.0)
    .bind(&index)
    .fetch_one(tx.conn())
    .await?;
    if !waiting {
        return Err(IdentityError::EmailTaken);
    }
    within(granter, &had)?;
    sqlx::query(
        "UPDATE identity.staff SET sealed_name = $3, permissions = $4, active = true
         WHERE tenant_id = $1 AND staff_id = $2",
    )
    .bind(tenant.0)
    .bind(id)
    .bind(&sealed_name)
    .bind(permissions)
    .execute(tx.conn())
    .await?;
    let token = new_invite(tx, &keys, StaffId(id), false).await?;
    Ok((get(tx, vault, StaffId(id)).await?, token))
}

/// Makes a link with which a colleague sets a new password.
pub async fn invite_again(
    tx: &mut TenantTx,
    vault: &Vault,
    granter: &[String],
    id: StaffId,
) -> Result<(Staff, Token), IdentityError> {
    let tenant = tx.tenant();
    let had: Option<Vec<String>> = sqlx::query_scalar(
        "SELECT permissions FROM identity.staff
         WHERE tenant_id = $1 AND staff_id = $2 AND active FOR UPDATE",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_optional(tx.conn())
    .await?;
    within(granter, &had.ok_or(IdentityError::Unknown)?)?;
    let token = new_invite(tx, &vault.tenant(tenant), id, false).await?;
    Ok((get(tx, vault, id).await?, token))
}

/// Lets the operator put somebody in charge: the first owner, or an owner who is
/// locked out. Accepting also forgets a lost authenticator.
pub async fn invite_owner(
    tx: &mut TenantTx,
    vault: &Vault,
    email: &Email,
    permissions: &[String],
) -> Result<Token, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let local = email.as_str().split('@').next().unwrap_or_default();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO identity.staff
             (tenant_id, staff_id, email_index, sealed_email, sealed_name, permissions)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (tenant_id, email_index)
         DO UPDATE SET permissions = EXCLUDED.permissions, active = true
         RETURNING staff_id",
    )
    .bind(tenant.0)
    .bind(Uuid::now_v7())
    .bind(email.index(&keys)?)
    .bind(keys.seal(EMAIL, email.as_str().as_bytes())?)
    .bind(keys.seal(NAME, local.as_bytes())?)
    .bind(permissions)
    .fetch_one(tx.conn())
    .await?;
    new_invite(tx, &keys, StaffId(id), true).await
}

/// The page where an invitation is accepted. `base` is the shop's address.
#[must_use]
pub fn invite_url(base: &str, token: &Token) -> String {
    format!("{base}/desk/invite/{}", token.as_str())
}

async fn new_invite(
    tx: &mut TenantTx,
    vault: &TenantVault,
    id: StaffId,
    reset_totp: bool,
) -> Result<Token, IdentityError> {
    let tenant = tx.tenant().0;
    let token = Token::generate()?;
    sqlx::query(
        "INSERT INTO identity.invite (tenant_id, staff_id, token_hash, reset_totp, expires_at)
         VALUES ($1, $2, $3, $4, now() + make_interval(days => $5))
         ON CONFLICT (tenant_id, staff_id) DO UPDATE
         SET token_hash = EXCLUDED.token_hash, reset_totp = EXCLUDED.reset_totp,
             expires_at = EXCLUDED.expires_at",
    )
    .bind(tenant)
    .bind(id.0)
    .bind(token.hash(vault, INVITE)?)
    .bind(reset_totp)
    .bind(INVITE_DAYS)
    .execute(tx.conn())
    .await?;
    Ok(token)
}

/// The address an invitation is for. Ask before hashing a password, so that
/// strangers cannot make the server work.
pub async fn invited(
    tx: &mut TenantTx,
    vault: &Vault,
    token: &Token,
) -> Result<Email, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT p.sealed_email FROM identity.invite AS i
         JOIN identity.staff AS p ON p.tenant_id = i.tenant_id AND p.staff_id = i.staff_id
         WHERE i.tenant_id = $1 AND i.token_hash = $2 AND i.expires_at > now() AND p.active",
    )
    .bind(tenant.0)
    .bind(token.hash(&keys, INVITE)?)
    .fetch_optional(tx.conn())
    .await?;
    Email::parse(&open_text(
        &keys,
        EMAIL,
        &sealed.ok_or(IdentityError::Unknown)?,
    )?)
}

/// Uses an invitation up: sets the password and ends every session. Returns a new
/// session, or `None` if the person has an authenticator and must sign in with it.
pub async fn accept(
    tx: &mut TenantTx,
    vault: &Vault,
    token: &Token,
    password: HashedPassword,
) -> Result<(StaffId, Option<Token>), IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let hash = token.hash(&keys, INVITE)?;
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT p.staff_id FROM identity.staff AS p
         WHERE p.tenant_id = $1 AND p.active AND p.staff_id = (
             SELECT staff_id FROM identity.invite WHERE tenant_id = $1 AND token_hash = $2
         ) FOR UPDATE",
    )
    .bind(tenant.0)
    .bind(&hash)
    .fetch_optional(tx.conn())
    .await?;
    let id = StaffId(id.ok_or(IdentityError::Unknown)?);
    let reset: Option<bool> = sqlx::query_scalar(
        "DELETE FROM identity.invite
         WHERE tenant_id = $1 AND token_hash = $2 AND expires_at > now() RETURNING reset_totp",
    )
    .bind(tenant.0)
    .bind(&hash)
    .fetch_optional(tx.conn())
    .await?;
    if reset.ok_or(IdentityError::Unknown)? {
        sqlx::query(
            "UPDATE identity.staff SET sealed_totp = NULL, sealed_new_totp = NULL
             WHERE tenant_id = $1 AND staff_id = $2",
        )
        .bind(tenant.0)
        .bind(id.0)
        .execute(tx.conn())
        .await?;
        forget_recovery_codes(tx, id).await?;
    }
    store_password(tx, &keys, id, password).await?;
    // Somebody else may hold the address now, so Google's word is asked for anew.
    sqlx::query("DELETE FROM identity.google_staff WHERE tenant_id = $1 AND staff_id = $2")
        .bind(tenant.0)
        .bind(id.0)
        .execute(tx.conn())
        .await?;
    close_all(tx, id).await?;
    if get(tx, vault, id).await?.two_factor {
        return Ok((id, None));
    }
    let session = insert_session(tx, &keys, id).await?;
    Ok((id, Some(session)))
}

/// Changes a member of staff. New permissions, or switching somebody off, end all
/// their sessions.
pub async fn update(
    tx: &mut TenantTx,
    vault: &Vault,
    granter: &[String],
    id: StaffId,
    name: &str,
    permissions: &[String],
    active: bool,
) -> Result<Staff, IdentityError> {
    within(granter, permissions)?;
    let tenant = tx.tenant();
    // The person and everybody who can manage staff, so that two managers cannot
    // remove each other at the same moment.
    let rows: Vec<(Uuid, Vec<String>, bool, bool)> = sqlx::query_as(
        "SELECT staff_id, permissions, active, sealed_password IS NOT NULL FROM identity.staff
         WHERE tenant_id = $1 AND (staff_id = $2 OR (active AND $3 = ANY (permissions)))
         ORDER BY staff_id FOR UPDATE",
    )
    .bind(tenant.0)
    .bind(id.0)
    .bind(MANAGE)
    .fetch_all(tx.conn())
    .await?;
    let manages =
        |permissions: &[String], active: bool| active && permissions.iter().any(|p| p == MANAGE);
    let (_, had, was_active, accepted) = rows
        .iter()
        .find(|row| row.0 == id.0)
        .ok_or(IdentityError::Unknown)?;
    within(granter, had)?;
    let another = rows
        .iter()
        .any(|row| row.0 != id.0 && row.3 && manages(&row.1, row.2));
    let steps_down = *accepted && manages(had, *was_active) && !manages(permissions, active);
    if steps_down && !another {
        return Err(IdentityError::LastManager);
    }
    let mut before = had.clone();
    let mut after = permissions.to_vec();
    before.sort_unstable();
    after.sort_unstable();
    let changed = before != after || *was_active != active;
    sqlx::query(
        "UPDATE identity.staff SET sealed_name = $3, permissions = $4, active = $5
         WHERE tenant_id = $1 AND staff_id = $2",
    )
    .bind(tenant.0)
    .bind(id.0)
    .bind(vault.tenant(tenant).seal(NAME, name.as_bytes())?)
    .bind(permissions)
    .bind(active)
    .execute(tx.conn())
    .await?;
    if changed {
        close_all(tx, id).await?;
    }
    if !active {
        sqlx::query("DELETE FROM identity.invite WHERE tenant_id = $1 AND staff_id = $2")
            .bind(tenant.0)
            .bind(id.0)
            .execute(tx.conn())
            .await?;
    }
    get(tx, vault, id).await
}
