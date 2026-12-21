// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use ferrum_db::{DbError, TenantScope, WorkerDb, idempotency};
use ferrum_stock::StockError;

const PAUSE: Duration = Duration::from_secs(10);
/// A caller may repeat a request this long and get the first answer.
const KEEP_RECORDS: Duration = Duration::from_secs(24 * 3600);
/// Holds returned in one transaction. Small, because buyers wait for their rows.
const BATCH: u64 = 100;
/// Records deleted in one transaction.
const PURGE_BATCH: u64 = 1_000;

/// What one round did, over all tenants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Round {
    pub holds_expired: u64,
    pub records_purged: u64,
    pub tenants_failed: u64,
}

/// Works in rounds until told to stop. A round that has begun is finished.
pub async fn run(db: &WorkerDb, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    loop {
        match round(db, KEEP_RECORDS).await {
            Ok(done) if done == Round::default() => tracing::debug!("nothing to do"),
            Ok(done) => tracing::info!(
                holds_expired = done.holds_expired,
                records_purged = done.records_purged,
                tenants_failed = done.tenants_failed,
                "round finished"
            ),
            Err(error) => tracing::error!(%error, "could not list the tenants"),
        }
        tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(PAUSE) => {}
        }
    }
}

/// Looks after each tenant once. A failure is logged and does not stop the others.
pub async fn round(db: &WorkerDb, keep_records: Duration) -> Result<Round, DbError> {
    let mut done = Round::default();
    for scope in db.active_tenants().await? {
        if let Err(error) = look_after(db, &scope, keep_records, &mut done).await {
            done.tenants_failed += 1;
            tracing::error!(tenant = %scope.tenant(), %error, "could not finish this tenant");
        }
    }
    Ok(done)
}

async fn look_after(
    db: &WorkerDb,
    scope: &TenantScope,
    keep_records: Duration,
    done: &mut Round,
) -> Result<(), StockError> {
    loop {
        let mut tx = db.tenant_tx(scope, "worker.expire").await?;
        let expired = ferrum_stock::expire_due(&mut tx, BATCH.cast_signed()).await?;
        tx.commit().await?;
        done.holds_expired += expired;
        if expired < BATCH {
            break;
        }
    }
    loop {
        let mut tx = db.tenant_tx(scope, "worker.purge").await?;
        let purged = idempotency::purge(&mut tx, keep_records, PURGE_BATCH.cast_signed()).await?;
        tx.commit().await?;
        done.records_purged += purged;
        if purged < PURGE_BATCH {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ferrum_db::idempotency::{self, Begin, IdempotencyKey};
    use ferrum_db::test_support::{self, TestDb};
    use ferrum_db::{TenantScope, TenantTx};
    use ferrum_kernel::{LocationId, Qty, VariantId};
    use ferrum_stock::{Line, level, receive, reserve};
    use uuid::Uuid;

    use super::*;

    const OP: &str = "test";

    /// Leaves one expired hold of 2 units and one idempotency record.
    async fn leftovers(t: &TestDb, scope: &TenantScope) -> Line {
        let line = Line {
            variant: VariantId(Uuid::now_v7()),
            location: LocationId(Uuid::now_v7()),
            qty: Qty::new(2).unwrap(),
        };
        let mut tx = t.db.tenant_tx(scope, OP).await.unwrap();
        receive(&mut tx, line).await.unwrap();
        reserve(&mut tx, &[line], Duration::ZERO).await.unwrap();
        begin(&mut tx).await;
        tx.commit().await.unwrap();
        line
    }

    async fn begin(tx: &mut TenantTx) -> Begin {
        let key = IdempotencyKey::parse("order-0001").unwrap();
        idempotency::begin(tx, OP, &key, b"body").await.unwrap()
    }

    async fn held(t: &TestDb, scope: &TenantScope, line: Line) -> i64 {
        let mut tx = t.db.tenant_tx(scope, OP).await.unwrap();
        level(&mut tx, line.variant, line.location)
            .await
            .unwrap()
            .held
    }

    #[tokio::test]
    async fn returns_expired_holds_and_purges_old_records_of_every_tenant() {
        let t = test_support::fresh().await;
        let (a, b) = (t.tenant("a").await, t.tenant("b").await);
        let (in_a, in_b) = (leftovers(&t, &a).await, leftovers(&t, &b).await);

        let kept = round(&t.worker, Duration::from_secs(3600)).await.unwrap();
        assert_eq!((kept.holds_expired, kept.records_purged), (2, 0));
        assert_eq!(held(&t, &a, in_a).await + held(&t, &b, in_b).await, 0);

        let purged = round(&t.worker, Duration::ZERO).await.unwrap();
        assert_eq!((purged.holds_expired, purged.records_purged), (0, 2));
        assert_eq!(purged.tenants_failed, 0);
    }

    #[tokio::test]
    async fn a_backlog_larger_than_one_batch_is_cleared() {
        let t = test_support::fresh().await;
        let a = t.tenant("a").await;
        let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
        sqlx::query(
            "INSERT INTO platform.idempotency (tenant_id, op, key, request_hash)
             SELECT $1, 'test', 'attempt-' || n, sha256('') FROM generate_series(1, 2500) AS n",
        )
        .bind(a.tenant().0)
        .execute(tx.conn())
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let done = round(&t.worker, Duration::ZERO).await.unwrap();
        assert_eq!((done.records_purged, done.tenants_failed), (2500, 0));
    }

    #[tokio::test]
    async fn one_tenants_failure_does_not_stop_the_others() {
        let t = test_support::fresh().await;
        let (a, b) = (t.tenant("a").await, t.tenant("b").await);
        leftovers(&t, &a).await;
        let in_b = leftovers(&t, &b).await;

        // Somebody else keeps the first tenant's record locked.
        let mut blocker = t.db.tenant_tx(&a, OP).await.unwrap();
        sqlx::query("SELECT 1 FROM platform.idempotency WHERE tenant_id = $1 FOR UPDATE")
            .bind(a.tenant().0)
            .execute(blocker.conn())
            .await
            .unwrap();

        let done = round(&t.worker, Duration::ZERO).await.unwrap();
        assert_eq!(done.tenants_failed, 1);
        assert_eq!(done.records_purged, 1);
        assert_eq!(held(&t, &b, in_b).await, 0);
    }
}
