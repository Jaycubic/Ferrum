// SPDX-License-Identifier: AGPL-3.0-only
//! Refunds that the gateway refuses, and money that the buyer's bank takes back.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lynerrum_kernel::VariantId;
use lynerrum_orders::invoice::of_order;
use lynerrum_orders::{
    Audience, Decision, Filter, OrderError, OrderState, PaymentState, RefusedRefund, ReturnState,
    details, dispatch_supply, list,
};
use lynerrum_payments::Method;
use lynerrum_storefront::{DeliveryRules, Zone};
use support::{DELIVERY, Shop, in_tx, inr};
use uuid::Uuid;

/// What staff see of refused refunds, in the order and in the list.
async fn refused(shop: &Shop, order: Uuid) -> Vec<RefusedRefund> {
    let seen = shop.view(order).await.refused_refunds;
    let mut tx = shop.tx().await;
    let filter = Filter {
        refused_refunds: true,
        ..Filter::default()
    };
    let listed = list(&mut tx, &shop.vault, &filter, 9).await.unwrap();
    assert_eq!(listed.contains(&order), !seen.is_empty());
    let buyer = details(&mut tx, &shop.vault, &[order], Audience::Buyer)
        .await
        .unwrap();
    assert!(buyer[0].refused_refunds.is_empty());
    seen
}

/// The totals of the invoice and of its credit notes.
async fn papers(shop: &Shop, order: Uuid) -> Vec<i64> {
    let mut tx = shop.tx().await;
    let all = of_order(&mut tx, &shop.vault, order).await.unwrap();
    all.iter().map(|paper| paper.total.minor()).collect()
}

fn wrong_state<T>(result: &Result<T, OrderError>) -> bool {
    matches!(result, Err(OrderError::WrongState(_)))
}

#[tokio::test]
async fn a_refused_refund_of_a_cancelled_order_can_be_tried_again() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let placed = shop.paid(&[(shirt, 2)]).await;
    let total = 23_600 + DELIVERY;
    shop.cancel(placed.order).await.unwrap();
    assert!(refused(&shop, placed.order).await.is_empty());
    shop.refuse_refunds().await;
    shop.must_be(placed.order, OrderState::Cancelled, PaymentState::Paid)
        .await;
    let waiting = |minor| {
        vec![RefusedRefund {
            payment_id: placed.payment,
            amount: inr(minor),
        }]
    };
    assert_eq!(refused(&shop, placed.order).await, waiting(total));
    assert_eq!(papers(&shop, placed.order).await, [total]);

    // Refused once more, then in two parts. The units came back when it was cancelled.
    shop.refund(placed.order, total, true).await.unwrap();
    assert!(refused(&shop, placed.order).await.is_empty());
    shop.refuse_refunds().await;
    assert_eq!(refused(&shop, placed.order).await, waiting(total));
    assert!(shop.refund(placed.order, total + 1, false).await.is_err());
    shop.refund(placed.order, 5_000, false).await.unwrap();
    assert_eq!(refused(&shop, placed.order).await, waiting(total - 5_000));
    shop.refund(placed.order, total - 5_000, true)
        .await
        .unwrap();
    shop.settle().await;
    assert!(refused(&shop, placed.order).await.is_empty());
    shop.must_be(placed.order, OrderState::Cancelled, PaymentState::Refunded)
        .await;
    assert_eq!(shop.units(shirt).await, (5, 0, 0));
    let papers = papers(&shop, placed.order).await;
    assert_eq!(papers.len(), 3);
    assert_eq!(papers[1] + papers[2], total);
    shop.nothing_was_sold().await;
    assert!(shop.refund(placed.order, 1, false).await.is_err());
}

#[tokio::test]
async fn a_refused_refund_of_money_that_came_too_late_can_be_tried_again() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 1).await;
    let late = shop
        .place(&shop.order(&[(shirt, 1)], Method::Test))
        .await
        .unwrap();
    shop.time_passes(true).await;
    shop.paid(&[(shirt, 1)]).await;
    let mut tx = shop.tx().await;
    lynerrum_payments::test_outcome(&mut tx, late.payment, true)
        .await
        .unwrap();
    let waiting = lynerrum_payments::pending(&mut tx, 9).await.unwrap();
    lynerrum_orders::react(&mut tx, &shop.vault, &waiting)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    shop.refuse_refunds().await;
    shop.must_be(late.order, OrderState::Cancelled, PaymentState::Paid)
        .await;
    assert_eq!(refused(&shop, late.order).await.len(), 1);

    // It never took units, so `restock` adds none.
    shop.refund(late.order, 11_800 + DELIVERY, true)
        .await
        .unwrap();
    shop.settle().await;
    shop.must_be(late.order, OrderState::Cancelled, PaymentState::Refunded)
        .await;
    assert_eq!(shop.units(shirt).await, (0, 0, 1));
    assert!(papers(&shop, late.order).await.is_empty());
    assert!(refused(&shop, late.order).await.is_empty());
}

#[tokio::test]
async fn a_refused_refund_of_a_second_charge_can_be_tried_again() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let other = shop.paid(&[(shirt, 1)]).await;
    let placed = shop.paid(&[(shirt, 1)]).await;
    let total = 11_800 + DELIVERY;
    // The gateway charged the buyer of the newest order twice.
    shop.owner(
        "INSERT INTO payments.attempt
             (tenant_id, payment_id, order_id, method, state, amount, currency, settled_at)
         SELECT tenant_id, uuidv7(), order_id, method, 'paid', amount, currency, now()
         FROM payments.attempt ORDER BY payment_id DESC LIMIT 1",
    )
    .await;
    let mut tx = shop.tx().await;
    let second: Uuid = sqlx::query_scalar(
        "SELECT payment_id FROM payments.attempt WHERE order_id = $1 AND payment_id <> $2",
    )
    .bind(placed.order)
    .bind(placed.payment)
    .fetch_one(tx.conn())
    .await
    .unwrap();
    lynerrum_payments::refund_unplaceable(&mut tx, second)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    shop.refuse_refunds().await;
    let expected = RefusedRefund {
        payment_id: second,
        amount: inr(total),
    };
    assert_eq!(refused(&shop, placed.order).await, [expected]);

    let again =
        async |order, payment, restock| shop.refund_of(order, Some(payment), total, restock).await;
    let strange = again(placed.order, Uuid::now_v7(), false).await;
    assert!(matches!(strange, Err(OrderError::NotFound)));
    let elsewhere = again(other.order, second, false).await;
    assert!(matches!(elsewhere, Err(OrderError::NotFound)));
    let units = again(placed.order, second, true).await;
    assert!(matches!(units, Err(OrderError::Invalid(_))));
    again(placed.order, second, false).await.unwrap();
    shop.settle().await;
    assert!(refused(&shop, placed.order).await.is_empty());
    assert!(again(placed.order, second, false).await.is_err());
    // The sale itself is untouched.
    shop.must_be(placed.order, OrderState::Paid, PaymentState::Paid)
        .await;
    assert_eq!(papers(&shop, placed.order).await, [total]);
    shop.dispatch(placed.order, &[(shirt, 1)]).await.unwrap();
}

async fn supplier_sends(shop: &Shop, order: Uuid) -> Result<(), OrderError> {
    let mut tx = shop.tx().await;
    let products: Vec<Uuid> =
        sqlx::query_scalar("SELECT product_id FROM orders.line WHERE order_id = $1")
            .bind(order)
            .fetch_all(tx.conn())
            .await
            .unwrap();
    drop(tx);
    in_tx!(shop.t.db, &shop.a, |tx| dispatch_supply(
        tx,
        &shop.vault,
        &products,
        order,
        "Example Post".into(),
        None,
        "supplier"
    ))
    .map(|_| ())
}

#[tokio::test]
async fn units_back_on_sale_are_not_sent_after_a_refused_refund() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 1).await;
    let first = shop.paid(&[(shirt, 1)]).await;
    let total = 11_800 + DELIVERY;
    shop.refund(first.order, total, true).await.unwrap();
    // Somebody else buys the unit before the gateway answers.
    let second = shop.paid_while_refunds_wait(&[(shirt, 1)]).await;
    shop.refuse_refunds().await;
    shop.must_be(first.order, OrderState::Paid, PaymentState::Paid)
        .await;
    assert!(wrong_state(
        &shop.dispatch(first.order, &[(shirt, 1)]).await
    ));
    assert!(wrong_state(&supplier_sends(&shop, first.order).await));
    supplier_sends(&shop, second.order).await.unwrap();

    shop.refund(first.order, total, true).await.unwrap();
    shop.settle().await;
    shop.must_be(first.order, OrderState::Refunded, PaymentState::Refunded)
        .await;
    assert_eq!(shop.units(shirt).await, (0, 0, 1));
}

#[tokio::test]
async fn nothing_is_sent_or_refunded_after_the_bank_took_the_money() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let placed = shop.paid(&[(shirt, 1)]).await;
    shop.owner("UPDATE payments.attempt SET charged_back = 5000")
        .await;
    let rest = 11_800 + DELIVERY - 5_000;
    assert!(shop.refund(placed.order, rest + 1, false).await.is_err());
    shop.owner("UPDATE payments.attempt SET charged_back = amount")
        .await;
    assert!(shop.refund(placed.order, 1, false).await.is_err());
    assert!(wrong_state(
        &shop.dispatch(placed.order, &[(shirt, 1)]).await
    ));
    assert!(wrong_state(&supplier_sends(&shop, placed.order).await));
    // The units can still go back on sale.
    shop.cancel(placed.order).await.unwrap();
    assert_eq!(shop.units(shirt).await, (5, 0, 0));
}

async fn sent_back(shop: &Shop, order: Uuid, shirt: VariantId) -> Uuid {
    let parcel = shop.dispatch(order, &[(shirt, 1)]).await.unwrap();
    shop.deliver(order, parcel).await.unwrap();
    let id = shop.ask_return(order, &[(shirt, 1)], false).await.unwrap();
    shop.decide(id, Decision::Approve).await.unwrap();
    id
}

const CLOSE: Decision = Decision::Refund {
    amount: None,
    staff: None,
};

#[tokio::test]
async fn a_return_of_a_free_order_can_be_closed() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    shop.coupon("GIFT", 10_000, None).await;
    let mut tx = shop.tx().await;
    let rules = DeliveryRules {
        origin_state: "27".into(),
        zones: vec![Zone {
            prefixes: vec!["4".into()],
            min_days: 1,
            max_days: 3,
            cost: inr(0),
            free_above: None,
            cash_on_delivery: true,
        }],
    };
    lynerrum_storefront::save_delivery(&mut tx, &rules)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut order = shop.order(&[(shirt, 1)], Method::Test);
    order.coupon = Some("GIFT".into());
    let placed = shop.place(&order).await.unwrap();
    assert_eq!(shop.view(placed.order).await.total, inr(0));

    let id = sent_back(&shop, placed.order, shirt).await;
    shop.decide(id, Decision::Receive { restock: true })
        .await
        .unwrap();
    shop.decide(id, CLOSE).await.unwrap();
    let seen = shop.view(placed.order).await;
    assert_eq!(seen.returns[0].state, ReturnState::Refunded);
    assert_eq!(shop.units(shirt).await, (5, 0, 0));
}

#[tokio::test]
async fn a_return_can_be_closed_after_the_money_went_back() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let placed = shop.paid(&[(shirt, 1)]).await;
    let id = sent_back(&shop, placed.order, shirt).await;
    let receive = Decision::Receive { restock: true };
    let unpaid = shop.paid(&[(shirt, 1)]).await;
    let owed = sent_back(&shop, unpaid.order, shirt).await;
    shop.decide(owed, receive).await.unwrap();
    // While money is left, somebody must say how much.
    let silent = shop.decide(owed, CLOSE).await;
    assert!(matches!(silent, Err(OrderError::Invalid(_))));

    shop.refund(placed.order, 11_800 + DELIVERY, true)
        .await
        .unwrap();
    shop.settle().await;
    let before = shop.units(shirt).await;
    shop.decide(id, receive).await.unwrap();
    assert_eq!(shop.units(shirt).await, before);
    shop.decide(id, CLOSE).await.unwrap();
    let seen = shop.view(placed.order).await;
    assert_eq!(seen.returns[0].state, ReturnState::Refunded);
}
