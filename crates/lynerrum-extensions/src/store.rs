// SPDX-License-Identifier: AGPL-3.0-only
//! Extensions as the database keeps them.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use lynerrum_db::TenantTx;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use sqlx::FromRow;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use utoipa::ToSchema;
use uuid::Uuid;
use wasmi::Module;

use crate::sandbox::{self, Fault};
use crate::{ExtensionError, Hook};

const MAX_NAME: usize = 60;
/// Limits for one tenant. Two uploads at the same moment may pass by one.
const MAX_EXTENSIONS: i64 = 20;
const MAX_ACTIVE: i64 = 5;
const MAX_ERROR: usize = 300;
/// Compiled modules kept in memory. Losing one costs only time.
const CACHED: usize = 32;

type Hash = [u8; 32];

static MODULES: LazyLock<Mutex<HashMap<Hash, Module>>> = LazyLock::new(Mutex::default);

fn cached(hash: &Hash) -> Option<Module> {
    let modules = MODULES.lock().unwrap_or_else(PoisonError::into_inner);
    modules.get(hash).cloned()
}

fn keep(hash: Hash, module: &Module) {
    let mut modules = MODULES.lock().unwrap_or_else(PoisonError::into_inner);
    if modules.len() >= CACHED {
        modules.clear();
    }
    modules.insert(hash, module.clone());
}

/// What the failure of a `validate` extension means for the order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum OnError {
    Allow,
    Refuse,
}

impl OnError {
    fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Refuse => "refuse",
        }
    }

    fn parse(text: &str) -> Self {
        // Anything unexpected takes the careful side.
        if text == "allow" {
            Self::Allow
        } else {
            Self::Refuse
        }
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Extension {
    pub id: Uuid,
    pub name: String,
    pub hook: Hook,
    pub active: bool,
    pub on_error: OnError,
    pub size_bytes: i32,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub updated_at: OffsetDateTime,
    /// The latest failure since the extension was last switched on or off.
    pub last_error: Option<String>,
}

#[derive(FromRow)]
struct Row {
    id: Uuid,
    name: String,
    hook: String,
    active: bool,
    on_error: String,
    size_bytes: i32,
    updated_at: OffsetDateTime,
    last_error: Option<String>,
}

impl TryFrom<Row> for Extension {
    type Error = ExtensionError;

    fn try_from(row: Row) -> Result<Self, ExtensionError> {
        Ok(Self {
            id: row.id,
            name: row.name,
            hook: hook(&row.hook)?,
            active: row.active,
            on_error: OnError::parse(&row.on_error),
            size_bytes: row.size_bytes,
            updated_at: row.updated_at,
            last_error: row.last_error,
        })
    }
}

fn hook(text: &str) -> Result<Hook, ExtensionError> {
    Hook::parse(text).ok_or_else(|| ExtensionError::Invalid(format!("unknown hook `{text}`")))
}

/// One upload is checked at a time, so that uploads leave the processor to buyers.
static CHECKING: Semaphore = Semaphore::const_new(1);

/// A module that passed every check. Only [`check`] makes one.
pub struct Checked {
    wasm: Vec<u8>,
    hash: Hash,
}

/// Checks an uploaded module. This takes processor time and may wait for another
/// upload, so do it before opening a transaction.
pub async fn check(wasm: Vec<u8>) -> Result<Checked, ExtensionError> {
    if wasm.len() > sandbox::MAX_WASM {
        return Err(Fault::TooLarge.into());
    }
    let hash = Sha256::digest(&wasm).into();
    let turn = CHECKING.acquire().await.map_err(|_| Fault::System)?;
    let (module, wasm) = tokio::task::spawn_blocking(move || {
        let _turn = turn;
        (sandbox::compile(&wasm), wasm)
    })
    .await
    .map_err(|_| Fault::System)?;
    keep(hash, &module?);
    Ok(Checked { wasm, hash })
}

pub struct NewExtension<'a> {
    pub name: &'a str,
    pub hook: Hook,
    /// Only `validate` may choose. Without a choice it refuses.
    pub on_error: Option<OnError>,
}

/// Stores an extension, switched off, so that it can be tried first.
pub async fn create(
    tx: &mut TenantTx,
    new: &NewExtension<'_>,
    module: &Checked,
) -> Result<Extension, ExtensionError> {
    let name = new.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(ExtensionError::Invalid(format!(
            "`name` must be 1 to {MAX_NAME} visible characters"
        )));
    }
    let on_error = on_error(new.hook, new.on_error)?.unwrap_or(match new.hook {
        Hook::Validate => OnError::Refuse,
        Hook::Discount | Hook::Shipping => OnError::Allow,
    });
    let tenant = tx.tenant().0;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM extensions.extension WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(tx.conn())
            .await?;
    if count >= MAX_EXTENSIONS {
        return Err(ExtensionError::TooMany(MAX_EXTENSIONS));
    }
    sqlx::query_as::<_, Row>(
        "INSERT INTO extensions.extension (tenant_id, name, hook, on_error, wasm, wasm_hash)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id, name, hook, active, on_error, octet_length(wasm) AS size_bytes,
                   updated_at, last_error",
    )
    .bind(tenant)
    .bind(name)
    .bind(new.hook.as_str())
    .bind(on_error.as_str())
    .bind(&module.wasm)
    .bind(module.hash.as_slice())
    .fetch_one(tx.conn())
    .await?
    .try_into()
}

fn on_error(hook: Hook, asked: Option<OnError>) -> Result<Option<OnError>, ExtensionError> {
    if asked == Some(OnError::Refuse) && hook != Hook::Validate {
        return Err(ExtensionError::Invalid(
            "only a `validate` extension may refuse an order when it fails".to_owned(),
        ));
    }
    Ok(asked)
}

pub async fn list(tx: &mut TenantTx) -> Result<Vec<Extension>, ExtensionError> {
    let tenant = tx.tenant().0;
    sqlx::query_as::<_, Row>(
        "SELECT id, name, hook, active, on_error, octet_length(wasm) AS size_bytes,
                updated_at, last_error
         FROM extensions.extension WHERE tenant_id = $1 ORDER BY id",
    )
    .bind(tenant)
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .map(Extension::try_from)
    .collect()
}

pub async fn get(tx: &mut TenantTx, id: Uuid) -> Result<Extension, ExtensionError> {
    let tenant = tx.tenant().0;
    sqlx::query_as::<_, Row>(
        "SELECT id, name, hook, active, on_error, octet_length(wasm) AS size_bytes,
                updated_at, last_error
         FROM extensions.extension WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?
    .ok_or(ExtensionError::NotFound)?
    .try_into()
}

/// Switches an extension on or off and forgets its last error.
pub async fn update(
    tx: &mut TenantTx,
    id: Uuid,
    active: bool,
    asked: Option<OnError>,
) -> Result<Extension, ExtensionError> {
    let before = get(tx, id).await?;
    let asked = on_error(before.hook, asked)?;
    let tenant = tx.tenant().0;
    if active {
        let others: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM extensions.extension
             WHERE tenant_id = $1 AND hook = $2 AND active AND id <> $3",
        )
        .bind(tenant)
        .bind(before.hook.as_str())
        .bind(id)
        .fetch_one(tx.conn())
        .await?;
        if others >= MAX_ACTIVE {
            return Err(ExtensionError::TooMany(MAX_ACTIVE));
        }
    }
    sqlx::query_as::<_, Row>(
        "UPDATE extensions.extension
         SET active = $3, on_error = coalesce($4, on_error), last_error = NULL,
             updated_at = now()
         WHERE tenant_id = $1 AND id = $2
         RETURNING id, name, hook, active, on_error, octet_length(wasm) AS size_bytes,
                   updated_at, last_error",
    )
    .bind(tenant)
    .bind(id)
    .bind(active)
    .bind(asked.map(OnError::as_str))
    .fetch_optional(tx.conn())
    .await?
    .ok_or(ExtensionError::NotFound)?
    .try_into()
}

pub async fn delete(tx: &mut TenantTx, id: Uuid) -> Result<(), ExtensionError> {
    let tenant = tx.tenant().0;
    let done = sqlx::query("DELETE FROM extensions.extension WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(id)
        .execute(tx.conn())
        .await?;
    if done.rows_affected() == 0 {
        return Err(ExtensionError::NotFound);
    }
    Ok(())
}

/// What to run.
#[derive(Clone)]
pub(crate) enum Code {
    Ready(Module),
    /// Compiled when it runs, because that takes time and there is a transaction now.
    Stored(Hash, Arc<Vec<u8>>),
}

impl Code {
    /// Stored modules were checked, so a fault here means that a newer Lynerrum has
    /// stricter rules.
    pub(crate) fn compile(self) -> Result<Module, Fault> {
        match self {
            Self::Ready(module) => Ok(module),
            Self::Stored(hash, wasm) => {
                if let Some(module) = cached(&hash) {
                    return Ok(module);
                }
                let module = sandbox::compile(&wasm)?;
                keep(hash, &module);
                Ok(module)
            }
        }
    }
}

/// An extension as it was when it was read.
#[derive(Clone)]
pub struct Loaded {
    pub(crate) tenant: Uuid,
    pub id: Uuid,
    pub hook: Hook,
    pub on_error: OnError,
    pub(crate) code: Code,
}

type Entry = (Uuid, String, String, Vec<u8>);

/// One extension, active or not.
pub async fn load(tx: &mut TenantTx, id: Uuid) -> Result<Loaded, ExtensionError> {
    let tenant = tx.tenant().0;
    let entry: Option<Entry> = sqlx::query_as(
        "SELECT id, hook, on_error, wasm_hash FROM extensions.extension
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    ready(tx, entry.ok_or(ExtensionError::NotFound)?).await
}

/// The active extensions of a hook, oldest first, so that the order never changes.
pub(crate) async fn active(tx: &mut TenantTx, hook: Hook) -> Result<Vec<Loaded>, ExtensionError> {
    let tenant = tx.tenant().0;
    let entries: Vec<Entry> = sqlx::query_as(
        "SELECT id, hook, on_error, wasm_hash FROM extensions.extension
         WHERE tenant_id = $1 AND hook = $2 AND active ORDER BY id",
    )
    .bind(tenant)
    .bind(hook.as_str())
    .fetch_all(tx.conn())
    .await?;
    let mut loaded = Vec::with_capacity(entries.len());
    for entry in entries {
        match ready(tx, entry).await {
            Ok(extension) => loaded.push(extension),
            // Deleted a moment ago.
            Err(ExtensionError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(loaded)
}

async fn ready(
    tx: &mut TenantTx,
    (id, name, on_error, hash): Entry,
) -> Result<Loaded, ExtensionError> {
    let hash: Hash = hash.try_into().map_err(|_| Fault::System)?;
    let tenant = tx.tenant().0;
    let code = if let Some(module) = cached(&hash) {
        Code::Ready(module)
    } else {
        let wasm: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT wasm FROM extensions.extension WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(id)
        .fetch_optional(tx.conn())
        .await?;
        Code::Stored(hash, Arc::new(wasm.ok_or(ExtensionError::NotFound)?))
    };
    Ok(Loaded {
        tenant,
        id,
        hook: hook(&name)?,
        on_error: OnError::parse(&on_error),
        code,
    })
}

/// Remembers a failure for the tenant to see. It never waits: if another order is
/// writing the same row, that order's record is enough.
pub(crate) async fn record_error(
    tx: &mut TenantTx,
    id: Uuid,
    fault: &Fault,
) -> Result<(), ExtensionError> {
    tracing::debug!(extension = %id, %fault, "an extension failed");
    let text: String = fault
        .to_string()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_ERROR)
        .collect();
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE extensions.extension AS e SET last_error = $3
         FROM (SELECT id FROM extensions.extension
               WHERE tenant_id = $1 AND id = $2 AND last_error IS DISTINCT FROM $3
               FOR UPDATE SKIP LOCKED) AS free
         WHERE e.tenant_id = $1 AND e.id = free.id",
    )
    .bind(tenant)
    .bind(id)
    .bind(text)
    .execute(tx.conn())
    .await?;
    Ok(())
}
