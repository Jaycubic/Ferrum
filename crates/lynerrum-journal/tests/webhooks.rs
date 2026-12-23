// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lynerrum_db::TenantScope;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_journal::webhook::{
    self, Delivery, MAX_WEBHOOKS, claim, create, deliveries, list, purge, queue_test, record, send,
    signature,
};
use lynerrum_journal::{Data, JournalError, Kind, append, seal_batch};
use lynerrum_net::{Client, NetError};
use lynerrum_vault::{TenantVault, Vault};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use uuid::Uuid;

struct Heard {
    headers: HashMap<String, String>,
    body: String,
}

/// Takes messages and answers with `status`.
struct Receiver {
    url: String,
    status: Arc<AtomicU16>,
    heard: Arc<Mutex<Vec<Heard>>>,
}

impl Receiver {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        let status = Arc::new(AtomicU16::new(200));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let (answer, list) = (status.clone(), heard.clone());
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let message = loop {
                    let mut buffer = [0; 4096];
                    let n = stream.read(&mut buffer).await.unwrap();
                    assert!(n > 0, "the message was cut off");
                    bytes.extend_from_slice(&buffer[..n]);
                    if let Some(message) = parse(&bytes) {
                        break message;
                    }
                };
                list.lock().unwrap().push(message);
                let status = answer.load(Ordering::SeqCst);
                let answer = format!("HTTP/1.1 {status} X\r\ncontent-length: 2\r\n\r\nok");
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        Self { url, status, heard }
    }

    fn count(&self) -> usize {
        self.heard.lock().unwrap().len()
    }
}

/// `None` while part of the message is missing.
fn parse(bytes: &[u8]) -> Option<Heard> {
    let text = std::str::from_utf8(bytes).unwrap();
    let (head, body) = text.split_once("\r\n\r\n")?;
    let headers: HashMap<String, String> = head
        .lines()
        .skip(1)
        .map(|line| line.split_once(": ").unwrap())
        .map(|(name, value)| (name.to_lowercase(), value.to_owned()))
        .collect();
    let length: usize = headers["content-length"].parse().unwrap();
    (body.len() == length).then(|| Heard {
        headers,
        body: body.to_owned(),
    })
}

struct Shop {
    t: TestDb,
    a: TenantScope,
    vault: TenantVault,
}

async fn shop() -> Shop {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let vault = Vault::from_hex(&"5a".repeat(32))
        .unwrap()
        .tenant(a.tenant());
    Shop { t, a, vault }
}

fn events(names: &[&str]) -> Vec<String> {
    names.iter().map(|&n| n.to_owned()).collect()
}

impl Shop {
    async fn subscribe(&self, url: &str, names: &[&str]) -> (Uuid, String) {
        let mut tx = self.t.db.tenant_tx(&self.a, "test").await.unwrap();
        let client = Client::for_tests();
        let made = create(&mut tx, &self.vault, &client, url, &events(names), None).await;
        tx.commit().await.unwrap();
        let (webhook, secret) = made.unwrap();
        (webhook.id, secret)
    }

    /// Something happens and is sealed.
    async fn happen(&self, kind: Kind) {
        let mut tx = self.t.db.tenant_tx(&self.a, "test").await.unwrap();
        let data = Data::new().count("lines", 2);
        append(&mut tx, kind, Uuid::now_v7(), data).await.unwrap();
        tx.commit().await.unwrap();
        let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
        seal_batch(&mut tx, &self.vault, 100).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// One round of the worker. Returns how many messages it sent.
    async fn round(&self) -> usize {
        let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
        let messages = claim(&mut tx, &self.vault, 100).await.unwrap();
        tx.commit().await.unwrap();
        for message in &messages {
            let result = send(&Client::for_tests(), message).await;
            let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
            record(&mut tx, message, result).await.unwrap();
            tx.commit().await.unwrap();
        }
        messages.len()
    }

    async fn log(&self, webhook: Uuid) -> Vec<Delivery> {
        let mut tx = self.t.db.tenant_tx(&self.a, "test").await.unwrap();
        deliveries(&mut tx, webhook, None, 100).await.unwrap()
    }

    /// As if the wait for the next attempt were over.
    async fn wait_over(&self) {
        let mut tx = self.t.owner.tenant_tx(&self.a, "test").await.unwrap();
        sqlx::query("UPDATE journal.delivery SET next_try_at = now()")
            .execute(tx.conn())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn an_event_reaches_its_subscribers_signed() {
    let shop = shop().await;
    let receiver = Receiver::start().await;
    let (wanted, secret) = shop.subscribe(&receiver.url, &["order.placed"]).await;
    let (other, _) = shop.subscribe(&receiver.url, &["order.paid"]).await;
    shop.happen(Kind::OrderPlaced).await;
    // Kinds that nobody can subscribe to go nowhere.
    shop.happen(Kind::StaffChanged).await;
    assert_eq!(shop.round().await, 1);
    assert_eq!(shop.round().await, 0);

    let heard = std::mem::take(&mut *receiver.heard.lock().unwrap());
    let body: Value = serde_json::from_str(&heard[0].body).unwrap();
    assert_eq!(body["kind"], "order.placed");
    assert_eq!(body["data"], json!({ "lines": 2 }));
    assert_eq!(body["id"], heard[0].headers["lynerrum-event-id"].as_str());
    // The receiver checks the signature with the secret it was shown.
    let sent = &heard[0].headers["lynerrum-signature"];
    let time = sent[2..].split(',').next().unwrap().parse().unwrap();
    assert_eq!(*sent, signature(secret.as_bytes(), time, &heard[0].body));

    let log = shop.log(wanted).await;
    assert_eq!((log.len(), log[0].state.as_str()), (1, "done"));
    assert_eq!((log[0].tries, log[0].last_status), (1, Some(200)));
    assert!(shop.log(other).await.is_empty());
}

#[tokio::test]
async fn a_failed_delivery_waits_longer_each_time_and_is_given_up() {
    let shop = shop().await;
    let receiver = Receiver::start().await;
    receiver.status.store(500, Ordering::SeqCst);
    let (id, _) = shop.subscribe(&receiver.url, &["order.placed"]).await;
    shop.happen(Kind::OrderPlaced).await;
    let mut waits = Vec::new();
    for tries in 1..=14 {
        assert_eq!(shop.round().await, 1);
        assert_eq!(shop.round().await, 0, "not due yet");
        let log = shop.log(id).await;
        assert_eq!((log[0].tries, log[0].last_status), (tries, Some(500)));
        if let Some(next) = log[0].next_try_at {
            waits.push((next - time::OffsetDateTime::now_utc()).whole_seconds());
            assert_eq!(log[0].state, "queued");
        }
        shop.wait_over().await;
    }
    assert_eq!(waits.len(), 13);
    let expected = [
        30, 60, 120, 240, 480, 960, 1920, 3840, 7680, 15360, 21600, 21600, 21600,
    ];
    for (wait, expected) in waits.into_iter().zip(expected) {
        assert!((expected - 25..=expected).contains(&wait), "{wait}");
    }
    let log = shop.log(id).await;
    assert_eq!((log[0].state.as_str(), log[0].next_try_at), ("dead", None));
    assert_eq!(shop.round().await, 0);
    assert_eq!(receiver.count(), 14);

    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let known = list(&mut tx).await.unwrap();
    assert_eq!((known[0].failures, known[0].last_status), (14, Some(500)));
}

#[tokio::test]
async fn a_delivery_that_works_later_counts() {
    let shop = shop().await;
    let receiver = Receiver::start().await;
    receiver.status.store(302, Ordering::SeqCst);
    let (id, _) = shop.subscribe(&receiver.url, &["order.placed"]).await;
    shop.happen(Kind::OrderPlaced).await;
    shop.round().await;
    receiver.status.store(204, Ordering::SeqCst);
    shop.wait_over().await;
    shop.round().await;
    let log = shop.log(id).await;
    assert_eq!((log[0].state.as_str(), log[0].tries), ("done", 2));
    let heard = receiver.heard.lock().unwrap();
    let ids: Vec<_> = heard
        .iter()
        .map(|h| &h.headers["lynerrum-event-id"])
        .collect();
    assert_eq!(ids[0], ids[1], "the receiver can drop repeats");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_workers_do_not_send_the_same_message() {
    let shop = shop().await;
    let (_, _) = shop
        .subscribe("https://hooks.example.test/", &["order.placed"])
        .await;
    for _ in 0..6 {
        shop.happen(Kind::OrderPlaced).await;
    }
    let mut one = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
    let mut two = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
    let first = claim(&mut one, &shop.vault, 4).await.unwrap();
    let second = claim(&mut two, &shop.vault, 4).await.unwrap();
    assert_eq!((first.len(), second.len()), (4, 2));
    for message in &first {
        assert!(second.iter().all(|m| m.delivery != message.delivery));
    }
}

/// T12: an address that leads inside is refused when it is typed, and one that
/// turns out to lead inside is refused when it is called.
#[tokio::test]
async fn a_webhook_cannot_reach_inside() {
    let shop = shop().await;
    let client = Client::default();
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let wanted = events(&["order.placed"]);
    for url in [
        "http://hooks.example.test/",
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://[::ffff:10.0.0.1]/",
        "https://169.254.169.254/latest/meta-data/",
        "https://192.168.0.1/",
        "https://hooks.example.test:5432/",
        "https://user:pass@hooks.example.test/",
        "file:///etc/passwd",
    ] {
        let refused = create(&mut tx, &shop.vault, &client, url, &wanted, None).await;
        assert!(matches!(refused, Err(JournalError::Url(_))), "{url}");
    }
    // The name looks harmless, but leads to this machine.
    let url = "https://localhost/";
    let (webhook, _) = create(&mut tx, &shop.vault, &client, url, &wanted, None)
        .await
        .unwrap();
    queue_test(&mut tx, webhook.id).await.unwrap();
    tx.commit().await.unwrap();
    let mut tx = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
    let messages = claim(&mut tx, &shop.vault, 10).await.unwrap();
    let result = send(&client, &messages[0]).await;
    assert_eq!(result, Err(NetError::NotPublic));
    record(&mut tx, &messages[0], result).await.unwrap();
    tx.commit().await.unwrap();
    let log = shop.log(webhook.id).await;
    assert_eq!(log[0].last_error.as_deref(), Some("not_public"));
}

#[tokio::test]
async fn the_test_button_sends_a_test() {
    let shop = shop().await;
    let receiver = Receiver::start().await;
    let (id, _) = shop.subscribe(&receiver.url, &["order.placed"]).await;
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let delivery = queue_test(&mut tx, id).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(shop.round().await, 1);
    let log = shop.log(id).await;
    assert_eq!(
        (log[0].id, log[0].kind.as_str()),
        (delivery, "webhook.test")
    );
    let body: Value = serde_json::from_str(&receiver.heard.lock().unwrap()[0].body).unwrap();
    assert_eq!(body["kind"], "webhook.test");

    // One that is switched off gets nothing, neither tests nor events.
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let wanted = events(&["order.placed"]);
    let client = Client::for_tests();
    webhook::update(&mut tx, &client, id, &receiver.url, &wanted, false, None)
        .await
        .unwrap();
    let refused = queue_test(&mut tx, id).await;
    assert!(matches!(refused, Err(JournalError::Inactive)));
    tx.commit().await.unwrap();
    shop.happen(Kind::OrderPlaced).await;
    assert_eq!(shop.round().await, 0);
}

#[tokio::test]
async fn the_secret_is_sealed_and_shown_once() {
    let shop = shop().await;
    let url = "https://hooks.example.test/";
    let (id, secret) = shop.subscribe(url, &["order.placed"]).await;
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret_sealed FROM journal.webhook")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    let plain = secret.as_bytes();
    assert!(!sealed.windows(plain.len()).any(|part| part == plain));
    let listed = format!("{:?}", list(&mut tx).await.unwrap());
    assert!(listed.contains(&id.to_string()) && !listed.contains("whsec_"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_number_of_webhooks_is_limited_in_parallel_too() {
    let shop = shop().await;
    let mut work = tokio::task::JoinSet::new();
    for _ in 0..25 {
        let (db, a, vault) = (shop.t.db.clone(), shop.a.clone(), shop.vault.clone());
        work.spawn(async move {
            let mut tx = db.tenant_tx(&a, "test").await.unwrap();
            let url = "https://hooks.example.test/";
            let wanted = events(&["order.placed"]);
            let made = create(&mut tx, &vault, &Client::default(), url, &wanted, None).await;
            match made {
                Ok(_) => tx.commit().await.unwrap(),
                Err(JournalError::TooManyWebhooks) => {}
                Err(other) => panic!("{other:?}"),
            }
        });
    }
    work.join_all().await;
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let made = list(&mut tx).await.unwrap().len();
    assert_eq!(made, usize::try_from(MAX_WEBHOOKS).unwrap());
}

#[tokio::test]
async fn only_known_events_can_be_subscribed_to() {
    let shop = shop().await;
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let url = "https://hooks.example.test/";
    for names in [
        &[][..],
        &["order.unknown"],
        &["staff.changed"],
        &["order.paid", "order.paid"],
    ] {
        let client = Client::default();
        let made = create(&mut tx, &shop.vault, &client, url, &events(names), None).await;
        assert!(matches!(made, Err(JournalError::BadEvents)), "{names:?}");
    }
}

#[tokio::test]
async fn another_tenants_webhook_is_unknown() {
    let shop = shop().await;
    let url = "https://hooks.example.test/";
    let (id, _) = shop.subscribe(url, &["order.placed"]).await;
    let b = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&b, "test").await.unwrap();
    let client = Client::default();
    let wanted = events(&["order.paid"]);
    assert!(list(&mut tx).await.unwrap().is_empty());
    let changed = webhook::update(&mut tx, &client, id, url, &wanted, true, None).await;
    assert!(matches!(changed, Err(JournalError::UnknownWebhook)));
    let deleted = webhook::delete(&mut tx, id, None).await;
    assert!(matches!(deleted, Err(JournalError::UnknownWebhook)));
    let tested = queue_test(&mut tx, id).await;
    assert!(matches!(tested, Err(JournalError::UnknownWebhook)));
    let log = deliveries(&mut tx, id, None, 10).await;
    assert!(matches!(log, Err(JournalError::UnknownWebhook)));
}

#[tokio::test]
async fn old_deliveries_are_deleted_and_so_is_a_webhook_with_its_log() {
    let shop = shop().await;
    let receiver = Receiver::start().await;
    let (id, _) = shop.subscribe(&receiver.url, &["order.placed"]).await;
    shop.happen(Kind::OrderPlaced).await;
    shop.round().await;
    shop.happen(Kind::OrderPlaced).await;
    let mut tx = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
    let day = Duration::from_secs(24 * 3600);
    assert_eq!(purge(&mut tx, day, 10).await.unwrap(), 0);
    // The one that still waits is kept.
    assert_eq!(purge(&mut tx, Duration::ZERO, 10).await.unwrap(), 1);
    tx.commit().await.unwrap();
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    webhook::delete(&mut tx, id, None).await.unwrap();
    assert!(list(&mut tx).await.unwrap().is_empty());
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM journal.delivery")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    assert_eq!(left, 0);
}
