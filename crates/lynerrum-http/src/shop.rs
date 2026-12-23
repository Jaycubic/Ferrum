// SPDX-License-Identifier: AGPL-3.0-only
// Some parts wait for the module that uses them.
#![allow(dead_code)]

use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::header::HOST;
use axum::http::request::Parts;
use lynerrum_db::TenantScope;
use lynerrum_identity::{CustomerId, customer};

use crate::cookie;
use crate::limit;
use crate::problem::Problem;
use crate::state::AppState;

/// The shop whose address the visitor opened. It says which tenant this is, not
/// who the visitor is.
pub struct Shop {
    pub scope: TenantScope,
}

impl FromRequestParts<AppState> for Shop {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let host = host(&parts.headers).ok_or_else(Problem::not_found)?;
        // Staff can still sign in to a shop that is closing.
        let scope = if parts.uri.path().starts_with("/v1/") {
            state.db.resolve_staff_domain(&host).await?
        } else {
            state.db.resolve_domain(&host).await?
        };
        let scope = scope.ok_or_else(Problem::not_found)?;
        state.limits.check(limit::TENANT, scope.tenant())?;
        Ok(Self { scope })
    }
}

/// The host the visitor asked for, in the form the directory uses.
pub fn host(headers: &HeaderMap) -> Option<String> {
    headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .map(name)
}

/// The start of links to this shop: the address in use now if it is the shop's own,
/// and otherwise its oldest one. `None` if it has no address yet.
pub fn base_url(headers: &HeaderMap, hosts: &[String], secure: bool) -> Option<String> {
    let scheme = if secure { "https" } else { "http" };
    let here = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|here| hosts.contains(&name(here)));
    let host = here.or_else(|| hosts.first().map(String::as_str))?;
    Some(format!("{scheme}://{host}"))
}

/// The visitor of a shop, signed in or not.
pub struct MaybeCustomer {
    pub scope: TenantScope,
    pub id: Option<CustomerId>,
}

impl FromRequestParts<AppState> for MaybeCustomer {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let Shop { scope } = Shop::from_request_parts(parts, state).await?;
        let Some(token) = cookie::customer(parts, state) else {
            return Ok(Self { scope, id: None });
        };
        // The shop of this address looks for the session, so a session of another
        // shop is not found.
        let mut tx = state.db.tenant_tx(&scope, "customer.session").await?;
        let id = customer::session(&mut tx, &state.vault, &token).await?;
        tx.commit().await?;
        if let Some(id) = id {
            state.limits.check(limit::CALLER, id)?;
        }
        Ok(Self { scope, id })
    }
}

/// A customer who is signed in.
pub struct Customer {
    pub scope: TenantScope,
    pub id: CustomerId,
}

impl Customer {
    /// Names the customer in the journal and in the events of an order.
    pub fn actor(&self) -> String {
        format!("customer:{}", self.id.0)
    }
}

impl FromRequestParts<AppState> for Customer {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let MaybeCustomer { scope, id } = MaybeCustomer::from_request_parts(parts, state).await?;
        let id = id.ok_or_else(Problem::unauthorized)?;
        Ok(Self { scope, id })
    }
}

/// A host in lower case and without its port or final dot.
fn name(host: &str) -> String {
    let host = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}
