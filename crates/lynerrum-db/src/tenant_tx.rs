// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Instant;

use lynerrum_kernel::TenantId;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::{DbError, TenantScope};

/// A transaction that sees and changes one tenant's rows. Dropping it without
/// [`TenantTx::commit`] undoes everything.
pub struct TenantTx {
    tx: Transaction<'static, Postgres>,
    tenant: TenantId,
    held: Held,
}

impl TenantTx {
    #[must_use]
    pub fn tenant(&self) -> TenantId {
        self.tenant
    }

    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    pub async fn commit(mut self) -> Result<(), DbError> {
        self.tx.commit().await?;
        self.held.committed = true;
        Ok(())
    }
}

/// Logs how long a business operation kept a connection.
struct Held {
    op: &'static str,
    since: Instant,
    committed: bool,
}

impl Drop for Held {
    fn drop(&mut self) {
        tracing::debug!(
            op = self.op,
            held_us = u64::try_from(self.since.elapsed().as_micros()).unwrap_or(u64::MAX),
            committed = self.committed,
            "tenant transaction ended"
        );
    }
}

pub(crate) async fn open(
    pool: &PgPool,
    scope: &TenantScope,
    op: &'static str,
) -> Result<TenantTx, DbError> {
    let mut tx = pool.begin().await?;
    let held = Held {
        op,
        since: Instant::now(),
        committed: false,
    };
    let tenant = scope.tenant();
    // `true` makes each setting end with the transaction, so the next user of
    // this connection starts with none.
    sqlx::query(
        "SELECT set_config('lynerrum.tenant_id', $1, true),
                set_config('lock_timeout', '2s', true),
                set_config('statement_timeout', '5s', true),
                set_config('idle_in_transaction_session_timeout', '5s', true)",
    )
    .bind(tenant.to_string())
    .execute(&mut *tx)
    .await?;
    Ok(TenantTx { tx, tenant, held })
}
