// SPDX-License-Identifier: AGPL-3.0-only
//! Customers whom another application signs in.
//!
//! A host knows its user by its own id, the subject. The email address it adds is
//! only a claim, because many applications never check one. So the address alone
//! opens no account that exists, unless the shop has said that it trusts its host.

use lynerrum_db::TenantTx;
use lynerrum_vault::{TenantVault, Vault};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::customer::{self, EMAIL, NAME};
use crate::{CustomerId, Email, IdentityError, Token};

const SUBJECT: &str = "identity.host.subject";
const TOKEN: &str = "identity.host.token";
/// A host can sign its user in again at any time, so these sessions are short.
pub const SESSION_HOURS: i32 = 12;

/// What the host's server says about its user. It has no `Debug`, because it names a
/// person.
pub struct HostClaim<'a> {
    pub subject: &'a str,
    pub email: &'a Email,
    pub name: &'a str,
}

/// The token that carried the claim, and when it ends.
pub struct Voucher<'a> {
    pub token: &'a str,
    pub expires_at: OffsetDateTime,
}

pub enum HostSignIn {
    Done(CustomerId, Token),
    /// The address has an account that this subject does not own yet. Nothing was
    /// changed, so the same token can come again with a code mailed to the address.
    CodeRequired,
    /// Commit, or the attempt is not counted. The token stays good.
    WrongCode,
    /// The token was used before.
    Used,
}

/// Signs a host's user in. The caller has opened the token, and so knows that this
/// shop made it. Roll back unless it answers `Done` or `WrongCode`.
pub async fn sign_in(
    tx: &mut TenantTx,
    vault: &Vault,
    claim: &HostClaim<'_>,
    voucher: &Voucher<'_>,
    code: Option<&str>,
    old: Option<&Token>,
) -> Result<HostSignIn, IdentityError> {
    let tenant = tx.tenant();
    let keys = vault.tenant(tenant);
    let subject = keys.index(SUBJECT, claim.subject.as_bytes())?.to_vec();
    let known = match linked(tx, &subject).await? {
        Some(id) => Some(id),
        None => match create(tx, &keys, claim).await? {
            Some(id) => {
                let proven = trusts_email(tx).await?;
                link(tx, &subject, id, proven).await?;
                Some(id)
            }
            // The same subject may have made it a moment ago.
            None => linked(tx, &subject).await?,
        },
    };
    let id = match known {
        Some(id) => id,
        None if trusts_email(tx).await? => {
            let id = customer::find_or_create(tx, vault, claim.email, "").await?;
            link(tx, &subject, id, true).await?;
            id
        }
        None => {
            let Some(code) = code else {
                return Ok(HostSignIn::CodeRequired);
            };
            if !customer::redeem(tx, &keys, claim.email, code).await? {
                return Ok(HostSignIn::WrongCode);
            }
            let id = customer::find_or_create(tx, vault, claim.email, "").await?;
            link(tx, &subject, id, true).await?;
            id
        }
    };
    // Last, so that only a sign-in uses the token up. The same token at the same
    // moment waits here for the other.
    let unused = sqlx::query(
        "INSERT INTO identity.host_token (tenant_id, token_hash, expires_at)
         VALUES ($1, $2, $3) ON CONFLICT (tenant_id, token_hash) DO NOTHING",
    )
    .bind(tenant.0)
    .bind(keys.index(TOKEN, voucher.token.as_bytes())?.to_vec())
    .bind(voucher.expires_at)
    .execute(tx.conn())
    .await?;
    if unused.rows_affected() == 0 {
        return Ok(HostSignIn::Used);
    }
    if let Some(old) = old {
        customer::close_session(tx, vault, old).await?;
    }
    let token = customer::open_session_for(tx, vault, id, SESSION_HOURS).await?;
    Ok(HostSignIn::Done(id, token))
}

async fn linked(tx: &mut TenantTx, subject: &[u8]) -> Result<Option<CustomerId>, IdentityError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT customer_id FROM identity.host_user WHERE tenant_id = $1 AND subject_index = $2",
    )
    .bind(tx.tenant().0)
    .bind(subject)
    .fetch_optional(tx.conn())
    .await?;
    Ok(id.map(CustomerId))
}

async fn link(
    tx: &mut TenantTx,
    subject: &[u8],
    id: CustomerId,
    proven: bool,
) -> Result<(), IdentityError> {
    sqlx::query(
        "INSERT INTO identity.host_user (tenant_id, subject_index, customer_id, proven)
         VALUES ($1, $2, $3, $4) ON CONFLICT (tenant_id, subject_index) DO NOTHING",
    )
    .bind(tx.tenant().0)
    .bind(subject)
    .bind(id.0)
    .bind(proven)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// A new customer, or `None` if the address has one.
async fn create(
    tx: &mut TenantTx,
    keys: &TenantVault,
    claim: &HostClaim<'_>,
) -> Result<Option<CustomerId>, IdentityError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO identity.customer
             (tenant_id, customer_id, email_index, sealed_email, sealed_name)
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (tenant_id, email_index) DO NOTHING
         RETURNING customer_id",
    )
    .bind(tx.tenant().0)
    .bind(Uuid::now_v7())
    .bind(claim.email.index(keys)?)
    .bind(keys.seal(EMAIL, claim.email.as_str().as_bytes())?)
    .bind(keys.seal(NAME, claim.name.as_bytes())?)
    .fetch_optional(tx.conn())
    .await?;
    Ok(id.map(CustomerId))
}

/// Whether the shop believes the email addresses that its host sends.
pub async fn trusts_email(tx: &mut TenantTx) -> Result<bool, IdentityError> {
    let trusts: Option<bool> =
        sqlx::query_scalar("SELECT trust_email FROM identity.host_setting WHERE tenant_id = $1")
            .bind(tx.tenant().0)
            .fetch_optional(tx.conn())
            .await?;
    Ok(trusts.unwrap_or(false))
}

pub async fn set_trusts_email(tx: &mut TenantTx, trust: bool) -> Result<(), IdentityError> {
    sqlx::query(
        "INSERT INTO identity.host_setting (tenant_id, trust_email) VALUES ($1, $2)
         ON CONFLICT (tenant_id) DO UPDATE SET trust_email = EXCLUDED.trust_email",
    )
    .bind(tx.tenant().0)
    .bind(trust)
    .execute(tx.conn())
    .await?;
    Ok(())
}
