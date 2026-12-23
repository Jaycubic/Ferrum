// SPDX-License-Identifier: AGPL-3.0-only
//! Shoppers. They have no password: a code sent to their address signs them in, and
//! the first right code creates the account. So nothing here ever tells a stranger
//! whether an address is known.

use lynerrum_db::TenantTx;
use lynerrum_vault::{TenantVault, Vault, VaultError};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::{
    Address, CustomerId, Email, IdentityError, Phone, Token, open_text, queue_mail, token,
};

pub(crate) const EMAIL: &str = "identity.customer.email";
pub(crate) const NAME: &str = "identity.customer.name";
pub(crate) const PHONE: &str = "identity.customer.phone";
pub(crate) const ADDRESS: &str = "identity.customer.address";
const SESSION: &str = "identity.customer.session";
const CODE: &str = "identity.customer.code";
const MAX_ATTEMPTS: i32 = 5;
const MAX_ADDRESSES: i64 = 20;
pub const SESSION_DAYS: i32 = 90;
/// What a customer agrees to. Changing these words does not change what earlier
/// customers agreed to: each answer is stored with the words of its day.
pub const CONSENT_WORDING: &str = "Send me news and offers by email. I can stop this at any time.";

/// A customer. It has no `Debug`, because it names a person.
pub struct Customer {
    pub id: CustomerId,
    pub email: String,
    pub name: String,
    pub phone: Option<String>,
    pub marketing_consent: bool,
    pub created_at: OffsetDateTime,
}

type Row = (
    Uuid,
    Vec<u8>,
    Vec<u8>,
    Option<Vec<u8>>,
    bool,
    OffsetDateTime,
);

fn customer(
    (id, email, name, phone, marketing_consent, created_at): Row,
    vault: &TenantVault,
) -> Result<Customer, IdentityError> {
    Ok(Customer {
        id: CustomerId(id),
        email: open_text(vault, EMAIL, &email)?,
        name: open_text(vault, NAME, &name)?,
        phone: phone.map(|p| open_text(vault, PHONE, &p)).transpose()?,
        marketing_consent,
        created_at,
    })
}

// ------------------------------------------------------------------ signing in

/// Sends a code to `email`. The work is the same whether the address is known or
/// not. A new code replaces the one before.
pub async fn send_code(
    tx: &mut TenantTx,
    vault: &Vault,
    email: &Email,
    shop: &str,
) -> Result<(), IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let code = token::digits(6)?;
    sqlx::query(
        "INSERT INTO identity.customer_code (tenant_id, email_index, code_hash, expires_at)
         VALUES ($1, $2, $3, now() + interval '10 minutes')
         ON CONFLICT (tenant_id, email_index) DO UPDATE
         SET code_hash = EXCLUDED.code_hash, expires_at = EXCLUDED.expires_at, attempts = 0",
    )
    .bind(tenant.0)
    .bind(email.index(&keys)?)
    .bind(code_hash(&keys, email, &code)?)
    .execute(tx.conn())
    .await?;
    let text = format!(
        "Your code for {shop} is {code}\n\n\
         It works for 10 minutes. If you did not ask for it, you can ignore this mail. \
         Never give the code to anybody who asks for it.\n"
    );
    queue_mail(
        tx,
        vault,
        email.as_str(),
        &format!("{code} is your code for {shop}"),
        &text,
    )
    .await
}

fn code_hash(vault: &TenantVault, email: &Email, code: &str) -> Result<Vec<u8>, VaultError> {
    let value = format!("{}\n{code}", email.as_str());
    Ok(vault.index(CODE, value.as_bytes())?.to_vec())
}

/// Opens a session for the right code, and makes the account if there is none.
/// `None` for a wrong code: commit then too, or the attempt is not counted.
pub async fn sign_in(
    tx: &mut TenantTx,
    vault: &Vault,
    email: &Email,
    code: &str,
    old: Option<&Token>,
) -> Result<Option<(CustomerId, Token)>, IdentityError> {
    let keys = vault.tenant(tx.tenant());
    if !redeem(tx, &keys, email, code).await? {
        return Ok(None);
    }
    let id = find_or_create(tx, vault, email, "").await?;
    if let Some(old) = old {
        close_session(tx, vault, old).await?;
    }
    Ok(Some((id, open_session(tx, vault, id).await?)))
}

/// Uses a code up and says whether it was right. Commit in any case, or the attempt
/// is not counted.
pub(crate) async fn redeem(
    tx: &mut TenantTx,
    keys: &TenantVault,
    email: &Email,
    code: &str,
) -> Result<bool, IdentityError> {
    let tenant = tx.tenant();
    let index = email.index(keys)?;
    let given = code_hash(keys, email, code.trim())?;
    // Counting first makes simultaneous guesses wait for each other.
    let counted: Option<Vec<u8>> = sqlx::query_scalar(
        "UPDATE identity.customer_code SET attempts = attempts + 1
         WHERE tenant_id = $1 AND email_index = $2 AND attempts < $3 AND expires_at > now()
         RETURNING code_hash",
    )
    .bind(tenant.0)
    .bind(&index)
    .bind(MAX_ATTEMPTS)
    .fetch_optional(tx.conn())
    .await?;
    // Both are keyed hashes, so how long comparing takes says nothing.
    if counted.is_none_or(|expected| expected != given) {
        return Ok(false);
    }
    sqlx::query("DELETE FROM identity.customer_code WHERE tenant_id = $1 AND email_index = $2")
        .bind(tenant.0)
        .bind(&index)
        .execute(tx.conn())
        .await?;
    Ok(true)
}

/// The customer with this address, made now if there was none. Call it only when
/// somebody has just shown that the address is theirs, or staff or a colleague name it
/// and mean its owner.
///
/// A host may have made the account before for one of its users who only claimed the
/// address. That user loses it now, with the sessions and addresses they may have left
/// there, or they could wait in it for its owner.
pub async fn find_or_create(
    tx: &mut TenantTx,
    vault: &Vault,
    email: &Email,
    name: &str,
) -> Result<CustomerId, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let index = email.index(&keys)?;
    sqlx::query(
        "INSERT INTO identity.customer
             (tenant_id, customer_id, email_index, sealed_email, sealed_name)
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (tenant_id, email_index) DO NOTHING",
    )
    .bind(tenant.0)
    .bind(Uuid::now_v7())
    .bind(&index)
    .bind(keys.seal(EMAIL, email.as_str().as_bytes())?)
    .bind(keys.seal(NAME, name.as_bytes())?)
    .execute(tx.conn())
    .await?;
    let id: Uuid = sqlx::query_scalar(
        "SELECT customer_id FROM identity.customer
         WHERE tenant_id = $1 AND email_index = $2 FOR SHARE",
    )
    .bind(tenant.0)
    .bind(&index)
    .fetch_one(tx.conn())
    .await?;
    let claimed = sqlx::query(
        "DELETE FROM identity.host_user
         WHERE tenant_id = $1 AND customer_id = $2 AND NOT proven",
    )
    .bind(tenant.0)
    .bind(id)
    .execute(tx.conn())
    .await?;
    if claimed.rows_affected() > 0 {
        for sql in [
            "DELETE FROM identity.customer_session WHERE tenant_id = $1 AND customer_id = $2",
            "DELETE FROM identity.address WHERE tenant_id = $1 AND customer_id = $2",
        ] {
            sqlx::query(sql)
                .bind(tenant.0)
                .bind(id)
                .execute(tx.conn())
                .await?;
        }
    }
    Ok(CustomerId(id))
}

/// Whether the address of this customer is theirs. It is not while the account belongs
/// to a host's user who only claimed it. Ask before giving anything to a customer
/// because of their address.
pub async fn address_proven(tx: &mut TenantTx, id: CustomerId) -> Result<bool, IdentityError> {
    let claimed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM identity.host_user
                        WHERE tenant_id = $1 AND customer_id = $2 AND NOT proven)",
    )
    .bind(tx.tenant().0)
    .bind(id.0)
    .fetch_one(tx.conn())
    .await?;
    Ok(!claimed)
}

/// Opens a session for somebody whose identity is already proven.
pub async fn open_session(
    tx: &mut TenantTx,
    vault: &Vault,
    id: CustomerId,
) -> Result<Token, IdentityError> {
    open_session_for(tx, vault, id, SESSION_DAYS * 24).await
}

pub(crate) async fn open_session_for(
    tx: &mut TenantTx,
    vault: &Vault,
    id: CustomerId,
    hours: i32,
) -> Result<Token, IdentityError> {
    let tenant = tx.tenant();
    let token = Token::generate()?;
    sqlx::query(
        "INSERT INTO identity.customer_session (tenant_id, token_hash, customer_id, expires_at)
         VALUES ($1, $2, $3, now() + make_interval(hours => $4))",
    )
    .bind(tenant.0)
    .bind(token.hash(&vault.tenant(tenant), SESSION)?)
    .bind(id.0)
    .bind(hours)
    .execute(tx.conn())
    .await?;
    Ok(token)
}

/// Who holds a session. It ends after 30 days without use, and after 90 in any case.
pub async fn session(
    tx: &mut TenantTx,
    vault: &Vault,
    token: &Token,
) -> Result<Option<CustomerId>, IdentityError> {
    let tenant = tx.tenant();
    let hash = token.hash(&vault.tenant(tenant), SESSION)?;
    let row: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT customer_id, last_seen_at < now() - interval '1 hour'
         FROM identity.customer_session
         WHERE tenant_id = $1 AND token_hash = $2 AND expires_at > now()
           AND last_seen_at > now() - interval '30 days'",
    )
    .bind(tenant.0)
    .bind(&hash)
    .fetch_optional(tx.conn())
    .await?;
    let Some((id, note)) = row else {
        return Ok(None);
    };
    if note {
        sqlx::query(
            "UPDATE identity.customer_session SET last_seen_at = now()
             WHERE tenant_id = $1 AND token_hash = $2",
        )
        .bind(tenant.0)
        .bind(&hash)
        .execute(tx.conn())
        .await?;
    }
    Ok(Some(CustomerId(id)))
}

pub async fn close_session(
    tx: &mut TenantTx,
    vault: &Vault,
    token: &Token,
) -> Result<(), IdentityError> {
    let tenant = tx.tenant();
    sqlx::query("DELETE FROM identity.customer_session WHERE tenant_id = $1 AND token_hash = $2")
        .bind(tenant.0)
        .bind(token.hash(&vault.tenant(tenant), SESSION)?)
        .execute(tx.conn())
        .await?;
    Ok(())
}

// --------------------------------------------------------------------- profile

pub async fn get(
    tx: &mut TenantTx,
    vault: &Vault,
    id: CustomerId,
) -> Result<Customer, IdentityError> {
    let tenant = tx.tenant();
    let row: Option<Row> = sqlx::query_as(
        "SELECT customer_id, sealed_email, sealed_name, sealed_phone, marketing_consent, created_at
         FROM identity.customer WHERE tenant_id = $1 AND customer_id = $2",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_optional(tx.conn())
    .await?;
    customer(row.ok_or(IdentityError::Unknown)?, &vault.tenant(tenant))
}

/// The newest first. `q` finds a whole email address or a whole telephone number:
/// both are sealed, so parts of them cannot be searched.
pub async fn list(
    tx: &mut TenantTx,
    vault: &Vault,
    q: Option<&str>,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Customer>, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let (email, phone) = match q.map(str::trim).filter(|q| !q.is_empty()) {
        None => (None, None),
        Some(q) => match (Email::parse(q), Phone::parse(q)) {
            (Ok(email), _) => (Some(email.index(&keys)?), None),
            (_, Ok(phone)) => (None, Some(phone.index(&keys)?)),
            _ => return Ok(Vec::new()),
        },
    };
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT customer_id, sealed_email, sealed_name, sealed_phone, marketing_consent, created_at
         FROM identity.customer
         WHERE tenant_id = $1 AND ($2::bytea IS NULL OR email_index = $2)
           AND ($3::bytea IS NULL OR phone_index = $3)
           AND ($4::uuid IS NULL OR customer_id < $4)
         ORDER BY customer_id DESC LIMIT $5",
    )
    .bind(tenant.0)
    .bind(email)
    .bind(phone)
    .bind(after)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter().map(|row| customer(row, &keys)).collect()
}

pub async fn update(
    tx: &mut TenantTx,
    vault: &Vault,
    id: CustomerId,
    name: &str,
    phone: Option<&Phone>,
    marketing_consent: bool,
) -> Result<Customer, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let before: Option<bool> = sqlx::query_scalar(
        "SELECT marketing_consent FROM identity.customer
         WHERE tenant_id = $1 AND customer_id = $2 FOR UPDATE",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_optional(tx.conn())
    .await?;
    let before = before.ok_or(IdentityError::Unknown)?;
    sqlx::query(
        "UPDATE identity.customer
         SET sealed_name = $3, phone_index = $4, sealed_phone = $5, marketing_consent = $6
         WHERE tenant_id = $1 AND customer_id = $2",
    )
    .bind(tenant.0)
    .bind(id.0)
    .bind(keys.seal(NAME, name.as_bytes())?)
    .bind(phone.map(|p| p.index(&keys)).transpose()?)
    .bind(
        phone
            .map(|p| keys.seal(PHONE, p.as_str().as_bytes()))
            .transpose()?,
    )
    .bind(marketing_consent)
    .execute(tx.conn())
    .await?;
    if before != marketing_consent {
        sqlx::query(
            "INSERT INTO identity.consent (tenant_id, customer_id, given, wording)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(tenant.0)
        .bind(id.0)
        .bind(marketing_consent)
        .bind(CONSENT_WORDING)
        .execute(tx.conn())
        .await?;
    }
    get(tx, vault, id).await
}

// ------------------------------------------------------------------- addresses

pub async fn addresses(
    tx: &mut TenantTx,
    vault: &Vault,
    id: CustomerId,
) -> Result<Vec<(Uuid, Address)>, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let rows: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT address_id, sealed_address FROM identity.address
         WHERE tenant_id = $1 AND customer_id = $2 ORDER BY address_id",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter()
        .map(|(address_id, sealed)| {
            let plain = keys.open(ADDRESS, &sealed)?;
            let address = serde_json::from_slice(&plain).map_err(|_| VaultError::CannotOpen)?;
            Ok((address_id, address))
        })
        .collect()
}

/// Adds or replaces an address under an id that the caller chose.
pub async fn put_address(
    tx: &mut TenantTx,
    vault: &Vault,
    id: CustomerId,
    address_id: Uuid,
    address: &Address,
) -> Result<(), IdentityError> {
    let tenant = tx.tenant();
    let known: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM identity.customer
         WHERE tenant_id = $1 AND customer_id = $2 FOR UPDATE",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_optional(tx.conn())
    .await?;
    known.ok_or(IdentityError::Unknown)?;
    let others: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM identity.address
         WHERE tenant_id = $1 AND customer_id = $2 AND address_id <> $3",
    )
    .bind(tenant.0)
    .bind(id.0)
    .bind(address_id)
    .fetch_one(tx.conn())
    .await?;
    if others >= MAX_ADDRESSES {
        return Err(IdentityError::TooManyAddresses);
    }
    let plain = serde_json::to_vec(address)
        .map_err(|_| IdentityError::Invalid("the address is not valid"))?;
    sqlx::query(
        "INSERT INTO identity.address (tenant_id, customer_id, address_id, sealed_address)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (tenant_id, customer_id, address_id)
         DO UPDATE SET sealed_address = EXCLUDED.sealed_address",
    )
    .bind(tenant.0)
    .bind(id.0)
    .bind(address_id)
    .bind(vault.tenant(tenant).seal(ADDRESS, &plain)?)
    .execute(tx.conn())
    .await?;
    Ok(())
}

pub async fn delete_address(
    tx: &mut TenantTx,
    id: CustomerId,
    address_id: Uuid,
) -> Result<(), IdentityError> {
    let tenant = tx.tenant().0;
    let gone = sqlx::query(
        "DELETE FROM identity.address
         WHERE tenant_id = $1 AND customer_id = $2 AND address_id = $3",
    )
    .bind(tenant)
    .bind(id.0)
    .bind(address_id)
    .execute(tx.conn())
    .await?;
    if gone.rows_affected() == 1 {
        Ok(())
    } else {
        Err(IdentityError::Unknown)
    }
}

// ----------------------------------------------------------- export and erasure

fn at(time: OffsetDateTime) -> Value {
    time.format(&Rfc3339).map_or(Value::Null, Value::String)
}

/// Everything this module holds about one person.
pub async fn export(
    tx: &mut TenantTx,
    vault: &Vault,
    id: CustomerId,
) -> Result<Value, IdentityError> {
    let tenant = tx.tenant().0;
    let person = get(tx, vault, id).await?;
    let consents: Vec<(bool, String, OffsetDateTime)> = sqlx::query_as(
        "SELECT given, wording, at FROM identity.consent
         WHERE tenant_id = $1 AND customer_id = $2 ORDER BY consent_id",
    )
    .bind(tenant)
    .bind(id.0)
    .fetch_all(tx.conn())
    .await?;
    let sessions: Vec<(OffsetDateTime, OffsetDateTime)> = sqlx::query_as(
        "SELECT last_seen_at, expires_at FROM identity.customer_session
         WHERE tenant_id = $1 AND customer_id = $2 ORDER BY expires_at",
    )
    .bind(tenant)
    .bind(id.0)
    .fetch_all(tx.conn())
    .await?;
    let hosts: Vec<OffsetDateTime> = sqlx::query_scalar(
        "SELECT created_at FROM identity.host_user
         WHERE tenant_id = $1 AND customer_id = $2 ORDER BY created_at",
    )
    .bind(tenant)
    .bind(id.0)
    .fetch_all(tx.conn())
    .await?;
    let hosts: Vec<Value> = hosts
        .into_iter()
        .map(|since| json!({ "linked_at": at(since) }))
        .collect();
    let google: Vec<OffsetDateTime> = sqlx::query_scalar(
        "SELECT created_at FROM identity.google_customer WHERE tenant_id = $1 AND customer_id = $2",
    )
    .bind(tenant)
    .bind(id.0)
    .fetch_all(tx.conn())
    .await?;
    let google: Vec<Value> = google
        .into_iter()
        .map(|since| json!({ "linked_at": at(since) }))
        .collect();
    let addresses: Vec<Value> = addresses(tx, vault, id)
        .await?
        .into_iter()
        .map(|(address_id, address)| json!({ "id": address_id, "address": address }))
        .collect();
    let consents: Vec<Value> = consents
        .into_iter()
        .map(|(given, wording, when)| json!({ "given": given, "wording": wording, "at": at(when) }))
        .collect();
    let sessions: Vec<Value> = sessions
        .into_iter()
        .map(|(seen, ends)| json!({ "last_seen_at": at(seen), "expires_at": at(ends) }))
        .collect();
    Ok(json!({
        "profile": {
            "id": person.id.0, "email": person.email, "name": person.name, "phone": person.phone,
            "marketing_consent": person.marketing_consent, "created_at": at(person.created_at),
        },
        "addresses": addresses,
        "marketing_consent_history": consents,
        "sessions": sessions,
        "host_accounts": hosts,
        "google_accounts": google,
    }))
}

/// Forgets a person: account, addresses, sessions, codes, consent and waiting mail.
/// Other modules erase their part in the same transaction, before this. What tax
/// law needs stays in the orders, which name nobody by themselves.
pub async fn erase(tx: &mut TenantTx, vault: &Vault, id: CustomerId) -> Result<(), IdentityError> {
    let tenant = tx.tenant();
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT sealed_email FROM identity.customer
         WHERE tenant_id = $1 AND customer_id = $2 FOR UPDATE",
    )
    .bind(tenant.0)
    .bind(id.0)
    .fetch_optional(tx.conn())
    .await?;
    let sealed = sealed.ok_or(IdentityError::Unknown)?;
    let keys = vault.tenant(tenant);
    let index = Email::parse(&open_text(&keys, EMAIL, &sealed)?)?.index(&keys)?;
    for sql in [
        "DELETE FROM identity.customer_session WHERE tenant_id = $1 AND customer_id = $2",
        "DELETE FROM identity.host_user WHERE tenant_id = $1 AND customer_id = $2",
        "DELETE FROM identity.google_customer WHERE tenant_id = $1 AND customer_id = $2",
        "DELETE FROM identity.address WHERE tenant_id = $1 AND customer_id = $2",
        "DELETE FROM identity.consent WHERE tenant_id = $1 AND customer_id = $2",
        "DELETE FROM identity.customer WHERE tenant_id = $1 AND customer_id = $2",
    ] {
        sqlx::query(sql)
            .bind(tenant.0)
            .bind(id.0)
            .execute(tx.conn())
            .await?;
    }
    for sql in [
        "DELETE FROM identity.customer_code WHERE tenant_id = $1 AND email_index = $2",
        "DELETE FROM identity.google_flow WHERE tenant_id = $1 AND email_index = $2",
        "DELETE FROM identity.mail WHERE tenant_id = $1 AND recipient_index = $2",
    ] {
        sqlx::query(sql)
            .bind(tenant.0)
            .bind(&index)
            .execute(tx.conn())
            .await?;
    }
    Ok(())
}

/// Deletes sessions, codes and invitations that have ended, staff's and customers',
/// for the worker. Returns how many.
pub async fn sweep(tx: &mut TenantTx) -> Result<u64, IdentityError> {
    let tenant = tx.tenant().0;
    let mut gone = 0;
    for sql in [
        "DELETE FROM identity.staff_session WHERE tenant_id = $1
             AND (expires_at <= now() OR last_seen_at <= now() - interval '2 hours')",
        "DELETE FROM identity.customer_session WHERE tenant_id = $1 AND expires_at <= now()",
        "DELETE FROM identity.customer_code WHERE tenant_id = $1 AND expires_at <= now()",
        "DELETE FROM identity.host_token WHERE tenant_id = $1 AND expires_at <= now()",
        "DELETE FROM identity.google_flow WHERE tenant_id = $1 AND expires_at <= now()",
        "DELETE FROM identity.invite WHERE tenant_id = $1 AND expires_at <= now()",
    ] {
        let done = sqlx::query(sql).bind(tenant).execute(tx.conn()).await?;
        gone += done.rows_affected();
    }
    Ok(gone)
}
