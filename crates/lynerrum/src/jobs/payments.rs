// SPDX-License-Identifier: AGPL-3.0-only
//! Sends refunds, and asks the gateway about payments it says nothing about.

use lynerrum_db::TenantScope;
use lynerrum_payments::{Gateways, hook};

use super::{JobError, Tools};

/// How many of each in one round for a tenant. Each is a call to the gateway, one
/// after another, because gateways limit how many they take.
const BATCH: i64 = 10;
const PURGE: i64 = 1_000;

/// Returns how many things it did. Outcomes for orders are left for the orders job,
/// which finds them with `lynerrum_payments::pending`.
pub async fn run(tools: &Tools, scope: &TenantScope) -> Result<u64, JobError> {
    run_with(tools, scope, &Gateways::default()).await
}

async fn run_with(
    tools: &Tools,
    scope: &TenantScope,
    gateways: &Gateways,
) -> Result<u64, JobError> {
    let vault = tools.vault.tenant(scope.tenant());
    let mut done = 0;

    let mut tx = tools.db.tenant_tx(scope, "payments.due_refunds").await?;
    let refunds = lynerrum_payments::due_refunds(&mut tx, &vault, BATCH).await?;
    tx.commit().await?;
    for due in refunds {
        let answer = gateways.refund(&due).await;
        let mut tx = tools.db.tenant_tx(scope, "payments.refund").await?;
        lynerrum_payments::refund_answer(&mut tx, due.refund, answer).await?;
        tx.commit().await?;
        done += 1;
    }

    let mut tx = tools.db.tenant_tx(scope, "payments.due_checks").await?;
    let checks = lynerrum_payments::due_checks(&mut tx, &vault, BATCH).await?;
    tx.commit().await?;
    for check in checks {
        let answer = gateways.look(&check).await;
        let mut tx = tools.db.tenant_tx(scope, "payments.check").await?;
        lynerrum_payments::checked(&mut tx, &check, answer).await?;
        tx.commit().await?;
        done += 1;
    }

    let mut tx = tools.db.tenant_tx(scope, "payments.purge").await?;
    done += hook::purge(&mut tx, PURGE).await?;
    tx.commit().await?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use lynerrum_db::test_support::{self, TestDb};
    use lynerrum_kernel::{Currency, Money};
    use lynerrum_net::Client;
    use lynerrum_payments::{
        Method, NewPayment, News, RazorpayKeys, Settings, State, find, opened, pending,
        save_settings, start,
    };
    use lynerrum_vault::Vault;
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;

    /// A gateway that knows one paid payment for every order and accepts refunds.
    async fn gateway() -> Gateways {
        use axum::extract::Path;
        use axum::routing::{get, post};
        async fn paid(Path(order): Path<String>) -> axum::Json<Value> {
            axum::Json(json!({ "items": [{
                "id": "pay_example1", "order_id": order, "status": "captured",
                "amount": 1000, "currency": "INR",
            }]}))
        }
        async fn refund(
            Path(payment): Path<String>,
            axum::Json(body): axum::Json<Value>,
        ) -> axum::Json<Value> {
            axum::Json(json!({
                "id": "rfnd_example1", "payment_id": payment, "status": "processed",
                "amount": body["amount"], "receipt": body["receipt"], "currency": "INR",
            }))
        }
        let app = axum::Router::new()
            .route("/v1/orders/{id}/payments", get(paid))
            .route("/v1/payments/{id}/refund", post(refund));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Gateways::with_razorpay_at(Client::for_tests(), base.parse().unwrap())
    }

    async fn make_due(t: &TestDb, scope: &TenantScope) {
        let mut tx = t.owner.tenant_tx(scope, "test").await.unwrap();
        for sql in [
            "UPDATE payments.attempt SET next_check_at = now() WHERE next_check_at IS NOT NULL",
            "UPDATE payments.refund SET next_try_at = now()",
        ] {
            sqlx::query(sql).execute(tx.conn()).await.unwrap();
        }
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn the_worker_finds_a_payment_and_returns_it() {
        let t = test_support::fresh().await;
        let a = t.tenant("a").await;
        let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
        let sealed = vault.tenant(a.tenant());
        let gateways = gateway().await;
        let tools = Tools {
            mailer: crate::mailer::Mailer::Off,
            db: t.worker.clone(),
            vault,
        };
        assert_eq!(run_with(&tools, &a, &gateways).await.unwrap(), 0);

        let new = NewPayment {
            payment: Uuid::now_v7(),
            order: Uuid::now_v7(),
            party: None,
            method: Method::Razorpay,
            amount: Money::new(1_000, Currency::INR),
        };
        let settings = Settings {
            razorpay: true,
            ..Settings::default()
        };
        let keys = RazorpayKeys {
            key_id: "rzp_test_example1".to_owned(),
            secret: "example-key-secret".to_owned(),
            hook_secret: "example-hook-secret".to_owned(),
        };
        let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
        save_settings(&mut tx, &sealed, &settings, Some(&keys), None)
            .await
            .unwrap();
        start(&mut tx, &sealed, &new).await.unwrap();
        opened(&mut tx, &sealed, new.payment, "order_example1")
            .await
            .unwrap();
        tx.commit().await.unwrap();

        make_due(&t, &a).await;
        assert_eq!(run_with(&tools, &a, &gateways).await.unwrap(), 1);
        let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
        let known = find(&mut tx, new.payment).await.unwrap();
        assert_eq!(known.state, State::Paid);
        let waiting = pending(&mut tx, 10).await.unwrap();
        assert!(matches!(waiting[0].news, News::Paid { .. }));

        lynerrum_payments::refund_unplaceable(&mut tx, new.payment)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        make_due(&t, &a).await;
        assert_eq!(run_with(&tools, &a, &gateways).await.unwrap(), 1);
        let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
        let known = find(&mut tx, new.payment).await.unwrap();
        assert_eq!(known.refunded, new.amount);
        drop(tx);
        assert_eq!(run_with(&tools, &a, &gateways).await.unwrap(), 0);
    }
}
