// SPDX-License-Identifier: AGPL-3.0-only
//! The rules that shops add, seen from the pages of other shops.

use std::time::{Duration, Instant};

use lynerrum_extensions::{Hook, NewExtension, check, create, update};

use super::*;

/// Never ends by itself, and uses its time to the end: one of these steps costs little
/// fuel and moves much memory.
const ENDLESS: &str = r#"(module (memory (export "memory") 2)
    (func (export "lynerrum_alloc") (param i32) (result i32) i32.const 65536)
    (func (export "lynerrum_run_v1") (param i32 i32) (result i64)
        (loop $again
            (memory.fill (i32.const 0) (i32.const 1) (i32.const 131072)) (br $again))
        i64.const 0))"#;

/// Says that nothing speaks against the order.
const FINE: &str = r#"(module (memory (export "memory") 2)
    (data (i32.const 1024) "{\"refusals\":[]}")
    (func (export "lynerrum_alloc") (param i32) (result i32) i32.const 65536)
    (func (export "lynerrum_run_v1") (param i32 i32) (result i64)
        i64.const 4398046511119))"#;

impl Shop {
    /// Adds an extension and switches it on.
    async fn extension(&self, name: &str, hook: Hook, code: &str) -> Uuid {
        let module = check(wat::parse_str(code).unwrap()).await.unwrap();
        let mut tx = self.tx().await;
        let new = NewExtension {
            name,
            hook,
            on_error: None,
        };
        let added = create(&mut tx, &new, &module).await.unwrap();
        update(&mut tx, added.id, true, None).await.unwrap();
        tx.commit().await.unwrap();
        added.id
    }
}

/// T13: a shop whose rules never end keeps the server's connections and its turns to
/// run rules for itself, and the shop next door must not notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shop_with_endless_rules_stops_no_other_shop() {
    let greedy = Arc::new(Shop::new(5).await);
    let other = greedy.neighbour().await;
    // Each visitor has a cart of their own, because looking at one locks it.
    let mut theirs = Vec::new();
    for _ in 0..40 {
        theirs.push(greedy.cart(1).await);
    }
    let mut endless = Uuid::nil();
    for name in ["one", "two", "three"] {
        endless = greedy.extension(name, Hook::Discount, ENDLESS).await;
    }
    // If this cannot run in time, the shop refuses its own orders.
    other.extension("legal", Hook::Validate, FINE).await;
    let mut mine = Vec::new();
    for _ in 0..3 {
        mine.push(other.cart(1).await);
    }

    // Twice as many visitors as the server has connections, again and again.
    let mut crowd = JoinSet::new();
    for n in 0..60 {
        let (shop, cookie) = (Arc::clone(&greedy), theirs.get(n).cloned());
        crowd.spawn(async move {
            loop {
                if let Some(cookie) = &cookie {
                    let _ = shop.visit(cookie, "GET", "/shop/cart", &Value::Null).await;
                } else {
                    let path = format!("/v1/extensions/{endless}/try");
                    let line = json!({ "variant_id": Uuid::nil(), "quantity": 1, "unit": inr(5) });
                    let _ = shop.staff("POST", &path, &json!({ "lines": [line] })).await;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let body = request("cod", 100_000 + DELIVERY);
    for cookie in &mine {
        let started = Instant::now();
        let cart = other.visit(cookie, "GET", "/shop/cart", &Value::Null).await;
        assert_eq!(cart.ok()["problems"], json!([]));
        let looked = started.elapsed();
        let key = Uuid::now_v7().to_string();
        let placed = other.checkout(cookie, &key, &body).await;
        assert_eq!(placed.status, StatusCode::CREATED, "{}", placed.body);
        let all = started.elapsed();
        assert!(
            looked < Duration::from_secs(2) && all < Duration::from_secs(5),
            "the cart took {looked:?}, with the order {all:?}"
        );
    }
    crowd.shutdown().await;
}

/// The shop's own visitors do get in each other's way. All of them still see the cart,
/// and whoever misses the offers is told. Rules that fail do not stop an order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cart_is_shown_without_the_offers_of_busy_rules() {
    let shop = Arc::new(Shop::new(5).await);
    let mut carts = Vec::new();
    for _ in 0..8 {
        carts.push(shop.cart(1).await);
    }
    for name in ["one", "two"] {
        shop.extension(name, Hook::Discount, ENDLESS).await;
    }
    let mut visitors = JoinSet::new();
    for cookie in carts.clone() {
        let shop = Arc::clone(&shop);
        visitors.spawn(async move {
            let cart = shop.visit(&cookie, "GET", "/shop/cart", &Value::Null).await;
            cart.ok()
        });
    }
    let mut told = 0;
    for cart in visitors.join_all().await {
        assert_eq!(cart["quote"]["total"], inr(100_000));
        for problem in cart["problems"].as_array().unwrap() {
            assert_eq!(problem["code"], "rules_busy");
            assert_eq!(problem["variant_id"], Value::Null);
            told += 1;
        }
    }
    assert!((1..8).contains(&told), "{told} of 8 were told");
    let body = request("cod", 100_000 + DELIVERY);
    let key = Uuid::now_v7().to_string();
    // The last run may still be going on, and then the buyer tries again.
    for _ in 0..10 {
        let placed = shop.checkout(&carts[0], &key, &body).await;
        if placed.status != StatusCode::SERVICE_UNAVAILABLE {
            assert_eq!(placed.status, StatusCode::CREATED, "{}", placed.body);
            return;
        }
    }
    panic!("the shop was busy ten times");
}
