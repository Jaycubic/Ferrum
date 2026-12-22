// SPDX-License-Identifier: AGPL-3.0-only
//! Many buyers at the same moment. Each test also proves that nobody waited in a
//! circle.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::sync::Arc;

use ferrum_orders::{Decision, OrderError, OrderState, PaymentState};
use ferrum_payments::Method;
use support::{Shop, inr, is_answer};
use tokio::task::JoinSet;
use uuid::Uuid;

/// T3: exactly as many orders as units, and no unit sold twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hundred_buyers_and_ten_units() {
    let shop = Arc::new(Shop::new().await);
    let shirt = shop.item("shirt", 11_800, 1, 10).await;
    let mut buyers = JoinSet::new();
    for _ in 0..100 {
        let shop = Arc::clone(&shop);
        buyers.spawn(async move { shop.place(&shop.order(&[(shirt, 1)], Method::Cod)).await });
    }
    let (mut won, mut lost) = (0, 0);
    while let Some(result) = buyers.join_next().await {
        match result.unwrap() {
            Ok(_) => won += 1,
            Err(OrderError::OutOfStock { .. }) => lost += 1,
            Err(other) => panic!("{other:?}"),
        }
    }
    assert_eq!((won, lost), (10, 90));
    assert_eq!(shop.units(shirt).await, (0, 0, 10));
    assert_eq!(shop.count("SELECT count(*) FROM orders.head").await, 10);
    let Ok(shop) = Arc::try_unwrap(shop) else {
        panic!("still in use")
    };
    assert_eq!(shop.t.deadlocks().await, 0);
}

/// Two products in opposite orders, which is how circles come to be.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn carts_in_opposite_orders_never_block_each_other() {
    let shop = Arc::new(Shop::new().await);
    let a = shop.item("aaa", 1_000, 1, 500).await;
    let b = shop.item("bbb", 1_000, 1, 500).await;
    shop.coupon("TEN", 1_000, None).await;
    let mut buyers = JoinSet::new();
    for n in 0..40 {
        let shop = Arc::clone(&shop);
        buyers.spawn(async move {
            let lines = if n % 2 == 0 {
                [(a, 1), (b, 2)]
            } else {
                [(b, 2), (a, 1)]
            };
            let mut order = shop.order(&lines, Method::Cod);
            order.coupon = Some("TEN".into());
            let placed = shop.place(&order).await.unwrap();
            if n % 4 < 2 {
                shop.cancel(placed.order).await.unwrap();
            }
        });
    }
    while let Some(result) = buyers.join_next().await {
        result.unwrap();
    }
    assert_eq!(shop.units(a).await, (480, 0, 20));
    assert_eq!(shop.units(b).await, (460, 0, 40));
    shop.balances().await;
    let Ok(shop) = Arc::try_unwrap(shop) else {
        panic!("still in use")
    };
    assert_eq!(shop.t.deadlocks().await, 0);
}

/// T3: a coupon with three uses gives three discounts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_coupon_is_not_used_too_often() {
    let shop = Arc::new(Shop::new().await);
    let shirt = shop.item("shirt", 11_800, 1, 100).await;
    shop.coupon("THREE", 1_000, Some(3)).await;
    let mut buyers = JoinSet::new();
    for _ in 0..30 {
        let shop = Arc::clone(&shop);
        buyers.spawn(async move {
            let mut order = shop.order(&[(shirt, 1)], Method::Cod);
            order.coupon = Some("THREE".into());
            shop.place(&order).await
        });
    }
    let mut won = 0;
    while let Some(result) = buyers.join_next().await {
        match result.unwrap() {
            Ok(_) => won += 1,
            Err(error) => assert!(error.is_coupon(), "{error:?}"),
        }
    }
    assert_eq!(won, 3);
    assert_eq!(shop.units(shirt).await, (97, 0, 3));
}

/// Numbers without a gap, though every third transaction is thrown away.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hundred_invoices_at_once_have_no_gap() {
    let shop = Arc::new(Shop::new().await);
    let shirt = shop.item("shirt", 11_800, 1, 500).await;
    let mut buyers = JoinSet::new();
    for n in 0..150 {
        let shop = Arc::clone(&shop);
        buyers.spawn(async move {
            let order = shop.order(&[(shirt, 1)], Method::Cod);
            if n % 3 == 0 {
                let mut tx = shop.tx().await;
                let rules = ferrum_orders::ask(&mut tx, &shop.vault, &order)
                    .await
                    .unwrap();
                drop(tx);
                if let Ok(mut tx) = shop.t.db.tenant_tx(&shop.a, "test").await {
                    // It has its number, and then something goes wrong.
                    let _ = ferrum_orders::place(&mut tx, &shop.vault, &order, &rules).await;
                }
            } else {
                shop.place(&order).await.unwrap();
            }
        });
    }
    while let Some(result) = buyers.join_next().await {
        result.unwrap();
    }
    let mut tx = shop.tx().await;
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT seq, number FROM orders.invoice ORDER BY seq")
            .fetch_all(tx.conn())
            .await
            .unwrap();
    let seqs: Vec<i64> = rows.iter().map(|(seq, _)| *seq).collect();
    assert_eq!(seqs, (1..=100).collect::<Vec<_>>());
    let numbers: BTreeSet<&String> = rows.iter().map(|(_, number)| number).collect();
    assert_eq!(numbers.len(), 100);
    assert!(numbers.iter().all(|number| number.len() <= 16));
}

/// The same order id twice is the same order: the second fails, whatever happens.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_payment_makes_one_sale() {
    let shop = Arc::new(Shop::new().await);
    let shirt = shop.item("shirt", 11_800, 1, 10).await;
    let placed = shop
        .place(&shop.order(&[(shirt, 1)], Method::Test))
        .await
        .unwrap();
    let mut messages = JoinSet::new();
    for _ in 0..20 {
        let shop = Arc::clone(&shop);
        messages.spawn(async move {
            for _ in 0..30 {
                let Ok(mut tx) = shop.t.db.tenant_tx(&shop.a, "test").await else {
                    continue;
                };
                let Ok(outcome) =
                    ferrum_payments::test_outcome(&mut tx, placed.payment, true).await
                else {
                    continue;
                };
                let outcomes: Vec<_> = outcome.into_iter().collect();
                if ferrum_orders::react(&mut tx, &shop.vault, &outcomes)
                    .await
                    .is_ok()
                    && tx.commit().await.is_ok()
                {
                    return;
                }
            }
            panic!("still busy");
        });
    }
    while let Some(result) = messages.join_next().await {
        result.unwrap();
    }
    shop.settle().await;
    shop.must_be(placed.order, OrderState::Paid, PaymentState::Paid)
        .await;
    assert_eq!(shop.units(shirt).await, (9, 0, 1));
    assert_eq!(shop.count("SELECT count(*) FROM orders.invoice").await, 1);
}

/// Staff cancel, refund and dispatch the same order at the same moment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_one_of_cancel_and_dispatch_wins() {
    let shop = Arc::new(Shop::new().await);
    let shirt = shop.item("shirt", 11_800, 1, 50).await;
    for _ in 0..8 {
        let placed = shop.paid(&[(shirt, 1)]).await;
        let id = placed.order;
        let (one, two, three) = (Arc::clone(&shop), Arc::clone(&shop), Arc::clone(&shop));
        let (cancelled, sent, refunded) = tokio::join!(
            tokio::spawn(async move { one.cancel(id).await }),
            tokio::spawn(async move { two.dispatch(id, &[(shirt, 1)]).await }),
            tokio::spawn(async move { three.refund(id, 15_800, false).await }),
        );
        let (cancelled, sent, refunded) = (cancelled.unwrap(), sent.unwrap(), refunded.unwrap());
        for error in [
            cancelled.as_ref().err(),
            sent.as_ref().err(),
            refunded.as_ref().err(),
        ] {
            assert!(error.is_none_or(is_answer), "{error:?}");
        }
        assert!(!(cancelled.is_ok() && sent.is_ok()));
        assert!(!(cancelled.is_ok() && refunded.is_ok()));
        shop.settle().await;
        assert!(shop.view(id).await.refunded.minor() <= 15_800);
    }
    shop.balances().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_return_is_received_once() {
    let shop = Arc::new(Shop::new().await);
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let placed = shop.paid(&[(shirt, 1)]).await;
    let parcel = shop.dispatch(placed.order, &[(shirt, 1)]).await.unwrap();
    shop.deliver(placed.order, parcel).await.unwrap();
    let id = shop
        .ask_return(placed.order, &[(shirt, 1)], false)
        .await
        .unwrap();
    shop.decide(id, Decision::Approve).await.unwrap();
    for decision in [
        Decision::Receive { restock: true },
        Decision::Refund {
            amount: Some(inr(5_000)),
            staff: None,
        },
    ] {
        let mut clicks = JoinSet::new();
        for _ in 0..10 {
            let shop = Arc::clone(&shop);
            clicks.spawn(async move { shop.decide(id, decision).await });
        }
        let mut done = 0;
        while let Some(result) = clicks.join_next().await {
            match result.unwrap() {
                Ok(()) => done += 1,
                Err(OrderError::WrongState(_)) => {}
                Err(other) => panic!("{other:?}"),
            }
        }
        assert_eq!(done, 1);
    }
    shop.settle().await;
    assert_eq!(shop.units(shirt).await, (5, 0, 0));
    assert_eq!(shop.view(placed.order).await.refunded, inr(5_000));
}

/// Time runs out at the same moment as the money comes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn payment_and_expiry_at_once_end_well() {
    let shop = Arc::new(Shop::new().await);
    let shirt = shop.item("shirt", 11_800, 1, 50).await;
    let mut ids: Vec<Uuid> = Vec::new();
    for _ in 0..10 {
        let placed = shop
            .place(&shop.order(&[(shirt, 1)], Method::Test))
            .await
            .unwrap();
        ids.push(placed.order);
        shop.time_passes(false).await;
        let (one, two) = (Arc::clone(&shop), Arc::clone(&shop));
        let (paid, ended) = tokio::join!(
            tokio::spawn(async move { one.pays(placed.payment, true).await }),
            tokio::spawn(async move { two.expire_all().await }),
        );
        paid.unwrap();
        ended.unwrap();
    }
    shop.settle().await;
    for id in ids {
        // There is enough stock, so the buyer always gets the goods.
        shop.must_be(id, OrderState::Paid, PaymentState::Paid).await;
    }
    assert_eq!(shop.units(shirt).await, (40, 0, 10));
}

/// An endless rule of the shop, which Ferrum stops only when its time is over.
fn endless() -> Vec<u8> {
    wat::parse_str(
        r#"(module (memory (export "memory") 2)
            (func (export "ferrum_alloc") (param i32) (result i32) i32.const 65536)
            (func (export "ferrum_run_v1") (param i32 i32) (result i64)
                (loop $again (br $again)) i64.const 0))"#,
    )
    .unwrap()
}

/// While one buyer's rules still run, and their transaction is open, others buy the
/// same product with the same coupon.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_extension_holds_up_nobody_else() {
    use ferrum_extensions::{Hook, NewExtension, check, create, update};

    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 10).await;
    shop.coupon("TEN", 1_000, Some(5)).await;
    for hook in [Hook::Discount, Hook::Shipping] {
        let module = check(endless()).await.unwrap();
        let mut tx = shop.tx().await;
        let new = NewExtension {
            name: hook.as_str(),
            hook,
            on_error: None,
        };
        let added = create(&mut tx, &new, &module).await.unwrap();
        update(&mut tx, added.id, true, None).await.unwrap();
        tx.commit().await.unwrap();
    }
    let mut order = shop.order(&[(shirt, 1)], Method::Cod);
    order.coupon = Some("TEN".into());
    let mut slow = shop.tx().await;
    ferrum_orders::ask(&mut slow, &shop.vault, &order)
        .await
        .unwrap();
    for _ in 0..3 {
        let mut other = shop.order(&[(shirt, 1)], Method::Cod);
        other.coupon = Some("TEN".into());
        let mut tx = shop.tx().await;
        let rules = ferrum_orders::ask(&mut tx, &shop.vault, &other)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        // Not `Busy`: with a lock in the way this would fail after two seconds.
        let started = std::time::Instant::now();
        let mut tx = shop.tx().await;
        ferrum_orders::place(&mut tx, &shop.vault, &other, &rules)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
    drop(slow);
}

/// An answer of the rules counts only for the prices it was given for.
#[tokio::test]
async fn old_answers_of_the_rules_do_not_count() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 10).await;
    let mut order = shop.order(&[(shirt, 1)], Method::Cod);
    let mut tx = shop.tx().await;
    let rules = ferrum_orders::ask(&mut tx, &shop.vault, &order)
        .await
        .unwrap();
    order.lines[0].quantity = 2;
    let placed = ferrum_orders::place(&mut tx, &shop.vault, &order, &rules).await;
    assert!(matches!(placed, Err(OrderError::AskAgain)));
}
