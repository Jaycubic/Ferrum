// SPDX-License-Identifier: AGPL-3.0-only

use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use ferrum_db::{Caller, Db, TenantScope};

use crate::problem::Problem;

pub const STOCK_READ: &str = "stock:read";
pub const STOCK_WRITE: &str = "stock:write";
/// Every permission a key can have.
pub const PERMISSIONS: [&str; 2] = [STOCK_READ, STOCK_WRITE];

/// The caller, from a verified key. Name it before the body in a handler, so
/// strangers are refused before their body is read.
pub struct Auth(Caller);

impl Auth {
    pub fn require(&self, permission: &str) -> Result<&TenantScope, Problem> {
        if self.0.permissions.iter().any(|p| p == permission) {
            Ok(&self.0.scope)
        } else {
            Err(Problem::forbidden(permission))
        }
    }
}

impl FromRequestParts<Db> for Auth {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, db: &Db) -> Result<Self, Problem> {
        let header = parts.headers.get(AUTHORIZATION);
        let key = header
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, key)| key.trim())
            .ok_or_else(Problem::unauthorized)?;
        let caller = db.resolve_key(key).await?;
        caller.map(Self).ok_or_else(Problem::unauthorized)
    }
}
