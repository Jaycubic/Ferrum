// SPDX-License-Identifier: AGPL-3.0-only
//! What the tests of shop pages and extensions share.
#![allow(dead_code)]

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_http::{AppState, Settings, router};
use lynerrum_kernel::TenantId;
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

pub const HOST: &str = "a.example.test";
pub const OTHER_HOST: &str = "b.example.test";

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub text: String,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }

    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", |v| v.to_str().unwrap())
    }

    pub fn is(&self, status: u16, code: &str) {
        assert_eq!(self.status, status, "{}", self.text);
        assert_eq!(self.header("content-type"), "application/problem+json");
        assert_eq!(self.json()["code"], code, "{}", self.text);
    }
}

pub struct Shops {
    pub t: TestDb,
    pub app: Router,
    pub a: TenantId,
    /// Keys of two shops that may do everything in this part.
    pub key: String,
    pub other: String,
}

const ALL: &[&str] = &[
    "settings:read",
    "settings:write",
    "customers:write",
    "extensions:manage",
];

pub async fn shops(settings: Settings) -> Shops {
    let t = test_support::fresh().await;
    let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
    let app = router(AppState::new(t.db.clone(), vault, settings));
    let mut made = Vec::new();
    for (slug, host) in [("a", HOST), ("b", OTHER_HOST)] {
        let tenant = t.owner.create_tenant(slug).await.unwrap();
        t.owner.add_domain(tenant, host).await.unwrap();
        made.push((tenant, t.owner.create_key(tenant, ALL).await.unwrap()));
    }
    let (_, other) = made.pop().unwrap();
    let (a, key) = made.pop().unwrap();
    Shops {
        t,
        app,
        a,
        key,
        other,
    }
}

impl Shops {
    pub async fn send(&self, request: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 1 << 22).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            text: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    pub async fn call(&self, key: &str, method: &str, path: &str, body: impl Into<Body>) -> Reply {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {key}"))
            .header("idempotency-key", Uuid::now_v7().to_string())
            .body(body.into())
            .unwrap();
        self.send(request).await
    }

    pub async fn visit(&self, host: &str, path: &str) -> Reply {
        self.visit_with(host, path, &[]).await
    }

    pub async fn visit_with(&self, host: &str, path: &str, headers: &[(&str, &str)]) -> Reply {
        let mut request = Request::get(path).header("host", host);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.send(request.body(Body::empty()).unwrap()).await
    }

    /// Checks that each route refuses strangers and keys without permission.
    pub async fn guarded(&self, routes: &[(&str, &str)]) {
        let weak = self.t.owner.create_key(self.a, &["stock:read"]).await;
        let weak = weak.unwrap();
        for (method, path) in routes {
            let request = Request::builder()
                .method(*method)
                .uri(*path)
                .body(Body::empty());
            let stranger = self.send(request.unwrap()).await;
            stranger.is(401, "unauthorized");
            self.call(&weak, method, path, "{}")
                .await
                .is(403, "forbidden");
        }
    }
}

pub fn settings(name: &str) -> Value {
    json!({
        "name": name, "tagline": "Cotton from Jaipur", "logo_id": null, "currency": "INR",
        "locale": "en-IN",
        "theme": { "accent": "#FF0", "font": "anek", "radius": 8, "mode": "dark",
                   "density": "comfortable" },
        "legal": {
            "business_name": "Example Traders", "address": "1 Example Road, Mumbai 400001",
            "gstin": null, "support_email": "help@example.test",
            "support_phone": "+91 98765 43210", "grievance_officer": "Grievance Desk",
        },
        "payment_methods": ["test", "cod"],
        "home": [{ "type": "hero", "title": "Shirts", "text": "Made by hand", "media_id": null,
                   "link": "/c/shirts", "link_label": "See shirts" }],
    })
}
