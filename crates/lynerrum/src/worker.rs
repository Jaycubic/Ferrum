// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use lynerrum_db::{DbError, TenantScope, WorkerDb, idempotency};
use lynerrum_stock::StockError;

use crate::jobs::{self, Tools};
use crate::shutdown::Stop;

const PAUSE: Duration = Duration::from_secs(10);
/// A caller may repeat a request this long and get the first answer.
const KEEP_RECORDS: Duration = Duration::from_secs(24 * 3600);
/// Holds returned in one transaction. Small, because buyers wait for their rows.
const BATCH: u64 = 100;
/// Records deleted in one transaction.
const PURGE_BATCH: u64 = 1_000;

/// How long one tenant may take in a round. A database that stops answering would
/// otherwise keep the others waiting for ever.
const TENANT_TIME: Duration = Duration::from_secs(60);
const LIST_TIME: Duration = Duration::from_secs(20);

/// What one round did, over all tenants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Round {
    pub holds_expired: u64,
    pub records_purged: u64,
    /// Things done by the jobs of the other modules.
    pub jobs_done: u64,
    pub tenants_failed: u64,
}

/// Works in rounds until told to stop. A tenant that has begun is finished.
pub async fn run(tools: &Tools, stop: &Stop) {
    while !stop.asked() {
        match round(tools, KEEP_RECORDS, TENANT_TIME, stop).await {
            Ok(done) if done == Round::default() => tracing::debug!("nothing to do"),
            Ok(done) => tracing::info!(
                holds_expired = done.holds_expired,
                records_purged = done.records_purged,
                jobs_done = done.jobs_done,
                tenants_failed = done.tenants_failed,
                "round finished"
            ),
            Err(error) => tracing::error!(%error, "could not list the tenants"),
        }
        tokio::select! {
            () = stop.wait() => {}
            () = tokio::time::sleep(PAUSE) => {}
        }
    }
}

/// Looks after each tenant once. A failure is logged and does not stop the others.
/// Work a tenant did before its time ran out stays done, because each step commits.
pub async fn round(
    tools: &Tools,
    keep_records: Duration,
    tenant_time: Duration,
    stop: &Stop,
) -> Result<Round, DbError> {
    let mut done = Round::default();
    let began = Instant::now();
    let list = async {
        let open = tools.db.active_tenants().await?;
        let shut = tools.db.suspended_tenants().await?;
        let shut = shut.into_iter().map(|scope| (scope, false));
        Ok::<_, DbError>(open.into_iter().map(|scope| (scope, true)).chain(shut))
    };
    let tenants = tokio::time::timeout(LIST_TIME, list)
        .await
        .map_err(|_| DbError::Busy)??;
    for (scope, open) in tenants {
        if stop.asked() {
            break;
        }
        let work = async {
            if open {
                one_tenant(tools, &scope, keep_records, &mut done).await;
            } else {
                let (jobs_done, jobs_failed) = jobs::run_money(tools, &scope).await;
                done.jobs_done += jobs_done;
                done.tenants_failed += u64::from(jobs_failed > 0);
            }
        };
        if tokio::time::timeout(tenant_time, work).await.is_err() {
            done.tenants_failed += 1;
            tracing::error!(tenant = %scope.tenant(), "this tenant took too long");
        }
    }
    jobs::console::beat(tools, began.elapsed(), done.jobs_done, done.tenants_failed).await?;
    Ok(done)
}

async fn one_tenant(tools: &Tools, scope: &TenantScope, keep_records: Duration, done: &mut Round) {
    let (jobs_done, jobs_failed) = jobs::run_all(tools, scope).await;
    done.jobs_done += jobs_done;
    let result = look_after(&tools.db, scope, keep_records, done).await;
    if result.is_err() || jobs_failed > 0 {
        done.tenants_failed += 1;
    }
    if let Err(error) = result {
        tracing::error!(tenant = %scope.tenant(), %error, "could not finish this tenant");
    }
}

async fn look_after(
    db: &WorkerDb,
    scope: &TenantScope,
    keep_records: Duration,
    done: &mut Round,
) -> Result<(), StockError> {
    loop {
        let mut tx = db.tenant_tx(scope, "worker.expire").await?;
        let expired = lynerrum_stock::expire_due(&mut tx, BATCH.cast_signed()).await?;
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
    use lynerrum_db::idempotency::{self, Begin, IdempotencyKey};
    use lynerrum_db::test_support::{self, TestDb};
    use lynerrum_db::{TenantScope, TenantTx};
    use lynerrum_kernel::{LocationId, Qty, VariantId};
    use lynerrum_stock::{Line, level, receive, reserve};
    use uuid::Uuid;

    use super::*;
    use crate::mailer::Mailer;

    const OP: &str = "test";

    fn tools(t: &TestDb) -> Tools {
        Tools {
            db: t.worker.clone(),
            vault: lynerrum_vault::Vault::from_hex(&"5a".repeat(32)).unwrap(),
            mailer: Mailer::Log,
        }
    }

    async fn once(t: &TestDb, keep_records: Duration) -> Result<Round, DbError> {
        let (_count, stop) = Stop::by_hand();
        round(&tools(t), keep_records, TENANT_TIME, &stop).await
    }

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

        let kept = once(&t, Duration::from_secs(3600)).await.unwrap();
        assert_eq!((kept.holds_expired, kept.records_purged), (2, 0));
        assert_eq!(held(&t, &a, in_a).await + held(&t, &b, in_b).await, 0);

        let purged = once(&t, Duration::ZERO).await.unwrap();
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

        let done = once(&t, Duration::ZERO).await.unwrap();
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

        let done = once(&t, Duration::ZERO).await.unwrap();
        assert_eq!(done.tenants_failed, 1);
        assert_eq!(done.records_purged, 1);
        assert_eq!(held(&t, &b, in_b).await, 0);
    }

    #[tokio::test]
    async fn a_slow_tenant_is_left_and_stopping_skips_the_rest() {
        let t = test_support::fresh().await;
        let (a, b) = (t.tenant("a").await, t.tenant("b").await);
        leftovers(&t, &a).await;
        let in_b = leftovers(&t, &b).await;
        let mut blocker = t.db.tenant_tx(&a, OP).await.unwrap();
        sqlx::query("SELECT 1 FROM stock.hold WHERE tenant_id = $1 FOR UPDATE")
            .bind(a.tenant().0)
            .execute(blocker.conn())
            .await
            .unwrap();
        sqlx::query("SELECT 1 FROM platform.idempotency WHERE tenant_id = $1 FOR UPDATE")
            .bind(a.tenant().0)
            .execute(blocker.conn())
            .await
            .unwrap();

        // Asked to stop: no tenant is begun.
        let (count, stop) = Stop::by_hand();
        count.send_replace(1);
        let tools = tools(&t);
        let none = round(&tools, Duration::ZERO, TENANT_TIME, &stop).await;
        assert_eq!(none.unwrap(), Round::default());

        // Less than the two seconds that the database waits for a lock.
        let (_count, stop) = Stop::by_hand();
        let short = Duration::from_millis(1_500);
        let done = round(&tools, Duration::ZERO, short, &stop).await.unwrap();
        assert_eq!(done.tenants_failed, 1);
        assert_eq!(held(&t, &b, in_b).await, 0);
    }

    #[tokio::test]
    async fn waiting_mail_is_sent_once() {
        let t = test_support::fresh().await;
        let a = t.tenant("a").await;
        let tools = tools(&t);
        let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
        lynerrum_identity::queue_mail(&mut tx, &tools.vault, "x@example.test", "Hello", "Text")
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let off = Tools {
            mailer: Mailer::Off,
            ..tools.clone()
        };
        let (_count, stop) = Stop::by_hand();
        for (tools, expected) in [(&off, 0), (&tools, 1), (&tools, 0)] {
            let done = round(tools, Duration::ZERO, TENANT_TIME, &stop).await;
            let done = done.unwrap();
            assert_eq!((done.jobs_done, done.tenants_failed), (expected, 0));
        }
    }

    /// The buyers of a suspended shop get their money, and nothing else happens.
    #[tokio::test]
    async fn a_suspended_shop_still_returns_money() {
        use lynerrum_kernel::{Currency, Money};
        use lynerrum_payments::{Method, NewPayment, Settings};

        let t = test_support::fresh().await;
        let a = t.tenant("a").await;
        let tools = tools(&t);
        let line = leftovers(&t, &a).await;
        let new = NewPayment {
            payment: Uuid::now_v7(),
            order: Uuid::now_v7(),
            party: None,
            method: Method::Test,
            amount: Money::new(1_000, Currency::INR),
        };
        let own = tools.vault.tenant(a.tenant());
        let settings = Settings {
            test: true,
            ..Settings::default()
        };
        let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
        lynerrum_payments::save_settings(&mut tx, &own, &settings, None, None)
            .await
            .unwrap();
        lynerrum_payments::start(&mut tx, &own, &new).await.unwrap();
        lynerrum_payments::test_outcome(&mut tx, new.payment, true)
            .await
            .unwrap();
        lynerrum_payments::refund_unplaceable(&mut tx, new.payment)
            .await
            .unwrap();
        lynerrum_identity::queue_mail(&mut tx, &tools.vault, "x@example.test", "Hello", "Text")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        t.owner.set_active(a.tenant(), false).await.unwrap();

        let done = once(&t, Duration::ZERO).await.unwrap();
        // The outcome of the payment, and the refund.
        let expected = Round {
            jobs_done: 2,
            ..Round::default()
        };
        assert_eq!(done, expected);
        let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
        let paid = lynerrum_payments::find(&mut tx, new.payment).await.unwrap();
        assert_eq!(paid.refunded, new.amount);
        let mail = lynerrum_identity::mail::waiting(&mut tx).await.unwrap();
        assert_eq!(mail, 1);
        drop(tx);
        assert_eq!(held(&t, &a, line).await, 2);
    }
}
