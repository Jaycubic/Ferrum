// SPDX-License-Identifier: AGPL-3.0-only

use axum::Json;
use utoipa::openapi::security::{ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

use crate::{
    catalog, console, cookie, extensions, health, identity, journal, orders, payments, pricing,
    reports, reviews, stock, storefront, supply, trade,
};

#[derive(OpenApi)]
#[openapi(
    info(title = "Lynerrum", description = "A commerce engine whose promises can be checked."),
    paths(
        health::live,
        health::ready
    ),
    modifiers(&Key)
)]
struct Document;

struct Key;

impl Modify for Key {
    fn modify(&self, document: &mut utoipa::openapi::OpenApi) {
        let bearer = HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build();
        document
            .components
            .get_or_insert_default()
            .add_security_scheme("key", SecurityScheme::Http(bearer));
        for (scheme, cookie) in [
            ("staff", cookie::STAFF.secure),
            ("customer", cookie::CUSTOMER.secure),
            ("operator", cookie::OPERATOR.secure),
        ] {
            let cookie = SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new(cookie)));
            if let Some(components) = document.components.as_mut() {
                components.add_security_scheme(scheme, cookie);
            }
        }
    }
}

pub async fn document() -> Json<utoipa::openapi::OpenApi> {
    let mut document = Document::openapi();
    for part in [
        catalog::Api::openapi(),
        console::Api::openapi(),
        extensions::Api::openapi(),
        identity::Api::openapi(),
        journal::Api::openapi(),
        orders::Api::openapi(),
        payments::Api::openapi(),
        pricing::Api::openapi(),
        reports::Api::openapi(),
        reviews::Api::openapi(),
        stock::Api::openapi(),
        storefront::Api::openapi(),
        supply::Api::openapi(),
        trade::Api::openapi(),
    ] {
        document.merge(part);
    }
    Json(document)
}
