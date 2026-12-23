// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod reach_support;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use lynerrum_http::{Settings, WebFiles};
use reach_support::{HOST, OTHER_HOST, Reply, Shops, settings, shops};
use serde_json::{Value, json};
use uuid::Uuid;

const SITE: &str = "https://www.host.test";

/// A small build of the web interface.
fn build() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lynerrum-web-{}", Uuid::now_v7()));
    fs::create_dir_all(dir.join("assets")).unwrap();
    for name in ["index", "desk", "trade-desk", "operator"] {
        let html = format!(
            "<!doctype html>\n<html lang=\"en-IN\" data-app=\"{name}\">\n<head>\n\
             <!--lynerrum:head--><title>x</title><!--/lynerrum:head-->\n</head>\n<body>\
             <div id=\"root\"></div><!--lynerrum:data-->\n\
             <script type=\"module\" src=\"/assets/{name}-1a2b.js\"></script></body></html>"
        );
        fs::write(dir.join(format!("{name}.html")), html).unwrap();
    }
    fs::write(dir.join("assets/index-1a2b.js"), "plain").unwrap();
    fs::write(dir.join("assets/index-1a2b.js.br"), "brotli").unwrap();
    fs::write(dir.join("assets/index-1a2b.js.gz"), "gzip").unwrap();
    fs::write(dir.join("lynerrum.svg"), "<svg/>").unwrap();
    fs::create_dir_all(dir.join("elements")).unwrap();
    fs::write(dir.join("elements/lynerrum-elements.js"), "elements").unwrap();
    fs::write(dir.join("elements/notes.txt"), "notes").unwrap();
    fs::write(dir.join(".secret"), "secret").unwrap();
    dir
}

async fn with_web() -> Shops {
    let dir = build();
    let web = WebFiles::load(&dir).unwrap();
    // Nothing is read from the directory again.
    fs::remove_dir_all(dir).unwrap();
    shops(Settings {
        web: Some(Arc::new(web)),
        ..Settings::default()
    })
    .await
}

async fn put(shops: &Shops, path: &str, body: &Value) -> Reply {
    let reply = shops.call(&shops.key, "PUT", path, body.to_string()).await;
    assert_eq!(reply.status, 200, "{}", reply.text);
    reply
}

fn rules() -> Value {
    json!({ "origin_state": "27", "zones": [{
        "prefixes": ["40"], "min_days": 1, "max_days": 3,
        "cost": { "amount": 4_000, "currency": "INR" },
        "free_above": { "amount": 50_000, "currency": "INR" }, "cash_on_delivery": true,
    }] })
}

#[tokio::test]
async fn settings_routes_refuse_strangers_and_weak_keys() {
    let shops = shops(Settings::default()).await;
    shops
        .guarded(&[
            ("GET", "/v1/settings/shop"),
            ("PUT", "/v1/settings/shop"),
            ("GET", "/v1/settings/delivery"),
            ("PUT", "/v1/settings/delivery"),
            ("GET", "/v1/settings/public-address"),
            ("PUT", "/v1/settings/public-address"),
            ("GET", "/v1/settings/embedding"),
            ("PUT", "/v1/settings/embedding"),
            ("POST", "/v1/embed-tokens"),
            ("POST", "/v1/host-sessions"),
        ])
        .await;
}

#[tokio::test]
async fn each_shop_shows_its_own_settings() {
    let shops = shops(Settings::default()).await;
    let saved = put(&shops, "/v1/settings/shop", &settings("Shop A")).await;
    assert_eq!(saved.json()["theme"]["accent"], "#ffff00");
    put(&shops, "/v1/settings/delivery", &rules()).await;
    put(
        &shops,
        "/v1/settings/embedding",
        &json!({ "origins": [SITE] }),
    )
    .await;

    let info = shops.visit(HOST, "/shop/info").await.json();
    assert_eq!(info["name"], "Shop A");
    assert_eq!(info["home"][0]["media"], Value::Null);
    assert_eq!(info["categories"], json!([]));
    // Yellow cannot be read on white, so the light accent is darker.
    assert_ne!(info["theme_css"]["light"]["--ly-accent"], "#ffff00");
    assert_eq!(info["theme_css"]["dark"]["--ly-accent"], "#ffff00");

    let other = shops.visit(OTHER_HOST, "/shop/info").await.json();
    assert_eq!(other["name"], "Shop");
    let get = async |path: &str| shops.call(&shops.other, "GET", path, "").await;
    assert_eq!(get("/v1/settings/shop").await.json()["name"], "Shop");
    get("/v1/settings/delivery").await.is(404, "not_found");
    let origins = get("/v1/settings/embedding").await.json();
    assert_eq!(origins, json!({ "origins": [] }));
    shops
        .visit("c.example.test", "/shop/info")
        .await
        .is(404, "not_found");
}

#[tokio::test]
async fn bad_settings_are_refused() {
    let shops = shops(Settings::default()).await;
    let send = async |body: Value| {
        let body = body.to_string();
        shops
            .call(&shops.key, "PUT", "/v1/settings/shop", body)
            .await
    };
    let mut css = settings("A");
    css["theme"]["css"] = json!("body{display:none}");
    send(css).await.is(422, "invalid_body");
    let mut accent = settings("A");
    accent["theme"]["accent"] = json!("red;}</style><script>alert(1)</script>");
    send(accent).await.is(422, "invalid_body");
    let mut claim = settings("A");
    claim["home"][0]["text"] = json!("Hurry, only 3 left");
    send(claim).await.is(422, "claim_without_evidence");
    let mut link = settings("A");
    link["home"][0]["link"] = json!("javascript:alert(1)");
    send(link).await.is(422, "invalid_body");
    let unset = shops.visit(HOST, "/shop/info").await.json();
    assert_eq!(unset["name"], "Shop");
}

#[tokio::test]
async fn a_delivery_promise_names_its_source() {
    let shops = shops(Settings::default()).await;
    put(&shops, "/v1/settings/shop", &settings("A")).await;
    put(&shops, "/v1/settings/delivery", &rules()).await;
    let promise = shops
        .visit(HOST, "/shop/delivery?pincode=400001")
        .await
        .json();
    assert_eq!(
        promise["cost"],
        json!({ "amount": 4_000, "currency": "INR" })
    );
    assert_eq!(promise["cash_on_delivery"], true);
    assert_eq!(
        promise["earliest"].as_str().unwrap().len(),
        "2026-12-22".len()
    );
    assert!(
        promise["source"]
            .as_str()
            .unwrap()
            .contains("pincodes starting 40")
    );

    let visit = async |host, query| shops.visit(host, &format!("/shop/delivery{query}")).await;
    visit(HOST, "?pincode=560001").await.is(404, "not_found");
    visit(OTHER_HOST, "?pincode=400001")
        .await
        .is(404, "not_found");
    visit(HOST, "").await.is(422, "invalid_body");
    visit(HOST, "?pincode=4000").await.is(422, "invalid_body");
    visit(HOST, "?pincode=400001&x=1")
        .await
        .is(422, "invalid_query");
    visit(HOST, "?pincode=400001&pincode=1")
        .await
        .is(422, "invalid_query");
}

async fn token(shops: &Shops, key: &str, origin: &str, scopes: &[&str]) -> Reply {
    let body = json!({ "origin": origin, "scopes": scopes }).to_string();
    shops.call(key, "POST", "/v1/embed-tokens", body).await
}

#[tokio::test]
async fn an_embed_token_works_for_its_origin_shop_and_scope_only() {
    let shops = shops(Settings::default()).await;
    token(&shops, &shops.key, SITE, &["catalog"])
        .await
        .is(422, "origin_not_listed");
    let list = json!({ "origins": [SITE, "https://second.test"] });
    put(&shops, "/v1/settings/embedding", &list).await;
    token(&shops, &shops.key, SITE, &[])
        .await
        .is(422, "invalid_body");
    token(&shops, &shops.key, SITE, &["orders"])
        .await
        .is(422, "invalid_body");
    let made = token(&shops, &shops.key, SITE, &["catalog"]).await;
    assert_eq!(made.status, 201);
    let made = made.json()["token"].as_str().unwrap().to_owned();

    let ask = async |host, path, origin, token| {
        let headers = [("origin", origin), ("x-lynerrum-embed", token)];
        shops.visit_with(host, path, &headers).await
    };
    let good = ask(HOST, "/shop/info", SITE, &made).await;
    assert_eq!(good.status, 200);
    assert_eq!(good.header("access-control-allow-origin"), SITE);
    assert_eq!(good.header("vary"), "origin");

    for (host, origin, token) in [
        (HOST, "https://second.test", made.as_str()),
        (HOST, "https://evil.test", &made),
        (HOST, "null", &made),
        (OTHER_HOST, SITE, &made),
        (HOST, SITE, "nonsense"),
        (HOST, SITE, ""),
    ] {
        let reply = ask(host, "/shop/info", origin, token).await;
        reply.is(401, "embed_token");
        assert_eq!(reply.header("access-control-allow-origin"), "", "{origin}");
    }
    let without_origin = shops
        .visit_with(HOST, "/shop/info", &[("x-lynerrum-embed", &made)])
        .await;
    without_origin.is(401, "embed_token");
    ask(HOST, "/shop/cart", SITE, &made)
        .await
        .is(403, "forbidden");

    // Taken off the list, the token ends at once.
    let list = json!({ "origins": ["https://second.test"] });
    put(&shops, "/v1/settings/embedding", &list).await;
    ask(HOST, "/shop/info", SITE, &made)
        .await
        .is(401, "embed_token");
}

#[tokio::test]
async fn other_sites_can_ask_only_for_embeddable_routes() {
    let shops = shops(Settings::default()).await;
    put(
        &shops,
        "/v1/settings/embedding",
        &json!({ "origins": [SITE] }),
    )
    .await;
    let ask = async |path: &str, origin: &str| {
        let request = Request::options(path)
            .header("host", HOST)
            .header("origin", origin)
            .header("access-control-request-method", "GET")
            .header("access-control-request-headers", "x-lynerrum-embed");
        shops.send(request.body(Body::empty()).unwrap()).await
    };
    let yes = ask("/shop/products", SITE).await;
    assert_eq!(yes.status, 204);
    assert_eq!(yes.header("access-control-allow-origin"), SITE);
    assert_eq!(yes.header("access-control-allow-methods"), "GET");
    let cart = ask("/shop/cart/coupon", SITE).await;
    assert_eq!(cart.header("access-control-allow-methods"), "GET, PUT");
    for (path, origin) in [
        ("/shop/products", "https://evil.test"),
        ("/shop/me", SITE),
        ("/shop/checkout", SITE),
        ("/shop/orders/1", SITE),
        ("/v1/settings/shop", SITE),
    ] {
        let no = ask(path, origin).await;
        assert!(no.status.is_client_error(), "{path} {origin}");
        assert_eq!(no.header("access-control-allow-origin"), "", "{path}");
    }
    // Without a token there is an answer, but no other site may read it.
    let plain = shops
        .visit_with(HOST, "/shop/info", &[("origin", SITE)])
        .await;
    assert_eq!(plain.status, 200);
    assert_eq!(plain.header("access-control-allow-origin"), "");
}

#[tokio::test]
async fn a_host_session_token_hides_the_person() {
    let shops = shops(Settings::default()).await;
    let ask = async |body: Value| {
        let body = body.to_string();
        shops
            .call(&shops.key, "POST", "/v1/host-sessions", body)
            .await
    };
    let user = json!({ "subject": "u-1", "email": "asha@example.test", "name": "Asha" });
    let made = ask(user).await;
    assert_eq!(made.status, 201, "{}", made.text);
    assert!(!made.text.contains("asha"));
    assert!(made.json()["token"].as_str().unwrap().len() > 50);
    ask(json!({ "subject": "", "email": "a@example.test", "name": "A" }))
        .await
        .is(422, "invalid_body");
    ask(json!({ "subject": "u", "email": "nobody", "name": "A" }))
        .await
        .is(422, "invalid_body");
}

#[tokio::test]
async fn without_a_web_directory_only_the_api_answers() {
    let shops = shops(Settings::default()).await;
    shops.visit(HOST, "/").await.is(404, "not_found");
    shops.visit(HOST, "/desk").await.is(404, "not_found");
}

#[tokio::test]
async fn hashed_files_are_kept_for_ever_and_sent_packed() {
    let shops = with_web().await;
    let path = "/assets/index-1a2b.js";
    let ask = async |headers: &[(&str, &str)]| shops.visit_with(HOST, path, headers).await;
    let plain = ask(&[]).await;
    assert_eq!(plain.text, "plain");
    assert_eq!(
        plain.header("content-type"),
        "text/javascript; charset=utf-8"
    );
    assert_eq!(
        plain.header("cache-control"),
        "public, max-age=31536000, immutable"
    );
    assert_eq!(plain.header("vary"), "accept-encoding");
    let brotli = ask(&[("accept-encoding", "gzip, br")]).await;
    assert_eq!(
        (brotli.text.as_str(), brotli.header("content-encoding")),
        ("brotli", "br")
    );
    let gzip = ask(&[("accept-encoding", "gzip")]).await;
    assert_eq!(
        (gzip.text.as_str(), gzip.header("content-encoding")),
        ("gzip", "gzip")
    );
    let again = ask(&[("if-none-match", plain.header("etag"))]).await;
    assert_eq!((again.status.as_u16(), again.text.as_str()), (304, ""));
    let icon = shops.visit(HOST, "/lynerrum.svg").await;
    assert_eq!(icon.header("cache-control"), "public, max-age=3600");
}

/// Another site may load the elements, and nothing else that is served.
#[tokio::test]
async fn only_the_elements_are_open_to_other_sites() {
    const ALLOW: &str = "access-control-allow-origin";
    const POLICY: &str = "cross-origin-resource-policy";
    let shops = with_web().await;
    let path = "/elements/lynerrum-elements.js";
    let from = [("origin", SITE), ("sec-fetch-site", "cross-site")];
    let script = shops.visit_with(HOST, path, &from).await;
    assert_eq!(
        (script.status.as_u16(), script.text.as_str()),
        (200, "elements")
    );
    assert_eq!(
        script.header("content-type"),
        "text/javascript; charset=utf-8"
    );
    assert_eq!(script.header("cache-control"), "public, max-age=3600");
    let known = [from[0], from[1], ("if-none-match", script.header("etag"))];
    let again = shops.visit_with(HOST, path, &known).await;
    assert_eq!(again.status, 304);
    for reply in [&script, &again] {
        assert_eq!(reply.header(ALLOW), "*");
        assert_eq!(reply.header(POLICY), "cross-origin");
        assert_eq!(reply.header("access-control-allow-credentials"), "");
    }
    for path in [
        "/",
        "/desk",
        "/shop/info",
        "/v1/settings/shop",
        "/lynerrum.svg",
        "/assets/index-1a2b.js",
        "/elements/notes.txt",
        "/elements/missing.js",
    ] {
        let reply = shops.visit_with(HOST, path, &from).await;
        assert_eq!(reply.header(ALLOW), "", "{path}");
        assert_eq!(reply.header(POLICY), "same-origin", "{path}");
    }
}

#[tokio::test]
async fn no_path_leaves_the_web_directory() {
    let shops = with_web().await;
    for path in [
        "/assets/../../../etc/passwd",
        "/assets/%2e%2e/%2e%2e/etc/passwd",
        "/assets/..%2f..%2fetc%2fpasswd",
        "/..%5c..%5cwindows%5cwin.ini",
        "/assets/missing.js",
        "/assets/",
        "/.secret",
        "/index.html",
        "/assets/index-1a2b.js.br",
        "//etc/passwd.txt",
    ] {
        let reply = shops.visit(HOST, path).await;
        reply.is(404, "not_found");
    }
}

#[tokio::test]
async fn store_pages_carry_title_data_and_a_strict_policy() {
    let shops = with_web().await;
    let evil = "</script><script>alert(1)</script>\"'<!--";
    put(&shops, "/v1/settings/shop", &settings(evil)).await;
    let home = shops.visit(HOST, "/").await;
    assert_eq!(home.status, 200);
    assert_eq!(home.header("content-type"), "text/html; charset=utf-8");
    assert_eq!(home.header("cache-control"), "no-cache");
    assert!(!home.text.contains("<script>alert"), "{}", home.text);
    assert!(
        home.text
            .contains("<title>&lt;/script&gt;&lt;script&gt;alert(1)")
    );
    assert!(
        home.text
            .contains("<link rel=\"canonical\" href=\"https://a.example.test/\">")
    );
    assert!(home.text.contains("data-mode=\"dark\""));
    let open = "<script type=\"application/json\" id=\"lynerrum-data\">";
    let (_, data) = home.text.split_once(open).unwrap();
    let data: Value = serde_json::from_str(data.split_once("</script>").unwrap().0).unwrap();
    assert_eq!(data["/shop/info"]["name"], evil);

    let policy = home.header("content-security-policy");
    assert!(policy.contains("script-src 'self';"), "{policy}");
    assert!(policy.contains("frame-ancestors 'none'"));
    assert!(!policy.contains("razorpay") && !policy.contains("unsafe"));
    let again = [("if-none-match", home.header("etag"))];
    assert_eq!(shops.visit_with(HOST, "/", &again).await.status, 304);

    let checkout = shops.visit(HOST, "/checkout").await;
    let policy = checkout.header("content-security-policy");
    assert!(policy.contains("script-src 'self' https://checkout.razorpay.com;"));
    assert!(checkout.text.contains("noindex"));
}

#[tokio::test]
async fn unknown_products_give_the_page_with_404() {
    let shops = with_web().await;
    for path in ["/p/none", "/p/%3Cscript%3E", "/c/none"] {
        let reply = shops.visit(HOST, path).await;
        assert_eq!(reply.status, 404, "{path}");
        assert_eq!(reply.header("content-type"), "text/html; charset=utf-8");
        assert!(reply.text.contains("<div id=\"root\">"), "{path}");
    }
    assert_eq!(shops.visit(HOST, "/account/orders").await.status, 200);
    shops
        .visit("c.example.test", "/")
        .await
        .is(404, "not_found");
    for path in ["/v1/nothing", "/shop/nothing", "/trade/nothing", "/hooks"] {
        shops.visit(HOST, path).await.is(404, "not_found");
    }
}

#[tokio::test]
async fn staff_pages_come_from_their_own_entry() {
    let shops = with_web().await;
    for (path, app) in [
        ("/desk", "desk"),
        ("/desk/orders/1", "desk"),
        ("/trade-desk", "trade-desk"),
        ("/deskx", "index"),
    ] {
        let reply = shops.visit(HOST, path).await;
        assert_eq!(reply.status, 200, "{path}");
        assert!(
            reply.text.contains(&format!("data-app=\"{app}\"")),
            "{path}"
        );
        let policy = reply.header("content-security-policy");
        assert!(policy.contains("frame-ancestors 'none'"), "{path}");
        assert_eq!(policy.contains("razorpay"), app == "trade-desk", "{path}");
    }
    // The operator's page is only at the hosts of the console.
    shops
        .visit(HOST, "/operator/tenants")
        .await
        .is(404, "not_found");
}

#[tokio::test]
async fn panels_are_framed_only_by_listed_sites() {
    let shops = with_web().await;
    let policy = async |host| {
        let reply = shops.visit(host, "/panel/desk").await;
        assert_eq!(reply.status, 200);
        assert!(reply.text.contains("data-app=\"desk\""));
        reply.header("content-security-policy").to_owned()
    };
    assert!(policy(HOST).await.ends_with("frame-ancestors 'none'"));
    put(
        &shops,
        "/v1/settings/embedding",
        &json!({ "origins": [SITE] }),
    )
    .await;
    assert!(
        policy(HOST)
            .await
            .ends_with(&format!("frame-ancestors {SITE}"))
    );
    assert!(policy(OTHER_HOST).await.ends_with("frame-ancestors 'none'"));
    let page = shops.visit(HOST, "/panel/trade").await;
    assert!(
        page.text
            .contains(&format!("\"panel\":{{\"origins\":[\"{SITE}\"]}}"))
    );
    shops.visit(HOST, "/panel/other").await.is(404, "not_found");
}

#[tokio::test]
async fn robots_and_sitemap_name_the_shops_own_address() {
    let shops = shops(Settings::default()).await;
    let robots = shops.visit(OTHER_HOST, "/robots.txt").await;
    assert!(
        robots
            .text
            .contains("Sitemap: https://b.example.test/sitemap.xml")
    );
    assert!(robots.text.contains("Disallow: /checkout"));
    let sitemap = shops.visit(HOST, "/sitemap.xml").await;
    assert_eq!(sitemap.header("content-type"), "application/xml");
    assert!(sitemap.text.contains("<loc>https://a.example.test/</loc>"));
    shops
        .visit("c.example.test", "/sitemap.xml")
        .await
        .is(404, "not_found");
}

#[test]
fn an_unfinished_build_is_refused() {
    let dir = build();
    fs::remove_file(dir.join("desk.html")).unwrap();
    let error = WebFiles::load(&dir).unwrap_err().to_string();
    assert!(error.contains("desk.html is missing"), "{error}");
    fs::remove_dir_all(dir).unwrap();
}
