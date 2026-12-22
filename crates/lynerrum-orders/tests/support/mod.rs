// SPDX-License-Identifier: AGPL-3.0-only
//! A small shop to place orders in.
#![allow(dead_code)]

use std::collections::BTreeMap;

use lynerrum_catalog::{ProductInput, ProductState, VariantInput, create_product};
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{DbError, TenantScope, TenantTx};
use lynerrum_identity::Address;
use lynerrum_kernel::{Currency, LocationId, Money, Qty, VariantId};
use lynerrum_orders::{
    Buyer, NewOrder, OrderError, OrderState, PaymentState, Placed, Rules, ask, place,
};
use lynerrum_payments::{Gateways, Method, Outcome, RefundSeen, RefundStatus, Settings, ledger};
use lynerrum_pricing::{
    PromotionInput, PromotionKind, QuoteLineRequest, Tier, base_list, create_promotion, set_tiers,
};
use lynerrum_stock::{Line, Location, receive};
use lynerrum_storefront::{DeliveryRules, Legal, PaymentMethod, ShopSettings, Zone};
use lynerrum_vault::Vault;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

pub const DELIVERY: i64 = 4_000;

pub fn inr(minor: i64) -> Money {
    Money::new(minor, Currency::INR)
}

pub fn vault() -> Vault {
    Vault::from_hex(&"5a".repeat(32)).unwrap()
}

pub fn address(name: &str, state: &str, pincode: &str) -> Address {
    Address {
        name: name.into(),
        phone: "+91 98765 43210".into(),
        line1: "2 Sample Street".into(),
        line2: None,
        city: "Sampletown".into(),
        state_code: state.into(),
        pincode: pincode.into(),
    }
}

pub fn buyer(email: &str) -> Buyer {
    Buyer {
        email: email.into(),
        shipping: address("Asha Example", "27", "400001"),
        billing: None,
        gstin: None,
    }
}

/// Does the work in a transaction of its own, and again if told to try later, as a
/// caller would. An error rolls back.
macro_rules! in_tx {
    ($db:expr, $scope:expr, |$tx:ident| $work:expr) => {{
        let mut attempts = 0;
        loop {
            attempts += 1;
            assert!(attempts <= 60, "still busy after 60 attempts");
            let Ok(mut open) = $db.tenant_tx($scope, "test").await else {
                continue;
            };
            let $tx = &mut open;
            match $work.await {
                Err(lynerrum_orders::OrderError::Db(lynerrum_db::DbError::Busy)) => {}
                Err(error) => break Err(error),
                Ok(done) => {
                    open.commit().await.unwrap();
                    break Ok::<_, lynerrum_orders::OrderError>(done);
                }
            }
        }
    }};
}
#[allow(unused_imports)]
pub(crate) use in_tx;

pub struct Shop {
    pub t: TestDb,
    pub a: TenantScope,
    pub vault: Vault,
    pub place: LocationId,
}

impl Shop {
    pub async fn new() -> Self {
        let t = test_support::fresh().await;
        let a = t.tenant("a").await;
        let place = Self::set_up(&t, &a).await;
        Self {
            t,
            a,
            vault: vault(),
            place,
        }
    }

    pub async fn set_up(t: &TestDb, scope: &TenantScope) -> LocationId {
        let vault = vault();
        let mut tx = t.db.tenant_tx(scope, "test").await.unwrap();
        let settings = ShopSettings {
            name: "Example Shop".into(),
            legal: Legal {
                business_name: "Example Traders".into(),
                address: "1 Example Road, Mumbai 400001".into(),
                gstin: Some("27AAPFU0939F1ZV".into()),
                support_email: "help@example.test".into(),
                support_phone: "+91 22 5550 0100".into(),
                grievance_officer: "Grievance Desk, grievance@example.test".into(),
            },
            payment_methods: vec![PaymentMethod::Test, PaymentMethod::Cod],
            ..ShopSettings::unset()
        };
        lynerrum_storefront::save_settings(&mut tx, settings)
            .await
            .unwrap();
        let zone = |prefix: &str| Zone {
            prefixes: vec![prefix.into()],
            min_days: 1,
            max_days: 3,
            cost: inr(DELIVERY),
            free_above: None,
            cash_on_delivery: true,
        };
        let rules = DeliveryRules {
            origin_state: "27".into(),
            zones: vec![zone("4"), zone("56")],
        };
        lynerrum_storefront::save_delivery(&mut tx, &rules)
            .await
            .unwrap();
        let methods = Settings {
            test: true,
            cod: true,
            credit: true,
            razorpay: false,
            razorpay_key_id: None,
        };
        let own = vault.tenant(tx.tenant());
        lynerrum_payments::save_settings(&mut tx, &own, &methods, None, None)
            .await
            .unwrap();
        let place = Self::location(&mut tx, "Store").await;
        tx.commit().await.unwrap();
        place
    }

    pub async fn location(tx: &mut TenantTx, name: &str) -> LocationId {
        let id = LocationId(Uuid::now_v7());
        let location = Location {
            id,
            name: name.into(),
            pincode: "400001".into(),
            state_code: "27".into(),
            active: true,
        };
        lynerrum_stock::create_location(tx, &location)
            .await
            .unwrap();
        id
    }

    pub async fn tx(&self) -> TenantTx {
        self.t.db.tenant_tx(&self.a, "test").await.unwrap()
    }

    pub async fn item(&self, slug: &str, price: i64, pack: i32, units: u32) -> VariantId {
        let mut tx = self.tx().await;
        let made = create_product(
            &mut tx,
            &ProductInput {
                slug: slug.into(),
                title: format!("Product {slug}"),
                brand: None,
                description: vec![],
                category_ids: vec![],
                attributes: vec![],
                media_ids: vec![],
                variants: vec![VariantInput {
                    id: None,
                    sku: slug.to_uppercase(),
                    title: String::new(),
                    options: BTreeMap::new(),
                    barcode: None,
                    weight_grams: None,
                    pack_size: pack,
                    active: true,
                }],
                state: ProductState::Active,
                hsn: Some("610910".into()),
                tax_class: "standard".into(),
                country_of_origin: None,
                maker: None,
            },
        )
        .await
        .unwrap();
        let variant = VariantId(made.variants[0].id);
        let base = base_list(&mut tx).await.unwrap().id;
        let tier = Tier {
            min_quantity: 1,
            unit: price,
        };
        set_tiers(&mut tx, base, variant, &[tier]).await.unwrap();
        self.stock(&mut tx, variant, units).await;
        tx.commit().await.unwrap();
        variant
    }

    pub async fn stock(&self, tx: &mut TenantTx, variant: VariantId, units: u32) {
        let line = Line {
            variant,
            location: self.place,
            qty: Qty::new(units).unwrap(),
        };
        receive(tx, line).await.unwrap();
    }

    pub async fn coupon(&self, code: &str, percent_bp: i32, max_uses: Option<i64>) {
        let mut tx = self.tx().await;
        let new = PromotionInput {
            name: code.into(),
            code: Some(code.into()),
            kind: PromotionKind::Percent,
            percent_bp: Some(percent_bp),
            amount: None,
            min_total: None,
            category_ids: vec![],
            product_ids: vec![],
            starts_at: OffsetDateTime::now_utc() - Duration::hours(1),
            ends_at: None,
            max_uses,
            active: true,
        };
        create_promotion(&mut tx, &new).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// An order that accepts any price up to a very high one.
    pub fn order(&self, lines: &[(VariantId, u32)], method: Method) -> NewOrder {
        NewOrder {
            order: Uuid::now_v7(),
            lines: lines
                .iter()
                .map(|(variant, quantity)| QuoteLineRequest {
                    variant_id: variant.0,
                    quantity: *quantity,
                })
                .collect(),
            coupon: None,
            price_list: None,
            buyer: buyer("asha@example.test"),
            customer: None,
            organisation: None,
            po_number: None,
            method,
            credit_left: None,
            needs_approval: false,
            agreed: inr(1_000_000_000),
            quote: None,
            actor: "shopper".into(),
            shop_url: Some("https://a.example.test".into()),
        }
    }

    /// Everything that the shop's extensions say about the order.
    pub async fn consult(&self, new: &NewOrder) -> Result<Rules, OrderError> {
        let mut rules = Rules::default();
        loop {
            in_tx!(self.t.db, &self.a, |tx| ask(
                tx,
                &self.vault,
                new,
                &mut rules
            ))?;
            if !rules.run().await? {
                return Ok(rules);
            }
        }
    }

    pub async fn place(&self, new: &NewOrder) -> Result<Placed, OrderError> {
        loop {
            let rules = self.consult(new).await?;
            match in_tx!(self.t.db, &self.a, |tx| place(tx, &self.vault, new, &rules)) {
                Err(OrderError::AskAgain) => {}
                done => return done,
            }
        }
    }

    /// What the test gateway says about a payment, and the reaction to it.
    pub async fn pays(&self, payment: Uuid, paid: bool) -> Option<Outcome> {
        let mut tx = self.tx().await;
        let outcome = lynerrum_payments::test_outcome(&mut tx, payment, paid)
            .await
            .unwrap();
        if let Some(outcome) = &outcome {
            lynerrum_orders::react(&mut tx, &self.vault, std::slice::from_ref(outcome))
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        self.settle().await;
        outcome
    }

    pub async fn paid(&self, lines: &[(VariantId, u32)]) -> Placed {
        let placed = self.place(&self.order(lines, Method::Test)).await.unwrap();
        self.pays(placed.payment, true).await.unwrap();
        self.must_be(placed.order, OrderState::Paid, PaymentState::Paid)
            .await;
        placed
    }

    /// Like [`Shop::paid`], but the worker has not come yet.
    pub async fn paid_while_refunds_wait(&self, lines: &[(VariantId, u32)]) -> Placed {
        let placed = self.place(&self.order(lines, Method::Test)).await.unwrap();
        let mut tx = self.tx().await;
        let outcome = lynerrum_payments::test_outcome(&mut tx, placed.payment, true)
            .await
            .unwrap()
            .unwrap();
        lynerrum_orders::react(&mut tx, &self.vault, &[outcome])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        placed
    }

    /// The worker's part: everything that still waits, one outcome at a time.
    pub async fn settle(&self) {
        self.send_refunds().await;
        for _ in 0..50 {
            let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
            let waiting = lynerrum_payments::pending(&mut tx, 1).await.unwrap();
            if waiting.is_empty() {
                return;
            }
            lynerrum_orders::react(&mut tx, &self.vault, &waiting)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            // An outcome may ask for a refund itself: money for a lost order.
            self.send_refunds().await;
        }
        panic!("an outcome is never handled");
    }

    /// The payments job: asks the gateway for every refund that is due. What the
    /// gateway says waits for the orders job.
    async fn send_refunds(&self) {
        let own = self.vault.tenant(self.a.tenant());
        let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
        let due = lynerrum_payments::due_refunds(&mut tx, &own, 100)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for due in due {
            let answer = Gateways::default().refund(&due).await;
            let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
            lynerrum_payments::refund_answer(&mut tx, due.refund, answer)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    }

    /// The gateway says no to every refund that is due.
    pub async fn refuse_refunds(&self) {
        let own = self.vault.tenant(self.a.tenant());
        let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
        let due = lynerrum_payments::due_refunds(&mut tx, &own, 100)
            .await
            .unwrap();
        assert!(!due.is_empty());
        for due in due {
            let answer = Ok(RefundSeen {
                gateway_refund_id: format!("rfnd_{}", due.refund.simple()),
                status: RefundStatus::Failed,
            });
            lynerrum_payments::refund_answer(&mut tx, due.refund, answer)
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        self.settle().await;
    }

    pub async fn state(&self, order: Uuid) -> (OrderState, PaymentState) {
        let order = self.view(order).await;
        (order.state, order.payment_state)
    }

    pub async fn view(&self, order: Uuid) -> lynerrum_orders::Order {
        let mut tx = self.tx().await;
        let staff = lynerrum_orders::Audience::Staff { personal: true };
        lynerrum_orders::details(&mut tx, &self.vault, &[order], staff)
            .await
            .unwrap()
            .pop()
            .unwrap()
    }

    pub async fn must_be(&self, order: Uuid, state: OrderState, payment: PaymentState) {
        assert_eq!(self.state(order).await, (state, payment));
    }

    /// `(available, held, sold less what came back)`.
    pub async fn units(&self, variant: VariantId) -> (i64, i64, i64) {
        let mut tx = self.tx().await;
        let places = lynerrum_stock::levels(&mut tx, &[variant]).await.unwrap();
        let mut sum = (0, 0, 0);
        for place in places {
            let level = place.level;
            assert_eq!(level.available + level.held + level.sold, level.received);
            sum.0 += level.available;
            sum.1 += level.held;
            sum.2 += level.sold;
        }
        let back: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(back), 0)::bigint FROM orders.allocation WHERE variant_id = $1",
        )
        .bind(variant.0)
        .fetch_one(tx.conn())
        .await
        .unwrap();
        (sum.0, sum.1, sum.2 - back)
    }

    pub async fn balances(&self) -> BTreeMap<String, i64> {
        let mut tx = self.tx().await;
        let all = ledger::balances(&mut tx).await.unwrap();
        assert_eq!(all.iter().map(|(_, m)| m.minor()).sum::<i64>(), 0);
        all.into_iter()
            .map(|(account, money)| (format!("{account:?}").to_lowercase(), money.minor()))
            .collect()
    }

    /// All sales came back. The books keep both sides, so sales and returns are equal
    /// and every other account is empty.
    pub async fn nothing_was_sold(&self) {
        let mut books = self.balances().await;
        let sales = books.remove("sales").unwrap();
        let returns = books.remove("returns").unwrap();
        assert!(sales < 0 && sales + returns == 0, "{sales} {returns}");
        assert!(books.values().all(|minor| *minor == 0), "{books:?}");
    }

    /// Changes rows as time or an accident would.
    pub async fn owner(&self, sql: &'static str) {
        let mut tx = self.t.owner.tenant_tx(&self.a, "test").await.unwrap();
        sqlx::query(sql).execute(tx.conn()).await.unwrap();
        tx.commit().await.unwrap();
    }

    pub async fn count(&self, sql: &'static str) -> i64 {
        let mut tx = self.t.owner.tenant_tx(&self.a, "test").await.unwrap();
        sqlx::query_scalar(sql).fetch_one(tx.conn()).await.unwrap()
    }

    /// All unpaid orders run out of time, and the worker ends them. With `units` the
    /// stock's own time is over too, as when the worker was away for long.
    pub async fn time_passes(&self, units: bool) {
        self.owner(
            "UPDATE orders.head SET expires_at = now() - interval '1 second'
             WHERE state = 'payment_pending'",
        )
        .await;
        if units {
            self.owner(
                "UPDATE stock.hold SET expires_at = now() - interval '1 second'
                 WHERE state = 'held'",
            )
            .await;
            let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
            lynerrum_stock::expire_due(&mut tx, 100).await.unwrap();
            tx.commit().await.unwrap();
        }
    }

    pub async fn expire_all(&self) -> usize {
        let mut tx = self.t.worker.tenant_tx(&self.a, "test").await.unwrap();
        let due = lynerrum_orders::due(&mut tx, 100).await.unwrap();
        drop(tx);
        let mut ended = 0;
        for order in due {
            let done = in_tx!(self.t.worker, &self.a, |tx| lynerrum_orders::expire(
                tx,
                &self.vault,
                order
            ));
            ended += usize::from(done.unwrap());
        }
        ended
    }

    pub async fn dispatch(
        &self,
        order: Uuid,
        units: &[(VariantId, u32)],
    ) -> Result<Uuid, OrderError> {
        let parcel = lynerrum_orders::Parcel {
            shipment: Uuid::now_v7(),
            carrier: "Example Post".into(),
            tracking: Some("EP123".into()),
            lines: units.iter().copied().collect(),
        };
        in_tx!(self.t.db, &self.a, |tx| lynerrum_orders::dispatch(
            tx,
            &self.vault,
            order,
            &parcel,
            "staff:test"
        ))?;
        Ok(parcel.shipment)
    }

    pub async fn deliver(&self, order: Uuid, shipment: Uuid) -> Result<(), OrderError> {
        in_tx!(self.t.db, &self.a, |tx| lynerrum_orders::deliver(
            tx,
            &self.vault,
            order,
            shipment,
            "staff:test"
        ))
    }

    pub async fn cancel(&self, order: Uuid) -> Result<(), OrderError> {
        in_tx!(self.t.db, &self.a, |tx| lynerrum_orders::cancel(
            tx,
            &self.vault,
            order,
            Some("Changed my mind"),
            "shopper"
        ))
    }

    pub async fn refund(&self, order: Uuid, amount: i64, restock: bool) -> Result<(), OrderError> {
        self.refund_of(order, None, amount, restock).await
    }

    pub async fn refund_of(
        &self,
        order: Uuid,
        payment: Option<Uuid>,
        amount: i64,
        restock: bool,
    ) -> Result<(), OrderError> {
        let request = lynerrum_orders::RefundRequest {
            refund: Uuid::now_v7(),
            payment,
            amount: inr(amount),
            reason: "A dent".into(),
            restock,
            staff: None,
        };
        in_tx!(self.t.db, &self.a, |tx| lynerrum_orders::refund(
            tx,
            &self.vault,
            order,
            &request,
            "staff:test"
        ))
    }

    pub async fn ask_return(
        &self,
        order: Uuid,
        units: &[(VariantId, u32)],
        by_staff: bool,
    ) -> Result<Uuid, OrderError> {
        let id = Uuid::now_v7();
        let units: BTreeMap<_, _> = units.iter().copied().collect();
        in_tx!(self.t.db, &self.a, |tx| lynerrum_orders::request_return(
            tx,
            &self.vault,
            order,
            id,
            &units,
            "Too small",
            "shopper",
            by_staff
        ))?;
        Ok(id)
    }

    pub async fn decide(
        &self,
        id: Uuid,
        decision: lynerrum_orders::Decision,
    ) -> Result<(), OrderError> {
        in_tx!(self.t.db, &self.a, |tx| lynerrum_orders::decide(
            tx,
            &self.vault,
            id,
            decision,
            "staff:test"
        ))
    }
}

/// An error that a careful caller can expect, and not a fault of the engine.
pub fn is_answer(error: &OrderError) -> bool {
    !matches!(
        error,
        OrderError::Broken(_) | OrderError::Db(DbError::Sql(_)) | OrderError::Money(_)
    )
}
