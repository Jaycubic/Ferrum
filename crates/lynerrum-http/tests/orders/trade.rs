// SPDX-License-Identifier: AGPL-3.0-only
//! Wholesale over HTTP, in the shop of the order tests.

use sqlx::Connection as _;

use super::*;

const ONE: i64 = 100_000 + DELIVERY;

fn contract(credit: i64) -> Value {
    json!({
        "name": "Sample Schools", "gstin": null, "phone": null, "state": "active",
        "kind": "buyer", "price_list_id": null, "credit_limit": inr(credit),
        "terms_days": 30, "minimum_order": null,
    })
}

fn member(email: &str, role: &str, limit: Value) -> Value {
    json!({ "email": email, "name": "Ravi Example", "role": role, "order_limit": limit })
}

/// An open account, its id, and the cookies of its admin and of a buyer who may
/// spend nothing alone.
pub(super) async fn school(shop: &Shop, credit: i64) -> (String, String, String) {
    let made = shop
        .staff("POST", "/v1/organisations", &contract(credit))
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let id = made.body["id"].as_str().unwrap().to_owned();
    let path = format!("/v1/organisations/{id}/members");
    for new in [
        member("admin@example.test", "admin", Value::Null),
        member("buyer@example.test", "buyer", inr(0)),
    ] {
        shop.staff("POST", &path, &new).await.ok();
    }
    (
        id,
        shop.customer_cookie("admin@example.test").await,
        shop.customer_cookie("buyer@example.test").await,
    )
}

pub(super) fn order(shop: &Shop, quantity: u32, total: i64) -> Value {
    json!({
        "lines": [{ "variant_id": shop.variants[0], "quantity": quantity }],
        "shipping": request("credit", 0)["shipping"], "po_number": "PO-7",
        "payment_method": "credit", "expected_total": inr(total),
    })
}

#[tokio::test]
async fn from_the_application_to_the_statement() {
    let shop = Shop::new(50).await;
    let cookie = shop.customer_cookie("owner@example.test").await;
    let visit =
        async |method, path: &str, body: &Value| shop.visit(&cookie, method, path, body).await;
    visit("GET", "/trade/me", &Value::Null)
        .await
        .is(403, "no_organisation");
    let form = json!({ "name": "Sample Schools", "gstin": null, "kind": "buyer",
                       "phone": "9876543210" });
    let made = visit("POST", "/trade/apply", &form).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    assert_eq!(made.body["state"], "pending");
    visit("POST", "/trade/apply", &form)
        .await
        .is(409, "already_member");
    assert_eq!(
        visit("GET", "/trade/me", &Value::Null).await.ok()["member"]["role"],
        "admin"
    );
    let lines = json!({ "lines": [{ "variant_id": shop.variants[0], "quantity": 1 }],
                        "coupon": null });
    visit("POST", "/trade/quote", &lines)
        .await
        .is(403, "organisation_not_active");
    visit("POST", "/trade/orders", &order(&shop, 1, ONE))
        .await
        .is(403, "organisation_not_active");

    let id = made.body["id"].as_str().unwrap();
    let path = format!("/v1/organisations/{id}");
    shop.staff("PUT", &path, &contract(2 * ONE)).await.ok();
    let catalog = visit("GET", "/trade/catalog?limit=100", &Value::Null)
        .await
        .ok();
    assert_eq!(catalog["items"].as_array().unwrap().len(), 2);
    assert_eq!(catalog["items"][0]["tiers"][0]["unit"], inr(100_000));
    let pasted = visit("POST", "/trade/lines", &json!({ "text": "sh-s 2\nzzz 1" }))
        .await
        .ok();
    assert_eq!(pasted["lines"][0]["variant_id"], json!(shop.variants[0]));
    assert_eq!(pasted["unknown"], json!(["zzz 1"]));
    let quote = visit("POST", "/trade/quote", &lines).await.ok();
    assert_eq!(quote["total"], inr(100_000));

    // The old total shows the new quote, and nothing is ordered.
    let changed = visit("POST", "/trade/orders", &order(&shop, 1, 100_000)).await;
    changed.is(409, "price_changed");
    assert_eq!(changed.body["quote"]["total"], inr(ONE));
    let mut cheap = order(&shop, 1, ONE);
    cheap["lines"][0]["unit"] = inr(1);
    visit("POST", "/trade/orders", &cheap)
        .await
        .is(422, "invalid_body");

    // The same request twice is one order.
    let key = Uuid::now_v7().to_string();
    let headers = [("cookie", cookie.as_str()), ("idempotency-key", &key)];
    let body = order(&shop, 1, ONE);
    let first = shop.send("POST", "/trade/orders", &headers, &body).await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
    assert_eq!(first.body["next"]["type"], "done");
    let again = shop
        .send("POST", "/trade/orders", &headers, &body)
        .await
        .ok();
    assert_eq!(again["order"]["id"], first.body["order"]["id"]);
    let other = order(&shop, 1, ONE + 1);
    shop.send("POST", "/trade/orders", &headers, &other)
        .await
        .is(409, "idempotency_mismatch");
    visit("POST", "/trade/orders", &order(&shop, 2, 2 * ONE))
        .await
        .is(409, "credit_exceeded");
    // More than the credit and more than the stock. The buyer hears about the credit:
    // that holds however many units the shop has, and it is known before any stock is
    // locked.
    let huge = order(&shop, 500, 500 * ONE);
    visit("POST", "/trade/orders", &huge)
        .await
        .is(409, "credit_exceeded");
    // With enough credit, the stock is what stops it.
    shop.staff("PUT", &path, &contract(600 * ONE)).await.ok();
    visit("POST", "/trade/orders", &huge)
        .await
        .is(409, "out_of_stock");
    shop.staff("PUT", &path, &contract(2 * ONE)).await.ok();

    let paid = json!({ "amount": inr(5_000), "reference": "UTR 1" });
    let path = format!("{path}/payments");
    let now = shop.staff("POST", &path, &paid).await.ok();
    assert_eq!(now["credit_used"], inr(ONE - 5_000));
    shop.staff("POST", &path, &paid)
        .await
        .is(409, "reference_used");
    // The same transfer cannot pay the order as well.
    let order_id = first.body["order"]["id"].as_str().unwrap();
    let received = format!("/v1/orders/{order_id}/payment-received");
    shop.staff("POST", &received, &Value::Null)
        .await
        .is(422, "invalid_body");
    shop.staff("POST", &received, &json!({ "reference": "utr1" }))
        .await
        .is(409, "reference_used");
    let statement = visit("GET", "/trade/statement", &Value::Null).await.ok();
    assert_eq!(statement["closing"], inr(ONE - 5_000));
    assert_eq!(statement["entries"].as_array().unwrap().len(), 2);
    assert_eq!(statement["due"][0]["amount"], inr(ONE - 5_000));
    for bad in [
        "from=2026-4-1",
        "from=2026-04-02&to=2026-04-01",
        "from=2020-01-01",
    ] {
        let path = format!("/trade/statement?{bad}");
        let reply = visit("GET", &path, &Value::Null).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }

    let id = first.body["order"]["id"].as_str().unwrap();
    let repeat = visit("POST", &format!("/trade/orders/{id}/repeat"), &Value::Null)
        .await
        .ok();
    assert_eq!(repeat["lines"][0]["quantity"], 1);
    let list = visit("GET", "/trade/orders", &Value::Null).await.ok();
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert!(list["items"][0].get("token").is_none_or(Value::is_null));
}

#[tokio::test]
async fn a_large_order_waits_for_somebody_else() {
    let shop = Shop::new(50).await;
    let (id, admin, buyer) = school(&shop, 10 * ONE).await;
    let mut body = order(&shop, 1, ONE);
    body["payment_method"] = json!("test");
    let placed = shop
        .visit(&buyer, "POST", "/trade/orders", &body)
        .await
        .ok();
    assert_eq!(placed["order"]["state"], "awaiting_approval");
    assert_eq!(placed["next"]["type"], "approval");
    let order_id = placed["order"]["id"].as_str().unwrap();
    let path = format!("/trade/approvals/{order_id}");
    let yes = json!({ "decision": "approve", "note": "Fine" });
    shop.visit(&buyer, "GET", "/trade/approvals", &Value::Null)
        .await
        .is(403, "role");
    shop.visit(&buyer, "POST", &path, &yes)
        .await
        .is(403, "role");
    let waiting = shop
        .visit(&admin, "GET", "/trade/approvals", &Value::Null)
        .await
        .ok();
    assert_eq!(waiting["items"][0]["id"], order_id);
    let done = shop.visit(&admin, "POST", &path, &yes).await.ok();
    assert_eq!(done["state"], "payment_pending");
    // Now it can be paid.
    let path = format!("/trade/orders/{order_id}/pay");
    let next = shop.visit(&buyer, "POST", &path, &Value::Null).await.ok();
    assert_eq!(next["next"]["type"], "redirect");
    shop.pays(&next, "paid").await.ok();
    let path = format!("/trade/orders/{order_id}");
    let now = shop.visit(&buyer, "GET", &path, &Value::Null).await.ok();
    assert_eq!(now["state"], "paid");

    // Members belong to the admins.
    let new = member("new@example.test", "buyer", Value::Null);
    for (method, path, body) in [
        ("GET", "/trade/members".to_owned(), Value::Null),
        ("POST", "/trade/members".to_owned(), new.clone()),
        (
            "PUT",
            format!("/trade/members/{}", Uuid::now_v7()),
            new.clone(),
        ),
        (
            "DELETE",
            format!("/trade/members/{}", Uuid::now_v7()),
            Value::Null,
        ),
    ] {
        shop.visit(&buyer, method, &path, &body)
            .await
            .is(403, "role");
    }
    let added = shop
        .visit(&admin, "POST", "/trade/members", &new)
        .await
        .ok();
    let path = format!("/trade/members/{}", added["id"].as_str().unwrap());
    let changed = member("new@example.test", "approver", inr(5));
    let changed = shop.visit(&admin, "PUT", &path, &changed).await.ok();
    assert_eq!(changed["role"], "approver");
    let gone = shop.visit(&admin, "DELETE", &path, &Value::Null).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    let all = shop
        .visit(&admin, "GET", "/trade/members", &Value::Null)
        .await
        .ok();
    let all = all.as_array().unwrap();
    assert_eq!(all.len(), 2);
    let me = all.iter().find(|one| one["role"] == "admin").unwrap();
    let me = me["id"].as_str().unwrap();
    for (cookie, path) in [
        (Some(&admin), format!("/trade/members/{me}")),
        (None, format!("/v1/organisations/{id}/members/{me}")),
    ] {
        let reply = match cookie {
            Some(cookie) => shop.visit(cookie, "DELETE", &path, &Value::Null).await,
            None => shop.staff("DELETE", &path, &Value::Null).await,
        };
        reply.is(409, "last_admin");
    }
}

/// T16: credit and money received are as serious as a refund.
#[tokio::test]
async fn credit_and_transfers_need_a_fresh_sign_in() {
    let shop = Shop::new(5).await;
    let made = shop.staff("POST", "/v1/organisations", &contract(5)).await;
    let id = made.ok()["id"].as_str().unwrap().to_owned();
    let one = format!("/v1/organisations/{id}");
    let cookie = shop.staff_cookie(&PERMISSIONS).await;
    let paid = json!({ "amount": inr(5), "reference": "UTR 1" });
    let routes = [
        ("POST", "/v1/organisations".to_owned(), contract(9)),
        ("PUT", one.clone(), contract(9)),
        ("POST", format!("{one}/payments"), paid),
    ];
    shop.sign_ins_are_fresh(false).await;
    for (method, path, body) in &routes {
        shop.visit(&cookie, method, path, body)
            .await
            .is(403, "fresh_sign_in_required");
    }
    // Looking is not serious, and nothing was changed.
    let seen = shop.visit(&cookie, "GET", &one, &Value::Null).await.ok();
    assert_eq!(
        (&seen["credit_limit"], &seen["credit_used"]),
        (&inr(5), &inr(0))
    );
    let all = "SELECT count(*) FROM trade.organisation";
    assert_eq!(shop.count(all).await, 1);
    shop.sign_ins_are_fresh(true).await;
    for (method, path, body) in &routes {
        shop.visit(&cookie, method, path, body).await.ok();
    }
    assert_eq!(shop.count(all).await, 2);
}

/// Staff take back a mistyped payment, after a fresh sign-in.
#[tokio::test]
async fn a_payment_is_taken_back_with_a_fresh_sign_in() {
    let shop = Shop::new(50).await;
    let (id, ..) = school(&shop, 10 * ONE).await;
    let path = format!("/v1/organisations/{id}/payments");
    let paid = json!({ "amount": inr(50_000), "reference": "UTR 1" });
    shop.staff("POST", &path, &paid).await.ok();
    let list = shop.staff("GET", &path, &Value::Null).await.ok();
    assert_eq!(list["items"][0]["reference"], "UTR 1");
    assert!(list["items"][0]["reversed"].is_null());
    let payment = list["items"][0]["id"].as_str().unwrap();
    let undo = format!("{path}/{payment}/reverse");
    let why = json!({ "reason": "A zero too many" });

    let cookie = shop.staff_cookie(&["trade:read", "trade:write"]).await;
    let mut admin = sqlx::PgConnection::connect(&shop.t.admin_url)
        .await
        .unwrap();
    sqlx::query("UPDATE identity.staff_session SET fresh_until = now() - interval '1 s'")
        .execute(&mut admin)
        .await
        .unwrap();
    shop.visit(&cookie, "POST", &undo, &why)
        .await
        .is(403, "fresh_sign_in_required");
    sqlx::query("UPDATE identity.staff_session SET fresh_until = now() + interval '1 min'")
        .execute(&mut admin)
        .await
        .unwrap();
    shop.visit(&cookie, "POST", &undo, &json!({ "reason": "" }))
        .await
        .is(422, "invalid_body");
    let now = shop.visit(&cookie, "POST", &undo, &why).await.ok();
    assert_eq!(now["credit_used"], inr(0));
    shop.visit(&cookie, "POST", &undo, &why)
        .await
        .is(409, "already_reversed");
    let list = shop.staff("GET", &path, &Value::Null).await.ok();
    assert_eq!(list["items"][0]["reversed"]["reason"], "A zero too many");
    let other = shop.neighbour().await;
    other.staff("POST", &undo, &why).await.is(404, "not_found");
}

fn staff_routes(id: &str) -> Vec<(&'static str, String, &'static str)> {
    let one = format!("/v1/organisations/{id}");
    vec![
        ("GET", "/v1/organisations".into(), "trade:read"),
        ("POST", "/v1/organisations".into(), "trade:write"),
        ("GET", one.clone(), "trade:read"),
        ("PUT", one.clone(), "trade:write"),
        ("GET", format!("{one}/members"), "trade:read"),
        ("POST", format!("{one}/members"), "trade:write"),
        ("DELETE", format!("{one}/members/{id}"), "trade:write"),
        ("GET", format!("{one}/payments"), "trade:read"),
        ("POST", format!("{one}/payments"), "trade:write"),
        (
            "POST",
            format!("{one}/payments/{id}/reverse"),
            "trade:write",
        ),
        ("GET", format!("{one}/supplies"), "trade:read"),
        ("PUT", format!("{one}/supplies"), "trade:write"),
    ]
}

fn buyer_routes(id: &str) -> Vec<(&'static str, String)> {
    vec![
        ("POST", "/trade/apply".into()),
        ("GET", "/trade/me".into()),
        ("GET", "/trade/catalog".into()),
        ("POST", "/trade/lines".into()),
        ("POST", "/trade/quote".into()),
        ("GET", "/trade/orders".into()),
        ("POST", "/trade/orders".into()),
        ("GET", format!("/trade/orders/{id}")),
        ("POST", format!("/trade/orders/{id}/repeat")),
        ("POST", format!("/trade/orders/{id}/pay")),
        ("GET", "/trade/approvals".into()),
        ("POST", format!("/trade/approvals/{id}")),
        ("GET", "/trade/statement".into()),
        ("GET", "/trade/members".into()),
        ("POST", "/trade/members".into()),
        ("PUT", format!("/trade/members/{id}")),
        ("DELETE", format!("/trade/members/{id}")),
        ("GET", "/trade/supply/orders".into()),
        ("POST", format!("/trade/supply/orders/{id}/dispatch")),
    ]
}

#[tokio::test]
async fn trade_routes_need_a_login_and_their_permission() {
    let shop = Shop::new(5).await;
    let id = Uuid::now_v7().to_string();
    for (method, path, permission) in staff_routes(&id) {
        shop.send(method, &path, &[], &json!({}))
            .await
            .is(401, "unauthorized");
        let others: Vec<&str> = PERMISSIONS
            .into_iter()
            .filter(|one| *one != permission)
            .collect();
        let tenant = shop.a.tenant();
        let key = shop.t.owner.create_key(tenant, &others).await.unwrap();
        shop.with_key(&key, method, &path, &json!({}))
            .await
            .is(403, "forbidden");
    }
    for (method, path) in buyer_routes(&id) {
        shop.send(method, &path, &[], &json!({}))
            .await
            .is(401, "unauthorized");
    }
}

/// T1: another organisation of the same shop, and another shop.
#[tokio::test]
async fn nobody_reaches_another_organisation() {
    let shop = Shop::new(50).await;
    let (id, admin, _) = school(&shop, 10 * ONE).await;
    let placed = shop
        .visit(&admin, "POST", "/trade/orders", &order(&shop, 1, ONE))
        .await
        .ok();
    let order_id = placed["order"]["id"].as_str().unwrap();
    let members = shop
        .visit(&admin, "GET", "/trade/members", &Value::Null)
        .await
        .ok();
    let member_id = members[0]["id"].as_str().unwrap();

    let other = shop
        .staff("POST", "/v1/organisations", &contract(10 * ONE))
        .await
        .ok();
    let path = format!(
        "/v1/organisations/{}/members",
        other["id"].as_str().unwrap()
    );
    let new = member("rival@example.test", "admin", Value::Null);
    shop.staff("POST", &path, &new).await.ok();
    // Staff cannot reach a member through the wrong organisation either.
    shop.staff("DELETE", &format!("{path}/{member_id}"), &Value::Null)
        .await
        .is(404, "not_found");
    let rival = shop.customer_cookie("rival@example.test").await;
    let yes = json!({ "decision": "approve", "note": null });
    let change = member("admin@example.test", "buyer", Value::Null);
    for (method, path, body) in [
        ("GET", format!("/trade/orders/{order_id}"), &Value::Null),
        (
            "POST",
            format!("/trade/orders/{order_id}/repeat"),
            &Value::Null,
        ),
        (
            "POST",
            format!("/trade/orders/{order_id}/pay"),
            &Value::Null,
        ),
        ("POST", format!("/trade/approvals/{order_id}"), &yes),
        ("PUT", format!("/trade/members/{member_id}"), &change),
        (
            "DELETE",
            format!("/trade/members/{member_id}"),
            &Value::Null,
        ),
    ] {
        shop.visit(&rival, method, &path, body)
            .await
            .is(404, "not_found");
    }
    let list = shop
        .visit(&rival, "GET", "/trade/orders", &Value::Null)
        .await
        .ok();
    assert_eq!(list["items"], json!([]));

    let b = shop.neighbour().await;
    let list = b.staff("GET", "/v1/organisations", &Value::Null).await.ok();
    assert_eq!(list["items"], json!([]));
    let one = format!("/v1/organisations/{id}");
    let paid = json!({ "amount": inr(5), "reference": "UTR" });
    for (method, path, body) in [
        ("GET", one.clone(), &Value::Null),
        ("PUT", one.clone(), &contract(5)),
        ("GET", format!("{one}/members"), &Value::Null),
        ("POST", format!("{one}/members"), &new),
        ("DELETE", format!("{one}/members/{member_id}"), &Value::Null),
        ("POST", format!("{one}/payments"), &paid),
    ] {
        b.staff(method, &path, body).await.is(404, "not_found");
    }
    b.visit(&admin, "GET", "/trade/me", &Value::Null)
        .await
        .is(401, "unauthorized");
}

/// The customer pages know the membership, and forget it.
#[tokio::test]
async fn an_account_shows_and_exports_its_membership() {
    let shop = Shop::new(5).await;
    let (id, _, buyer) = school(&shop, 0).await;
    let me = shop
        .visit(&buyer, "GET", "/shop/me", &Value::Null)
        .await
        .ok();
    assert_eq!(me["organisation"]["id"], json!(id));
    assert_eq!(me["organisation"]["role"], "buyer");
    let all = shop
        .visit(&buyer, "GET", "/shop/me/export", &Value::Null)
        .await
        .ok();
    assert!(all.to_string().contains("Sample Schools"));
    let gone = shop.visit(&buyer, "DELETE", "/shop/me", &Value::Null).await;
    assert!(gone.status.is_success(), "{}", gone.body);
    let path = format!("/v1/organisations/{id}/members");
    let left = shop.staff("GET", &path, &Value::Null).await.ok();
    assert_eq!(left.as_array().unwrap().len(), 1);
}

/// Adds an organisation that supplies goods. Returns its id and a member's cookie.
async fn supplier(shop: &Shop, email: &str) -> (String, String) {
    let mut contract = contract(0);
    contract["kind"] = json!("supplier");
    let made = shop.staff("POST", "/v1/organisations", &contract).await;
    let id = made.ok()["id"].as_str().unwrap().to_owned();
    let path = format!("/v1/organisations/{id}/members");
    let who = member(email, "admin", Value::Null);
    shop.staff("POST", &path, &who).await.ok();
    (id, shop.customer_cookie(email).await)
}

/// A supplier sees what it has to send and where, and nothing of anybody else.
#[tokio::test]
async fn a_supplier_sends_only_its_own_goods() {
    let shop = Shop::new(50).await;
    let mug = json!({
        "slug": "mug", "title": "Mug", "brand": null, "description": [], "category_ids": [],
        "attributes": [], "media_ids": [],
        "variants": [{ "sku": "MUG", "title": "One", "options": { "Size": "One" },
                       "barcode": null, "weight_grams": 200, "pack_size": 1, "active": true }],
        "state": "active", "hsn": "6912", "tax_class": "standard",
        "country_of_origin": "India", "maker": null,
    });
    let mug = shop.staff("POST", "/v1/products", &mug).await.ok();
    let (mug, mug_variant) = (&mug["id"], mug["variants"][0]["id"].as_str().unwrap());
    let lists = shop.staff("GET", "/v1/price-lists", &Value::Null).await;
    let list = lists.ok()[0]["id"].as_str().unwrap().to_owned();
    let tiers = json!({ "tiers": [{ "min_quantity": 1, "unit": inr(100_000) }] });
    let path = format!("/v1/price-lists/{list}/prices/{mug_variant}");
    shop.staff("PUT", &path, &tiers).await.ok();
    let mut tx = shop.tx().await;
    let line = lynerrum_stock::Line {
        variant: lynerrum_kernel::VariantId(mug_variant.parse().unwrap()),
        location: lynerrum_stock::locations(&mut tx).await.unwrap()[0].id,
        qty: lynerrum_kernel::Qty::new(5).unwrap(),
    };
    lynerrum_stock::receive(&mut tx, line).await.unwrap();
    tx.commit().await.unwrap();
    let shirt = shop
        .staff("GET", "/v1/products?q=shirt", &Value::Null)
        .await;
    let shirt = shirt.ok()["items"][0]["id"].clone();

    let (weavers, weaver) = supplier(&shop, "weaver@example.test").await;
    let (potters, potter) = supplier(&shop, "potter@example.test").await;
    let (buyers, buyer, _) = school(&shop, 10 * ONE).await;
    let set = async |id: &str, products: Value| {
        let path = format!("/v1/organisations/{id}/supplies");
        shop.staff("PUT", &path, &json!({ "product_ids": products }))
            .await
    };
    set(&weavers, json!([shirt])).await.ok();
    set(&potters, json!([shirt, mug]))
        .await
        .is(409, "supplied_by_another");
    set(&potters, json!([Uuid::now_v7()]))
        .await
        .is(422, "invalid_body");
    set(&buyers, json!([mug])).await.is(422, "invalid_body");
    set(&potters, json!([mug])).await.ok();

    // One unpaid order, which nobody may send, and a paid one with both products.
    shop.order("test").await;
    let cookie = shop.cart(1).await;
    let path = format!("/shop/cart/lines/{mug_variant}");
    let two = json!({ "quantity": 2 });
    shop.visit(&cookie, "PUT", &path, &two).await.ok();
    let body = request("cod", 300_000 + DELIVERY);
    let key = Uuid::now_v7().to_string();
    let order = shop.checkout(&cookie, &key, &body).await.ok()["order"].clone();

    let all = "/trade/supply/orders";
    let seen = shop.visit(&potter, "GET", all, &Value::Null).await.ok();
    assert_eq!(seen["items"].as_array().unwrap().len(), 1);
    let one = &seen["items"][0];
    assert_eq!((&one["id"], &one["state"]), (&order["id"], &json!("new")));
    assert_eq!(one["lines"].as_array().unwrap().len(), 1);
    assert_eq!(one["lines"][0]["quantity"], 2);
    assert_eq!(one["ship_to"]["city"], "Mumbai");
    let text = seen.to_string();
    for hidden in ["asha@example.test", "SH-S", "amount", "left"] {
        assert!(!text.contains(hidden), "{hidden}");
    }
    shop.visit(&buyer, "GET", all, &Value::Null)
        .await
        .is(403, "not_a_supplier");

    let send = format!("{all}/{}/dispatch", order["id"].as_str().unwrap());
    let parcel = json!({ "carrier": "Example Post", "tracking": null });
    let sent = shop.visit(&potter, "POST", &send, &parcel).await.ok();
    assert_eq!(sent["state"], "dispatched");
    let again = shop.visit(&potter, "POST", &send, &parcel).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    // The other part still waits for the other supplier.
    let rest = shop.visit(&weaver, "GET", all, &Value::Null).await.ok();
    assert_eq!(rest["items"][0]["state"], "new");
    let buyer_sees = shop.look(&order).await;
    let events = buyer_sees["events"].to_string();
    assert!(!events.contains("supplier"), "{events}");

    // Without the product the order is gone, and a closed account sees nothing.
    set(&weavers, json!([])).await.ok();
    let rest = shop.visit(&weaver, "GET", all, &Value::Null).await.ok();
    assert_eq!(rest["items"], json!([]));
    shop.visit(&weaver, "POST", &send, &parcel)
        .await
        .is(404, "not_found");
    let mut closed = contract(0);
    closed["kind"] = json!("supplier");
    closed["state"] = json!("suspended");
    let path = format!("/v1/organisations/{potters}");
    shop.staff("PUT", &path, &closed).await.ok();
    shop.visit(&potter, "GET", all, &Value::Null)
        .await
        .is(403, "organisation_not_active");
}

/// T16: an invitation to a business is for the owner of the address, not for a host's
/// user who named it first.
#[tokio::test]
async fn a_claimed_address_opens_no_business() {
    let shop = Shop::new(5).await;
    let mallory = shop.claimant("ravi@example.test").await;
    let made = shop
        .staff("POST", "/v1/organisations", &contract(ONE))
        .await
        .ok();
    let path = format!("/v1/organisations/{}/members", made["id"].as_str().unwrap());
    let new = member("ravi@example.test", "admin", Value::Null);
    shop.staff("POST", &path, &new).await.ok();
    shop.visit(&mallory, "GET", "/trade/me", &Value::Null)
        .await
        .is(401, "unauthorized");
    let ravi = shop.customer_cookie("ravi@example.test").await;
    let me = shop.visit(&ravi, "GET", "/trade/me", &Value::Null).await;
    assert_eq!(me.ok()["member"]["role"], "admin");
}

/// Staff judge an application by its address, so it must be true.
#[tokio::test]
async fn a_claimed_address_cannot_apply() {
    let shop = Shop::new(5).await;
    let mallory = shop.claimant("ravi@example.test").await;
    let form = json!({ "name": "Sample Schools", "gstin": null, "kind": "buyer",
                       "phone": "9876543210" });
    shop.visit(&mallory, "POST", "/trade/apply", &form)
        .await
        .is(403, "address_not_proven");
}
