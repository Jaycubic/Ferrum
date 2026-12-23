// SPDX-License-Identifier: AGPL-3.0-only
//! Tenants, plans and usage, for the platform operator.
//!
//! These routes exist only at the hosts that the operator set, and never at a shop's.
//! Everywhere else they answer like a path that does not exist. They use a connection
//! whose database role can read no table of a shop.

mod access;
mod meter;
mod takeout;
mod tenants;

use std::sync::Arc;

use axum::Router;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::routing::{delete, get, post, put};
use lynerrum_db::{ConsoleDb, TenantTx};
use lynerrum_identity::Token;
use lynerrum_tenancy::limits::Resource;
use lynerrum_tenancy::operator::{self, OperatorId};
use lynerrum_tenancy::shop::Names;
use lynerrum_tenancy::{TenancyError, limits};
use utoipa::OpenApi;

use crate::cookie;
use crate::limit;
use crate::problem::Problem;
use crate::shop;
use crate::state::AppState;

pub use meter::{Meter, watch};

#[derive(OpenApi)]
#[openapi(paths(
    access::sign_in,
    access::who_am_i,
    access::sign_out,
    access::accept,
    access::confirm,
    tenants::list,
    tenants::get_one,
    tenants::create,
    tenants::change,
    tenants::add_domain,
    tenants::remove_domain,
    tenants::plans,
    tenants::put_plan,
    tenants::health,
    tenants::trail,
    tenants::sign_up,
    takeout::list,
    takeout::ask,
    takeout::download,
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/console/session",
            post(access::sign_in)
                .get(access::who_am_i)
                .delete(access::sign_out),
        )
        .route("/console/invites/{token}", post(access::accept))
        .route("/console/invites/{token}/confirm", post(access::confirm))
        .route("/console/tenants", get(tenants::list).post(tenants::create))
        .route(
            "/console/tenants/{id}",
            get(tenants::get_one).put(tenants::change),
        )
        .route("/console/tenants/{id}/domains", post(tenants::add_domain))
        .route(
            "/console/tenants/{id}/domains/{host}",
            delete(tenants::remove_domain),
        )
        .route("/console/plans", get(tenants::plans))
        .route("/console/plans/{code}", put(tenants::put_plan))
        .route("/console/health", get(tenants::health))
        .route("/console/trail", get(tenants::trail))
        .route("/console/signup", post(tenants::sign_up))
        .route("/v1/takeouts", get(takeout::list).post(takeout::ask))
        .route("/v1/takeouts/{id}/download", post(takeout::download))
}

/// How the console is set up.
#[derive(Clone, Debug)]
pub struct Console {
    pub db: ConsoleDb,
    /// Where the console answers, in lower case and without a port.
    pub hosts: Vec<String>,
    /// New shops answer at `<slug>.<this>`.
    pub shop_domain: Option<String>,
    /// Whether strangers may open a shop on the plan `trial`.
    pub sign_up: bool,
    /// Days between the closing of a shop and its deletion. At least 7.
    pub grace_days: i32,
    pub dns: lynerrum_tenancy::dns::Lookup,
}

impl Console {
    pub(crate) fn names(&self) -> Names<'_> {
        Names {
            shop_domain: self.shop_domain.as_deref(),
            reserved: &self.hosts,
        }
    }
}

/// Finds the console, or nothing at all if this is another host.
pub fn at_console(state: &AppState, headers: &axum::http::HeaderMap) -> Option<Arc<Console>> {
    let console = state.settings.console.clone()?;
    let host = shop::host(headers)?;
    console.hosts.contains(&host).then_some(console)
}

/// The console at one of its own hosts. Name it first in a handler.
pub struct AtConsole(pub Arc<Console>);

impl FromRequestParts<AppState> for AtConsole {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        at_console(state, &parts.headers)
            .map(Self)
            .ok_or_else(Problem::not_found)
    }
}

/// An operator who is signed in, at a host of the console.
pub struct Operator {
    pub console: Arc<Console>,
    pub id: OperatorId,
    pub token: Token,
    fresh: bool,
}

impl Operator {
    /// For what shuts a shop or cannot be undone: a stolen session must not do it.
    pub fn require_fresh(&self) -> Result<(), Problem> {
        if self.fresh {
            Ok(())
        } else {
            Err(Problem::fresh_operator_required())
        }
    }
}

impl FromRequestParts<AppState> for Operator {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let AtConsole(console) = AtConsole::from_request_parts(parts, state).await?;
        let token = cookie::OPERATOR
            .token(parts, state)
            .ok_or_else(Problem::operator_sign_in)?;
        let mut tx = console.db.begin().await?;
        let session = operator::session(&mut tx, &state.vault, &token).await?;
        tx.commit().await?;
        let session = session.ok_or_else(Problem::operator_sign_in)?;
        state
            .limits
            .check(limit::CALLER, ("operator", session.operator))?;
        Ok(Self {
            console,
            id: session.operator,
            token,
            fresh: session.fresh,
        })
    }
}

/// Refuses more than the shop's plan has room for. Call it in the transaction that
/// adds `more`, before adding.
pub async fn room(tx: &mut TenantTx, what: Resource, more: i64) -> Result<(), Problem> {
    Ok(limits::take(tx, what, more).await?)
}

impl From<TenancyError> for Problem {
    fn from(error: TenancyError) -> Self {
        match error {
            TenancyError::Invalid(reason) => Self::invalid_body(reason),
            TenancyError::Unknown => Self::not_found(),
            TenancyError::SlugTaken => {
                Self::conflict("slug_taken", "Another shop has this short name.")
            }
            TenancyError::HostTaken => {
                Self::conflict("host_taken", "Another shop answers at this host.")
            }
            TenancyError::NotProved => Self::conflict(
                "not_proved",
                "The DNS record is not there yet. It can take some minutes to appear.",
            ),
            TenancyError::Erasing => Self::conflict(
                "tenant_erasing",
                "The deletion of this shop has begun, so it cannot be changed.",
            ),
            TenancyError::Limit(what) => Self::plan_limit(what),
            TenancyError::NotInPlan(what) => Self::not_in_plan(what),
            TenancyError::ExportOpen => Self::conflict(
                "takeout_open",
                "There is an export that waits, is being made, or was not fetched yet.",
            ),
            TenancyError::TooLate => Self::conflict(
                "setup_over",
                "This shop was made before, and can no longer be set up from here. \
                 Invite its owner from the command line.",
            ),
            TenancyError::KeyReused => Self::idempotency_mismatch(),
            // Only the command line can cause this.
            error @ TenancyError::OperatorExists => Self::internal(&error),
            TenancyError::Identity(error) => error.into(),
            TenancyError::Vault(error) => Self::internal(&error),
            TenancyError::Db(error) => error.into(),
        }
    }
}
