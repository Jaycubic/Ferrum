// SPDX-License-Identifier: AGPL-3.0-only
//! Mail waits in the database, in the transaction that caused it, and the worker
//! sends it. A crash between sending and deleting sends a mail twice, never not at
//! all.

use lynerrum_db::TenantTx;
use lynerrum_vault::Vault;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Email, IdentityError};

const SEALED: &str = "identity.mail";
/// After this many tries, over about a day, a mail is given up.
const MAX_ATTEMPTS: i32 = 8;

#[derive(Serialize, Deserialize)]
struct Content {
    to: String,
    subject: String,
    text: String,
}

/// A mail to send now. It has no `Debug`, because it may hold a sign-in code.
pub struct Mail {
    pub id: Uuid,
    pub to: String,
    pub subject: String,
    pub text: String,
}

/// Leaves a mail for the worker. It is sent only if the transaction commits.
pub async fn queue_mail(
    tx: &mut TenantTx,
    vault: &Vault,
    to: &str,
    subject: &str,
    text: &str,
) -> Result<(), IdentityError> {
    let to = Email::parse(to)?;
    // A line break here could add headers of a stranger's choice.
    if subject.is_empty() || subject.len() > 300 || subject.chars().any(char::is_control) {
        return Err(IdentityError::Invalid("the subject must be one line"));
    }
    let tenant = tx.tenant();
    let vault = vault.tenant(tenant);
    let index = to.index(&vault)?;
    let content = Content {
        to: to.as_str().to_owned(),
        subject: subject.to_owned(),
        text: text.to_owned(),
    };
    let content = serde_json::to_vec(&content)
        .map_err(|_| IdentityError::Invalid("the text is not valid"))?;
    sqlx::query(
        "INSERT INTO identity.mail (tenant_id, recipient_index, sealed_mail) VALUES ($1, $2, $3)",
    )
    .bind(tenant.0)
    .bind(index)
    .bind(vault.seal(SEALED, &content)?)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Takes the next mail that is due, for the worker. Commit, send it, and then call
/// [`sent`]. If that does not happen, it is due again after a while, each time a
/// longer one.
pub async fn next(tx: &mut TenantTx, vault: &Vault) -> Result<Option<Mail>, IdentityError> {
    let tenant = tx.tenant();
    let row: Option<(Uuid, Vec<u8>)> = sqlx::query_as(
        "UPDATE identity.mail SET attempts = attempts + 1,
             next_try_at = now()
                 + make_interval(mins => (ARRAY[2, 5, 15, 60, 240])[least(attempts + 1, 5)])
         WHERE tenant_id = $1 AND mail_id = (
             SELECT mail_id FROM identity.mail
             WHERE tenant_id = $1 AND next_try_at <= now() AND attempts < $2
             ORDER BY next_try_at LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         RETURNING mail_id, sealed_mail",
    )
    .bind(tenant.0)
    .bind(MAX_ATTEMPTS)
    .fetch_optional(tx.conn())
    .await?;
    let Some((id, sealed)) = row else {
        return Ok(None);
    };
    let content = vault.tenant(tenant).open(SEALED, &sealed)?;
    let content: Content =
        serde_json::from_slice(&content).map_err(|_| lynerrum_vault::VaultError::CannotOpen)?;
    Ok(Some(Mail {
        id,
        to: content.to,
        subject: content.subject,
        text: content.text,
    }))
}

/// How many mails wait to be sent.
pub async fn waiting(tx: &mut TenantTx) -> Result<i64, IdentityError> {
    let tenant = tx.tenant().0;
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM identity.mail WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(tx.conn())
            .await?,
    )
}

/// Forgets a mail that was sent.
pub async fn sent(tx: &mut TenantTx, id: Uuid) -> Result<(), IdentityError> {
    let tenant = tx.tenant().0;
    sqlx::query("DELETE FROM identity.mail WHERE tenant_id = $1 AND mail_id = $2")
        .bind(tenant)
        .bind(id)
        .execute(tx.conn())
        .await?;
    Ok(())
}

/// Deletes mail that could not be sent, and returns how many.
pub async fn give_up(tx: &mut TenantTx) -> Result<u64, IdentityError> {
    let tenant = tx.tenant().0;
    let gone = sqlx::query(
        "DELETE FROM identity.mail
         WHERE tenant_id = $1 AND attempts >= $2 AND next_try_at <= now()",
    )
    .bind(tenant)
    .bind(MAX_ATTEMPTS)
    .execute(tx.conn())
    .await?;
    Ok(gone.rows_affected())
}
