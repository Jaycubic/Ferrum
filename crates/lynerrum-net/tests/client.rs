// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use lynerrum_net::{Answer, Call, Client, Method, NetError};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use url::Url;

/// Gives every caller the same answer, and counts them.
async fn server(answer: &'static str) -> (Url, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/path?a=1", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buffer = [0; 4096];
                let _ = stream.read(&mut buffer).await;
                let _ = stream.write_all(answer.as_bytes()).await;
                if answer.is_empty() {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                }
            });
        }
    });
    (url.parse().unwrap(), calls)
}

async fn post(client: &Client, url: &Url, max_answer: usize) -> Result<Answer, NetError> {
    let headers = vec![("x-test", "1".to_owned())];
    let call = Call {
        method: Method::Post,
        url,
        headers,
        body: b"hello".to_vec(),
        max_answer,
    };
    client.send(call).await
}

#[test]
fn only_plain_https_addresses_are_taken() {
    let client = Client::default();
    for good in [
        "https://hooks.example.test/a?b=c",
        "https://example.test:443/",
        "https://1.1.1.1/",
    ] {
        assert!(client.check_url(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "hooks.example.test",
        "http://example.test/",
        "ftp://example.test/",
        "file:///etc/passwd",
        "gopher://127.0.0.1:6379/_x",
        "https://user:pass@example.test/",
        "https://user@example.test/",
        "https://example.test:8443/",
        "https://example.test:22/",
        // Many ways to write this machine and its neighbours.
        "https://127.0.0.1/",
        "https://127.1/",
        "https://2130706433/",
        "https://0x7f000001/",
        "https://0177.0.0.1/",
        "https://0/",
        "https://%31%32%37.0.0.1/",
        "https://１２７.0.0.1/",
        "https://[::1]/",
        "https://[::ffff:127.0.0.1]/",
        "https://[::ffff:7f00:1]/",
        "https://[64:ff9b::7f00:1]/",
        "https://[fe80::1]/",
        "https://169.254.169.254/latest/meta-data/",
        "https://10.1.2.3/",
        "https://192.168.8.1/",
    ] {
        assert!(client.check_url(bad).is_err(), "{bad}");
    }
    let long = format!("https://example.test/{}", "a".repeat(3_000));
    assert!(client.check_url(&long).is_err());
    let other_port = Client::with_ports(vec![8443]);
    assert!(other_port.check_url("https://example.test:8443/").is_ok());
    assert!(other_port.check_url("https://example.test:8444/").is_err());
}

/// The name passes the first check, so only looking at where it leads can stop it.
#[tokio::test]
async fn a_name_that_leads_inside_is_refused() {
    let url = "https://localhost/".parse().unwrap();
    let refused = post(&Client::default(), &url, 100).await;
    assert_eq!(refused.err(), Some(NetError::NotPublic));
}

#[tokio::test]
async fn an_answer_is_read_up_to_the_limit() {
    let (url, _) = server("HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nworld").await;
    let client = Client::for_tests();
    let answer = post(&client, &url, 5).await.unwrap();
    assert_eq!(
        (answer.status, answer.body.as_slice()),
        (200, &b"world"[..])
    );
    let refused = post(&client, &url, 4).await;
    assert_eq!(refused.err(), Some(NetError::TooLarge));
    assert!(post(&client, &url, 0).await.unwrap().body.is_empty());
    let refused = post(&Client::default(), &url, 5).await;
    assert!(matches!(refused.err(), Some(NetError::BadUrl(_))));
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let (secret, visits) = server("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
    let redirect = format!("HTTP/1.1 307 Go\r\nlocation: {secret}\r\ncontent-length: 0\r\n\r\n");
    let (url, _) = server(Box::leak(redirect.into_boxed_str())).await;
    let answer = post(&Client::for_tests(), &url, 100).await.unwrap();
    assert_eq!(answer.status, 307);
    assert_eq!(visits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn silence_ends_in_a_timeout() {
    let (url, _) = server("").await;
    let start = std::time::Instant::now();
    let refused = post(&Client::for_tests(), &url, 100).await;
    assert_eq!(refused.err(), Some(NetError::Timeout));
    assert!(start.elapsed().as_secs() < 20);
}
