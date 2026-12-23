// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::{DbError, TenantTx};
use lynerrum_vault::TenantVault;
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::chain::{self, Checker, Event, Hash, Header, Record, Seal, SealParts};
use crate::{Data, JournalError, Kind};

const SIGNER: &str = "journal";

/// Records that something happened, in the transaction that makes it happen.
/// `entity` is what it happened to, such as the order.
pub async fn append(
    tx: &mut TenantTx,
    kind: Kind,
    entity: Uuid,
    data: Data,
) -> Result<(), JournalError> {
    let data = data.finish()?;
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO journal.event (tenant_id, kind, entity_id, data) VALUES ($1, $2, $3, $4)",
    )
    .bind(tenant)
    .bind(kind.as_str())
    .bind(entity)
    .bind(data)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Counts for the platform operator: orders placed in the last 30 days, events that
/// wait for a seal, and webhook deliveries that are due.
pub async fn usage(tx: &mut TenantTx) -> Result<(i64, i64, i64), JournalError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT (SELECT count(*) FROM journal.event
                 WHERE tenant_id = $1 AND kind = 'order.placed'
                   AND at > now() - interval '30 days'),
                (SELECT count(*) FROM journal.event WHERE tenant_id = $1 AND seq IS NULL),
                (SELECT count(*) FROM journal.delivery
                 WHERE tenant_id = $1 AND state = 'queued' AND next_try_at <= now())",
    )
    .bind(tenant)
    .fetch_one(tx.conn())
    .await?)
}

type NewRow = (i64, OffsetDateTime, String, Uuid, Value);

/// Numbers and seals up to `limit` committed events and queues their webhook
/// deliveries. Returns how many. Call it again, in a new transaction, while it
/// returns `limit`.
pub async fn seal_batch(
    tx: &mut TenantTx,
    vault: &TenantVault,
    limit: i64,
) -> Result<u64, JournalError> {
    let tenant = tx.tenant().0;
    // One sealer at a time. The next statement begins after the lock is granted, so
    // it sees everything the sealer before us did.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('journal.seal:' || $1::text, 0))")
        .bind(tenant)
        .execute(tx.conn())
        .await?;
    let last: Option<(i64, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT seal_no, last_seq, hash FROM journal.seal
         WHERE tenant_id = $1 ORDER BY seal_no DESC LIMIT 1",
    )
    .bind(tenant)
    .fetch_optional(tx.conn())
    .await?;
    let (seal_no, last_seq, previous_hash) = last.unwrap_or((0, 0, vec![0; 32]));

    let rows: Vec<NewRow> = sqlx::query_as(
        "SELECT position, at, kind, entity_id, data FROM journal.event
         WHERE tenant_id = $1 AND seq IS NULL
         ORDER BY position
         LIMIT $2",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut positions = Vec::with_capacity(rows.len());
    let mut seqs = Vec::with_capacity(rows.len());
    let mut hashes: Vec<Hash> = Vec::with_capacity(rows.len());
    let mut seq = last_seq;
    for (position, at, kind, entity_id, data) in rows {
        seq += 1;
        let event = Event {
            seq,
            at: chain::time_text(at),
            kind,
            entity_id,
            data,
        };
        hashes.push(
            chain::event_hash(&event).ok_or(JournalError::Refused("values such as fractions"))?,
        );
        positions.push(position);
        seqs.push(seq);
    }

    let sealed_at: OffsetDateTime = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(tx.conn())
        .await?;
    let hash = chain::seal_hash(
        &SealParts {
            tenant,
            seal_no: seal_no + 1,
            first_seq: last_seq + 1,
            last_seq: seq,
            sealed_at: &chain::time_text(sealed_at),
            previous_hash: &chain::hex(&previous_hash),
        },
        &hashes,
    );
    sqlx::query(
        "INSERT INTO journal.seal
             (tenant_id, seal_no, first_seq, last_seq, hash, previous_hash, signature, sealed_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(tenant)
    .bind(seal_no + 1)
    .bind(last_seq + 1)
    .bind(seq)
    .bind(hash.as_slice())
    .bind(&previous_hash)
    .bind(vault.signer(SIGNER)?.sign(&hash))
    .bind(sealed_at)
    .execute(tx.conn())
    .await?;
    let numbered = sqlx::query(
        "UPDATE journal.event AS e SET seq = n.seq, seal_no = $4
         FROM unnest($2::bigint[], $3::bigint[]) AS n (position, seq)
         WHERE e.tenant_id = $1 AND e.position = n.position AND e.seq IS NULL",
    )
    .bind(tenant)
    .bind(&positions)
    .bind(&seqs)
    .bind(seal_no + 1)
    .execute(tx.conn())
    .await?
    .rows_affected();
    if numbered != positions.len() as u64 {
        // Only another sealer could do this, and the lock keeps others out.
        return Err(DbError::Busy.into());
    }
    sqlx::query(
        "INSERT INTO journal.delivery (tenant_id, delivery_id, webhook_id, position)
         SELECT $1, uuidv7(), w.webhook_id, e.position
         FROM journal.event AS e
         JOIN journal.webhook AS w
           ON w.tenant_id = e.tenant_id AND w.active AND e.kind = ANY (w.events)
         WHERE e.tenant_id = $1 AND e.position = ANY ($2)
         ORDER BY e.position",
    )
    .bind(tenant)
    .bind(&positions)
    .execute(tx.conn())
    .await?;
    Ok(numbered)
}

/// An event as staff see it. Until it is sealed, a few seconds later, it has no
/// number.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Where the next page begins.
    pub position: i64,
    pub seq: Option<i64>,
    pub at: OffsetDateTime,
    pub kind: String,
    pub entity_id: Uuid,
    pub data: Value,
}

/// The newest events first, those before `before` if given, and only those of
/// `entity` if given.
pub async fn entries(
    tx: &mut TenantTx,
    entity: Option<Uuid>,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<Entry>, JournalError> {
    type Row = (i64, Option<i64>, OffsetDateTime, String, Uuid, Value);
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT position, seq, at, kind, entity_id, data FROM journal.event
         WHERE tenant_id = $1 AND position < COALESCE($2, 9223372036854775807)
           AND ($3::uuid IS NULL OR entity_id = $3)
         ORDER BY position DESC
         LIMIT $4",
    )
    .bind(tenant)
    .bind(before)
    .bind(entity)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let entry = |(position, seq, at, kind, entity_id, data)| Entry {
        position,
        seq,
        at,
        kind,
        entity_id,
        data,
    };
    Ok(rows.into_iter().map(entry).collect())
}

type SealRow = (i64, i64, i64, Vec<u8>, Vec<u8>, Vec<u8>, OffsetDateTime);

fn to_seal(row: SealRow) -> Seal {
    let (seal_no, first_seq, last_seq, hash, previous_hash, signature, sealed_at) = row;
    Seal {
        seal_no,
        first_seq,
        last_seq,
        hash: chain::hex(&hash),
        previous_hash: chain::hex(&previous_hash),
        sealed_at: chain::time_text(sealed_at),
        signature: chain::base64url(&signature),
    }
}

/// The newest seals first, those before `before` if given.
pub async fn seals(
    tx: &mut TenantTx,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<Seal>, JournalError> {
    let tenant = tx.tenant().0;
    let rows: Vec<SealRow> = sqlx::query_as(
        "SELECT seal_no, first_seq, last_seq, hash, previous_hash, signature, sealed_at
         FROM journal.seal
         WHERE tenant_id = $1 AND seal_no < COALESCE($2, 9223372036854775807)
         ORDER BY seal_no DESC
         LIMIT $3",
    )
    .bind(tenant)
    .bind(before)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().map(to_seal).collect())
}

/// The key that this tenant's seals are signed with, for those who check them.
pub fn public_key(vault: &TenantVault) -> Result<Vec<u8>, JournalError> {
    Ok(vault.signer(SIGNER)?.public_key())
}

/// The next seal after `after`, and every event that claims to belong to it.
async fn load(tx: &mut TenantTx, after: i64) -> Result<Option<(Seal, Vec<Event>)>, JournalError> {
    let tenant = tx.tenant().0;
    let row: Option<SealRow> = sqlx::query_as(
        "SELECT seal_no, first_seq, last_seq, hash, previous_hash, signature, sealed_at
         FROM journal.seal
         WHERE tenant_id = $1 AND seal_no > $2
         ORDER BY seal_no
         LIMIT 1",
    )
    .bind(tenant)
    .bind(after)
    .fetch_optional(tx.conn())
    .await?;
    let Some(seal) = row.map(to_seal) else {
        return Ok(None);
    };
    let events: Vec<(i64, OffsetDateTime, String, Uuid, Value)> = sqlx::query_as(
        "SELECT seq, at, kind, entity_id, data FROM journal.event
         WHERE tenant_id = $1 AND seq BETWEEN $2 AND $3
         ORDER BY seq",
    )
    .bind(tenant)
    .bind(seal.first_seq)
    .bind(seal.last_seq)
    .fetch_all(tx.conn())
    .await?;
    let event = |(seq, at, kind, entity_id, data)| Event {
        seq,
        at: chain::time_text(at),
        kind,
        entity_id,
        data,
    };
    Ok(Some((seal, events.into_iter().map(event).collect())))
}

/// Checks the first seal after `after` and returns its number, or `None` when the
/// end is reached. One seal for each call, so that a long journal is not one long
/// transaction.
pub async fn verify_step(
    tx: &mut TenantTx,
    checker: &mut Checker,
    after: i64,
) -> Result<Option<i64>, JournalError> {
    if let Some((seal, events)) = load(tx, after).await? {
        for event in &events {
            checker.event(event);
        }
        checker.seal(&seal);
        return Ok(Some(seal.seal_no));
    }
    let tenant = tx.tenant().0;
    // Numbered events that no seal covers. The checker saw none of these.
    let stray: Option<i64> = sqlx::query_scalar(
        "SELECT e.seq FROM journal.event AS e
         WHERE e.tenant_id = $1 AND e.seq IS NOT NULL
           AND NOT EXISTS (
               SELECT FROM journal.seal AS s
               WHERE s.tenant_id = $1 AND s.seal_no = e.seal_no
                 AND e.seq BETWEEN s.first_seq AND s.last_seq
           )
         ORDER BY e.seq
         LIMIT 1",
    )
    .bind(tenant)
    .fetch_optional(tx.conn())
    .await?;
    if let Some(seq) = stray {
        checker.found(
            format!("event {seq}"),
            "claims a seal that does not cover it",
        );
    }
    Ok(None)
}

fn to_line(record: &Record) -> Result<String, JournalError> {
    let mut line =
        serde_json::to_string(record).map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
    line.push('\n');
    Ok(line)
}

/// The first line of an export.
pub fn export_header(tenant: Uuid, vault: &TenantVault) -> Result<String, JournalError> {
    to_line(&Record::Header(Header {
        version: 1,
        tenant_id: tenant,
        public_key: chain::base64url(&public_key(vault)?),
    }))
}

/// The lines of the first seal after `after`, with its number. `None` at the end.
pub async fn export_seal(
    tx: &mut TenantTx,
    after: i64,
) -> Result<Option<(i64, String)>, JournalError> {
    let Some((seal, events)) = load(tx, after).await? else {
        return Ok(None);
    };
    let mut out = String::new();
    for event in events {
        out.push_str(&to_line(&Record::Event(event))?);
    }
    let seal_no = seal.seal_no;
    out.push_str(&to_line(&Record::Seal(seal))?);
    Ok(Some((seal_no, out)))
}
