// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{Db, DbError, TenantScope, WorkerDb, audit, directory};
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
        "SELECT count(*) FROM directory.suspended_tenants()",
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
    assert!(key.starts_with("ly_") && key.len() == 46, "{key}");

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
    let shut = t.worker.suspended_tenants().await.unwrap();
    assert_eq!((shut.len(), shut[0].tenant()), (1, a.tenant()));

    for unknown in ["", "ly_", "ly_nonsense", &format!("ly_{}", "A".repeat(43))] {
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

/// Runs `sql` as the owner and returns what the audit then finds.
async fn findings_after(sql: &str) -> Vec<String> {
    let t = test_support::fresh().await;
    let mut owner = PgConnection::connect(&t.owner_url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut owner)
        .await
        .unwrap();
    // A new connection, because `sql` may have changed settings of this one.
    let mut owner = PgConnection::connect(&t.owner_url).await.unwrap();
    audit(&mut owner).await.unwrap()
}

const SAFE_TABLE: &str = "CREATE TABLE platform.x (tenant_id uuid PRIMARY KEY);
     ALTER TABLE platform.x ENABLE ROW LEVEL SECURITY;
     ALTER TABLE platform.x FORCE ROW LEVEL SECURITY;
     CREATE POLICY tenant ON platform.x
         USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));";

#[tokio::test]
async fn audit_reads_what_a_policy_says() {
    for (sql, finding) in [
        ("", None),
        (
            "CREATE POLICY open ON platform.x FOR SELECT USING (true);",
            Some("platform.x: policy open does not read by the tenant rule"),
        ),
        (
            "CREATE POLICY open ON platform.x USING (tenant_id IS NOT NULL);",
            Some("platform.x: policy open does not read by the tenant rule"),
        ),
        (
            "CREATE POLICY add ON platform.x FOR INSERT WITH CHECK (true);",
            Some("platform.x: policy add does not write by the tenant rule"),
        ),
        (
            "ALTER POLICY tenant ON platform.x WITH CHECK (true);",
            Some("platform.x: policy tenant does not write by the tenant rule"),
        ),
        (
            "ALTER POLICY tenant ON platform.x TO lynerrum_app;",
            Some("platform.x: no policy covers all commands and roles"),
        ),
        // A restrictive policy only takes rows away.
        (
            "CREATE POLICY less ON platform.x AS RESTRICTIVE FOR DELETE USING (false);",
            None,
        ),
        // A function that only looks like the built-in one.
        (
            "CREATE FUNCTION platform.current_setting(text, boolean) RETURNS text
                 LANGUAGE sql AS $$ SELECT '' $$;
             SET search_path = platform, pg_catalog;
             ALTER POLICY tenant ON platform.x USING
                 (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));",
            Some("platform.x: policy tenant does not read by the tenant rule"),
        ),
    ] {
        let expected: Vec<String> = finding.map(str::to_owned).into_iter().collect();
        let found = findings_after(&format!("{SAFE_TABLE}{sql}")).await;
        assert_eq!(found, expected, "{sql}");
    }
}

#[tokio::test]
async fn audit_reports_a_table_that_names_no_tenant() {
    assert_eq!(
        findings_after("CREATE TABLE platform.loose (id uuid PRIMARY KEY)").await,
        ["platform.loose: a table without tenant_id"]
    );
}

#[tokio::test]
async fn audit_reports_views_and_functions_with_their_owners_rights() {
    let found = findings_after(
        "CREATE VIEW platform.v AS SELECT * FROM platform.setting;
         CREATE VIEW platform.safe WITH (security_invoker = true)
             AS SELECT * FROM platform.setting;
         CREATE MATERIALIZED VIEW platform.m AS SELECT * FROM platform.setting;
         CREATE FUNCTION platform.f(uuid) RETURNS bigint LANGUAGE sql SECURITY DEFINER
             AS 'SELECT count(*) FROM platform.setting';",
    )
    .await;
    assert_eq!(
        found,
        [
            "platform.f(uuid): a function that uses its owner's rights and is not on the list",
            "platform.f(uuid): uses its owner's rights and everybody may call it",
            "platform.f(uuid): uses its owner's rights without a fixed search_path",
            "platform.m: a materialized view or foreign table cannot have row security",
            "platform.v: a view that uses its owner's rights",
        ]
    );
}

#[tokio::test]
async fn audit_reports_a_role_that_can_reach_the_directory() {
    let found = findings_after(
        "GRANT SELECT (id) ON directory.tenant TO lynerrum_app;
         GRANT DELETE ON directory.api_key TO lynerrum_worker;",
    )
    .await;
    assert_eq!(
        found,
        [
            "directory.api_key: role lynerrum_worker can reach it",
            "directory.tenant: role lynerrum_app can reach it",
        ]
    );
}

/// The role that makes backups reads everything and nothing else. Everything here is
/// rolled back, because roles belong to all databases of the server.
#[tokio::test]
async fn audit_lets_the_backup_role_read_and_nothing_more() {
    let t = test_support::fresh().await;
    let mut admin = PgConnection::connect(&t.admin_url).await.unwrap();
    let mut tx = admin.begin().await.unwrap();
    sqlx::raw_sql(include_str!("../../../deploy/postgres/backup-role.sql"))
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(audit(&mut tx).await.unwrap(), Vec::<String>::new());

    sqlx::raw_sql(
        "GRANT UPDATE ON directory.tenant TO lynerrum_backup;
         GRANT DELETE ON directory.api_key TO lynerrum_backup;
         CREATE ROLE another_reader LOGIN;
         GRANT SELECT ON directory.domain TO another_reader;",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        audit(&mut tx).await.unwrap(),
        [
            "directory.api_key: role lynerrum_backup can reach it",
            "directory.domain: role another_reader can reach it",
            "directory.tenant: role lynerrum_backup can reach it",
        ]
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn a_key_is_useless_at_another_shops_address() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    t.owner.add_domain(a.tenant(), "a.test").await.unwrap();
    t.owner.add_domain(b.tenant(), "b.test").await.unwrap();
    let key = t.owner.create_key(a.tenant(), &[]).await.unwrap();
    for (host, works) in [("a.test", true), ("api.test", true), ("b.test", false)] {
        let caller = t.db.resolve_key_at(&key, host).await.unwrap();
        assert_eq!(caller.is_some(), works, "{host}");
    }
}

#[tokio::test]
async fn a_shop_manages_its_own_keys_only() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let allow = ["stock:read".to_owned()];
    let (id, key) = directory::add_key(&mut tx, "Till", &allow).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        t.db.resolve_key(&key).await.unwrap().unwrap().permissions,
        allow
    );

    let mut tx = t.db.tenant_tx(&b, "test").await.unwrap();
    assert!(directory::keys(&mut tx).await.unwrap().is_empty());
    assert!(!directory::revoke_key(&mut tx, id).await.unwrap());
    tx.commit().await.unwrap();

    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let listed = directory::keys(&mut tx).await.unwrap();
    assert_eq!((listed.len(), listed[0].label.as_str()), (1, "Till"));
    assert!(key.ends_with(&listed[0].last_four));
    assert!(directory::revoke_key(&mut tx, id).await.unwrap());
    assert!(!directory::revoke_key(&mut tx, id).await.unwrap());
    tx.commit().await.unwrap();
    assert!(t.db.resolve_key(&key).await.unwrap().is_none());
}

#[tokio::test]
async fn ready_needs_every_migration_and_no_free_connection() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let one = Db::connect(&t.app_url, 1).await.unwrap();
    let busy = one.tenant_tx(&a, "test").await.unwrap();
    one.ready().await.unwrap();
    drop(busy);

    sqlx::query("DELETE FROM public._sqlx_migrations WHERE version = 4")
        .execute(t.owner.pool())
        .await
        .unwrap();
    assert!(matches!(one.ready().await, Err(DbError::NotMigrated(4))));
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
    // A machine that stalls must not end either of them for another reason. The
    // deadlock is found after a second.
    for tx in [&mut one, &mut two] {
        sqlx::query(
            "SELECT set_config('idle_in_transaction_session_timeout', '0', true),
                    set_config('lock_timeout', '0', true),
                    set_config('statement_timeout', '0', true)",
        )
        .execute(tx.conn())
        .await
        .unwrap();
    }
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

#[tokio::test]
async fn a_pause_inside_a_transaction_is_busy() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    sqlx::query("SELECT set_config('idle_in_transaction_session_timeout', '50ms', true)")
        .execute(tx.conn())
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1_000)).await;
    let ended = sqlx::query("SELECT 1").execute(tx.conn()).await;
    assert!(matches!(DbError::from(ended.unwrap_err()), DbError::Busy));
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

#[tokio::test]
async fn a_host_leads_to_its_own_shop_only() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    t.owner.add_domain(a.tenant(), "a.test").await.unwrap();
    t.owner.add_domain(b.tenant(), "b.test").await.unwrap();

    let found = t.db.resolve_domain("a.test").await.unwrap().unwrap();
    assert_eq!(found.tenant(), a.tenant());
    assert!(t.db.resolve_domain("c.test").await.unwrap().is_none());
    assert!(t.owner.add_domain(b.tenant(), "a.test").await.is_err());
    assert!(t.owner.add_domain(b.tenant(), "B.test").await.is_err());

    sqlx::query("UPDATE directory.tenant SET state = 'suspended' WHERE id = $1")
        .bind(a.tenant().0)
        .execute(t.owner.pool())
        .await
        .unwrap();
    assert!(t.db.resolve_domain("a.test").await.unwrap().is_none());
}
