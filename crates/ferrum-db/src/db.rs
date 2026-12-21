// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

use crate::directory;
use crate::tenant_tx;
use crate::{Caller, TenantScope, TenantTx};

/// PostgreSQL's codes for "gave up waiting for a lock", "deadlock detected" and
/// "the statement took too long". A long queue for one row can end in any of them.
const LOCK_NOT_AVAILABLE: &str = "55P03";
const DEADLOCK: &str = "40P01";
const QUERY_CANCELED: &str = "57014";
/// How long a request waits for a connection. Tests wait longer, because the
/// machine they share may stall. The lock timeout is the same for both, so tests
/// still notice requests that block each other.
const ACQUIRE_TIMEOUT: Duration = if cfg!(feature = "test-support") {
    Duration::from_secs(30)
} else {
    Duration::from_secs(5)
};

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// The connection's role could read across tenants.
    #[error("refusing to use database role {0}")]
    UnsafeRole(String),
    /// Another transaction held a needed row for too long, or no connection became
    /// free. Nothing was changed, and trying again may work.
    #[error("another request is using the same data")]
    Busy,
    #[error("database error: {0}")]
    Sql(#[source] sqlx::Error),
}

impl From<sqlx::Error> for DbError {
    fn from(error: sqlx::Error) -> Self {
        let code = error.as_database_error().and_then(|e| e.code());
        if matches!(error, sqlx::Error::PoolTimedOut)
            || matches!(
                code.as_deref(),
                Some(LOCK_NOT_AVAILABLE | DEADLOCK | QUERY_CANCELED)
            )
        {
            Self::Busy
        } else {
            Self::Sql(error)
        }
    }
}

/// The server's connections, as `ferrum_app`.
#[derive(Clone, Debug)]
pub struct Db {
    pool: PgPool,
}

impl Db {
    pub async fn connect(url: &str, max: u32) -> Result<Self, DbError> {
        let pool = connect_restricted(url, max).await?;
        Ok(Self { pool })
    }

    /// Finds who a key belongs to. Unknown and revoked keys, and keys of
    /// suspended tenants, all give `None`.
    pub async fn resolve_key(&self, key: &str) -> Result<Option<Caller>, DbError> {
        directory::resolve_key(&self.pool, key).await
    }

    /// Opens a transaction that can touch only this tenant's rows. `op` names the
    /// business operation in the log.
    pub async fn tenant_tx(
        &self,
        scope: &TenantScope,
        op: &'static str,
    ) -> Result<TenantTx, DbError> {
        tenant_tx::open(&self.pool, scope, op).await
    }

    /// Succeeds when the database answers.
    pub async fn ping(&self) -> Result<(), DbError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

/// The background worker's connections, as `ferrum_worker`.
#[derive(Clone, Debug)]
pub struct WorkerDb {
    pool: PgPool,
}

impl WorkerDb {
    pub async fn connect(url: &str) -> Result<Self, DbError> {
        let pool = connect_restricted(url, 4).await?;
        Ok(Self { pool })
    }

    pub async fn active_tenants(&self) -> Result<Vec<TenantScope>, DbError> {
        directory::active_tenants(&self.pool).await
    }

    pub async fn tenant_tx(
        &self,
        scope: &TenantScope,
        op: &'static str,
    ) -> Result<TenantTx, DbError> {
        tenant_tx::open(&self.pool, scope, op).await
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

/// The owner's connection, as `ferrum_owner`. For commands, never for the server.
#[derive(Clone, Debug)]
pub struct Owner {
    pub(crate) pool: PgPool,
}

impl Owner {
    pub async fn connect(url: &str) -> Result<Self, DbError> {
        let pool = pool(url, 2).await?;
        Ok(Self { pool })
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn migrate(&self) -> Result<(), DbError> {
        sqlx::migrate!("./migrations")
            .run(&self.pool)
            .await
            .map_err(|error| DbError::from(sqlx::Error::from(error)))
    }

    /// Runs [`crate::audit`] on this connection.
    pub async fn audit(&self) -> Result<Vec<String>, DbError> {
        let mut conn = self.pool.acquire().await?;
        crate::audit(&mut conn).await
    }
}

async fn pool(url: &str, max: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .connect(url)
        .await
}

async fn connect_restricted(url: &str, max: u32) -> Result<PgPool, DbError> {
    let pool = pool(url, max).await?;
    // Row security is no barrier to a role that is, or can become, a superuser, a
    // role with BYPASSRLS, or an owner, who could switch it off.
    let (role, unsafe_role): (String, bool) = sqlx::query_as(
        "SELECT session_user::text,
                EXISTS (
                    SELECT FROM pg_catalog.pg_roles AS r
                    WHERE pg_has_role(session_user, r.oid, 'MEMBER')
                      AND (r.rolsuper OR r.rolbypassrls)
                )
                OR EXISTS (
                    SELECT FROM pg_catalog.pg_database AS d
                    WHERE d.datname = current_database()
                      AND pg_has_role(session_user, d.datdba, 'MEMBER')
                )
                OR EXISTS (
                    SELECT FROM pg_catalog.pg_class AS c
                    JOIN pg_catalog.pg_namespace AS n ON n.oid = c.relnamespace
                    WHERE c.relkind IN ('r', 'p')
                      AND n.nspname <> 'information_schema'
                      AND n.nspname !~ '^pg_'
                      AND pg_has_role(session_user, c.relowner, 'MEMBER')
                )",
    )
    .fetch_one(&pool)
    .await?;
    if unsafe_role {
        pool.close().await;
        return Err(DbError::UnsafeRole(role));
    }
    Ok(pool)
}
