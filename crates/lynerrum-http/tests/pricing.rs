// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use axum::http::StatusCode;
use common::{Shop, product};
use lynerrum_pricing::{Quote, verify_quote};
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

const UNPROCESSABLE: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

fn inr(amount: i64) -> Value {
    json!({ "amount": amount, "currency": "INR" })
}

fn tiers(prices: &[(u32, i64)]) -> Value {
    let tiers: Vec<Value> = prices
        .iter()
        .map(|(from, unit)| json!({ "min_quantity": from, "unit": inr(*unit) }))
        .collect();
    json!({ "tiers": tiers })
}

fn coupon(code: &str) -> Value {
    json!({
        "name": "Ten off", "code": code, "kind": "percent", "percent_bp": 1_000, "amount": null,
        "min_total": null, "category_ids": [], "product_ids": [],
        "starts_at": "2026-01-01T00:00:00Z", "ends_at": null, "max_uses": null, "active": true,
    })
}

/// A shop that sells one thing for ₹1,000, and that thing's id.
async fn selling() -> (Shop, Value) {
    let shop = Shop::new().await;
    let mut input = product("tee", "Tee", &["TEE"]);
    input["tax_class"] = json!("standard");
    let made = shop.post("/v1/products", &input).await.created();
    let variant = made["variants"][0]["id"].clone();
    shop.price(&variant, 100_000).await;
    (shop, variant)
}

#[tokio::test]
async fn every_price_route_needs_a_key_and_its_permission() {
    common::check_permissions(&[
        ("GET", "/v1/price-lists", "prices:read"),
        ("POST", "/v1/price-lists", "prices:write"),
        ("PUT", "/v1/price-lists/{id}", "prices:write"),
        ("GET", "/v1/price-lists/{id}/prices", "prices:read"),
        (
            "PUT",
            "/v1/price-lists/{id}/prices/{variant_id}",
            "prices:write",
        ),
        ("GET", "/v1/variants/{id}/price-history", "prices:read"),
        ("GET", "/v1/promotions", "prices:read"),
        ("POST", "/v1/promotions", "prices:write"),
        ("PUT", "/v1/promotions/{id}", "prices:write"),
        ("GET", "/v1/tax-classes", "prices:read"),
        ("POST", "/v1/quotes", "prices:read"),
    ])
    .await;
}

#[tokio::test]
async fn a_quote_is_right_and_its_signature_can_be_checked() {
    let (shop, variant) = selling().await;
    shop.post("/v1/promotions", &coupon("ten")).await.created();
    let request = json!({ "lines": [{ "variant_id": variant, "quantity": 2 }], "coupon": "TEN" });
    // Pricing creates nothing, so it needs no key for repeats.
    let reply = shop.post("/v1/quotes", &request).await.ok();
    assert_eq!(reply["total"], inr(180_000));
    assert_eq!(reply["discount"], inr(20_000));
    // 18% inside ₹1,800.
    assert_eq!(reply["tax"], inr(27_458));
    let steps = reply["steps"].as_array().unwrap();
    let sum: i64 = steps
        .iter()
        .map(|s| s["amount"]["amount"].as_i64().unwrap())
        .sum();
    assert_eq!(sum, 180_000);

    let key = shop.visit("/shop/quote-key").await.ok();
    assert_eq!(key["algorithm"], "Ed25519");
    let key = key["public_key"].as_str().unwrap();
    let now = OffsetDateTime::now_utc();
    let quote: Quote = serde_json::from_value(reply.clone()).unwrap();
    assert_eq!(verify_quote(key, &quote, now), Ok(()));
    let mut cheaper = reply;
    cheaper["total"] = inr(1);
    let quote: Quote = serde_json::from_value(cheaper).unwrap();
    assert!(verify_quote(key, &quote, now).is_err());
    // Each shop has its own key.
    let other = shop.neighbour("b").await;
    assert_ne!(other.visit("/shop/quote-key").await.ok()["public_key"], key);
}

/// Threat T5. The only things a caller can say are what and how many.
#[tokio::test]
async fn a_caller_cannot_send_a_price() {
    let (shop, variant) = selling().await;
    let line = json!({ "variant_id": variant, "quantity": 1 });
    for (field, value) in [
        ("price", inr(1)),
        ("unit", inr(1)),
        ("total", inr(1)),
        ("tax_rate_bp", json!(0)),
        ("discount", inr(99_999)),
    ] {
        let mut cheap = line.clone();
        cheap[field] = value.clone();
        shop.post("/v1/quotes", &json!({ "lines": [cheap] }))
            .await
            .problem(UNPROCESSABLE, "invalid_body");
        let mut body = json!({ "lines": [line] });
        body[field] = value;
        shop.post("/v1/quotes", &body)
            .await
            .problem(UNPROCESSABLE, "invalid_body");
    }
    for quantity in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!("1"),
        json!(4_294_967_296_u64),
    ] {
        let body = json!({ "lines": [{ "variant_id": variant, "quantity": quantity }] });
        shop.post("/v1/quotes", &body)
            .await
            .problem(UNPROCESSABLE, "invalid_body");
    }
    let nothing = json!({ "lines": [{ "variant_id": Uuid::now_v7(), "quantity": 1 }] });
    let reply = shop.post("/v1/quotes", &nothing).await;
    reply.problem(StatusCode::CONFLICT, "not_sold");
    assert_eq!(reply.body["variant_id"], nothing["lines"][0]["variant_id"]);
    let guessed = json!({ "lines": [line], "coupon": "GUESS" });
    shop.post("/v1/quotes", &guessed)
        .await
        .problem(UNPROCESSABLE, "coupon_not_valid");
}

/// Threat T20. A "was" price comes from history, which no request can write.
#[tokio::test]
async fn staff_cannot_type_a_was_price_or_edit_history() {
    let (shop, variant) = selling().await;
    let list = shop.base_list().await;
    let path = format!(
        "/v1/price-lists/{list}/prices/{}",
        variant.as_str().unwrap()
    );
    for field in ["was", "was_price", "lowest_30_days", "compare_at", "at"] {
        let mut body = tiers(&[(1, 90_000)]);
        body[field] = inr(500_000);
        shop.send("PUT", &path, &body)
            .await
            .problem(UNPROCESSABLE, "invalid_body");
        let mut body = tiers(&[(1, 90_000)]);
        body["tiers"][0][field] = inr(500_000);
        shop.send("PUT", &path, &body)
            .await
            .problem(UNPROCESSABLE, "invalid_body");
    }
    // Raising the price for a moment does not make it a discount afterwards.
    shop.price(&variant, 500_000).await;
    shop.price(&variant, 90_000).await;
    let page = shop.visit("/shop/products/tee").await.ok();
    assert_eq!(page["variants"][0]["price"], inr(90_000));
    assert_eq!(page["variants"][0]["lowest_30_days"], Value::Null);

    let history = format!("/v1/variants/{}/price-history", variant.as_str().unwrap());
    let points = shop.get(&history).await.ok();
    let units: Vec<&Value> = points
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["unit"])
        .collect();
    assert_eq!(units, [&inr(90_000), &inr(500_000), &inr(100_000)]);
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let reply = shop.send(method, &history, &json!([])).await;
        assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
    }
    assert_eq!(shop.get(&history).await.ok(), points);
}

#[tokio::test]
async fn lists_and_prices_are_managed() {
    let (shop, variant) = selling().await;
    let input = json!({ "name": "Dealers", "currency": "INR", "kind": "contract",
        "tax_inclusive": false, "active": true });
    let list = shop.post("/v1/price-lists", &input).await.created();
    let path = format!("/v1/price-lists/{}", list["id"].as_str().unwrap());
    let mut renamed = input.clone();
    renamed["name"] = json!("Large dealers");
    assert_eq!(
        shop.send("PUT", &path, &renamed).await.ok()["name"],
        "Large dealers"
    );
    let mut base = input;
    base["kind"] = json!("base");
    shop.post("/v1/price-lists", &base)
        .await
        .problem(StatusCode::CONFLICT, "base_exists");

    let prices = format!("{path}/prices");
    let one = format!("{prices}/{}", variant.as_str().unwrap());
    let row = shop
        .send("PUT", &one, &tiers(&[(10, 80_000), (50, 70_000)]))
        .await
        .ok();
    assert_eq!(
        (&row["sku"], &row["title"]),
        (&json!("TEE"), &json!("Tee, S"))
    );
    let page = shop.get(&prices).await.ok();
    assert_eq!(page, json!({ "items": [row], "next": null }));
    assert_eq!(
        shop.get(&format!("{prices}?q=sandals")).await.ok()["items"],
        json!([])
    );
    for bad in [
        tiers(&[(1, 0)]),
        tiers(&[(1, 5), (2, 6)]),
        json!({ "tiers": [{ "min_quantity": 1, "unit": { "amount": 5, "currency": "USD" } }] }),
    ] {
        shop.send("PUT", &one, &bad)
            .await
            .problem(UNPROCESSABLE, "invalid_body");
    }
    assert_eq!(
        shop.send("PUT", &one, &tiers(&[])).await.ok()["tiers"],
        json!([])
    );

    let classes = shop.get("/v1/tax-classes").await.ok();
    assert!(
        classes
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["code"] == "clothing")
    );
}

#[tokio::test]
async fn another_tenants_prices_get_404() {
    let (shop, variant) = selling().await;
    let list = shop.base_list().await;
    let promotion = shop.post("/v1/promotions", &coupon("TEN")).await.created();
    let other = shop.neighbour("b").await;
    let variant = variant.as_str().unwrap();
    let missing = |reply: common::Reply| reply.problem(StatusCode::NOT_FOUND, "not_found");
    let input = json!({ "name": "Mine", "currency": "INR", "kind": "base",
        "tax_inclusive": true, "active": true });
    missing(
        other
            .send("PUT", &format!("/v1/price-lists/{list}"), &input)
            .await,
    );
    missing(other.get(&format!("/v1/price-lists/{list}/prices")).await);
    let price = format!("/v1/price-lists/{list}/prices/{variant}");
    missing(other.send("PUT", &price, &tiers(&[(1, 1)])).await);
    let own = other.base_list().await;
    let price = format!("/v1/price-lists/{own}/prices/{variant}");
    missing(other.send("PUT", &price, &tiers(&[(1, 1)])).await);
    missing(
        other
            .get(&format!("/v1/variants/{variant}/price-history"))
            .await,
    );
    let path = format!("/v1/promotions/{}", promotion["id"].as_str().unwrap());
    missing(other.send("PUT", &path, &coupon("TEN")).await);
    assert_eq!(other.get("/v1/promotions").await.ok(), json!([]));
    let body = json!({ "lines": [{ "variant_id": variant, "quantity": 1 }] });
    other
        .post("/v1/quotes", &body)
        .await
        .problem(StatusCode::CONFLICT, "not_sold");
}

#[tokio::test]
async fn a_begun_promotion_can_only_be_ended() {
    let (shop, _) = selling().await;
    let made = shop.post("/v1/promotions", &coupon("TEN")).await.created();
    let path = format!("/v1/promotions/{}", made["id"].as_str().unwrap());
    let mut change = coupon("TEN");
    change["percent_bp"] = json!(9_000);
    shop.send("PUT", &path, &change)
        .await
        .problem(StatusCode::CONFLICT, "not_allowed");
    let mut change = coupon("TEN");
    change["active"] = json!(false);
    let ended = shop.send("PUT", &path, &change).await.ok();
    assert_eq!(ended["active"], false);
    shop.post("/v1/promotions", &coupon("ten"))
        .await
        .problem(StatusCode::CONFLICT, "code_taken");
    let mut odd = coupon("NEW");
    odd["uses"] = json!(0);
    shop.post("/v1/promotions", &odd)
        .await
        .problem(UNPROCESSABLE, "invalid_body");
    odd = coupon("NEW");
    odd["percent_bp"] = json!(10_001);
    shop.post("/v1/promotions", &odd)
        .await
        .problem(UNPROCESSABLE, "invalid_body");
}

#[tokio::test]
async fn openapi_describes_catalogue_and_prices() {
    let shop = Shop::new().await;
    let doc = shop.visit("/openapi.json").await.ok();
    for (path, method) in [
        ("/v1/products", "post"),
        ("/v1/products/{id}", "put"),
        ("/v1/categories/{id}", "delete"),
        ("/v1/media", "post"),
        ("/media/{name}", "get"),
        ("/v1/imports/products", "post"),
        ("/shop/products", "get"),
        ("/shop/products/{slug}", "get"),
        ("/v1/stock", "get"),
        ("/v1/locations/{id}", "put"),
        ("/v1/price-lists/{id}/prices/{variant_id}", "put"),
        ("/v1/variants/{id}/price-history", "get"),
        ("/v1/promotions/{id}", "put"),
        ("/v1/tax-classes", "get"),
        ("/v1/quotes", "post"),
        ("/shop/quote-key", "get"),
    ] {
        assert!(doc["paths"][path][method].is_object(), "{method} {path}");
    }
}
