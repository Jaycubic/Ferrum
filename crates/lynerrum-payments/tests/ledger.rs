// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;

use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{TenantScope, TenantTx};
use lynerrum_kernel::{Currency, Money};
use lynerrum_payments::ledger::{
    Account, Goods, balances, credit_payment, open_on_order, owed_by, sale, sale_returned,
    statement,
};
use lynerrum_payments::{Method, NewPayment, PaymentError, received, save_settings, start};
use lynerrum_vault::Vault;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use time::{Duration, OffsetDateTime};
use tokio::task::JoinSet;
use uuid::Uuid;

fn inr(minor: i64) -> Money {
    Money::new(minor, Currency::INR)
}

fn goods(order: Uuid, party: Option<Uuid>, net: i64, shipping: i64, tax: i64) -> Goods {
    Goods {
        order,
        party,
        net: inr(net),
        shipping: inr(shipping),
        tax: inr(tax),
        total: inr(net + shipping + tax),
    }
}

async fn tenant() -> (TestDb, TenantScope) {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    (t, a)
}

async fn open(t: &TestDb, a: &TenantScope) -> TenantTx {
    t.db.tenant_tx(a, "test").await.unwrap()
}

async fn all(tx: &mut TenantTx) -> HashMap<Account, i64> {
    let found = balances(tx).await.unwrap();
    found.into_iter().map(|(a, m)| (a, m.minor())).collect()
}

#[tokio::test]
async fn a_credit_sale_is_owed_until_it_is_paid() {
    let (t, a) = tenant().await;
    let (order, party) = (Uuid::now_v7(), Uuid::now_v7());
    let mut tx = open(&t, &a).await;
    let sold = goods(order, Some(party), 10_000, 500, 1_890);
    assert!(sale(&mut tx, &sold).await.unwrap());
    assert!(
        !sale(&mut tx, &sold).await.unwrap(),
        "an order is sold once"
    );
    let expected = HashMap::from([
        (Account::Receivable, 12_390),
        (Account::Sales, -10_000),
        (Account::Shipping, -500),
        (Account::Tax, -1_890),
    ]);
    assert_eq!(all(&mut tx).await, expected);
    let owed = owed_by(&mut tx, party, Currency::INR).await.unwrap();
    assert_eq!(owed, inr(12_390));

    // Part of it comes back, the rest is paid.
    let back = goods(order, Some(party), 1_000, 0, 180);
    let source = Uuid::now_v7();
    assert!(sale_returned(&mut tx, source, &back).await.unwrap());
    assert!(!sale_returned(&mut tx, source, &back).await.unwrap());
    let transfer = Uuid::now_v7();
    let paid = inr(11_210);
    assert!(
        credit_payment(&mut tx, transfer, party, paid)
            .await
            .unwrap()
    );
    assert!(
        !credit_payment(&mut tx, transfer, party, paid)
            .await
            .unwrap()
    );
    let owed = owed_by(&mut tx, party, Currency::INR).await.unwrap();
    assert_eq!(owed, inr(0));
    assert_eq!(all(&mut tx).await[&Account::Returns], 1_000);

    let now = OffsetDateTime::now_utc();
    let (from, to) = (now - Duration::hours(1), now + Duration::hours(1));
    let found = statement(&mut tx, party, Currency::INR, from, to)
        .await
        .unwrap();
    let amounts: Vec<i64> = found.lines.iter().map(|l| l.amount.minor()).collect();
    assert_eq!(amounts, [12_390, -1_180, -11_210]);
    assert_eq!((found.opening, found.closing), (inr(0), inr(0)));
    let later = to + Duration::hours(1);
    let empty = statement(&mut tx, party, Currency::INR, to, later)
        .await
        .unwrap();
    assert!(empty.lines.is_empty());
}

#[tokio::test]
async fn an_order_that_is_sold_and_paid_leaves_nothing_open() {
    let (t, a) = tenant().await;
    let vault = Vault::from_hex(&"5a".repeat(32))
        .unwrap()
        .tenant(a.tenant());
    let on = lynerrum_payments::Settings {
        credit: true,
        ..Default::default()
    };
    let mut tx = open(&t, &a).await;
    save_settings(&mut tx, &vault, &on, None, None)
        .await
        .unwrap();
    let new = NewPayment {
        payment: Uuid::now_v7(),
        order: Uuid::now_v7(),
        party: Some(Uuid::now_v7()),
        method: Method::Credit,
        amount: inr(1_180),
    };
    start(&mut tx, &vault, &new).await.unwrap();
    let sold = goods(new.order, new.party, 1_000, 0, 180);
    sale(&mut tx, &sold).await.unwrap();
    let left = |tx| open_on_order(tx, new.order, Currency::INR);
    assert_eq!(left(&mut tx).await.unwrap(), inr(1_180));
    received(&mut tx, new.payment).await.unwrap().unwrap();
    assert_eq!(
        open_on_order(&mut tx, new.order, Currency::INR)
            .await
            .unwrap(),
        inr(0)
    );
    let owed = owed_by(&mut tx, new.party.unwrap(), Currency::INR).await;
    assert_eq!(owed.unwrap(), inr(0));
}

#[tokio::test]
async fn goods_that_do_not_add_up_are_refused() {
    let (t, a) = tenant().await;
    let mut tx = open(&t, &a).await;
    let order = Uuid::now_v7();
    let mut wrong = goods(order, None, 100, 0, 18);
    wrong.total = inr(119);
    let refused = sale(&mut tx, &wrong).await;
    assert!(matches!(refused, Err(PaymentError::DoesNotAddUp)));
    let refused = sale(&mut tx, &goods(order, None, 100, -10, 18)).await;
    assert!(matches!(refused, Err(PaymentError::BadAmount)));
    let refused = sale(&mut tx, &goods(order, None, 0, 0, 0)).await;
    assert!(matches!(refused, Err(PaymentError::BadAmount)));
    let mut mixed = goods(order, None, 100, 0, 18);
    mixed.tax = Money::new(18, Currency::parse("USD").unwrap());
    let refused = sale(&mut tx, &mixed).await;
    assert!(matches!(refused, Err(PaymentError::Money(_))));
}

/// Neither the server, nor the worker, nor the owner can change what is written, or
/// write what does not add up.
#[tokio::test]
async fn the_ledger_can_only_be_added_to() {
    let (t, a) = tenant().await;
    let mut tx = open(&t, &a).await;
    let sold = goods(Uuid::now_v7(), None, 1_000, 0, 180);
    sale(&mut tx, &sold).await.unwrap();
    tx.commit().await.unwrap();
    for sql in [
        "UPDATE payments.posting SET amount = amount * 2",
        "UPDATE payments.entry SET at = now()",
        "DELETE FROM payments.posting",
        "DELETE FROM payments.entry",
        "TRUNCATE payments.posting",
        "TRUNCATE payments.entry CASCADE",
    ] {
        for who in ["app", "worker", "owner"] {
            let tx = match who {
                "app" => t.db.tenant_tx(&a, "test").await,
                "worker" => t.worker.tenant_tx(&a, "test").await,
                _ => t.owner.tenant_tx(&a, "test").await,
            };
            let mut tx = tx.unwrap();
            let result = sqlx::query(sql).execute(tx.conn()).await;
            assert!(result.is_err(), "{who}: {sql}");
        }
    }
    let direct = "INSERT INTO payments.posting (tenant_id, entry_id, line_no, account, amount)
                  SELECT tenant_id, entry_id, 9, 'cash', 5 FROM payments.entry";
    let mut tx = open(&t, &a).await;
    assert!(sqlx::query(direct).execute(tx.conn()).await.is_err());
    for amounts in [vec![5_i64, -4], vec![5, 5], vec![5], vec![]] {
        let mut tx = open(&t, &a).await;
        let accounts = vec!["cash"; amounts.len()];
        let parties: Vec<Option<Uuid>> = vec![None; amounts.len()];
        let result = sqlx::query("SELECT payments.post('sale', $1, $1, 'INR', $2, $3, $4)")
            .bind(Uuid::now_v7())
            .bind(accounts)
            .bind(parties)
            .bind(&amounts)
            .execute(tx.conn())
            .await;
        assert!(result.is_err(), "{amounts:?}");
    }
    // Without a tenant there is nowhere to write.
    let result = sqlx::query(
        "SELECT payments.post('sale', uuidv7(), NULL, 'INR', '{cash,sales}', '{NULL,NULL}', '{5,-5}')",
    )
    .execute(t.db.pool())
    .await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_entries_add_up_and_the_same_cause_counts_once() {
    let (t, a) = tenant().await;
    let party = Uuid::now_v7();
    let orders: Vec<Uuid> = (0..10).map(|_| Uuid::now_v7()).collect();
    let mut work = JoinSet::new();
    for i in 0..40 {
        let (db, a, order) = (t.db.clone(), a.clone(), orders[i % 10]);
        work.spawn(async move {
            let mut tx = db.tenant_tx(&a, "test").await.unwrap();
            let sold = goods(order, Some(party), 1_000, 50, 189);
            let new = sale(&mut tx, &sold).await.unwrap();
            tx.commit().await.unwrap();
            new
        });
    }
    let mut new = 0;
    while let Some(done) = work.join_next().await {
        new += usize::from(done.unwrap());
    }
    assert_eq!(new, 10);
    let mut tx = open(&t, &a).await;
    let owed = owed_by(&mut tx, party, Currency::INR).await.unwrap();
    assert_eq!(owed, inr(12_390));
    let sums = all(&mut tx).await;
    assert_eq!(sums.values().sum::<i64>(), 0);
}

#[derive(Clone, Debug)]
enum Step {
    Sale(usize, i64, i64, i64),
    Returned(usize, i64, i64, i64),
    Paid(usize, i64),
}

fn step() -> impl Strategy<Value = Step> {
    let amount = || 0_i64..1_000_000_000;
    prop_oneof![
        (0..3_usize, 1..1_000_000_000_i64, amount(), amount())
            .prop_map(|(p, n, s, t)| Step::Sale(p, n, s, t)),
        (0..3_usize, 1..1_000_000_i64, amount(), amount())
            .prop_map(|(p, n, s, t)| Step::Returned(p, n, s, t)),
        (0..3_usize, 1..1_000_000_000_i64).prop_map(|(p, n)| Step::Paid(p, n)),
    ]
}

/// Whatever happens, the books balance, and what each organisation owes is what a
/// simple sum says.
#[test]
fn any_sequence_balances() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (t, _) = runtime.block_on(tenant());
    let mut runner = TestRunner::new(Config {
        cases: 24,
        failure_persistence: None,
        ..Config::default()
    });
    runner
        .run(&proptest::collection::vec(step(), 1..20), |steps| {
            runtime.block_on(async {
                let slug = format!("t{}", Uuid::now_v7().simple());
                let a = t.tenant(&slug).await;
                let parties = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
                let mut owed = [0_i64; 3];
                let mut tx = open(&t, &a).await;
                for step in steps {
                    let id = Uuid::now_v7();
                    match step {
                        Step::Sale(p, n, s, x) => {
                            let sold = goods(id, Some(parties[p]), n, s, x);
                            sale(&mut tx, &sold).await.unwrap();
                            owed[p] += n + s + x;
                        }
                        Step::Returned(p, n, s, x) => {
                            let back = goods(id, Some(parties[p]), n, s, x);
                            sale_returned(&mut tx, id, &back).await.unwrap();
                            owed[p] -= n + s + x;
                        }
                        Step::Paid(p, n) => {
                            credit_payment(&mut tx, id, parties[p], inr(n))
                                .await
                                .unwrap();
                            owed[p] -= n;
                        }
                    }
                }
                let sums = all(&mut tx).await;
                prop_assert_eq!(sums.values().sum::<i64>(), 0);
                for (party, expected) in parties.into_iter().zip(owed) {
                    let found = owed_by(&mut tx, party, Currency::INR).await.unwrap();
                    prop_assert_eq!(found, inr(expected));
                }
                Ok(())
            })
        })
        .unwrap();
}

/// T1 for the ledger.
#[tokio::test]
async fn another_tenant_sees_no_entries() {
    let (t, a) = tenant().await;
    let b = t.tenant("b").await;
    let party = Uuid::now_v7();
    let mut tx = open(&t, &a).await;
    let sold = goods(Uuid::now_v7(), Some(party), 1_000, 0, 0);
    sale(&mut tx, &sold).await.unwrap();
    tx.commit().await.unwrap();
    let mut tx = open(&t, &b).await;
    assert!(all(&mut tx).await.is_empty());
    let owed = owed_by(&mut tx, party, Currency::INR).await.unwrap();
    assert_eq!(owed, inr(0));
    let open = open_on_order(&mut tx, sold.order, Currency::INR).await;
    assert_eq!(open.unwrap(), inr(0));

    // The same cause is new for the other shop, and changes nothing of the first.
    let other = goods(sold.order, Some(party), 70, 0, 0);
    assert!(sale(&mut tx, &other).await.unwrap());
    tx.commit().await.unwrap();
    for (scope, owed) in [(&a, 1_000), (&b, 70)] {
        let mut tx = t.db.tenant_tx(scope, "test").await.unwrap();
        let found = owed_by(&mut tx, party, Currency::INR).await.unwrap();
        assert_eq!(found, inr(owed));
    }
}
