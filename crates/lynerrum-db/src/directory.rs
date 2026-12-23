// SPDX-License-Identifier: AGPL-3.0-only

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lynerrum_kernel::TenantId;
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, Owner, TenantTx};

const KEY_PREFIX: &str = "ly_";
const KEY_BYTES: usize = 32;

/// Proof that a credential for this tenant was checked. Only this crate can make
/// one.
#[derive(Clone, Debug)]
pub struct TenantScope {
    tenant: TenantId,
}

impl TenantScope {
    #[must_use]
    pub fn tenant(&self) -> TenantId {
        self.tenant
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn for_test(tenant: TenantId) -> Self {
        Self { tenant }
    }
}

/// Who is calling, and what they may do.
#[derive(Clone, Debug)]
pub struct Caller {
    pub key: Uuid,
    pub scope: TenantScope,
    pub permissions: Vec<String>,
}

/// Keys are 256 random bits, so a fast hash is enough: there is nothing to guess.
fn hash(key: &str) -> Vec<u8> {
    Sha256::digest(key.as_bytes()).to_vec()
}

/// A new key and what the directory keeps of it.
struct NewKey {
    key: String,
    hash: Vec<u8>,
    last_four: String,
}

impl NewKey {
    fn generate() -> Result<Self, DbError> {
        let mut bytes = [0u8; KEY_BYTES];
        getrandom::fill(&mut bytes)
            .map_err(|error| sqlx::Error::Io(std::io::Error::other(error)))?;
        let key = format!("{KEY_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
        Ok(Self {
            hash: hash(&key),
            last_four: key.chars().skip(key.len() - 4).collect(),
            key,
        })
    }
}

pub(crate) async fn resolve_key(
    pool: &PgPool,
    key: &str,
    host: &str,
) -> Result<Option<Caller>, DbError> {
    if !key.starts_with(KEY_PREFIX) {
        return Ok(None);
    }
    let row: Option<(Uuid, Uuid, Vec<String>)> =
        sqlx::query_as("SELECT key_id, tenant_id, permissions FROM directory.resolve_key($1, $2)")
            .bind(hash(key))
            .bind(host)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(key, tenant, permissions)| Caller {
        key,
        scope: TenantScope {
            tenant: TenantId(tenant),
        },
        permissions,
    }))
}

pub(crate) async fn resolve_domain(
    pool: &PgPool,
    host: &str,
) -> Result<Option<TenantScope>, DbError> {
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT directory.resolve_domain($1)")
        .bind(host)
        .fetch_one(pool)
        .await?;
    Ok(tenant.map(|id| TenantScope {
        tenant: TenantId(id),
    }))
}

pub(crate) async fn resolve_staff_domain(
    pool: &PgPool,
    host: &str,
) -> Result<Option<TenantScope>, DbError> {
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT directory.resolve_staff_domain($1)")
        .bind(host)
        .fetch_one(pool)
        .await?;
    Ok(tenant.map(|id| TenantScope {
        tenant: TenantId(id),
    }))
}

/// Makes a shop. Until [`crate::PlatformTx::hand_over`] the scope lets the console put
/// its owner in charge.
pub(crate) async fn new_tenant(
    conn: &mut sqlx::PgConnection,
    slug: &str,
    host: Option<&str>,
) -> Result<TenantScope, DbError> {
    let id = sqlx::query_scalar("SELECT directory.new_tenant($1, $2)")
        .bind(slug)
        .bind(host)
        .fetch_one(conn)
        .await?;
    Ok(TenantScope {
        tenant: TenantId(id),
    })
}

/// A shop whose making was interrupted. `None` once it was handed over.
pub(crate) async fn unfinished_tenant(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
) -> Result<Option<TenantScope>, DbError> {
    let id: Option<Uuid> = sqlx::query_scalar("SELECT directory.unfinished_tenant($1)")
        .bind(id)
        .fetch_one(conn)
        .await?;
    Ok(id.map(|id| TenantScope {
        tenant: TenantId(id),
    }))
}

/// For messages from a payment gateway, which name the tenant but bring no
/// credential. The caller must check the message's signature before it acts.
pub(crate) async fn resolve_payment_hook(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<Option<TenantScope>, DbError> {
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT directory.resolve_payment_hook($1)")
        .bind(tenant)
        .fetch_one(pool)
        .await?;
    Ok(tenant.map(|id| TenantScope {
        tenant: TenantId(id),
    }))
}

pub(crate) async fn active_tenants(pool: &PgPool) -> Result<Vec<TenantScope>, DbError> {
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT directory.active_tenants()")
        .fetch_all(pool)
        .await?;
    Ok(scopes(ids))
}

pub(crate) async fn suspended_tenants(pool: &PgPool) -> Result<Vec<TenantScope>, DbError> {
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT directory.suspended_tenants()")
        .fetch_all(pool)
        .await?;
    Ok(scopes(ids))
}

fn scopes(ids: Vec<Uuid>) -> Vec<TenantScope> {
    ids.into_iter()
        .map(|id| TenantScope {
            tenant: TenantId(id),
        })
        .collect()
}

/// A key as its shop sees it. The key itself cannot be read again.
#[derive(Clone, Debug)]
pub struct KeyInfo {
    pub id: Uuid,
    pub label: String,
    pub permissions: Vec<String>,
    pub last_four: String,
    pub created_at: OffsetDateTime,
}

type KeyRow = (Uuid, String, Vec<String>, String, OffsetDateTime);

impl From<KeyRow> for KeyInfo {
    fn from((id, label, permissions, last_four, created_at): KeyRow) -> Self {
        Self {
            id,
            label,
            permissions,
            last_four,
            created_at,
        }
    }
}

/// The keys of the transaction's tenant that still work.
pub async fn keys(tx: &mut TenantTx) -> Result<Vec<KeyInfo>, DbError> {
    let rows: Vec<KeyRow> = sqlx::query_as(
        "SELECT key_id, label, permissions, last_four, created_at FROM directory.own_keys()",
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().map(KeyInfo::from).collect())
}

/// Makes a key for the transaction's tenant. This is the only time it can be read.
pub async fn add_key(
    tx: &mut TenantTx,
    label: &str,
    permissions: &[String],
) -> Result<(Uuid, String), DbError> {
    let new = NewKey::generate()?;
    let id = sqlx::query_scalar("SELECT directory.add_own_key($1, $2, $3, $4)")
        .bind(new.hash)
        .bind(label)
        .bind(new.last_four)
        .bind(permissions)
        .fetch_one(tx.conn())
        .await?;
    Ok((id, new.key))
}

/// Stops a key of the transaction's tenant from working. False if it has no such
/// key.
pub async fn revoke_key(tx: &mut TenantTx, id: Uuid) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar("SELECT directory.revoke_own_key($1)")
        .bind(id)
        .fetch_one(tx.conn())
        .await?)
}

/// What the directory says about the transaction's own tenant.
#[derive(Clone, Debug)]
pub struct OwnShop {
    pub slug: String,
    /// Its web addresses, the oldest first.
    pub hosts: Vec<String>,
}

pub async fn own_shop(tx: &mut TenantTx) -> Result<OwnShop, DbError> {
    let (slug, hosts) = sqlx::query_as("SELECT slug, hosts FROM directory.own_shop()")
        .fetch_one(tx.conn())
        .await?;
    Ok(OwnShop { slug, hosts })
}

/// A tenant as the operator sees it.
#[derive(Clone, Debug)]
pub struct TenantInfo {
    pub id: TenantId,
    pub slug: String,
    pub state: String,
}

impl Owner {
    pub async fn create_tenant(&self, slug: &str) -> Result<TenantId, DbError> {
        let id = sqlx::query_scalar("INSERT INTO directory.tenant (slug) VALUES ($1) RETURNING id")
            .bind(slug)
            .fetch_one(&self.pool)
            .await?;
        Ok(TenantId(id))
    }

    pub async fn tenant_by_slug(&self, slug: &str) -> Result<Option<TenantId>, DbError> {
        let id = sqlx::query_scalar("SELECT id FROM directory.tenant WHERE slug = $1")
            .bind(slug)
            .fetch_optional(&self.pool)
            .await?;
        Ok(id.map(TenantId))
    }

    /// Any tenant, also a suspended one, for the operator's commands.
    pub async fn tenant_scope(&self, slug: &str) -> Result<Option<TenantScope>, DbError> {
        let tenant = self.tenant_by_slug(slug).await?;
        Ok(tenant.map(|tenant| TenantScope { tenant }))
    }

    /// Lets a tenant's shop answer at `host`, a lower-case name without a port.
    pub async fn add_domain(&self, tenant: TenantId, host: &str) -> Result<(), DbError> {
        sqlx::query("INSERT INTO directory.domain (host, tenant_id) VALUES ($1, $2)")
            .bind(host)
            .bind(tenant.0)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// False if no shop answers there, or another tenant's does.
    pub async fn remove_domain(&self, tenant: TenantId, host: &str) -> Result<bool, DbError> {
        let gone = sqlx::query("DELETE FROM directory.domain WHERE host = $1 AND tenant_id = $2")
            .bind(host)
            .bind(tenant.0)
            .execute(&self.pool)
            .await?;
        Ok(gone.rows_affected() == 1)
    }

    /// The oldest first.
    pub async fn domains(&self, tenant: TenantId) -> Result<Vec<String>, DbError> {
        Ok(sqlx::query_scalar(
            "SELECT host FROM directory.domain WHERE tenant_id = $1 ORDER BY created_at, host",
        )
        .bind(tenant.0)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn tenants(&self) -> Result<Vec<TenantInfo>, DbError> {
        let rows: Vec<(Uuid, String, String)> =
            sqlx::query_as("SELECT id, slug, state FROM directory.tenant ORDER BY slug")
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .into_iter()
            .map(|(id, slug, state)| TenantInfo {
                id: TenantId(id),
                slug,
                state,
            })
            .collect())
    }

    /// Opens or closes a tenant's shop, keys and sessions, all at once. Its data
    /// stays.
    pub async fn set_active(&self, tenant: TenantId, active: bool) -> Result<(), DbError> {
        sqlx::query("UPDATE directory.tenant SET state = $2 WHERE id = $1")
            .bind(tenant.0)
            .bind(if active { "active" } else { "suspended" })
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Makes a key and returns it. This is the only time it can be read.
    pub async fn create_key(
        &self,
        tenant: TenantId,
        permissions: &[&str],
    ) -> Result<String, DbError> {
        self.create_labelled_key(tenant, "", permissions).await
    }

    pub async fn create_labelled_key(
        &self,
        tenant: TenantId,
        label: &str,
        permissions: &[&str],
    ) -> Result<String, DbError> {
        let new = NewKey::generate()?;
        sqlx::query(
            "INSERT INTO directory.api_key (tenant_id, key_hash, label, last_four, permissions)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(tenant.0)
        .bind(new.hash)
        .bind(label)
        .bind(new.last_four)
        .bind(permissions)
        .execute(&self.pool)
        .await?;
        Ok(new.key)
    }

    /// The tenant's keys that still work.
    pub async fn keys(&self, tenant: TenantId) -> Result<Vec<KeyInfo>, DbError> {
        let rows: Vec<KeyRow> = sqlx::query_as(
            "SELECT id, label, permissions, last_four, created_at FROM directory.api_key
             WHERE tenant_id = $1 AND revoked_at IS NULL ORDER BY id",
        )
        .bind(tenant.0)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(KeyInfo::from).collect())
    }

    /// False if the tenant has no such key, or it was revoked before.
    pub async fn revoke_key(&self, tenant: TenantId, id: Uuid) -> Result<bool, DbError> {
        let gone = sqlx::query(
            "UPDATE directory.api_key SET revoked_at = now()
             WHERE id = $1 AND tenant_id = $2 AND revoked_at IS NULL",
        )
        .bind(id)
        .bind(tenant.0)
        .execute(&self.pool)
        .await?;
        Ok(gone.rows_affected() == 1)
    }
}
