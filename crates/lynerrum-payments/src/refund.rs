// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use lynerrum_journal::{Data, Kind, append};
use lynerrum_kernel::Money;
use lynerrum_vault::TenantVault;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::attempt::lock;
use crate::check::note_difference;
use crate::gateway::{Credentials, GatewayError, RefundSeen, RefundStatus};
use crate::ledger;
use crate::outcome::{News, Outcome, announce};
use crate::settings::credentials;
use crate::{Method, Payment, PaymentError, State, bad_row, derived_id, money};

/// After the gateway has said no this often, over about an hour, it is believed. An
/// empty balance at the gateway is also a no, so once is not enough.
const MAX_REFUSALS: i32 = 8;
/// After this many attempts without a clear answer, about a day, a person is asked
/// to look. The attempts go on.
const WORRY_AFTER: i32 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewRefund {
    /// Chosen by the caller. Repeating a call with it is harmless.
    pub refund: Uuid,
    pub payment: Uuid,
    pub amount: Money,
    /// The member of staff who asked for it, for the journal.
    pub actor: Option<Uuid>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefundState {
    /// The worker will send it.
    Queued,
    /// The gateway has accepted it.
    Sent,
    Done,
    Failed,
}

impl RefundState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sent => "sent",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Queued, Self::Sent, Self::Done, Self::Failed]
            .into_iter()
            .find(|s| s.as_str() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refund {
    pub id: Uuid,
    pub payment: Uuid,
    pub amount: Money,
    pub state: RefundState,
    pub failure: Option<String>,
    pub created_at: OffsetDateTime,
}

#[derive(sqlx::FromRow)]
struct Row {
    refund_id: Uuid,
    payment_id: Uuid,
    amount: i64,
    currency: String,
    state: String,
    failure: Option<String>,
    created_at: OffsetDateTime,
}

impl TryFrom<Row> for Refund {
    type Error = PaymentError;

    fn try_from(row: Row) -> Result<Self, PaymentError> {
        Ok(Self {
            id: row.refund_id,
            payment: row.payment_id,
            amount: money(row.amount, &row.currency)?,
            state: RefundState::parse(&row.state).ok_or_else(|| bad_row("refund state"))?,
            failure: row.failure,
            created_at: row.created_at,
        })
    }
}

async fn find(tx: &mut TenantTx, refund: Uuid) -> Result<Option<Refund>, PaymentError> {
    let tenant = tx.tenant().0;
    let row: Option<Row> = sqlx::query_as(
        "SELECT r.refund_id, r.payment_id, r.amount, a.currency, r.state, r.failure, r.created_at
         FROM payments.refund AS r
         JOIN payments.attempt AS a ON a.tenant_id = r.tenant_id AND a.payment_id = r.payment_id
         WHERE r.tenant_id = $1 AND r.refund_id = $2",
    )
    .bind(tenant)
    .bind(refund)
    .fetch_optional(tx.conn())
    .await?;
    row.map(Refund::try_from).transpose()
}

/// The refunds of a payment, oldest first.
pub async fn refunds(tx: &mut TenantTx, payment: Uuid) -> Result<Vec<Refund>, PaymentError> {
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT r.refund_id, r.payment_id, r.amount, a.currency, r.state, r.failure, r.created_at
         FROM payments.refund AS r
         JOIN payments.attempt AS a ON a.tenant_id = r.tenant_id AND a.payment_id = r.payment_id
         WHERE r.tenant_id = $1 AND r.payment_id = $2
         ORDER BY r.created_at, r.refund_id",
    )
    .bind(tenant)
    .bind(payment)
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter().map(Refund::try_from).collect()
}

/// Money that should have gone back to a buyer, but the gateway refused, and nobody
/// has asked for it again. [`refund`] with this payment asks again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreturned {
    pub order: Uuid,
    pub payment: Uuid,
    pub amount: Money,
}

#[derive(sqlx::FromRow)]
struct RefusedRow {
    order_id: Uuid,
    payment_id: Uuid,
    currency: String,
    /// What is left of the payment.
    left: i64,
    amount: i64,
    failed: bool,
    created_at: OffsetDateTime,
    ended_at: Option<OffsetDateTime>,
}

/// The refused refunds of these orders, or of all orders, that wait for somebody to
/// try again.
pub async fn unreturned(
    tx: &mut TenantTx,
    orders: Option<&[Uuid]>,
) -> Result<Vec<Unreturned>, PaymentError> {
    let tenant = tx.tenant().0;
    let rows: Vec<RefusedRow> = sqlx::query_as(
        "SELECT a.order_id, a.payment_id, a.currency,
                a.amount - a.refund_total - a.charged_back AS left,
                r.amount, r.state = 'failed' AS failed, r.created_at, r.ended_at
         FROM payments.attempt AS a
         JOIN payments.refund AS r ON r.tenant_id = $1 AND r.payment_id = a.payment_id
         WHERE a.tenant_id = $1 AND ($2::uuid[] IS NULL OR a.order_id = ANY ($2))
           AND a.amount > a.refund_total + a.charged_back
           AND EXISTS (SELECT FROM payments.refund AS f
                       WHERE f.tenant_id = $1 AND f.payment_id = a.payment_id
                         AND f.state = 'failed')
         ORDER BY a.order_id, a.payment_id, r.created_at, r.refund_id",
    )
    .bind(tenant)
    .bind(orders)
    .fetch_all(tx.conn())
    .await?;
    let mut found = Vec::new();
    for rows in rows.chunk_by(|a, b| a.payment_id == b.payment_id) {
        let amount = still_owed(rows).min(rows[0].left);
        if amount > 0 {
            found.push(Unreturned {
                order: rows[0].order_id,
                payment: rows[0].payment_id,
                amount: money(amount, &rows[0].currency)?,
            });
        }
    }
    Ok(found)
}

/// Adds up refusals. A refund that was asked for after a refusal makes up for it,
/// unless it was refused too.
fn still_owed(rows: &[RefusedRow]) -> i64 {
    let mut owed: Vec<(OffsetDateTime, i64)> = Vec::new();
    for row in rows {
        let mut again = row.amount;
        for (refused_at, amount) in &mut owed {
            if *refused_at <= row.created_at {
                let part = again.min(*amount);
                *amount -= part;
                again -= part;
            }
        }
        if row.failed {
            owed.push((row.ended_at.unwrap_or(row.created_at), row.amount));
        }
    }
    owed.iter()
        .fold(0, |sum, (_, amount)| sum.saturating_add(*amount))
}

/// Gives up refunds that were not sent yet and that the bank has paid already by
/// taking the money back. One that was sent may have worked, so it stays.
pub(crate) async fn stop_unsent(
    tx: &mut TenantTx,
    payment: &Payment,
) -> Result<Vec<Outcome>, PaymentError> {
    let mut over = payment
        .refund_total
        .checked_add(payment.charged_back)?
        .checked_sub(payment.amount)?
        .minor();
    let tenant = tx.tenant().0;
    // The lock also waits for a worker that is about to send one.
    let unsent: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT refund_id, amount FROM payments.refund
         WHERE tenant_id = $1 AND payment_id = $2 AND state = 'queued' AND tries = 0
         ORDER BY created_at DESC, refund_id DESC
         FOR UPDATE",
    )
    .bind(tenant)
    .bind(payment.id)
    .fetch_all(tx.conn())
    .await?;
    let mut outcomes = Vec::new();
    for (refund, amount) in unsent {
        if over <= 0 {
            break;
        }
        outcomes.extend(refuse(tx, refund, "charged back").await?);
        over -= amount;
    }
    Ok(outcomes)
}

/// Asks for part or all of a payment to be returned. All refunds of a payment
/// together never exceed it, also when many are asked for at once. The worker sends
/// it to the gateway; money that was paid by hand is returned by hand, so then the
/// refund is done at once and there is an outcome.
pub async fn refund(
    tx: &mut TenantTx,
    new: &NewRefund,
) -> Result<(Refund, Option<Outcome>), PaymentError> {
    if new.amount.minor() <= 0 {
        return Err(PaymentError::BadAmount);
    }
    let (_, payment) = lock(tx, new.payment).await?;
    if let Some(known) = find(tx, new.refund).await? {
        if known.payment == new.payment && known.amount == new.amount {
            return Ok((known, None));
        }
        return Err(PaymentError::RefundIdUsed);
    }
    if payment.state != State::Paid {
        return Err(PaymentError::WrongState);
    }
    let left = payment.left()?;
    left.checked_sub(new.amount)?;
    let tenant = tx.tenant().0;
    let reserved = sqlx::query(
        "UPDATE payments.attempt SET refund_total = refund_total + $3
         WHERE tenant_id = $1 AND payment_id = $2 AND state = 'paid'
           AND $3 <= amount - refund_total - charged_back",
    )
    .bind(tenant)
    .bind(new.payment)
    .bind(new.amount.minor())
    .execute(tx.conn())
    .await?;
    if reserved.rows_affected() == 0 {
        return Err(PaymentError::TooMuch { left: left.minor() });
    }
    sqlx::query(
        "INSERT INTO payments.refund (tenant_id, refund_id, payment_id, amount, state)
         VALUES ($1, $2, $3, $4, 'queued')",
    )
    .bind(tenant)
    .bind(new.refund)
    .bind(new.payment)
    .bind(new.amount.minor())
    .execute(tx.conn())
    .await?;
    let data = Data::new()
        .id("payment_id", new.payment)
        .id("refund_id", new.refund)
        .maybe_id("staff_id", new.actor)
        .money("amount", new.amount);
    append(tx, Kind::RefundRequested, payment.order, data).await?;

    let outcome = if payment.method.by_hand() {
        finish(tx, new.refund, None).await?
    } else {
        None
    };
    let refund = find(tx, new.refund)
        .await?
        .ok_or(PaymentError::UnknownRefund)?;
    Ok((refund, outcome))
}

/// Returns everything that is left of a payment, because its order cannot be
/// fulfilled: the money came too late. Repeating it changes nothing. `None` if
/// nothing is left to return.
pub async fn refund_unplaceable(
    tx: &mut TenantTx,
    payment: Uuid,
) -> Result<Option<Outcome>, PaymentError> {
    refund_whole(tx, payment).await
}

pub(crate) async fn refund_whole(
    tx: &mut TenantTx,
    payment: Uuid,
) -> Result<Option<Outcome>, PaymentError> {
    let (_, now) = lock(tx, payment).await?;
    if now.state != State::Paid {
        return Err(PaymentError::WrongState);
    }
    let left = now.left()?;
    if left.minor() == 0 {
        return Ok(None);
    }
    // How much was asked for before is part of the id, so that a refund the gateway
    // refused for good can be tried once more under a new id.
    let earlier = refunds(tx, payment).await?.len().to_string();
    let new = NewRefund {
        refund: derived_id(&["unplaceable", &payment.to_string(), &earlier]),
        payment,
        amount: left,
        actor: None,
    };
    Ok(refund(tx, &new).await?.1)
}

/// Locks everything a refund touches.
async fn lock_refund(
    tx: &mut TenantTx,
    refund: Uuid,
) -> Result<(Refund, Payment, bool), PaymentError> {
    let known = find(tx, refund).await?.ok_or(PaymentError::UnknownRefund)?;
    let (bill, payment) = lock(tx, known.payment).await?;
    // The payment's lock covers its refunds; read again what may have changed.
    let known = find(tx, refund).await?.ok_or(PaymentError::UnknownRefund)?;
    let counts = bill.paid_by == Some(payment.id);
    Ok((known, payment, counts))
}

/// Records that the money has gone back.
pub(crate) async fn finish(
    tx: &mut TenantTx,
    refund: Uuid,
    gateway_refund_id: Option<&str>,
) -> Result<Option<Outcome>, PaymentError> {
    let (refund, payment, counts) = lock_refund(tx, refund).await?;
    match refund.state {
        RefundState::Queued | RefundState::Sent => {}
        RefundState::Done => return Ok(None),
        RefundState::Failed => {
            // It was given up, and its amount may have been refunded in another way.
            note_difference(tx, payment.id, "refund", Some(refund.amount.minor())).await?;
            return Ok(None);
        }
    }
    let tenant = tx.tenant().0;
    let changed = sqlx::query(
        "UPDATE payments.refund
         SET state = 'done', gateway_refund_id = COALESCE($3, gateway_refund_id), failure = NULL,
             ended_at = now()
         WHERE tenant_id = $1 AND refund_id = $2 AND state IN ('queued', 'sent')",
    )
    .bind(tenant)
    .bind(refund.id)
    .bind(gateway_refund_id)
    .execute(tx.conn())
    .await?;
    if changed.rows_affected() != 1 {
        return Err(PaymentError::WrongState);
    }
    let total: i64 = sqlx::query_scalar(
        "UPDATE payments.attempt SET refunded = refunded + $3
         WHERE tenant_id = $1 AND payment_id = $2 AND state = 'paid'
         RETURNING refunded",
    )
    .bind(tenant)
    .bind(payment.id)
    .bind(refund.amount.minor())
    .fetch_one(tx.conn())
    .await?;
    ledger::refund(tx, refund.id, &payment, refund.amount).await?;
    let data = Data::new()
        .id("payment_id", payment.id)
        .id("refund_id", refund.id)
        .money("amount", refund.amount);
    append(tx, Kind::RefundDone, payment.order, data).await?;
    if !counts {
        // A second payment for a paid order went back. The order need not know.
        return Ok(None);
    }
    let news = News::Refunded {
        refund: refund.id,
        amount: refund.amount,
        total: Money::new(total, payment.amount.currency()),
        full: total == payment.amount.minor(),
    };
    announce(tx, &payment, news).await.map(Some)
}

/// Records that the gateway will not do it, and frees the amount for another try.
pub(crate) async fn refuse(
    tx: &mut TenantTx,
    refund: Uuid,
    reason: &str,
) -> Result<Option<Outcome>, PaymentError> {
    let (refund, payment, counts) = lock_refund(tx, refund).await?;
    if !matches!(refund.state, RefundState::Queued | RefundState::Sent) {
        return Ok(None);
    }
    let tenant = tx.tenant().0;
    let changed = sqlx::query(
        "UPDATE payments.refund SET state = 'failed', failure = $3, ended_at = now()
         WHERE tenant_id = $1 AND refund_id = $2 AND state IN ('queued', 'sent')",
    )
    .bind(tenant)
    .bind(refund.id)
    .bind(reason)
    .execute(tx.conn())
    .await?;
    if changed.rows_affected() != 1 {
        return Err(PaymentError::WrongState);
    }
    sqlx::query(
        "UPDATE payments.attempt SET refund_total = refund_total - $3
         WHERE tenant_id = $1 AND payment_id = $2",
    )
    .bind(tenant)
    .bind(payment.id)
    .bind(refund.amount.minor())
    .execute(tx.conn())
    .await?;
    let data = Data::new()
        .id("payment_id", payment.id)
        .id("refund_id", refund.id)
        .money("amount", refund.amount);
    append(tx, Kind::RefundFailed, payment.order, data).await?;
    if !counts {
        note_difference(tx, payment.id, "refund", Some(refund.amount.minor())).await?;
        return Ok(None);
    }
    let news = News::RefundFailed {
        refund: refund.id,
        amount: refund.amount,
    };
    announce(tx, &payment, news).await.map(Some)
}

/// A refund to send, or to ask about.
#[derive(Clone, Debug)]
pub struct DueRefund {
    pub refund: Uuid,
    pub amount: Money,
    pub(crate) step: RefundStep,
}

#[derive(Clone, Debug)]
pub(crate) enum RefundStep {
    Test,
    Send {
        credentials: Credentials,
        gateway_payment_id: String,
    },
    Ask {
        credentials: Credentials,
        gateway_refund_id: String,
    },
}

/// Takes up to `limit` refunds that are due. Each is put off at once, by 30 seconds
/// and then twice as long each time up to 6 hours, so another worker leaves it alone
/// and a crash only delays it. Commit, then give each to
/// [`crate::Gateways::refund`].
pub async fn due_refunds(
    tx: &mut TenantTx,
    vault: &TenantVault,
    limit: i64,
) -> Result<Vec<DueRefund>, PaymentError> {
    type Due = (Uuid, i64, String, String, Option<String>, Option<String>);
    let tenant = tx.tenant().0;
    let rows: Vec<Due> = sqlx::query_as(
        "WITH due AS MATERIALIZED (
             SELECT refund_id FROM payments.refund
             WHERE tenant_id = $1 AND state IN ('queued', 'sent') AND next_try_at <= now()
             ORDER BY next_try_at
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         ), taken AS (
             UPDATE payments.refund AS r
             SET tries = r.tries + 1,
                 next_try_at = now() + make_interval(secs => LEAST(21600, 30 * (1 << LEAST(r.tries, 10))))
             FROM due
             WHERE r.tenant_id = $1 AND r.refund_id = due.refund_id
             RETURNING r.refund_id, r.payment_id, r.amount, r.gateway_refund_id
         )
         SELECT t.refund_id, t.amount, a.currency, a.method, a.gateway_payment_id, t.gateway_refund_id
         FROM taken AS t
         JOIN payments.attempt AS a ON a.tenant_id = $1 AND a.payment_id = t.payment_id",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let mut keys = None;
    let mut due = Vec::with_capacity(rows.len());
    for (refund, amount, currency, method, gateway_payment_id, gateway_refund_id) in rows {
        let step = if Method::parse(&method) == Some(Method::Test) {
            RefundStep::Test
        } else {
            let credentials = match &keys {
                Some(known) => known,
                None => keys.insert(credentials(tx, vault).await?),
            }
            .clone();
            match (gateway_refund_id, gateway_payment_id) {
                (Some(gateway_refund_id), _) => RefundStep::Ask {
                    credentials,
                    gateway_refund_id,
                },
                (None, Some(gateway_payment_id)) => RefundStep::Send {
                    credentials,
                    gateway_payment_id,
                },
                (None, None) => return Err(bad_row("a refund without its payment")),
            }
        };
        due.push(DueRefund {
            refund,
            amount: money(amount, &currency)?,
            step,
        });
    }
    Ok(due)
}

/// Records what the gateway said about a refund.
pub async fn refund_answer(
    tx: &mut TenantTx,
    refund: Uuid,
    answer: Result<RefundSeen, GatewayError>,
) -> Result<Option<Outcome>, PaymentError> {
    let (known, payment, _) = lock_refund(tx, refund).await?;
    if !matches!(known.state, RefundState::Queued | RefundState::Sent) {
        return Ok(None);
    }
    let (reason, refused) = match answer {
        Ok(seen) => match seen.status {
            RefundStatus::Done => {
                return finish(tx, refund, Some(&seen.gateway_refund_id)).await;
            }
            RefundStatus::Failed => return refuse(tx, refund, "failed at the gateway").await,
            RefundStatus::Pending => {
                let tenant = tx.tenant().0;
                sqlx::query(
                    "UPDATE payments.refund
                     SET state = 'sent', gateway_refund_id = $3, failure = NULL
                     WHERE tenant_id = $1 AND refund_id = $2 AND state IN ('queued', 'sent')",
                )
                .bind(tenant)
                .bind(refund)
                .bind(seen.gateway_refund_id)
                .execute(tx.conn())
                .await?;
                return Ok(None);
            }
        },
        Err(GatewayError::Refused(reason)) => (reason, true),
        Err(GatewayError::Unclear(reason)) => (reason, false),
    };
    let tenant = tx.tenant().0;
    let (tries, refusals): (i32, i32) = sqlx::query_as(
        "UPDATE payments.refund SET failure = $3, refusals = refusals + $4
         WHERE tenant_id = $1 AND refund_id = $2
         RETURNING tries, refusals",
    )
    .bind(tenant)
    .bind(refund)
    .bind(&reason)
    .bind(i32::from(refused))
    .fetch_one(tx.conn())
    .await?;
    // Once the gateway has accepted a refund, only its own word can fail it.
    if refusals >= MAX_REFUSALS && known.state == RefundState::Queued {
        return refuse(tx, refund, &reason).await;
    }
    if tries >= WORRY_AFTER {
        note_difference(tx, payment.id, "refund", Some(known.amount.minor())).await?;
    }
    Ok(None)
}
