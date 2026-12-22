// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{TenantScope, TenantTx};
use lynerrum_kernel::{Currency, Money};
use lynerrum_storefront::{
    Block, DeliveryRules, HomeSection, Legal, PaymentMethod, ShopSettings, StorefrontError, Zone,
    delivery, delivery_rules, origins, save_delivery, save_origins, save_settings, settings,
};
use serde_json::json;
use time::OffsetDateTime;

async fn begin(t: &TestDb, scope: &TenantScope) -> TenantTx {
    t.db.tenant_tx(scope, "test").await.unwrap()
}

fn shop(name: &str) -> ShopSettings {
    ShopSettings {
        name: name.to_owned(),
        legal: Legal {
            business_name: "Example Traders".into(),
            address: "1 Example Road, Mumbai 400001".into(),
            gstin: Some("27AAPFU0939F1ZV".into()),
            support_email: "help@example.test".into(),
            support_phone: "+91 98765 43210".into(),
            grievance_officer: "Grievance Desk, grievance@example.test".into(),
        },
        payment_methods: vec![PaymentMethod::Test, PaymentMethod::Cod],
        ..ShopSettings::unset()
    }
}

fn rules(currency: Currency) -> DeliveryRules {
    DeliveryRules {
        origin_state: "27".into(),
        zones: vec![Zone {
            prefixes: vec!["40".into()],
            min_days: 1,
            max_days: 3,
            cost: Money::new(4_000, currency),
            free_above: None,
            cash_on_delivery: true,
        }],
    }
}

#[tokio::test]
async fn settings_come_back_as_they_were_saved() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut tx = begin(&t, &a).await;
    assert_eq!(settings(&mut tx).await.unwrap(), ShopSettings::unset());
    let mut new = shop("A");
    new.theme.accent = "#ABC".into();
    let saved = save_settings(&mut tx, new).await.unwrap();
    assert_eq!(saved.theme.accent, "#aabbcc");
    assert_eq!(settings(&mut tx).await.unwrap(), saved);
}

#[tokio::test]
async fn tenants_have_their_own_shop() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let mut tx = begin(&t, &a).await;
    save_settings(&mut tx, shop("A")).await.unwrap();
    save_delivery(&mut tx, &rules(Currency::INR)).await.unwrap();
    save_origins(&mut tx, &["https://a.test".into()])
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let mut tx = begin(&t, &b).await;
    assert_eq!(settings(&mut tx).await.unwrap(), ShopSettings::unset());
    assert_eq!(delivery_rules(&mut tx).await.unwrap(), None);
    assert!(origins(&mut tx).await.unwrap().is_empty());
    let now = OffsetDateTime::now_utc();
    assert_eq!(delivery(&mut tx, "400001", now).await.unwrap(), None);
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM storefront.shop")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    assert_eq!(seen, 0);
    let changed = sqlx::query("UPDATE storefront.shop SET embed_origins = '{x}'")
        .execute(tx.conn())
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 0);
    let forged = sqlx::query("INSERT INTO storefront.shop (tenant_id) VALUES ($1)")
        .bind(a.tenant().0)
        .execute(tx.conn())
        .await;
    assert!(
        forged
            .unwrap_err()
            .to_string()
            .contains("row-level security")
    );
}

#[tokio::test]
async fn delivery_follows_the_rules_and_the_payment_methods() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut tx = begin(&t, &a).await;
    save_settings(&mut tx, shop("A")).await.unwrap();
    save_delivery(&mut tx, &rules(Currency::INR)).await.unwrap();
    let now = OffsetDateTime::now_utc();
    let promise = delivery(&mut tx, "400001", now).await.unwrap().unwrap();
    assert_eq!(promise.cost.minor(), 4_000);
    assert_eq!(promise.origin_state, "27");
    assert!(promise.cash_on_delivery);
    assert_eq!(delivery(&mut tx, "560001", now).await.unwrap(), None);
    for bad in ["", "40000", "4000011", "40000x", "000001", "४००००१"] {
        assert!(delivery(&mut tx, bad, now).await.is_err(), "{bad}");
    }

    let mut no_cash = shop("A");
    no_cash.payment_methods = vec![PaymentMethod::Test];
    save_settings(&mut tx, no_cash).await.unwrap();
    let promise = delivery(&mut tx, "400001", now).await.unwrap().unwrap();
    assert!(!promise.cash_on_delivery);
}

#[tokio::test]
async fn a_shop_has_one_currency() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut tx = begin(&t, &a).await;
    let usd = Currency::parse("USD").unwrap();
    assert!(save_delivery(&mut tx, &rules(usd)).await.is_err());
    save_delivery(&mut tx, &rules(Currency::INR)).await.unwrap();
    let mut dollars = shop("A");
    dollars.currency = "USD".into();
    assert!(save_settings(&mut tx, dollars).await.is_err());
}

#[test]
fn claims_without_evidence_cannot_be_stored() {
    let hero = |title: &str, text: &str, label: &str| HomeSection::Hero {
        title: title.into(),
        text: text.into(),
        media_id: None,
        link: "/c/shirts".into(),
        link_label: label.into(),
    };
    let text = |block| HomeSection::Text {
        blocks: vec![block],
    };
    let bad = [
        hero("Flat 50% off", "All shirts", "See shirts"),
        hero("Shirts", "Hurry, only 3 left", "See shirts"),
        hero("Shirts", "All of them", "Offer ends soon"),
        hero("Offer", "ends today", "See"),
        HomeSection::Products {
            title: "Lowest prices".into(),
            category_id: None,
            limit: 8,
        },
        HomeSection::Categories {
            title: "Selling fast".into(),
        },
        text(Block::Paragraph {
            text: "It was ₹1,200".into(),
        }),
        text(Block::Heading {
            text: "Next-day delivery".into(),
        }),
        text(Block::List {
            items: vec!["Cotton".into(), "Last 5 left".into()],
        }),
    ];
    for section in bad {
        let mut settings = shop("A");
        settings.home = vec![section];
        let refused = settings.clone().checked();
        assert!(
            matches!(refused, Err(StorefrontError::Claim { .. })),
            "{settings:?}"
        );
    }
    let mut settings = shop("A");
    settings.tagline = Some("Today only!".into());
    assert!(settings.clone().checked().is_err());
    settings.tagline = Some("Cotton from Jaipur".into());
    settings.home = vec![hero("Shirts", "Made by hand", "See shirts")];
    assert!(settings.checked().is_ok());
}

#[test]
fn unknown_fields_and_markup_types_are_refused() {
    for bad in [
        json!({ "type": "html", "html": "<b>x</b>" }),
        json!({ "type": "categories", "title": "x", "css": "a{}" }),
        json!({ "type": "text", "blocks": [{ "type": "paragraph", "text": "x", "html": "y" }] }),
        json!({ "type": "products", "title": "x", "category_id": null, "limit": 8, "was": 1 }),
    ] {
        assert!(
            serde_json::from_value::<HomeSection>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    let theme = json!({ "accent": "#000", "font": "anek", "radius": 1, "mode": "auto",
        "density": "compact", "css": "body{display:none}" });
    assert!(serde_json::from_value::<lynerrum_storefront::Theme>(theme).is_err());
}

#[test]
fn every_field_is_checked() {
    let with = |change: fn(&mut ShopSettings)| {
        let mut settings = shop("A");
        change(&mut settings);
        settings.checked().is_err()
    };
    assert!(shop("A").checked().is_ok());
    assert!(with(|s| s.name = "x".repeat(81)));
    assert!(with(|s| s.name = String::new()));
    assert!(with(|s| s.name = "a\u{202e}b".into()));
    assert!(with(|s| s.currency = "inr".into()));
    assert!(with(|s| s.locale = "en-IN\" onload=\"".into()));
    assert!(with(|s| s.legal.gstin = Some("27AAPFU0939F1ZX".into())));
    assert!(with(|s| s.legal.support_email = "help".into()));
    assert!(with(|s| s.legal.support_phone = "call".into()));
    assert!(with(|s| s.legal.grievance_officer = String::new()));
    assert!(with(|s| s.payment_methods.push(PaymentMethod::Cod)));
    assert!(with(
        |s| s.home = vec![HomeSection::Categories { title: "x".into() }; 21]
    ));
    assert!(with(|s| {
        s.home = vec![HomeSection::Products {
            title: "x".into(),
            category_id: None,
            limit: 0,
        }];
    }));
}
