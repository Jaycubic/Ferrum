// SPDX-License-Identifier: AGPL-3.0-only
//! Work that is about the installation and not about one shop.

use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::db::connect_restricted;
use crate::{DbError, Owner, TenantScope, WorkerDb, directory};

/// The operator's connections, as `lynerrum_console`. That role can read no table of a
/// shop, so no mistake in the console's code can show one.
#[derive(Clone, Debug)]
pub struct ConsoleDb {
    pool: PgPool,
}

impl ConsoleDb {
    pub async fn connect(url: &str) -> Result<Self, DbError> {
        let pool = connect_restricted(url, 4).await?;
        // The server's own role here would undo the separation without a sound.
        let (role, reaches): (String, bool) = sqlx::query_as(
            "SELECT session_user::text, EXISTS (
                 SELECT FROM pg_catalog.pg_class AS c
                 JOIN pg_catalog.pg_namespace AS n ON n.oid = c.relnamespace
                 JOIN pg_catalog.pg_attribute AS a
                   ON a.attrelid = c.oid AND a.attname = 'tenant_id' AND NOT a.attisdropped
                 WHERE c.relkind IN ('r', 'p') AND n.nspname <> 'tenancy'
                   AND n.nspname !~ '^pg_'
                   AND has_any_column_privilege(session_user, c.oid,
                                                'SELECT, INSERT, UPDATE, REFERENCES')
             )",
        )
        .fetch_one(&pool)
        .await?;
        if reaches {
            pool.close().await;
            return Err(DbError::UnsafeRole(role));
        }
        Ok(Self { pool })
    }

    pub async fn begin(&self) -> Result<PlatformTx, DbError> {
        open(&self.pool).await
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

impl WorkerDb {
    /// For what the worker reports about itself. Row security shows it no shop's rows.
    pub async fn platform_tx(&self) -> Result<PlatformTx, DbError> {
        open(&self.pool).await
    }
}

impl Owner {
    pub async fn platform_tx(&self) -> Result<PlatformTx, DbError> {
        open(&self.pool).await
    }
}

/// A transaction without a tenant. Dropping it without [`PlatformTx::commit`] undoes
/// everything.
pub struct PlatformTx {
    tx: Transaction<'static, Postgres>,
}

impl PlatformTx {
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    pub async fn commit(self) -> Result<(), DbError> {
        Ok(self.tx.commit().await?)
    }

    /// Makes a shop that answers at `host`, if one is given. The scope is for putting
    /// its owner in charge; then call [`Self::hand_over`].
    pub async fn new_tenant(
        &mut self,
        slug: &str,
        host: Option<&str>,
    ) -> Result<TenantScope, DbError> {
        directory::new_tenant(&mut self.tx, slug, host).await
    }

    /// The scope of a new shop again, to finish what was interrupted. `None` for every
    /// shop that was handed over.
    pub async fn unfinished_tenant(&mut self, id: Uuid) -> Result<Option<TenantScope>, DbError> {
        directory::unfinished_tenant(&mut self.tx, id).await
    }

    /// From now on the console has no way into the shop.
    pub async fn hand_over(&mut self, scope: &TenantScope) -> Result<(), DbError> {
        sqlx::query("SELECT directory.hand_over($1)")
            .bind(scope.tenant().0)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }
}

async fn open(pool: &PgPool) -> Result<PlatformTx, DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT set_config('lock_timeout', '2s', true),
                set_config('statement_timeout', '5s', true),
                set_config('idle_in_transaction_session_timeout', '5s', true)",
    )
    .execute(&mut *tx)
    .await?;
    Ok(PlatformTx { tx })
}
