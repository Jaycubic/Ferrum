// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use lynerrum_db::TenantScope;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_journal::{
    Checker, Data, JournalError, Kind, Summary, append, check_lines, entries, export_header,
    export_seal, public_key, seal_batch, seals, verify_step,
};
use lynerrum_vault::{TenantVault, Vault};
use tokio::task::JoinSet;
use uuid::Uuid;

fn vault_of(scope: &TenantScope) -> TenantVault {
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    vault.tenant(scope.tenant())
}

async fn write(t: &TestDb, scope: &TenantScope, count: i64) {
    let mut tx = t.db.tenant_tx(scope, "test").await.unwrap();
    for i in 0..count {
        let data = Data::new().count("units", i);
        append(&mut tx, Kind::OrderPlaced, Uuid::now_v7(), data)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
}

async fn seal(t: &TestDb, scope: &TenantScope, limit: i64) -> u64 {
    let mut tx = t.worker.tenant_tx(scope, "test").await.unwrap();
    let sealed = seal_batch(&mut tx, &vault_of(scope), limit).await.unwrap();
    tx.commit().await.unwrap();
    sealed
}

async fn verify(t: &TestDb, scope: &TenantScope) -> Summary {
    let key = public_key(&vault_of(scope)).unwrap();
    let mut checker = Checker::new(scope.tenant().0, key);
    let mut last = 0;
    loop {
        let mut tx = t.owner.tenant_tx(scope, "test").await.unwrap();
        match verify_step(&mut tx, &mut checker, last).await.unwrap() {
            Some(seal) => last = seal,
            None => return checker.finish(),
        }
    }
}

/// Changes the journal as somebody with the owner's password could.
async fn tamper(t: &TestDb, scope: &TenantScope, statements: &[&'static str]) {
    let mut tx = t.owner.tenant_tx(scope, "test").await.unwrap();
    for table in [
        "ALTER TABLE journal.event DISABLE TRIGGER USER",
        "ALTER TABLE journal.seal DISABLE TRIGGER USER",
    ] {
        sqlx::query(table).execute(tx.conn()).await.unwrap();
    }
    for sql in statements {
        let done = sqlx::query(*sql).execute(tx.conn()).await.unwrap();
        assert!(done.rows_affected() > 0, "{sql}");
    }
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn an_event_stands_or_falls_with_its_transaction() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let entity = Uuid::now_v7();
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    append(&mut tx, Kind::OrderPaid, entity, Data::new())
        .await
        .unwrap();
    drop(tx);
    write(&t, &a, 2).await;
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    assert!(
        entries(&mut tx, Some(entity), None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let all = entries(&mut tx, None, None, 10).await.unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|e| e.seq.is_none()));
    assert!(all[0].position > all[1].position, "the newest first");
    let older = entries(&mut tx, None, Some(all[0].position), 10)
        .await
        .unwrap();
    assert_eq!(older, all[1..]);

    let refused = append(
        &mut tx,
        Kind::OrderPaid,
        entity,
        Data::new().word("customer_email", "x"),
    )
    .await;
    assert!(matches!(refused, Err(JournalError::Refused(_))));
}

#[tokio::test]
async fn batches_make_one_chain() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    assert_eq!(seal(&t, &a, 4).await, 0);
    write(&t, &a, 10).await;
    let mut sealed = Vec::new();
    loop {
        match seal(&t, &a, 4).await {
            0 => break,
            n => sealed.push(n),
        }
    }
    assert_eq!(sealed, [4, 4, 2]);
    let summary = verify(&t, &a).await;
    assert_eq!((summary.events, summary.seals), (10, 3));
    assert_eq!(summary.findings, []);

    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let list = seals(&mut tx, None, 10).await.unwrap();
    assert_eq!(summary.last_hash.as_ref(), Some(&list[0].hash));
    assert_eq!(list[0].previous_hash, list[1].hash);
    assert_eq!((list[2].first_seq, list[2].last_seq), (1, 4));
}

/// A transaction that began first commits last, after others were sealed. Nothing
/// is skipped and no number is missing.
#[tokio::test]
async fn a_late_commit_is_sealed_later_and_leaves_no_gap() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let late = Uuid::now_v7();
    let mut slow = t.db.tenant_tx(&a, "test").await.unwrap();
    append(&mut slow, Kind::OrderPaid, late, Data::new())
        .await
        .unwrap();
    write(&t, &a, 3).await;
    assert_eq!(seal(&t, &a, 100).await, 3);
    slow.commit().await.unwrap();
    assert_eq!(seal(&t, &a, 100).await, 1);
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let found = entries(&mut tx, Some(late), None, 10).await.unwrap();
    assert_eq!(found[0].seq, Some(4));
    let summary = verify(&t, &a).await;
    assert_eq!((summary.events, summary.findings), (4, vec![]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_writers_and_sealers_make_one_sound_chain() {
    let t = std::sync::Arc::new(test_support::fresh().await);
    let a = t.tenant("a").await;
    let mut writers = JoinSet::new();
    for i in 0..8_u64 {
        let (t, a) = (t.clone(), a.clone());
        writers.spawn(async move {
            for n in 0..15 {
                let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
                for _ in 0..2 {
                    let data = Data::new().count("units", n);
                    append(&mut tx, Kind::StockReceived, Uuid::now_v7(), data)
                        .await
                        .unwrap();
                }
                tokio::time::sleep(Duration::from_millis((i * 7) % 11)).await;
                // One in five changes its mind, which leaves holes in the positions.
                if n % 5 == 4 {
                    drop(tx);
                } else {
                    tx.commit().await.unwrap();
                }
            }
        });
    }
    let mut sealers = JoinSet::new();
    for _ in 0..3 {
        let (t, a) = (t.clone(), a.clone());
        sealers.spawn(async move {
            for _ in 0..40 {
                seal(&t, &a, 7).await;
            }
        });
    }
    writers.join_all().await;
    sealers.join_all().await;
    while seal(&t, &a, 50).await > 0 {}
    let summary = verify(&t, &a).await;
    assert_eq!(summary.events, 8 * 12 * 2);
    assert_eq!(summary.findings, []);
}

/// T16: every way of altering a sealed journal is found, even by somebody who can
/// switch off the database's own protection.
#[tokio::test]
async fn altering_the_database_is_found() {
    let cases: [&[&'static str]; 9] = [
        // Changed.
        &["UPDATE journal.event SET data = '{\"units\": 99}' WHERE seq = 3"],
        &["UPDATE journal.event SET entity_id = uuidv7() WHERE seq = 3"],
        &["UPDATE journal.event SET at = at + interval '1 second' WHERE seq = 3"],
        &["UPDATE journal.seal SET sealed_at = sealed_at + interval '1 second' WHERE seal_no = 2"],
        // Removed, alone and with its seal.
        &["DELETE FROM journal.event WHERE seq = 3"],
        &[
            "DELETE FROM journal.event WHERE seal_no = 2",
            "DELETE FROM journal.seal WHERE seal_no = 2",
        ],
        // Reordered.
        &[
            "UPDATE journal.event SET seq = 100 WHERE seq = 2",
            "UPDATE journal.event SET seq = 2 WHERE seq = 3",
            "UPDATE journal.event SET seq = 3 WHERE seq = 100",
        ],
        // Inserted: beside the others, and in the place of one that was removed.
        &[
            "INSERT INTO journal.event (tenant_id, kind, entity_id, data, seq, seal_no)
           SELECT tenant_id, kind, entity_id, data, 100, 2 FROM journal.event WHERE seq = 3",
        ],
        &[
            "UPDATE journal.event SET seq = 200 WHERE seq = 3",
            "INSERT INTO journal.event (tenant_id, kind, entity_id, data, seq, seal_no)
             SELECT tenant_id, kind, entity_id, data, 3, 2 FROM journal.event WHERE seq = 200",
            "DELETE FROM journal.event WHERE seq = 200",
        ],
    ];
    let t = test_support::fresh().await;
    for (i, statements) in cases.into_iter().enumerate() {
        let a = t.tenant(&format!("shop-{i}")).await;
        for _ in 0..3 {
            write(&t, &a, 2).await;
            seal(&t, &a, 10).await;
        }
        assert_eq!(verify(&t, &a).await.findings, []);
        tamper(&t, &a, statements).await;
        assert!(!verify(&t, &a).await.findings.is_empty(), "case {i}");
    }
}

/// T16: with its protection on, nobody can alter the journal at all.
#[tokio::test]
async fn no_role_can_change_the_journal() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    write(&t, &a, 2).await;
    seal(&t, &a, 1).await;
    for sql in [
        "UPDATE journal.event SET data = '{}'",
        "UPDATE journal.event SET seq = 9 WHERE seq = 1",
        "UPDATE journal.event SET seq = NULL, seal_no = NULL",
        "DELETE FROM journal.event",
        "TRUNCATE journal.event CASCADE",
        "UPDATE journal.seal SET hash = previous_hash",
        "DELETE FROM journal.seal",
        "TRUNCATE journal.seal CASCADE",
    ] {
        for who in ["app", "worker", "owner"] {
            let tx = match who {
                "app" => t.db.tenant_tx(&a, "test").await,
                "worker" => t.worker.tenant_tx(&a, "test").await,
                _ => t.owner.tenant_tx(&a, "test").await,
            };
            let mut tx = tx.unwrap();
            let result = sqlx::query(sql).execute(tx.conn()).await;
            assert!(result.is_err(), "{who}: {sql}");
        }
    }
    // The server can neither seal nor write an event that looks sealed or old.
    for sql in [
        "INSERT INTO journal.event (tenant_id, kind, entity_id, data, seq, seal_no)
         SELECT tenant_id, kind, entity_id, data, 2, 1 FROM journal.event",
        "INSERT INTO journal.event (tenant_id, kind, entity_id, data, at)
         SELECT tenant_id, kind, entity_id, data, at FROM journal.event",
        "INSERT INTO journal.seal SELECT * FROM journal.seal",
    ] {
        let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
        assert!(sqlx::query(sql).execute(tx.conn()).await.is_err(), "{sql}");
    }
}

#[tokio::test]
async fn an_export_can_be_checked_without_the_database() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    write(&t, &a, 5).await;
    while seal(&t, &a, 2).await > 0 {}
    // Not sealed yet, so not part of the export.
    write(&t, &a, 1).await;

    let vault = vault_of(&a);
    let mut file = export_header(a.tenant().0, &vault).unwrap();
    let mut last = 0;
    loop {
        let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
        let Some((seal, lines)) = export_seal(&mut tx, last).await.unwrap() else {
            break;
        };
        file.push_str(&lines);
        last = seal;
    }
    let check = |text: &str| {
        let lines = text.lines().map(|l| Ok::<_, ()>(l.to_owned()));
        check_lines(lines, None).unwrap()
    };
    let summary = check(&file);
    assert_eq!((summary.events, summary.seals), (5, 3));
    assert_eq!(summary.findings, []);
    assert_eq!(summary.last_hash, verify(&t, &a).await.last_hash);
    let changed = file.replacen("\"units\":3", "\"units\":4", 1);
    assert_ne!(changed, file);
    assert!(!check(&changed).findings.is_empty());
}

/// T1 for the journal's tables, those of webhooks included.
#[tokio::test]
async fn every_table_hides_other_tenants() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let client = lynerrum_net::Client::default();
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let url = "https://hooks.example.test/";
    let events = ["order.placed".to_owned()];
    lynerrum_journal::webhook::create(&mut tx, &vault_of(&a), &client, url, &events, None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    write(&t, &a, 1).await;
    seal(&t, &a, 10).await;

    for sql in [
        "SELECT count(*) FROM journal.event",
        "SELECT count(*) FROM journal.seal",
        "SELECT count(*) FROM journal.webhook",
        "SELECT count(*) FROM journal.delivery",
    ] {
        let mut mine = t.db.tenant_tx(&a, "test").await.unwrap();
        let count: i64 = sqlx::query_scalar(sql)
            .fetch_one(mine.conn())
            .await
            .unwrap();
        assert!(count > 0, "{sql}");
        let mut other = t.db.tenant_tx(&b, "test").await.unwrap();
        let count: i64 = sqlx::query_scalar(sql)
            .fetch_one(other.conn())
            .await
            .unwrap();
        assert_eq!(count, 0, "{sql}");
        let count: i64 = sqlx::query_scalar(sql)
            .fetch_one(t.db.pool())
            .await
            .unwrap();
        assert_eq!(count, 0, "{sql}");
    }
    let mut tx = t.db.tenant_tx(&b, "test").await.unwrap();
    assert!(entries(&mut tx, None, None, 10).await.unwrap().is_empty());
    assert!(seals(&mut tx, None, 10).await.unwrap().is_empty());
    let foreign = "INSERT INTO journal.event (tenant_id, kind, entity_id, data)
                   VALUES ($1, 'order.paid', $1, '{}')";
    let result = sqlx::query(foreign)
        .bind(a.tenant().0)
        .execute(tx.conn())
        .await;
    assert!(result.is_err());
}
