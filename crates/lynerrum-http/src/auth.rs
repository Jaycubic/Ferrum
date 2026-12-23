// SPDX-License-Identifier: AGPL-3.0-only
// Some permissions wait for the module that uses them.
#![allow(dead_code)]

use axum::extract::FromRequestParts;
use axum::http::HeaderValue;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use lynerrum_db::TenantScope;
use lynerrum_identity::{StaffId, staff};
use uuid::Uuid;

use crate::cookie;
use crate::limit;
use crate::problem::Problem;
use crate::shop;
use crate::state::AppState;

pub const STOCK_READ: &str = "stock:read";
pub const STOCK_WRITE: &str = "stock:write";
pub const CATALOG_READ: &str = "catalog:read";
pub const CATALOG_WRITE: &str = "catalog:write";
pub const PRICES_READ: &str = "prices:read";
pub const PRICES_WRITE: &str = "prices:write";
pub const ORDERS_READ: &str = "orders:read";
pub const ORDERS_WRITE: &str = "orders:write";
pub const ORDERS_REFUND: &str = "orders:refund";
pub const CUSTOMERS_READ: &str = "customers:read";
pub const CUSTOMERS_WRITE: &str = "customers:write";
pub const REPORTS_READ: &str = "reports:read";
pub const REPORTS_EXPORT: &str = "reports:export";
pub const STAFF_MANAGE: &str = "staff:manage";
pub const SETTINGS_READ: &str = "settings:read";
pub const SETTINGS_WRITE: &str = "settings:write";
pub const TRADE_READ: &str = "trade:read";
pub const TRADE_WRITE: &str = "trade:write";
pub const WEBHOOKS_MANAGE: &str = "webhooks:manage";
pub const EXTENSIONS_MANAGE: &str = "extensions:manage";
/// Every permission a key or a member of staff can have.
pub const PERMISSIONS: [&str; 20] = [
    STOCK_READ,
    STOCK_WRITE,
    CATALOG_READ,
    CATALOG_WRITE,
    PRICES_READ,
    PRICES_WRITE,
    ORDERS_READ,
    ORDERS_WRITE,
    ORDERS_REFUND,
    CUSTOMERS_READ,
    CUSTOMERS_WRITE,
    REPORTS_READ,
    REPORTS_EXPORT,
    STAFF_MANAGE,
    SETTINGS_READ,
    SETTINGS_WRITE,
    TRADE_READ,
    TRADE_WRITE,
    WEBHOOKS_MANAGE,
    EXTENSIONS_MANAGE,
];

/// The caller: a program with a key, or a member of staff who is signed in. Name it
/// before the body in a handler, so strangers are refused before their body is read.
pub struct Auth {
    scope: TenantScope,
    permissions: Vec<String>,
    who: Who,
}

enum Who {
    Key(Uuid),
    Staff { id: StaffId, fresh: bool },
}

impl Auth {
    pub fn require(&self, permission: &str) -> Result<&TenantScope, Problem> {
        if self.permissions.iter().any(|p| p == permission) {
            Ok(&self.scope)
        } else {
            Err(Problem::forbidden(permission))
        }
    }

    /// The same for what a stolen session must not do, such as refunds, exports,
    /// making keys and new code: staff must have shown their password in the last ten minutes. A
    /// key has no password, so its permission is enough.
    pub fn require_fresh(&self, permission: &str) -> Result<&TenantScope, Problem> {
        let scope = self.require(permission)?;
        match self.who {
            Who::Staff { fresh: false, .. } => Err(Problem::fresh_required()),
            _ => Ok(scope),
        }
    }

    /// For what only another server may ask, such as signing in its users. Staff are
    /// refused whatever they may do, or one of them could act as any customer.
    pub fn require_key(&self, permission: &str) -> Result<&TenantScope, Problem> {
        match self.who {
            Who::Key(_) => self.require(permission),
            Who::Staff { .. } => Err(Problem::not_allowed(
                "key_required",
                "Only an API key may do this, not a signed-in person.",
            )),
        }
    }

    /// Names the caller in the journal and in the events of an order, without
    /// personal data.
    pub fn actor(&self) -> String {
        match &self.who {
            Who::Key(id) => format!("key:{id}"),
            Who::Staff { id, .. } => format!("staff:{}", id.0),
        }
    }

    /// Everything the caller may do.
    pub fn permissions(&self) -> &[String] {
        &self.permissions
    }

    /// `None` for a program.
    pub fn staff(&self) -> Option<StaffId> {
        match self.who {
            Who::Key(_) => None,
            Who::Staff { id, .. } => Some(id),
        }
    }

    pub fn into_scope(self) -> TenantScope {
        self.scope
    }

    /// The caller's shop, for what everybody who is signed in may do.
    pub fn scope(&self) -> &TenantScope {
        &self.scope
    }
}

impl FromRequestParts<AppState> for Auth {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let auth = match parts.headers.get(AUTHORIZATION) {
            // Whoever sends a key means the key, whatever cookies come along.
            Some(header) => by_key(header, parts, state).await?,
            None => by_session(parts, state).await?,
        };
        state.limits.check(limit::TENANT, auth.scope.tenant())?;
        state.limits.check(limit::CALLER, auth.actor())?;
        Ok(auth)
    }
}

async fn by_key(header: &HeaderValue, parts: &Parts, state: &AppState) -> Result<Auth, Problem> {
    let key = header
        .to_str()
        .ok()
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, key)| key.trim())
        .ok_or_else(Problem::unauthorized)?;
    let host = shop::host(&parts.headers).unwrap_or_default();
    let caller = state.db.resolve_key_at(key, &host).await?;
    let caller = caller.ok_or_else(Problem::unauthorized)?;
    state.meter.request(&state.db, &caller.scope).await?;
    Ok(Auth {
        scope: caller.scope,
        permissions: caller.permissions,
        who: Who::Key(caller.key),
    })
}

/// The address decides which shop's sessions are searched, so a session of one shop
/// is unknown at another's.
async fn by_session(parts: &Parts, state: &AppState) -> Result<Auth, Problem> {
    let token = cookie::STAFF
        .token(parts, state)
        .ok_or_else(Problem::unauthorized)?;
    let host = shop::host(&parts.headers).unwrap_or_default();
    // Staff of a closing shop may still come in, to take its data.
    let scope = state.db.resolve_staff_domain(&host).await?;
    let scope = scope.ok_or_else(Problem::unauthorized)?;
    let mut tx = state.db.tenant_tx(&scope, "staff.session").await?;
    let session = staff::session(&mut tx, &state.vault, &token).await?;
    tx.commit().await?;
    let session = session.ok_or_else(Problem::unauthorized)?;
    Ok(Auth {
        scope,
        permissions: session.permissions,
        who: Who::Staff {
            id: session.staff,
            fresh: session.fresh,
        },
    })
}
