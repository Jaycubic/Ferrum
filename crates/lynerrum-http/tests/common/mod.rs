// SPDX-License-Identifier: AGPL-3.0-only
//! A shop with an address and a key that may do everything, for the tests of routes.
// Each test file uses its own part of this.
#![allow(dead_code)]

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use lynerrum_db::TenantScope;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_http::{AppState, Settings, router};
use lynerrum_kernel::TenantId;
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

pub const ALL: [&str; 6] = [
    "catalog:read",
    "catalog:write",
    "prices:read",
    "prices:write",
    "stock:read",
    "stock:write",
];

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Reply {
    pub fn ok(self) -> Value {
        assert_eq!(self.status, StatusCode::OK, "{}", self.body);
        self.body
    }

    pub fn created(self) -> Value {
        assert_eq!(self.status, StatusCode::CREATED, "{}", self.body);
        self.body
    }

    /// Checks the error and that nothing internal shows.
    pub fn problem(&self, status: StatusCode, code: &str) {
        assert_eq!(self.status, status, "{}", self.body);
        assert_eq!(self.headers["content-type"], "application/problem+json");
        assert_eq!(self.body["code"], code, "{}", self.body);
        let text = self.body.to_string().to_lowercase();
        for word in ["sql", "postgres", "lynerrum_app", "relation"] {
            assert!(!text.contains(word), "{word} in {text}");
        }
    }
}

pub async fn send_bytes(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Bytes) {
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 16 << 20).await.unwrap();
    (parts.status, parts.headers, bytes)
}

pub async fn send(app: &Router, request: Request<Body>) -> Reply {
    let (status, headers, bytes) = send_bytes(app, request).await;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    Reply {
        status,
        headers,
        body,
    }
}

pub struct Shop {
    pub t: std::sync::Arc<TestDb>,
    pub app: Router,
    pub tenant: TenantId,
    key: String,
    host: String,
}

impl Shop {
    pub async fn new() -> Self {
        let t = test_support::fresh().await;
        let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
        let app = router(AppState::new(t.db.clone(), vault, Settings::default()));
        Self::open(t.into(), app, "a").await
    }

    /// Another tenant of the same server.
    pub async fn neighbour(&self, slug: &str) -> Self {
        Self::open(self.t.clone(), self.app.clone(), slug).await
    }

    async fn open(t: std::sync::Arc<TestDb>, app: Router, slug: &str) -> Self {
        let tenant = t.owner.create_tenant(slug).await.unwrap();
        let key = t.owner.create_key(tenant, &ALL).await.unwrap();
        let host = format!("{slug}.example.test");
        t.owner.add_domain(tenant, &host).await.unwrap();
        Self {
            t,
            app,
            tenant,
            key,
            host,
        }
    }

    /// The same shop with a key that may do only this.
    pub async fn with(&self, permissions: &[&str]) -> Self {
        Self {
            t: self.t.clone(),
            app: self.app.clone(),
            tenant: self.tenant,
            key: self
                .t
                .owner
                .create_key(self.tenant, permissions)
                .await
                .unwrap(),
            host: self.host.clone(),
        }
    }

    pub async fn scope(&self) -> TenantScope {
        self.t.db.resolve_domain(&self.host).await.unwrap().unwrap()
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        attempt: Option<&str>,
        body: Body,
    ) -> Request<Body> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", &self.host)
            .header("authorization", format!("Bearer {}", self.key));
        if let Some(attempt) = attempt {
            request = request.header("idempotency-key", attempt);
        }
        request.body(body).unwrap()
    }

    pub async fn get(&self, path: &str) -> Reply {
        send(&self.app, self.request("GET", path, None, Body::empty())).await
    }

    pub async fn send_with(&self, method: &str, path: &str, attempt: &str, body: &Value) -> Reply {
        let body = Body::from(body.to_string());
        send(&self.app, self.request(method, path, Some(attempt), body)).await
    }

    /// With a new `Idempotency-Key` each time.
    pub async fn send(&self, method: &str, path: &str, body: &Value) -> Reply {
        let attempt = Uuid::now_v7().to_string();
        self.send_with(method, path, &attempt, body).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Reply {
        self.send("POST", path, body).await
    }

    pub async fn upload(&self, file: Vec<u8>) -> Reply {
        let attempt = Uuid::now_v7().to_string();
        let path = "/v1/media?alt=A%20thing";
        send(
            &self.app,
            self.request("POST", path, Some(&attempt), file.into()),
        )
        .await
    }

    pub async fn import(&self, path: &str, attempt: Option<&str>, csv: &str) -> Reply {
        let body = Body::from(csv.to_owned());
        send(&self.app, self.request("POST", path, attempt, body)).await
    }

    /// As a shopper, without a key.
    pub async fn visit(&self, path: &str) -> Reply {
        let request = Request::get(path).header("host", &self.host);
        send(&self.app, request.body(Body::empty()).unwrap()).await
    }

    pub async fn visit_bytes(&self, path: &str) -> (StatusCode, HeaderMap, Bytes) {
        let request = Request::get(path).header("host", &self.host);
        send_bytes(&self.app, request.body(Body::empty()).unwrap()).await
    }

    pub async fn base_list(&self) -> String {
        let lists = self.get("/v1/price-lists").await.ok();
        assert_eq!(lists[0]["kind"], "base");
        lists[0]["id"].as_str().unwrap().to_owned()
    }

    /// Sets the price of one unit on the base list.
    pub async fn price(&self, variant: &Value, amount: i64) {
        let list = self.base_list().await;
        let path = format!(
            "/v1/price-lists/{list}/prices/{}",
            variant.as_str().unwrap()
        );
        let tier = json!({ "min_quantity": 1, "unit": { "amount": amount, "currency": "INR" } });
        self.send("PUT", &path, &json!({ "tiers": [tier] }))
            .await
            .ok();
    }
}

/// Without a key each of these gives 401; with every permission but its own, 403.
pub async fn check_permissions(routes: &[(&str, &str, &str)]) {
    let shop = Shop::new().await;
    for (method, path, permission) in routes {
        let path = path
            .replace("{id}", &Uuid::now_v7().to_string())
            .replace("{variant_id}", &Uuid::now_v7().to_string());
        let stranger = Request::builder().method(*method).uri(&path);
        let stranger = send(&shop.app, stranger.body(Body::empty()).unwrap()).await;
        stranger.problem(StatusCode::UNAUTHORIZED, "unauthorized");
        let others: Vec<&str> = ALL.into_iter().filter(|p| p != permission).collect();
        let reply = shop
            .with(&others)
            .await
            .send(method, &path, &json!({}))
            .await;
        reply.problem(StatusCode::FORBIDDEN, "forbidden");
    }
}

pub fn png(width: u32, height: u32) -> Vec<u8> {
    let mut file = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(width, height)
        .write_to(&mut file, image::ImageFormat::Png)
        .unwrap();
    file.into_inner()
}

/// A product to send, with a variant for each SKU in sizes S, M, L.
pub fn product(slug: &str, title: &str, skus: &[&str]) -> Value {
    let variants: Vec<Value> = skus
        .iter()
        .zip(["S", "M", "L"])
        .map(|(sku, size)| {
            json!({
                "sku": sku, "title": size, "options": { "Size": size }, "barcode": null,
                "weight_grams": 200, "pack_size": 1, "active": true,
            })
        })
        .collect();
    json!({
        "slug": slug, "title": title, "brand": "Loomcraft",
        "description": [{ "type": "paragraph", "text": "Soft and strong." }],
        "category_ids": [], "attributes": [["Material", "Cotton"]], "media_ids": [],
        "variants": variants, "state": "active", "hsn": "6109", "tax_class": "clothing",
        "country_of_origin": "India", "maker": null,
    })
}
