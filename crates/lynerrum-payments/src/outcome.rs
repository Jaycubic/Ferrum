// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use lynerrum_kernel::Money;
use uuid::Uuid;

use crate::{Method, Payment, PaymentError, bad_row, money};

/// Something that happened to the money of an order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Later outcomes have higher numbers.
    pub no: i64,
    pub order: Uuid,
    pub payment: Uuid,
    pub news: News,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    Paid {
        amount: Money,
        method: Method,
    },
    Failed,
    /// The gateway gives no clear answer about it. A person must look.
    Stuck,
    Refunded {
        refund: Uuid,
        amount: Money,
        /// Everything returned so far.
        total: Money,
        /// Nothing is left of what was paid.
        full: bool,
    },
    RefundFailed {
        refund: Uuid,
        amount: Money,
    },
    ChargedBack {
        amount: Money,
    },
}

/// Writes an outcome down, in the transaction that makes it true.
pub(crate) async fn announce(
    tx: &mut TenantTx,
    payment: &Payment,
    news: News,
) -> Result<Outcome, PaymentError> {
    let (kind, refund, amount, total) = match news {
        News::Paid { amount, .. } => ("paid", None, amount.minor(), 0),
        News::Failed => ("failed", None, payment.amount.minor(), 0),
        News::Stuck => ("stuck", None, payment.amount.minor(), 0),
        News::Refunded {
            refund,
            amount,
            total,
            ..
        } => ("refunded", Some(refund), amount.minor(), total.minor()),
        News::RefundFailed { refund, amount } => ("refund_failed", Some(refund), amount.minor(), 0),
        News::ChargedBack { amount } => ("charged_back", None, amount.minor(), 0),
    };
    let tenant = tx.tenant().0;
    let no = sqlx::query_scalar(
        "INSERT INTO payments.outcome
             (tenant_id, order_id, payment_id, kind, refund_id, amount, total)
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING outcome_no",
    )
    .bind(tenant)
    .bind(payment.order)
    .bind(payment.id)
    .bind(kind)
    .bind(refund)
    .bind(amount)
    .bind(total)
    .fetch_one(tx.conn())
    .await?;
    Ok(Outcome {
        no,
        order: payment.order,
        payment: payment.id,
        news,
    })
}

#[derive(sqlx::FromRow)]
struct Row {
    outcome_no: i64,
    order_id: Uuid,
    payment_id: Uuid,
    kind: String,
    refund_id: Option<Uuid>,
    amount: i64,
    total: i64,
    paid: i64,
    currency: String,
    method: String,
}

impl TryFrom<Row> for Outcome {
    type Error = PaymentError;

    fn try_from(row: Row) -> Result<Self, PaymentError> {
        let amount = money(row.amount, &row.currency)?;
        let refund = || row.refund_id.ok_or_else(|| bad_row("an outcome's refund"));
        let news = match row.kind.as_str() {
            "paid" => News::Paid {
                amount,
                method: Method::parse(&row.method).ok_or_else(|| bad_row("payment method"))?,
            },
            "failed" => News::Failed,
            "stuck" => News::Stuck,
            "refunded" => News::Refunded {
                refund: refund()?,
                amount,
                total: money(row.total, &row.currency)?,
                full: row.total == row.paid,
            },
            "refund_failed" => News::RefundFailed {
                refund: refund()?,
                amount,
            },
            "charged_back" => News::ChargedBack { amount },
            _ => return Err(bad_row("an outcome's kind")),
        };
        Ok(Self {
            no: row.outcome_no,
            order: row.order_id,
            payment: row.payment_id,
            news,
        })
    }
}

/// Outcomes that wait for a reaction, at most one for each order: the oldest. They
/// stay locked until the transaction ends. Pass each to [`handle`] and commit; take
/// few at a time, and call again while there are any.
pub async fn pending(tx: &mut TenantTx, limit: i64) -> Result<Vec<Outcome>, PaymentError> {
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT o.outcome_no, o.order_id, o.payment_id, o.kind, o.refund_id, o.amount, o.total,
                a.amount AS paid, a.currency, a.method
         FROM payments.outcome AS o
         JOIN payments.attempt AS a ON a.tenant_id = o.tenant_id AND a.payment_id = o.payment_id
         WHERE o.tenant_id = $1 AND o.handled_at IS NULL AND o.next_try_at <= now()
           AND NOT EXISTS (
               SELECT FROM payments.outcome AS earlier
               WHERE earlier.tenant_id = $1 AND earlier.order_id = o.order_id
                 AND earlier.handled_at IS NULL AND earlier.outcome_no < o.outcome_no
           )
         ORDER BY o.outcome_no
         LIMIT $2
         FOR UPDATE OF o SKIP LOCKED",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter().map(Outcome::try_from).collect()
}

/// How a reaction went.
#[derive(Debug, PartialEq, Eq)]
pub enum Handled<E> {
    Done,
    /// An earlier outcome of the same order waits, so this one does too; or somebody
    /// else has handled it already.
    NotNow,
    /// The reaction was undone, and will be tried again. Everything else in the
    /// transaction still stands.
    Failed(E),
}

/// Runs a reaction to an outcome and marks the outcome as handled, together. Commit
/// afterwards, whatever the answer.
pub async fn handle<E>(
    tx: &mut TenantTx,
    outcome: &Outcome,
    reaction: impl AsyncFnOnce(&mut TenantTx) -> Result<(), E>,
) -> Result<Handled<E>, PaymentError> {
    // Money before orders, always; see `lock_order`.
    crate::lock_order(tx, outcome.order).await?;
    let tenant = tx.tenant().0;
    sqlx::query("SAVEPOINT reaction").execute(tx.conn()).await?;
    let mine = sqlx::query(
        "UPDATE payments.outcome AS o SET handled_at = now()
         WHERE o.tenant_id = $1 AND o.outcome_no = $2 AND o.handled_at IS NULL
           AND NOT EXISTS (
               SELECT FROM payments.outcome AS earlier
               WHERE earlier.tenant_id = $1 AND earlier.order_id = $3
                 AND earlier.handled_at IS NULL AND earlier.outcome_no < $2
           )",
    )
    .bind(tenant)
    .bind(outcome.no)
    .bind(outcome.order)
    .execute(tx.conn())
    .await?;
    if mine.rows_affected() == 0 {
        sqlx::query("RELEASE SAVEPOINT reaction")
            .execute(tx.conn())
            .await?;
        return Ok(Handled::NotNow);
    }
    match reaction(tx).await {
        Ok(()) => {
            sqlx::query("RELEASE SAVEPOINT reaction")
                .execute(tx.conn())
                .await?;
            Ok(Handled::Done)
        }
        Err(error) => {
            sqlx::query("ROLLBACK TO SAVEPOINT reaction")
                .execute(tx.conn())
                .await?;
            // From 15 seconds, twice as long each time, up to an hour.
            sqlx::query(
                "UPDATE payments.outcome
                 SET tries = tries + 1,
                     next_try_at = now() + make_interval(secs => LEAST(3600, 15 * (1 << LEAST(tries, 10))))
                 WHERE tenant_id = $1 AND outcome_no = $2 AND handled_at IS NULL",
            )
            .bind(tenant)
            .bind(outcome.no)
            .execute(tx.conn())
            .await?;
            Ok(Handled::Failed(error))
        }
    }
}
