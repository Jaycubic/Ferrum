// SPDX-License-Identifier: AGPL-3.0-only
//! Throwaway databases for tests and benchmarks.
//!
//! Run through `scripts/test-db.sh`, which sets `LYNERRUM_TEST_ADMIN_URL`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use uuid::Uuid;

use crate::{ConsoleDb, Db, Owner, TenantScope, WorkerDb};

const PASSWORD: &str = "lynerrum-test";
/// Any fixed number: it stops tests from creating the shared roles together.
const ROLES_LOCK: i64 = 7_400;

pub struct TestDb {
    pub db: Db,
    pub worker: WorkerDb,
    pub console: ConsoleDb,
    pub owner: Owner,
    /// The superuser's address of the server's own database, outside this one.
    pub server_url: String,
    /// The superuser's address of this database.
    pub admin_url: String,
    pub app_url: String,
    pub owner_url: String,
    pub worker_url: String,
    pub console_url: String,
}

/// A new, migrated database. It lives until the test container stops.
pub async fn fresh() -> TestDb {
    let server_url = std::env::var("LYNERRUM_TEST_ADMIN_URL")
        .expect("LYNERRUM_TEST_ADMIN_URL is not set: run this through scripts/test-db.sh");
    let mut admin = PgConnection::connect(&server_url).await.unwrap();
    let mut roles = admin.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ROLES_LOCK)
        .execute(&mut *roles)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../roles.sql"))
        .execute(&mut *roles)
        .await
        .unwrap();
    for role in [
        "lynerrum_owner",
        "lynerrum_app",
        "lynerrum_worker",
        "lynerrum_console",
    ] {
        let sql = format!("ALTER ROLE {role} PASSWORD '{PASSWORD}'");
        sqlx::query(AssertSqlSafe(sql))
            .execute(&mut *roles)
            .await
            .unwrap();
    }
    roles.commit().await.unwrap();

    let name = format!("t_{}", Uuid::now_v7().simple());
    let sql = format!("CREATE DATABASE {name} OWNER lynerrum_owner");
    sqlx::query(AssertSqlSafe(sql))
        .execute(&mut admin)
        .await
        .unwrap();
    admin.close().await.unwrap();

    let server: PgConnectOptions = server_url.parse().unwrap();
    let (address, _) = server_url.rsplit_once('/').unwrap();
    let admin_url = format!("{address}/{name}");
    let (host, port) = (server.get_host(), server.get_port());
    let url = |role: &str| format!("postgres://{role}:{PASSWORD}@{host}:{port}/{name}");
    let (app_url, owner_url, worker_url) = (
        url("lynerrum_app"),
        url("lynerrum_owner"),
        url("lynerrum_worker"),
    );
    let console_url = url("lynerrum_console");

    let owner = Owner::connect(&owner_url).await.unwrap();
    owner.migrate().await.unwrap();
    TestDb {
        db: Db::connect(&app_url, 20).await.unwrap(),
        worker: WorkerDb::connect(&worker_url).await.unwrap(),
        console: ConsoleDb::connect(&console_url).await.unwrap(),
        owner,
        server_url,
        admin_url,
        app_url,
        owner_url,
        worker_url,
        console_url,
    }
}

impl TestDb {
    pub async fn tenant(&self, slug: &str) -> TenantScope {
        TenantScope::for_test(self.owner.create_tenant(slug).await.unwrap())
    }

    /// How many deadlocks PostgreSQL broke in this database. Ends the database's
    /// connections first, because each reports its count only then.
    pub async fn deadlocks(self) -> i64 {
        self.db.pool().close().await;
        self.worker.pool().close().await;
        self.console.pool().close().await;
        self.owner.pool().close().await;
        let name = self.app_url.rsplit('/').next().unwrap();
        let mut admin = PgConnection::connect(&self.server_url).await.unwrap();
        for _ in 0..200 {
            let open: i64 =
                sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname = $1")
                    .bind(name)
                    .fetch_one(&mut admin)
                    .await
                    .unwrap();
            if open == 0 {
                return sqlx::query_scalar(
                    "SELECT deadlocks FROM pg_stat_database WHERE datname = $1",
                )
                .bind(name)
                .fetch_one(&mut admin)
                .await
                .unwrap();
            }
            sqlx::query("SELECT pg_sleep(0.05)")
                .execute(&mut admin)
                .await
                .unwrap();
        }
        unreachable!("connections to {name} are still open");
    }
}
