// SPDX-License-Identifier: AGPL-3.0-only
//! Reports, exports and the compliance list, in the shop of the order tests.

use lynerrum_storefront::local_date;

use super::*;

const PATHS: [(&str, &str); 8] = [
    ("/v1/reports/today", "reports:read"),
    ("/v1/reports/sales", "reports:read"),
    ("/v1/reports/gst?month=2026-04", "reports:read"),
    ("/v1/reports/compliance", "reports:read"),
    ("/v1/exports/orders.csv", "reports:export"),
    ("/v1/exports/customers.csv", "reports:export"),
    ("/v1/exports/products.csv", "reports:export"),
    ("/v1/exports/gst.csv", "reports:export"),
];

impl Shop {
    async fn report(&self, path: &str) -> Value {
        self.staff("GET", path, &Value::Null).await.ok()
    }

    /// The lines of a file, after the names of its columns.
    async fn csv(&self, name: &str) -> Vec<String> {
        let request = Request::get(format!("/v1/exports/{name}.csv"))
            .header("host", &self.host)
            .header("authorization", format!("Bearer {}", self.key))
            .body(Body::empty())
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers["content-type"], "text/csv; charset=utf-8");
        assert_eq!(headers["cache-control"], "no-store");
        let bytes = to_bytes(response.into_body(), 1 << 24).await.unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(text.starts_with('\u{feff}') && text.ends_with("\r\n"));
        text.split_terminator("\r\n")
            .skip(1)
            .map(Into::into)
            .collect()
    }
}

#[tokio::test]
async fn report_routes_need_a_login_and_their_permission() {
    let shop = Shop::new(5).await;
    for (path, permission) in PATHS {
        shop.send("GET", path, &[], &Value::Null)
            .await
            .is(401, "unauthorized");
        let others: Vec<&str> = PERMISSIONS
            .into_iter()
            .filter(|one| *one != permission)
            .collect();
        let tenant = shop.a.tenant();
        let key = shop.t.owner.create_key(tenant, &others).await.unwrap();
        shop.with_key(&key, "GET", path, &Value::Null)
            .await
            .is(403, "forbidden");
    }
    // A list of people needs the right to see people.
    let tenant = shop.a.tenant();
    let key = shop.t.owner.create_key(tenant, &["reports:export"]).await;
    shop.with_key(
        &key.unwrap(),
        "GET",
        "/v1/exports/customers.csv",
        &Value::Null,
    )
    .await
    .is(403, "forbidden");
}

/// T16.
#[tokio::test]
async fn exports_need_a_fresh_sign_in_and_leave_a_trace() {
    let shop = Shop::new(5).await;
    let cookie = shop.staff_cookie(&PERMISSIONS).await;
    let mut tx = shop.t.owner.tenant_tx(&shop.a, "test").await.unwrap();
    sqlx::query("UPDATE identity.staff_session SET fresh_until = now() - interval '1 minute'")
        .execute(tx.conn())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    for (path, permission) in PATHS {
        let reply = shop.visit(&cookie, "GET", path, &Value::Null).await;
        if permission == "reports:export" {
            reply.is(403, "fresh_sign_in_required");
        } else {
            reply.ok();
        }
    }
    let traces = "SELECT count(*) FROM journal.event WHERE kind = 'data.exported'";
    assert_eq!(shop.count(traces).await, 0);
    let fresh = shop.staff_cookie(&PERMISSIONS).await;
    let reply = shop
        .visit(&fresh, "GET", "/v1/exports/orders.csv", &Value::Null)
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(shop.count(traces).await, 1);
}

/// Days, products, categories, tax and files all come to the same sum, also after a
/// refund.
#[tokio::test]
async fn every_report_tells_the_same_story() {
    let shop = Shop::new(20).await;
    let one = 100_000 + DELIVERY;
    shop.paid().await;
    let returned = shop.paid().await;
    let waiting = shop.order("test").await;
    let today = local_date(OffsetDateTime::now_utc()).to_string();

    let now = shop.report("/v1/reports/today").await;
    assert_eq!(now["sales_today"], inr(2 * one));
    assert_eq!(
        (&now["orders_today"], &now["to_dispatch"]),
        (&json!(2), &json!(2))
    );
    let week = now["sales_7_days"].as_array().unwrap();
    assert_eq!((week.len(), &week[6]["date"]), (7, &json!(today)));
    assert_eq!(week[0]["total"], inr(0));

    // Money back for a part of an order.
    let id = returned["id"].as_str().unwrap();
    let refund = json!({ "amount": inr(30_000), "reason": "Torn", "restock": false });
    shop.staff("POST", &format!("/v1/orders/{id}/refunds"), &refund)
        .await
        .ok();
    send_refunds(&shop).await;
    let left = 2 * one - 30_000;
    let month = &today[..7];
    let days = shop.report("/v1/reports/sales").await;
    assert_eq!(days["total"], inr(left));
    let last = days["rows"].as_array().unwrap().last().unwrap();
    assert_eq!((&last["key"], &last["orders"]), (&json!(today), &json!(2)));
    for by in ["product", "category"] {
        let found = shop.report(&format!("/v1/reports/sales?by={by}")).await;
        assert_eq!(found["total"], inr(left), "{by}");
        let rows = found["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{by}: {rows:?}");
        let goods = rows.iter().find(|row| row["key"] != "delivery").unwrap();
        let label = if by == "product" {
            "Shirt"
        } else {
            "No category"
        };
        assert_eq!(
            (&goods["label"], &goods["orders"]),
            (&json!(label), &json!(2))
        );
    }
    let gst = shop.report(&format!("/v1/reports/gst?month={month}")).await;
    let amount = |value: &Value| value["amount"].as_i64().unwrap();
    assert_eq!(amount(&gst["taxable"]) + amount(&gst["tax"]), left);
    let columns = |line: &str| -> Vec<i64> {
        line.split(',')
            .skip(7)
            .map(|cell| cell.replace('.', "").parse().unwrap())
            .collect()
    };
    let lines = shop.csv("gst").await;
    let sum: i64 = lines.iter().flat_map(|line| columns(line)).sum();
    assert_eq!(sum, left);
    assert!(lines.iter().any(|line| line.contains("credit_note")));

    // The order that is not paid is in the list of orders, and in no sum.
    let orders = shop.csv("orders").await;
    assert_eq!(orders.len(), 3);
    let number = waiting["order"]["number"].as_str().unwrap();
    assert!(orders.iter().any(|line| line.contains(number)));
    let all = orders.join("\n");
    assert!(!all.contains("asha") && !all.contains("Asha"));
}

/// T18, from the product to the file.
#[tokio::test]
async fn a_name_cannot_become_a_formula() {
    let shop = Shop::new(5).await;
    let product = json!({
        "slug": "trap", "title": "=HYPERLINK(\"x\")", "brand": "@brand", "description": [],
        "category_ids": [], "attributes": [], "media_ids": [],
        "variants": [{ "sku": "TRAP", "title": "+M", "options": {}, "barcode": null,
                       "weight_grams": null, "pack_size": 1, "active": true }],
        "state": "active", "hsn": null, "tax_class": "standard", "country_of_origin": null,
        "maker": null,
    });
    shop.staff("POST", "/v1/products", &product).await.ok();
    let lines = shop.csv("products").await;
    assert_eq!(lines.len(), 3);
    let trap = lines.iter().find(|line| line.contains("TRAP")).unwrap();
    assert!(trap.contains(r#""'=HYPERLINK(""x"")""#), "{trap}");
    assert!(
        trap.contains("\"'@brand\"") && trap.contains("\"'+M\""),
        "{trap}"
    );
    let shirt = lines.iter().find(|line| line.contains("SH-M")).unwrap();
    assert!(shirt.ends_with(",1000.00"), "{shirt}");

    // What it lacks is on the compliance list.
    let checks = shop.report("/v1/reports/compliance").await;
    let state = |code: &str| {
        let all = checks.as_array().unwrap();
        all.iter().find(|one| one["code"] == code).unwrap()["state"].clone()
    };
    assert_eq!(state("hsn"), "missing");
    assert_eq!(state("grievance"), "ok");
    assert_eq!(state("payments"), "attention");
    assert_eq!(state("ledger"), "ok");
}

/// More rows than one part holds.
#[tokio::test]
async fn a_long_list_is_complete_and_has_no_line_twice() {
    let shop = Shop::new(5).await;
    let mut tx = shop.tx().await;
    for n in 0..1_203 {
        let email = Email::parse(&format!("p{n}@example.test")).unwrap();
        customer::find_or_create(&mut tx, &shop.vault, &email, "Asha")
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    let mut lines = shop.csv("customers").await;
    assert_eq!(lines.len(), 1_203);
    lines.sort();
    lines.dedup();
    assert_eq!(lines.len(), 1_203);
}

/// T1.
#[tokio::test]
async fn another_shop_has_its_own_numbers() {
    let shop = Shop::new(5).await;
    let b = shop.neighbour().await;
    shop.customer_cookie("asha@example.test").await;
    shop.paid().await;
    assert_eq!(b.report("/v1/reports/today").await["sales_today"], inr(0));
    for by in ["day", "product", "category"] {
        let found = b.report(&format!("/v1/reports/sales?by={by}")).await;
        assert_eq!(found["total"], inr(0));
    }
    for name in ["orders", "customers", "gst"] {
        assert!(b.csv(name).await.is_empty(), "{name}");
        assert!(!shop.csv(name).await.is_empty(), "{name}");
    }
}

#[tokio::test]
async fn ranges_are_limited() {
    let shop = Shop::new(5).await;
    for bad in [
        "/v1/reports/sales?from=2020-01-01&to=2026-01-01",
        "/v1/reports/sales?from=2026-02-01&to=2026-01-01",
        "/v1/reports/sales?from=yesterday",
        "/v1/reports/sales?by=buyer",
        "/v1/reports/gst",
        "/v1/reports/gst?month=2026-13",
        "/v1/exports/orders.csv?from=2020-01-01&to=2026-01-01",
        "/v1/exports/gst.csv?from=2020-01-01&to=2026-01-01",
    ] {
        shop.staff("GET", bad, &Value::Null)
            .await
            .is(422, "invalid_query");
    }
}
