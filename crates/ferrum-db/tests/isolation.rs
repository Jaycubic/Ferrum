// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ferrum_db::test_support::{self, TestDb};
use ferrum_db::{Db, DbError, TenantScope, WorkerDb, audit};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};

const COUNT: &str = "SELECT count(*) FROM platform.setting";

/// Two tenants, each with one setting called `name`.
async fn two_tenants() -> (TestDb, TenantScope, TenantScope) {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let b = t.tenant("b").await;
    for (scope, name) in [(&a, "a"), (&b, "b")] {
        let mut tx = t.db.tenant_tx(scope, "test.setup").await.unwrap();
        sqlx::query("INSERT INTO platform.setting (tenant_id, key, value) VALUES ($1, 'name', $2)")
            .bind(scope.tenant().0)
            .bind(json!(name))
            .execute(tx.conn())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    (t, a, b)
}

fn sqlstate(error: &sqlx::Error) -> String {
    let database = error.as_database_error().expect("a database error");
    database.code().expect("a SQLSTATE").into_owned()
}

#[tokio::test]
async fn a_tenant_sees_only_its_rows() {
    let (t, a, _) = two_tenants().await;
    let mut tx = t.db.tenant_tx(&a, "test.read").await.unwrap();
    let values: Vec<Value> = sqlx::query_scalar("SELECT value FROM platform.setting")
        .fetch_all(tx.conn())
        .await
        .unwrap();
    assert_eq!(values, vec![json!("a")]);
}

#[tokio::test]
async fn a_tenant_cannot_change_another_tenants_rows() {
    let (t, a, b) = two_tenants().await;
    let mut tx = t.db.tenant_tx(&a, "test.write").await.unwrap();
    let changed = sqlx::query("DELETE FROM platform.setting WHERE tenant_id = $1")
        .bind(b.tenant().0)
        .execute(tx.conn())
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 0);
}

#[tokio::test]
async fn writing_for_another_tenant_is_refused() {
    let (t, a, b) = two_tenants().await;
    let mut tx = t.db.tenant_tx(&a, "test.write").await.unwrap();
    let error =
        sqlx::query("INSERT INTO platform.setting (tenant_id, key, value) VALUES ($1, 'x', '1')")
            .bind(b.tenant().0)
            .execute(tx.conn())
            .await
            .unwrap_err();
    assert_eq!(sqlstate(&error), "42501");
}

#[tokio::test]
async fn no_tenant_means_no_rows() {
    let (t, _, _) = two_tenants().await;
    let mut raw = PgConnection::connect(&t.app_url).await.unwrap();
    let count: i64 = sqlx::query_scalar(COUNT).fetch_one(&mut raw).await.unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn a_reused_connection_forgets_the_tenant() {
    let (t, a, _) = two_tenants().await;
    let one = Db::connect(&t.app_url, 1).await.unwrap();
    let mut tx = one.tenant_tx(&a, "test.read").await.unwrap();
    let inside: i64 = sqlx::query_scalar(COUNT)
        .fetch_one(tx.conn())
        .await
        .unwrap();
    assert_eq!(inside, 1);
    tx.commit().await.unwrap();

    let after: i64 = sqlx::query_scalar(COUNT)
        .fetch_one(one.pool())
        .await
        .unwrap();
    assert_eq!(after, 0);
}

#[tokio::test]
async fn the_app_cannot_read_the_directory() {
    let t = test_support::fresh().await;
    for sql in [
        "SELECT count(*) FROM directory.api_key",
        "SELECT count(*) FROM directory.tenant",
        "SELECT count(*) FROM directory.active_tenants()",
    ] {
        let error = sqlx::query(sql).execute(t.db.pool()).await.unwrap_err();
        assert_eq!(sqlstate(&error), "42501", "{sql}");
    }
}

#[tokio::test]
async fn a_key_resolves_to_its_tenant_and_permissions() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let key = t
        .owner
        .create_key(a.tenant(), &["stock:read"])
        .await
        .unwrap();
    assert!(key.starts_with("fe_") && key.len() == 46, "{key}");

    let caller = t.db.resolve_key(&key).await.unwrap().unwrap();
    assert_eq!(caller.scope.tenant(), a.tenant());
    assert_eq!(caller.permissions, vec!["stock:read"]);
}

#[tokio::test]
async fn revoked_and_unknown_keys_resolve_to_none() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let revoked = t.owner.create_key(a.tenant(), &[]).await.unwrap();
    let suspended = t.owner.create_key(a.tenant(), &[]).await.unwrap();
    let mut admin = PgConnection::connect(&t.owner_url).await.unwrap();

    sqlx::query(
        "UPDATE directory.api_key SET revoked_at = now()
         WHERE key_hash = sha256(convert_to($1, 'UTF8'))",
    )
    .bind(&revoked)
    .execute(&mut admin)
    .await
    .unwrap();
    assert!(t.db.resolve_key(&revoked).await.unwrap().is_none());
    assert!(t.db.resolve_key(&suspended).await.unwrap().is_some());

    sqlx::query("UPDATE directory.tenant SET state = 'suspended'")
        .execute(&mut admin)
        .await
        .unwrap();
    assert!(t.db.resolve_key(&suspended).await.unwrap().is_none());
    assert!(t.worker.active_tenants().await.unwrap().is_empty());

    for unknown in ["", "fe_", "fe_nonsense", &format!("fe_{}", "A".repeat(43))] {
        assert!(t.db.resolve_key(unknown).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn the_worker_lists_active_tenants() {
    let (t, a, b) = two_tenants().await;
    let mut found: Vec<_> = t.worker.active_tenants().await.unwrap();
    found.sort_by_key(TenantScope::tenant);
    let found: Vec<_> = found.iter().map(TenantScope::tenant).collect();
    let mut expected = vec![a.tenant(), b.tenant()];
    expected.sort();
    assert_eq!(found, expected);
}

#[tokio::test]
async fn server_refuses_owner_and_superuser() {
    let t = test_support::fresh().await;
    for url in [&t.owner_url, &t.admin_url] {
        assert!(matches!(
            Db::connect(url, 1).await,
            Err(DbError::UnsafeRole(_))
        ));
        assert!(matches!(
            WorkerDb::connect(url).await,
            Err(DbError::UnsafeRole(_))
        ));
    }
}

#[tokio::test]
async fn transactions_carry_time_limits() {
    let (t, a, _) = two_tenants().await;
    let mut tx = t.db.tenant_tx(&a, "test.limits").await.unwrap();
    let limits: (String, String, String) = sqlx::query_as(
        "SELECT current_setting('lock_timeout'), current_setting('statement_timeout'),
                current_setting('idle_in_transaction_session_timeout')",
    )
    .fetch_one(tx.conn())
    .await
    .unwrap();
    assert_eq!(limits, ("2s".into(), "5s".into(), "5s".into()));
}

#[tokio::test]
async fn shipped_schema_passes_the_audit() {
    let t = test_support::fresh().await;
    let mut owner = PgConnection::connect(&t.owner_url).await.unwrap();
    assert_eq!(audit(&mut owner).await.unwrap(), Vec::<String>::new());
}

#[tokio::test]
async fn audit_catches_a_bad_table() {
    let t = test_support::fresh().await;
    let mut owner = PgConnection::connect(&t.owner_url).await.unwrap();
    sqlx::query("CREATE TABLE platform.bad (tenant_id uuid, code text UNIQUE)")
        .execute(&mut owner)
        .await
        .unwrap();
    assert_eq!(
        audit(&mut owner).await.unwrap(),
        vec![
            "platform.bad: bad_code_key does not start with tenant_id",
            "platform.bad: no policy",
            "platform.bad: row security is not enabled",
            "platform.bad: row security is not forced",
        ]
    );
}

#[test]
fn scope_cannot_be_forged() {
    trybuild::TestCases::new().compile_fail("tests/ui/forge_scope.rs");
}

#[tokio::test]
async fn a_deadlock_is_busy_not_a_failure() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut one = t.db.tenant_tx(&a, "test").await.unwrap();
    let mut two = t.db.tenant_tx(&a, "test").await.unwrap();
    let lock = "SELECT pg_advisory_xact_lock($1)";
    sqlx::query(lock)
        .bind(1i64)
        .execute(one.conn())
        .await
        .unwrap();
    sqlx::query(lock)
        .bind(2i64)
        .execute(two.conn())
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        async {
            let result = sqlx::query(lock).bind(2i64).execute(one.conn()).await;
            drop(one);
            result
        },
        async {
            let result = sqlx::query(lock).bind(1i64).execute(two.conn()).await;
            drop(two);
            result
        },
    );
    let error = first.err().or(second.err()).expect("one of them must lose");
    assert!(matches!(DbError::from(error), DbError::Busy));
    assert_eq!(t.deadlocks().await, 1);
}

#[test]
fn no_free_connection_is_busy() {
    let error = DbError::from(sqlx::Error::PoolTimedOut);
    assert!(matches!(error, DbError::Busy));
}

#[tokio::test]
async fn a_statement_that_takes_too_long_is_busy() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    sqlx::query("SET LOCAL statement_timeout = '50ms'")
        .execute(tx.conn())
        .await
        .unwrap();
    let error = sqlx::query("SELECT pg_sleep(5)")
        .execute(tx.conn())
        .await
        .unwrap_err();
    assert!(matches!(DbError::from(error), DbError::Busy));
}
