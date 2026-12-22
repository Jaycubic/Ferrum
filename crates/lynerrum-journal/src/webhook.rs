// SPDX-License-Identifier: AGPL-3.0-only
//! Telling other systems what happened.
//!
//! Every delivery is a POST with these headers:
//!
//! ```text
//! lynerrum-event-id: <the same for every attempt; use it to drop repeats>
//! lynerrum-signature: t=<unix seconds>,v1=<hex HMAC-SHA256(secret, "<t>.<body>")>
//! ```
//!
//! The receiver computes the HMAC over the raw body with the secret as it was
//! shown, compares in constant time, and refuses a `t` older than five minutes. Any
//! answer from 200 to 299 within ten seconds counts as received.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lynerrum_db::TenantTx;
use lynerrum_net::{Call, Client, Method, NetError};
use lynerrum_vault::{TenantVault, VaultError};
use ring::hmac;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::chain::{hex, time_text};
use crate::{Data, JournalError, Kind, append};

pub const MAX_WEBHOOKS: i64 = 20;
/// After this many failed attempts, about a day and a half, a delivery is given up.
const MAX_TRIES: i32 = 14;
const PURPOSE: &str = "journal.webhook";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Webhook {
    pub id: Uuid,
    pub url: String,
    pub events: Vec<String>,
    pub active: bool,
    pub last_status: Option<i32>,
    /// Failed attempts since the last one that worked.
    pub failures: i32,
}

type Row = (Uuid, String, Vec<String>, bool, Option<i32>, i32);

fn to_webhook((id, url, events, active, last_status, failures): Row) -> Webhook {
    Webhook {
        id,
        url,
        events,
        active,
        last_status,
        failures,
    }
}

fn check(client: &Client, url: &str, events: &[String]) -> Result<(), JournalError> {
    client.check_url(url)?;
    let known = events.iter().all(|e| Kind::public(e).is_some());
    let repeated = events
        .iter()
        .enumerate()
        .any(|(i, e)| events[..i].contains(e));
    if events.is_empty() || !known || repeated {
        return Err(JournalError::BadEvents);
    }
    Ok(())
}

/// Adds a webhook and returns it with its secret, which cannot be read again.
pub async fn create(
    tx: &mut TenantTx,
    vault: &TenantVault,
    client: &Client,
    url: &str,
    events: &[String],
    actor: Option<Uuid>,
) -> Result<(Webhook, String), JournalError> {
    check(client, url, events)?;
    let tenant = tx.tenant().0;
    // One at a time, so that the limit holds.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('journal.webhook:' || $1::text, 0))",
    )
    .bind(tenant)
    .execute(tx.conn())
    .await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM journal.webhook WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(tx.conn())
            .await?;
    if count >= MAX_WEBHOOKS {
        return Err(JournalError::TooManyWebhooks);
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| VaultError::Crypto)?;
    let secret = format!("whsec_{}", URL_SAFE_NO_PAD.encode(bytes));
    let row: Row = sqlx::query_as(
        "INSERT INTO journal.webhook (tenant_id, webhook_id, url, events, secret_sealed)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING webhook_id, url, events, active, last_status, failures",
    )
    .bind(tenant)
    .bind(Uuid::now_v7())
    .bind(url)
    .bind(events)
    .bind(vault.seal(PURPOSE, secret.as_bytes())?)
    .fetch_one(tx.conn())
    .await?;
    changed(tx, row.0, "created", actor).await?;
    Ok((to_webhook(row), secret))
}

async fn changed(
    tx: &mut TenantTx,
    id: Uuid,
    change: &'static str,
    actor: Option<Uuid>,
) -> Result<(), JournalError> {
    let data = Data::new()
        .maybe_id("staff_id", actor)
        .word("change", change);
    append(tx, Kind::WebhookChanged, id, data).await
}

pub async fn list(tx: &mut TenantTx) -> Result<Vec<Webhook>, JournalError> {
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT webhook_id, url, events, active, last_status, failures FROM journal.webhook
         WHERE tenant_id = $1 ORDER BY webhook_id",
    )
    .bind(tenant)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().map(to_webhook).collect())
}

/// Changes a webhook. The secret stays the same.
pub async fn update(
    tx: &mut TenantTx,
    client: &Client,
    id: Uuid,
    url: &str,
    events: &[String],
    active: bool,
    actor: Option<Uuid>,
) -> Result<Webhook, JournalError> {
    check(client, url, events)?;
    let tenant = tx.tenant().0;
    let row: Option<Row> = sqlx::query_as(
        "UPDATE journal.webhook SET url = $3, events = $4, active = $5, failures = 0
         WHERE tenant_id = $1 AND webhook_id = $2
         RETURNING webhook_id, url, events, active, last_status, failures",
    )
    .bind(tenant)
    .bind(id)
    .bind(url)
    .bind(events)
    .bind(active)
    .fetch_optional(tx.conn())
    .await?;
    let webhook = row.map(to_webhook).ok_or(JournalError::UnknownWebhook)?;
    changed(tx, id, "updated", actor).await?;
    Ok(webhook)
}

/// Deletes a webhook, its secret and its log.
pub async fn delete(tx: &mut TenantTx, id: Uuid, actor: Option<Uuid>) -> Result<(), JournalError> {
    let tenant = tx.tenant().0;
    let deleted =
        sqlx::query("DELETE FROM journal.webhook WHERE tenant_id = $1 AND webhook_id = $2")
            .bind(tenant)
            .bind(id)
            .execute(tx.conn())
            .await?;
    if deleted.rows_affected() == 0 {
        return Err(JournalError::UnknownWebhook);
    }
    changed(tx, id, "deleted", actor).await
}

/// Queues a message of kind `webhook.test` and returns the id of its delivery. The
/// worker sends it: the server itself never calls an address that staff typed.
pub async fn queue_test(tx: &mut TenantTx, id: Uuid) -> Result<Uuid, JournalError> {
    let tenant = tx.tenant().0;
    let active: Option<bool> = sqlx::query_scalar(
        "SELECT active FROM journal.webhook WHERE tenant_id = $1 AND webhook_id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    match active {
        None => return Err(JournalError::UnknownWebhook),
        Some(false) => return Err(JournalError::Inactive),
        Some(true) => {}
    }
    let delivery = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal.delivery (tenant_id, delivery_id, webhook_id) VALUES ($1, $2, $3)",
    )
    .bind(tenant)
    .bind(delivery)
    .bind(id)
    .execute(tx.conn())
    .await?;
    Ok(delivery)
}

/// One line of the delivery log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub id: Uuid,
    /// `webhook.test` for a test.
    pub kind: String,
    /// `queued`, `done` or `dead`.
    pub state: String,
    pub tries: i32,
    pub last_status: Option<i32>,
    pub last_error: Option<String>,
    pub created_at: OffsetDateTime,
    pub next_try_at: Option<OffsetDateTime>,
}

/// The newest deliveries of a webhook first, those before `before` if given.
pub async fn deliveries(
    tx: &mut TenantTx,
    webhook: Uuid,
    before: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Delivery>, JournalError> {
    type Row = (
        Uuid,
        String,
        String,
        i32,
        Option<i32>,
        Option<String>,
        OffsetDateTime,
        Option<OffsetDateTime>,
    );
    let tenant = tx.tenant().0;
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM journal.webhook WHERE tenant_id = $1 AND webhook_id = $2)",
    )
    .bind(tenant)
    .bind(webhook)
    .fetch_one(tx.conn())
    .await?;
    if !known {
        return Err(JournalError::UnknownWebhook);
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT d.delivery_id, COALESCE(e.kind, 'webhook.test'), d.state, d.tries, d.last_status,
                d.last_error, d.created_at,
                CASE WHEN d.state = 'queued' THEN d.next_try_at END
         FROM journal.delivery AS d
         LEFT JOIN journal.event AS e ON e.tenant_id = d.tenant_id AND e.position = d.position
         WHERE d.tenant_id = $1 AND d.webhook_id = $2
           AND ($3::uuid IS NULL OR d.delivery_id < $3)
         ORDER BY d.delivery_id DESC
         LIMIT $4",
    )
    .bind(tenant)
    .bind(webhook)
    .bind(before)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let delivery =
        |(id, kind, state, tries, last_status, last_error, created_at, next_try_at)| Delivery {
            id,
            kind,
            state,
            tries,
            last_status,
            last_error,
            created_at,
            next_try_at,
        };
    Ok(rows.into_iter().map(delivery).collect())
}

/// A message ready to send. It has no `Debug`, because it holds the secret.
#[derive(Clone)]
pub struct Message {
    pub delivery: Uuid,
    webhook: Uuid,
    tries: i32,
    url: String,
    secret: Vec<u8>,
    body: String,
}

/// Takes up to `limit` deliveries that are due. The wait after an attempt is 30
/// seconds, then twice as long each time, up to 6 hours. Each is put off until its next
/// attempt at once, so another worker leaves it alone and a crash only delays it.
/// Commit before sending.
pub async fn claim(
    tx: &mut TenantTx,
    vault: &TenantVault,
    limit: i64,
) -> Result<Vec<Message>, JournalError> {
    type Row = (
        Uuid,
        Uuid,
        i32,
        String,
        Vec<u8>,
        Option<String>,
        Option<Uuid>,
        Option<Value>,
        OffsetDateTime,
    );
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "WITH due AS MATERIALIZED (
             SELECT d.delivery_id FROM journal.delivery AS d
             WHERE d.tenant_id = $1 AND d.state = 'queued' AND d.next_try_at <= now()
               AND EXISTS (
                   SELECT FROM journal.webhook AS w
                   WHERE w.tenant_id = $1 AND w.webhook_id = d.webhook_id AND w.active
               )
             ORDER BY d.next_try_at
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         ), taken AS (
             UPDATE journal.delivery AS d
             SET tries = d.tries + 1,
                 next_try_at = now() + make_interval(secs => LEAST(21600, 30 * (1 << LEAST(d.tries, 10))))
             FROM due
             WHERE d.tenant_id = $1 AND d.delivery_id = due.delivery_id AND d.state = 'queued'
             RETURNING d.delivery_id, d.webhook_id, d.tries, d.position, d.created_at
         )
         SELECT t.delivery_id, t.webhook_id, t.tries, w.url, w.secret_sealed,
                e.kind, e.entity_id, e.data, COALESCE(e.at, t.created_at)
         FROM taken AS t
         JOIN journal.webhook AS w ON w.tenant_id = $1 AND w.webhook_id = t.webhook_id
         LEFT JOIN journal.event AS e ON e.tenant_id = $1 AND e.position = t.position",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter()
        .map(
            |(delivery, webhook, tries, url, sealed, kind, entity, data, at)| {
                // Each webhook has its own delivery of an event, so the delivery's
                // id serves the receiver as the event's.
                let body = json!({
                    "id": delivery,
                    "kind": kind.as_deref().unwrap_or("webhook.test"),
                    "at": time_text(at),
                    "entity_id": entity,
                    "data": data.unwrap_or_else(|| json!({})),
                });
                Ok(Message {
                    delivery,
                    webhook,
                    tries,
                    url,
                    secret: vault.open(PURPOSE, &sealed)?,
                    body: body.to_string(),
                })
            },
        )
        .collect()
}

/// The value of the `lynerrum-signature` header.
#[must_use]
pub fn signature(secret: &[u8], unix_seconds: i64, body: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let tag = hmac::sign(&key, format!("{unix_seconds}.{body}").as_bytes());
    format!("t={unix_seconds},v1={}", hex(tag.as_ref()))
}

/// Sends one message. Never call it inside a transaction.
pub async fn send(client: &Client, message: &Message) -> Result<u16, NetError> {
    let url = client.check_url(&message.url)?;
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let call = Call {
        method: Method::Post,
        url: &url,
        headers: vec![
            ("content-type", "application/json".to_owned()),
            ("lynerrum-event-id", message.delivery.to_string()),
            (
                "lynerrum-signature",
                signature(&message.secret, now, &message.body),
            ),
        ],
        body: message.body.clone().into_bytes(),
        // Nothing in the answer matters, so nothing is read or kept.
        max_answer: 0,
    };
    Ok(client.send(call).await?.status)
}

/// Writes down how an attempt went. Returns whether the message arrived.
pub async fn record(
    tx: &mut TenantTx,
    message: &Message,
    result: Result<u16, NetError>,
) -> Result<bool, JournalError> {
    let tenant = tx.tenant().0;
    let (status, error) = match result {
        Ok(status) => (Some(i32::from(status)), None),
        Err(error) => (None, Some(error.code())),
    };
    let arrived = status.is_some_and(|s| (200..300).contains(&s));
    sqlx::query(
        "UPDATE journal.webhook
         SET last_status = $3, failures = CASE WHEN $4 THEN 0 ELSE failures + 1 END
         WHERE tenant_id = $1 AND webhook_id = $2",
    )
    .bind(tenant)
    .bind(message.webhook)
    .bind(status)
    .bind(arrived)
    .execute(tx.conn())
    .await?;
    let state = if arrived {
        "done"
    } else if message.tries >= MAX_TRIES {
        "dead"
    } else {
        "queued"
    };
    // A later attempt may have been claimed meanwhile; then its result counts. But
    // a message that arrived has arrived.
    sqlx::query(
        "UPDATE journal.delivery
         SET state = $4, last_status = $5, last_error = $6,
             ended_at = CASE WHEN $4 <> 'queued' THEN now() END
         WHERE tenant_id = $1 AND delivery_id = $2 AND state = 'queued' AND (tries = $3 OR $7)",
    )
    .bind(tenant)
    .bind(message.delivery)
    .bind(message.tries)
    .bind(state)
    .bind(status)
    .bind(error)
    .bind(arrived)
    .execute(tx.conn())
    .await?;
    Ok(arrived)
}

/// Deletes up to `limit` finished deliveries older than `keep`. Returns how many.
pub async fn purge(tx: &mut TenantTx, keep: Duration, limit: i64) -> Result<u64, JournalError> {
    let tenant = tx.tenant().0;
    let deleted = sqlx::query(
        "DELETE FROM journal.delivery
         WHERE tenant_id = $1 AND delivery_id = ANY (ARRAY(
             SELECT delivery_id FROM journal.delivery
             WHERE tenant_id = $1 AND state <> 'queued'
               AND ended_at <= now() - make_interval(secs => $2)
             ORDER BY ended_at
             LIMIT $3
         ))",
    )
    .bind(tenant)
    .bind(keep.as_secs_f64())
    .bind(limit)
    .execute(tx.conn())
    .await?;
    Ok(deleted.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_is_the_documented_one() {
        // echo -n '1700000000.{}' | openssl dgst -sha256 -hmac whsec_test
        let expected =
            "t=1700000000,v1=35495024f4ef3f94e5a93e22221544c4b75e9a42300cd965ab81cb85cd994e91";
        assert_eq!(signature(b"whsec_test", 1_700_000_000, "{}"), expected);
    }
}
