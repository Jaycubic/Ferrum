// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use std::process::{Output, Stdio};
use std::time::Duration;

use ferrum_db::test_support::{self, TestDb};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use uuid::Uuid;

fn ferrum(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ferrum"));
    command.args(args).env_clear().kill_on_drop(true);
    command
}

/// Runs a command as an operator would, with the owner's connection.
async fn owner(t: &TestDb, args: &[&str]) -> Output {
    let mut command = ferrum(args);
    command.env("FERRUM_OWNER_URL", &t.owner_url);
    command.output().await.unwrap()
}

fn line(output: &Output) -> String {
    assert!(output.status.success(), "{}", errors(output));
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .trim_end()
        .to_owned()
}

fn errors(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

/// Starts the server on a free port and returns its address.
async fn serve(t: &TestDb) -> (Child, String) {
    let mut child = ferrum(&["serve", "--listen", "127.0.0.1:0"])
        .env("FERRUM_APP_URL", &t.app_url)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut first)
        .await
        .unwrap();
    let address = first.trim_end().strip_prefix("Listening on http://");
    (child, address.unwrap().to_owned())
}

async fn call(address: &str, method: &str, path: &str, key: &str, body: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nhost: {address}\r\nauthorization: Bearer {key}\r\n\
         idempotency-key: {path}-{method}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    let (head, body) = reply.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

async fn terminate(child: &Child) {
    let id = child.id().unwrap().to_string();
    let sent = Command::new("kill").args(["-TERM", &id]).status().await;
    assert!(sent.unwrap().success());
}

#[tokio::test]
async fn migrate_can_be_repeated_and_fails_on_a_leaky_table() {
    let t = test_support::fresh().await;
    for _ in 0..2 {
        line(&owner(&t, &["migrate"]).await);
    }
    sqlx::query("CREATE TABLE platform.leak (tenant_id uuid)")
        .execute(t.owner.pool())
        .await
        .unwrap();
    let refused = owner(&t, &["migrate"]).await;
    assert!(!refused.status.success());
    assert!(errors(&refused).contains("platform.leak"));
}

#[tokio::test]
async fn keys_are_made_for_known_tenants_and_permissions_only() {
    let t = test_support::fresh().await;
    let id = line(&owner(&t, &["tenant", "create", "acme"]).await);
    let id = Uuid::parse_str(&id).unwrap();
    let allow = "stock:read,stock:write";
    let key = line(&owner(&t, &["key", "create", "acme", "--allow", allow]).await);
    let caller = t.db.resolve_key(&key).await.unwrap().unwrap();
    assert_eq!(caller.scope.tenant().0, id);
    assert_eq!(caller.permissions, ["stock:read", "stock:write"]);

    let refused = owner(&t, &["key", "create", "nobody", "--allow", allow]).await;
    assert!(!refused.status.success());
    assert!(errors(&refused).contains("nobody"));
    let refused = owner(&t, &["key", "create", "acme", "--allow", "stock:all"]).await;
    assert!(!refused.status.success());
    let refused = owner(&t, &["key", "create", "acme"]).await;
    assert!(!refused.status.success());
}

#[tokio::test]
async fn connection_strings_come_from_a_variable_or_a_file() {
    let t = test_support::fresh().await;
    let file = std::env::temp_dir().join(format!("ferrum-{}", Uuid::now_v7()));
    std::fs::write(&file, format!("{}\n", t.owner_url)).unwrap();
    let from_file = ferrum(&["tenant", "create", "acme"])
        .env("FERRUM_OWNER_URL_FILE", &file)
        .output()
        .await
        .unwrap();
    std::fs::remove_file(&file).unwrap();
    line(&from_file);

    let neither = ferrum(&["migrate"]).output().await.unwrap();
    assert!(!neither.status.success());
    assert!(errors(&neither).contains("FERRUM_OWNER_URL"));

    let unreadable = ferrum(&["migrate"])
        .env("FERRUM_OWNER_URL", "postgres://ferrum_owner:hush@[")
        .output()
        .await
        .unwrap();
    assert!(!unreadable.status.success());
    assert!(!errors(&unreadable).contains("hush"));
}

#[tokio::test]
async fn serve_and_worker_refuse_the_owners_connection() {
    let t = test_support::fresh().await;
    for (command, variable) in [("serve", "FERRUM_APP_URL"), ("worker", "FERRUM_WORKER_URL")] {
        let refused = ferrum(&[command])
            .env(variable, &t.owner_url)
            .output()
            .await
            .unwrap();
        assert!(!refused.status.success());
        assert!(errors(&refused).contains("ferrum_owner"));
    }
}

#[tokio::test]
async fn a_request_in_progress_finishes_when_the_server_is_stopped() {
    let t = test_support::fresh().await;
    line(&owner(&t, &["tenant", "create", "acme"]).await);
    let allow = ["key", "create", "acme", "--allow", "stock:write"];
    let key = line(&owner(&t, &allow).await);
    let (mut server, address) = serve(&t).await;

    let mut blocker = t.owner.pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE stock.pool IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let body = json!({
        "variant_id": Uuid::now_v7(), "location_id": Uuid::now_v7(), "quantity": 5,
    })
    .to_string();
    let request =
        tokio::spawn(
            async move { call(&address, "POST", "/v1/stock/receipts", &key, &body).await },
        );
    tokio::time::sleep(Duration::from_millis(500)).await;
    terminate(&server).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    blocker.rollback().await.unwrap();

    let (status, level) = request.await.unwrap();
    assert_eq!((status, &level["available"]), (201, &json!(5)));
    let ended = tokio::time::timeout(Duration::from_secs(5), server.wait()).await;
    assert!(ended.unwrap().unwrap().success());
}

#[tokio::test]
async fn the_worker_stops_when_told() {
    let t = test_support::fresh().await;
    let mut worker = ferrum(&["worker"])
        .env("FERRUM_WORKER_URL", &t.worker_url)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(worker.stdout.take().unwrap())
        .read_line(&mut first)
        .await
        .unwrap();
    assert_eq!(first.trim_end(), "Worker started");
    terminate(&worker).await;
    let ended = tokio::time::timeout(Duration::from_secs(5), worker.wait()).await;
    assert!(ended.unwrap().unwrap().success());
}
