// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use lynerrum_db::idempotency::{Begin, IdempotencyKey, Stored, begin, finish, purge};
use lynerrum_db::{DbError, test_support};
use serde_json::json;
use tokio::task::JoinSet;
use uuid::Uuid;

const OP: &str = "test.create";

fn key(s: &str) -> IdempotencyKey {
    IdempotencyKey::parse(s).unwrap()
}

#[tokio::test]
async fn second_call_replays_the_first_answer() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let k = key("order-0001");
    let answer = Stored {
        status: 201,
        body: json!({ "id": 7, "note": "₹1,200" }),
    };

    let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
    assert!(matches!(
        begin(&mut tx, OP, &k, b"body").await.unwrap(),
        Begin::Fresh
    ));
    finish(&mut tx, OP, &k, &answer).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
    let Begin::Replay(stored) = begin(&mut tx, OP, &k, b"body").await.unwrap() else {
        panic!("expected a replay");
    };
    assert_eq!((stored.status, stored.body), (answer.status, answer.body));
}

#[tokio::test]
async fn same_key_other_body_is_a_mismatch() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let k = key("order-0001");
    let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
    begin(&mut tx, OP, &k, b"one").await.unwrap();
    let stored = Stored {
        status: 200,
        body: json!(null),
    };
    finish(&mut tx, OP, &k, &stored).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
    assert!(matches!(
        begin(&mut tx, OP, &k, b"two").await.unwrap(),
        Begin::Mismatch
    ));
}

#[tokio::test]
async fn rollback_forgets_the_key() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let k = key("order-0001");
    for _ in 0..2 {
        let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
        assert!(matches!(
            begin(&mut tx, OP, &k, b"body").await.unwrap(),
            Begin::Fresh
        ));
        drop(tx);
    }
}

#[tokio::test]
async fn tenants_and_operations_do_not_share_keys() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let k = key("order-0001");
    for (scope, op) in [(&a, OP), (&b, OP), (&a, "test.other")] {
        let mut tx = t.db.tenant_tx(scope, op).await.unwrap();
        assert!(matches!(
            begin(&mut tx, op, &k, b"body").await.unwrap(),
            Begin::Fresh
        ));
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn simultaneous_duplicates_run_once() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut tasks = JoinSet::new();
    for _ in 0..20 {
        let (db, a) = (t.db.clone(), a.clone());
        tasks.spawn(async move {
            let k = key("order-0001");
            let mut tx = db.tenant_tx(&a, OP).await.unwrap();
            match begin(&mut tx, OP, &k, b"body").await.unwrap() {
                Begin::Fresh => {
                    sqlx::query(
                        "INSERT INTO platform.setting (tenant_id, key, value) VALUES ($1, $2, '1')",
                    )
                    .bind(a.tenant().0)
                    .bind(Uuid::now_v7().to_string())
                    .execute(tx.conn())
                    .await
                    .unwrap();
                    let stored = Stored {
                        status: 201,
                        body: json!("done"),
                    };
                    finish(&mut tx, OP, &k, &stored).await.unwrap();
                    tx.commit().await.unwrap();
                }
                Begin::Replay(stored) => assert_eq!(stored.body, json!("done")),
                Begin::Mismatch => panic!("the bodies are equal"),
            }
        });
    }
    while let Some(done) = tasks.join_next().await {
        done.unwrap();
    }

    let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
    let markers: i64 = sqlx::query_scalar("SELECT count(*) FROM platform.setting")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    assert_eq!(markers, 1);
}

#[tokio::test]
async fn a_stuck_first_request_reports_busy() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let k = key("order-0001");
    let mut first = t.db.tenant_tx(&a, OP).await.unwrap();
    begin(&mut first, OP, &k, b"body").await.unwrap();

    let mut second = t.db.tenant_tx(&a, OP).await.unwrap();
    let start = Instant::now();
    let result = begin(&mut second, OP, &k, b"body").await;
    assert!(matches!(result, Err(DbError::Busy)));
    let waited = start.elapsed();
    assert!(
        (Duration::from_millis(1_900)..Duration::from_secs(4)).contains(&waited),
        "{waited:?}"
    );
}

#[tokio::test]
async fn purge_removes_only_old_records_of_one_tenant() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let k = key("order-0001");
    for scope in [&a, &b] {
        let mut tx = t.db.tenant_tx(scope, OP).await.unwrap();
        begin(&mut tx, OP, &k, b"body").await.unwrap();
        tx.commit().await.unwrap();
    }

    let mut tx = t.worker.tenant_tx(&a, "test.purge").await.unwrap();
    let day = Duration::from_secs(24 * 60 * 60);
    assert_eq!(purge(&mut tx, day, 10).await.unwrap(), 0);
    assert_eq!(purge(&mut tx, Duration::ZERO, 10).await.unwrap(), 1);
    tx.commit().await.unwrap();

    let mut tx = t.db.tenant_tx(&b, OP).await.unwrap();
    assert!(!matches!(
        begin(&mut tx, OP, &k, b"body").await,
        Ok(Begin::Fresh)
    ));
}

/// Records are kept for a day, so most are too new to delete. Reading them all in
/// every round would in time take longer than a statement may.
#[tokio::test]
async fn purge_reads_only_what_it_deletes() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut tx = t.db.tenant_tx(&a, OP).await.unwrap();
    sqlx::query(
        "INSERT INTO platform.idempotency (tenant_id, op, key, request_hash, created_at)
         SELECT $1, 'test', 'attempt-' || n, sha256(''),
                now() - CASE WHEN n <= 5 THEN interval '2 days' ELSE interval '0' END
         FROM generate_series(1, 5000) AS n",
    )
    .bind(a.tenant().0)
    .execute(tx.conn())
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("ANALYZE platform.idempotency")
        .execute(t.owner.pool())
        .await
        .unwrap();

    let mut tx = t.worker.tenant_tx(&a, "test.purge").await.unwrap();
    let day = Duration::from_secs(24 * 60 * 60);
    assert_eq!(purge(&mut tx, day, 3).await.unwrap(), 3);
    assert_eq!(purge(&mut tx, day, 3).await.unwrap(), 2);
    let read: i64 = sqlx::query_scalar(
        "SELECT seq_tup_read + idx_tup_fetch FROM pg_stat_xact_user_tables
         WHERE relid = 'platform.idempotency'::regclass",
    )
    .fetch_one(tx.conn())
    .await
    .unwrap();
    assert!(read < 50, "read {read} rows to delete 5");
}

#[test]
fn key_format() {
    for bad in [
        "",
        "1234567",
        &"x".repeat(129),
        "a b c d e",
        "naïve-key",
        "tab\tkey12",
    ] {
        assert!(IdempotencyKey::parse(bad).is_none(), "{bad:?}");
    }
    for good in ["12345678", &"x".repeat(128), "order_1!~"] {
        assert!(IdempotencyKey::parse(good).is_some(), "{good:?}");
    }
}
