// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod reach_support;

use axum::body::Body;
use axum::http::Request;
use ferrum_http::Settings;
use reach_support::{Reply, Shops, shops};
use serde_json::{Value, json};
use uuid::Uuid;

/// Answers with its input.
fn echo() -> Vec<u8> {
    wat::parse_str(
        r#"(module (memory (export "memory") 2)
            (func (export "ferrum_alloc") (param i32) (result i32) i32.const 65536)
            (func (export "ferrum_run_v1") (param i32 i32) (result i64)
                (i64.or (i64.shl (i64.extend_i32_u (local.get 0)) (i64.const 32))
                        (i64.extend_i32_u (local.get 1)))))"#,
    )
    .unwrap()
}

async fn add(shops: &Shops, key: &str, query: &str, wasm: Vec<u8>) -> Reply {
    let path = format!("/v1/extensions?{query}");
    shops.call(key, "POST", &path, wasm).await
}

fn trial() -> String {
    json!({ "lines": [{
        "variant_id": Uuid::from_u128(1), "quantity": 2,
        "unit": { "amount": 500, "currency": "INR" },
    }] })
    .to_string()
}

#[tokio::test]
async fn an_extension_is_added_tried_switched_on_and_removed() {
    let shops = shops(Settings::default()).await;
    let added = add(
        &shops,
        &shops.key,
        "name=Two%20for%20one&hook=discount",
        echo(),
    )
    .await;
    assert_eq!(added.status, 201, "{}", added.text);
    let added = added.json();
    assert_eq!(added["name"], "Two for one");
    assert_eq!(added["active"], false);
    assert_eq!(added["on_error"], "allow");
    let path = format!("/v1/extensions/{}", added["id"].as_str().unwrap());

    let tried = shops
        .call(&shops.key, "POST", &format!("{path}/try"), trial())
        .await;
    assert_eq!(tried.status, 200, "{}", tried.text);
    assert_eq!(tried.json()["output"]["lines"][0]["total"], 1_000);
    assert!(tried.json()["fuel_used"].as_u64().unwrap() > 0);
    assert!(
        tried.json()["error"]
            .as_str()
            .unwrap()
            .contains("does not fit")
    );

    let on = shops
        .call(&shops.key, "PUT", &path, r#"{"active":true}"#)
        .await;
    assert_eq!(
        (on.status.as_u16(), &on.json()["active"]),
        (200, &json!(true))
    );
    let refuse = r#"{"active":true,"on_error":"refuse"}"#;
    shops
        .call(&shops.key, "PUT", &path, refuse)
        .await
        .is(422, "invalid_body");

    assert_eq!(
        shops.call(&shops.key, "DELETE", &path, "").await.status,
        204
    );
    shops
        .call(&shops.key, "DELETE", &path, "")
        .await
        .is(404, "not_found");
    let list = shops.call(&shops.key, "GET", "/v1/extensions", "").await;
    assert_eq!(list.json(), json!([]));
}

#[tokio::test]
async fn a_check_of_orders_refuses_when_it_fails_unless_told_otherwise() {
    let shops = shops(Settings::default()).await;
    let strict = add(&shops, &shops.key, "name=a&hook=validate", echo()).await;
    assert_eq!(strict.json()["on_error"], "refuse");
    let loose = add(
        &shops,
        &shops.key,
        "name=b&hook=validate&on_error=allow",
        echo(),
    )
    .await;
    assert_eq!(loose.json()["on_error"], "allow");
}

#[tokio::test]
async fn bad_uploads_are_refused() {
    let shops = shops(Settings::default()).await;
    let send = async |query, wasm| add(&shops, &shops.key, query, wasm).await;
    let good = "name=a&hook=discount";
    send(good, b"hello".to_vec())
        .await
        .is(422, "extension_refused");
    send(good, vec![0; 1024 * 1024 + 1])
        .await
        .is(422, "extension_refused");
    let imports = wat::parse_str(r#"(module (import "env" "fetch" (func)))"#).unwrap();
    let refused = send(good, imports).await;
    refused.is(422, "extension_refused");
    assert!(refused.text.contains("env.fetch"));
    for query in [
        "",
        "name=a",
        "name=a&hook=other",
        "name=a&hook=discount&x=1",
    ] {
        send(query, echo()).await.is(422, "invalid_query");
    }
    send("name=&hook=discount", echo())
        .await
        .is(422, "invalid_body");
    assert_eq!(send(good, echo()).await.status, 201);
    send(good, echo()).await.is(409, "name_taken");
}

#[tokio::test]
async fn a_repeated_upload_adds_one_extension() {
    let shops = shops(Settings::default()).await;
    let send = async |query: &str| {
        let request = Request::post(format!("/v1/extensions?{query}"))
            .header("authorization", format!("Bearer {}", shops.key))
            .header("idempotency-key", "upload-0001")
            .body(Body::from(echo()))
            .unwrap();
        shops.send(request).await
    };
    let first = send("name=a&hook=discount").await;
    let again = send("name=a&hook=discount").await;
    assert_eq!((first.status.as_u16(), first.json()), (201, again.json()));
    send("name=b&hook=discount")
        .await
        .is(409, "idempotency_mismatch");
}

#[tokio::test]
async fn extension_routes_refuse_strangers_and_weak_keys() {
    let shops = shops(Settings::default()).await;
    let one = format!("/v1/extensions/{}", Uuid::now_v7());
    let tried = format!("{one}/try");
    shops
        .guarded(&[
            ("GET", "/v1/extensions"),
            ("POST", "/v1/extensions?name=a&hook=discount"),
            ("PUT", &one),
            ("DELETE", &one),
            ("POST", &tried),
        ])
        .await;
}

#[tokio::test]
async fn another_shops_extension_is_unknown() {
    let shops = shops(Settings::default()).await;
    let theirs = add(&shops, &shops.key, "name=a&hook=discount", echo()).await;
    let path = format!("/v1/extensions/{}", theirs.json()["id"].as_str().unwrap());
    let key = &shops.other;
    let list: Value = shops.call(key, "GET", "/v1/extensions", "").await.json();
    assert_eq!(list, json!([]));
    let put = shops.call(key, "PUT", &path, r#"{"active":true}"#).await;
    put.is(404, "not_found");
    let tried = shops
        .call(key, "POST", &format!("{path}/try"), trial())
        .await;
    tried.is(404, "not_found");
    shops
        .call(key, "DELETE", &path, "")
        .await
        .is(404, "not_found");
}

#[tokio::test]
async fn a_trial_with_an_impossible_cart_is_refused() {
    let shops = shops(Settings::default()).await;
    let one = add(&shops, &shops.key, "name=a&hook=discount", echo()).await;
    let path = format!("/v1/extensions/{}/try", one.json()["id"].as_str().unwrap());
    let line = |quantity: i64, amount: i64| {
        json!({ "variant_id": Uuid::from_u128(1), "quantity": quantity,
                "unit": { "amount": amount, "currency": "INR" } })
    };
    for lines in [
        json!([]),
        json!([line(0, 1)]),
        json!([line(1, -1)]),
        json!([line(2, i64::MAX)]),
        json!([line(1, 1), line(1, 1)]),
    ] {
        let body = json!({ "lines": lines }).to_string();
        shops
            .call(&shops.key, "POST", &path, body)
            .await
            .is(422, "invalid_body");
    }
}
