// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use lynerrum_kernel::{Currency, Money, Qty, TenantId, VariantId};
use lynerrum_pricing::{
    Discount, InputLine, Prices, ProposedDiscount, Quote, QuoteError, QuoteInputs, RateBand,
    StepKind, Tier, Value, VerifyError, canonical_json, public_key, quote, sign_quote, split_tax,
    verify_quote,
};
use lynerrum_vault::Vault;
use proptest::prelude::*;
use serde_json::json;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

const NOW: i64 = 1_798_000_000;

fn id(n: u128) -> VariantId {
    VariantId(Uuid::from_u128(n))
}

fn inr(minor: i64) -> Money {
    Money::new(minor, Currency::INR)
}

fn tiers(list: &[(u32, i64)]) -> Vec<Tier> {
    list.iter()
        .map(|&(min_quantity, unit)| Tier { min_quantity, unit })
        .collect()
}

fn line(n: u128, quantity: u32, list: &[(u32, i64)]) -> InputLine {
    InputLine {
        variant: id(n),
        sku: format!("SKU-{n}"),
        title: format!("Product {n}"),
        quantity: Qty::new(quantity).unwrap(),
        base: Some(Prices {
            tiers: tiers(list),
            tax_inclusive: true,
        }),
        contract: None,
        rates: vec![RateBand {
            over: 0,
            rate_bp: 1_800,
        }],
        lowest_30_days: None,
    }
}

fn inputs(lines: Vec<InputLine>) -> QuoteInputs {
    QuoteInputs {
        id: Uuid::from_u128(1),
        now: OffsetDateTime::from_unix_timestamp(NOW).unwrap(),
        currency: Currency::INR,
        tax_inclusive: true,
        lines,
        promotions: Vec::new(),
        coupon: None,
        proposed: Vec::new(),
        shipping: 0,
    }
}

fn discount(n: u128, value: Value) -> Discount {
    Discount {
        id: Uuid::from_u128(n),
        label: format!("Discount {n}"),
        value,
        min_total: None,
        only: None,
    }
}

fn kinds(quote: &Quote) -> Vec<(StepKind, i64)> {
    quote
        .steps
        .iter()
        .map(|step| (step.kind, step.amount.minor()))
        .collect()
}

#[test]
fn every_step_in_its_order() {
    let mut a = line(1, 10, &[(1, 10_000), (10, 9_000)]);
    a.contract = Some(Prices {
        tiers: tiers(&[(1, 8_000), (5, 7_000)]),
        tax_inclusive: false,
    });
    a.base.as_mut().unwrap().tax_inclusive = false;
    let mut cart = inputs(vec![a]);
    cart.tax_inclusive = false;
    cart.promotions = vec![discount(5, Value::Percent(1_000))];
    cart.coupon = Some(("TEN".into(), discount(6, Value::Amount(3_000))));
    cart.proposed = vec![ProposedDiscount {
        label: "Loyalty".into(),
        amount: 1_000,
        variant_id: None,
    }];
    cart.shipping = 5_000;
    let quote = quote(&cart).unwrap();
    assert_eq!(
        kinds(&quote),
        [
            (StepKind::Base, 100_000),
            (StepKind::Contract, -20_000),
            (StepKind::Tier, -10_000),
            (StepKind::Promotion, -7_000),
            (StepKind::Coupon, -3_000),
            (StepKind::Extension, -1_000),
            (StepKind::Shipping, 5_000),
            (StepKind::Tax, 11_520), // 18% of 59,000 and of 5,000
        ]
    );
    assert_eq!(quote.total, inr(75_520));
    assert_eq!(
        quote.promotion_ids,
        [Uuid::from_u128(5), Uuid::from_u128(6)]
    );
    assert_eq!(quote.lines[0].unit, inr(7_000));
    assert_eq!(quote.lines[0].total, inr(59_000));
    assert_eq!(quote.expires_at - quote.created_at, Duration::minutes(15));
}

#[test]
fn tax_inside_the_price_is_shown_and_not_added() {
    let quote = quote(&inputs(vec![line(1, 1, &[(1, 118_000)])])).unwrap();
    assert_eq!((quote.total, quote.tax), (inr(118_000), inr(18_000)));
}

#[test]
fn only_the_best_promotion_applies() {
    let mut cart = inputs(vec![line(1, 1, &[(1, 10_000)]), line(2, 1, &[(1, 20_000)])]);
    let mut small = discount(3, Value::Percent(5_000));
    small.only = Some(BTreeSet::from([id(1)]));
    let mut unreached = discount(4, Value::Percent(10_000));
    unreached.min_total = Some(30_001);
    cart.promotions = vec![small, unreached, discount(5, Value::Percent(2_000))];
    let first = quote(&cart).unwrap();
    assert_eq!(
        (first.discount, first.promotion_ids),
        (inr(6_000), vec![Uuid::from_u128(5)])
    );
}

#[test]
fn a_coupon_that_gives_nothing_is_refused() {
    let mut cart = inputs(vec![line(1, 1, &[(1, 10_000)])]);
    let mut coupon = discount(3, Value::Amount(500));
    coupon.only = Some(BTreeSet::new());
    cart.coupon = Some(("NONE".into(), coupon.clone()));
    assert_eq!(quote(&cart), Err(QuoteError::CouponNotValid));
    coupon.only = None;
    coupon.min_total = Some(10_001);
    cart.coupon = Some(("NONE".into(), coupon));
    assert_eq!(quote(&cart), Err(QuoteError::CouponNotValid));
}

#[test]
fn proposals_from_outside_cannot_raise_a_price_or_go_below_zero() {
    let mut cart = inputs(vec![line(1, 1, &[(1, 10_000)]), line(2, 1, &[(1, 5_000)])]);
    let propose = |amount, label: &str, variant: Option<u128>| {
        vec![ProposedDiscount {
            label: label.into(),
            amount,
            variant_id: variant.map(Uuid::from_u128),
        }]
    };
    for (amount, label) in [(0, "x"), (-5, "x"), (5, " "), (5, "a\nb")] {
        cart.proposed = propose(amount, label, None);
        assert!(matches!(quote(&cart), Err(QuoteError::Invalid(_))));
    }
    cart.proposed = propose(i64::MAX, "Everything", None);
    assert_eq!(quote(&cart).unwrap().total, inr(0));
    cart.proposed = propose(i64::MAX, "One", Some(1));
    assert_eq!(quote(&cart).unwrap().total, inr(5_000));
    cart.proposed = propose(100, "Unknown product", Some(9));
    assert_eq!(quote(&cart).unwrap().total, inr(15_000));
}

#[test]
fn clothing_changes_its_rate_at_the_limit() {
    let bands = vec![
        RateBand {
            over: 0,
            rate_bp: 500,
        },
        RateBand {
            over: 250_000,
            rate_bp: 1_800,
        },
    ];
    let rate = |unit: i64, quantity: u32, inclusive: bool, off: i64| {
        let mut shirt = line(1, quantity, &[(1, unit)]);
        shirt.rates = bands.clone();
        shirt.base.as_mut().unwrap().tax_inclusive = inclusive;
        let mut cart = inputs(vec![shirt]);
        cart.tax_inclusive = inclusive;
        if off > 0 {
            cart.promotions = vec![discount(2, Value::Amount(off))];
        }
        quote(&cart).unwrap().lines[0].tax_rate_bp
    };
    assert_eq!(rate(250_000, 1, false, 0), 500);
    assert_eq!(rate(250_001, 1, false, 0), 1_800);
    // The limit is for one unit, not for the line.
    assert_eq!(rate(250_000, 7, false, 0), 500);
    // 2,625 with 5% inside is 2,500 before tax.
    assert_eq!(rate(262_500, 1, true, 0), 500);
    assert_eq!(rate(262_600, 1, true, 0), 1_800);
    // The price after the discount counts.
    assert_eq!(rate(260_000, 1, false, 10_000), 500);
}

#[test]
fn lists_with_and_without_tax_can_meet() {
    let mut a = line(1, 1, &[(1, 11_800)]);
    a.contract = Some(Prices {
        tiers: tiers(&[(1, 9_000)]),
        tax_inclusive: false,
    });
    let mut cart = inputs(vec![a, line(2, 1, &[(1, 11_800)])]);
    cart.tax_inclusive = false;
    let quote = quote(&cart).unwrap();
    assert_eq!(quote.lines[0].unit, inr(9_000));
    assert_eq!(quote.lines[1].unit, inr(10_000));
    assert_eq!(quote.total, inr(22_420));
}

#[test]
fn a_contract_from_ten_units_leaves_nine_at_the_shop_price() {
    let price = |quantity| {
        let mut a = line(1, quantity, &[(1, 10_000)]);
        a.lowest_30_days = Some(12_000);
        a.contract = Some(Prices {
            tiers: tiers(&[(10, 7_000)]),
            tax_inclusive: true,
        });
        let line = quote(&inputs(vec![a])).unwrap().lines.remove(0);
        (line.unit, line.lowest_30_days)
    };
    assert_eq!(price(9), (inr(10_000), Some(inr(12_000))));
    // The shop's past prices say nothing about a contract price.
    assert_eq!(price(10), (inr(7_000), None));
}

#[test]
fn impossible_carts_are_errors() {
    assert!(matches!(
        quote(&inputs(vec![])),
        Err(QuoteError::Invalid(_))
    ));
    let mut unpriced = line(1, 1, &[]);
    unpriced.base = None;
    assert_eq!(
        quote(&inputs(vec![unpriced])),
        Err(QuoteError::NoPrice(id(1)))
    );
    let huge = line(1, 1_000_000, &[(1, 1_000_000_000_000)]);
    assert_eq!(quote(&inputs(vec![huge])), Err(QuoteError::TooLarge));
    let twice = vec![line(1, 1_000_000, &[(1, 1)]), line(1, 1, &[(1, 1)])];
    assert!(matches!(quote(&inputs(twice)), Err(QuoteError::Invalid(_))));
}

#[test]
fn a_changed_quote_does_not_verify() {
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    let shop = vault.tenant(TenantId(Uuid::from_u128(1)));
    let other = vault.tenant(TenantId(Uuid::from_u128(2)));
    let mut good = quote(&inputs(vec![line(1, 2, &[(1, 10_000)])])).unwrap();
    sign_quote(&shop, &mut good).unwrap();
    let key = public_key(&shop).unwrap();
    let now = OffsetDateTime::from_unix_timestamp(NOW).unwrap();
    assert_eq!(verify_quote(&key, &good, now), Ok(()));

    let json = serde_json::to_string(&good).unwrap();
    let received: Quote = serde_json::from_str(&json).unwrap();
    assert_eq!(verify_quote(&key, &received, now), Ok(()));

    let mut cheaper = good.clone();
    cheaper.total = inr(1);
    let mut relabelled = good.clone();
    relabelled.steps[0].label.push('!');
    let mut longer = good.clone();
    longer.expires_at += Duration::days(1);
    for bad in [&cheaper, &relabelled, &longer] {
        assert_eq!(verify_quote(&key, bad, now), Err(VerifyError::BadSignature));
    }
    let others = public_key(&other).unwrap();
    assert_eq!(
        verify_quote(&others, &good, now),
        Err(VerifyError::BadSignature)
    );
    let late = now + Duration::minutes(15);
    assert_eq!(verify_quote(&key, &good, late), Err(VerifyError::Expired));
}

/// Other programs check their own code against this file.
#[test]
fn the_published_test_vector_is_right() {
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    let shop = vault.tenant(TenantId(Uuid::from_u128(1)));
    let mut shirt = line(1, 2, &[(1, 49_900), (2, 47_450)]);
    shirt.title = "Cotton \"Everyday\" shirt, M / नीला".into();
    shirt.lowest_30_days = Some(52_000);
    let mut cart = inputs(vec![shirt, line(2, 1, &[(1, 12_345)])]);
    cart.coupon = Some(("WELCOME10".into(), discount(7, Value::Percent(1_000))));
    cart.shipping = 4_900;
    let mut quote = quote(&cart).unwrap();
    sign_quote(&shop, &mut quote).unwrap();
    let mut unsigned = serde_json::to_value(&quote).unwrap();
    unsigned.as_object_mut().unwrap().remove("signature");
    let vector = json!({
        "about": "A signed quote. `message` is the canonical JSON of `quote` without `signature`; the rules are at the top of crates/lynerrum-pricing/src/sign.rs. `public_key` and `signature` are base64url without padding.",
        "public_key": public_key(&shop).unwrap(),
        "message": canonical_json(&unsigned),
        "quote": quote,
    });
    let file = include_str!("../../../clients/ts/test-vectors/quote.json");
    let file: serde_json::Value = serde_json::from_str(file).unwrap();
    assert!(
        file == vector,
        "VECTOR\n{}\nEND",
        serde_json::to_string_pretty(&vector).unwrap()
    );
}

#[test]
fn canonical_json_sorts_and_escapes() {
    let value = json!({ "b": [1, -2, null, true], "a": { "z": "é\"\\\n\u{1}/", "A": "" } });
    assert_eq!(
        canonical_json(&value),
        "{\"a\":{\"A\":\"\",\"z\":\"é\\\"\\\\\\n\\u0001/\"},\"b\":[1,-2,null,true]}"
    );
}

fn some_tiers() -> impl Strategy<Value = Vec<Tier>> {
    (
        100_i64..5_000_000,
        prop::collection::vec((1_u32..50, 1_i64..50), 0..4),
    )
        .prop_map(|(first, more)| {
            let mut tiers = vec![Tier {
                min_quantity: 1,
                unit: first,
            }];
            for (quantity, less) in more {
                let last = *tiers.last().unwrap();
                tiers.push(Tier {
                    min_quantity: last.min_quantity + quantity,
                    unit: (last.unit - less).max(1),
                });
            }
            tiers
        })
}

fn some_rates() -> impl Strategy<Value = Vec<RateBand>> {
    let flat = |rate_bp| vec![RateBand { over: 0, rate_bp }];
    prop::sample::select(vec![
        flat(0),
        flat(25),
        flat(500),
        flat(1_800),
        flat(4_000),
        vec![
            RateBand {
                over: 0,
                rate_bp: 500,
            },
            RateBand {
                over: 250_000,
                rate_bp: 1_800,
            },
        ],
    ])
}

fn some_prices() -> impl Strategy<Value = Prices> {
    (some_tiers(), any::<bool>()).prop_map(|(tiers, tax_inclusive)| Prices {
        tiers,
        tax_inclusive,
    })
}

fn some_line() -> impl Strategy<Value = InputLine> {
    (
        0_u128..8,
        1_u32..200,
        some_prices(),
        prop::option::of(some_prices()),
        some_rates(),
    )
        .prop_map(|(n, quantity, base, contract, rates)| InputLine {
            base: Some(base),
            contract,
            rates,
            ..line(n, quantity, &[])
        })
}

fn some_value() -> impl Strategy<Value = Value> {
    prop_oneof![
        (1_u32..=10_000).prop_map(Value::Percent),
        (1_i64..50_000_000).prop_map(Value::Amount),
    ]
}

fn some_discount() -> impl Strategy<Value = Discount> {
    (
        10_u128..1_000,
        some_value(),
        prop::option::of(0_i64..1_000_000),
        prop::option::of(prop::collection::btree_set((0_u128..8).prop_map(id), 1..4)),
    )
        .prop_map(|(n, value, min_total, only)| Discount {
            min_total,
            only,
            ..discount(n, value)
        })
}

/// Lines of the same product have the same prices, as they would from the database.
fn some_cart() -> impl Strategy<Value = QuoteInputs> {
    (
        prop::collection::vec(some_line(), 1..8),
        any::<bool>(),
        prop::collection::vec(some_discount(), 0..4),
        prop::option::of(some_value()),
        prop::collection::vec((1_i64..1_000_000, prop::option::of(0_u128..8)), 0..3),
        0_i64..100_000,
    )
        .prop_map(
            |(mut lines, tax_inclusive, mut promotions, coupon, proposed, shipping)| {
                for (n, promotion) in (100..).zip(&mut promotions) {
                    promotion.id = Uuid::from_u128(n);
                }
                for i in 1..lines.len() {
                    if let Some(same) = lines[..i].iter().find(|l| l.variant == lines[i].variant) {
                        lines[i] = InputLine {
                            quantity: lines[i].quantity,
                            ..same.clone()
                        };
                    }
                }
                QuoteInputs {
                    tax_inclusive,
                    promotions,
                    coupon: coupon.map(|value| ("CODE".into(), discount(9, value))),
                    proposed: proposed
                        .into_iter()
                        .map(|(amount, variant)| ProposedDiscount {
                            label: "Proposed".into(),
                            amount,
                            variant_id: variant.map(Uuid::from_u128),
                        })
                        .collect(),
                    shipping,
                    ..inputs(lines)
                }
            },
        )
}

/// A promotion can leave nothing for the coupon, which is then refused.
fn quote_of(mut cart: QuoteInputs) -> Quote {
    match quote(&cart) {
        Err(QuoteError::CouponNotValid) => {
            cart.coupon = None;
            quote(&cart).unwrap()
        }
        answer => answer.unwrap(),
    }
}

fn sum(amounts: impl Iterator<Item = Money>) -> i64 {
    amounts.map(Money::minor).sum()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn everything_adds_up_and_nothing_is_negative(cart in some_cart()) {
        let q = quote_of(cart);
        prop_assert_eq!(sum(q.steps.iter().map(|s| s.amount)), q.total.minor());
        let tax_added = if q.tax_inclusive { 0 } else { q.tax.minor() };
        prop_assert_eq!(
            q.subtotal.minor() - q.discount.minor() + q.shipping.minor() + tax_added,
            q.total.minor()
        );
        prop_assert_eq!(
            sum(q.lines.iter().map(|l| l.total)),
            q.subtotal.minor() - q.discount.minor()
        );
        prop_assert_eq!(
            sum(q.lines.iter().map(|l| l.tax)) + q.shipping_tax.minor(),
            q.tax.minor()
        );
        for amount in [q.subtotal, q.discount, q.shipping, q.shipping_tax, q.tax, q.total] {
            prop_assert!(amount.minor() >= 0);
        }
        for line in &q.lines {
            prop_assert!(line.total.minor() >= 0 && line.tax.minor() >= 0);
            prop_assert!(line.total.minor() <= line.unit.minor() * i64::from(line.quantity));
        }
    }

    #[test]
    fn the_order_of_lines_and_promotions_does_not_matter(
        (cart, lines) in some_cart()
            .prop_flat_map(|c| (Just(c.clone()), Just(c.lines).prop_shuffle())),
    ) {
        let mut turned = QuoteInputs { lines, ..cart.clone() };
        turned.promotions.reverse();
        let (mut a, mut b) = (quote_of(cart), quote_of(turned));
        a.lines.sort_by_key(|l| l.variant_id);
        b.lines.sort_by_key(|l| l.variant_id);
        prop_assert_eq!(a, b);
    }

    #[test]
    fn more_units_in_a_tier_never_cost_less(
        prices in some_prices(),
        rate_bp in prop::sample::select(vec![0_u32, 25, 500, 1_800, 4_000]),
        inclusive: bool,
        quantity in 1_u32..200,
        more in 1_u32..200,
        promotion in prop::option::of(some_value()),
        coupon in prop::option::of(some_value()),
    ) {
        let tier = |q: u32| prices.tiers.iter().rposition(|t| t.min_quantity <= q);
        let total = |quantity: u32| {
            let mut only = line(1, quantity, &[]);
            only.base = Some(prices.clone());
            only.rates = vec![RateBand { over: 0, rate_bp }];
            let mut cart = inputs(vec![only]);
            cart.tax_inclusive = inclusive;
            cart.promotions = promotion.map(|v| discount(2, v)).into_iter().collect();
            cart.coupon = coupon.map(|v| ("C".into(), discount(3, v)));
            quote(&cart).map(|q| (q.total.minor(), q.lines[0].unit.minor()))
        };
        if let (Ok(few), Ok(many)) = (total(quantity), total(quantity + more)) {
            prop_assert!(many.1 <= few.1, "one unit became dearer");
            if tier(quantity) == tier(quantity + more) {
                prop_assert!(many.0 >= few.0, "{many:?} is less than {few:?}");
            }
        }
    }

    #[test]
    fn a_split_tax_adds_up(minor in 0_i64..1_000_000_000_000) {
        let within = split_tax(inr(minor), false);
        prop_assert_eq!(within.cgst.minor() + within.sgst.minor(), minor);
        prop_assert!((within.cgst.minor() - within.sgst.minor()).abs() <= 1);
        prop_assert_eq!(within.igst, inr(0));
        let between = split_tax(inr(minor), true);
        prop_assert_eq!((between.cgst, between.sgst, between.igst), (inr(0), inr(0), inr(minor)));
        prop_assert_eq!(
            inr(minor).split(NonZeroU32::new(2).unwrap()),
            vec![within.cgst, within.sgst]
        );
    }
}
