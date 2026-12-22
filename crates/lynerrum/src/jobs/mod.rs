// SPDX-License-Identifier: AGPL-3.0-only
//! Work done for each tenant in every round of the worker. Each file belongs to
//! one module of Lynerrum.

pub mod console;
pub mod identity;
pub mod journal;
pub mod orders;
pub mod payments;
pub mod trade;

use lynerrum_db::{TenantScope, WorkerDb};
use lynerrum_vault::Vault;

use crate::mailer::Mailer;

/// What a job may use.
#[derive(Clone, Debug)]
pub struct Tools {
    pub db: WorkerDb,
    pub vault: Vault,
    pub mailer: Mailer,
}

pub type JobError = Box<dyn std::error::Error + Send + Sync>;

/// Runs every job for one tenant. One job's failure does not stop the others.
/// Returns how many things were done, and how many jobs failed.
pub async fn run_all(tools: &Tools, scope: &TenantScope) -> (u64, u64) {
    let results = [
        ("console", console::run(tools, scope).await),
        ("identity", identity::run(tools, scope).await),
        ("journal", journal::run(tools, scope).await),
        ("orders", orders::run(tools, scope).await),
        ("payments", payments::run(tools, scope).await),
        ("trade", trade::run(tools, scope).await),
    ];
    count(tools, scope, results).await
}

/// The jobs for a suspended shop: only those that finish what its buyers paid. Sending
/// mail, webhooks, exports and the rest wait until it is open again.
pub async fn run_money(tools: &Tools, scope: &TenantScope) -> (u64, u64) {
    let results = [
        ("orders", orders::run(tools, scope).await),
        ("payments", payments::run(tools, scope).await),
    ];
    count(tools, scope, results).await
}

async fn count<const N: usize>(
    tools: &Tools,
    scope: &TenantScope,
    results: [(&'static str, Result<u64, JobError>); N],
) -> (u64, u64) {
    let (mut done, mut failed) = (0, 0);
    for (job, result) in results {
        match result {
            Ok(count) => done += count,
            Err(error) => {
                failed += 1;
                tracing::error!(tenant = %scope.tenant(), job, %error, "a job failed");
                console::note_failure(tools, scope, job).await;
            }
        }
    }
    (done, failed)
}
