// SPDX-License-Identifier: AGPL-3.0-only
//! Whatever happens to orders, in whatever order: the books balance, no unit appears
//! or is lost, and no more money goes back than came.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lynerrum_kernel::VariantId;
use lynerrum_orders::{Decision, OrderState, PaymentState};
use lynerrum_payments::Method;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use support::{Shop, inr, is_answer};
use uuid::Uuid;

const UNITS: [u32; 2] = [12, 7];

#[derive(Clone, Copy, Debug)]
enum Step {
    Place {
        first: u32,
        second: u32,
        method: u8,
        coupon: bool,
    },
    Pay(usize, bool),
    Expire {
        units: bool,
    },
    Cancel(usize),
    Dispatch(usize, usize, u32),
    Deliver(usize),
    Refund(usize, i64, bool),
    AskReturn(usize, usize, u32),
    Decide(usize, u8, i64),
}

fn step() -> impl Strategy<Value = Step> {
    let order = 0..6usize;
    prop_oneof![
        4 => (0..4u32, 0..4u32, 0..3u8, any::<bool>()).prop_map(|(first, second, method, coupon)| {
            Step::Place { first, second, method, coupon }
        }),
        4 => (order.clone(), prop::bool::weighted(0.8)).prop_map(|(o, paid)| Step::Pay(o, paid)),
        1 => any::<bool>().prop_map(|units| Step::Expire { units }),
        1 => order.clone().prop_map(Step::Cancel),
        4 => (order.clone(), 0..2usize, 1..4u32).prop_map(|(o, v, n)| Step::Dispatch(o, v, n)),
        3 => order.clone().prop_map(Step::Deliver),
        2 => (order.clone(), 1..40_000i64, any::<bool>())
            .prop_map(|(o, amount, restock)| Step::Refund(o, amount, restock)),
        3 => (order.clone(), 0..2usize, 1..3u32).prop_map(|(o, v, n)| Step::AskReturn(o, v, n)),
        5 => (0..4usize, 0..5u8, 1..40_000i64).prop_map(|(r, d, amount)| Step::Decide(r, d, amount)),
    ]
}

struct World {
    shop: Shop,
    items: [VariantId; 2],
    orders: Vec<(Uuid, Uuid)>,
    returns: Vec<Uuid>,
}

impl World {
    async fn new() -> Self {
        let shop = Shop::new().await;
        let items = [
            shop.item("aaa", 11_800, 1, UNITS[0]).await,
            shop.item("bbb", 3_333, 1, UNITS[1]).await,
        ];
        shop.coupon("ODD", 1_111, Some(4)).await;
        Self {
            shop,
            items,
            orders: Vec::new(),
            returns: Vec::new(),
        }
    }

    async fn run(&mut self, step: Step) {
        let shop = &self.shop;
        let order = |n: usize| self.orders.get(n % self.orders.len().max(1)).copied();
        let result = match step {
            Step::Place {
                first,
                second,
                method,
                coupon,
            } => {
                let lines: Vec<_> = [(self.items[0], first), (self.items[1], second)]
                    .into_iter()
                    .filter(|line| line.1 > 0)
                    .collect();
                let method = if method == 0 {
                    Method::Cod
                } else {
                    Method::Test
                };
                let mut new = shop.order(&lines, method);
                new.coupon = coupon.then(|| "ODD".into());
                match shop.place(&new).await {
                    Ok(placed) => {
                        self.orders.push((placed.order, placed.payment));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Step::Pay(n, paid) => {
                if let Some((_, payment)) = order(n) {
                    let mut tx = shop.tx().await;
                    if let Ok(Some(outcome)) =
                        lynerrum_payments::test_outcome(&mut tx, payment, paid).await
                    {
                        lynerrum_orders::react(&mut tx, &shop.vault, &[outcome])
                            .await
                            .unwrap();
                        tx.commit().await.unwrap();
                    }
                }
                Ok(())
            }
            Step::Expire { units } => {
                shop.time_passes(units).await;
                if !units {
                    shop.expire_all().await;
                }
                Ok(())
            }
            Step::Cancel(n) => match order(n) {
                Some((id, _)) => shop.cancel(id).await,
                None => Ok(()),
            },
            Step::Dispatch(n, item, units) => match order(n) {
                Some((id, _)) => shop
                    .dispatch(id, &[(self.items[item], units)])
                    .await
                    .map(drop),
                None => Ok(()),
            },
            Step::Deliver(n) => match order(n) {
                Some((id, _)) => {
                    for parcel in shop.view(id).await.shipments {
                        shop.deliver(id, parcel.id).await.unwrap();
                    }
                    Ok(())
                }
                None => Ok(()),
            },
            Step::Refund(n, amount, all) => match order(n) {
                Some((id, _)) => {
                    let mut amount = amount;
                    if all {
                        let now = shop.view(id).await;
                        amount = now.total.minor() - now.refunded.minor();
                    }
                    shop.refund(id, amount, all).await
                }
                None => Ok(()),
            },
            Step::AskReturn(n, item, units) => match order(n) {
                Some((id, _)) => match shop
                    .ask_return(id, &[(self.items[item], units)], true)
                    .await
                {
                    Ok(id) => {
                        self.returns.push(id);
                        Ok(())
                    }
                    Err(error) => Err(error),
                },
                None => Ok(()),
            },
            Step::Decide(n, decision, amount) => {
                let Some(id) = self.returns.get(n % self.returns.len().max(1)).copied() else {
                    return;
                };
                let staff = None;
                let decision = match decision {
                    0 | 1 => Decision::Approve,
                    2 => Decision::Receive { restock: true },
                    3 => Decision::Receive { restock: false },
                    _ => Decision::Refund {
                        amount: (amount % 5 != 0).then(|| inr(amount)),
                        staff,
                    },
                };
                shop.decide(id, decision).await
            }
        };
        if let Err(error) = result {
            assert!(is_answer(&error), "{step:?}: {error:?}");
        }
        shop.settle().await;
    }

    async fn check(&self) {
        let shop = &self.shop;
        // Sums to zero.
        let books = shop.balances().await;
        for (item, received) in self.items.iter().zip(UNITS) {
            let (free, held, sold) = shop.units(*item).await;
            assert_eq!(free + held + sold, i64::from(received));
            assert!(free >= 0 && held >= 0 && sold >= 0);
        }
        let mut owed = 0;
        for (id, payment) in &self.orders {
            let order = shop.view(*id).await;
            let mut tx = shop.tx().await;
            let papers = lynerrum_orders::invoice::of_order(&mut tx, &shop.vault, *id)
                .await
                .unwrap();
            let paid = lynerrum_payments::find(&mut tx, *payment).await.unwrap();
            assert!(paid.refunded.minor() <= paid.amount.minor());
            assert_eq!(paid.refunded, order.refunded);
            let sold = matches!(
                order.state,
                OrderState::Paid
                    | OrderState::Fulfilling
                    | OrderState::Completed
                    | OrderState::Refunded
            );
            if sold {
                assert_eq!(papers[0].total, order.total);
            }
            let credited: i64 = papers.iter().skip(1).map(|p| p.total.minor()).sum();
            if let Some(invoice) = papers.first() {
                assert!(credited <= invoice.total.minor());
                if order.payment_state == PaymentState::Pending {
                    owed += order.total.minor() - credited;
                } else if order.payment_state != PaymentState::None {
                    assert_eq!(credited, order.refunded.minor());
                }
            }
            for line in &order.lines {
                assert!(line.returned <= line.dispatched && line.dispatched <= line.quantity);
            }
        }
        assert_eq!(books.get("receivable").copied().unwrap_or(0), owed);
    }
}

#[test]
fn any_sequence_keeps_the_books_the_stock_and_the_money() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let config = Config {
        cases: 24,
        failure_persistence: None,
        max_shrink_iters: 60,
        ..Config::default()
    };
    TestRunner::new(config)
        .run(&prop::collection::vec(step(), 1..45), |steps| {
            runtime.block_on(async {
                let mut world = World::new().await;
                for step in steps {
                    world.run(step).await;
                }
                world.check().await;
            });
            Ok(())
        })
        .unwrap();
}
