// SPDX-License-Identifier: AGPL-3.0-only
//! What each role of the database can reach, and what the database itself refuses.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{ConsoleDb, DbError, TenantScope};
use lynerrum_identity::Email;
use lynerrum_identity::staff::HashedPassword;
use lynerrum_tenancy::dns::Lookup;
use lynerrum_tenancy::limits::{self, Counted, Resource};
use lynerrum_tenancy::shop::{self, Making, Names, NewShop, ShopState};
use lynerrum_tenancy::{OperatorId, TenancyError, erase, export, operator, trail};
use lynerrum_vault::Vault;
use sqlx::{Connection as _, PgConnection};
use uuid::Uuid;

fn vault() -> Vault {
    Vault::from_hex(&"5a".repeat(32)).unwrap()
}

/// Every table with rows of tenants, outside `tenancy` and `directory`.
async fn tenant_tables(t: &TestDb) -> Vec<String> {
    let mut admin = PgConnection::connect(&t.admin_url).await.unwrap();
    sqlx::query_scalar(
        "SELECT format('%I.%I', n.nspname, c.relname) FROM pg_class AS c
         JOIN pg_namespace AS n ON n.oid = c.relnamespace
         JOIN pg_attribute AS a ON a.attrelid = c.oid AND a.attname = 'tenant_id'
         WHERE c.relkind IN ('r', 'p') AND n.nspname NOT IN ('tenancy', 'directory')
         ORDER BY 1",
    )
    .fetch_all(&mut admin)
    .await
    .unwrap()
}

async fn denied(connection: &mut PgConnection, sql: &str) {
    let error = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(connection)
        .await
        .unwrap_err();
    let code = error.as_database_error().unwrap().code().unwrap();
    assert_eq!(code, "42501", "{sql}: {error}");
}

async fn an_operator(t: &TestDb) -> OperatorId {
    let id = Uuid::now_v7();
    let mut admin = PgConnection::connect(&t.owner_url).await.unwrap();
    sqlx::query("INSERT INTO tenancy.operator (operator_id, email_index, sealed_email) VALUES ($1, sha256($2), 'x')")
        .bind(id)
        .bind(id.as_bytes().as_slice())
        .execute(&mut admin)
        .await
        .unwrap();
    OperatorId(id)
}

#[tokio::test]
async fn an_operators_role_can_read_no_table_of_a_tenant() {
    let t = test_support::fresh().await;
    let tables = tenant_tables(&t).await;
    assert!(tables.len() > 30, "{tables:?}");
    let mut console = PgConnection::connect(&t.console_url).await.unwrap();
    for table in &tables {
        denied(&mut console, &format!("SELECT count(*) FROM {table}")).await;
        denied(&mut console, &format!("DELETE FROM {table}")).await;
    }
    for table in ["directory.tenant", "directory.api_key", "directory.domain"] {
        denied(&mut console, &format!("SELECT * FROM {table}")).await;
    }
    denied(&mut console, "SELECT * FROM tenancy.export_part").await;
    denied(&mut console, "SELECT * FROM tenancy.kept_record").await;
    // Nor through the functions that work inside a tenant.
    for call in [
        "tenancy.export_page('identity.customer', NULL, 1)",
        "tenancy.take_part(uuidv7(), 0)",
        "tenancy.erase_from('identity.customer', 1)",
        "directory.own_keys()",
        "directory.resolve_domain('a.test')",
    ] {
        denied(&mut console, &format!("SELECT * FROM {call}")).await;
    }
}

#[tokio::test]
async fn the_console_refuses_a_role_that_could_read_shops() {
    let t = test_support::fresh().await;
    for url in [&t.app_url, &t.worker_url, &t.owner_url, &t.admin_url] {
        let refused = ConsoleDb::connect(url).await;
        assert!(matches!(refused, Err(DbError::UnsafeRole(_))));
    }
}

#[tokio::test]
async fn the_server_and_the_worker_cannot_read_the_operators_tables() {
    let t = test_support::fresh().await;
    let mut admin = PgConnection::connect(&t.admin_url).await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT format('tenancy.%I', tablename) FROM pg_tables WHERE schemaname = 'tenancy'",
    )
    .fetch_all(&mut admin)
    .await
    .unwrap();
    assert!(tables.len() > 10);
    for url in [&t.app_url, &t.worker_url] {
        let mut other = PgConnection::connect(url).await.unwrap();
        for table in &tables {
            denied(&mut other, &format!("SELECT * FROM {table}")).await;
        }
        for call in [
            "tenancy.shops(NULL, NULL, NULL, 1)",
            "tenancy.set_state(uuidv7(), 'active', 7)",
        ] {
            denied(&mut other, &format!("SELECT * FROM {call}")).await;
        }
    }
    assert_eq!(t.owner.audit().await.unwrap(), Vec::<String>::new());
}

#[tokio::test]
async fn nobody_can_change_the_operators_trail() {
    let t = test_support::fresh().await;
    let who = an_operator(&t).await;
    let mut tx = t.console.begin().await.unwrap();
    trail::note(
        &mut tx,
        Some(who),
        "tenant.changed",
        None,
        serde_json::json!({}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // The owner too, who may do everything else.
    for url in [&t.console_url, &t.owner_url, &t.admin_url] {
        let mut other = PgConnection::connect(url).await.unwrap();
        for sql in [
            "UPDATE tenancy.trail SET action = 'a.b'",
            "DELETE FROM tenancy.trail",
            "TRUNCATE tenancy.trail",
        ] {
            assert!(sqlx::query(sql).execute(&mut other).await.is_err(), "{sql}");
        }
    }
    let mut tx = t.console.begin().await.unwrap();
    assert_eq!(trail::lines(&mut tx, None, None, 9).await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_operator_needs_a_password_and_a_code_that_works_once() {
    use lynerrum_identity::{IdentityError, NewPassword, totp};
    let t = test_support::fresh().await;
    let vault = vault();
    let email = Email::parse("op@example.test").unwrap();
    let word = "correct horse battery staple";
    let mut tx = t.owner.platform_tx().await.unwrap();
    let old = operator::create(&mut tx, &vault, &email).await.unwrap();
    // A second invitation replaces the first.
    let invite = operator::create(&mut tx, &vault, &email).await.unwrap();
    tx.commit().await.unwrap();
    let hash = HashedPassword::new(NewPassword::new(word.into(), &email).unwrap())
        .await
        .unwrap();
    let mut tx = t.console.begin().await.unwrap();
    let refused = operator::accept(&mut tx, &vault, &old, &hash).await;
    assert!(matches!(refused, Err(TenancyError::Unknown)));
    let new = operator::accept(&mut tx, &vault, &invite, &hash)
        .await
        .unwrap();
    // The password alone opens nothing.
    let login = operator::login(&mut tx, &vault, &email).await.unwrap();
    assert!(login.check(word.into()).await.is_err());
    let secret = base32(&new.secret);
    let step = totp::step_now();
    let first = totp::code(&secret, step - 1);
    assert!(
        operator::confirm(&mut tx, &vault, &invite, "000000x")
            .await
            .is_err()
    );
    let session = operator::confirm(&mut tx, &vault, &invite, &first)
        .await
        .unwrap();
    assert!(
        operator::confirm(&mut tx, &vault, &invite, &first)
            .await
            .is_err()
    );
    tx.commit().await.unwrap();

    let mut tx = t.console.begin().await.unwrap();
    let open = operator::session(&mut tx, &vault, &session).await.unwrap();
    assert!(open.unwrap().fresh);
    let checked = |word: &str| {
        let (console, vault, email, word) = (
            t.console.clone(),
            vault.clone(),
            email.clone(),
            word.to_owned(),
        );
        async move {
            let mut tx = console.begin().await.unwrap();
            let login = operator::login(&mut tx, &vault, &email).await.unwrap();
            drop(tx);
            login.check(word).await
        }
    };
    let wrong = checked("correct horse battery stable").await;
    assert!(matches!(
        wrong,
        Err(TenancyError::Identity(IdentityError::WrongSignIn))
    ));
    let right = checked(word).await.unwrap();
    for bad in ["", "12345", &first] {
        assert!(
            operator::finish_login(&mut tx, &vault, &right, bad)
                .await
                .is_err()
        );
    }
    let next = totp::code(&secret, step + 1);
    operator::finish_login(&mut tx, &vault, &right, &next)
        .await
        .unwrap();
    let again = operator::finish_login(&mut tx, &vault, &right, &next).await;
    assert!(matches!(
        again,
        Err(TenancyError::Identity(IdentityError::WrongCode))
    ));
    tx.commit().await.unwrap();

    // Half an hour without a request ends a session.
    let mut admin = PgConnection::connect(&t.owner_url).await.unwrap();
    sqlx::query("UPDATE tenancy.operator_session SET last_seen_at = now() - interval '31 min'")
        .execute(&mut admin)
        .await
        .unwrap();
    let mut tx = t.console.begin().await.unwrap();
    let ended = operator::session(&mut tx, &vault, &session).await.unwrap();
    assert!(ended.is_none());
}

fn base32(text: &str) -> Vec<u8> {
    let mut bits = String::new();
    for letter in text.chars() {
        let at = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".find(letter).unwrap();
        bits.push_str(&format!("{at:05b}"));
    }
    (0..bits.len() / 8)
        .map(|n| u8::from_str_radix(&bits[n * 8..n * 8 + 8], 2).unwrap())
        .collect()
}

async fn make(t: &TestDb, who: OperatorId, key: &str, slug: &str) -> Result<Making, TenancyError> {
    let new = NewShop {
        slug,
        name: "A shop",
        plan: "trial",
    };
    let mut tx = t.console.begin().await?;
    let made = shop::start(
        &mut tx,
        &vault(),
        who,
        key,
        slug.as_bytes(),
        new,
        Names::default(),
    )
    .await?;
    tx.commit().await?;
    Ok(made)
}

#[tokio::test]
async fn an_interrupted_creation_goes_on_with_the_same_shop() {
    let t = test_support::fresh().await;
    let who = an_operator(&t).await;
    let Making::Open(first) = make(&t, who, "attempt-1", "a").await.unwrap() else {
        panic!("not open");
    };
    let Making::Open(again) = make(&t, who, "attempt-1", "a").await.unwrap() else {
        panic!("not open");
    };
    assert_eq!(first.tenant(), again.tenant());
    let reused = make(&t, who, "attempt-1", "b").await;
    assert!(matches!(reused, Err(TenancyError::KeyReused)));
    let taken = make(&t, who, "attempt-2", "a").await;
    assert!(matches!(taken, Err(TenancyError::SlugTaken)));

    let mut tx = t.console.begin().await.unwrap();
    let answer = serde_json::json!({ "link": "secret" });
    shop::finish(&mut tx, &vault(), who, "attempt-1", &first, &answer)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let Making::Done(stored) = make(&t, who, "attempt-1", "a").await.unwrap() else {
        panic!("not done");
    };
    assert_eq!(stored, answer);
    // The way into the shop is closed for good.
    let mut tx = t.console.begin().await.unwrap();
    let scope = tx.unfinished_tenant(first.tenant().0).await.unwrap();
    assert!(scope.is_none());
}

#[tokio::test]
async fn ten_requests_with_one_key_make_one_shop() {
    let t = std::sync::Arc::new(test_support::fresh().await);
    let who = an_operator(&t).await;
    let mut all = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let t = t.clone();
        all.spawn(async move {
            match make(&t, who, "attempt-1", "a").await {
                Ok(Making::Open(scope)) => Some(scope.tenant()),
                Err(TenancyError::Db(DbError::Busy)) => None,
                _ => panic!("another end"),
            }
        });
    }
    let mut made: Vec<_> = all.join_all().await.into_iter().flatten().collect();
    made.dedup();
    assert_eq!(made.len(), 1);
}

async fn on_plan(t: &TestDb, scope: &TenantScope, products: i64) {
    let mut owner = PgConnection::connect(&t.owner_url).await.unwrap();
    sqlx::query(
        "INSERT INTO tenancy.plan (code, name, monthly, currency, products, staff,
             orders_per_month, storage_bytes, api_requests_per_day)
         VALUES ('small', 'Small', 0, 'INR', $1, 1, 1, 100, 5)",
    )
    .bind(products)
    .execute(&mut owner)
    .await
    .unwrap();
    sqlx::query("UPDATE tenancy.shop SET plan = 'small' WHERE tenant_id = $1")
        .bind(scope.tenant().0)
        .execute(&mut owner)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_limit_holds_under_parallel_requests() {
    let t = std::sync::Arc::new(test_support::fresh().await);
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    on_plan(&t, &a, 7).await;
    let a = std::sync::Arc::new(a);
    let mut all = tokio::task::JoinSet::new();
    for _ in 0..30 {
        let (t, a) = (t.clone(), a.clone());
        all.spawn(async move {
            let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
            let taken = limits::take(&mut tx, Resource::Products, 1).await;
            tx.commit().await.unwrap();
            taken.is_ok()
        });
    }
    let taken = all.join_all().await.into_iter().filter(|ok| *ok).count();
    assert_eq!(taken, 7);

    // What is not kept is not counted, and the neighbour has no limit.
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    limits::take(&mut tx, Resource::Staff, 1).await.unwrap();
    drop(tx);
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    limits::take(&mut tx, Resource::Staff, 1).await.unwrap();
    let over = limits::take(&mut tx, Resource::Staff, 1).await;
    assert!(matches!(over, Err(TenancyError::Limit("staff"))));
    let mut tx = t.db.tenant_tx(&b, "test").await.unwrap();
    limits::take(&mut tx, Resource::Products, 1_000)
        .await
        .unwrap();
}

#[tokio::test]
async fn counted_limits_hold_after_the_next_count() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    on_plan(&t, &a, 1).await;
    let mut tx = t.worker.tenant_tx(&a, "test").await.unwrap();
    assert!(limits::due(&mut tx).await.unwrap());
    let now = Counted {
        orders_30_days: 1,
        storage_bytes: 60,
        ..Counted::default()
    };
    limits::set_usage(&mut tx, now).await.unwrap();
    assert!(!limits::due(&mut tx).await.unwrap());
    tx.commit().await.unwrap();
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    assert!(limits::take(&mut tx, Resource::Orders, 1).await.is_err());
    assert!(limits::take(&mut tx, Resource::Storage, 41).await.is_err());
    limits::take(&mut tx, Resource::Storage, 40).await.unwrap();
    assert!(limits::count_requests(&mut tx, 4, 0).await.unwrap());
    assert!(!limits::count_requests(&mut tx, 1, 0).await.unwrap());
}

#[tokio::test]
async fn a_host_must_be_proved_and_belongs_to_one_shop() {
    let t = test_support::fresh().await;
    let who = an_operator(&t).await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let names = Names::default();
    let mut tx = t.console.begin().await.unwrap();
    let in_a = shop::claim(&mut tx, who, a.tenant().0, "Shop.Example.Test", names)
        .await
        .unwrap();
    let same = shop::claim(&mut tx, who, a.tenant().0, "shop.example.test", names)
        .await
        .unwrap();
    assert_eq!(in_a, same);
    let in_b = shop::claim(&mut tx, who, b.tenant().0, "shop.example.test", names)
        .await
        .unwrap();
    assert_ne!(in_a.txt_value, in_b.txt_value);
    tx.commit().await.unwrap();
    assert!(
        t.db.resolve_domain("shop.example.test")
            .await
            .unwrap()
            .is_none()
    );

    let record = in_a.txt_value.clone();
    let dns = Lookup::new(move |name| {
        assert_eq!(name, "_lynerrum.shop.example.test");
        vec!["other".to_owned(), record.clone()]
    });
    assert!(shop::is_proved(&in_a, &dns).await);
    assert!(!shop::is_proved(&in_b, &dns).await);
    let mut tx = t.console.begin().await.unwrap();
    shop::attach(&mut tx, who, a.tenant().0, &in_a)
        .await
        .unwrap();
    // Even a proof does not take a host from its shop.
    let late = shop::attach(&mut tx, who, b.tenant().0, &in_b).await;
    assert!(matches!(late, Err(TenancyError::HostTaken)));
    drop(tx);
    let mut tx = t.console.begin().await.unwrap();
    shop::attach(&mut tx, who, a.tenant().0, &in_a)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let found = t.db.resolve_domain("shop.example.test").await.unwrap();
    assert_eq!(found.unwrap().tenant(), a.tenant());
}

async fn set_state(
    t: &TestDb,
    who: OperatorId,
    id: Uuid,
    state: ShopState,
) -> Result<(), TenancyError> {
    let mut tx = t.console.begin().await?;
    shop::update(&mut tx, who, id, "A", "own", state, 0).await?;
    Ok(tx.commit().await?)
}

#[tokio::test]
async fn a_shop_is_deleted_only_when_closed_and_after_its_time() {
    let t = test_support::fresh().await;
    let who = an_operator(&t).await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let id = a.tenant().0;
    assert_eq!(erase::run(&t.worker, &a).await.unwrap(), None);
    let mut tx = t.worker.tenant_tx(&a, "test").await.unwrap();
    let early = sqlx::query("SELECT tenancy.erase_from('platform.setting', 1)")
        .execute(tx.conn())
        .await;
    assert!(early.is_err(), "the database itself refuses");
    drop(tx);

    set_state(&t, who, id, ShopState::Closing).await.unwrap();
    // Zero days were asked for, and seven are the least.
    let mut owner = PgConnection::connect(&t.owner_url).await.unwrap();
    let days: bool = sqlx::query_scalar(
        "SELECT close_after > now() + interval '6 days' FROM tenancy.shop WHERE tenant_id = $1",
    )
    .bind(id)
    .fetch_one(&mut owner)
    .await
    .unwrap();
    assert!(days);
    assert_eq!(erase::run(&t.worker, &a).await.unwrap(), None);
    // The operator changes their mind.
    set_state(&t, who, id, ShopState::Active).await.unwrap();
    let past =
        "UPDATE tenancy.shop SET close_after = now() - interval '1 day' WHERE tenant_id = $1";
    sqlx::query(past)
        .bind(id)
        .execute(&mut owner)
        .await
        .unwrap();
    assert_eq!(erase::run(&t.worker, &a).await.unwrap(), None);

    set_state(&t, who, id, ShopState::Closing).await.unwrap();
    sqlx::query(past)
        .bind(id)
        .execute(&mut owner)
        .await
        .unwrap();
    // Once it has begun, there is no way back.
    let mut tx = t.worker.tenant_tx(&a, "test").await.unwrap();
    let begun: bool = sqlx::query_scalar("SELECT tenancy.begin_erase()")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    assert!(begun);
    tx.commit().await.unwrap();
    let late = set_state(&t, who, id, ShopState::Active).await;
    assert!(matches!(late, Err(TenancyError::Erasing)));
    assert!(erase::run(&t.worker, &a).await.unwrap().is_some());
    let left: Vec<String> = sqlx::query_scalar("SELECT slug FROM directory.tenant")
        .fetch_all(&mut owner)
        .await
        .unwrap();
    assert_eq!(left, ["b"]);
    let mut tx = t.console.begin().await.unwrap();
    let lines = trail::lines(&mut tx, Some(id), None, 9).await.unwrap();
    assert_eq!(lines[0].action, "tenant.deleted");
    assert!(shop::shop(&mut tx, b.tenant().0).await.is_ok());
}

#[tokio::test]
async fn an_export_holds_one_shops_rows_and_can_be_taken_once() {
    let t = std::sync::Arc::new(test_support::fresh().await);
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let vault = vault();
    for (scope, email) in [(&a, "asha@example.test"), (&b, "bilal@example.test")] {
        let mut tx = t.db.tenant_tx(scope, "test").await.unwrap();
        let email = Email::parse(email).unwrap();
        lynerrum_identity::customer::find_or_create(&mut tx, &vault, &email, "Somebody")
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    assert!(!export::run(&t.worker, &vault, &a).await.unwrap());
    let mut tx = t.worker.tenant_tx(&a, "test").await.unwrap();
    let idle = sqlx::query("SELECT * FROM tenancy.export_page('identity.customer', NULL, 9)")
        .execute(tx.conn())
        .await;
    assert!(idle.is_err(), "without an export the worker reads nothing");
    drop(tx);

    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let id = export::ask(&mut tx, Uuid::now_v7()).await.unwrap();
    assert!(matches!(
        export::ask(&mut tx, Uuid::now_v7()).await,
        Err(TenancyError::ExportOpen)
    ));
    assert!(export::take(&mut tx, id).await.is_err(), "not ready");
    tx.commit().await.unwrap();
    assert!(export::run(&t.worker, &vault, &a).await.unwrap());

    // Sealed at rest.
    let mut owner = PgConnection::connect(&t.owner_url).await.unwrap();
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM tenancy.export_part")
        .fetch_one(&mut owner)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("identity"));

    let mut tx = t.db.tenant_tx(&b, "test").await.unwrap();
    assert!(export::take(&mut tx, id).await.is_err(), "another shop's");
    drop(tx);
    let mut all = tokio::task::JoinSet::new();
    let a = std::sync::Arc::new(a);
    for _ in 0..8 {
        let (t, a) = (t.clone(), a.clone());
        all.spawn(async move {
            let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
            let parts = export::take(&mut tx, id).await.ok();
            tx.commit().await.unwrap();
            parts
        });
    }
    let taken: Vec<i64> = all.join_all().await.into_iter().flatten().collect();
    assert_eq!(taken, [1]);
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let text = export::take_part(&mut tx, &vault, id, 0).await.unwrap();
    assert!(export::take_part(&mut tx, &vault, id, 0).await.is_err());
    tx.commit().await.unwrap();
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("asha@example.test"), "{text}");
    for never in ["bilal", "sealed", "email_index", &b.tenant().0.to_string()] {
        assert!(!text.contains(never), "{never}");
    }
    for line in text.lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
}
