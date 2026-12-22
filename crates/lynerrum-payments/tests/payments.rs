// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fake;

use fake::{Fake, dispute_event, payment_event, refund_event};
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{DbError, TenantScope};
use lynerrum_kernel::{Currency, Money};
use lynerrum_payments::ledger::{self, Account};
use lynerrum_payments::{
    Claimed, Handled, Method, NewPayment, NewRefund, News, Next, Outcome, PaymentError,
    RefundState, Settings, State, Unreturned, abandon, checked, claimed, differences, due_checks,
    due_refunds, enabled_methods, find, handle, hook, list, opened, pending, received, refund,
    refund_answer, refund_unplaceable, refunds, resume, save_settings, settings, start,
    test_outcome, unreturned,
};
use lynerrum_vault::{TenantVault, Vault};
use serde_json::{Value, json};
use time::OffsetDateTime;
use tokio::task::JoinSet;
use uuid::Uuid;

fn inr(minor: i64) -> Money {
    Money::new(minor, Currency::INR)
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

struct Shop {
    t: TestDb,
    a: TenantScope,
    vault: TenantVault,
    fake: Fake,
}

/// Opens a transaction, runs one call in it and commits.
macro_rules! in_tx {
    ($shop:expr, |$tx:ident| $work:expr) => {{
        let mut open = $shop.t.db.tenant_tx(&$shop.a, "test").await.unwrap();
        let $tx = &mut open;
        let done = $work.await;
        if done.is_ok() {
            open.commit().await.unwrap();
        }
        done
    }};
}

fn vault_of(scope: &TenantScope) -> TenantVault {
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    vault.tenant(scope.tenant())
}

async fn shop() -> Shop {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let shop = Shop {
        vault: vault_of(&a),
        a,
        t,
        fake: Fake::start().await,
    };
    let all = Settings {
        test: true,
        cod: true,
        credit: true,
        razorpay: true,
        razorpay_key_id: None,
    };
    let keys = fake::keys();
    in_tx!(shop, |tx| save_settings(
        tx,
        &shop.vault,
        &all,
        Some(&keys),
        None
    ))
    .unwrap();
    shop
}

fn payment(method: Method, amount: i64) -> NewPayment {
    NewPayment {
        payment: Uuid::now_v7(),
        order: Uuid::now_v7(),
        party: None,
        method,
        amount: inr(amount),
    }
}

impl Shop {
    /// Starts a payment at the gateway. Returns it with the gateway's order id.
    async fn at_gateway(&self, new: &NewPayment) -> String {
        let next = in_tx!(self, |tx| start(tx, &self.vault, new)).unwrap();
        let Next::Open(order) = next else {
            panic!("{next:?}")
        };
        let id = self.fake.gateways.open(&order).await.unwrap();
        let next = in_tx!(self, |tx| opened(tx, &self.vault, new.payment, &id)).unwrap();
        let Next::Razorpay {
            key_id,
            gateway_order_id,
            amount,
        } = next
        else {
            panic!("{next:?}")
        };
        assert_eq!((key_id.as_str(), amount), (fake::KEY_ID, new.amount));
        assert_eq!(gateway_order_id, id);
        id
    }

    async fn message(&self, body: &[u8], id: &str) -> Result<Vec<Outcome>, PaymentError> {
        let signature = fake::sign(fake::HOOK_SECRET, body);
        self.signed(body, &signature, id).await
    }

    async fn signed(
        &self,
        body: &[u8],
        signature: &str,
        id: &str,
    ) -> Result<Vec<Outcome>, PaymentError> {
        let message = hook::Message {
            body,
            signature,
            event_id: Some(id),
        };
        let at = OffsetDateTime::now_utc();
        in_tx!(self, |tx| hook::accept(tx, &self.vault, message, at))
    }

    /// A payment that the gateway has said is paid.
    async fn paid(&self, amount: i64) -> (NewPayment, Value) {
        let new = payment(Method::Razorpay, amount);
        let order = self.at_gateway(&new).await;
        let theirs = self.fake.pay(&order, "captured");
        let body = payment_event("payment.captured", &theirs, now());
        let event = new.payment.to_string();
        let outcomes = self.message(&body, &event).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        (new, theirs)
    }

    async fn state(&self, id: Uuid) -> State {
        in_tx!(self, |tx| find(tx, id)).unwrap().state
    }

    async fn balance(&self, account: Account) -> i64 {
        let all = in_tx!(self, |tx| ledger::balances(tx)).unwrap();
        assert_eq!(all.iter().map(|(_, m)| m.minor()).sum::<i64>(), 0);
        all.iter()
            .find(|(a, _)| *a == account)
            .map_or(0, |(_, m)| m.minor())
    }

    /// Changes rows as time or an accident would.
    async fn owner(&self, sql: &'static str) {
        let mut tx = self.t.owner.tenant_tx(&self.a, "test").await.unwrap();
        sqlx::query(sql).execute(tx.conn()).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// One round of the worker's refunds, all due now.
    async fn refund_round(&self) -> Vec<Outcome> {
        self.owner("UPDATE payments.refund SET next_try_at = now()")
            .await;
        let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
        let due = due_refunds(&mut tx, &self.vault, 10).await.unwrap();
        tx.commit().await.unwrap();
        let mut outcomes = Vec::new();
        for due in due {
            let answer = self.fake.gateways.refund(&due).await;
            let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
            outcomes.extend(refund_answer(&mut tx, due.refund, answer).await.unwrap());
            tx.commit().await.unwrap();
        }
        outcomes
    }

    /// One round of the worker's questions, all due now.
    async fn check_round(&self) -> Vec<Outcome> {
        self.owner(
            "UPDATE payments.attempt SET next_check_at = now() WHERE next_check_at IS NOT NULL",
        )
        .await;
        let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
        let checks = due_checks(&mut tx, &self.vault, 10).await.unwrap();
        tx.commit().await.unwrap();
        let mut outcomes = Vec::new();
        for check in checks {
            let answer = self.fake.gateways.look(&check).await;
            let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
            outcomes.extend(checked(&mut tx, &check, answer).await.unwrap());
            tx.commit().await.unwrap();
        }
        outcomes
    }

    async fn difference_kinds(&self) -> Vec<String> {
        let found = in_tx!(self, |tx| differences(tx, 100)).unwrap();
        found.into_iter().map(|d| d.kind).collect()
    }
}

fn new_refund(payment: Uuid, amount: i64) -> NewRefund {
    NewRefund {
        refund: Uuid::now_v7(),
        payment,
        amount: inr(amount),
        actor: None,
    }
}

// ------------------------------------------------------------------ settings

#[tokio::test]
async fn secrets_are_sealed_and_a_method_must_be_switched_on() {
    let shop = shop().await;
    let saved = in_tx!(shop, |tx| settings(tx)).unwrap();
    assert_eq!(saved.razorpay_key_id.as_deref(), Some(fake::KEY_ID));
    assert!(!format!("{:?}", fake::keys()).contains(fake::SECRET));

    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let row: String = sqlx::query_scalar(
        "SELECT row_to_json(g)::text FROM payments.gateway AS g WHERE method = 'razorpay'",
    )
    .fetch_one(tx.conn())
    .await
    .unwrap();
    drop(tx);
    let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    for secret in [fake::SECRET, fake::HOOK_SECRET] {
        assert!(!row.contains(secret) && !row.contains(&hex(secret)));
    }

    // Switching off keeps the keys but refuses new payments.
    let off = Settings::default();
    let saved = in_tx!(shop, |tx| save_settings(tx, &shop.vault, &off, None, None)).unwrap();
    assert_eq!(saved.razorpay_key_id.as_deref(), Some(fake::KEY_ID));
    assert_eq!(in_tx!(shop, |tx| enabled_methods(tx)).unwrap(), []);
    for method in [Method::Test, Method::Razorpay, Method::Cod, Method::Credit] {
        let new = payment(method, 100);
        let refused = in_tx!(shop, |tx| start(tx, &shop.vault, &new));
        assert!(matches!(refused, Err(PaymentError::NotOffered)));
    }

    // Weak or malformed keys, and none at all.
    let mut weak = fake::keys();
    weak.hook_secret = "short".to_owned();
    let on = Settings {
        razorpay: true,
        ..Settings::default()
    };
    let refused = in_tx!(shop, |tx| save_settings(
        tx,
        &shop.vault,
        &on,
        Some(&weak),
        None
    ));
    assert!(matches!(refused, Err(PaymentError::BadKeys)));
    let b = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&b, "test").await.unwrap();
    let refused = save_settings(&mut tx, &vault_of(&b), &on, None, None).await;
    assert!(matches!(refused, Err(PaymentError::BadKeys)));
}

/// T1: the address of a message finds a tenant only if it has set up a gateway, and
/// no tenant can open the address of another.
#[tokio::test]
async fn only_a_tenant_with_a_gateway_has_a_hook() {
    let shop = shop().await;
    let b = shop.t.tenant("b").await;
    let db = &shop.t.db;
    let found = db.resolve_payment_hook(shop.a.tenant().0).await.unwrap();
    assert_eq!(found.unwrap().tenant(), shop.a.tenant());
    assert!(
        db.resolve_payment_hook(b.tenant().0)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db.resolve_payment_hook(Uuid::now_v7())
            .await
            .unwrap()
            .is_none()
    );
    let direct = sqlx::query("SELECT * FROM directory.payment_hook")
        .execute(db.pool())
        .await;
    assert!(direct.is_err());
}

// ------------------------------------------------------------------ attempts

#[tokio::test]
async fn starting_twice_changes_nothing() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 129_900);
    let first = in_tx!(shop, |tx| start(tx, &shop.vault, &new)).unwrap();
    assert!(matches!(first, Next::Open(_)));
    let again = in_tx!(shop, |tx| start(tx, &shop.vault, &new)).unwrap();
    assert!(matches!(again, Next::Open(_)));
    // Two requests reach the gateway. Only the first order is ever shown.
    let one = shop.at_gateway(&new).await;
    let late = in_tx!(shop, |tx| opened(
        tx,
        &shop.vault,
        new.payment,
        "order_other"
    ))
    .unwrap();
    let Next::Razorpay {
        gateway_order_id, ..
    } = late
    else {
        panic!("{late:?}")
    };
    assert_eq!(gateway_order_id, one);
    let next = in_tx!(shop, |tx| resume(tx, &shop.vault, new.payment)).unwrap();
    assert!(matches!(next, Next::Razorpay { .. }));
}

/// T4: one order has one open payment, however often it is tried at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_attempts_for_one_order_leave_one_open() {
    let shop = shop().await;
    let order = Uuid::now_v7();
    let mut tries = JoinSet::new();
    for _ in 0..12 {
        let (db, a, vault) = (shop.t.db.clone(), shop.a.clone(), shop.vault.clone());
        tries.spawn(async move {
            let new = NewPayment {
                order,
                ..payment(Method::Test, 500)
            };
            let mut tx = db.tenant_tx(&a, "test").await.unwrap();
            let result = start(&mut tx, &vault, &new).await;
            tx.commit().await.unwrap();
            result
        });
    }
    let mut won = 0;
    while let Some(result) = tries.join_next().await {
        match result.unwrap() {
            Ok(_) => won += 1,
            Err(PaymentError::AttemptOpen) => {}
            Err(other) => panic!("{other:?}"),
        }
    }
    assert_eq!(won, 1);

    let other_amount = NewPayment {
        order,
        ..payment(Method::Test, 499)
    };
    let refused = in_tx!(shop, |tx| start(tx, &shop.vault, &other_amount));
    assert!(matches!(refused, Err(PaymentError::DifferentBill)));
    let nothing = in_tx!(shop, |tx| start(tx, &shop.vault, &payment(Method::Test, 0)));
    assert!(matches!(nothing, Err(PaymentError::BadAmount)));
}

#[tokio::test]
async fn the_test_gateway_pays_or_fails_and_a_buyer_can_try_again() {
    let shop = shop().await;
    let first = payment(Method::Test, 500);
    let next = in_tx!(shop, |tx| start(tx, &shop.vault, &first)).unwrap();
    assert!(matches!(next, Next::Test));
    let failed = in_tx!(shop, |tx| test_outcome(tx, first.payment, false)).unwrap();
    assert_eq!(failed.unwrap().news, News::Failed);

    let second = NewPayment {
        payment: Uuid::now_v7(),
        ..first
    };
    in_tx!(shop, |tx| start(tx, &shop.vault, &second)).unwrap();
    let paid = in_tx!(shop, |tx| test_outcome(tx, second.payment, true)).unwrap();
    let news = News::Paid {
        amount: inr(500),
        method: Method::Test,
    };
    assert_eq!(paid.unwrap().news, news);
    let again = in_tx!(shop, |tx| test_outcome(tx, second.payment, true)).unwrap();
    assert_eq!(again, None);
    assert_eq!(shop.balance(Account::Gateway).await, 500);

    let third = NewPayment {
        payment: Uuid::now_v7(),
        ..first
    };
    let refused = in_tx!(shop, |tx| start(tx, &shop.vault, &third));
    assert!(matches!(refused, Err(PaymentError::AlreadyPaid)));

    // Once the shop switches it off, open test payments cannot be used either.
    let open = payment(Method::Test, 500);
    in_tx!(shop, |tx| start(tx, &shop.vault, &open)).unwrap();
    let off = Settings::default();
    in_tx!(shop, |tx| save_settings(tx, &shop.vault, &off, None, None)).unwrap();
    let refused = in_tx!(shop, |tx| test_outcome(tx, open.payment, true));
    assert!(matches!(refused, Err(PaymentError::UnknownPayment)));
}

#[tokio::test]
async fn the_test_outcome_never_pays_a_real_payment() {
    let shop = shop().await;
    for method in [Method::Razorpay, Method::Cod, Method::Credit] {
        let new = payment(method, 500);
        in_tx!(shop, |tx| start(tx, &shop.vault, &new)).unwrap();
        let refused = in_tx!(shop, |tx| test_outcome(tx, new.payment, true));
        assert!(matches!(refused, Err(PaymentError::UnknownPayment)));
    }
    let new = payment(Method::Test, 500);
    in_tx!(shop, |tx| start(tx, &shop.vault, &new)).unwrap();
    let refused = in_tx!(shop, |tx| received(tx, new.payment));
    assert!(matches!(refused, Err(PaymentError::WrongMethod)));
}

/// T1 for payments: another tenant finds nothing and changes nothing.
#[tokio::test]
async fn another_tenants_payment_is_unknown() {
    let shop = shop().await;
    let (new, _) = shop.paid(1_000).await;
    let b = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&b, "test").await.unwrap();
    let id = new.payment;
    assert!(matches!(
        find(&mut tx, id).await,
        Err(PaymentError::UnknownPayment)
    ));
    assert!(matches!(
        abandon(&mut tx, id).await,
        Err(PaymentError::UnknownPayment)
    ));
    assert!(matches!(
        received(&mut tx, id).await,
        Err(PaymentError::UnknownPayment)
    ));
    assert!(matches!(
        refund(&mut tx, &new_refund(id, 1)).await,
        Err(PaymentError::UnknownPayment)
    ));
    assert!(
        list(&mut tx, None, None, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(refunds(&mut tx, id).await.unwrap().is_empty());
    assert!(pending(&mut tx, 10).await.unwrap().is_empty());
    assert!(differences(&mut tx, 10).await.unwrap().is_empty());
    assert!(ledger::balances(&mut tx).await.unwrap().is_empty());
}

/// T1: every table of the schema is empty for another tenant and without one.
#[tokio::test]
async fn every_table_hides_other_tenants() {
    let shop = shop().await;
    let (new, theirs) = shop.paid(1_000).await;
    in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 10))).unwrap();
    // A difference: a refund that Lynerrum did not make.
    let outside = json!({ "id": "rfnd_other1", "payment_id": theirs["id"], "amount": 5 });
    let body = refund_event("refund.processed", &outside, now());
    shop.message(&body, "outside").await.unwrap();

    let b = shop.t.tenant("b").await;
    for (table, sql) in [
        ("gateway", "SELECT count(*) FROM payments.gateway"),
        ("bill", "SELECT count(*) FROM payments.bill"),
        ("attempt", "SELECT count(*) FROM payments.attempt"),
        ("refund", "SELECT count(*) FROM payments.refund"),
        ("outcome", "SELECT count(*) FROM payments.outcome"),
        ("hook_event", "SELECT count(*) FROM payments.hook_event"),
        ("difference", "SELECT count(*) FROM payments.difference"),
        ("entry", "SELECT count(*) FROM payments.entry"),
        ("posting", "SELECT count(*) FROM payments.posting"),
    ] {
        let mut mine = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
        let count: i64 = sqlx::query_scalar(sql)
            .fetch_one(mine.conn())
            .await
            .unwrap();
        assert!(count > 0, "{table}");
        let mut other = shop.t.db.tenant_tx(&b, "test").await.unwrap();
        let count: i64 = sqlx::query_scalar(sql)
            .fetch_one(other.conn())
            .await
            .unwrap();
        assert_eq!(count, 0, "{table}");
        let count: i64 = sqlx::query_scalar(sql)
            .fetch_one(shop.t.db.pool())
            .await
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    assert_eq!(shop.t.owner.audit().await.unwrap(), Vec::<String>::new());
}

// ------------------------------------------------------------------ messages (T6)

#[tokio::test]
async fn a_forged_message_does_nothing() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    let theirs = json!({
        "id": "pay_forged", "amount": 1_000, "currency": "INR", "status": "captured",
        "order_id": order,
    });
    let body = payment_event("payment.captured", &theirs, now());
    let right = fake::sign(fake::HOOK_SECRET, &body);
    let other_body = payment_event("payment.failed", &theirs, now());
    for signature in [
        String::new(),
        "00".repeat(32),
        right[..62].to_owned(),
        format!("{right}00"),
        right[1..].to_owned(),
        fake::sign(fake::SECRET, &body),
        fake::sign("another-hook-secret", &body),
        fake::sign(fake::HOOK_SECRET, &other_body),
    ] {
        let refused = shop.signed(&body, &signature, "event-1").await;
        assert!(
            matches!(refused, Err(PaymentError::BadSignature)),
            "{signature}"
        );
    }
    assert_eq!(shop.state(new.payment).await, State::Pending);
    // Nothing was used up by the attempts.
    let outcomes = shop.message(&body, "event-1").await.unwrap();
    assert_eq!(outcomes.len(), 1);

    // A tenant without a gateway refuses in the same way.
    let b = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&b, "test").await.unwrap();
    let message = hook::Message {
        body: &body,
        signature: &right,
        event_id: None,
    };
    let refused = hook::accept(&mut tx, &vault_of(&b), message, OffsetDateTime::now_utc()).await;
    assert!(matches!(refused, Err(PaymentError::BadSignature)));
}

#[tokio::test]
async fn a_repeated_message_acts_once() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    let theirs = shop.fake.pay(&order, "captured");
    let body = payment_event("payment.captured", &theirs, now());
    assert_eq!(shop.message(&body, "event-1").await.unwrap().len(), 1);
    // The same again; the same body under a new id, which is not signed; and the
    // other event that Razorpay sends about the same payment.
    assert!(shop.message(&body, "event-1").await.unwrap().is_empty());
    assert!(shop.message(&body, "event-2").await.unwrap().is_empty());
    let twin = payment_event("order.paid", &theirs, now());
    assert!(shop.message(&twin, "event-3").await.unwrap().is_empty());
    assert_eq!(shop.balance(Account::Gateway).await, 1_000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_message_many_times_at_once_acts_once() {
    let shop = std::sync::Arc::new(shop().await);
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    let theirs = shop.fake.pay(&order, "captured");
    let mut tries = JoinSet::new();
    for i in 0..12 {
        let shop = shop.clone();
        // Half are copies, half are different events about one payment.
        let event = if i % 2 == 0 {
            "payment.captured"
        } else {
            "order.paid"
        };
        let body = payment_event(event, &theirs, now() - i64::from(i / 4));
        tries.spawn(async move { shop.message(&body, &format!("event-{}", i % 5)).await });
    }
    let mut outcomes = 0;
    while let Some(result) = tries.join_next().await {
        match result.unwrap() {
            Ok(found) => outcomes += found.len(),
            Err(PaymentError::Db(DbError::Busy)) => {}
            Err(other) => panic!("{other:?}"),
        }
    }
    assert_eq!(outcomes, 1);
    assert_eq!(shop.balance(Account::Gateway).await, 1_000);
}

#[tokio::test]
async fn a_message_outside_the_time_window_does_nothing() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    let theirs = shop.fake.pay(&order, "captured");
    for (i, at) in [now() - 4 * 24 * 3600, now() + 3600, i64::MIN, i64::MAX]
        .into_iter()
        .enumerate()
    {
        let body = payment_event("payment.captured", &theirs, at);
        let outcomes = shop.message(&body, &format!("event-{i}")).await.unwrap();
        assert!(outcomes.is_empty(), "{at}");
    }
    assert_eq!(shop.state(new.payment).await, State::Pending);
}

#[tokio::test]
async fn a_wrong_amount_or_currency_pays_nothing_and_is_noted() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    let theirs = shop.fake.pay(&order, "captured");
    for (i, (field, value)) in [
        ("amount", json!(999)),
        ("amount", json!(1_001)),
        ("amount", json!(-1_000)),
        ("currency", json!("USD")),
    ]
    .into_iter()
    .enumerate()
    {
        let mut wrong = theirs.clone();
        wrong[field] = value;
        let body = payment_event("payment.captured", &wrong, now());
        let outcomes = shop.message(&body, &format!("event-{i}")).await.unwrap();
        assert!(outcomes.is_empty());
    }
    // Not captured, whatever the event is called.
    let mut wrong = theirs.clone();
    wrong["status"] = json!("authorized");
    let body = payment_event("payment.captured", &wrong, now());
    assert!(shop.message(&body, "event-9").await.unwrap().is_empty());

    assert_eq!(shop.state(new.payment).await, State::Pending);
    assert_eq!(shop.balance(Account::Gateway).await, 0);
    let mut kinds = shop.difference_kinds().await;
    kinds.sort();
    assert_eq!(kinds, ["amount", "currency"]);
}

#[tokio::test]
async fn unknown_and_strange_messages_are_harmless() {
    let shop = shop().await;
    let stranger = json!({
        "id": "pay_other", "amount": 5, "currency": "INR", "status": "captured",
        "order_id": "order_other",
    });
    let no_order = json!({
        "id": "pay_other", "amount": 5, "currency": "INR", "status": "captured", "order_id": null,
    });
    let refund = json!({ "id": "rfnd_x", "payment_id": "pay_other", "amount": 5, "receipt": null });
    let bodies = [
        payment_event("payment.captured", &stranger, now()),
        payment_event("payment.captured", &no_order, now()),
        payment_event("payment.failed", &stranger, now()),
        payment_event("invoice.paid", &stranger, now()),
        refund_event("refund.processed", &refund, now()),
        refund_event("refund.failed", &refund, now()),
        dispute_event("disp_1", &stranger, 5, now()),
        b"not json".to_vec(),
        b"{}".to_vec(),
        b"[]".to_vec(),
        Vec::new(),
    ];
    for (i, body) in bodies.iter().enumerate() {
        let outcomes = shop.message(body, &format!("event-{i}")).await.unwrap();
        assert!(outcomes.is_empty(), "{i}");
    }
}

#[tokio::test]
async fn messages_in_the_wrong_order_end_in_the_same_state() {
    let shop = shop().await;
    // The failure of the first try arrives after the success of the second.
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    let failed = shop.fake.pay(&order, "failed");
    let paid = shop.fake.pay(&order, "captured");
    let paid = payment_event("payment.captured", &paid, now());
    let failed = payment_event("payment.failed", &failed, now() - 5);
    shop.message(&paid, "event-1").await.unwrap();
    assert!(shop.message(&failed, "event-2").await.unwrap().is_empty());
    assert_eq!(shop.state(new.payment).await, State::Paid);

    // And in the right order: a failure alone ends nothing, for the buyer may try
    // again in the same window.
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    let failed = payment_event("payment.failed", &shop.fake.pay(&order, "failed"), now());
    let paid = payment_event(
        "payment.captured",
        &shop.fake.pay(&order, "captured"),
        now(),
    );
    assert!(shop.message(&failed, "event-3").await.unwrap().is_empty());
    let known = in_tx!(shop, |tx| find(tx, new.payment)).unwrap();
    assert_eq!(known.state, State::Pending);
    assert_eq!(known.failure.as_deref(), Some("payment_failed"));
    assert_eq!(shop.message(&paid, "event-4").await.unwrap().len(), 1);
}

/// The message has the buyer's email, phone and account. None of it may stay.
#[tokio::test]
async fn nothing_personal_from_a_message_is_kept() {
    let shop = shop().await;
    let (new, _) = shop.paid(1_000).await;
    in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 10))).unwrap();
    shop.refund_round().await;
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    for sql in [
        "SELECT string_agg(row_to_json(t)::text, '') FROM payments.attempt AS t",
        "SELECT string_agg(row_to_json(t)::text, '') FROM payments.hook_event AS t",
        "SELECT string_agg(row_to_json(t)::text, '') FROM payments.refund AS t",
        "SELECT string_agg(row_to_json(t)::text, '') FROM journal.event AS t",
    ] {
        let text: String = sqlx::query_scalar(sql).fetch_one(tx.conn()).await.unwrap();
        for personal in ["asha", "9876543210", "example.test"] {
            assert!(!text.to_lowercase().contains(personal), "{sql}");
        }
    }
}

#[tokio::test]
async fn a_lost_dispute_takes_the_money_back_once() {
    let shop = shop().await;
    let (new, theirs) = shop.paid(1_000).await;
    let body = dispute_event("disp_1", &theirs, 400, now());
    let outcomes = shop.message(&body, "event-1").await.unwrap();
    let news = News::ChargedBack { amount: inr(400) };
    assert_eq!(outcomes[0].news, news);
    assert_eq!(outcomes[0].order, new.order);
    let again = dispute_event("disp_1", &theirs, 400, now() - 1);
    assert!(shop.message(&again, "event-2").await.unwrap().is_empty());
    let too_much = dispute_event("disp_2", &theirs, 1_001, now());
    assert!(shop.message(&too_much, "event-3").await.unwrap().is_empty());
    assert_eq!(shop.balance(Account::Gateway).await, 600);
    assert_eq!(shop.balance(Account::Chargebacks).await, 400);

    // What the bank took cannot go back a second time.
    let known = in_tx!(shop, |tx| find(tx, new.payment)).unwrap();
    assert_eq!(
        (known.charged_back, known.left().unwrap()),
        (inr(400), inr(600))
    );
    let twice = in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 601)));
    assert!(twice.is_err());
    in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 600))).unwrap();
}

#[tokio::test]
async fn a_lost_dispute_stops_a_refund_that_was_not_sent() {
    let shop = shop().await;
    let (new, theirs) = shop.paid(1_000).await;
    in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 300))).unwrap();
    in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 700))).unwrap();
    let body = dispute_event("disp_1", &theirs, 600, now());
    let outcomes = shop.message(&body, "event-1").await.unwrap();
    assert_eq!(outcomes.len(), 2);
    assert!(matches!(outcomes[1].news, News::RefundFailed { amount, .. } if amount == inr(700)));
    shop.refund_round().await;
    assert_eq!(shop.fake.bank.lock().unwrap().refunds.len(), 1);
    let waiting = in_tx!(shop, |tx| unreturned(tx, None)).unwrap();
    let left = Unreturned {
        order: new.order,
        payment: new.payment,
        amount: inr(100),
    };
    assert_eq!(waiting, [left]);
}

/// Lynerrum asks for a day only. A message that was held up for longer, but not past the
/// window, still counts, and only once.
#[tokio::test]
async fn a_late_message_pays_once_after_the_questions_ended() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    shop.owner("UPDATE payments.attempt SET next_check_at = NULL")
        .await;
    let theirs = shop.fake.pay(&order, "captured");
    let body = payment_event("payment.captured", &theirs, now() - 70 * 3600);
    let outcomes = shop.message(&body, "event-1").await.unwrap();
    assert!(matches!(outcomes[0].news, News::Paid { .. }));
    // The same message, and the same payment under a new id and time.
    assert!(shop.message(&body, "event-2").await.unwrap().is_empty());
    let again = payment_event("payment.captured", &theirs, now() - 60 * 3600);
    assert!(shop.message(&again, "event-3").await.unwrap().is_empty());
    assert_eq!(shop.balance(Account::Gateway).await, 1_000);
}

/// The money of its buyers goes on when a shop is shut, until it is deleted.
#[tokio::test]
async fn the_hook_of_a_shut_shop_still_opens() {
    let shop = shop().await;
    let id = shop.a.tenant();
    let hook = async || shop.t.db.resolve_payment_hook(id.0).await.unwrap();
    shop.t.owner.set_active(id, false).await.unwrap();
    assert!(hook().await.is_some());
    shop.owner("UPDATE directory.tenant SET state = 'closing'")
        .await;
    assert!(hook().await.is_some());
    shop.owner("UPDATE tenancy.shop SET erasing = true").await;
    assert!(hook().await.is_none());
}

// ------------------------------------------------------------------ the browser's word

#[tokio::test]
async fn a_browsers_claim_is_checked_with_the_gateway() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    let theirs = shop.fake.pay(&order, "failed");
    let id = theirs["id"].as_str().unwrap();
    let right = fake::sign(fake::SECRET, format!("{order}|{id}").as_bytes());
    let wrong = fake::sign(fake::SECRET, format!("order_other|{id}").as_bytes());
    let claim = |signature| Claimed {
        gateway_payment_id: id,
        signature,
    };
    let refused = in_tx!(shop, |tx| claimed(
        tx,
        &shop.vault,
        new.payment,
        claim(&wrong)
    ));
    assert!(matches!(refused, Err(PaymentError::BadSignature)));

    // Even a right signature pays nothing while the gateway has no money.
    let check = in_tx!(shop, |tx| claimed(
        tx,
        &shop.vault,
        new.payment,
        claim(&right)
    ));
    let check = check.unwrap().unwrap();
    let answer = shop.fake.gateways.look(&check).await;
    let outcomes = in_tx!(shop, |tx| checked(tx, &check, answer)).unwrap();
    assert!(outcomes.is_empty());
    assert_eq!(shop.state(new.payment).await, State::Pending);

    // An approved payment is taken, and then it counts.
    shop.fake.pay(&order, "authorized");
    let answer = shop.fake.gateways.look(&check).await;
    let outcomes = in_tx!(shop, |tx| checked(tx, &check, answer)).unwrap();
    assert_eq!(outcomes.len(), 1);
    let nothing_left = in_tx!(shop, |tx| claimed(
        tx,
        &shop.vault,
        new.payment,
        claim(&right)
    ));
    assert!(nothing_left.unwrap().is_none());
}

// ------------------------------------------------------------------ asking the gateway

#[tokio::test]
async fn a_lost_message_is_made_up_for() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    assert!(shop.check_round().await.is_empty());
    shop.fake.pay(&order, "captured");
    let outcomes = shop.check_round().await;
    assert!(matches!(outcomes[0].news, News::Paid { .. }));
    // Paid payments are not asked about.
    assert!(shop.check_round().await.is_empty());
    assert_eq!(shop.balance(Account::Gateway).await, 1_000);
}

#[tokio::test]
async fn an_unpaid_payment_fails_in_the_end_and_an_unclear_one_is_stuck() {
    let shop = shop().await;
    const AGE: &str = "UPDATE payments.attempt SET created_at = now() - interval '25 hours'";

    let unpaid = payment(Method::Razorpay, 1_000);
    shop.at_gateway(&unpaid).await;
    shop.owner(AGE).await;
    assert_eq!(shop.check_round().await[0].news, News::Failed);
    assert_eq!(shop.state(unpaid.payment).await, State::Failed);
    assert!(shop.difference_kinds().await.is_empty());

    let unclear = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&unclear).await;
    shop.fake.set(|bank| bank.down = true);
    assert!(shop.check_round().await.is_empty());
    shop.owner(AGE).await;
    assert_eq!(shop.check_round().await[0].news, News::Stuck);
    assert_eq!(shop.state(unclear.payment).await, State::Stuck);
    assert_eq!(shop.difference_kinds().await, ["stuck"]);

    // The money may still come, and then the order hears of it.
    shop.fake.set(|bank| bank.down = false);
    let theirs = shop.fake.pay(&order, "captured");
    let body = payment_event("payment.captured", &theirs, now());
    let outcomes = shop.message(&body, "event-1").await.unwrap();
    assert!(matches!(outcomes[0].news, News::Paid { .. }));
}

#[tokio::test]
async fn a_payment_that_never_reached_the_gateway_fails_after_an_hour() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    in_tx!(shop, |tx| start(tx, &shop.vault, &new)).unwrap();
    assert!(shop.check_round().await.is_empty());
    shop.owner("UPDATE payments.attempt SET created_at = now() - interval '61 minutes'")
        .await;
    assert_eq!(shop.check_round().await[0].news, News::Failed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_workers_do_not_take_the_same_work() {
    let shop = shop().await;
    for _ in 0..6 {
        shop.at_gateway(&payment(Method::Razorpay, 100)).await;
    }
    shop.owner("UPDATE payments.attempt SET next_check_at = now()")
        .await;
    let mut one = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
    let mut two = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
    let first = due_checks(&mut one, &shop.vault, 4).await.unwrap();
    let second = due_checks(&mut two, &shop.vault, 4).await.unwrap();
    assert_eq!((first.len(), second.len()), (4, 2));
    assert!(
        first
            .iter()
            .all(|c| second.iter().all(|d| c.payment != d.payment))
    );
}

// ------------------------------------------------------------------ refunds

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_refunds_never_exceed_the_payment() {
    let shop = shop().await;
    let (new, _) = shop.paid(1_000).await;
    let mut tries = JoinSet::new();
    for i in 0..20 {
        let (db, a) = (shop.t.db.clone(), shop.a.clone());
        let wanted = new_refund(new.payment, 90 + i);
        tries.spawn(async move {
            loop {
                let mut tx = db.tenant_tx(&a, "test").await.unwrap();
                match refund(&mut tx, &wanted).await {
                    Ok(_) => {
                        tx.commit().await.unwrap();
                        return wanted.amount.minor();
                    }
                    Err(PaymentError::TooMuch { .. }) => return 0,
                    Err(PaymentError::Db(DbError::Busy)) => {}
                    Err(other) => panic!("{other:?}"),
                }
            }
        });
    }
    let mut granted = 0;
    while let Some(amount) = tries.join_next().await {
        granted += amount.unwrap();
    }
    assert!(granted <= 1_000 && granted > 890, "{granted}");
    while !shop.refund_round().await.is_empty() {}
    let known = in_tx!(shop, |tx| find(tx, new.payment)).unwrap();
    assert_eq!(known.refunded, inr(granted));
    let sent: i64 = {
        let bank = shop.fake.bank.lock().unwrap();
        bank.refunds
            .iter()
            .map(|r| r["amount"].as_i64().unwrap())
            .sum()
    };
    assert_eq!(sent, granted);
    assert_eq!(shop.balance(Account::Gateway).await, 1_000 - granted);
    assert_eq!(shop.t.deadlocks().await, 0);
}

/// T16: the journal says which member of staff asked for the refund.
#[tokio::test]
async fn a_refund_names_who_asked_for_it() {
    let shop = shop().await;
    let (new, _) = shop.paid(1_000).await;
    let staff = Uuid::now_v7();
    let wanted = NewRefund {
        actor: Some(staff),
        ..new_refund(new.payment, 300)
    };
    in_tx!(shop, |tx| refund(tx, &wanted)).unwrap();
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let found = lynerrum_journal::entries(&mut tx, Some(new.order), None, 1).await;
    let entry = &found.unwrap()[0];
    assert_eq!(entry.kind, "refund.requested");
    assert_eq!(entry.data["staff_id"], json!(staff));
    assert_eq!(
        entry.data["amount"],
        json!({ "amount": 300, "currency": "INR" })
    );
}

#[tokio::test]
async fn partial_and_full_refunds_are_told_apart() {
    let shop = shop().await;
    let (new, _) = shop.paid(1_000).await;
    let part = new_refund(new.payment, 300);
    let (queued, outcome) = in_tx!(shop, |tx| refund(tx, &part)).unwrap();
    assert_eq!((queued.state, outcome), (RefundState::Queued, None));
    // The same request again is the same refund, but not with another amount.
    let (again, _) = in_tx!(shop, |tx| refund(tx, &part)).unwrap();
    assert_eq!(again.id, queued.id);
    let other = NewRefund {
        amount: inr(301),
        ..part
    };
    let refused = in_tx!(shop, |tx| refund(tx, &other));
    assert!(matches!(refused, Err(PaymentError::RefundIdUsed)));
    let refused = in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 701)));
    assert!(matches!(refused, Err(PaymentError::TooMuch { left: 700 })));

    let news = News::Refunded {
        refund: part.refund,
        amount: inr(300),
        total: inr(300),
        full: false,
    };
    assert_eq!(shop.refund_round().await[0].news, news);
    let rest = new_refund(new.payment, 700);
    in_tx!(shop, |tx| refund(tx, &rest)).unwrap();
    let news = News::Refunded {
        refund: rest.refund,
        amount: inr(700),
        total: inr(1_000),
        full: true,
    };
    assert_eq!(shop.refund_round().await[0].news, news);
    assert_eq!(shop.balance(Account::Gateway).await, 0);
}

/// T4 at the gateway: the answer is lost, so Lynerrum asks again, and pays once.
#[tokio::test]
async fn a_refund_whose_answer_was_lost_is_paid_once() {
    let shop = shop().await;
    let (new, _) = shop.paid(1_000).await;
    in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 1_000))).unwrap();
    shop.fake.set(|bank| bank.lose_answers = true);
    assert!(shop.refund_round().await.is_empty());
    // Now the gateway has even forgotten that it is the same request, and refuses a
    // second full refund. Lynerrum looks and finds the first.
    shop.fake.set(|bank| {
        bank.lose_answers = false;
        bank.forgetful = true;
    });
    let outcomes = shop.refund_round().await;
    assert!(matches!(
        outcomes[0].news,
        News::Refunded { full: true, .. }
    ));
    assert_eq!(shop.fake.bank.lock().unwrap().refunds.len(), 1);
    assert!(shop.refund_round().await.is_empty());
    assert_eq!(shop.balance(Account::Gateway).await, 0);
}

#[tokio::test]
async fn a_refund_is_tried_again_and_given_up_only_on_clear_refusals() {
    let shop = shop().await;
    let (new, _) = shop.paid(1_000).await;
    let wanted = new_refund(new.payment, 1_000);
    in_tx!(shop, |tx| refund(tx, &wanted)).unwrap();
    shop.fake.set(|bank| bank.down = true);
    for _ in 0..13 {
        assert!(shop.refund_round().await.is_empty());
    }
    let known = in_tx!(shop, |tx| refunds(tx, new.payment)).unwrap();
    assert_eq!(known[0].state, RefundState::Queued);
    assert_eq!(shop.difference_kinds().await, ["refund"]);

    shop.fake.set(|bank| {
        bank.down = false;
        bank.refuse_refunds = true;
    });
    let mut outcomes = Vec::new();
    for _ in 0..8 {
        assert!(outcomes.is_empty());
        outcomes = shop.refund_round().await;
    }
    let news = News::RefundFailed {
        refund: wanted.refund,
        amount: inr(1_000),
    };
    assert_eq!(outcomes[0].news, news);
    let known = in_tx!(shop, |tx| refunds(tx, new.payment)).unwrap();
    assert_eq!(known[0].failure.as_deref(), Some("insufficient_balance"));

    // The amount is free again for another refund.
    shop.fake.set(|bank| bank.refuse_refunds = false);
    in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 1_000))).unwrap();
    let outcomes = shop.refund_round().await;
    assert!(matches!(
        outcomes[0].news,
        News::Refunded { full: true, .. }
    ));
}

/// The gateway accepts a refund and finishes it days later, by message or by asking.
#[tokio::test]
async fn a_slow_refund_is_done_when_the_gateway_says_so() {
    let shop = shop().await;
    let (new, _) = shop.paid(1_000).await;
    shop.fake.set(|bank| bank.refund_status = Some("pending"));
    for amount in [400, 600] {
        in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, amount))).unwrap();
    }
    assert!(shop.refund_round().await.is_empty());
    assert_eq!(shop.balance(Account::Gateway).await, 1_000);

    let first = shop.fake.bank.lock().unwrap().refunds[0].clone();
    let body = refund_event("refund.processed", &first, now());
    assert_eq!(shop.message(&body, "event-1").await.unwrap().len(), 1);
    // A late "failed" about the same refund changes nothing.
    let body = refund_event("refund.failed", &first, now());
    assert!(shop.message(&body, "event-2").await.unwrap().is_empty());

    shop.fake
        .set(|bank| bank.refunds[1]["status"] = json!("processed"));
    let outcomes = shop.refund_round().await;
    assert!(matches!(
        outcomes[0].news,
        News::Refunded { full: true, .. }
    ));
    assert_eq!(shop.fake.bank.lock().unwrap().refunds.len(), 2);
    assert_eq!(shop.balance(Account::Gateway).await, 0);
}

/// The money came after the order had ended, and the order cannot be fulfilled.
#[tokio::test]
async fn money_that_comes_too_late_goes_back() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    assert!(in_tx!(shop, |tx| abandon(tx, new.payment)).unwrap());
    assert!(!in_tx!(shop, |tx| abandon(tx, new.payment)).unwrap());
    assert_eq!(shop.state(new.payment).await, State::Abandoned);

    let theirs = shop.fake.pay(&order, "captured");
    let body = payment_event("payment.captured", &theirs, now());
    let outcomes = shop.message(&body, "event-1").await.unwrap();
    assert!(matches!(outcomes[0].news, News::Paid { .. }));
    // The orders module finds no stock.
    for _ in 0..2 {
        in_tx!(shop, |tx| refund_unplaceable(tx, new.payment)).unwrap();
    }
    let outcomes = shop.refund_round().await;
    assert!(matches!(
        outcomes[0].news,
        News::Refunded { full: true, .. }
    ));
    assert_eq!(
        in_tx!(shop, |tx| refunds(tx, new.payment)).unwrap().len(),
        1
    );
    assert_eq!(shop.balance(Account::Gateway).await, 0);
    assert_eq!(shop.balance(Account::Receivable).await, 0);
}

/// T4: two attempts for one order are both paid. One pays the order; the other goes
/// back by itself, and the order hears only of the first.
#[tokio::test]
async fn a_second_payment_for_a_paid_order_goes_back() {
    let shop = shop().await;
    let first = payment(Method::Razorpay, 1_000);
    let first_order = shop.at_gateway(&first).await;
    in_tx!(shop, |tx| abandon(tx, first.payment)).unwrap();
    let second = NewPayment {
        payment: Uuid::now_v7(),
        ..first
    };
    let second_order = shop.at_gateway(&second).await;
    for (i, order) in [&second_order, &first_order].into_iter().enumerate() {
        let theirs = shop.fake.pay(order, "captured");
        let body = payment_event("payment.captured", &theirs, now());
        let outcomes = shop.message(&body, &format!("event-{i}")).await.unwrap();
        assert_eq!(outcomes.len(), usize::from(i == 0));
    }
    assert!(shop.refund_round().await.is_empty());
    let known = in_tx!(shop, |tx| find(tx, first.payment)).unwrap();
    assert_eq!(known.refunded, inr(1_000));
    let known = in_tx!(shop, |tx| find(tx, second.payment)).unwrap();
    assert_eq!(known.refunded, inr(0));
    assert_eq!(shop.balance(Account::Gateway).await, 1_000);
}

/// The gateway takes money twice for the same attempt.
#[tokio::test]
async fn a_second_charge_for_one_attempt_goes_back() {
    let shop = shop().await;
    let new = payment(Method::Razorpay, 1_000);
    let order = shop.at_gateway(&new).await;
    for i in 0..2 {
        let theirs = shop.fake.pay(&order, "captured");
        for event in ["payment.captured", "order.paid"] {
            let body = payment_event(event, &theirs, now());
            shop.message(&body, &format!("{event}-{i}")).await.unwrap();
        }
    }
    assert_eq!(shop.balance(Account::Gateway).await, 2_000);
    assert!(shop.refund_round().await.is_empty());
    assert_eq!(shop.balance(Account::Gateway).await, 1_000);
    assert_eq!(shop.fake.bank.lock().unwrap().refunds.len(), 1);
}

#[tokio::test]
async fn money_by_hand_is_received_and_returned_by_hand() {
    let shop = shop().await;
    let new = payment(Method::Cod, 1_000);
    let next = in_tx!(shop, |tx| start(tx, &shop.vault, &new)).unwrap();
    assert!(matches!(next, Next::Nothing));
    let refused = in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 1)));
    assert!(matches!(refused, Err(PaymentError::WrongState)));
    let paid = in_tx!(shop, |tx| received(tx, new.payment)).unwrap();
    assert!(matches!(paid.unwrap().news, News::Paid { .. }));
    assert_eq!(in_tx!(shop, |tx| received(tx, new.payment)).unwrap(), None);
    assert_eq!(shop.balance(Account::Cash).await, 1_000);
    let (done, outcome) = in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 250))).unwrap();
    assert_eq!(done.state, RefundState::Done);
    assert!(matches!(
        outcome.unwrap().news,
        News::Refunded { full: false, .. }
    ));
    assert_eq!(shop.balance(Account::Cash).await, 750);
}

// ------------------------------------------------------------------ outcomes

#[tokio::test]
async fn a_reaction_and_its_outcome_stand_or_fall_together() {
    let shop = shop().await;
    let new = payment(Method::Test, 500);
    in_tx!(shop, |tx| start(tx, &shop.vault, &new)).unwrap();

    // The reaction fails after it has written something. The payment stands, the
    // reaction does not.
    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let paid = test_outcome(&mut tx, new.payment, true)
        .await
        .unwrap()
        .unwrap();
    let write = "INSERT INTO platform.setting (tenant_id, key, value) VALUES ($1, $2, '1')";
    let tenant = shop.a.tenant().0;
    let handled = handle(&mut tx, &paid, async |tx| {
        let one = sqlx::query(write).bind(tenant).bind("one");
        one.execute(tx.conn()).await.unwrap();
        // Even an error inside the database does not spoil the payment.
        let bad = sqlx::query("SELECT 1 / 0").execute(tx.conn()).await;
        bad.map(|_| ()).map_err(|_| "no stock")
    })
    .await
    .unwrap();
    assert_eq!(handled, Handled::Failed("no stock"));
    tx.commit().await.unwrap();
    assert_eq!(shop.state(new.payment).await, State::Paid);

    // It waits a little, and then the worker finds it.
    assert!(in_tx!(shop, |tx| pending(tx, 10)).unwrap().is_empty());
    shop.owner("UPDATE payments.outcome SET next_try_at = now()")
        .await;
    let mut tx = shop.t.worker.tenant_tx(&shop.a, "test").await.unwrap();
    let waiting = pending(&mut tx, 10).await.unwrap();
    assert_eq!(waiting, std::slice::from_ref(&paid));
    let handled = handle(&mut tx, &paid, async |_| Ok::<_, ()>(())).await;
    assert_eq!(handled.unwrap(), Handled::Done);
    tx.commit().await.unwrap();
    assert!(in_tx!(shop, |tx| pending(tx, 10)).unwrap().is_empty());
    let again = in_tx!(shop, |tx| handle(tx, &paid, async |_| Err("twice"))).unwrap();
    assert_eq!(again, Handled::NotNow);

    let mut tx = shop.t.db.tenant_tx(&shop.a, "test").await.unwrap();
    let written: i64 = sqlx::query_scalar("SELECT count(*) FROM platform.setting")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    assert_eq!(written, 0);
}

#[tokio::test]
async fn outcomes_of_an_order_are_handled_in_order() {
    let shop = shop().await;
    let new = payment(Method::Cod, 500);
    in_tx!(shop, |tx| start(tx, &shop.vault, &new)).unwrap();
    let paid = in_tx!(shop, |tx| received(tx, new.payment))
        .unwrap()
        .unwrap();
    let (_, back) = in_tx!(shop, |tx| refund(tx, &new_refund(new.payment, 500))).unwrap();
    let back = back.unwrap();
    let early = in_tx!(shop, |tx| handle(tx, &back, async |_| Ok::<_, ()>(()))).unwrap();
    assert_eq!(early, Handled::NotNow);
    for expected in [paid, back] {
        let waiting = in_tx!(shop, |tx| pending(tx, 10)).unwrap();
        assert_eq!(waiting, [expected]);
        let first = &waiting[0];
        let handled = in_tx!(shop, |tx| handle(tx, first, async |_| Ok::<_, ()>(()))).unwrap();
        assert_eq!(handled, Handled::Done);
    }
}
