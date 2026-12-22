// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{TenantScope, TenantTx};
use lynerrum_extensions::{
    Answers, Cart, CartLine, Discount, Extension, ExtensionError, Hook, NewExtension, OnError,
    Refusal, Shipping, check, create, delete, list, load, prepare, record, try_out, update,
};
use lynerrum_kernel::{Currency, Money, Qty, VariantId};
use serde_json::{Value, json};
use uuid::Uuid;

/// A module that always gives this answer.
fn says(answer: &str) -> Vec<u8> {
    let packed = (1024_i64 << 32) | i64::try_from(answer.len()).unwrap();
    let bytes: String = answer.bytes().map(|b| format!("\\{b:02x}")).collect();
    wat::parse_str(format!(
        r#"(module (memory (export "memory") 2) (data (i32.const 1024) "{bytes}")
            (func (export "lynerrum_alloc") (param i32) (result i32) i32.const 65536)
            (func (export "lynerrum_run_v1") (param i32 i32) (result i64) i64.const {packed}))"#
    ))
    .unwrap()
}

/// A module that answers with its input.
fn echo() -> Vec<u8> {
    wat::parse_str(
        r#"(module (memory (export "memory") 2)
            (func (export "lynerrum_alloc") (param i32) (result i32) i32.const 65536)
            (func (export "lynerrum_run_v1") (param i32 i32) (result i64)
                (i64.or (i64.shl (i64.extend_i32_u (local.get 0)) (i64.const 32))
                        (i64.extend_i32_u (local.get 1)))))"#,
    )
    .unwrap()
}

fn endless() -> Vec<u8> {
    wat::parse_str(
        r#"(module (memory (export "memory") 2)
            (func (export "lynerrum_alloc") (param i32) (result i32) i32.const 65536)
            (func (export "lynerrum_run_v1") (param i32 i32) (result i64)
                (loop $again (br $again)) i64.const 0))"#,
    )
    .unwrap()
}

fn inr(minor: i64) -> Money {
    Money::new(minor, Currency::INR)
}

fn cart(totals: &[i64]) -> Cart {
    let lines = totals.iter().enumerate().map(|(i, total)| CartLine {
        variant: VariantId(Uuid::from_u128(i as u128 + 1)),
        sku: format!("SKU-{i}"),
        quantity: Qty::new(1).unwrap(),
        unit: inr(*total),
        total: inr(*total),
    });
    Cart {
        currency: Currency::INR,
        lines: lines.collect(),
        coupon: None,
        pincode: Some("400001".into()),
        shipping: Some(inr(5_000)),
    }
}

fn off(line: u128, label: &str, amount: i64) -> Value {
    json!({ "variant_id": Uuid::from_u128(line), "label": label, "amount": amount })
}

fn discounts(list: &[Value]) -> Vec<u8> {
    says(&json!({ "discounts": list }).to_string())
}

async fn begin(t: &TestDb, scope: &TenantScope) -> TenantTx {
    t.db.tenant_tx(scope, "test").await.unwrap()
}

async fn add(t: &TestDb, scope: &TenantScope, name: &str, hook: Hook, wasm: Vec<u8>) -> Extension {
    let module = check(wasm).await.unwrap();
    let mut tx = begin(t, scope).await;
    let new = NewExtension {
        name,
        hook,
        on_error: None,
    };
    let added = create(&mut tx, &new, &module).await.unwrap();
    assert!(
        !added.active,
        "an upload must not run before it is switched on"
    );
    let added = update(&mut tx, added.id, true, None).await.unwrap();
    tx.commit().await.unwrap();
    added
}

/// Asks and records in one transaction. The server never holds one while code runs.
async fn answers(tx: &mut TenantTx, hook: Hook, cart: &Cart) -> Result<Answers, ExtensionError> {
    let Some(work) = prepare(tx, hook, cart).await? else {
        return Ok(Answers::default());
    };
    let answers = work.run().await?;
    record(tx, &answers.failures).await?;
    Ok(answers)
}

async fn proposed_discounts(
    tx: &mut TenantTx,
    cart: &Cart,
) -> Result<Vec<Discount>, ExtensionError> {
    Ok(answers(tx, Hook::Discount, cart).await?.discounts)
}

async fn proposed_shipping(
    tx: &mut TenantTx,
    cart: &Cart,
) -> Result<Option<Shipping>, ExtensionError> {
    Ok(answers(tx, Hook::Shipping, cart).await?.shipping)
}

async fn validate_cart(tx: &mut TenantTx, cart: &Cart) -> Result<Vec<Refusal>, ExtensionError> {
    Ok(answers(tx, Hook::Validate, cart).await?.refusals)
}

async fn last_error(t: &TestDb, scope: &TenantScope, id: Uuid) -> Option<String> {
    let all = list(&mut begin(t, scope).await).await.unwrap();
    all.into_iter().find(|e| e.id == id).unwrap().last_error
}

#[tokio::test]
async fn a_labelled_discount_is_proposed() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let wasm = discounts(&[off(1, "Festival price", 300)]);
    let one = add(&t, &a, "festival", Hook::Discount, wasm).await;
    let got = proposed_discounts(&mut begin(&t, &a).await, &cart(&[1_000, 500]))
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].extension, one.id);
    assert_eq!(got[0].label, "Festival price");
    assert_eq!(got[0].amount, inr(300));

    // Switched off, it is not asked.
    let mut tx = begin(&t, &a).await;
    update(&mut tx, one.id, false, None).await.unwrap();
    let got = proposed_discounts(&mut tx, &cart(&[1_000])).await.unwrap();
    assert!(got.is_empty());
}

#[tokio::test]
async fn bad_answers_propose_nothing_and_are_recorded() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let bad = [
        discounts(&[off(1, "Too much", 1_001)]),
        discounts(&[off(1, "Half", 600), off(1, "Half again", 600)]),
        discounts(&[off(9, "Unknown product", 10)]),
        discounts(&[off(1, "Nothing", 0)]),
        discounts(&[off(1, "More to pay", -10)]),
        discounts(&[off(1, "  ", 10)]),
        discounts(&[off(1, &"x".repeat(81), 10)]),
        discounts(&[off(1, "turned \u{202e}round", 10)]),
        discounts(&[json!({ "variant_id": Uuid::from_u128(1), "amount": 10 })]),
        discounts(&[json!({ "variant_id": Uuid::from_u128(1), "label": "x", "amount": 1.5 })]),
        says(r#"{"discounts":[],"price":1}"#),
        says("not json"),
        says(""),
        endless(),
    ];
    for (i, wasm) in bad.into_iter().enumerate() {
        let one = add(&t, &a, &format!("bad {i}"), Hook::Discount, wasm).await;
        let mut tx = begin(&t, &a).await;
        let got = proposed_discounts(&mut tx, &cart(&[1_000])).await.unwrap();
        assert!(got.is_empty(), "{i}: {got:?}");
        tx.commit().await.unwrap();
        assert!(last_error(&t, &a, one.id).await.is_some(), "{i}");
        let mut tx = begin(&t, &a).await;
        delete(&mut tx, one.id).await.unwrap();
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn several_extensions_never_take_more_than_the_line_costs() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    for name in ["first", "second"] {
        add(
            &t,
            &a,
            name,
            Hook::Discount,
            discounts(&[off(1, name, 700)]),
        )
        .await;
    }
    let got = proposed_discounts(&mut begin(&t, &a).await, &cart(&[1_000]))
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].label, "first");
}

#[tokio::test]
async fn delivery_can_only_become_cheaper() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let cost = |amount: i64| {
        says(&json!({ "shipping": { "label": "Member delivery", "amount": amount } }).to_string())
    };
    let dear = add(&t, &a, "dear", Hook::Shipping, cost(5_001)).await;
    let mut tx = begin(&t, &a).await;
    assert_eq!(proposed_shipping(&mut tx, &cart(&[1])).await.unwrap(), None);
    tx.commit().await.unwrap();
    assert!(last_error(&t, &a, dear.id).await.is_some());

    add(&t, &a, "cheap", Hook::Shipping, cost(1_000)).await;
    add(&t, &a, "none", Hook::Shipping, says(r#"{"shipping":null}"#)).await;
    let got = proposed_shipping(&mut begin(&t, &a).await, &cart(&[1])).await;
    assert_eq!(got.unwrap().unwrap().cost, inr(1_000));
}

#[tokio::test]
async fn a_failed_check_refuses_the_order_unless_the_tenant_allows_it() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let one = add(&t, &a, "limit", Hook::Validate, endless()).await;
    assert_eq!(one.on_error, OnError::Refuse);
    let got = validate_cart(&mut begin(&t, &a).await, &cart(&[1])).await;
    assert_eq!(got.unwrap().len(), 1);

    let mut tx = begin(&t, &a).await;
    update(&mut tx, one.id, true, Some(OnError::Allow))
        .await
        .unwrap();
    assert!(
        validate_cart(&mut tx, &cart(&[1]))
            .await
            .unwrap()
            .is_empty()
    );
    tx.commit().await.unwrap();
    assert!(last_error(&t, &a, one.id).await.is_some());

    let reason = json!({ "refusals": [{ "message": "At most two of these for each order." }] });
    add(&t, &a, "two", Hook::Validate, says(&reason.to_string())).await;
    let got = validate_cart(&mut begin(&t, &a).await, &cart(&[1]))
        .await
        .unwrap();
    assert_eq!(got[0].message, "At most two of these for each order.");
}

#[tokio::test]
async fn only_validate_may_refuse() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let module = check(echo()).await.unwrap();
    let new = NewExtension {
        name: "x",
        hook: Hook::Discount,
        on_error: Some(OnError::Refuse),
    };
    let refused = create(&mut begin(&t, &a).await, &new, &module).await;
    assert!(matches!(refused, Err(ExtensionError::Invalid(_))));
}

#[tokio::test]
async fn an_extension_sees_the_cart_and_no_person() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let one = add(&t, &a, "echo", Hook::Discount, echo()).await;
    let loaded = load(&mut begin(&t, &a).await, one.id).await.unwrap();
    let trial = try_out(&loaded, &cart(&[1_000])).await.unwrap();
    assert_eq!(
        trial.output.unwrap(),
        json!({
            "hook": "discount", "currency": "INR", "coupon": null, "pincode": "400001",
            "shipping": 5_000,
            "lines": [{
                "variant_id": Uuid::from_u128(1), "sku": "SKU-0", "quantity": 1,
                "unit": 1_000, "total": 1_000,
            }],
        })
    );
    // It is not an answer to a discount, and the trial says so.
    assert!(trial.error.is_some());
    assert!(trial.fuel_used > 0);
}

#[tokio::test]
async fn another_tenants_extension_is_unknown_and_never_runs() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let wasm = discounts(&[off(1, "Theirs", 300)]);
    let theirs = add(&t, &a, "theirs", Hook::Discount, wasm).await;

    let mut tx = begin(&t, &b).await;
    assert!(list(&mut tx).await.unwrap().is_empty());
    let unknown = |r: Result<(), ExtensionError>| matches!(r, Err(ExtensionError::NotFound));
    assert!(unknown(load(&mut tx, theirs.id).await.map(|_| ())));
    assert!(unknown(
        update(&mut tx, theirs.id, false, None).await.map(|_| ())
    ));
    assert!(unknown(delete(&mut tx, theirs.id).await));
    let got = proposed_discounts(&mut tx, &cart(&[1_000])).await.unwrap();
    assert!(got.is_empty());
    // Row security alone also hides it.
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM extensions.extension")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    assert_eq!(seen, 0);
    let forged = sqlx::query(
        "INSERT INTO extensions.extension (tenant_id, name, hook, on_error, wasm, wasm_hash)
         VALUES ($1, 'forged', 'discount', 'allow', $2, $3)",
    )
    .bind(a.tenant().0)
    .bind(vec![0_u8; 8])
    .bind(vec![0_u8; 32])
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
async fn recording_a_failure_never_waits_for_another_order() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    add(&t, &a, "bad", Hook::Discount, says("nonsense")).await;
    let mut first = begin(&t, &a).await;
    proposed_discounts(&mut first, &cart(&[1])).await.unwrap();
    // `first` still holds the row, and the second order must not notice.
    let mut second = begin(&t, &a).await;
    let got = proposed_discounts(&mut second, &cart(&[1])).await.unwrap();
    assert!(got.is_empty());
}

#[tokio::test]
async fn names_are_unique_and_active_extensions_are_limited() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    for i in 0..5 {
        add(&t, &a, &format!("n{i}"), Hook::Discount, echo()).await;
    }
    let module = check(echo()).await.unwrap();
    let new = |name| NewExtension {
        name,
        hook: Hook::Discount,
        on_error: None,
    };
    let twice = create(&mut begin(&t, &a).await, &new("n1"), &module).await;
    assert!(matches!(twice, Err(ExtensionError::NameTaken)));
    let mut tx = begin(&t, &a).await;
    let sixth = create(&mut tx, &new("n6"), &module).await.unwrap();
    let on = update(&mut tx, sixth.id, true, None).await;
    assert!(matches!(on, Err(ExtensionError::TooMany(5))));
}

#[tokio::test]
async fn a_cart_that_makes_no_sense_is_the_callers_mistake() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut twice = cart(&[10, 20]);
    twice.lines[1].variant = twice.lines[0].variant;
    let mut foreign = cart(&[10]);
    foreign.lines[0].total = Money::new(10, Currency::parse("USD").unwrap());
    for cart in [twice, foreign, cart(&[-1]), cart(&[1; 201])] {
        let got = proposed_discounts(&mut begin(&t, &a).await, &cart).await;
        assert!(matches!(got, Err(ExtensionError::Invalid(_))));
    }
}

/// One shop has one turn, for buyers and trials together, and another shop has its own.
#[tokio::test]
async fn a_busy_shop_is_told_so_and_another_shop_is_not() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let slow = add(&t, &a, "slow", Hook::Validate, endless()).await;
    let fine = says(r#"{"refusals":[]}"#);
    add(&t, &b, "fine", Hook::Validate, fine).await;
    let cart = cart(&[1]);
    let work = async |scope| {
        let work = prepare(&mut begin(&t, scope).await, Hook::Validate, &cart).await;
        work.unwrap().unwrap()
    };
    let (first, second, theirs) = (work(&a).await, work(&a).await, work(&b).await);
    let trial = load(&mut begin(&t, &a).await, slow.id).await.unwrap();
    let (first, second, trial, theirs) = tokio::join!(
        first.run(),
        second.run(),
        try_out(&trial, &cart),
        theirs.run()
    );
    // It ran and failed, which refuses the order. The others did not run at all.
    assert_eq!(first.unwrap().refusals.len(), 1);
    assert!(matches!(second, Err(ExtensionError::Busy)));
    assert!(matches!(trial, Err(ExtensionError::Busy)));
    let theirs = theirs.unwrap();
    assert!(theirs.refusals.is_empty() && theirs.failures.is_empty());
}
