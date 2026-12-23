// SPDX-License-Identifier: AGPL-3.0-only
//! The invented shops, and the complete deletion of one of them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use std::collections::BTreeMap;
use std::process::Output;

use lynerrum_db::test_support::{self, TestDb};
use lynerrum_vault::Vault;
use serde_json::Value;
use sqlx::{Connection as _, PgConnection};
use tokio::process::Command;
use uuid::Uuid;

const YES: &str = "--yes-this-is-not-production";

async fn lynerrum(t: &TestDb, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lynerrum"))
        .args(args)
        .env_clear()
        .env("LYNERRUM_OWNER_URL", &t.owner_url)
        .env("LYNERRUM_MASTER_KEY", "5a".repeat(32))
        .env("LYNERRUM_CONSOLE_HOSTS", "console.example.test")
        .output()
        .await
        .unwrap()
}

fn text(output: &Output) -> String {
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    String::from_utf8(output.stdout.clone()).unwrap()
}

/// How many rows of a tenant each table holds. The tables come from the catalogue of
/// the database, so a new module cannot be forgotten here.
async fn rows(t: &TestDb, tenant: Uuid) -> BTreeMap<String, i64> {
    let mut admin = PgConnection::connect(&t.admin_url).await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT format('%I.%I', n.nspname, c.relname) FROM pg_class AS c
         JOIN pg_namespace AS n ON n.oid = c.relnamespace
         JOIN pg_attribute AS a ON a.attrelid = c.oid AND a.attname = 'tenant_id'
         WHERE c.relkind IN ('r', 'p') ORDER BY 1",
    )
    .fetch_all(&mut admin)
    .await
    .unwrap();
    let mut counts = BTreeMap::new();
    for table in tables {
        let sql = format!("SELECT count(*) FROM {table} WHERE tenant_id = $1");
        let count = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(tenant)
            .fetch_one(&mut admin)
            .await
            .unwrap();
        counts.insert(table, count);
    }
    counts
}

#[tokio::test]
async fn the_demo_refuses_what_could_be_real() {
    let t = test_support::fresh().await;
    let refused = lynerrum(&t, &["demo"]).await;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains(YES));
    t.owner.create_tenant("real").await.unwrap();
    let refused = lynerrum(&t, &["demo", YES]).await;
    assert!(!refused.status.success() && refused.stdout.is_empty());
}

#[tokio::test]
async fn the_demo_prints_what_its_document_says() {
    let t = test_support::fresh().await;
    let out = text(&lynerrum(&t, &["demo", YES]).await);
    let demo: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(demo["version"], 1);
    let secret = demo["operator"]["totp_secret"].as_str().unwrap();
    assert_eq!(secret.len(), 32);
    let tenants = demo["tenants"].as_array().unwrap();
    assert_eq!(tenants.len(), 2);
    let mut passwords = vec![demo["operator"]["password"].clone()];
    for tenant in tenants {
        let key = tenant["api_key"].as_str().unwrap();
        let caller = t.db.resolve_key(key).await.unwrap().unwrap();
        assert_eq!(caller.permissions.len(), lynerrum_http::PERMISSIONS.len());
        let weak = tenant["limited_api_key"].as_str().unwrap();
        let weak = t.db.resolve_key(weak).await.unwrap().unwrap();
        assert_eq!(weak.permissions, ["catalog:read"]);
        let host = tenant["host"].as_str().unwrap();
        assert!(t.db.resolve_domain(host).await.unwrap().is_some());
        let variants: Vec<&Value> = tenant["products"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|product| product["variants"].as_array().unwrap())
            .collect();
        assert!(variants.len() >= 200);
        assert!(variants.iter().all(|v| v["available"] == 100_000));
        assert!(
            !variants
                .iter()
                .any(|v| v["id"] == tenant["scarce_variant"]["id"])
        );
        assert!(tenant["customers"].as_array().unwrap().len() >= 2);
        for who in ["buyer", "approver"] {
            let cookie = tenant["organisation"][who]["cookie"].as_str().unwrap();
            assert!(cookie.starts_with(lynerrum_http::CUSTOMER_COOKIE), "{who}");
        }
        assert!(tenant["organisation"]["id"].is_string());
        let pending = &tenant["razorpay"]["pending_order"];
        assert!(pending["token"].is_string() && pending["number"].is_string());
        assert!(pending["amount"]["amount"].as_i64().unwrap() > 0);
        let gateway = pending["gateway_order_id"].as_str().unwrap();
        assert!(gateway.starts_with("order_"));
        let slug = tenant["slug"].as_str().unwrap();
        let scope = t.owner.tenant_scope(slug).await.unwrap().unwrap();
        let mut tx = t.db.tenant_tx(&scope, "test").await.unwrap();
        let waits: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM payments.attempt AS a JOIN orders.head AS h USING (tenant_id, order_id)
             WHERE a.gateway_order_id = $1 AND a.payment_id = $2::uuid
               AND a.state = 'pending' AND h.state = 'payment_pending'",
        )
        .bind(gateway)
        .bind(pending["payment_id"].as_str())
        .fetch_one(tx.conn())
        .await
        .unwrap();
        assert_eq!(waits, 1);
        for person in tenant["staff"].as_array().unwrap() {
            passwords.push(person["password"].clone());
        }
    }
    let count = passwords.len();
    passwords.sort_by_key(Value::to_string);
    passwords.dedup();
    assert_eq!(passwords.len(), count, "each password is its own");
}

#[tokio::test]
async fn an_operator_is_made_by_command_and_gets_one_link() {
    let t = test_support::fresh().await;
    let email = "op@example.test";
    let link = text(&lynerrum(&t, &["operator", "create", email]).await);
    assert!(link.starts_with("https://console.example.test/operator/invite/"));
    let next = text(&lynerrum(&t, &["operator", "create", email]).await);
    assert_ne!(link, next);
    text(&lynerrum(&t, &["operator", "remove", email]).await);
    let gone = lynerrum(&t, &["operator", "remove", email]).await;
    assert!(!gone.status.success());
}

/// Rows in the tables that the demo leaves empty and that refuse deletion.
async fn fill(t: &TestDb, tenant: Uuid) {
    let mut admin = PgConnection::connect(&t.admin_url).await.unwrap();
    for sql in [
        // A module that nobody has thought of yet: rows that hang on each other, and a
        // guard against deletion.
        "CREATE SCHEMA IF NOT EXISTS later",
        "CREATE TABLE IF NOT EXISTS later.thing (
             tenant_id uuid NOT NULL REFERENCES directory.tenant (id), id uuid NOT NULL,
             parent uuid, PRIMARY KEY (tenant_id, id),
             FOREIGN KEY (tenant_id, parent) REFERENCES later.thing (tenant_id, id))",
        "ALTER TABLE later.thing OWNER TO lynerrum_owner",
        "ALTER SCHEMA later OWNER TO lynerrum_owner",
        "CREATE OR REPLACE TRIGGER keep BEFORE DELETE ON later.thing
             FOR EACH ROW EXECUTE FUNCTION payments.keep()",
        "INSERT INTO tenancy.guarded VALUES ('later.thing', NULL) ON CONFLICT DO NOTHING",
    ] {
        sqlx::query(sql).execute(&mut admin).await.unwrap();
    }
    let mut parent: Option<Uuid> = None;
    for _ in 0..3 {
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO later.thing VALUES ($1, $2, $3)")
            .bind(tenant)
            .bind(id)
            .bind(parent)
            .execute(&mut admin)
            .await
            .unwrap();
        parent = Some(id);
    }
    sqlx::query("SELECT set_config('lynerrum.tenant_id', $1, false)")
        .bind(tenant.to_string())
        .execute(&mut admin)
        .await
        .unwrap();
    let posted: bool = sqlx::query_scalar(
        "SELECT payments.post(kind, uuidv7(), uuidv7(), 'INR', ARRAY[one, two],
                              ARRAY[NULL, NULL]::uuid[], ARRAY[5, -5]::bigint[])
         FROM (SELECT 'payment' AS kind, 'cash' AS one, 'sales' AS two) AS x",
    )
    .fetch_one(&mut admin)
    .await
    .unwrap();
    assert!(posted);
    sqlx::query(
        "INSERT INTO reviews.review (tenant_id, review_id, product_id, customer_id, order_id,
             rating, title, body, sealed_author)
         SELECT $1, uuidv7(), uuidv7(), customer_id, uuidv7(), 5, 'a', 'b', 'c'
         FROM identity.customer WHERE tenant_id = $1",
    )
    .bind(tenant)
    .execute(&mut admin)
    .await
    .unwrap();
}

/// Closes a shop whose time is over.
async fn make_due(admin: &mut PgConnection, tenant: Uuid) {
    for sql in [
        "UPDATE directory.tenant SET state = 'closing' WHERE id = $1",
        "UPDATE tenancy.shop SET close_after = now() - interval '1 s' WHERE tenant_id = $1",
    ] {
        sqlx::query(sql)
            .bind(tenant)
            .execute(&mut *admin)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn price_history_goes_only_with_its_shop() {
    const ERASE: &str = "SELECT tenancy.erase_from('pricing.price_history', 1000)";
    let t = test_support::fresh().await;
    let demo: Value = serde_json::from_str(&text(&lynerrum(&t, &["demo", YES]).await)).unwrap();
    let north: Uuid = demo["tenants"][0]["id"].as_str().unwrap().parse().unwrap();
    let south: Uuid = demo["tenants"][1]["id"].as_str().unwrap().parse().unwrap();
    let mut admin = PgConnection::connect(&t.admin_url).await.unwrap();
    make_due(&mut admin, north).await;
    let gone = t.owner.tenant_scope("north").await.unwrap().unwrap();
    let kept = t.owner.tenant_scope("south").await.unwrap().unwrap();
    let mut tx = t.worker.tenant_tx(&gone, "test").await.unwrap();
    let begun: bool = sqlx::query_scalar("SELECT tenancy.begin_erase()")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    assert!(begun);
    tx.commit().await.unwrap();

    // Now the shop is being deleted. Still nobody can do it by hand.
    for change in [
        "DELETE FROM pricing.price_history",
        "UPDATE pricing.price_history SET unit = 1",
    ] {
        let mut tx = t.worker.tenant_tx(&gone, "test").await.unwrap();
        assert!(sqlx::query(change).execute(tx.conn()).await.is_err());
        let mut tx = t.db.tenant_tx(&gone, "test").await.unwrap();
        assert!(sqlx::query(change).execute(tx.conn()).await.is_err());
        assert!(sqlx::query(change).execute(&mut admin).await.is_err());
    }
    // The server cannot call the function, and the worker cannot for another shop.
    let mut tx = t.db.tenant_tx(&gone, "test").await.unwrap();
    assert!(sqlx::query(ERASE).execute(tx.conn()).await.is_err());
    let mut tx = t.worker.tenant_tx(&kept, "test").await.unwrap();
    assert!(sqlx::query(ERASE).execute(tx.conn()).await.is_err());
    drop(tx);

    let before = rows(&t, south).await;
    let mut tx = t.worker.tenant_tx(&gone, "test").await.unwrap();
    let count: i64 = sqlx::query_scalar(ERASE)
        .fetch_one(tx.conn())
        .await
        .unwrap();
    assert!(count > 0);
    // Its own transaction has the guard back before it commits.
    let own = sqlx::query("DELETE FROM pricing.price_history")
        .execute(tx.conn())
        .await;
    assert!(own.is_err());
    drop(tx);
    lynerrum_tenancy::erase::run(&t.worker, &gone)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rows(&t, south).await, before);
    assert!(before["pricing.price_history"] > 0);
    assert_eq!(rows(&t, north).await["pricing.price_history"], 0);
}

#[tokio::test]
async fn a_guard_that_nobody_decided_about_stops_the_deletion_before_it_begins() {
    let t = test_support::fresh().await;
    let demo: Value = serde_json::from_str(&text(&lynerrum(&t, &["demo", YES]).await)).unwrap();
    let north: Uuid = demo["tenants"][0]["id"].as_str().unwrap().parse().unwrap();
    fill(&t, north).await;
    let mut admin = PgConnection::connect(&t.admin_url).await.unwrap();
    sqlx::query("DELETE FROM tenancy.guarded WHERE relation = 'later.thing'")
        .execute(&mut admin)
        .await
        .unwrap();
    make_due(&mut admin, north).await;
    let before = rows(&t, north).await;
    let scope = t.owner.tenant_scope("north").await.unwrap().unwrap();
    assert!(
        lynerrum_tenancy::erase::run(&t.worker, &scope)
            .await
            .is_err()
    );
    assert_eq!(rows(&t, north).await, before);
    let findings = t.owner.audit().await.unwrap().join("\n");
    assert!(
        findings.contains("later.thing: refuses deletion"),
        "{findings}"
    );
}

#[tokio::test]
async fn deleting_a_shop_leaves_no_row_of_it_and_all_rows_of_others() {
    let t = test_support::fresh().await;
    let demo: Value = serde_json::from_str(&text(&lynerrum(&t, &["demo", YES]).await)).unwrap();
    let id = |n: usize| -> Uuid { demo["tenants"][n]["id"].as_str().unwrap().parse().unwrap() };
    let (gone, kept) = (id(0), id(1));
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    for (tenant, slug) in [(gone, "north"), (kept, "south")] {
        fill(&t, tenant).await;
        let scope = t.owner.tenant_scope(slug).await.unwrap().unwrap();
        let mut tx = t.worker.tenant_tx(&scope, "test").await.unwrap();
        lynerrum_journal::seal_batch(&mut tx, &vault.tenant(scope.tenant()), 500)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let before = (rows(&t, gone).await, rows(&t, kept).await);
    for table in [
        "catalog.product",
        "catalog.variant",
        "identity.customer",
        "identity.staff",
        "journal.event",
        "journal.seal",
        "later.thing",
        "orders.event",
        "orders.head",
        "orders.invoice",
        "orders.invoice_line",
        "orders.line",
        "payments.entry",
        "payments.posting",
        "pricing.price_history",
        "reviews.review",
        "trade.member",
        "trade.organisation",
        "trade.payment",
    ] {
        assert!(
            before.0.get(table).is_some_and(|n| *n > 0),
            "{table} is empty"
        );
    }

    let mut admin = PgConnection::connect(&t.admin_url).await.unwrap();
    make_due(&mut admin, gone).await;
    let scope = t.owner.tenant_scope("north").await.unwrap().unwrap();
    let deleted = lynerrum_tenancy::erase::run(&t.worker, &scope)
        .await
        .unwrap();
    let expected: i64 = before
        .0
        .iter()
        .filter(|(table, _)| !table.starts_with("tenancy.") && !table.starts_with("directory."))
        .map(|(_, count)| count)
        .sum();
    assert_eq!(deleted.unwrap(), expected.unsigned_abs());

    for (table, count) in rows(&t, gone).await {
        assert_eq!(count, 0, "{table}");
    }
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM directory.tenant WHERE id = $1")
        .bind(gone)
        .fetch_one(&mut admin)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert_eq!(rows(&t, kept).await, before.1);
    // The accounts are kept for the tax office, and nothing else is.
    let kept_rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT relation, count(*) FROM tenancy.kept_record WHERE about = $1 GROUP BY 1 ORDER BY 1",
    )
    .bind(gone)
    .fetch_all(&mut admin)
    .await
    .unwrap();
    let count = |table: &str| (table.to_owned(), before.0[table]);
    assert_eq!(
        kept_rows,
        [
            ("directory.tenant".to_owned(), 1),
            count("orders.invoice"),
            count("orders.invoice_line"),
            count("payments.entry"),
            count("payments.posting"),
            count("trade.payment"),
        ]
    );
    let all: i64 = sqlx::query_scalar("SELECT count(*) FROM tenancy.kept_record")
        .fetch_one(&mut admin)
        .await
        .unwrap();
    assert_eq!(all, kept_rows.iter().map(|row| row.1).sum::<i64>());
    let printed = text(&lynerrum(&t, &["tenant", "records", &gone.to_string()]).await);
    assert_eq!(printed.lines().count(), usize::try_from(all).unwrap());
    assert!(printed.contains("\"slug\":\"north\""));
    let nothing = lynerrum(&t, &["tenant", "records", &kept.to_string()]).await;
    assert!(!nothing.status.success());
    for sql in [
        "DELETE FROM tenancy.kept_record",
        "UPDATE tenancy.kept_record SET content = '{}'",
        "TRUNCATE tenancy.kept_record",
    ] {
        assert!(sqlx::query(sql).execute(&mut admin).await.is_err(), "{sql}");
    }
    // The guards are up again.
    for table in [
        "orders.invoice",
        "orders.invoice_line",
        "payments.entry",
        "payments.posting",
        "trade.payment",
        "journal.event",
        "journal.seal",
        "pricing.price_history",
        "later.thing",
    ] {
        let sql = format!("DELETE FROM {table}");
        let refused = sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut admin)
            .await;
        assert!(refused.is_err(), "{table}");
    }
}
