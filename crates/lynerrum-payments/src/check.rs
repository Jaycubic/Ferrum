// SPDX-License-Identifier: AGPL-3.0-only
//! Asking the gateway about payments that it says nothing about, because its message
//! was lost or never sent.

use lynerrum_db::TenantTx;
use lynerrum_kernel::Money;
use lynerrum_vault::TenantVault;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::attempt::{Arrived, fail, find, lock, settle};
use crate::gateway::{Capture, Credentials, GatewayError};
use crate::outcome::Outcome;
use crate::settings::credentials;
use crate::{Payment, PaymentError, State};

/// How long Lynerrum keeps asking about a payment, in seconds.
const ASK_FOR: i64 = 24 * 3600;
/// The same for a payment that never reached the gateway. Nobody can pay it.
const START_WITHIN: i64 = 3600;

/// A payment to ask about. Pass it to [`crate::Gateways::look`], outside any
/// transaction, and the answer to [`checked`].
#[derive(Clone, Debug)]
pub struct Check {
    pub payment: Uuid,
    pub(crate) amount: Money,
    /// The order still waits for this payment.
    pub(crate) wanted: bool,
    pub(crate) at_gateway: Option<Asked>,
}

#[derive(Clone, Debug)]
pub(crate) struct Asked {
    pub credentials: Credentials,
    pub gateway_order_id: String,
}

pub(crate) fn one(payment: &Payment, credentials: Credentials) -> Result<Check, PaymentError> {
    Ok(Check {
        payment: payment.id,
        amount: payment.amount,
        wanted: payment.state == State::Pending,
        at_gateway: payment
            .gateway_order_id
            .clone()
            .map(|gateway_order_id| Asked {
                credentials,
                gateway_order_id,
            }),
    })
}

/// Takes up to `limit` payments that are due for a question. Each is put off at
/// once, by a minute and then twice as long each time up to an hour, so another
/// worker leaves it alone. Commit before asking.
pub async fn due_checks(
    tx: &mut TenantTx,
    vault: &TenantVault,
    limit: i64,
) -> Result<Vec<Check>, PaymentError> {
    let tenant = tx.tenant().0;
    let due: Vec<Uuid> = sqlx::query_scalar(
        "WITH due AS MATERIALIZED (
             SELECT payment_id FROM payments.attempt
             WHERE tenant_id = $1 AND next_check_at <= now()
             ORDER BY next_check_at
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         UPDATE payments.attempt AS a
         SET checks = a.checks + 1,
             next_check_at = now() + make_interval(secs => LEAST(3600, 60 * (1 << LEAST(a.checks, 10))))
         FROM due
         WHERE a.tenant_id = $1 AND a.payment_id = due.payment_id
         RETURNING a.payment_id",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    if due.is_empty() {
        return Ok(Vec::new());
    }
    let credentials = credentials(tx, vault).await?;
    let mut checks = Vec::with_capacity(due.len());
    for payment in due {
        checks.push(one(&find(tx, payment).await?, credentials.clone())?);
    }
    Ok(checks)
}

/// Records what the gateway said about a payment. Outcomes are for the order, as
/// always.
pub async fn checked(
    tx: &mut TenantTx,
    check: &Check,
    answer: Result<Vec<Capture>, GatewayError>,
) -> Result<Vec<Outcome>, PaymentError> {
    let mut outcomes = Vec::new();
    let clear = answer.is_ok();
    for capture in answer.unwrap_or_default() {
        if capture.returned {
            // Lynerrum's own refunds come after `paid`, and paid ones are not asked about.
            if find(tx, check.payment).await?.state != State::Paid {
                note_difference(
                    tx,
                    check.payment,
                    "refunded_elsewhere",
                    Some(capture.amount),
                )
                .await?;
            }
            continue;
        }
        let arrived = Arrived {
            gateway_payment_id: Some(&capture.gateway_payment_id),
            amount: capture.amount,
            currency: &capture.currency,
        };
        outcomes.extend(settle(tx, check.payment, &arrived).await?);
    }
    let (_, payment) = lock(tx, check.payment).await?;
    if payment.state == State::Paid {
        return Ok(outcomes);
    }
    let limit = if payment.state == State::Starting {
        START_WITHIN
    } else {
        ASK_FOR
    };
    let tenant = tx.tenant().0;
    let given_up = sqlx::query(
        "UPDATE payments.attempt SET next_check_at = NULL
         WHERE tenant_id = $1 AND payment_id = $2 AND state <> 'paid'
           AND created_at <= now() - make_interval(secs => $3)",
    )
    .bind(tenant)
    .bind(payment.id)
    .bind(limit)
    .execute(tx.conn())
    .await?;
    if given_up.rows_affected() == 0 {
        return Ok(outcomes);
    }
    if clear {
        outcomes.extend(fail(tx, payment.id, State::Failed).await?);
    } else {
        note_difference(tx, payment.id, "stuck", None).await?;
        outcomes.extend(fail(tx, payment.id, State::Stuck).await?);
    }
    Ok(outcomes)
}

/// Something that Lynerrum and the gateway do not agree on. A person must look at it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub payment: Uuid,
    /// `amount`, `currency`, `stuck`, `refunded_elsewhere` or `refund`.
    pub kind: String,
    /// The amount the gateway named, in minor units.
    pub seen: Option<i64>,
    pub times: i32,
    pub last_at: OffsetDateTime,
}

pub(crate) async fn note_difference(
    tx: &mut TenantTx,
    payment: Uuid,
    kind: &'static str,
    seen: Option<i64>,
) -> Result<(), PaymentError> {
    tracing::warn!(tenant = %tx.tenant(), %payment, kind, "the gateway disagrees");
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO payments.difference (tenant_id, payment_id, kind, seen)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (tenant_id, payment_id, kind) DO UPDATE
         SET seen = $4, times = difference.times + 1, last_at = now()",
    )
    .bind(tenant)
    .bind(payment)
    .bind(kind)
    .bind(seen)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// The latest differences first.
pub async fn differences(tx: &mut TenantTx, limit: i64) -> Result<Vec<Difference>, PaymentError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, String, Option<i64>, i32, OffsetDateTime)> = sqlx::query_as(
        "SELECT payment_id, kind, seen, times, last_at FROM payments.difference
         WHERE tenant_id = $1 ORDER BY last_at DESC, payment_id, kind LIMIT $2",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let difference = |(payment, kind, seen, times, last_at)| Difference {
        payment,
        kind,
        seen,
        times,
        last_at,
    };
    Ok(rows.into_iter().map(difference).collect())
}
