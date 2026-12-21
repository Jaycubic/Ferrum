// SPDX-License-Identifier: AGPL-3.0-only

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ferrum_kernel::TenantId;
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{DbError, Owner};

const KEY_PREFIX: &str = "fe_";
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
    pub scope: TenantScope,
    pub permissions: Vec<String>,
}

/// Keys are 256 random bits, so a fast hash is enough: there is nothing to guess.
fn hash(key: &str) -> Vec<u8> {
    Sha256::digest(key.as_bytes()).to_vec()
}

pub(crate) async fn resolve_key(pool: &PgPool, key: &str) -> Result<Option<Caller>, DbError> {
    if !key.starts_with(KEY_PREFIX) {
        return Ok(None);
    }
    let row: Option<(Uuid, Vec<String>)> =
        sqlx::query_as("SELECT tenant_id, permissions FROM directory.resolve_key($1)")
            .bind(hash(key))
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(tenant, permissions)| Caller {
        scope: TenantScope {
            tenant: TenantId(tenant),
        },
        permissions,
    }))
}

pub(crate) async fn active_tenants(pool: &PgPool) -> Result<Vec<TenantScope>, DbError> {
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT directory.active_tenants()")
        .fetch_all(pool)
        .await?;
    Ok(ids
        .into_iter()
        .map(|id| TenantScope {
            tenant: TenantId(id),
        })
        .collect())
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

    /// Makes a key and returns it. This is the only time it can be read.
    pub async fn create_key(
        &self,
        tenant: TenantId,
        permissions: &[&str],
    ) -> Result<String, DbError> {
        let mut bytes = [0u8; KEY_BYTES];
        getrandom::fill(&mut bytes)
            .map_err(|error| sqlx::Error::Io(std::io::Error::other(error)))?;
        let key = format!("{KEY_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
        sqlx::query(
            "INSERT INTO directory.api_key (tenant_id, key_hash, permissions) VALUES ($1, $2, $3)",
        )
        .bind(tenant.0)
        .bind(hash(&key))
        .bind(permissions)
        .execute(&self.pool)
        .await?;
        Ok(key)
    }
}
