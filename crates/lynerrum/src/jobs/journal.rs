// SPDX-License-Identifier: AGPL-3.0-only
//! Seals the journal and delivers webhooks.

use std::time::Duration;

use lynerrum_db::TenantScope;
use lynerrum_journal::webhook;
use lynerrum_net::Client;
use tokio::task::JoinSet;

use super::{JobError, Tools};

/// Events in one seal.
const SEAL: u64 = 500;
/// Messages sent at the same time, and at most one such batch for each tenant in a
/// round, so that one shop's slow receivers do not hold up the others.
const SEND: i64 = 20;
const KEEP_LOG: Duration = Duration::from_secs(30 * 24 * 3600);
const PURGE: i64 = 1_000;

/// Returns how many things it did.
pub async fn run(tools: &Tools, scope: &TenantScope) -> Result<u64, JobError> {
    run_with(tools, scope, &Client::default()).await
}

async fn run_with(tools: &Tools, scope: &TenantScope, client: &Client) -> Result<u64, JobError> {
    let vault = tools.vault.tenant(scope.tenant());
    let mut done = 0;
    loop {
        let mut tx = tools.db.tenant_tx(scope, "journal.seal").await?;
        let sealed = lynerrum_journal::seal_batch(&mut tx, &vault, SEAL.cast_signed()).await?;
        tx.commit().await?;
        done += sealed;
        if sealed < SEAL {
            break;
        }
    }

    let mut tx = tools.db.tenant_tx(scope, "journal.claim").await?;
    let messages = webhook::claim(&mut tx, &vault, SEND).await?;
    tx.commit().await?;
    let mut sending = JoinSet::new();
    for message in messages {
        let client = client.clone();
        sending.spawn(async move {
            let result = webhook::send(&client, &message).await;
            (message, result)
        });
    }
    while let Some(sent) = sending.join_next().await {
        let (message, result) = sent?;
        let mut tx = tools.db.tenant_tx(scope, "journal.record").await?;
        webhook::record(&mut tx, &message, result).await?;
        tx.commit().await?;
        done += 1;
    }

    let mut tx = tools.db.tenant_tx(scope, "journal.purge").await?;
    done += webhook::purge(&mut tx, KEEP_LOG, PURGE).await?;
    tx.commit().await?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use lynerrum_db::test_support;
    use lynerrum_journal::{Data, Kind, append};
    use lynerrum_vault::Vault;
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    async fn the_worker_seals_a_backlog_and_delivers() {
        let app = axum::Router::new().fallback(|| async { "ok" });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let t = test_support::fresh().await;
        let a = t.tenant("a").await;
        let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
        let client = Client::for_tests();
        let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
        let sealed = vault.tenant(a.tenant());
        let events = ["order.placed".to_owned()];
        let made = webhook::create(&mut tx, &sealed, &client, &url, &events, None);
        let id = made.await.unwrap().0.id;
        let placed = Kind::OrderPlaced;
        append(&mut tx, placed, Uuid::now_v7(), Data::new())
            .await
            .unwrap();
        for _ in 0..SEAL {
            append(&mut tx, Kind::StockReceived, Uuid::now_v7(), Data::new())
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();

        let tools = Tools {
            mailer: crate::mailer::Mailer::Off,
            db: t.worker.clone(),
            vault,
        };
        // The change of the webhook is an event too.
        let done = run_with(&tools, &a, &client).await.unwrap();
        assert_eq!(done, SEAL + 2 + 1);
        assert_eq!(run_with(&tools, &a, &client).await.unwrap(), 0);
        let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
        let log = webhook::deliveries(&mut tx, id, None, 10).await.unwrap();
        assert_eq!((log.len(), log[0].state.as_str()), (1, "done"));
        let seals = lynerrum_journal::seals(&mut tx, None, 10).await.unwrap();
        assert_eq!(seals.len(), 2);
    }
}
