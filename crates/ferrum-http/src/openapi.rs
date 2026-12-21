// SPDX-License-Identifier: AGPL-3.0-only

use axum::Json;
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

use crate::{health, stock};

#[derive(OpenApi)]
#[openapi(
    info(title = "Ferrum", description = "Stock that cannot be oversold."),
    paths(
        health::live,
        health::ready,
        stock::receive,
        stock::hold,
        stock::release,
        stock::level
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
    }
}

pub async fn document() -> Json<utoipa::openapi::OpenApi> {
    Json(Document::openapi())
}
