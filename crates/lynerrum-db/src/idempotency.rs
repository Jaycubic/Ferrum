// SPDX-License-Identifier: AGPL-3.0-only
//! Makes a repeated request safe.
//!
//! Call [`begin`], do the work, then [`finish`], all in one transaction. If the
//! work fails the record goes with it, so the caller may try again.

use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::{DbError, TenantTx};

/// A caller's name for one attempt: 8 to 128 visible ASCII characters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let valid = (8..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic());
        valid.then(|| Self(s.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An answer given earlier.
#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    pub status: u16,
    pub body: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Begin {
    /// First time: do the work, then call [`finish`].
    Fresh,
    /// Already done: send this answer again.
    Replay(Stored),
    /// The key was used for a different request.
    Mismatch,
}

/// Claims a key. If an identical request is running, this waits for it, and gives
/// [`DbError::Busy`] if it takes longer than the lock timeout.
pub async fn begin(
    tx: &mut TenantTx,
    op: &'static str,
    key: &IdempotencyKey,
    request: &[u8],
) -> Result<Begin, DbError> {
    let tenant = tx.tenant().0;
    let hash = Sha256::digest(request).to_vec();
    let inserted = sqlx::query(
        "INSERT INTO platform.idempotency (tenant_id, op, key, request_hash)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(op)
    .bind(&key.0)
    .bind(&hash)
    .execute(tx.conn())
    .await?;
    if inserted.rows_affected() == 1 {
        return Ok(Begin::Fresh);
    }

    let row: Option<(Vec<u8>, Option<i32>, Option<serde_json::Value>)> = sqlx::query_as(
        "SELECT request_hash, status, body FROM platform.idempotency
         WHERE tenant_id = $1 AND op = $2 AND key = $3",
    )
    .bind(tenant)
    .bind(op)
    .bind(&key.0)
    .fetch_optional(tx.conn())
    .await?;
    match row {
        Some((earlier, _, _)) if earlier != hash => Ok(Begin::Mismatch),
        Some((_, Some(status), Some(body))) => Ok(Begin::Replay(Stored {
            status: u16::try_from(status).map_err(|e| sqlx::Error::Decode(Box::new(e)))?,
            body,
        })),
        // Purged a moment ago, or committed without an answer. Neither is safe to
        // run again right now.
        _ => Err(DbError::Busy),
    }
}

/// Records the answer to give if the request is repeated.
pub async fn finish(
    tx: &mut TenantTx,
    op: &'static str,
    key: &IdempotencyKey,
    stored: &Stored,
) -> Result<(), DbError> {
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE platform.idempotency SET status = $4, body = $5
         WHERE tenant_id = $1 AND op = $2 AND key = $3",
    )
    .bind(tenant)
    .bind(op)
    .bind(&key.0)
    .bind(i32::from(stored.status))
    .bind(&stored.body)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Deletes up to `limit` of this tenant's records older than `older_than`, the
/// oldest first. Returns how many. Commit between calls, so that a long backlog
/// shrinks even if a later call fails.
pub async fn purge(tx: &mut TenantTx, older_than: Duration, limit: i64) -> Result<u64, DbError> {
    let tenant = tx.tenant().0;
    // now(), unlike clock_timestamp(), can be looked up in the index. An array of row
    // addresses is read directly, whatever PostgreSQL expects the table's size to be.
    let deleted = sqlx::query(
        "DELETE FROM platform.idempotency
         WHERE tenant_id = $1 AND ctid = ANY (ARRAY(
             SELECT ctid FROM platform.idempotency
             WHERE tenant_id = $1 AND created_at <= now() - make_interval(secs => $2)
             ORDER BY created_at
             LIMIT $3
         ))",
    )
    .bind(tenant)
    .bind(older_than.as_secs_f64())
    .bind(limit)
    .execute(tx.conn())
    .await?;
    Ok(deleted.rows_affected())
}
