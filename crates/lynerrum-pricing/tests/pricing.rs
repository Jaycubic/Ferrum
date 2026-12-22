// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use lynerrum_catalog::{ProductInput, ProductState, VariantInput, create_product, variants};
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{DbError, TenantScope, TenantTx};
use lynerrum_kernel::{Currency, Money, VariantId};
use lynerrum_pricing::{
    PriceListInput, PriceListKind, PricingError, PromotionInput, PromotionKind, Quote,
    QuoteContext, QuoteLineRequest, QuoteRequest, StepKind, Tier, base_list, base_prices,
    create_list, create_promotion, lists, now, price_cart, price_history, promotions, public_key,
    redeem, release_redemptions, set_tiers, tax_classes, tax_rates, update_list, update_promotion,
    verify_quote,
};
use lynerrum_vault::Vault;
use sqlx::{Connection, PgConnection};
use time::{Duration, OffsetDateTime};
use tokio::task::JoinSet;
use uuid::Uuid;

fn inr(minor: i64) -> Money {
    Money::new(minor, Currency::INR)
}

fn vault() -> Vault {
    Vault::from_hex(&"5a".repeat(32)).unwrap()
}

fn one(unit: i64) -> [Tier; 1] {
    [Tier {
        min_quantity: 1,
        unit,
    }]
}

struct Shop {
    t: TestDb,
    scope: TenantScope,
}

#[derive(Clone, Copy)]
struct Item {
    product: Uuid,
    variant: VariantId,
}

impl Shop {
    async fn new() -> Self {
        let t = test_support::fresh().await;
        let scope = t.tenant("a").await;
        Self { t, scope }
    }

    async fn tx(&self) -> TenantTx {
        let mut tx = self.t.db.tenant_tx(&self.scope, "test").await.unwrap();
        // The machine that runs tests can stall for longer than a request may take.
        // The lock timeout stays, so requests that block each other are still found.
        sqlx::query(
            "SELECT set_config('statement_timeout', '30s', true),
                    set_config('idle_in_transaction_session_timeout', '30s', true)",
        )
        .execute(tx.conn())
        .await
        .unwrap();
        tx
    }

    /// A product with one variant, sold in packs of `pack`.
    async fn item(&self, slug: &str, price: Option<i64>, pack: i32) -> Item {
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
                hsn: None,
                tax_class: "standard".into(),
                country_of_origin: None,
                maker: None,
            },
        )
        .await
        .unwrap();
        let item = Item {
            product: made.id,
            variant: VariantId(made.variants[0].id),
        };
        if let Some(price) = price {
            let base = base_list(&mut tx).await.unwrap().id;
            set_tiers(&mut tx, base, item.variant, &one(price))
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        item
    }

    /// Writes history as if it had happened `days` ago, which only an administrator
    /// of the database can do.
    async fn past(&self, item: Item, prices: &[(i64, Option<i64>)]) {
        let mut admin = self.admin().await;
        for (days, unit) in prices {
            sqlx::query(
                "INSERT INTO pricing.price_history
                     (tenant_id, price_list_id, variant_id, at, unit)
                 SELECT tenant_id, id, $2, now() - make_interval(days => $3), $4
                 FROM pricing.price_list WHERE tenant_id = $1 AND kind = 'base'",
            )
            .bind(self.scope.tenant().0)
            .bind(item.variant.0)
            .bind(i32::try_from(*days).unwrap())
            .bind(unit)
            .execute(&mut admin)
            .await
            .unwrap();
        }
    }

    async fn admin(&self) -> PgConnection {
        let name = self.t.app_url.rsplit('/').next().unwrap();
        let (server, _) = self.t.admin_url.rsplit_once('/').unwrap();
        PgConnection::connect(&format!("{server}/{name}"))
            .await
            .unwrap()
    }

    async fn lowest(&self, item: Item) -> Option<i64> {
        let mut tx = self.tx().await;
        let infos = variants(&mut tx, &[item.variant]).await.unwrap();
        let prices = base_prices(&mut tx, &infos).await.unwrap();
        prices[&item.variant].lowest_30_days.map(Money::minor)
    }
}

fn cart(lines: &[(VariantId, u32)], coupon: Option<&str>) -> QuoteRequest {
    QuoteRequest {
        lines: lines
            .iter()
            .map(|(variant, quantity)| QuoteLineRequest {
                variant_id: variant.0,
                quantity: *quantity,
            })
            .collect(),
        coupon: coupon.map(Into::into),
        pincode: None,
    }
}

async fn price(tx: &mut TenantTx, request: &QuoteRequest) -> Result<Quote, PricingError> {
    let context = QuoteContext::shopper(now(tx).await.unwrap());
    price_cart(tx, &vault(), request, context).await
}

fn half_off(code: Option<&str>) -> PromotionInput {
    PromotionInput {
        name: "Half off".into(),
        code: code.map(Into::into),
        kind: PromotionKind::Percent,
        percent_bp: Some(5_000),
        amount: None,
        min_total: None,
        category_ids: vec![],
        product_ids: vec![],
        starts_at: OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap(),
        ends_at: None,
        max_uses: None,
        active: true,
    }
}

#[tokio::test]
async fn a_cart_is_priced_and_signed() {
    let shop = Shop::new().await;
    let (a, b) = (
        shop.item("a", Some(10_000), 1).await,
        shop.item("b", Some(5_000), 1).await,
    );
    let mut tx = shop.tx().await;
    let base = base_list(&mut tx).await.unwrap();
    let tiers = [
        Tier {
            min_quantity: 1,
            unit: 10_000,
        },
        Tier {
            min_quantity: 3,
            unit: 9_000,
        },
    ];
    set_tiers(&mut tx, base.id, a.variant, &tiers)
        .await
        .unwrap();
    // The same product twice counts as one line of three.
    let request = cart(&[(a.variant, 1), (b.variant, 2), (a.variant, 2)], None);
    let context = QuoteContext {
        shipping: Some(inr(4_900)),
        ..QuoteContext::shopper(now(&mut tx).await.unwrap())
    };
    let quote = price_cart(&mut tx, &vault(), &request, context)
        .await
        .unwrap();
    assert_eq!(quote.total, inr(27_000 + 10_000 + 4_900));
    assert_eq!(quote.lines.len(), 2);
    assert_eq!(quote.lines[0].variant_id, a.variant.0);
    let key = public_key(&vault().tenant(shop.scope.tenant())).unwrap();
    let now = now(&mut tx).await.unwrap();
    assert_eq!(verify_quote(&key, &quote, now), Ok(()));
}

#[tokio::test]
async fn what_cannot_be_bought_is_named() {
    let shop = Shop::new().await;
    let priced = shop.item("a", Some(10_000), 6).await;
    let unpriced = shop.item("b", None, 1).await;
    let nothing = VariantId(Uuid::now_v7());
    let mut tx = shop.tx().await;
    let request = cart(
        &[(priced.variant, 6), (unpriced.variant, 1), (nothing, 1)],
        None,
    );
    match price(&mut tx, &request).await {
        Err(PricingError::NotSold(ids)) => {
            assert_eq!(ids.len(), 2);
            assert!(ids.contains(&unpriced.variant) && ids.contains(&nothing));
        }
        other => panic!("{other:?}"),
    }
    match price(&mut tx, &cart(&[(priced.variant, 7)], None)).await {
        Err(PricingError::PackSize(lines)) => assert_eq!(lines, [(priced.variant, 6)]),
        other => panic!("{other:?}"),
    }
    for bad in [
        cart(&[], None),
        cart(&[(priced.variant, 0)], None),
        cart(&[(priced.variant, 1); 201], None),
    ] {
        assert!(matches!(
            price(&mut tx, &bad).await,
            Err(PricingError::Invalid(_))
        ));
    }
    lynerrum_catalog::archive_product(&mut tx, priced.product)
        .await
        .unwrap();
    let archived = price(&mut tx, &cart(&[(priced.variant, 6)], None)).await;
    assert!(matches!(archived, Err(PricingError::NotSold(_))));
}

#[tokio::test]
async fn a_contract_list_changes_the_price_only_for_its_buyer() {
    let shop = Shop::new().await;
    let item = shop.item("a", Some(11_800), 1).await;
    let mut tx = shop.tx().await;
    let list = create_list(
        &mut tx,
        &PriceListInput {
            name: "Dealers".into(),
            currency: "INR".into(),
            kind: PriceListKind::Contract,
            tax_inclusive: false,
            active: true,
        },
    )
    .await
    .unwrap();
    set_tiers(
        &mut tx,
        list.id,
        item.variant,
        &[Tier {
            min_quantity: 10,
            unit: 8_000,
        }],
    )
    .await
    .unwrap();
    let request = cart(&[(item.variant, 10)], None);
    assert_eq!(price(&mut tx, &request).await.unwrap().total, inr(118_000));
    let time = now(&mut tx).await.unwrap();
    let dealer = |list| QuoteContext {
        price_list: Some(list),
        ..QuoteContext::shopper(time)
    };
    let quote = price_cart(&mut tx, &vault(), &request, dealer(list.id))
        .await
        .unwrap();
    assert!(!quote.tax_inclusive);
    assert_eq!(quote.total, inr(94_400));
    assert!(
        quote
            .steps
            .iter()
            .any(|s| s.kind == StepKind::Contract && s.amount == inr(-20_000))
    );
    // An unknown list, such as another tenant's, gives nothing.
    let quote = price_cart(&mut tx, &vault(), &request, dealer(Uuid::now_v7()))
        .await
        .unwrap();
    assert_eq!(quote.total, inr(118_000));
}

#[tokio::test]
async fn another_tenants_prices_are_invisible() {
    let shop = Shop::new().await;
    let item = shop.item("a", Some(10_000), 1).await;
    let mut tx = shop.tx().await;
    let list = base_list(&mut tx).await.unwrap();
    let promotion = create_promotion(&mut tx, &half_off(Some("HALF")))
        .await
        .unwrap();
    let order = Uuid::now_v7();
    redeem(&mut tx, &[promotion.id], order).await.unwrap();
    tx.commit().await.unwrap();

    let other = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&other, "test").await.unwrap();
    let input = |list: &lynerrum_pricing::PriceList| PriceListInput {
        name: "Mine now".into(),
        currency: list.currency.clone(),
        kind: list.kind,
        tax_inclusive: list.tax_inclusive,
        active: true,
    };
    let not_found = |result: Result<(), PricingError>| {
        assert!(matches!(result, Err(PricingError::NotFound)), "{result:?}");
    };
    assert!(promotions(&mut tx).await.unwrap().is_empty());
    assert_ne!(lists(&mut tx).await.unwrap()[0].id, list.id);
    assert_eq!(lists(&mut tx).await.unwrap().len(), 1);
    not_found(
        update_list(&mut tx, list.id, &input(&list))
            .await
            .map(|_| ()),
    );
    not_found(
        set_tiers(&mut tx, list.id, item.variant, &one(1))
            .await
            .map(|_| ()),
    );
    not_found(price_history(&mut tx, item.variant).await.map(|_| ()));
    not_found(
        update_promotion(&mut tx, promotion.id, &half_off(None))
            .await
            .map(|_| ()),
    );
    not_found(redeem(&mut tx, &[promotion.id], Uuid::now_v7()).await);
    assert_eq!(release_redemptions(&mut tx, order).await.unwrap(), 0);
    let theirs = price(&mut tx, &cart(&[(item.variant, 1)], None)).await;
    assert!(matches!(theirs, Err(PricingError::NotSold(_))));
    // Every table on its own, in case a function above filters by itself.
    for table in [
        "SELECT count(*) FROM pricing.price",
        "SELECT count(*) FROM pricing.price_history",
        "SELECT count(*) FROM pricing.promotion",
        "SELECT count(*) FROM pricing.redemption",
    ] {
        let rows: i64 = sqlx::query_scalar(table)
            .fetch_one(tx.conn())
            .await
            .unwrap();
        assert_eq!(rows, 0, "{table}");
    }
}

#[tokio::test]
async fn the_lowest_price_comes_from_history() {
    let shop = Shop::new().await;
    // A price that began today, with these before it.
    for (n, (past, lowest)) in [
        (vec![], None),
        // On sale for ten days only: no 30 days to speak of.
        (vec![(10, Some(9_000))], None),
        (vec![(40, Some(12_000))], Some(12_000)),
        (
            vec![(40, Some(12_000)), (20, Some(9_000)), (5, Some(15_000))],
            Some(9_000),
        ),
        // What was cheaper before those 30 days does not count.
        (vec![(90, Some(5_000)), (40, Some(12_000))], Some(12_000)),
        // Raised for a day to make the discount look better.
        (vec![(90, Some(10_000)), (1, Some(99_000))], Some(10_000)),
        // Not for sale when the 30 days began.
        (
            vec![(90, Some(9_000)), (40, None), (20, Some(12_000))],
            None,
        ),
        (
            vec![(90, Some(9_000)), (20, None), (10, Some(12_000))],
            Some(9_000),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let item = shop.item(&format!("p-{n}"), None, 1).await;
        let mut tx = shop.tx().await;
        let base = base_list(&mut tx).await.unwrap().id;
        tx.commit().await.unwrap();
        shop.past(item, &past).await;
        let mut tx = shop.tx().await;
        set_tiers(&mut tx, base, item.variant, &one(10_000))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(shop.lowest(item).await, lowest, "{past:?}");
    }
}

#[tokio::test]
async fn after_a_promotion_there_is_no_honest_lowest_price() {
    let shop = Shop::new().await;
    let (a, b) = (shop.item("a", None, 1).await, shop.item("b", None, 1).await);
    let mut tx = shop.tx().await;
    let base = base_list(&mut tx).await.unwrap().id;
    // It runs for a moment, on one product only.
    let mut offer = half_off(None);
    offer.product_ids = vec![a.product];
    let made = create_promotion(&mut tx, &offer).await.unwrap();
    tx.commit().await.unwrap();
    for item in [a, b] {
        shop.past(item, &[(40, Some(12_000))]).await;
    }
    let mut tx = shop.tx().await;
    offer.active = false;
    let ended = update_promotion(&mut tx, made.id, &offer).await.unwrap();
    assert!(!ended.active && ended.ends_at.is_some());
    for item in [a, b] {
        set_tiers(&mut tx, base, item.variant, &one(10_000))
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(shop.lowest(a).await, None);
    assert_eq!(shop.lowest(b).await, Some(12_000));

    // And the shop cannot make it look as if it had never run.
    let mut tx = shop.tx().await;
    offer.ends_at = ended.ends_at;
    for change in [
        PromotionInput {
            product_ids: vec![b.product],
            ..offer.clone()
        },
        PromotionInput {
            code: Some("SECRET".into()),
            ..offer.clone()
        },
        PromotionInput {
            ends_at: Some(offer.starts_at + Duration::days(1)),
            ..offer.clone()
        },
        PromotionInput {
            starts_at: ended.ends_at.unwrap() - Duration::seconds(1),
            ..offer.clone()
        },
        PromotionInput {
            active: true,
            ..offer.clone()
        },
    ] {
        let refused = update_promotion(&mut tx, made.id, &change).await;
        assert!(
            matches!(refused, Err(PricingError::NotAllowed(_))),
            "{refused:?}"
        );
    }
    update_promotion(
        &mut tx,
        made.id,
        &PromotionInput {
            name: "Old".into(),
            ..offer
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn nobody_can_write_change_or_delete_price_history() {
    let shop = Shop::new().await;
    let item = shop.item("a", Some(10_000), 1).await;
    let mut tx = shop.tx().await;
    let base = base_list(&mut tx).await.unwrap().id;
    set_tiers(&mut tx, base, item.variant, &one(9_000))
        .await
        .unwrap();
    // The same price again is not a change.
    set_tiers(&mut tx, base, item.variant, &one(9_000))
        .await
        .unwrap();
    set_tiers(&mut tx, base, item.variant, &[]).await.unwrap();
    let history = price_history(&mut tx, item.variant).await.unwrap();
    let units: Vec<_> = history.iter().map(|p| p.unit.map(Money::minor)).collect();
    assert_eq!(units, [None, Some(9_000), Some(10_000)]);
    tx.commit().await.unwrap();

    let insert =
        "INSERT INTO pricing.price_history (tenant_id, price_list_id, variant_id, at, unit)
                  SELECT tenant_id, price_list_id, variant_id, at - interval '40 days', 99000
                  FROM pricing.price_history LIMIT 1";
    let changes = [
        "UPDATE pricing.price_history SET unit = 99000",
        "DELETE FROM pricing.price_history",
        "TRUNCATE pricing.price_history",
    ];
    for sql in std::iter::once(insert).chain(changes) {
        let mut tx = shop.tx().await;
        let refused = sqlx::query(sql).execute(tx.conn()).await.unwrap_err();
        assert_eq!(
            refused.as_database_error().unwrap().code().unwrap(),
            "42501",
            "{sql}"
        );
    }
    // Not the worker, and not even an administrator.
    let mut worker = PgConnection::connect(&shop.t.worker_url).await.unwrap();
    let mut admin = shop.admin().await;
    for sql in changes {
        assert!(
            sqlx::query(sql).execute(&mut worker).await.is_err(),
            "{sql}"
        );
        let refused = sqlx::query(sql).execute(&mut admin).await.unwrap_err();
        assert_eq!(
            refused.as_database_error().unwrap().code().unwrap(),
            "23001",
            "{sql}"
        );
    }
    // Nor can a price be moved away from its history.
    let mut tx = shop.tx().await;
    let moved = sqlx::query("UPDATE pricing.price SET variant_id = uuidv7()")
        .execute(tx.conn())
        .await;
    assert!(moved.is_err());
}

#[tokio::test]
async fn tiers_must_fall_and_lists_keep_their_meaning() {
    let shop = Shop::new().await;
    let item = shop.item("a", Some(10_000), 1).await;
    let mut tx = shop.tx().await;
    let base = base_list(&mut tx).await.unwrap();
    let tier = |min_quantity, unit| Tier { min_quantity, unit };
    for bad in [
        vec![tier(1, 0)],
        vec![tier(1, -5)],
        vec![tier(0, 5)],
        vec![tier(2, 5)],
        vec![tier(1, 5), tier(2, 5)],
        vec![tier(1, 5), tier(2, 6)],
        vec![tier(1, 5), tier(1, 4)],
        (0..21).map(|n| tier(n + 1, i64::from(100 - n))).collect(),
    ] {
        let refused = set_tiers(&mut tx, base.id, item.variant, &bad).await;
        assert!(matches!(refused, Err(PricingError::Invalid(_))), "{bad:?}");
    }
    let input = PriceListInput {
        name: "Shop".into(),
        currency: "INR".into(),
        kind: PriceListKind::Base,
        tax_inclusive: true,
        active: true,
    };
    for bad in [
        PriceListInput {
            tax_inclusive: false,
            ..input.clone()
        },
        PriceListInput {
            currency: "USD".into(),
            ..input.clone()
        },
        PriceListInput {
            active: false,
            ..input.clone()
        },
        PriceListInput {
            kind: PriceListKind::Contract,
            ..input.clone()
        },
    ] {
        let refused = update_list(&mut tx, base.id, &bad).await;
        assert!(
            matches!(refused, Err(PricingError::NotAllowed(_))),
            "{bad:?}"
        );
    }
    assert!(matches!(
        create_list(&mut tx, &input).await,
        Err(PricingError::BaseExists)
    ));
    assert_eq!(
        update_list(&mut tx, base.id, &input).await.unwrap().name,
        "Shop"
    );
}

/// Retries when told that the database is busy, as a caller would.
async fn try_redeem(shop: &Shop, promotion: Uuid, order: Uuid) -> bool {
    for _ in 0..30 {
        let Ok(mut tx) = shop.t.db.tenant_tx(&shop.scope, "test").await else {
            continue;
        };
        match redeem(&mut tx, &[promotion], order).await {
            Ok(()) => {
                tx.commit().await.unwrap();
                return true;
            }
            Err(PricingError::PromotionUsedUp) => return false,
            Err(PricingError::Db(DbError::Busy)) => {}
            Err(error) => panic!("{error}"),
        }
    }
    panic!("still busy after 30 attempts");
}

#[tokio::test]
async fn a_hundred_buyers_and_ten_coupons() {
    let shop = std::sync::Arc::new(Shop::new().await);
    let item = shop.item("a", Some(10_000), 1).await;
    let mut tx = shop.tx().await;
    let limited = PromotionInput {
        max_uses: Some(10),
        ..half_off(Some("half"))
    };
    let coupon = create_promotion(&mut tx, &limited).await.unwrap();
    assert_eq!(coupon.code.as_deref(), Some("HALF"));
    let request = cart(&[(item.variant, 1)], Some(" half "));
    let quote = price(&mut tx, &request).await.unwrap();
    assert_eq!(
        (quote.total, quote.promotion_ids),
        (inr(5_000), vec![coupon.id])
    );
    tx.commit().await.unwrap();

    let mut buyers = JoinSet::new();
    for _ in 0..100 {
        let shop = shop.clone();
        buyers.spawn(async move {
            let order = Uuid::now_v7();
            try_redeem(&shop, coupon.id, order).await.then_some(order)
        });
    }
    let winners: Vec<Uuid> = buyers.join_all().await.into_iter().flatten().collect();
    assert_eq!(winners.len(), 10);
    let mut tx = shop.tx().await;
    assert_eq!(promotions(&mut tx).await.unwrap()[0].uses, 10);
    let late = price(&mut tx, &request).await;
    assert!(matches!(late, Err(PricingError::CouponNotValid)));

    // One lapses, twice at that, and one place is free again.
    assert_eq!(release_redemptions(&mut tx, winners[0]).await.unwrap(), 1);
    assert_eq!(release_redemptions(&mut tx, winners[0]).await.unwrap(), 0);
    tx.commit().await.unwrap();
    assert!(try_redeem(&shop, coupon.id, Uuid::now_v7()).await);
    assert!(!try_redeem(&shop, coupon.id, Uuid::now_v7()).await);
    // An order that has it already keeps it.
    assert!(try_redeem(&shop, coupon.id, winners[1]).await);
}

#[tokio::test]
async fn one_order_at_once_counts_once() {
    let shop = std::sync::Arc::new(Shop::new().await);
    let mut tx = shop.tx().await;
    let coupon = create_promotion(&mut tx, &half_off(Some("ONCE")))
        .await
        .unwrap()
        .id;
    tx.commit().await.unwrap();
    let order = Uuid::now_v7();
    let mut calls = JoinSet::new();
    for _ in 0..10 {
        let shop = shop.clone();
        calls.spawn(async move { try_redeem(&shop, coupon, order).await });
    }
    assert!(calls.join_all().await.into_iter().all(|done| done));
    let mut tx = shop.tx().await;
    assert_eq!(promotions(&mut tx).await.unwrap()[0].uses, 1);
}

#[tokio::test]
async fn promotions_reach_only_what_they_name() {
    let shop = Shop::new().await;
    let (a, b) = (
        shop.item("a", Some(10_000), 1).await,
        shop.item("b", Some(10_000), 1).await,
    );
    let mut tx = shop.tx().await;
    let mut offer = half_off(None);
    offer.product_ids = vec![a.product];
    create_promotion(&mut tx, &offer).await.unwrap();
    let mut later = half_off(None);
    later.starts_at = now(&mut tx).await.unwrap() + Duration::days(1);
    create_promotion(&mut tx, &later).await.unwrap();
    let mut off = half_off(None);
    off.active = false;
    create_promotion(&mut tx, &off).await.unwrap();
    let request = cart(&[(a.variant, 1), (b.variant, 1)], None);
    let quote = price(&mut tx, &request).await.unwrap();
    assert_eq!(quote.lines[0].total, inr(5_000));
    assert_eq!(quote.lines[1].total, inr(10_000));

    for code in ["NOPE", "a", "';--"] {
        let refused = price(&mut tx, &cart(&[(a.variant, 1)], Some(code))).await;
        assert!(
            matches!(refused, Err(PricingError::CouponNotValid)),
            "{code}"
        );
    }
    create_promotion(&mut tx, &half_off(Some("SAME")))
        .await
        .unwrap();
    let foreign = PromotionInput {
        product_ids: vec![Uuid::now_v7()],
        ..half_off(None)
    };
    assert!(matches!(
        create_promotion(&mut tx, &foreign).await,
        Err(PricingError::Invalid(_))
    ));
    let mut both = half_off(None);
    both.amount = Some(inr(5));
    assert!(matches!(
        create_promotion(&mut tx, &both).await,
        Err(PricingError::Invalid(_))
    ));
    let taken = create_promotion(&mut tx, &half_off(Some("same"))).await;
    assert!(matches!(taken, Err(PricingError::CodeTaken)));
}

#[tokio::test]
async fn every_tax_class_has_a_rate_today() {
    let shop = Shop::new().await;
    let mut tx = shop.tx().await;
    let today = now(&mut tx).await.unwrap();
    let rates = tax_rates(&mut tx, today).await.unwrap();
    for class in tax_classes(&mut tx).await.unwrap() {
        assert_eq!(rates[&class.code][0].over, 0, "{}", class.code);
    }
    assert_eq!(rates["standard"][0].rate_bp, 1_800);
    assert_eq!(rates["clothing"].len(), 2);
    // Midnight in India is half past six in the evening in London.
    let eve = OffsetDateTime::from_unix_timestamp(1_758_479_399).unwrap();
    assert!(tax_rates(&mut tx, eve).await.unwrap().is_empty());
    let first = tax_rates(&mut tx, eve + Duration::seconds(1))
        .await
        .unwrap();
    assert_eq!(first.len(), rates.len());
}
