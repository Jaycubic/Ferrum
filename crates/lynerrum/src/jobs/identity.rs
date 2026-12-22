// SPDX-License-Identifier: AGPL-3.0-only
//! Sends the mail that waits, and clears away sessions, codes and invitations that
//! have ended.

use lynerrum_db::TenantScope;
use lynerrum_identity::{customer, mail};

use super::{JobError, Tools};
use crate::mailer::Mailer;

/// One shop's mail in one round, so that a large mailing leaves room for others.
const MAIL_PER_ROUND: u32 = 50;

/// Returns how many things it did.
pub async fn run(tools: &Tools, scope: &TenantScope) -> Result<u64, JobError> {
    let mut tx = tools.db.tenant_tx(scope, "worker.sessions").await?;
    let mut done = customer::sweep(&mut tx).await?;
    let given_up = mail::give_up(&mut tx).await?;
    tx.commit().await?;
    if given_up > 0 {
        tracing::error!(tenant = %scope.tenant(), given_up, "mail could not be sent");
    }
    if matches!(tools.mailer, Mailer::Off) {
        return Ok(done);
    }
    let mut failure = None;
    for _ in 0..MAIL_PER_ROUND {
        let mut tx = tools.db.tenant_tx(scope, "worker.mail_next").await?;
        let next = mail::next(&mut tx, &tools.vault).await?;
        tx.commit().await?;
        let Some(next) = next else { break };
        // No transaction is open while the mail server answers.
        match tools.mailer.send(&next).await {
            Ok(()) => {
                let mut tx = tools.db.tenant_tx(scope, "worker.mail_sent").await?;
                mail::sent(&mut tx, next.id).await?;
                tx.commit().await?;
                done += 1;
            }
            // It is due again later. One bad address must not hold up the rest.
            Err(error) => failure = Some(error),
        }
    }
    failure.map_or(Ok(done), Err)
}
