// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{Db, DbError, TenantScope};
use lynerrum_kernel::{HoldId, LocationId, Qty, VariantId};
use lynerrum_stock::{
    Level, Line, StockError, claim, expire_due, level, receive, release, reserve,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use tokio::task::JoinSet;
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(600);

fn line(variant: VariantId, location: LocationId, qty: u32) -> Line {
    Line {
        variant,
        location,
        qty: Qty::new(qty).unwrap(),
    }
}

async fn stock(t: &TestDb, scope: &TenantScope, qty: u32) -> (VariantId, LocationId) {
    let (v, l) = (VariantId(Uuid::now_v7()), LocationId(Uuid::now_v7()));
    let mut tx = t.db.tenant_tx(scope, "test").await.unwrap();
    receive(&mut tx, line(v, l, qty)).await.unwrap();
    tx.commit().await.unwrap();
    (v, l)
}

/// Does the work in a transaction of its own, and again if told to try later, as a
/// caller would. A deadlock looks the same here, so tests about lock order also
/// check [`TestDb::deadlocks`].
macro_rules! with_retry {
    ($db:expr, $scope:expr, |$tx:ident| $work:expr) => {{
        let mut attempts = 0;
        loop {
            attempts += 1;
            assert!(attempts <= 30, "still busy after 30 attempts");
            let Ok(mut open) = $db.tenant_tx($scope, "test").await else {
                continue;
            };
            let $tx = &mut open;
            match $work.await {
                Err(StockError::Db(DbError::Busy)) => {}
                Err(error) => break Err(error),
                Ok(done) => {
                    open.commit().await.unwrap();
                    break Ok(done);
                }
            }
        }
    }};
}

async fn buy(
    db: &Db,
    scope: &TenantScope,
    lines: &[Line],
    ttl: Duration,
) -> Result<HoldId, StockError> {
    with_retry!(db, scope, |tx| reserve(tx, lines, ttl))
}

async fn level_of(db: &Db, scope: &TenantScope, v: VariantId, l: LocationId) -> Level {
    let mut tx = db.tenant_tx(scope, "test").await.unwrap();
    level(&mut tx, v, l).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_hundred_buyers_hundred_units() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let (v, l) = stock(&t, &a, 100).await;
    let mut buyers = JoinSet::new();
    for _ in 0..200 {
        let (db, a) = (t.db.clone(), a.clone());
        buyers.spawn(async move { buy(&db, &a, &[line(v, l, 1)], TTL).await });
    }
    let (mut won, mut lost) = (0, 0);
    while let Some(result) = buyers.join_next().await {
        match result.unwrap() {
            Ok(_) => won += 1,
            Err(StockError::OutOfStock { .. }) => lost += 1,
            Err(other) => panic!("{other:?}"),
        }
    }
    assert_eq!((won, lost), (100, 100));
    let after = level_of(&t.db, &a, v, l).await;
    assert_eq!((after.available, after.held), (0, 100));
    assert_eq!(t.deadlocks().await, 0);
}

/// One buyer holds the last unit in an open transaction. The next must wait for the
/// true answer: this one gives the unit back.
async fn second_buyer_waits(t: &TestDb, a: &TenantScope, v: VariantId, l: LocationId, qty: u32) {
    let mut first = t.db.tenant_tx(a, "test").await.unwrap();
    reserve(&mut first, &[line(v, l, qty)], TTL).await.unwrap();

    let second = {
        let (db, a) = (t.db.clone(), a.clone());
        tokio::spawn(async move { buy(&db, &a, &[line(v, l, qty)], TTL).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!second.is_finished(), "the second buyer must wait");
    drop(first);
    second.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn busy_last_unit_is_not_empty() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;

    // Nothing sold yet: the units are still a number in the pool.
    let (v, l) = stock(&t, &a, 1).await;
    second_buyer_waits(&t, &a, v, l, 1).await;

    // The units are rows already, and the last ones are locked.
    let (v, l) = stock(&t, &a, 4).await;
    buy(&t.db, &a, &[line(v, l, 1)], TTL).await.unwrap();
    second_buyer_waits(&t, &a, v, l, 3).await;
}

/// While a buyer waits for the last locked unit, another one becomes free.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_unit_freed_while_waiting_is_found() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let (v, l) = stock(&t, &a, 2).await;
    let earlier = buy(&t.db, &a, &[line(v, l, 1)], TTL).await.unwrap();
    let mut other = t.db.tenant_tx(&a, "test").await.unwrap();
    reserve(&mut other, &[line(v, l, 1)], TTL).await.unwrap();

    let (db, scope) = (t.db.clone(), a.clone());
    let waiting = tokio::spawn(async move { buy(&db, &scope, &[line(v, l, 1)], TTL).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    with_retry!(t.db, &a, |tx| release(tx, earlier)).unwrap();
    other.commit().await.unwrap();

    waiting.await.unwrap().unwrap();
    let after = level_of(&t.db, &a, v, l).await;
    assert_eq!((after.available, after.held), (0, 2));
}

/// Small and wholesale buyers of one product, with holds given back meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mixed_quantities_do_not_deadlock() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let one = stock(&t, &a, 30_000).await;
    let two = stock(&t, &a, 60_000).await;
    let mut buyers = JoinSet::new();
    for i in 0..200u32 {
        let (db, a) = (t.db.clone(), a.clone());
        let qty = [1, 7, 60, 250][i as usize % 4];
        let cart = [line(one.0, one.1, qty), line(two.0, two.1, 251 - qty)];
        buyers.spawn(async move {
            let hold = buy(&db, &a, &cart, TTL).await.unwrap();
            if i % 3 == 0 {
                with_retry!(db, &a, |tx| claim(tx, hold)).unwrap();
            } else {
                with_retry!(db, &a, |tx| release(tx, hold)).unwrap();
            }
            if i % 3 == 0 { i64::from(qty) } else { 0 }
        });
    }
    let sold: i64 = buyers.join_all().await.iter().sum();
    let after = level_of(&t.db, &a, one.0, one.1).await;
    assert_eq!((after.held, after.sold), (0, sold));
    assert_eq!(after.available, 30_000 - sold);
    assert_eq!(t.deadlocks().await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opposite_carts_do_not_deadlock() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let one = stock(&t, &a, 1_000).await;
    let two = stock(&t, &a, 1_000).await;
    let mut buyers = JoinSet::new();
    for i in 0..200 {
        let (db, a) = (t.db.clone(), a.clone());
        let mut cart = vec![line(one.0, one.1, 1), line(two.0, two.1, 1)];
        if i % 2 == 0 {
            cart.reverse();
        }
        buyers.spawn(async move { buy(&db, &a, &cart, TTL).await });
    }
    while let Some(result) = buyers.join_next().await {
        result.unwrap().unwrap();
    }
    for (v, l) in [one, two] {
        assert_eq!(level_of(&t.db, &a, v, l).await.held, 200);
    }
    assert_eq!(t.deadlocks().await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claim_and_expiry_have_one_winner() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let (v, l) = stock(&t, &a, 100).await;
    let ttl = Duration::from_millis(400);
    let mut claims = JoinSet::new();
    for i in 0..50 {
        let hold = buy(&t.db, &a, &[line(v, l, 2)], ttl).await.unwrap();
        let (db, a) = (t.db.clone(), a.clone());
        claims.spawn(async move {
            // Spread around the moment each hold expires.
            tokio::time::sleep(Duration::from_millis(375 + i)).await;
            match with_retry!(db, &a, |tx| claim(tx, hold)) {
                Ok(()) => 2,
                Err(StockError::HoldExpired) => 0,
                Err(other) => panic!("{other:?}"),
            }
        });
    }
    let expiry = {
        let (worker, a) = (t.worker.clone(), a.clone());
        tokio::spawn(async move {
            for _ in 0..200 {
                let mut tx = worker.tenant_tx(&a, "test").await.unwrap();
                expire_due(&mut tx, 7).await.unwrap();
                tx.commit().await.unwrap();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    };
    let mut claimed = 0;
    while let Some(units) = claims.join_next().await {
        claimed += units.unwrap();
    }
    expiry.await.unwrap();

    let after = level_of(&t.db, &a, v, l).await;
    assert_eq!(after.sold, claimed);
    assert_eq!(after.held, 0);
    assert_eq!(after.sold + after.available, after.received);
    assert_eq!(t.deadlocks().await, 0);
}

#[derive(Clone, Debug)]
enum Op {
    Receive(usize, u32),
    /// Lines, and whether the hold is already past its time.
    Reserve(Vec<(usize, u32)>, bool),
    Claim(usize),
    Release(usize),
    Expire,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Held,
    Claimed,
    Released,
    Expired,
}

struct ModelHold {
    id: HoldId,
    lines: Vec<(usize, i64)>,
    late: bool,
    state: State,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        2 => (0usize..3, prop_oneof![1u32..40, 1u32..1_500])
            .prop_map(|(p, q)| Op::Receive(p, q)),
        4 => (
            prop::collection::vec((0usize..3, prop_oneof![3 => 1u32..12, 1 => 1u32..400]), 1..4),
            prop::bool::weighted(0.3),
        )
            .prop_map(|(lines, late)| Op::Reserve(lines, late)),
        2 => (0usize..20).prop_map(Op::Claim),
        2 => (0usize..20).prop_map(Op::Release),
        1 => Just(Op::Expire),
    ]
}

/// Runs the same operations here and in a plain in-memory model.
async fn agrees_with_model(t: &TestDb, scope: &TenantScope, ops: Vec<Op>) {
    let l = LocationId(Uuid::now_v7());
    let products = [(); 3].map(|()| VariantId(Uuid::now_v7()));
    let mut model = [Level {
        received: 0,
        available: 0,
        held: 0,
        sold: 0,
    }; 3];
    let mut holds: Vec<ModelHold> = Vec::new();

    for op in ops {
        let mut tx = t.db.tenant_tx(scope, "test").await.unwrap();
        match op {
            Op::Receive(p, q) => {
                receive(&mut tx, line(products[p], l, q)).await.unwrap();
                tx.commit().await.unwrap();
                model[p].received += i64::from(q);
                model[p].available += i64::from(q);
            }
            Op::Reserve(lines, late) => {
                let cart: Vec<Line> = lines
                    .iter()
                    .map(|&(p, q)| line(products[p], l, q))
                    .collect();
                let mut wanted = [0i64; 3];
                for &(p, q) in &lines {
                    wanted[p] += i64::from(q);
                }
                let enough = (0..3).all(|p| wanted[p] <= model[p].available);
                let ttl = if late { Duration::ZERO } else { TTL };
                match reserve(&mut tx, &cart, ttl).await {
                    Ok(id) => {
                        assert!(enough, "sold more than there is");
                        tx.commit().await.unwrap();
                        let mut taken = Vec::new();
                        for p in 0..3 {
                            model[p].available -= wanted[p];
                            model[p].held += wanted[p];
                            taken.push((p, wanted[p]));
                        }
                        holds.push(ModelHold {
                            id,
                            lines: taken,
                            late,
                            state: State::Held,
                        });
                    }
                    Err(StockError::OutOfStock { .. }) => assert!(!enough, "refused a good cart"),
                    Err(other) => panic!("{other:?}"),
                }
            }
            Op::Claim(i) => {
                let Some(hold) = holds.get_mut(i) else {
                    continue;
                };
                let result = claim(&mut tx, hold.id).await;
                match hold.state {
                    State::Held if !hold.late => {
                        result.unwrap();
                        tx.commit().await.unwrap();
                        hold.state = State::Claimed;
                        for &(p, q) in &hold.lines {
                            model[p].held -= q;
                            model[p].sold += q;
                        }
                    }
                    State::Claimed => result.unwrap(),
                    State::Held | State::Expired => {
                        assert!(matches!(result, Err(StockError::HoldExpired)));
                    }
                    State::Released => assert!(matches!(result, Err(StockError::HoldClosed))),
                }
            }
            Op::Release(i) => {
                let Some(hold) = holds.get_mut(i) else {
                    continue;
                };
                let result = release(&mut tx, hold.id).await;
                match hold.state {
                    State::Held => {
                        result.unwrap();
                        tx.commit().await.unwrap();
                        hold.state = State::Released;
                        for &(p, q) in &hold.lines {
                            model[p].held -= q;
                            model[p].available += q;
                        }
                    }
                    State::Released | State::Expired => result.unwrap(),
                    State::Claimed => assert!(matches!(result, Err(StockError::HoldClosed))),
                }
            }
            Op::Expire => {
                let done = expire_due(&mut tx, 1_000).await.unwrap();
                tx.commit().await.unwrap();
                let mut due = 0;
                for hold in holds
                    .iter_mut()
                    .filter(|h| h.late && h.state == State::Held)
                {
                    due += 1;
                    hold.state = State::Expired;
                    for &(p, q) in &hold.lines {
                        model[p].held -= q;
                        model[p].available += q;
                    }
                }
                assert_eq!(done, due);
            }
        }
        for p in 0..3 {
            assert_eq!(level_of(&t.db, scope, products[p], l).await, model[p]);
        }
    }
}

#[test]
fn any_sequence_agrees_with_a_simple_model() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let t = runtime.block_on(test_support::fresh());
    let mut config = Config::with_cases(64);
    config.failure_persistence = None;
    let next = std::cell::Cell::new(0);
    TestRunner::new(config)
        .run(&prop::collection::vec(op(), 1..40), |ops| {
            next.set(next.get() + 1);
            let slug = format!("case-{}", next.get());
            runtime.block_on(async {
                // A tenant for each case, so earlier cases leave nothing to expire.
                let scope = t.tenant(&slug).await;
                agrees_with_model(&t, &scope, ops).await;
            });
            Ok(())
        })
        .unwrap();
}
