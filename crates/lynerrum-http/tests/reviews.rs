// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{Reply, Shop, product, send};
use lynerrum_identity::{CustomerId, Email, customer};
use lynerrum_reviews::NewReview;
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use uuid::Uuid;

fn vault() -> Vault {
    Vault::from_hex(&"5a".repeat(32)).unwrap()
}

/// A customer and the session cookie.
async fn buyer(shop: &Shop) -> (CustomerId, String) {
    let scope = shop.scope().await;
    let mut tx = shop.t.db.tenant_tx(&scope, "test").await.unwrap();
    let email = Email::parse("asha@example.test").unwrap();
    let id = customer::find_or_create(&mut tx, &vault(), &email, "Asha Rao")
        .await
        .unwrap();
    let token = customer::open_session(&mut tx, &vault(), id).await.unwrap();
    tx.commit().await.unwrap();
    let cookie = format!("{}={}", lynerrum_http::CUSTOMER_COOKIE, token.as_str());
    (id, cookie)
}

async fn as_buyer(shop: &Shop, method: &str, path: &str, cookie: &str, body: &Value) -> Reply {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "a.example.test")
        .header("sec-fetch-site", "same-origin")
        .header("cookie", cookie)
        .header("idempotency-key", Uuid::now_v7().to_string())
        .body(Body::from(body.to_string()))
        .unwrap();
    send(&shop.app, request).await
}

/// As if the buyer's order had been delivered.
async fn write(shop: &Shop, who: CustomerId, product: &Value) -> String {
    let scope = shop.scope().await;
    let mut tx = shop.t.db.tenant_tx(&scope, "test").await.unwrap();
    let new = NewReview {
        product: product["id"].as_str().unwrap().parse().unwrap(),
        order: Uuid::now_v7(),
        rating: 4,
        title: "Strong".into(),
        text: "<script>alert(1)</script>".into(),
    };
    let made = lynerrum_reviews::add(&mut tx, &vault(), who, "Asha Rao", &new)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    made.review.id.to_string()
}

#[tokio::test]
async fn only_a_buyer_whose_order_arrived_can_review() {
    let shop = Shop::new().await;
    let made = shop
        .post("/v1/products", &product("mat", "Mat", &["M-1"]))
        .await;
    made.created();
    let path = "/shop/products/mat/reviews";
    let review = json!({ "rating": 5, "title": "Fine", "text": "Good" });
    let stranger = as_buyer(&shop, "POST", path, "x=1", &review).await;
    stranger.problem(StatusCode::UNAUTHORIZED, "unauthorized");
    let (_, cookie) = buyer(&shop).await;
    let refused = as_buyer(&shop, "POST", path, &cookie, &review).await;
    refused.problem(StatusCode::FORBIDDEN, "not_delivered");
    let none = as_buyer(&shop, "POST", "/shop/products/no/reviews", &cookie, &review).await;
    none.problem(StatusCode::NOT_FOUND, "not_found");
}

#[tokio::test]
async fn a_published_review_shows_and_a_hidden_one_tells_its_writer_why() {
    let shop = Shop::new().await;
    let made = shop
        .post("/v1/products", &product("mat", "Mat", &["M-1"]))
        .await;
    let made = made.created();
    shop.price(&made["variants"][0]["id"], 50_000).await;
    let (who, cookie) = buyer(&shop).await;
    let id = write(&shop, who, &made).await;
    let staff = shop.with(&["orders:read", "orders:write"]).await;
    let list = staff.get("/v1/reviews?state=pending").await.ok();
    assert_eq!(list["items"][0]["id"], id.as_str());
    let public = "/shop/products/mat/reviews";
    assert_eq!(shop.visit(public).await.ok()["items"], json!([]));
    assert!(shop.visit("/shop/products/mat").await.ok()["rating"].is_null());

    let path = format!("/v1/reviews/{id}");
    let publish = json!({ "state": "published", "reason": null, "reply": "Thank you" });
    staff.send("PUT", &path, &publish).await.ok();
    let shown = shop.visit(public).await.ok();
    assert_eq!(shown["items"][0]["reply"], "Thank you");
    assert_eq!(shown["items"][0]["author"], "Asha R.");
    assert_eq!(shown["items"][0]["verified_purchase"], true);
    assert!(shown["items"][0].get("reason").is_none());
    let rating = json!({ "average_tenths": 40, "count": 1 });
    assert_eq!(
        shop.visit("/shop/products/mat").await.ok()["rating"],
        rating
    );
    let search = shop.visit("/shop/products").await.ok();
    assert_eq!(search["items"][0]["rating"], rating);

    let hide = json!({ "state": "rejected", "reply": null });
    let refused = staff.send("PUT", &path, &hide).await;
    refused.problem(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body");
    let hide = json!({ "state": "rejected", "reason": "off_topic", "reply": null });
    staff.send("PUT", &path, &hide).await.ok();
    assert_eq!(shop.visit(public).await.ok()["items"], json!([]));
    let mine = as_buyer(&shop, "GET", "/shop/me/reviews", &cookie, &Value::Null).await;
    let mine = mine.ok();
    assert_eq!(
        (&mine[0]["state"], &mine[0]["reason"]),
        (&json!("rejected"), &json!("off_topic"))
    );
    // Nobody can send other stars or words.
    let paid = json!({ "state": "published", "reply": null, "rating": 5 });
    let refused = staff.send("PUT", &path, &paid).await;
    refused.problem(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body");
}

#[tokio::test]
async fn reviews_need_their_permission_and_their_own_shop() {
    let shop = Shop::new().await;
    let made = shop
        .post("/v1/products", &product("mat", "Mat", &["M-1"]))
        .await;
    let (who, _) = buyer(&shop).await;
    let id = write(&shop, who, &made.created()).await;
    let path = format!("/v1/reviews/{id}");
    let publish = json!({ "state": "published", "reply": null });
    let reader = shop.with(&["orders:read"]).await;
    let refused = reader.send("PUT", &path, &publish).await;
    refused.problem(StatusCode::FORBIDDEN, "forbidden");
    let refused = shop.get("/v1/reviews").await;
    refused.problem(StatusCode::FORBIDDEN, "forbidden");
    let nobody = shop.visit("/v1/reviews").await;
    nobody.problem(StatusCode::UNAUTHORIZED, "unauthorized");
    let other = shop.neighbour("b").await;
    let other = other.with(&["orders:read", "orders:write"]).await;
    let refused = other.send("PUT", &path, &publish).await;
    refused.problem(StatusCode::NOT_FOUND, "not_found");
    assert_eq!(other.get("/v1/reviews").await.ok()["items"], json!([]));
}
