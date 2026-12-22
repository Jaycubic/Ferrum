// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lynerrum_identity::{Email, customer};
use lynerrum_kernel::Currency;
use lynerrum_orders::invoice::{InvoiceKind, of_order};
use lynerrum_orders::{
    Asked, Audience, Decision, Filter, NewOrder, OrderError, OrderState, Owner, Party,
    PaymentState, Rules, approve, ask, bought, cart, details, erase, export, find, find_by_token,
    list, price, reject,
};
use lynerrum_payments::Method;
use lynerrum_pricing::{PricingError, Tier, base_list, set_tiers};
use support::{DELIVERY, Shop, address, in_tx, inr};
use uuid::Uuid;

#[tokio::test]
async fn a_paid_order_goes_all_the_way() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let placed = shop
        .place(&shop.order(&[(shirt, 2)], Method::Test))
        .await
        .unwrap();
    shop.must_be(
        placed.order,
        OrderState::PaymentPending,
        PaymentState::Pending,
    )
    .await;
    assert_eq!(shop.units(shirt).await, (3, 2, 0));
    assert!(shop.balances().await.values().all(|minor| *minor == 0));

    shop.pays(placed.payment, true).await.unwrap();
    shop.must_be(placed.order, OrderState::Paid, PaymentState::Paid)
        .await;
    assert_eq!(shop.units(shirt).await, (3, 0, 2));
    assert_eq!(shop.view(placed.order).await.total, inr(23_600 + DELIVERY));

    // In two parcels.
    let first = shop.dispatch(placed.order, &[(shirt, 1)]).await.unwrap();
    assert!(matches!(
        shop.dispatch(placed.order, &[(shirt, 2)]).await,
        Err(OrderError::TooMany(_))
    ));
    shop.deliver(placed.order, first).await.unwrap();
    shop.must_be(placed.order, OrderState::Fulfilling, PaymentState::Paid)
        .await;
    let second = shop.dispatch(placed.order, &[(shirt, 1)]).await.unwrap();
    shop.deliver(placed.order, second).await.unwrap();
    shop.deliver(placed.order, second).await.unwrap();
    shop.must_be(placed.order, OrderState::Completed, PaymentState::Paid)
        .await;
    assert_eq!(shop.view(placed.order).await.shipments.len(), 2);
    assert!(matches!(
        shop.cancel(placed.order).await,
        Err(OrderError::TooLate)
    ));
    assert_eq!(
        shop.count("SELECT count(*) FROM orders.event WHERE kind = 'completed'")
            .await,
        1
    );
}

#[tokio::test]
async fn the_price_is_made_here_and_never_taken() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    // The buyer agreed to less than it costs.
    let mut order = shop.order(&[(shirt, 1)], Method::Test);
    order.agreed = inr(100);
    let Err(OrderError::PriceChanged(now)) = shop.place(&order).await else {
        panic!("a low price was taken")
    };
    assert_eq!(now.total, inr(11_800 + DELIVERY));

    // A real quote, but the price went up after it was signed.
    let quote = {
        let mut tx = shop.tx().await;
        let asked = Asked {
            lines: &order.lines,
            coupon: None,
            pincode: Some("400001"),
            price_list: None,
        };
        price(&mut tx, &shop.vault, &asked, &mut Rules::default())
            .await
            .unwrap()
            .unwrap()
            .quote
    };
    order.agreed = quote.total;
    order.quote = Some(quote.clone());
    let mut tx = shop.tx().await;
    let base = base_list(&mut tx).await.unwrap().id;
    let dearer = Tier {
        min_quantity: 1,
        unit: 12_000,
    };
    set_tiers(&mut tx, base, shirt, &[dearer]).await.unwrap();
    tx.commit().await.unwrap();
    assert!(matches!(
        shop.place(&order).await,
        Err(OrderError::PriceChanged(_))
    ));

    // A quote that somebody changed.
    let mut forged = quote;
    forged.total = inr(1);
    order.quote = Some(forged);
    order.agreed = inr(1_000_000);
    assert!(matches!(
        shop.place(&order).await,
        Err(OrderError::BadQuote)
    ));
    assert_eq!(shop.count("SELECT count(*) FROM orders.head").await, 0);
    assert_eq!(shop.units(shirt).await, (5, 0, 0));
}

#[tokio::test]
async fn an_order_that_fails_leaves_nothing_behind() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 2).await;
    shop.coupon("TEN", 1_000, Some(1)).await;
    let mut order = shop.order(&[(shirt, 3)], Method::Test);
    order.coupon = Some("TEN".into());
    let Err(OrderError::OutOfStock { variant, available }) = shop.place(&order).await else {
        panic!("sold more than there is")
    };
    assert_eq!((variant, available), (shirt, 2));
    assert_eq!(
        shop.count("SELECT count(*) FROM pricing.redemption").await,
        0
    );
    // The coupon's one use is still there.
    order.lines[0].quantity = 1;
    shop.place(&order).await.unwrap();

    let mut away = shop.order(&[(shirt, 1)], Method::Test);
    away.buyer.shipping = address("Asha Example", "07", "110001");
    assert!(matches!(
        shop.place(&away).await,
        Err(OrderError::NoDelivery)
    ));
    let credit = shop.order(&[(shirt, 1)], Method::Credit);
    assert!(matches!(
        shop.place(&credit).await,
        Err(OrderError::NotOffered)
    ));
}

#[tokio::test]
async fn failed_and_late_payments_free_the_units_and_the_coupon() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 1).await;
    shop.coupon("TEN", 1_000, Some(1)).await;
    let mut order = shop.order(&[(shirt, 1)], Method::Test);
    order.coupon = Some("TEN".into());

    let first = shop.place(&order).await.unwrap();
    shop.pays(first.payment, false).await.unwrap();
    shop.must_be(first.order, OrderState::Expired, PaymentState::Failed)
        .await;
    assert_eq!(shop.units(shirt).await, (1, 0, 0));

    order.order = Uuid::now_v7();
    let second = shop.place(&order).await.unwrap();
    assert_eq!(shop.expire_all().await, 0, "its time is not over");
    shop.time_passes(false).await;
    assert_eq!(shop.expire_all().await, 1);
    assert_eq!(shop.expire_all().await, 0);
    shop.must_be(second.order, OrderState::Expired, PaymentState::None)
        .await;
    assert_eq!(shop.units(shirt).await, (1, 0, 0));

    order.order = Uuid::now_v7();
    shop.place(&order).await.unwrap();
}

#[tokio::test]
async fn money_that_comes_late_buys_the_goods_or_goes_back() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 1).await;
    let order = shop.order(&[(shirt, 1)], Method::Test);
    let late = shop.place(&order).await.unwrap();
    // The units went back on sale, and the order does not know yet.
    shop.time_passes(true).await;
    assert_eq!(shop.units(shirt).await, (1, 0, 0));
    shop.pays(late.payment, true).await.unwrap();
    shop.must_be(late.order, OrderState::Paid, PaymentState::Paid)
        .await;
    assert_eq!(shop.units(shirt).await, (0, 0, 1));

    let mut tx = shop.tx().await;
    shop.stock(&mut tx, shirt, 1).await;
    tx.commit().await.unwrap();
    let unlucky = shop
        .place(&shop.order(&[(shirt, 1)], Method::Test))
        .await
        .unwrap();
    shop.time_passes(true).await;
    let lucky = shop.paid(&[(shirt, 1)]).await;
    shop.pays(unlucky.payment, true).await.unwrap();
    shop.settle().await;
    shop.must_be(unlucky.order, OrderState::Cancelled, PaymentState::Refunded)
        .await;
    shop.must_be(lucky.order, OrderState::Paid, PaymentState::Paid)
        .await;
    assert_eq!(shop.units(shirt).await, (0, 0, 2));
    // It was never a sale, so it has no invoice.
    let mut tx = shop.tx().await;
    let none = of_order(&mut tx, &shop.vault, unlucky.order).await.unwrap();
    assert!(none.is_empty());
    drop(tx);
    shop.balances().await;
}

#[tokio::test]
async fn cancelling_gives_back_units_coupon_and_money() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 1).await;
    shop.coupon("TEN", 1_000, Some(1)).await;
    let mut order = shop.order(&[(shirt, 1)], Method::Test);
    order.coupon = Some("TEN".into());

    let open = shop.place(&order).await.unwrap();
    shop.cancel(open.order).await.unwrap();
    shop.must_be(open.order, OrderState::Cancelled, PaymentState::None)
        .await;
    assert!(matches!(
        shop.cancel(open.order).await,
        Err(OrderError::WrongState(_))
    ));

    for method in [Method::Test, Method::Cod] {
        order.order = Uuid::now_v7();
        order.method = method;
        let placed = shop.place(&order).await.unwrap();
        let mut end = PaymentState::None;
        if method == Method::Test {
            shop.pays(placed.payment, true).await.unwrap();
            end = PaymentState::Refunded;
        }
        assert_eq!(shop.units(shirt).await, (0, 0, 1));
        shop.cancel(placed.order).await.unwrap();
        shop.settle().await;
        shop.must_be(placed.order, OrderState::Cancelled, end).await;
        assert_eq!(shop.units(shirt).await, (1, 0, 0));
        shop.nothing_was_sold().await;
        let mut tx = shop.tx().await;
        let papers = of_order(&mut tx, &shop.vault, placed.order).await.unwrap();
        assert_eq!(papers.len(), 2);
        assert_eq!(papers[0].total, papers[1].total);
        assert_eq!(papers[1].kind, InvoiceKind::CreditNote);
        assert_eq!(papers[1].refers_to.as_ref(), Some(&papers[0].number));
    }
}

#[tokio::test]
async fn cash_counts_when_everything_was_delivered() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let placed = shop
        .place(&shop.order(&[(shirt, 2)], Method::Cod))
        .await
        .unwrap();
    shop.must_be(placed.order, OrderState::Paid, PaymentState::Pending)
        .await;
    assert_eq!(shop.balances().await["receivable"], 23_600 + DELIVERY);
    let parcel = shop.dispatch(placed.order, &[(shirt, 2)]).await.unwrap();
    shop.deliver(placed.order, parcel).await.unwrap();
    shop.settle().await;
    shop.must_be(placed.order, OrderState::Completed, PaymentState::Paid)
        .await;
    assert_eq!(
        shop.balances()
            .await
            .get("receivable")
            .copied()
            .unwrap_or(0),
        0
    );
}

#[tokio::test]
async fn returns_restock_once_and_refund_once() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let placed = shop.paid(&[(shirt, 3)]).await;
    assert!(matches!(
        shop.ask_return(placed.order, &[(shirt, 1)], false).await,
        Err(OrderError::WrongState(_))
    ));
    let parcel = shop.dispatch(placed.order, &[(shirt, 3)]).await.unwrap();
    shop.deliver(placed.order, parcel).await.unwrap();

    let first = shop
        .ask_return(placed.order, &[(shirt, 2)], false)
        .await
        .unwrap();
    // Two of three are already on their way back.
    assert!(matches!(
        shop.ask_return(placed.order, &[(shirt, 2)], false).await,
        Err(OrderError::TooMany(_))
    ));
    let receive = Decision::Receive { restock: true };
    assert!(shop.decide(first, receive).await.is_err(), "not approved");
    shop.decide(first, Decision::Approve).await.unwrap();
    assert!(shop.decide(first, Decision::Reject).await.is_err());
    shop.decide(first, receive).await.unwrap();
    assert!(shop.decide(first, receive).await.is_err());
    assert_eq!(shop.units(shirt).await, (4, 0, 1));

    let refund = Decision::Refund {
        amount: Some(inr(23_600)),
        staff: None,
    };
    shop.decide(first, refund).await.unwrap();
    assert!(shop.decide(first, refund).await.is_err());
    shop.settle().await;
    shop.must_be(
        placed.order,
        OrderState::Completed,
        PaymentState::PartlyRefunded,
    )
    .await;
    assert_eq!(shop.view(placed.order).await.refunded, inr(23_600));

    // The last one is broken: money back, but not on sale again.
    let last = shop
        .ask_return(placed.order, &[(shirt, 1)], false)
        .await
        .unwrap();
    shop.decide(last, Decision::Approve).await.unwrap();
    shop.decide(last, Decision::Receive { restock: false })
        .await
        .unwrap();
    assert_eq!(shop.units(shirt).await, (4, 0, 1));
    let too_much = Decision::Refund {
        amount: Some(inr(11_800 + DELIVERY + 1)),
        staff: None,
    };
    assert!(shop.decide(last, too_much).await.is_err());
    let rest = Decision::Refund {
        amount: Some(inr(11_800 + DELIVERY)),
        staff: None,
    };
    shop.decide(last, rest).await.unwrap();
    shop.settle().await;
    shop.must_be(placed.order, OrderState::Refunded, PaymentState::Refunded)
        .await;
    shop.nothing_was_sold().await;

    let mut tx = shop.tx().await;
    let papers = of_order(&mut tx, &shop.vault, placed.order).await.unwrap();
    assert_eq!(papers.len(), 3);
    let credited = papers[1].total.minor() + papers[2].total.minor();
    assert_eq!(credited, papers[0].total.minor());
    let tax = |i: usize| papers[i].cgst.minor() + papers[i].sgst.minor();
    assert_eq!(tax(1) + tax(2), tax(0));
}

#[tokio::test]
async fn the_time_to_return_ends() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let placed = shop.paid(&[(shirt, 1)]).await;
    let parcel = shop.dispatch(placed.order, &[(shirt, 1)]).await.unwrap();
    shop.deliver(placed.order, parcel).await.unwrap();
    shop.owner("UPDATE orders.head SET completed_at = now() - interval '8 days'")
        .await;
    assert!(matches!(
        shop.ask_return(placed.order, &[(shirt, 1)], false).await,
        Err(OrderError::ReturnsClosed)
    ));
    shop.ask_return(placed.order, &[(shirt, 1)], true)
        .await
        .unwrap();
}

#[tokio::test]
async fn refunds_stop_at_what_was_paid() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let unpaid = shop
        .place(&shop.order(&[(shirt, 1)], Method::Cod))
        .await
        .unwrap();
    assert!(matches!(
        shop.refund(unpaid.order, 100, false).await,
        Err(OrderError::NotPaid)
    ));
    let placed = shop.paid(&[(shirt, 1)]).await;
    let total = 11_800 + DELIVERY;
    assert!(shop.refund(placed.order, 0, false).await.is_err());
    assert!(shop.refund(placed.order, total + 1, false).await.is_err());
    shop.refund(placed.order, 1_000, false).await.unwrap();
    assert!(shop.refund(placed.order, total, false).await.is_err());
    assert!(shop.refund(placed.order, 1_000, true).await.is_err());
    shop.refund(placed.order, total - 1_000, true)
        .await
        .unwrap();
    // The gateway has not answered yet, and still the order is closed.
    assert!(matches!(
        shop.cancel(placed.order).await,
        Err(OrderError::WrongState(_))
    ));
    shop.settle().await;
    shop.must_be(placed.order, OrderState::Refunded, PaymentState::Refunded)
        .await;
    assert_eq!(shop.units(shirt).await, (4, 0, 1));
    assert!(shop.dispatch(placed.order, &[(shirt, 1)]).await.is_err());
}

#[tokio::test]
async fn tax_goes_to_the_right_government() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let near = shop.paid(&[(shirt, 1)]).await;
    let mut order = shop.order(&[(shirt, 1)], Method::Cod);
    order.buyer.shipping = address("Ravi Example", "29", "560001");
    order.buyer.gstin = Some("29AAPFU0939F1ZR".into());
    let far = match shop.place(&order).await {
        Ok(far) => far,
        // The last character is a checksum; let the test not depend on it.
        Err(OrderError::Invalid(_)) => {
            order.buyer.gstin = None;
            shop.place(&order).await.unwrap()
        }
        Err(error) => panic!("{error:?}"),
    };
    let mut tx = shop.tx().await;
    let near = of_order(&mut tx, &shop.vault, near.order).await.unwrap();
    let far = of_order(&mut tx, &shop.vault, far.order).await.unwrap();
    let (near, far) = (&near[0], &far[0]);
    assert_eq!(near.igst.minor(), 0);
    assert_eq!(near.cgst, near.sgst);
    assert!(near.cgst.minor() > 0);
    assert_eq!((far.cgst.minor(), far.sgst.minor()), (0, 0));
    assert_eq!(far.igst.minor(), near.cgst.minor() + near.sgst.minor());
    for paper in [near, far] {
        assert_eq!(
            paper.taxable.minor() + paper.cgst.minor() + paper.sgst.minor() + paper.igst.minor(),
            paper.total.minor()
        );
        assert!(paper.number.len() <= 16);
        assert_eq!(paper.lines[0].hsn.as_deref(), Some("610910"));
        assert_eq!(paper.seller.legal.business_name, "Example Traders");
    }
}

#[tokio::test]
async fn a_document_can_never_change() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    shop.paid(&[(shirt, 1)]).await;
    for sql in [
        "UPDATE orders.invoice SET total = 1",
        "DELETE FROM orders.invoice",
        "UPDATE orders.invoice_line SET total = 1",
        "DELETE FROM orders.event",
        "UPDATE orders.head SET total = 1",
    ] {
        let mut tx = shop.tx().await;
        assert!(sqlx::query(sql).execute(tx.conn()).await.is_err(), "{sql}");
    }
}

fn for_organisation(shop: &Shop, item: lynerrum_kernel::VariantId) -> NewOrder {
    let mut order = shop.order(&[(item, 1)], Method::Credit);
    order.organisation = Some(Party {
        id: Uuid::now_v7(),
        name: "Sample Schools".into(),
    });
    order.po_number = Some("PO-7".into());
    order.needs_approval = true;
    order.credit_left = Some(inr(50_000));
    order
}

#[tokio::test]
async fn an_organisation_buys_on_credit_after_approval() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 5).await;
    let mut order = for_organisation(&shop, shirt);
    let placed = shop.place(&order).await.unwrap();
    assert_eq!(placed.state, OrderState::AwaitingApproval);
    assert_eq!(shop.units(shirt).await, (5, 0, 0));
    let go = |left: i64| {
        let (shop, id) = (&shop, placed.order);
        async move {
            in_tx!(shop.t.db, &shop.a, |tx| approve(
                tx,
                &shop.vault,
                id,
                Some(inr(left)),
                "customer:boss"
            ))
        }
    };
    assert!(matches!(go(100).await, Err(OrderError::CreditExceeded)));
    go(50_000).await.unwrap();
    assert!(matches!(go(50_000).await, Err(OrderError::WrongState(_))));
    shop.must_be(placed.order, OrderState::Paid, PaymentState::Pending)
        .await;
    assert_eq!(shop.units(shirt).await, (4, 0, 1));
    in_tx!(shop.t.db, &shop.a, |tx| lynerrum_orders::payment_received(
        tx,
        &shop.vault,
        placed.order
    ))
    .unwrap();
    shop.settle().await;
    shop.must_be(placed.order, OrderState::Paid, PaymentState::Paid)
        .await;

    order.order = Uuid::now_v7();
    let second = shop.place(&order).await.unwrap();
    in_tx!(shop.t.db, &shop.a, |tx| reject(
        tx,
        &shop.vault,
        second.order,
        "Not this month",
        "customer:boss"
    ))
    .unwrap();
    shop.must_be(second.order, OrderState::Cancelled, PaymentState::None)
        .await;

    order.order = Uuid::now_v7();
    order.credit_left = Some(inr(10));
    assert!(matches!(
        shop.place(&order).await,
        Err(OrderError::CreditExceeded)
    ));
}

#[tokio::test]
async fn the_cart_joins_the_customers_cart() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 9).await;
    let socks = shop.item("socks", 1_000, 5, 10).await;
    let vault = &shop.vault;
    let mut tx = shop.tx().await;
    let email = Email::parse("asha@example.test").unwrap();
    let asha = customer::find_or_create(&mut tx, vault, &email, "Asha")
        .await
        .unwrap();
    let other = Email::parse("ravi@example.test").unwrap();
    let ravi = customer::find_or_create(&mut tx, vault, &other, "Ravi")
        .await
        .unwrap();

    assert_eq!(
        cart::locate(&mut tx, vault, None, None).await.unwrap(),
        None
    );
    let phone = cart::open(&mut tx, vault, None, Some(asha)).await.unwrap();
    cart::set_line(&mut tx, phone.id, shirt, 1).await.unwrap();
    let guest = cart::open(&mut tx, vault, None, None).await.unwrap();
    let token = guest.token.unwrap();
    cart::set_line(&mut tx, guest.id, shirt, 2).await.unwrap();
    assert!(matches!(
        cart::set_line(&mut tx, guest.id, socks, 3).await,
        Err(OrderError::Pricing(PricingError::PackSize(_)))
    ));
    assert!(matches!(
        cart::set_line(&mut tx, guest.id, socks, 15).await,
        Err(OrderError::OutOfStock { available: 10, .. })
    ));
    cart::set_line(&mut tx, guest.id, socks, 5).await.unwrap();

    let mine = cart::locate(&mut tx, vault, Some(&token), Some(asha))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mine, phone.id);
    let seen = cart::read(&mut tx, vault, mine, &mut Rules::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.lines.len(), 2);
    assert_eq!(seen.quote.unwrap().total, inr(3 * 11_800 + 5 * 1_000));
    // The next person at this computer.
    for who in [None, Some(ravi)] {
        let found = cart::locate(&mut tx, vault, Some(&token), who).await;
        assert_eq!(found.unwrap(), None);
    }
    cart::set_pincode(&mut tx, mine, Some("400001"))
        .await
        .unwrap();
    let seen = cart::read(&mut tx, vault, mine, &mut Rules::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.quote.unwrap().shipping, inr(DELIVERY));
    assert!(
        cart::set_coupon(&mut tx, vault, mine, Some("NOPE"))
            .await
            .unwrap_err()
            .is_coupon()
    );
}

#[tokio::test]
async fn an_erased_customer_leaves_only_tax_documents() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 9).await;
    let placed = shop.paid(&[(shirt, 1)]).await;
    let email = Email::parse("asha@example.test").unwrap();
    let vault = &shop.vault;
    let mut tx = shop.tx().await;
    let asha = customer::find_or_create(&mut tx, vault, &email, "Asha")
        .await
        .unwrap();
    // The order from before the account belongs to it once the address is proven.
    lynerrum_orders::adopt(&mut tx, vault, asha, &email)
        .await
        .unwrap();
    let sums = bought(&mut tx, &[asha], Currency::INR).await.unwrap();
    assert_eq!((sums[0].orders, sums[0].spent), (1, inr(11_800 + DELIVERY)));
    let copy = export(&mut tx, vault, asha).await.unwrap().to_string();
    assert!(copy.contains("2 Sample Street"));
    tx.commit().await.unwrap();

    let erased = in_tx!(shop.t.db, &shop.a, |tx| erase(tx, vault, asha, &email));
    assert!(matches!(erased, Err(OrderError::WrongState(_))));
    let parcel = shop.dispatch(placed.order, &[(shirt, 1)]).await.unwrap();
    shop.deliver(placed.order, parcel).await.unwrap();
    shop.ask_return(placed.order, &[(shirt, 1)], false)
        .await
        .unwrap();
    in_tx!(shop.t.db, &shop.a, |tx| erase(tx, vault, asha, &email)).unwrap();

    let order = shop.view(placed.order).await;
    let text = serde_json::to_string(&order).unwrap();
    for gone in ["asha", "Asha", "Sample Street", "98765", "Too small"] {
        assert!(!text.contains(gone), "{gone} is still there");
    }
    // A later refund still gets its credit note, in the same name.
    shop.refund(placed.order, 500, false).await.unwrap();
    shop.settle().await;
    let mut tx = shop.tx().await;
    let papers = of_order(&mut tx, vault, placed.order).await.unwrap();
    assert_eq!(papers.len(), 2);
    assert_eq!(papers[1].buyer.name, "Asha Example");
}

#[tokio::test]
async fn staff_without_the_permission_see_no_person() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 9).await;
    let placed = shop.paid(&[(shirt, 1)]).await;
    shop.cancel(placed.order).await.unwrap();
    let mut tx = shop.tx().await;
    let staff = Audience::Staff { personal: false };
    let order = details(&mut tx, &shop.vault, &[placed.order], staff)
        .await
        .unwrap()
        .remove(0);
    let text = serde_json::to_string(&order).unwrap();
    for hidden in ["asha", "Asha", "Sample Street", "98765", "Changed my mind"] {
        assert!(!text.contains(hidden), "{hidden} is shown");
    }
    assert_eq!(order.shipping.city, "Sampletown");
}

/// T1 and T7: every table and every way to find an order.
#[tokio::test]
async fn another_tenant_sees_nothing() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 9).await;
    let placed = shop.paid(&[(shirt, 2)]).await;
    let parcel = shop.dispatch(placed.order, &[(shirt, 2)]).await.unwrap();
    shop.deliver(placed.order, parcel).await.unwrap();
    let back = shop
        .ask_return(placed.order, &[(shirt, 1)], false)
        .await
        .unwrap();
    shop.refund(placed.order, 500, false).await.unwrap();
    let mut tx = shop.tx().await;
    let guest = cart::open(&mut tx, &shop.vault, None, None).await.unwrap();
    cart::set_line(&mut tx, guest.id, shirt, 1).await.unwrap();
    let found = find_by_token(&mut tx, &shop.vault, &placed.number, placed.token.as_str());
    assert_eq!(found.await.unwrap(), Some(placed.order));
    let guess = "A".repeat(placed.token.as_str().len());
    let missed = find_by_token(&mut tx, &shop.vault, &placed.number, &guess);
    assert_eq!(missed.await.unwrap(), None);
    tx.commit().await.unwrap();

    let b = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&b, "test").await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class AS c
         WHERE c.relnamespace = 'orders'::regnamespace AND c.relkind = 'r' ORDER BY 1",
    )
    .fetch_all(tx.conn())
    .await
    .unwrap();
    assert!(tables.len() >= 14, "{tables:?}");
    for table in &tables {
        let sql = format!("SELECT count(*) FROM orders.\"{table}\"");
        let theirs: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
            .fetch_one(tx.conn())
            .await
            .unwrap();
        assert_eq!(theirs, 0, "{table}");
        let mut own = shop.tx().await;
        let ours: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(own.conn())
            .await
            .unwrap();
        assert!(ours > 0, "{table} is empty, so this proves nothing");
    }
    let vault = &shop.vault;
    let token = placed.token.as_str();
    let found = find_by_token(&mut tx, vault, &placed.number, token).await;
    assert_eq!(found.unwrap(), None);
    let everything = list(&mut tx, vault, &Filter::default(), 10).await.unwrap();
    assert!(everything.is_empty());
    let staff = Audience::Staff { personal: true };
    let seen = details(&mut tx, vault, &[placed.order], staff).await;
    assert!(seen.unwrap().is_empty());
    let someone = Owner::Organisation(Uuid::now_v7());
    assert_eq!(find(&mut tx, &placed.number, someone).await.unwrap(), None);
    let papers = of_order(&mut tx, vault, placed.order).await.unwrap();
    assert!(papers.is_empty());
    let decided = lynerrum_orders::decide(&mut tx, vault, back, Decision::Approve, "x").await;
    assert!(matches!(decided, Err(OrderError::NotFound)));
    let cancelled = lynerrum_orders::cancel(&mut tx, vault, placed.order, None, "x").await;
    assert!(matches!(cancelled, Err(OrderError::NotFound)));
    let theirs = cart::locate(&mut tx, vault, guest.token.as_ref(), None).await;
    assert_eq!(theirs.unwrap(), None);
}

#[tokio::test]
async fn staff_find_orders() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 9).await;
    let first = shop.paid(&[(shirt, 1)]).await;
    let mut other = shop.order(&[(shirt, 1)], Method::Cod);
    other.buyer.email = "ravi@example.test".into();
    let second = shop.place(&other).await.unwrap();
    let third = shop
        .place(&shop.order(&[(shirt, 1)], Method::Test))
        .await
        .unwrap();
    let mut tx = shop.tx().await;
    let mut ask = async |filter: Filter| list(&mut tx, &shop.vault, &filter, 2).await.unwrap();
    let page = ask(Filter::default()).await;
    assert_eq!(page, [third.order, second.order]);
    let after = Some(second.order);
    assert_eq!(
        ask(Filter {
            after,
            ..Filter::default()
        })
        .await,
        [first.order]
    );
    let q = |text: &str| Filter {
        q: Some(text.into()),
        ..Filter::default()
    };
    assert_eq!(ask(q("RAVI@example.test")).await, [second.order]);
    assert_eq!(ask(q(&first.number.to_lowercase())).await, [first.order]);
    assert!(ask(q("%")).await.is_empty());
    let state = Some(OrderState::Paid);
    assert_eq!(
        ask(Filter {
            state,
            ..Filter::default()
        })
        .await,
        [second.order, first.order]
    );
    let counts = lynerrum_orders::counts(&mut tx).await.unwrap();
    assert_eq!((counts["paid"], counts["payment_pending"]), (2, 1));
}

/// The mail and the token in it are for the buyer only, so the outbox must not show
/// them, and neither must the journal.
#[tokio::test]
async fn nothing_personal_is_written_in_the_open() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 9).await;
    let placed = shop.paid(&[(shirt, 1)]).await;
    let mut tx = test_owner(&shop).await;
    let tables: Vec<(String, String)> = sqlx::query_as(
        "SELECT n.nspname::text, c.relname::text FROM pg_class AS c
         JOIN pg_namespace AS n ON n.oid = c.relnamespace
         WHERE c.relkind = 'r' AND n.nspname NOT IN ('pg_catalog', 'information_schema')",
    )
    .fetch_all(tx.conn())
    .await
    .unwrap();
    for (schema, table) in tables {
        let sql = format!("SELECT count(*) FROM {schema}.\"{table}\" AS t WHERE t::text ~* $1");
        let found: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(format!(
                "asha|sample street|98765 43210|{}",
                placed.token.as_str()
            ))
            .fetch_one(tx.conn())
            .await
            .unwrap();
        assert_eq!(found, 0, "{schema}.{table}");
    }
}

async fn test_owner(shop: &Shop) -> lynerrum_db::TenantTx {
    shop.t.owner.tenant_tx(&shop.a, "test").await.unwrap()
}

#[tokio::test]
async fn an_order_takes_units_from_several_places() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 2).await;
    let mut tx = shop.tx().await;
    let far = Shop::location(&mut tx, "Second store").await;
    let line = lynerrum_stock::Line {
        variant: shirt,
        location: far,
        qty: lynerrum_kernel::Qty::new(3).unwrap(),
    };
    lynerrum_stock::receive(&mut tx, line).await.unwrap();
    tx.commit().await.unwrap();
    let placed = shop.paid(&[(shirt, 4)]).await;
    assert_eq!(shop.units(shirt).await, (1, 0, 4));
    shop.cancel(placed.order).await.unwrap();
    assert_eq!(shop.units(shirt).await, (5, 0, 0));
}

#[tokio::test]
async fn an_order_of_one_shop_cannot_use_another_shops_goods() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", 11_800, 1, 9).await;
    let b = shop.t.tenant("b").await;
    Shop::set_up(&shop.t, &b).await;
    let order = shop.order(&[(shirt, 1)], Method::Test);
    let mut tx = shop.t.db.tenant_tx(&b, "test").await.unwrap();
    let refused = ask(&mut tx, &shop.vault, &order, &mut Rules::default()).await;
    assert!(matches!(
        refused,
        Err(OrderError::Pricing(PricingError::NotSold(_)))
    ));
}
