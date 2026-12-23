// SPDX-License-Identifier: AGPL-3.0-only
//! All data of a shop, for the shop itself.
//!
//! The result is NDJSON: a first line about the export, and then one line for each row,
//! `{"table": "...", "row": {...}}`. It is kept sealed with the shop's key, can be
//! fetched once, and is deleted after two days.
//!
//! Names, addresses and telephone numbers are sealed in the database and written in
//! plain text here, because they belong to the shop. Password hashes, keys and other
//! secrets are left out: they are of no use elsewhere, and dangerous.
//!
//! Each table is read page by page in the order of its key. A row that exists all the
//! time is in the export once; two tables may differ by what happened in between.

use lynerrum_db::{DbError, TenantScope, TenantTx, WorkerDb};
use lynerrum_vault::{TenantVault, Vault};
use serde::Serialize;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::TenancyError;

const PURPOSE: &str = "tenancy.export";
/// Plain bytes in one sealed part.
const PART: usize = 1 << 20;
const FIRST_PAGE: i32 = 20;
const MOST_ROWS: i32 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow, ToSchema)]
pub struct Export {
    pub id: Uuid,
    /// `waiting`, `running`, `ready`, `taken` or `failed`.
    pub state: String,
    pub bytes: i64,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub asked_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub changed_at: OffsetDateTime,
}

/// The newest first.
pub async fn list(tx: &mut TenantTx) -> Result<Vec<Export>, TenancyError> {
    Ok(
        sqlx::query_as("SELECT id, state, bytes, asked_at, changed_at FROM tenancy.own_exports()")
            .fetch_all(tx.conn())
            .await?,
    )
}

/// Asks the worker for an export. There is one at a time.
pub async fn ask(tx: &mut TenantTx, staff: Uuid) -> Result<Uuid, TenancyError> {
    let id: Option<Uuid> = sqlx::query_scalar("SELECT tenancy.ask_export($1)")
        .bind(staff)
        .fetch_one(tx.conn())
        .await?;
    id.ok_or(TenancyError::ExportOpen)
}

/// Uses the export up and returns the number of its parts. Of several callers at once
/// one gets it. The others, and everybody later, get [`TenancyError::Unknown`].
pub async fn take(tx: &mut TenantTx, id: Uuid) -> Result<i64, TenancyError> {
    let parts: Option<i64> = sqlx::query_scalar("SELECT tenancy.take_export($1)")
        .bind(id)
        .fetch_one(tx.conn())
        .await?;
    parts.ok_or(TenancyError::Unknown)
}

/// One part in plain text. It is deleted as it is handed out.
pub async fn take_part(
    tx: &mut TenantTx,
    vault: &Vault,
    id: Uuid,
    part: i64,
) -> Result<Vec<u8>, TenancyError> {
    let sealed: Option<Vec<u8>> = sqlx::query_scalar("SELECT tenancy.take_part($1, $2)")
        .bind(id)
        .bind(part)
        .fetch_one(tx.conn())
        .await?;
    let sealed = sealed.ok_or(TenancyError::Unknown)?;
    Ok(vault
        .tenant(tx.tenant())
        .open(&purpose(id, part), &sealed)?)
}

/// Parts cannot be swapped or taken from another export without being noticed.
fn purpose(id: Uuid, part: i64) -> String {
    format!("{PURPOSE} {id} {part}")
}

/// Makes the export that a shop asked for, if any. True if it made one.
pub async fn run(db: &WorkerDb, vault: &Vault, scope: &TenantScope) -> Result<bool, TenancyError> {
    let mut tx = db.tenant_tx(scope, "tenancy.begin_export").await?;
    let id: Option<Uuid> = sqlx::query_scalar("SELECT tenancy.begin_export()")
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    let Some(id) = id else {
        return Ok(false);
    };
    let mut writer = Writer {
        db,
        scope,
        vault: vault.tenant(scope.tenant()),
        id,
        waiting: Vec::with_capacity(PART),
        parts: 0,
        bytes: 0,
    };
    let result = writer.all().await;
    let mut tx = db.tenant_tx(scope, "tenancy.end_export").await?;
    sqlx::query("SELECT tenancy.end_export($1, $2, $3, $4)")
        .bind(id)
        .bind(result.is_ok())
        .bind(writer.parts)
        .bind(writer.bytes)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    result.map(|()| true)
}

struct Writer<'a> {
    db: &'a WorkerDb,
    scope: &'a TenantScope,
    vault: TenantVault,
    id: Uuid,
    waiting: Vec<u8>,
    parts: i64,
    bytes: i64,
}

impl Writer<'_> {
    async fn all(&mut self) -> Result<(), TenancyError> {
        let mut tx = self
            .db
            .tenant_tx(self.scope, "tenancy.export_tables")
            .await?;
        let mut tables: Vec<String> = sqlx::query_scalar("SELECT tenancy.tenant_tables()")
            .fetch_all(tx.conn())
            .await?;
        drop(tx);
        // Rows before those that refer to them, which is easier to read in again.
        tables.reverse();
        let first = json!({
            "lynerrum_export": 1, "tenant_id": self.scope.tenant().0, "tables": tables,
        });
        self.line(&first).await?;
        for table in &tables {
            self.table(table).await?;
        }
        self.store().await
    }

    async fn table(&mut self, table: &str) -> Result<(), TenancyError> {
        let mut after: Option<Value> = None;
        let mut most = FIRST_PAGE;
        loop {
            let mut tx = self.db.tenant_tx(self.scope, "tenancy.export_page").await?;
            let rows: Vec<(Value, Value)> =
                sqlx::query_as("SELECT content, key FROM tenancy.export_page($1, $2, $3)")
                    .bind(table)
                    .bind(&after)
                    .bind(most)
                    .fetch_all(tx.conn())
                    .await?;
            drop(tx);
            let count = rows.len();
            let before = self.bytes;
            for (row, key) in rows {
                let line = json!({ "table": table, "row": readable(&self.vault, table, row)? });
                self.line(&line).await?;
                after = Some(key);
            }
            if count < usize::try_from(most).unwrap_or(usize::MAX) {
                return Ok(());
            }
            // Pictures are large and prices are small: keep a page near one part.
            let size = usize::try_from(self.bytes - before).unwrap_or(usize::MAX);
            if size > 4 * PART {
                most = (most / 2).max(1);
            } else if size < PART / 4 {
                most = (most * 2).min(MOST_ROWS);
            }
        }
    }

    async fn line(&mut self, value: &Value) -> Result<(), TenancyError> {
        let mut text = value.to_string();
        text.push('\n');
        self.waiting.extend_from_slice(text.as_bytes());
        self.bytes = self
            .bytes
            .saturating_add(i64::try_from(text.len()).unwrap_or(i64::MAX));
        while self.waiting.len() >= PART {
            self.store().await?;
        }
        Ok(())
    }

    /// Writes one part, if there is anything to write.
    async fn store(&mut self) -> Result<(), TenancyError> {
        if self.waiting.is_empty() {
            return Ok(());
        }
        let rest = self.waiting.split_off(self.waiting.len().min(PART));
        let sealed = self
            .vault
            .seal(&purpose(self.id, self.parts), &self.waiting)?;
        self.waiting = rest;
        let mut tx = self.db.tenant_tx(self.scope, "tenancy.store_part").await?;
        sqlx::query("SELECT tenancy.store_part($1, $2, $3)")
            .bind(self.id)
            .bind(self.parts)
            .bind(sealed)
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
        self.parts += 1;
        Ok(())
    }
}

/// Opens what the shop may read, and leaves the other sealed and hashed values out.
pub(crate) fn readable(
    vault: &TenantVault,
    table: &str,
    row: Value,
) -> Result<Value, TenancyError> {
    let Value::Object(row) = row else {
        return Ok(row);
    };
    let mut out = Map::new();
    for (column, value) in row {
        let known = opened().find(|(t, c, _)| *t == table && *c == column);
        if let Some((_, _, purpose)) = known {
            let plain = match value.as_str() {
                Some(text) => Some(vault.open(purpose, &from_hex(text)?)?),
                None => None,
            };
            let plain = plain.map(|plain| {
                // An address and a buyer are JSON; the others are text.
                serde_json::from_slice::<Map<String, Value>>(&plain)
                    .map(Value::Object)
                    .unwrap_or_else(|_| String::from_utf8_lossy(&plain).into())
            });
            let name = column.trim_start_matches("sealed_");
            let name = name.trim_end_matches("_sealed").to_owned();
            out.insert(name, plain.unwrap_or(Value::Null));
        } else if !is_secret(&column) {
            out.insert(column, value);
        }
    }
    Ok(Value::Object(out))
}

/// Every sealed column that a shop may read. Each module lists its own, because only it
/// knows the purposes; a module with such columns belongs here.
fn opened() -> impl Iterator<Item = &'static (&'static str, &'static str, &'static str)> {
    std::iter::empty()
        .chain(&lynerrum_identity::READABLE)
        .chain(&lynerrum_orders::READABLE)
        .chain(&lynerrum_reviews::READABLE)
        .chain(&lynerrum_trade::READABLE)
}

fn is_secret(column: &str) -> bool {
    column.contains("sealed")
        || column.contains("secret")
        || column.contains("password")
        || column.contains("token")
        || column.ends_with("_hash")
        || column.ends_with("_index")
}

/// PostgreSQL writes bytes in JSON as `\x` and hexadecimal digits.
fn from_hex(text: &str) -> Result<Vec<u8>, TenancyError> {
    const BAD: TenancyError = TenancyError::Db(DbError::Sql(sqlx::Error::RowNotFound));
    let digits = text.strip_prefix("\\x").ok_or(BAD)?;
    (0..digits.len())
        .step_by(2)
        .map(|at| {
            digits
                .get(at..at + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or(BAD)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_read_from_their_text() {
        assert_eq!(from_hex("\\x00ff10").unwrap(), [0, 255, 16]);
        for bad in ["00", "\\x0", "\\xzz", "\\xé0"] {
            assert!(from_hex(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_takeout_is_readable_and_holds_no_secret() {
        let vault = lynerrum_vault::Vault::from_hex(&"5a".repeat(32)).unwrap();
        let own = vault.tenant(lynerrum_kernel::TenantId(Uuid::nil()));
        let hex = |bytes: &[u8]| {
            let digits: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            format!("\\x{digits}")
        };
        for (table, column, purpose) in opened() {
            for plain in ["Asha", r#"{"city":"Mumbai"}"#] {
                let sealed = hex(&own.seal(purpose, plain.as_bytes()).unwrap());
                let row =
                    json!({ (*column): sealed, "token_sealed": "\\x00", "email_index": "\\x00" });
                let shown = readable(&own, table, row).unwrap().to_string();
                assert!(shown.contains(plain), "{table}.{column}: {shown}");
                for never in ["\\\\x", "sealed", "email_index"] {
                    assert!(!shown.contains(never), "{table}.{column}: {shown}");
                }
            }
            let gone = readable(&own, table, json!({ (*column): null })).unwrap();
            assert!(gone.as_object().unwrap().values().all(Value::is_null));
        }
    }

    #[test]
    fn secrets_are_recognised_by_their_columns() {
        for column in [
            "sealed_totp",
            "hook_secret_sealed",
            "code_hash",
            "email_index",
            "token_hash",
        ] {
            assert!(is_secret(column), "{column}");
        }
        for plain in ["tenant_id", "hash", "signature", "title", "sku"] {
            assert!(!is_secret(plain), "{plain}");
        }
    }
}
