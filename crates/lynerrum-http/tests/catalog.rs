// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fmt::Write as _;
use std::io::Cursor;
use std::time::Instant;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{Shop, png, product};
use lynerrum_kernel::{LocationId, Qty, VariantId};
use lynerrum_stock::Line;
use serde_json::{Value, json};
use uuid::Uuid;

/// Every route of the desk in this module, with the permission it needs.
const ROUTES: [(&str, &str, &str); 12] = [
    ("GET", "/v1/products", "catalog:read"),
    ("POST", "/v1/products", "catalog:write"),
    ("GET", "/v1/products/{id}", "catalog:read"),
    ("PUT", "/v1/products/{id}", "catalog:write"),
    ("DELETE", "/v1/products/{id}", "catalog:write"),
    ("GET", "/v1/categories", "catalog:read"),
    ("POST", "/v1/categories", "catalog:write"),
    ("PUT", "/v1/categories/{id}", "catalog:write"),
    ("DELETE", "/v1/categories/{id}", "catalog:write"),
    ("POST", "/v1/media", "catalog:write"),
    ("POST", "/v1/imports/products", "catalog:write"),
    ("GET", "/v1/stock", "stock:read"),
];

#[tokio::test]
async fn every_catalogue_route_needs_a_key_and_its_permission() {
    common::check_permissions(&ROUTES).await;
    common::check_permissions(&[
        ("GET", "/v1/locations", "stock:read"),
        ("POST", "/v1/locations", "stock:write"),
        ("PUT", "/v1/locations/{id}", "stock:write"),
    ])
    .await;
}

#[tokio::test]
async fn a_product_is_made_changed_found_and_archived() {
    let shop = Shop::new().await;
    let shirts = shop
        .post(
            "/v1/categories",
            &json!({ "parent_id": null, "name": "Shirts", "slug": "shirts", "position": 1 }),
        )
        .await
        .created();
    let mut input = product("oxford-shirt", "Oxford shirt", &["OX-S", "OX-M"]);
    input["category_ids"] = json!([shirts["id"]]);
    let made = shop.post("/v1/products", &input).await.created();
    let path = format!("/v1/products/{}", made["id"].as_str().unwrap());
    assert_eq!(shop.get(&path).await.ok(), made);
    assert_eq!(made["description"], input["description"]);
    assert_eq!(made["attributes"], json!([["Material", "Cotton"]]));

    // A change can be repeated with its key, but not at another address.
    let again = shop
        .send_with("POST", "/v1/products", "one-key-1", &input)
        .await;
    again.problem(StatusCode::CONFLICT, "slug_taken");
    input["title"] = json!("Oxford shirt, blue");
    let first = shop.send_with("PUT", &path, "one-key-2", &input).await.ok();
    let second = shop.send_with("PUT", &path, "one-key-2", &input).await.ok();
    assert_eq!(first, second);
    assert_eq!(first["title"], "Oxford shirt, blue");
    let elsewhere = format!("/v1/products/{}", Uuid::now_v7());
    shop.send_with("PUT", &elsewhere, "one-key-2", &input)
        .await
        .problem(StatusCode::CONFLICT, "idempotency_mismatch");

    // Not in the shop before it has a price.
    shop.visit("/shop/products/oxford-shirt")
        .await
        .problem(StatusCode::NOT_FOUND, "not_found");
    shop.price(&made["variants"][0]["id"], 159_900).await;
    shop.price(&made["variants"][1]["id"], 149_900).await;
    let page = shop.visit("/shop/products/oxford-shirt").await.ok();
    assert_eq!(page["variants"].as_array().unwrap().len(), 2);
    assert_eq!(
        page["variants"][1]["price"],
        json!({ "amount": 149_900, "currency": "INR" })
    );
    assert_eq!(page["variants"][1]["lowest_30_days"], Value::Null);
    assert_eq!(page["variants"][1]["stock"]["available"], 0);
    assert_eq!(page["rating"], Value::Null);
    assert!(page.get("state").is_none());

    for query in [
        "q=oxford",
        "q=ox-m",
        "category=shirts",
        "min=149900&max=149900",
        "attr=Size:M",
        "brand=Loomcraft",
        "attr=brand:Loomcraft",
        "sort=price&limit=1",
        "q=&brand=&min=",
    ] {
        let found = shop.visit(&format!("/shop/products?{query}")).await.ok();
        assert_eq!(found["total"], 1, "{query}");
        assert_eq!(found["items"][0]["from"]["amount"], 149_900);
        assert_eq!(found["items"][0]["in_stock"], false);
    }
    for query in [
        "q=sandals",
        "min=149901",
        "attr=Size:XL",
        "brand=Other",
        "in_stock=true",
    ] {
        let found = shop.visit(&format!("/shop/products?{query}")).await.ok();
        assert_eq!(found["total"], 0, "{query}");
    }
    for query in [
        "min=-1",
        "min=x",
        "sort=cheap",
        "limit=0",
        "limit=101",
        "unknown=1",
        "attr=M",
        "q=a&q=b",
        "after=x",
    ] {
        let bad = shop.visit(&format!("/shop/products?{query}")).await;
        assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
    }
    shop.visit("/shop/products?category=nowhere")
        .await
        .problem(StatusCode::NOT_FOUND, "not_found");

    assert_eq!(
        shop.send("DELETE", &path, &Value::Null).await.status,
        StatusCode::NO_CONTENT
    );
    shop.visit("/shop/products/oxford-shirt")
        .await
        .problem(StatusCode::NOT_FOUND, "not_found");
    let archived = shop.get("/v1/products?state=archived").await.ok();
    assert_eq!(archived["items"][0]["id"], made["id"]);
    assert_eq!(
        shop.get("/v1/products?state=active").await.ok()["items"],
        json!([])
    );
}

#[tokio::test]
async fn another_tenants_catalogue_gets_404() {
    let shop = Shop::new().await;
    let made = shop
        .post("/v1/products", &product("tee", "Tee", &["TEE"]))
        .await
        .created();
    shop.price(&made["variants"][0]["id"], 100).await;
    let category = json!({ "parent_id": null, "name": "Tees", "slug": "tees", "position": 0 });
    let tees = shop.post("/v1/categories", &category).await.created();
    let place = json!({ "name": "Shop", "pincode": "560001", "state_code": "29", "active": true });
    let made_place = shop.post("/v1/locations", &place).await.created();
    let picture = shop.upload(png(3, 3)).await.created();

    let other = shop.neighbour("b").await;
    let id = |value: &Value| value["id"].as_str().unwrap().to_owned();
    let paths = [
        format!("/v1/products/{}", id(&made)),
        format!("/v1/categories/{}", id(&tees)),
        format!("/v1/locations/{}", id(&made_place)),
    ];
    other
        .get(&paths[0])
        .await
        .problem(StatusCode::NOT_FOUND, "not_found");
    for (path, body) in paths.iter().zip([product("x", "X", &[]), category, place]) {
        other
            .send("PUT", path, &body)
            .await
            .problem(StatusCode::NOT_FOUND, "not_found");
    }
    for path in &paths[..2] {
        other
            .send("DELETE", path, &Value::Null)
            .await
            .problem(StatusCode::NOT_FOUND, "not_found");
    }
    for list in ["/v1/products", "/v1/products?q=tee", "/v1/stock"] {
        assert_eq!(other.get(list).await.ok()["items"], json!([]), "{list}");
    }
    for list in ["/v1/categories", "/v1/locations"] {
        assert_eq!(other.get(list).await.ok(), json!([]), "{list}");
    }
    // At the other shop's address, and at an address that is no shop.
    for path in ["/shop/products/tee", picture["url"].as_str().unwrap()] {
        assert_eq!(shop.visit_bytes(path).await.0, StatusCode::OK, "{path}");
        other
            .visit(path)
            .await
            .problem(StatusCode::NOT_FOUND, "not_found");
    }
    assert_eq!(other.visit("/shop/products").await.ok()["total"], 0);
    let nowhere = Request::get("/shop/products").header("host", "nobody.example.test");
    let nowhere = common::send(&shop.app, nowhere.body(Body::empty()).unwrap()).await;
    nowhere.problem(StatusCode::NOT_FOUND, "not_found");
}

/// Threat T9. Text stays text, and a picture is nothing but a picture.
#[tokio::test]
async fn scripts_do_not_get_into_product_text_or_media() {
    let shop = Shop::new().await;
    let mut input = product("tee", "<b>Tee</b>", &["TEE"]);
    let script = "<img src=x onerror=alert(1)>";
    input["description"] = json!([{ "type": "paragraph", "text": script }]);
    let made = shop.post("/v1/products", &input).await.created();
    shop.price(&made["variants"][0]["id"], 100).await;
    let reply = shop.visit("/shop/products/tee").await;
    assert_eq!(reply.headers["content-type"], "application/json");
    assert_eq!(reply.headers["x-content-type-options"], "nosniff");
    assert_eq!(reply.body["description"][0]["text"], script);
    input["description"] = json!([{ "type": "html", "text": script }]);
    shop.post("/v1/products", &input)
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body");

    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    shop.upload(svg.to_vec())
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "not_a_picture");
    // A page hidden behind a real picture is not in the file we serve.
    let mut hidden = png(700, 10);
    hidden.extend_from_slice(b"<script>alert(1)</script>");
    let media = shop.upload(hidden).await.created();
    assert_eq!(
        (&media["width"], &media["height"]),
        (&json!(700), &json!(10))
    );
    let url = media["url"].as_str().unwrap();
    let (status, headers, bytes) = shop.visit_bytes(url).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!bytes.windows(7).any(|w| w == b"<script"));
    assert_eq!(headers["content-type"], "image/jpeg");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(
        headers["cache-control"],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(
        headers["content-security-policy"],
        "default-src 'none'; frame-ancestors 'none'; sandbox"
    );
    let small = url.replace("-700.", "-320.");
    let (_, _, bytes) = shop.visit_bytes(&small).await;
    assert_eq!(image::load_from_memory(&bytes).unwrap().width(), 320);
    let id = media["id"].as_str().unwrap();
    for bad in [
        format!("/media/{id}"),
        format!("/media/{id}-0.jpg"),
        format!("/media/{id}-320.svg"),
        "/media/..%2f..%2fetc%2fpasswd".into(),
        format!("/media/{}-320.jpg", Uuid::now_v7()),
    ] {
        shop.visit(&bad)
            .await
            .problem(StatusCode::NOT_FOUND, "not_found");
    }
}

#[tokio::test]
async fn only_uploads_may_be_large() {
    let shop = Shop::new().await;
    let large = "x".repeat(600 * 1024);
    let mut input = product("tee", "Tee", &["TEE"]);
    input["maker"] = json!(large);
    shop.post("/v1/products", &input)
        .await
        .problem(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large");
    let category = json!({ "parent_id": null, "name": large, "slug": "a", "position": 0 });
    shop.post("/v1/categories", &category)
        .await
        .problem(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large");
    shop.upload(large.into())
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "not_a_picture");
    shop.upload(vec![0; 10 * 1024 * 1024 + 1])
        .await
        .problem(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large");
}

#[tokio::test]
async fn mistakes_in_products_and_categories_are_named() {
    let shop = Shop::new().await;
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    for (field, value) in [
        ("tax_class", json!("free")),
        ("slug", json!("Not A Slug")),
        ("category_ids", json!([Uuid::now_v7()])),
        ("media_ids", json!([Uuid::now_v7()])),
        ("state", json!("hidden")),
        ("price", json!(100)),
        ("was_price", json!(200)),
    ] {
        let mut input = product("tee", "Tee", &["TEE"]);
        input[field] = value;
        shop.post("/v1/products", &input)
            .await
            .problem(unprocessable, "invalid_body");
    }
    shop.post("/v1/products", &product("tee", "Tee", &["TEE"]))
        .await
        .created();
    shop.post("/v1/products", &product("two", "Two", &["tee"]))
        .await
        .problem(StatusCode::CONFLICT, "sku_taken");

    let category = |name: &str, parent: &Value| json!({ "parent_id": parent, "name": name, "slug": name, "position": 0 });
    let a = shop
        .post("/v1/categories", &category("a", &Value::Null))
        .await
        .created();
    let b = shop
        .post("/v1/categories", &category("b", &a["id"]))
        .await
        .created();
    let path = format!("/v1/categories/{}", a["id"].as_str().unwrap());
    shop.send("PUT", &path, &category("a", &b["id"]))
        .await
        .problem(unprocessable, "category_circle");
    shop.send("DELETE", &path, &Value::Null)
        .await
        .problem(StatusCode::CONFLICT, "has_children");
    shop.post("/v1/categories", &category("b", &Value::Null))
        .await
        .problem(StatusCode::CONFLICT, "slug_taken");
}

#[tokio::test]
async fn stock_is_listed_by_place() {
    let shop = Shop::new().await;
    let place =
        json!({ "name": "Main shop", "pincode": "560001", "state_code": "29", "active": true });
    let main = shop.post("/v1/locations", &place).await.created();
    shop.post("/v1/locations", &place)
        .await
        .problem(StatusCode::CONFLICT, "name_taken");
    for (field, bad) in [
        ("pincode", "1234"),
        ("pincode", "012345"),
        ("state_code", "KA"),
        ("name", ""),
    ] {
        let mut wrong = place.clone();
        wrong[field] = json!(bad);
        shop.post("/v1/locations", &wrong)
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body");
    }
    let made = shop
        .post(
            "/v1/products",
            &product("tee", "Tee", &["T-S", "T-M", "T-L"]),
        )
        .await
        .created();
    for (n, quantity) in [(0, 4), (1, 30), (2, 6)] {
        let id = &made["variants"][n]["id"];
        shop.price(id, 100).await;
        let line = json!({ "variant_id": id, "location_id": main["id"], "quantity": quantity });
        shop.post("/v1/stock/receipts", &line).await.created();
    }
    let all = shop.get("/v1/stock?limit=2").await.ok();
    assert_eq!(all["items"].as_array().unwrap().len(), 2);
    let next = all["next"].as_str().unwrap();
    let rest = shop
        .get(&format!("/v1/stock?limit=2&after={next}"))
        .await
        .ok();
    assert_eq!(
        (rest["items"].as_array().unwrap().len(), &rest["next"]),
        (1, &Value::Null)
    );
    let skus = |page: &Value| -> Vec<String> {
        let items = page["items"].as_array().unwrap();
        let mut skus: Vec<_> = items
            .iter()
            .map(|i| i["sku"].as_str().unwrap().to_owned())
            .collect();
        skus.sort_unstable();
        skus
    };
    let low = shop.get("/v1/stock?low=true").await.ok();
    assert_eq!(skus(&low), ["T-S"]);
    assert_eq!(low["items"][0]["location"], "Main shop");
    assert_eq!(low["items"][0]["available"], 4);
    assert_eq!(
        skus(&shop.get("/v1/stock?low=6").await.ok()),
        ["T-L", "T-S"]
    );
    assert_eq!(
        skus(&shop.get("/v1/stock?q=tee").await.ok()),
        ["T-L", "T-M", "T-S"]
    );
    assert_eq!(skus(&shop.get("/v1/stock?q=sandals").await.ok()), [""; 0]);
    shop.get("/v1/stock?low=few")
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "invalid_query");

    let page = shop.visit("/shop/products/tee").await.ok();
    assert_eq!(page["variants"][1]["stock"]["available"], 30);
    assert_eq!(
        shop.visit("/shop/products?in_stock=true").await.ok()["items"][0]["in_stock"],
        true
    );
    // A place that is closed sells nothing.
    let path = format!("/v1/locations/{}", main["id"].as_str().unwrap());
    let mut closed = place;
    closed["active"] = json!(false);
    assert_eq!(shop.send("PUT", &path, &closed).await.ok()["active"], false);
    assert_eq!(
        shop.visit("/shop/products?in_stock=true").await.ok()["total"],
        0
    );
}

#[tokio::test]
async fn an_import_is_tried_first_and_done_completely_or_not_at_all() {
    const PATH: &str = "/v1/imports/products";
    let shop = Shop::new().await;
    let good = "product_slug,title,state,tax_class,sku,price,option:Size\n\
                tee,Tee,active,clothing,TEE-S,499.00,S\n\
                tee,Tee,active,clothing,TEE-M,499.00,M\n\
                mug,Mug,active,standard,MUG,199.50,\n";
    let dry = shop
        .import(&format!("{PATH}?dry_run=true"), None, good)
        .await
        .ok();
    assert_eq!(dry, json!({ "created": 2, "updated": 0, "errors": [] }));
    assert_eq!(shop.get("/v1/products").await.ok()["items"], json!([]));
    shop.import(PATH, None, good)
        .await
        .problem(StatusCode::BAD_REQUEST, "idempotency_key_required");

    let done = shop.import(PATH, Some("import-01"), good).await.ok();
    assert_eq!(done, json!({ "created": 2, "updated": 0, "errors": [] }));
    assert_eq!(shop.import(PATH, Some("import-01"), good).await.ok(), done);
    let mug = shop.visit("/shop/products/mug").await.ok();
    assert_eq!(mug["variants"][0]["price"]["amount"], 19_950);
    assert_eq!(
        shop.visit("/shop/products/tee").await.ok()["variants"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Two wrong lines, and the right one is not written either.
    let bad = "product_slug,title,state,tax_class,sku,price\n\
               cap,Cap,active,standard,CAP,99.00\n\
               bag,Bag,active,standard,MUG,99.00\n\
               pen,Pen,active,standard,PEN,9.999\n";
    let refused = shop.import(PATH, Some("import-02"), bad).await.ok();
    assert_eq!(
        (&refused["created"], &refused["updated"]),
        (&json!(0), &json!(0))
    );
    let lines: Vec<_> = refused["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["line"].clone())
        .collect();
    assert_eq!(lines, [json!(3), json!(4)]);
    assert_eq!(
        shop.get("/v1/products?q=cap").await.ok()["items"],
        json!([])
    );
    // The key is free for the repaired file.
    let repaired = bad.replace("MUG", "BAG").replace("9.999", "9.99");
    let done = shop.import(PATH, Some("import-02"), &repaired).await.ok();
    assert_eq!(done["created"], 3);

    // Prices need their own permission.
    let editor = shop.with(&["catalog:write"]).await;
    editor
        .import(&format!("{PATH}?dry_run=true"), None, good)
        .await
        .problem(StatusCode::FORBIDDEN, "forbidden");
    let without = "product_slug,title,state,tax_class,sku\nmug,Big mug,active,standard,MUG\n";
    let done = editor.import(PATH, Some("import-03"), without).await.ok();
    assert_eq!(done["updated"], 1);
    let mug = shop.visit("/shop/products/mug").await.ok();
    assert_eq!(
        (&mug["title"], &mug["variants"][0]["price"]["amount"]),
        (&json!("Big mug"), &json!(19_950))
    );
}

/// Prints how long the server takes, for the record in `docs/performance`.
///
/// `scripts/test-db.sh cargo test --release -p lynerrum-http --test catalog -- --ignored --nocapture`
#[tokio::test]
#[ignore = "a measurement, not a test"]
async fn measure_product_page_and_search() {
    let shop = Shop::new().await;
    let category = json!({ "parent_id": null, "name": "Things", "slug": "things", "position": 0 });
    shop.post("/v1/categories", &category).await.created();
    let words = [
        "cotton", "linen", "steel", "wooden", "blue", "large", "soft", "classic",
    ];
    let things = ["shirt", "kurta", "bottle", "chair", "lamp", "towel", "bag"];
    for file in 0..20 {
        let mut csv = String::from(
            "product_slug,title,brand,state,tax_class,categories,sku,price,option:Size\n",
        );
        for n in file * 250..(file + 1) * 250 {
            let title = format!(
                "{} {} {} {n}",
                words[n % 8],
                words[n / 8 % 8],
                things[n % 7]
            );
            for size in ["S", "L"] {
                writeln!(
                    csv,
                    "p-{n},{title},Brand {},active,standard,things,SKU-{n:05}-{size},{},{size}",
                    n % 40,
                    100 + n % 900
                )
                .unwrap();
            }
        }
        let begun = Instant::now();
        let done = shop
            .import(
                "/v1/imports/products",
                Some(&format!("import-{file}")),
                &csv,
            )
            .await;
        assert_eq!(done.ok()["created"], 250);
        println!(
            "importing 250 products with 2 variants: {:?}",
            begun.elapsed()
        );
    }
    let scope = shop.scope().await;
    let mut tx = shop.t.db.tenant_tx(&scope, "test").await.unwrap();
    let variants = lynerrum_catalog::variants_page(&mut tx, None, None, 10_000)
        .await
        .unwrap();
    drop(tx);
    let location = LocationId(Uuid::now_v7());
    for lines in variants.chunks(100) {
        let mut tx = shop.t.db.tenant_tx(&scope, "test").await.unwrap();
        for variant in lines {
            let line = Line {
                variant: VariantId(variant.id.0),
                location,
                qty: Qty::new(10).unwrap(),
            };
            lynerrum_stock::receive(&mut tx, line).await.unwrap();
        }
        tx.commit().await.unwrap();
    }
    sqlx::query("ANALYZE")
        .execute(shop.t.owner.pool())
        .await
        .unwrap();
    for path in [
        "/shop/products/p-2500",
        "/shop/products?limit=24",
        "/shop/products?q=cotton+shirt&limit=24",
        "/shop/products?q=SKU-02500&limit=24",
        "/shop/products?q=coton+shrt&limit=24",
        "/shop/products?category=things&in_stock=true&sort=price&limit=24",
    ] {
        let mut times = Vec::new();
        for _ in 0..200 {
            let begun = Instant::now();
            shop.visit(path).await.ok();
            times.push(begun.elapsed());
        }
        times.sort_unstable();
        println!(
            "{path}: median {:?}, 95% {:?}, worst {:?}",
            times[100], times[190], times[199]
        );
    }
}

#[test]
fn the_test_picture_is_a_picture() {
    let picture = image::load(Cursor::new(png(2, 1)), image::ImageFormat::Png).unwrap();
    assert_eq!((picture.width(), picture.height()), (2, 1));
}
