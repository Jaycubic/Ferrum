// SPDX-License-Identifier: AGPL-3.0-only
//! Counts requests with a key, and failures, for each shop.
//!
//! The counts are kept here and written down at most every ten seconds, so that a
//! request does not cost a write. What a crash loses is ten seconds of counting, in
//! the shop's favour.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use lynerrum_db::{Db, TenantScope};
use lynerrum_kernel::TenantId;
use lynerrum_tenancy::limits;

use crate::problem::Problem;
use crate::shop;
use crate::state::AppState;

const EVERY: Duration = Duration::from_secs(10);

#[derive(Debug, Default)]
pub struct Meter {
    shops: Mutex<HashMap<TenantId, Count>>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Count {
    requests: i64,
    errors: i64,
    written: Option<Instant>,
    /// The plan's requests of today are used up, as far as we know.
    over: bool,
}

impl Meter {
    /// Adds to the counts. Returns those that this caller must write down now, if it
    /// is time, and whether the shop is over its limit.
    fn add(&self, shop: TenantId, requests: i64, errors: i64) -> (Option<(i64, i64)>, bool) {
        let mut shops = self.shops.lock().unwrap_or_else(PoisonError::into_inner);
        let count = shops.entry(shop).or_default();
        // A refused request is not counted, so the shop does not sink deeper.
        if !count.over {
            count.requests += requests;
        }
        count.errors += errors;
        let now = Instant::now();
        let due = count.written.is_none_or(|at| now >= at + EVERY);
        let write = due.then(|| {
            count.written = Some(now);
            (
                std::mem::take(&mut count.requests),
                std::mem::take(&mut count.errors),
            )
        });
        (write, count.over)
    }

    fn set_over(&self, shop: TenantId, over: bool) {
        let mut shops = self.shops.lock().unwrap_or_else(PoisonError::into_inner);
        shops.entry(shop).or_default().over = over;
    }

    /// Counts one request with a key, or refuses it.
    pub async fn request(&self, db: &Db, scope: &TenantScope) -> Result<(), Problem> {
        if self.count(db, scope, 1, 0).await {
            Err(Problem::plan_limit("api_requests"))
        } else {
            Ok(())
        }
    }

    /// Returns whether the shop is over its limit.
    async fn count(&self, db: &Db, scope: &TenantScope, requests: i64, errors: i64) -> bool {
        let shop = scope.tenant();
        let (write, over) = self.add(shop, requests, errors);
        let Some((requests, errors)) = write else {
            return over;
        };
        let written = async {
            let mut tx = db.tenant_tx(scope, "tenancy.count_requests").await?;
            let room = limits::count_requests(&mut tx, requests, errors).await?;
            tx.commit().await?;
            Ok::<_, lynerrum_db::DbError>(room)
        };
        match written.await {
            Ok(room) => {
                self.set_over(shop, !room);
                !room
            }
            // Counting must never be why a shop stands still.
            Err(error) => {
                tracing::warn!(%error, "requests could not be counted");
                over
            }
        }
    }
}

/// Counts answers that say Lynerrum failed, for the shop at this host.
pub async fn watch(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let host = shop::host(request.headers());
    let response = next.run(request).await;
    if response.status() == StatusCode::INTERNAL_SERVER_ERROR
        && let Some(host) = host
        && let Ok(Some(scope)) = state.db.resolve_domain(&host).await
    {
        state.meter.count(&state.db, &scope, 0, 1).await;
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_written_rarely_and_never_lost() {
        let meter = Meter::default();
        let shop = TenantId(uuid::Uuid::now_v7());
        assert_eq!(meter.add(shop, 1, 0), (Some((1, 0)), false));
        for _ in 0..5 {
            assert_eq!(meter.add(shop, 1, 1), (None, false));
        }
        meter.shops.lock().unwrap().get_mut(&shop).unwrap().written = None;
        assert_eq!(meter.add(shop, 1, 0), (Some((6, 5)), false));
        meter.set_over(shop, true);
        assert_eq!(meter.add(shop, 1, 0), (None, true));
        assert_eq!(meter.shops.lock().unwrap()[&shop].requests, 0);
    }
}
