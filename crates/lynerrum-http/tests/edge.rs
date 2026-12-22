// SPDX-License-Identifier: AGPL-3.0-only
//! Tests over real connections: limits by address, slow visitors and stopping.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use lynerrum_db::test_support::{self, TestDb};
use lynerrum_http::{AppState, Connections, Settings, serve};
use lynerrum_vault::Vault;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

struct Server {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    t: TestDb,
}

async fn server(trusted: &str, connections: Connections) -> Server {
    let t = test_support::fresh().await;
    let settings = Settings {
        trusted_proxies: vec![trusted.parse().unwrap()],
        ..Settings::default()
    };
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    let state = AppState::new(t.db.clone(), vault, settings);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(serve(listener, state, connections, async {
        let _ = stopped.await;
    }));
    Server {
        address,
        stop,
        task,
        t,
    }
}

impl Server {
    async fn sign_in(&self, forwarded: &str) -> u16 {
        self.post(
            "/v1/session",
            &format!("x-forwarded-for: {forwarded}"),
            "{}",
        )
        .await
    }

    async fn post(&self, path: &str, header: &str, body: &str) -> u16 {
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        let request = format!(
            "POST {path} HTTP/1.1\r\nhost: a.test\r\n{header}\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply.split(' ').nth(1).unwrap().parse().unwrap()
    }
}

/// T15: the limit counts the address that connected, whatever a visitor claims.
#[tokio::test]
async fn a_forged_address_does_not_escape_the_limit() {
    // Nobody here is this proxy.
    let server = server("192.0.2.1", Connections::default()).await;
    let mut answers = Vec::new();
    for n in 0..25 {
        answers.push(server.sign_in(&format!("198.51.100.{n}")).await);
    }
    assert!(
        answers[..20].iter().all(|status| *status == 404),
        "{answers:?}"
    );
    assert!(
        answers[21..].iter().all(|status| *status == 429),
        "{answers:?}"
    );
}

#[tokio::test]
async fn visitors_behind_a_trusted_proxy_are_counted_apart() {
    let server = server("127.0.0.0/8", Connections::default()).await;
    for _ in 0..22 {
        server.sign_in("198.51.100.1").await;
    }
    assert_eq!(server.sign_in("198.51.100.1").await, 429);
    // What the visitor wrote before the proxy's own entry does not count.
    assert_eq!(server.sign_in("198.51.100.77, 198.51.100.1").await, 429);
    assert_eq!(server.sign_in("198.51.100.2").await, 404);
}

/// A coupon can be tried in a quote too, so both count towards the same limit.
#[tokio::test]
async fn coupons_cannot_be_guessed_with_quotes() {
    let server = server("192.0.2.1", Connections::default()).await;
    let tenant = server.t.owner.create_tenant("a").await.unwrap();
    let key = server.t.owner.create_key(tenant, &["prices:read"]).await;
    let key = format!("authorization: Bearer {}", key.unwrap());
    let item = uuid::Uuid::now_v7();
    let ask = async |coupon: &str| {
        let body =
            format!(r#"{{"lines":[{{"variant_id":"{item}","quantity":1}}],"coupon":{coupon}}}"#);
        server.post("/v1/quotes", &key, &body).await
    };
    let mut answers = Vec::new();
    for n in 0..24 {
        answers.push(ask(&format!("\"GUESS{n}\"")).await);
    }
    assert!(answers[..20].iter().all(|s| *s != 429), "{answers:?}");
    assert!(answers[21..].iter().all(|s| *s == 429), "{answers:?}");
    // A quote without a coupon tells nothing about coupons.
    assert_ne!(ask("null").await, 429);
}

#[tokio::test]
async fn a_visitor_who_never_finishes_the_headers_is_cut_off() {
    let connections = Connections {
        header_time: Duration::from_millis(300),
        ..Connections::default()
    };
    let server = server("192.0.2.1", connections).await;
    let mut slow = TcpStream::connect(server.address).await.unwrap();
    slow.write_all(b"GET /health/live HTTP/1.1\r\nhost: a")
        .await
        .unwrap();
    let began = Instant::now();
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), slow.read_to_end(&mut rest));
    let _ = read.await.expect("the connection stays open");
    assert!(began.elapsed() < Duration::from_secs(3));
    assert!(!String::from_utf8_lossy(&rest).contains(" 200 "));
}

#[tokio::test]
async fn one_address_cannot_take_every_connection() {
    let connections = Connections {
        most_per_address: 3,
        ..Connections::default()
    };
    let server = server("192.0.2.1", connections).await;
    let live = b"GET /health/live HTTP/1.1\r\nhost: a.test\r\n\r\n";
    let mut open = Vec::new();
    for _ in 0..3 {
        let mut stream = TcpStream::connect(server.address).await.unwrap();
        stream.write_all(live).await.unwrap();
        let mut start = [0; 12];
        stream.read_exact(&mut start).await.unwrap();
        assert_eq!(&start, b"HTTP/1.1 200");
        open.push(stream);
    }
    let mut fourth = TcpStream::connect(server.address).await.unwrap();
    let _ = fourth.write_all(live).await;
    let mut rest = Vec::new();
    let _ = fourth.read_to_end(&mut rest).await;
    assert!(rest.is_empty());
    // A place is free again once somebody leaves.
    drop(open);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server.sign_in("x").await, 404);
}

#[tokio::test]
async fn stopping_ends_idle_connections() {
    let server = server("192.0.2.1", Connections::default()).await;
    let mut idle = TcpStream::connect(server.address).await.unwrap();
    idle.write_all(b"GET /health/live HTTP/1.1\r\nhost: a.test\r\n\r\n")
        .await
        .unwrap();
    let mut start = [0; 12];
    idle.read_exact(&mut start).await.unwrap();
    server.stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), server.task)
        .await
        .expect("still waiting for an idle connection")
        .unwrap();
}
