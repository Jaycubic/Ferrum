// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use std::process::{Output, Stdio};
use std::time::Duration;

use lynerrum_db::test_support::{self, TestDb};
use serde_json::{Value, json};
use sqlx::{Connection as _, PgConnection};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use uuid::Uuid;

fn lynerrum(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lynerrum"));
    command.args(args).env_clear().kill_on_drop(true);
    command
}

/// Runs a command as an operator would, with the owner's connection.
async fn owner(t: &TestDb, args: &[&str]) -> Output {
    let mut command = lynerrum(args);
    command.env("LYNERRUM_OWNER_URL", &t.owner_url);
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
    let mut child = lynerrum(&["serve", "--listen", "127.0.0.1:0"])
        .env("LYNERRUM_APP_URL", &t.app_url)
        .env("LYNERRUM_MASTER_KEY", "5a".repeat(32))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut first)
        .await
        .unwrap();
    let address = first.trim_end().strip_prefix("Listening on http://");
    let Some(address) = address else {
        let ended = child.wait().await;
        panic!("the server did not start: it printed {first:?} and ended with {ended:?}");
    };
    (child, address.to_owned())
}

async fn terminate(child: &Child) {
    let id = child.id().unwrap().to_string();
    let sent = Command::new("kill").args(["-TERM", &id]).status().await;
    assert!(sent.unwrap().success());
}

/// A request that is certainly in progress: the server has asked for its body and
/// waits for it. No timer decides this, so a slow machine changes nothing.
async fn half_a_request(address: &str, key: &str) -> (TcpStream, String) {
    let body = json!({
        "variant_id": Uuid::now_v7(), "location_id": Uuid::now_v7(), "quantity": 5,
    })
    .to_string();
    let mut stream = TcpStream::connect(address).await.unwrap();
    let head = format!(
        "POST /v1/stock/receipts HTTP/1.1\r\nhost: {address}\r\nauthorization: Bearer {key}\r\n\
         idempotency-key: attempt-1\r\ncontent-length: {}\r\nexpect: 100-continue\r\n\
         connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let go_on = b"HTTP/1.1 100 Continue\r\n\r\n";
    let mut answer = vec![0; go_on.len()];
    stream.read_exact(&mut answer).await.unwrap();
    assert_eq!(answer, go_on);
    (stream, body)
}

/// Waits until the server has taken a signal in: it accepts nobody new.
async fn closed_to_others(address: &str) {
    for _ in 0..500 {
        if TcpStream::connect(address).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the server still accepts connections");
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

/// The install guide makes the role for backups before the first `migrate`.
#[tokio::test]
async fn migrate_accepts_the_role_that_makes_backups() {
    let t = test_support::fresh().await;
    let mut admin = PgConnection::connect(&t.admin_url).await.unwrap();
    sqlx::raw_sql(include_str!("../../../deploy/postgres/backup-role.sql"))
        .execute(&mut admin)
        .await
        .unwrap();
    line(&owner(&t, &["migrate"]).await);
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
    let file = std::env::temp_dir().join(format!("lynerrum-{}", Uuid::now_v7()));
    std::fs::write(&file, format!("{}\n", t.owner_url)).unwrap();
    let from_file = lynerrum(&["tenant", "create", "acme"])
        .env("LYNERRUM_OWNER_URL_FILE", &file)
        .output()
        .await
        .unwrap();
    std::fs::remove_file(&file).unwrap();
    line(&from_file);

    let neither = lynerrum(&["migrate"]).output().await.unwrap();
    assert!(!neither.status.success());
    assert!(errors(&neither).contains("LYNERRUM_OWNER_URL"));

    let unreadable = lynerrum(&["migrate"])
        .env("LYNERRUM_OWNER_URL", "postgres://lynerrum_owner:hush@[")
        .output()
        .await
        .unwrap();
    assert!(!unreadable.status.success());
    assert!(!errors(&unreadable).contains("hush"));
}

#[tokio::test]
async fn serve_and_worker_refuse_the_owners_connection() {
    let t = test_support::fresh().await;
    for (command, variable) in [
        ("serve", "LYNERRUM_APP_URL"),
        ("worker", "LYNERRUM_WORKER_URL"),
    ] {
        let refused = lynerrum(&[command])
            .env(variable, &t.owner_url)
            .output()
            .await
            .unwrap();
        assert!(!refused.status.success());
        assert!(errors(&refused).contains("lynerrum_owner"));
    }
}

#[tokio::test]
async fn a_request_in_progress_finishes_when_the_server_is_stopped() {
    let t = test_support::fresh().await;
    line(&owner(&t, &["tenant", "create", "acme"]).await);
    let allow = ["key", "create", "acme", "--allow", "stock:write"];
    let key = line(&owner(&t, &allow).await);
    let (mut server, address) = serve(&t).await;

    let (mut stream, body) = half_a_request(&address, &key).await;
    terminate(&server).await;
    closed_to_others(&address).await;
    stream.write_all(body.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    let (head, level) = reply.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 201 "), "{reply}");
    let level: Value = serde_json::from_str(level).unwrap();
    assert_eq!(level["available"], 5);
    let ended = tokio::time::timeout(Duration::from_secs(5), server.wait()).await;
    assert!(ended.unwrap().unwrap().success());
}

#[tokio::test]
async fn the_worker_stops_when_told() {
    let t = test_support::fresh().await;
    let mut worker = lynerrum(&["worker"])
        .env("LYNERRUM_WORKER_URL", &t.worker_url)
        .env("LYNERRUM_MASTER_KEY", "5a".repeat(32))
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

#[tokio::test]
async fn a_second_signal_stops_the_server_at_once() {
    let t = test_support::fresh().await;
    line(&owner(&t, &["tenant", "create", "acme"]).await);
    let allow = ["key", "create", "acme", "--allow", "stock:write"];
    let key = line(&owner(&t, &allow).await);
    let (mut server, address) = serve(&t).await;
    let (_stream, _) = half_a_request(&address, &key).await;
    terminate(&server).await;
    closed_to_others(&address).await;
    terminate(&server).await;
    // The request alone would keep the server for the twenty seconds it may take.
    let ended = tokio::time::timeout(Duration::from_secs(5), server.wait()).await;
    assert!(!ended.unwrap().unwrap().success());
}

#[tokio::test]
async fn the_operator_manages_keys_domains_and_tenants() {
    let t = test_support::fresh().await;
    let id = line(&owner(&t, &["tenant", "create", "acme"]).await);
    let create = [
        "key",
        "create",
        "acme",
        "--allow",
        "stock:read",
        "--label",
        "Till",
    ];
    let key = line(&owner(&t, &create).await);
    let listed = line(&owner(&t, &["key", "list", "acme"]).await);
    let four = &key[key.len() - 4..];
    assert!(
        listed.contains(&format!("...{four}  Till  stock:read")),
        "{listed}"
    );
    assert!(!listed.contains(&key));

    line(&owner(&t, &["tenant", "suspend", "acme"]).await);
    assert!(t.db.resolve_key(&key).await.unwrap().is_none());
    let tenants = line(&owner(&t, &["tenant", "list"]).await);
    assert_eq!(tenants, format!("{id}  acme  suspended"));
    line(&owner(&t, &["tenant", "activate", "acme"]).await);
    assert!(t.db.resolve_key(&key).await.unwrap().is_some());

    let key_id = listed.split(' ').next().unwrap();
    line(&owner(&t, &["key", "revoke", "acme", key_id]).await);
    assert!(t.db.resolve_key(&key).await.unwrap().is_none());
    let again = owner(&t, &["key", "revoke", "acme", key_id]).await;
    assert!(!again.status.success());

    line(&owner(&t, &["domain", "add", "acme", "acme.test"]).await);
    assert_eq!(
        line(&owner(&t, &["domain", "list", "acme"]).await),
        "acme.test"
    );
    line(&owner(&t, &["domain", "remove", "acme", "acme.test"]).await);
    assert!(t.db.resolve_domain("acme.test").await.unwrap().is_none());
    let again = owner(&t, &["domain", "remove", "acme", "acme.test"]).await;
    assert!(errors(&again).contains("acme.test"));
}

#[tokio::test]
async fn the_operators_invitation_puts_the_first_owner_in_charge() {
    let t = test_support::fresh().await;
    line(&owner(&t, &["tenant", "create", "acme"]).await);
    let invite = || {
        let mut command = lynerrum(&["staff", "invite", "acme", "olive@example.test"]);
        command
            .env("LYNERRUM_OWNER_URL", &t.owner_url)
            .env("LYNERRUM_MASTER_KEY", "5a".repeat(32));
        command
    };
    let nowhere = invite().output().await.unwrap();
    assert!(errors(&nowhere).contains("domain add"));
    line(&owner(&t, &["domain", "add", "acme", "127.0.0.1"]).await);
    let link = line(&invite().output().await.unwrap());
    let token = link.strip_prefix("https://127.0.0.1/desk/invite/").unwrap();

    let (_server, address) = serve(&t).await;
    let path = format!("/v1/invites/{token}");
    let body = json!({ "password": "teal ladder orbit" }).to_string();
    let mut stream = TcpStream::connect(&address).await.unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nhost: {address}\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(reply.contains("staff:manage"));
}

#[tokio::test]
async fn serve_refuses_a_directory_without_a_web_interface() {
    let empty = std::env::temp_dir().join(format!("lynerrum-{}", Uuid::now_v7()));
    std::fs::create_dir(&empty).unwrap();
    let refused = lynerrum(&["serve", "--web"]).arg(&empty).output().await;
    std::fs::remove_dir(&empty).unwrap();
    let refused = refused.unwrap();
    assert!(!refused.status.success());
    assert!(errors(&refused).contains("index.html is missing"));
}

/// A sound journal is reported as sound, live and as a file, and an altered one is
/// not.
#[tokio::test]
async fn verify_finds_an_altered_journal() {
    use lynerrum_journal::{Data, Kind, append, seal_batch};

    let t = test_support::fresh().await;
    let a = t.tenant("acme").await;
    let key = "5a".repeat(32);
    let vault = lynerrum_vault::Vault::from_hex(&key).unwrap();
    let mut tx = t.worker.tenant_tx(&a, "test").await.unwrap();
    for units in 0..3 {
        let data = Data::new().count("units", units);
        append(&mut tx, Kind::StockReceived, Uuid::now_v7(), data)
            .await
            .unwrap();
    }
    seal_batch(&mut tx, &vault.tenant(a.tenant()), 10)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let file = std::env::temp_dir().join(format!("lynerrum-{}.ndjson", Uuid::now_v7()));
    let path = file.to_str().unwrap();
    let live = |args: Vec<String>| {
        let mut command = lynerrum(&[]);
        command
            .arg("verify")
            .args(args)
            .env("LYNERRUM_OWNER_URL", &t.owner_url)
            .env("LYNERRUM_MASTER_KEY", &key);
        async move { command.output().await.unwrap() }
    };
    let owned = |args: &[&str]| args.iter().map(|&a| a.to_owned()).collect::<Vec<_>>();
    let sound = live(owned(&["acme", "--export", path])).await;
    assert!(line(&sound).contains("sound: 3 events in 1 seals"));
    // An export never overwrites a file.
    let again = live(owned(&["acme", "--export", path])).await;
    assert!(!again.status.success());
    let unknown = live(owned(&["nobody"])).await;
    assert!(errors(&unknown).contains("nobody"));

    // Neither the database nor the master key is needed for a file.
    let offline = lynerrum(&["verify", "--file", path])
        .output()
        .await
        .unwrap();
    assert!(line(&offline).contains("sound: 3 events in 1 seals"));
    let other_key = lynerrum(&["verify", "--file", path, "--public-key", &"A".repeat(43)]);
    let other_key = { other_key }.output().await.unwrap();
    assert!(!other_key.status.success());
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replacen("\"units\":1", "\"units\":7", 1)).unwrap();
    let altered = lynerrum(&["verify", "--file", path])
        .output()
        .await
        .unwrap();
    std::fs::remove_file(&file).unwrap();
    assert!(!altered.status.success());
    assert!(errors(&altered).contains("seal 1"));

    let mut tx = t.owner.tenant_tx(&a, "test").await.unwrap();
    for sql in [
        "ALTER TABLE journal.event DISABLE TRIGGER USER",
        "UPDATE journal.event SET data = '{\"units\": 7}' WHERE seq = 2",
    ] {
        sqlx::query(sql).execute(tx.conn()).await.unwrap();
    }
    tx.commit().await.unwrap();
    let altered = live(owned(&["acme"])).await;
    assert!(!altered.status.success());
    assert!(errors(&altered).contains("seal 1"));
}
