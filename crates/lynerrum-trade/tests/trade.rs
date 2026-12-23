// SPDX-License-Identifier: AGPL-3.0-only
//! Organisations, their members, orders, approvals and credit. The shop is the one
//! of the orders module's tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../lynerrum-orders/tests/support/mod.rs"]
mod support;

use std::sync::Arc;

use lynerrum_db::{DbError, TenantTx};
use lynerrum_identity::{CustomerId, Email, customer};
use lynerrum_kernel::{Currency, Money, VariantId};
use lynerrum_orders::{Decision as Answer, OrderError, OrderState, Placed, Rules};
use lynerrum_payments::{Method, ledger};
use lynerrum_pricing::{PriceListInput, PriceListKind, QuoteLineRequest, QuoteRequest, Tier};
use lynerrum_storefront::local_date;
use lynerrum_trade::{
    Application, By, Decision, Kind, Member, MemberInput, Organisation, OrganisationInput,
    OrganisationState, Role, TradeError, Transfer, Wish,
};
use support::{DELIVERY, Shop, address, inr};
use time::{Duration, OffsetDateTime};
use tokio::task::JoinSet;
use uuid::Uuid;

const PRICE: i64 = 11_800;
/// One unit, delivered.
const ONE: i64 = PRICE + DELIVERY;

/// Works in a transaction of its own, and again while others are in the way.
macro_rules! trade {
    ($shop:expr, |$tx:ident| $work:expr) => {{
        let mut attempts = 0;
        loop {
            attempts += 1;
            assert!(attempts <= 60, "still busy after 60 attempts");
            let Ok(mut open) = $shop.t.db.tenant_tx(&$shop.a, "test").await else {
                continue;
            };
            let $tx = &mut open;
            match $work.await {
                Err(TradeError::Db(DbError::Busy)) => {}
                Err(error) => break Err::<_, TradeError>(error),
                Ok(done) => {
                    open.commit().await.unwrap();
                    break Ok(done);
                }
            }
        }
    }};
}

fn contract(credit: i64) -> OrganisationInput {
    OrganisationInput {
        name: "Sample Schools".into(),
        gstin: Some("27AAPFU0939F1ZV".into()),
        phone: Some("+91 98765 43210".into()),
        state: OrganisationState::Active,
        kind: Kind::Buyer,
        price_list_id: None,
        credit_limit: inr(credit),
        terms_days: 30,
        minimum_order: None,
    }
}

fn input(email: &str, role: Role, limit: Option<i64>) -> MemberInput {
    MemberInput {
        email: email.into(),
        name: "Ravi Example".into(),
        role,
        order_limit: limit.map(inr),
    }
}

async fn create(shop: &Shop, contract: &OrganisationInput) -> Organisation {
    trade!(shop, |tx| lynerrum_trade::create(tx, &shop.vault, contract)).unwrap()
}

async fn update(shop: &Shop, id: Uuid, contract: &OrganisationInput) {
    trade!(shop, |tx| lynerrum_trade::update(
        tx,
        &shop.vault,
        id,
        contract
    ))
    .unwrap();
}

async fn join(shop: &Shop, id: Uuid, email: &str, role: Role, limit: Option<i64>) -> Member {
    let new = input(email, role, limit);
    trade!(shop, |tx| lynerrum_trade::add_member(
        tx,
        &shop.vault,
        By::Staff(id),
        &new
    ))
    .unwrap()
}

/// An active organisation with an admin who has no limit.
async fn school(shop: &Shop, credit: i64) -> (Uuid, CustomerId) {
    let id = create(shop, &contract(credit)).await.id;
    let email = format!("admin-{}@example.test", id.simple());
    let admin = join(shop, id, &email, Role::Admin, None).await;
    (id, CustomerId(admin.customer_id))
}

fn wish(item: VariantId, quantity: u32, method: Method) -> Wish {
    Wish {
        order: Uuid::now_v7(),
        lines: vec![QuoteLineRequest {
            variant_id: item.0,
            quantity,
        }],
        shipping: address("Goods Gate", "27", "400001"),
        po_number: Some("PO-7".into()),
        method,
        agreed: inr(1_000_000_000),
        shop_url: None,
    }
}

async fn consult(shop: &Shop, who: CustomerId, wish: &Wish) -> Result<Rules, TradeError> {
    let mut rules = Rules::default();
    loop {
        trade!(shop, |tx| lynerrum_trade::ask(
            tx,
            &shop.vault,
            who,
            wish,
            &mut rules
        ))?;
        if !rules.run().await? {
            return Ok(rules);
        }
    }
}

async fn buy(shop: &Shop, who: CustomerId, wish: &Wish) -> Result<Placed, TradeError> {
    loop {
        let rules = consult(shop, who, wish).await?;
        match trade!(shop, |tx| lynerrum_trade::place(
            tx,
            &shop.vault,
            who,
            wish,
            &rules
        )) {
            Err(TradeError::Order(OrderError::AskAgain)) => {}
            done => return done,
        }
    }
}

async fn decide(
    shop: &Shop,
    who: CustomerId,
    order: Uuid,
    decision: Decision,
) -> Result<(), TradeError> {
    trade!(shop, |tx| lynerrum_trade::decide(
        tx,
        &shop.vault,
        who,
        order,
        decision,
        Some("As agreed")
    ))
}

async fn receive(shop: &Shop, id: Uuid, amount: i64, name: &str) -> Result<(), TradeError> {
    trade!(shop, |tx| lynerrum_trade::receive(
        tx,
        &shop.vault,
        id,
        inr(amount),
        name,
        "staff:test"
    ))
    .map(|_| ())
}

/// Records the money for one order.
async fn pay(shop: &Shop, order: Uuid, name: Option<&str>) -> Result<(), TradeError> {
    trade!(shop, |tx| lynerrum_trade::receive_for_order(
        tx,
        &shop.vault,
        order,
        name,
        "staff:test"
    ))
}

async fn payments(shop: &Shop, id: Uuid) -> Vec<Transfer> {
    let mut tx = shop.tx().await;
    lynerrum_trade::received(&mut tx, &shop.vault, id, None, 100)
        .await
        .unwrap()
}

async fn used(shop: &Shop, id: Uuid) -> i64 {
    let mut tx = shop.tx().await;
    let found = lynerrum_trade::organisation(&mut tx, &shop.vault, id).await;
    found.unwrap().credit_used.minor()
}

fn no_credit<T>(result: Result<T, TradeError>) -> bool {
    matches!(result, Err(TradeError::Order(OrderError::CreditExceeded)))
}

/// T3: however many order at once, the limit holds to the paisa.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn orders_at_once_never_pass_the_limit() {
    let shop = Arc::new(Shop::new().await);
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (id, admin) = school(&shop, 3 * ONE + ONE / 2).await;
    let mut buyers = JoinSet::new();
    for _ in 0..12 {
        let shop = Arc::clone(&shop);
        buyers.spawn(async move { buy(&shop, admin, &wish(shirt, 1, Method::Credit)).await });
    }
    let mut won = 0;
    while let Some(result) = buyers.join_next().await {
        match result.unwrap() {
            Ok(placed) => {
                assert_eq!(placed.state, OrderState::Paid);
                won += 1;
            }
            other => assert!(no_credit(other)),
        }
    }
    assert_eq!(won, 3);
    assert_eq!(used(&shop, id).await, 3 * ONE);
    assert_eq!(shop.units(shirt).await, (97, 0, 3));
    let Ok(shop) = Arc::try_unwrap(shop) else {
        panic!("still in use")
    };
    assert_eq!(shop.t.deadlocks().await, 0);
}

/// T3: orders that waited together do not spend the same credit, and one order that
/// two people approve at once is sold once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approvals_at_once_never_pass_the_limit() {
    let shop = Arc::new(Shop::new().await);
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (id, admin) = school(&shop, 2 * ONE).await;
    let second = join(&shop, id, "second@example.test", Role::Approver, None).await;
    let buyer = join(&shop, id, "buyer@example.test", Role::Buyer, Some(100)).await;
    let mut waiting = Vec::new();
    for _ in 0..4 {
        let new = wish(shirt, 1, Method::Credit);
        let placed = buy(&shop, CustomerId(buyer.customer_id), &new)
            .await
            .unwrap();
        assert_eq!(placed.state, OrderState::AwaitingApproval);
        waiting.push(placed.order);
    }
    assert_eq!(used(&shop, id).await, 0);
    let mut deciding = JoinSet::new();
    for order in waiting {
        for who in [admin, CustomerId(second.customer_id)] {
            let shop = Arc::clone(&shop);
            deciding.spawn(async move { decide(&shop, who, order, Decision::Approve).await });
        }
    }
    let mut won = 0;
    while let Some(result) = deciding.join_next().await {
        match result.unwrap() {
            Ok(()) => won += 1,
            Err(TradeError::Order(OrderError::WrongState(_) | OrderError::CreditExceeded)) => {}
            Err(other) => panic!("{other:?}"),
        }
    }
    assert_eq!(won, 2);
    assert_eq!(used(&shop, id).await, 2 * ONE);
    assert_eq!(shop.units(shirt).await, (98, 0, 2));
}

#[tokio::test]
async fn credit_comes_back_exactly_once() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (id, admin) = school(&shop, ONE).await;
    let new = || wish(shirt, 1, Method::Credit);

    // Cancelled.
    let first = buy(&shop, admin, &new()).await.unwrap();
    assert!(no_credit(buy(&shop, admin, &new()).await));
    shop.cancel(first.order).await.unwrap();
    assert_eq!(used(&shop, id).await, 0);
    let _ = shop.cancel(first.order).await;
    assert_eq!(used(&shop, id).await, 0);

    // Paid by itself.
    let second = buy(&shop, admin, &new()).await.unwrap();
    for _ in 0..2 {
        pay(&shop, second.order, Some("UTR 0")).await.unwrap();
    }
    shop.settle().await;
    assert_eq!(used(&shop, id).await, 0);

    // Paid with a transfer, which somebody types twice.
    buy(&shop, admin, &new()).await.unwrap();
    receive(&shop, id, ONE - 1, "UTR 1").await.unwrap();
    assert_eq!(used(&shop, id).await, 1);
    assert!(matches!(
        receive(&shop, id, ONE - 1, " UTR 1 ").await,
        Err(TradeError::ReferenceUsed)
    ));
    assert_eq!(used(&shop, id).await, 1);
    receive(&shop, id, 1, "UTR 2").await.unwrap();

    // Sent back.
    let fourth = buy(&shop, admin, &new()).await.unwrap();
    let parcel = shop.dispatch(fourth.order, &[(shirt, 1)]).await.unwrap();
    shop.deliver(fourth.order, parcel).await.unwrap();
    let back = shop
        .ask_return(fourth.order, &[(shirt, 1)], false)
        .await
        .unwrap();
    shop.decide(back, Answer::Approve).await.unwrap();
    shop.decide(back, Answer::Receive { restock: true })
        .await
        .unwrap();
    let refund = || Answer::Refund {
        amount: None,
        staff: None,
    };
    shop.decide(back, refund()).await.unwrap();
    let after = used(&shop, id).await;
    assert!(after < ONE, "{after}");
    let _ = shop.decide(back, refund()).await;
    assert_eq!(used(&shop, id).await, after);
    shop.balances().await;
}

/// One transfer counts once, whether it was recorded for an order or for everything
/// that is owed, and however somebody types its name.
#[tokio::test]
async fn a_transfer_counts_on_the_order_or_on_the_account() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (id, admin) = school(&shop, 10 * ONE).await;
    let new = || wish(shirt, 1, Method::Credit);
    let used_up = |result| matches!(result, Err(TradeError::ReferenceUsed));
    let first = buy(&shop, admin, &new()).await.unwrap().order;
    let second = buy(&shop, admin, &new()).await.unwrap().order;

    // Without a name nobody could see that it is the same transfer.
    for bad in [None, Some(" "), Some("two\nlines")] {
        let refused = pay(&shop, first, bad).await;
        assert!(matches!(refused, Err(TradeError::Invalid(_))));
    }
    pay(&shop, first, Some("UTR 100")).await.unwrap();
    pay(&shop, first, Some("utr100")).await.unwrap();
    let other = pay(&shop, first, Some("UTR 101")).await;
    let wrong_state = |result| matches!(result, Err(TradeError::Order(OrderError::WrongState(_))));
    assert!(wrong_state(other));
    assert_eq!(used(&shop, id).await, ONE);
    assert!(used_up(receive(&shop, id, ONE, "UTR 100").await));
    assert!(used_up(receive(&shop, id, 5, " utr  100 ").await));
    assert!(used_up(pay(&shop, second, Some("UTR 100")).await));

    receive(&shop, id, 400, "UTR 200").await.unwrap();
    assert!(used_up(pay(&shop, second, Some("Utr200")).await));
    assert_eq!(used(&shop, id).await, ONE - 400);

    // At the same moment, only one of the two gets it.
    let shop = Arc::new(shop);
    let mut both = JoinSet::new();
    let one = Arc::clone(&shop);
    both.spawn(async move { pay(&one, second, Some("UTR 300")).await.is_ok() });
    let two = Arc::clone(&shop);
    both.spawn(async move { receive(&two, id, ONE, "UTR 300").await.is_ok() });
    let won = both.join_all().await.into_iter().filter(|ok| *ok).count();
    assert_eq!(won, 1);
    shop.settle().await;
    assert_eq!(used(&shop, id).await, -400);
    shop.balances().await;
}

/// A payment that was typed wrongly is undone by a second entry. Nothing is edited.
#[tokio::test]
async fn a_mistyped_payment_is_reversed_once_and_recorded_again() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (id, admin) = school(&shop, 10 * ONE).await;
    let order = buy(&shop, admin, &wish(shirt, 1, Method::Credit)).await;
    let order = order.unwrap().order;
    let entries = "SELECT count(*) FROM payments.entry";
    receive(&shop, id, 50_000, "UTR 1").await.unwrap();
    let written = shop.count(entries).await;
    let payment = payments(&shop, id).await[0].id;

    let undo = async |payment: Uuid, reason: &str| {
        trade!(shop, |tx| lynerrum_trade::reverse(
            tx,
            &shop.vault,
            id,
            payment,
            reason,
            "staff:test"
        ))
        .map(|_| ())
    };
    let empty = undo(payment, "  ").await;
    assert!(matches!(empty, Err(TradeError::Invalid(_))));
    let unknown = undo(Uuid::now_v7(), "A zero too many").await;
    assert!(matches!(unknown, Err(TradeError::NotFound)));
    assert_eq!(used(&shop, id).await, ONE - 50_000);
    undo(payment, "A zero too many").await.unwrap();
    assert_eq!(used(&shop, id).await, ONE);
    let again = undo(payment, "A zero too many").await;
    assert!(matches!(again, Err(TradeError::Reversed)));
    assert_eq!(used(&shop, id).await, ONE);
    assert_eq!(shop.count(entries).await, written + 1);

    // Now the right amount, with the same name.
    receive(&shop, id, 5_000, "UTR 1").await.unwrap();
    assert_eq!(used(&shop, id).await, ONE - 5_000);
    let all = payments(&shop, id).await;
    assert_eq!(all.len(), 2);
    assert!(all[0].reversed.is_none());
    let undone = all[1].reversed.as_ref().unwrap();
    assert_eq!(
        (undone.reason.as_str(), undone.by.as_str()),
        ("A zero too many", "staff:test")
    );
    let today = local_date(OffsetDateTime::now_utc());
    let mut tx = shop.tx().await;
    let found = lynerrum_trade::statement(&mut tx, admin, today, today)
        .await
        .unwrap();
    assert_eq!(found.closing, inr(ONE - 5_000));
    let taken = "Payment taken back, UTR 1";
    assert!(found.entries.iter().any(|one| one.text == taken));
    drop(tx);

    // Money for one order goes back with a refund instead.
    receive(&shop, id, 1, "UTR 2").await.unwrap();
    pay(&shop, order, Some("UTR 3")).await.unwrap();
    let for_order = payments(&shop, id).await[0].id;
    let refused = undo(for_order, "Wrong order").await;
    assert!(matches!(refused, Err(TradeError::PaidAnOrder)));

    // Nobody can change the record itself, or write a reason in the clear.
    for sql in [
        "UPDATE trade.payment SET amount = 1",
        "UPDATE trade.payment SET reversed_at = NULL, reversed_by = NULL,
             reversal_reason_sealed = NULL WHERE reversed_at IS NOT NULL",
        "UPDATE trade.payment SET reversed_by = 'staff:other' WHERE reversed_at IS NOT NULL",
        "DELETE FROM trade.payment",
    ] {
        let mut tx = shop.tx().await;
        assert!(sqlx::query(sql).execute(tx.conn()).await.is_err(), "{sql}");
    }
    let clear = "SELECT count(*) FROM trade.payment AS p
                 WHERE p::text LIKE '%' || encode('zero', 'hex') || '%'";
    assert_eq!(shop.count(clear).await, 0);
}

/// The only admin could otherwise have an order that nobody may approve.
#[tokio::test]
async fn an_admin_has_no_limit_and_cannot_get_stuck() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (id, admin) = school(&shop, 10 * ONE).await;
    let refused = |result: Result<Member, TradeError>| {
        assert!(matches!(result, Err(TradeError::Invalid(_))));
    };
    let new = input("second@example.test", Role::Admin, Some(1));
    refused(trade!(shop, |tx| lynerrum_trade::add_member(
        tx,
        &shop.vault,
        By::Staff(id),
        &new
    )));
    // A buyer who becomes an admin loses the limit.
    let buyer = join(&shop, id, "ravi@example.test", Role::Buyer, Some(0)).await;
    for (limit, good) in [(Some(0), false), (None, true)] {
        let change = input("ravi@example.test", Role::Admin, limit);
        let done = trade!(shop, |tx| lynerrum_trade::change_member(
            tx,
            &shop.vault,
            By::Admin(admin),
            buyer.id,
            &change
        ));
        if good {
            assert!(done.unwrap().order_limit.is_none());
        } else {
            refused(done);
        }
    }
    for who in [admin, CustomerId(buyer.customer_id)] {
        let order = buy(&shop, who, &wish(shirt, 1, Method::Credit)).await;
        assert_eq!(order.unwrap().state, OrderState::Paid);
    }
}

/// A rejected order never had credit, and money for an order that was paid online
/// and goes back is not credit either.
#[tokio::test]
async fn only_orders_on_account_count() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (id, admin) = school(&shop, ONE).await;
    let buyer = join(&shop, id, "buyer@example.test", Role::Buyer, Some(0)).await;
    let who = CustomerId(buyer.customer_id);
    let waits = buy(&shop, who, &wish(shirt, 1, Method::Credit))
        .await
        .unwrap();
    decide(&shop, admin, waits.order, Decision::Reject)
        .await
        .unwrap();
    assert!(
        decide(&shop, admin, waits.order, Decision::Reject)
            .await
            .is_err()
    );
    assert_eq!(used(&shop, id).await, 0);

    let online = buy(&shop, admin, &wish(shirt, 3, Method::Test))
        .await
        .unwrap();
    assert_eq!(used(&shop, id).await, 0);
    shop.pays(online.payment, true).await.unwrap();
    shop.cancel(online.order).await.unwrap();
    assert_eq!(used(&shop, id).await, 0);
    assert!(no_credit(
        buy(&shop, admin, &wish(shirt, 2, Method::Credit)).await
    ));
}

/// Three schools' worth of rules about who may decide what.
#[tokio::test]
async fn approvals_need_somebody_else_with_the_right() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (id, admin) = school(&shop, 100 * ONE).await;
    let person = async |email, role, limit| {
        CustomerId(join(&shop, id, email, role, limit).await.customer_id)
    };
    let buyer = person("buyer@example.test", Role::Buyer, Some(ONE)).await;
    let other = person("other@example.test", Role::Buyer, None).await;
    let small = person("small@example.test", Role::Approver, Some(ONE)).await;
    let large = person("large@example.test", Role::Approver, Some(2 * ONE)).await;

    // Exactly the limit is still within it.
    let placed = buy(&shop, buyer, &wish(shirt, 1, Method::Credit)).await;
    assert_eq!(placed.unwrap().state, OrderState::Paid);
    let placed = buy(&shop, buyer, &wish(shirt, 2, Method::Credit))
        .await
        .unwrap();
    assert_eq!(placed.state, OrderState::AwaitingApproval);
    let approve = |who| decide(&shop, who, placed.order, Decision::Approve);
    assert!(matches!(approve(buyer).await, Err(TradeError::Role(_))));
    assert!(matches!(approve(other).await, Err(TradeError::Role(_))));
    assert!(matches!(approve(small).await, Err(TradeError::OverLimit)));
    let (_, stranger) = school(&shop, 0).await;
    assert!(matches!(approve(stranger).await, Err(TradeError::NotFound)));
    approve(large).await.unwrap();
    assert!(matches!(
        approve(admin).await,
        Err(TradeError::Order(OrderError::WrongState(_)))
    ));

    // An approver's own large order waits too, and not for themselves.
    let own = buy(&shop, large, &wish(shirt, 3, Method::Credit))
        .await
        .unwrap();
    assert_eq!(own.state, OrderState::AwaitingApproval);
    for decision in [Decision::Approve, Decision::Reject] {
        assert!(matches!(
            decide(&shop, large, own.order, decision).await,
            Err(TradeError::OwnOrder)
        ));
    }
    decide(&shop, admin, own.order, Decision::Approve)
        .await
        .unwrap();

    // Another organisation's orders do not exist.
    let mut tx = shop.tx().await;
    assert!(matches!(
        lynerrum_trade::own_order(&mut tx, stranger, own.order).await,
        Err(TradeError::NotFound)
    ));
    assert!(matches!(
        lynerrum_trade::repeat(&mut tx, &shop.vault, stranger, own.order).await,
        Err(TradeError::NotFound)
    ));
}

#[tokio::test]
async fn only_an_admin_manages_the_members_and_one_always_stays() {
    let shop = Shop::new().await;
    let (id, admin) = school(&shop, 0).await;
    let approver = join(&shop, id, "approver@example.test", Role::Approver, None).await;
    let who = CustomerId(approver.customer_id);
    let new = input("new@example.test", Role::Buyer, None);
    let list = trade!(shop, |tx| lynerrum_trade::members(
        tx,
        &shop.vault,
        By::Admin(who)
    ));
    assert!(matches!(list, Err(TradeError::Role(_))));
    let added = trade!(shop, |tx| lynerrum_trade::add_member(
        tx,
        &shop.vault,
        By::Admin(who),
        &new
    ));
    assert!(matches!(added, Err(TradeError::Role(_))));

    let all = trade!(shop, |tx| lynerrum_trade::members(
        tx,
        &shop.vault,
        By::Admin(admin)
    ))
    .unwrap();
    assert_eq!(all.len(), 2);
    let me = all.iter().find(|m| m.role == Role::Admin).unwrap();
    let remove =
        async |by, member| trade!(shop, |tx| lynerrum_trade::remove_member(tx, by, member));
    // Not even staff can take the last admin away, nor can the admin step down.
    for by in [By::Admin(admin), By::Staff(id)] {
        assert!(matches!(
            remove(by, me.id).await,
            Err(TradeError::LastAdmin)
        ));
        let less = input(&me.email, Role::Buyer, None);
        let changed = trade!(shop, |tx| lynerrum_trade::change_member(
            tx,
            &shop.vault,
            by,
            me.id,
            &less
        ));
        assert!(matches!(changed, Err(TradeError::LastAdmin)));
    }

    // Somebody of another organisation can be neither removed nor added.
    let (_, stranger) = school(&shop, 0).await;
    assert!(matches!(
        remove(By::Admin(stranger), approver.id).await,
        Err(TradeError::NotFound)
    ));
    let theirs = input("approver@example.test", Role::Buyer, None);
    let stolen = trade!(shop, |tx| lynerrum_trade::add_member(
        tx,
        &shop.vault,
        By::Admin(stranger),
        &theirs
    ));
    assert!(matches!(stolen, Err(TradeError::CannotAdd)));
    let twice = trade!(shop, |tx| lynerrum_trade::add_member(
        tx,
        &shop.vault,
        By::Admin(admin),
        &theirs
    ));
    assert!(matches!(twice, Err(TradeError::AlreadyMember)));
    remove(By::Admin(admin), approver.id).await.unwrap();
    let mut tx = shop.tx().await;
    assert!(matches!(
        lynerrum_trade::me(&mut tx, &shop.vault, who).await,
        Err(TradeError::NoOrganisation)
    ));
}

/// Two admins who remove each other at the same moment do not leave nobody.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admins_cannot_remove_each_other_at_once() {
    let shop = Arc::new(Shop::new().await);
    for round in 0..5 {
        let id = create(&shop, &contract(0)).await.id;
        let a = join(
            &shop,
            id,
            &format!("a{round}@example.test"),
            Role::Admin,
            None,
        )
        .await;
        let b = join(
            &shop,
            id,
            &format!("b{round}@example.test"),
            Role::Admin,
            None,
        )
        .await;
        let mut both = JoinSet::new();
        for (who, target) in [(a.customer_id, b.id), (b.customer_id, a.id)] {
            let shop = Arc::clone(&shop);
            both.spawn(async move {
                let by = By::Admin(CustomerId(who));
                trade!(shop, |tx| lynerrum_trade::remove_member(tx, by, target)).is_ok()
            });
        }
        let mut won = 0;
        while let Some(result) = both.join_next().await {
            won += usize::from(result.unwrap());
        }
        assert_eq!(won, 1);
    }
}

#[tokio::test]
async fn without_an_open_account_there_are_no_prices_credit_or_orders() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let mut tx = shop.tx().await;
    let email = Email::parse("owner@example.test").unwrap();
    let who = customer::find_or_create(&mut tx, &shop.vault, &email, "Asha")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let form = Application {
        name: "Sample Schools".into(),
        gstin: None,
        kind: Kind::Buyer,
        phone: "9876543210".into(),
    };
    let apply = async || {
        trade!(shop, |tx| lynerrum_trade::apply(
            tx,
            &shop.vault,
            who,
            &form
        ))
    };
    let pending = apply().await.unwrap();
    assert_eq!(pending.state, OrganisationState::Pending);
    assert_eq!(pending.credit_limit, inr(0));
    assert!(matches!(apply().await, Err(TradeError::AlreadyMember)));
    let mut tx = shop.tx().await;
    let all = lynerrum_trade::organisations(&mut tx, &shop.vault, None, None, 10).await;
    assert_eq!(all.unwrap().len(), 1, "the second application left nothing");
    drop(tx);

    refused(&shop, who, shirt).await;
    let mut agreed = contract(10 * ONE);
    update(&shop, pending.id, &agreed).await;
    let placed = buy(&shop, who, &wish(shirt, 1, Method::Credit))
        .await
        .unwrap();
    agreed.state = OrganisationState::Suspended;
    update(&shop, pending.id, &agreed).await;
    refused(&shop, who, shirt).await;
    // It can still see what it owes.
    let mut tx = shop.tx().await;
    lynerrum_trade::own_order(&mut tx, who, placed.order)
        .await
        .unwrap();
    let today = local_date(OffsetDateTime::now_utc());
    let statement = lynerrum_trade::statement(&mut tx, who, today, today).await;
    assert_eq!(statement.unwrap().closing, inr(ONE));
    drop(tx);

    agreed.state = OrganisationState::Active;
    agreed.kind = Kind::Supplier;
    update(&shop, pending.id, &agreed).await;
    assert!(matches!(
        buy(&shop, who, &wish(shirt, 1, Method::Test)).await,
        Err(TradeError::NotABuyer)
    ));
}

async fn refused(shop: &Shop, who: CustomerId, item: VariantId) {
    let not_active = |error| matches!(error, TradeError::NotActive);
    let new = wish(item, 1, Method::Test);
    let request = QuoteRequest {
        lines: new.lines.clone(),
        coupon: None,
        pincode: None,
    };
    assert!(not_active(buy(shop, who, &new).await.err().unwrap()));
    let mut tx = shop.tx().await;
    let vault = &shop.vault;
    let quote = lynerrum_trade::quote(&mut tx, vault, who, &request, &mut Rules::default()).await;
    assert!(not_active(quote.err().unwrap()));
    let rows = lynerrum_trade::catalog(&mut tx, who, None, None, 10).await;
    assert!(not_active(rows.err().unwrap()));
    let lines = lynerrum_trade::paste(&mut tx, who, "SHIRT 1").await;
    assert!(not_active(lines.err().unwrap()));
}

/// An order that was asked about while the account was open is refused once it is
/// not.
#[tokio::test]
async fn a_suspension_counts_at_the_last_moment() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (id, admin) = school(&shop, 10 * ONE).await;
    let new = wish(shirt, 1, Method::Credit);
    let rules = consult(&shop, admin, &new).await.unwrap();
    let mut closed = contract(10 * ONE);
    closed.state = OrganisationState::Suspended;
    update(&shop, id, &closed).await;
    let placed = trade!(shop, |tx| lynerrum_trade::place(
        tx,
        &shop.vault,
        admin,
        &new,
        &rules
    ));
    assert!(matches!(placed.err(), Some(TradeError::NotActive)));
}

/// T5: the contract makes the price, and the shop the smallest order.
#[tokio::test]
async fn prices_and_the_smallest_order_come_from_the_contract() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let mut tx = shop.tx().await;
    let list = lynerrum_pricing::create_list(
        &mut tx,
        &PriceListInput {
            name: "Schools".into(),
            currency: "INR".into(),
            kind: PriceListKind::Contract,
            tax_inclusive: true,
            active: true,
        },
    )
    .await
    .unwrap();
    let tier = Tier {
        min_quantity: 5,
        unit: 5_900,
    };
    lynerrum_pricing::set_tiers(&mut tx, list.id, shirt, &[tier])
        .await
        .unwrap();
    let base = lynerrum_pricing::base_list(&mut tx).await.unwrap().id;
    tx.commit().await.unwrap();

    let mut agreed = contract(0);
    agreed.price_list_id = Some(base);
    let wrong = trade!(shop, |tx| lynerrum_trade::create(tx, &shop.vault, &agreed));
    assert!(matches!(wrong.err(), Some(TradeError::Invalid(_))));
    agreed.price_list_id = Some(list.id);
    agreed.minimum_order = Some(inr(5 * 5_900));
    let id = create(&shop, &agreed).await.id;
    let admin = join(&shop, id, "admin@example.test", Role::Admin, None).await;
    let who = CustomerId(admin.customer_id);

    let mut tx = shop.tx().await;
    let (rows, next) = lynerrum_trade::catalog(&mut tx, who, None, None, 10)
        .await
        .unwrap();
    assert_eq!((rows.len(), next), (1, None));
    let seen: Vec<(u32, i64)> = rows[0]
        .tiers
        .iter()
        .map(|tier| (tier.min_quantity, tier.unit.minor()))
        .collect();
    assert_eq!(seen, [(1, PRICE), (5, 5_900)]);
    assert_eq!((rows[0].available, rows[0].last_ordered), (100, None));
    drop(tx);

    // Four at the shop's price cost more than five at the contract's.
    let mut new = wish(shirt, 5, Method::Test);
    new.agreed = inr(5 * 5_900 + DELIVERY - 1);
    let changed = buy(&shop, who, &new).await.err();
    let Some(TradeError::Order(OrderError::PriceChanged(quote))) = changed else {
        panic!("the old total was taken");
    };
    assert_eq!(quote.total, inr(5 * 5_900 + DELIVERY));
    new.agreed = quote.total;
    let placed = buy(&shop, who, &new).await.unwrap();
    assert_eq!((placed.total, placed.goods), (quote.total, inr(5 * 5_900)));
    let order = shop.view(placed.order).await;
    assert_eq!(order.organisation.unwrap().id, id);
    assert_eq!(order.po_number.as_deref(), Some("PO-7"));

    let before = shop.count("SELECT count(*) FROM orders.head").await;
    let small = buy(&shop, who, &wish(shirt, 2, Method::Test)).await;
    assert!(matches!(small.err(), Some(TradeError::BelowMinimum(_))));
    assert_eq!(shop.count("SELECT count(*) FROM orders.head").await, before);

    // What was bought is offered again, and what changed is said.
    let mut tx = shop.tx().await;
    let again = lynerrum_trade::repeat(&mut tx, &shop.vault, who, placed.order).await;
    let again = again.unwrap();
    assert_eq!((again.lines[0].quantity, again.changes.len()), (5, 0));
    let tier = Tier {
        min_quantity: 5,
        unit: 5_800,
    };
    lynerrum_pricing::set_tiers(&mut tx, list.id, shirt, &[tier])
        .await
        .unwrap();
    let again = lynerrum_trade::repeat(&mut tx, &shop.vault, who, placed.order).await;
    assert_eq!(again.unwrap().changes, ["Product shirt has a new price."]);
}

#[tokio::test]
async fn pasted_lines_are_found_or_shown_again() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 100).await;
    let (_, admin) = school(&shop, 0).await;
    let text = "SKU,Quantity\r\nshirt\t2\n\nSHIRT 3\nnothing 4\n";
    let mut tx = shop.tx().await;
    let found = lynerrum_trade::paste(&mut tx, admin, text).await.unwrap();
    assert_eq!(found.unknown, ["SKU,Quantity", "nothing 4"]);
    assert_eq!(found.lines.len(), 1);
    assert_eq!(found.lines[0].variant_id, shirt.0);
    assert_eq!(
        (found.lines[0].sku.as_str(), found.lines[0].quantity),
        ("SHIRT", 5)
    );
    let long = "shirt 1\n".repeat(201);
    assert!(lynerrum_trade::paste(&mut tx, admin, &long).await.is_err());
}

/// After every step of a long, mixed history the statement says what the ledger
/// says.
#[tokio::test]
async fn the_statement_agrees_with_the_ledger() {
    let shop = Shop::new().await;
    // Prices that leave odd paise of tax.
    let items = [
        shop.item("aaa", 9_999, 1, 1_000).await,
        shop.item("bbb", 101, 1, 1_000).await,
        shop.item("ccc", 33_333, 1, 1_000).await,
    ];
    let (id, admin) = school(&shop, 100_000_000).await;
    let today = local_date(OffsetDateTime::now_utc());
    let mut open: Vec<Uuid> = Vec::new();
    let mut seed = 7u64;
    for step in 0..40 {
        // Any numbers will do, as long as they are the same each time.
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040);
        let pick = usize::try_from(seed >> 40).unwrap();
        match pick % 5 {
            0 | 1 => {
                let quantity = u32::try_from(pick / 7 % 9 + 1).unwrap();
                let new = wish(items[pick / 5 % 3], quantity, Method::Credit);
                open.push(buy(&shop, admin, &new).await.unwrap().order);
            }
            2 if !open.is_empty() => {
                let order = open.swap_remove(pick % open.len());
                shop.cancel(order).await.unwrap();
            }
            3 if !open.is_empty() => {
                let order = open.swap_remove(pick % open.len());
                pay(&shop, order, Some(&format!("UTR {step}")))
                    .await
                    .unwrap();
                shop.settle().await;
            }
            _ => {
                let amount = i64::try_from(pick % 50_000 + 1).unwrap();
                receive(&shop, id, amount, &format!("UTR {step}"))
                    .await
                    .unwrap();
            }
        }
        let mut tx = shop.tx().await;
        let owed = ledger::owed_by(&mut tx, id, Currency::INR).await.unwrap();
        let found = lynerrum_trade::statement(&mut tx, admin, today - Duration::DAY, today)
            .await
            .unwrap();
        assert_eq!(found.closing, owed, "step {step}");
        assert_eq!(used(&shop, id).await, owed.minor(), "step {step}");
        let zero = inr(0);
        let sum = found
            .entries
            .iter()
            .fold(found.opening.minor(), |sum, one| {
                assert!(one.debit.is_some() != one.credit.is_some());
                let sum =
                    sum + one.debit.unwrap_or(zero).minor() - one.credit.unwrap_or(zero).minor();
                assert_eq!(one.balance.minor(), sum);
                sum
            });
        assert_eq!(sum, owed.minor(), "step {step}");
        let due: i64 = found.due.iter().map(|one| one.amount.minor()).sum();
        assert_eq!(due, owed.minor().max(0), "step {step}");
        for one in &found.due {
            assert!(one.amount.minor() > 0);
            assert_eq!(one.date, today + Duration::days(30));
        }
    }
    let mut tx = shop.tx().await;
    let found = lynerrum_trade::statement(&mut tx, admin, today, today)
        .await
        .unwrap();
    let texts: Vec<&str> = found.entries.iter().map(|one| one.text.as_str()).collect();
    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("Order F-") && t.ends_with("PO-7"))
    );
    assert!(texts.iter().any(|t| t.starts_with("Payment received, UTR")));
    let long = lynerrum_trade::statement(&mut tx, admin, today - Duration::days(400), today).await;
    assert!(matches!(long, Err(TradeError::Invalid(_))));
}

/// T1, for every table.
#[tokio::test]
async fn another_tenant_sees_nothing() {
    let shop = Shop::new().await;
    let (id, admin) = school(&shop, 0).await;
    receive(&shop, id, 5, "UTR 1").await.unwrap();
    let b = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&b, "test").await.unwrap();
    for sql in [
        "SELECT count(*) FROM trade.organisation",
        "SELECT count(*) FROM trade.member",
        "SELECT count(*) FROM trade.payment",
    ] {
        assert_eq!(rows(&mut tx, sql).await, 0, "{sql}");
        assert!(rows(&mut shop.tx().await, sql).await > 0, "{sql}");
    }
    let vault = &shop.vault;
    let all = lynerrum_trade::organisations(&mut tx, vault, None, None, 10).await;
    assert!(all.unwrap().is_empty());
    assert!(matches!(
        lynerrum_trade::organisation(&mut tx, vault, id).await,
        Err(TradeError::NotFound)
    ));
    assert!(matches!(
        lynerrum_trade::me(&mut tx, vault, admin).await,
        Err(TradeError::NoOrganisation)
    ));
    assert!(matches!(
        lynerrum_trade::receive(&mut tx, vault, id, inr(5), "UTR 2", "staff:test").await,
        Err(TradeError::NotFound)
    ));
    assert!(
        lynerrum_trade::memberships(&mut tx, &[admin])
            .await
            .unwrap()
            .is_empty()
    );
}

async fn rows(tx: &mut TenantTx, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(tx.conn()).await.unwrap()
}

#[tokio::test]
async fn people_are_sealed_and_can_be_forgotten() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 10).await;
    let (id, admin) = school(&shop, 10 * ONE).await;
    let buyer = join(&shop, id, "ravi@example.test", Role::Buyer, None).await;
    let written = "SELECT count(*) FROM (
             SELECT m::text AS row FROM trade.member AS m
             UNION ALL SELECT o::text FROM trade.organisation AS o) AS all_rows
         WHERE row ILIKE '%ravi%' OR row LIKE '%27AAPFU0939F1ZV%' OR row LIKE '%98765%'
            OR row LIKE '%' || encode('ravi@example.test', 'hex') || '%'";
    assert_eq!(shop.count(written).await, 0);

    let erase = async |who| {
        trade!(shop, |tx| lynerrum_trade::erase_customer(
            tx,
            &shop.vault,
            who
        ))
    };
    assert!(matches!(erase(admin).await, Err(TradeError::LastAdmin)));
    erase(CustomerId(buyer.customer_id)).await.unwrap();
    let placed = buy(&shop, admin, &wish(shirt, 1, Method::Credit))
        .await
        .unwrap();
    assert!(matches!(erase(admin).await, Err(TradeError::MoneyOwed)));
    shop.cancel(placed.order).await.unwrap();
    erase(admin).await.unwrap();
    erase(admin).await.unwrap();
    assert_eq!(shop.count("SELECT count(*) FROM trade.member").await, 0);
    let mut tx = shop.tx().await;
    let left = lynerrum_trade::organisation(&mut tx, &shop.vault, id)
        .await
        .unwrap();
    assert_eq!(left.state, OrganisationState::Suspended);
    assert!(left.phone.is_none() && left.gstin.is_none());
}

/// The limit of the person counts against today's price, not the price when the
/// rules were asked.
#[tokio::test]
async fn a_price_that_rises_in_between_still_needs_approval() {
    let shop = Shop::new().await;
    let shirt = shop.item("shirt", PRICE, 1, 10).await;
    let (id, _) = school(&shop, 0).await;
    let buyer = join(&shop, id, "buyer@example.test", Role::Buyer, Some(ONE)).await;
    let who = CustomerId(buyer.customer_id);
    let new = wish(shirt, 1, Method::Test);
    let rules = consult(&shop, who, &new).await.unwrap();
    let mut tx = shop.tx().await;
    let base = lynerrum_pricing::base_list(&mut tx).await.unwrap().id;
    let tier = Tier {
        min_quantity: 1,
        unit: PRICE + 1,
    };
    lynerrum_pricing::set_tiers(&mut tx, base, shirt, &[tier])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let placed = trade!(shop, |tx| lynerrum_trade::place(
        tx,
        &shop.vault,
        who,
        &new,
        &rules
    ));
    assert!(matches!(
        placed.err(),
        Some(TradeError::Order(OrderError::AskAgain))
    ));
    let placed = buy(&shop, who, &new).await.unwrap();
    assert_eq!(placed.state, OrderState::AwaitingApproval);
    assert_eq!(placed.total, Money::new(ONE + 1, Currency::INR));
}
