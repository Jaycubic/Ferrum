// SPDX-License-Identifier: AGPL-3.0-only
//! Money received towards an account, and the statement of it.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_identity::CustomerId;
use lynerrum_kernel::{Currency, Money};
use lynerrum_orders::OrderError;
use lynerrum_payments::{Method, ledger};
use lynerrum_storefront::{TIME_ZONE, day_start};
use lynerrum_vault::Vault;
use serde::Serialize;
use time::{Date, OffsetDateTime};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::member::Acting;
use crate::organisation::Head;
use crate::{Organisation, TradeError, organisation};

/// The most days in one statement.
pub const MAX_DAYS: i64 = 366;

const REASON: &str = "trade.payment.reversal";
/// Sealed columns of this module that hold no secret, with the purpose of each.
pub(crate) const READABLE: (&str, &str, &str) = ("trade.payment", "reversal_reason_sealed", REASON);

fn clean(reference: &str) -> Result<&str, TradeError> {
    let reference = reference.trim();
    if (1..=100).contains(&reference.chars().count()) && !reference.chars().any(char::is_control) {
        Ok(reference)
    } else {
        Err(TradeError::Invalid(
            "`reference` must have 1 to 100 characters on one line",
        ))
    }
}

/// Writes a transfer down. The organisation must be locked.
async fn write(
    tx: &mut TenantTx,
    organisation: Uuid,
    order: Option<Uuid>,
    amount: Money,
    reference: &str,
    actor: &str,
) -> Result<Uuid, TradeError> {
    let tenant = tx.tenant().0;
    let payment = Uuid::now_v7();
    // Refused by the reference, whether it was for one order or for everything.
    let added = sqlx::query(
        "INSERT INTO trade.payment
             (tenant_id, payment_id, organisation_id, amount, currency, reference, order_id,
              recorded_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(payment)
    .bind(organisation)
    .bind(amount.minor())
    .bind(amount.currency().code())
    .bind(reference)
    .bind(order)
    .bind(actor)
    .execute(tx.conn())
    .await?;
    if added.rows_affected() == 1 {
        Ok(payment)
    } else {
        Err(TradeError::ReferenceUsed)
    }
}

/// Records the money for one order that was sold on account or for cash on delivery.
/// An order of an organisation on account needs the bank's `reference`, so that the
/// same transfer cannot count here and in [`receive`]. Repeating it with the same
/// reference changes nothing.
pub async fn receive_for_order(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    reference: Option<&str>,
    actor: &str,
) -> Result<(), TradeError> {
    let brief = lynerrum_orders::brief(tx, order)
        .await?
        .ok_or(TradeError::NotFound)?;
    let organisation = brief
        .organisation
        .filter(|_| brief.method == Method::Credit);
    let Some(id) = organisation else {
        if reference.is_some() {
            return Err(TradeError::Invalid(
                "`reference` is only for an order that an organisation bought on account",
            ));
        }
        lynerrum_orders::payment_received(tx, vault, order).await?;
        return Ok(());
    };
    let reference = clean(reference.ok_or(TradeError::Invalid(
        "`reference` is needed: what the bank calls the transfer",
    ))?)?;
    Head::lock(tx, id).await?;
    let tenant = tx.tenant().0;
    let before: Option<bool> = sqlx::query_scalar(
        "SELECT upper(regexp_replace(reference, '\\s', '', 'g'))
                = upper(regexp_replace($3, '\\s', '', 'g'))
         FROM trade.payment WHERE tenant_id = $1 AND order_id = $2",
    )
    .bind(tenant)
    .bind(order)
    .bind(reference)
    .fetch_optional(tx.conn())
    .await?;
    if before == Some(true) {
        return Ok(());
    }
    let paid = || TradeError::Order(OrderError::WrongState("this order is paid already"));
    if before.is_some() {
        return Err(paid());
    }
    write(tx, id, Some(order), brief.total, reference, actor).await?;
    if lynerrum_orders::payment_received(tx, vault, order).await? {
        Ok(())
    } else {
        Err(paid())
    }
}

/// Records a transfer that pays towards everything an organisation owes. A
/// `reference` counts once for each organisation, here and in [`receive_for_order`]
/// together.
pub async fn receive(
    tx: &mut TenantTx,
    vault: &Vault,
    id: Uuid,
    amount: Money,
    reference: &str,
    actor: &str,
) -> Result<Organisation, TradeError> {
    let reference = clean(reference)?;
    let head = Head::lock(tx, id).await?;
    if amount.currency() != head.currency()? || amount.minor() <= 0 {
        return Err(TradeError::Invalid(
            "`amount` must be above 0, in the organisation's currency",
        ));
    }
    let payment = write(tx, id, None, amount, reference, actor).await?;
    if !ledger::credit_payment(tx, payment, id, amount).await? {
        return Err(TradeError::Broken("a new payment is in the ledger already"));
    }
    organisation(tx, vault, id).await
}

/// Takes back a payment that was typed wrongly. Nothing is edited: a second entry in
/// the ledger undoes the first, and both stay on the statement. Afterwards the same
/// reference can be recorded again, with the right amount.
pub async fn reverse(
    tx: &mut TenantTx,
    vault: &Vault,
    id: Uuid,
    payment: Uuid,
    reason: &str,
    actor: &str,
) -> Result<Organisation, TradeError> {
    let reason = reason.trim();
    let odd = |c: char| c.is_control() && c != '\n';
    if !(1..=1_000).contains(&reason.chars().count()) || reason.chars().any(odd) {
        return Err(TradeError::Invalid(
            "`reason` must have 1 to 1,000 characters",
        ));
    }
    Head::lock(tx, id).await?;
    let tenant = tx.tenant();
    let row: Option<(i64, String, bool, bool)> = sqlx::query_as(
        "SELECT amount, currency, order_id IS NOT NULL, reversed_at IS NOT NULL
         FROM trade.payment
         WHERE tenant_id = $1 AND organisation_id = $2 AND payment_id = $3",
    )
    .bind(tenant.0)
    .bind(id)
    .bind(payment)
    .fetch_optional(tx.conn())
    .await?;
    let (amount, currency, for_order, reversed) = row.ok_or(TradeError::NotFound)?;
    if for_order {
        return Err(TradeError::PaidAnOrder);
    }
    if reversed {
        return Err(TradeError::Reversed);
    }
    let amount = Money::new(amount, Currency::parse(&currency)?);
    sqlx::query(
        "UPDATE trade.payment
         SET reversed_at = now(), reversed_by = $3, reversal_reason_sealed = $4
         WHERE tenant_id = $1 AND payment_id = $2",
    )
    .bind(tenant.0)
    .bind(payment)
    .bind(actor)
    .bind(vault.tenant(tenant).seal(REASON, reason.as_bytes())?)
    .execute(tx.conn())
    .await?;
    if !ledger::reverse_credit_payment(tx, payment, id, amount).await? {
        return Err(TradeError::Broken(
            "a payment was reversed in the ledger already",
        ));
    }
    organisation(tx, vault, id).await
}

/// A transfer that was recorded.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = OrganisationPayment)]
pub struct Transfer {
    pub id: Uuid,
    pub amount: Money,
    pub reference: String,
    /// The one order that it paid. Null: it counts towards everything.
    #[schema(required)]
    pub order_id: Option<Uuid>,
    /// Such as `staff:<id>`.
    pub recorded_by: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
    #[schema(required)]
    pub reversed: Option<Reversal>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = PaymentReversal)]
pub struct Reversal {
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub at: OffsetDateTime,
    pub by: String,
    pub reason: String,
}

#[derive(sqlx::FromRow)]
struct TransferRow {
    payment_id: Uuid,
    amount: i64,
    currency: String,
    reference: String,
    order_id: Option<Uuid>,
    recorded_by: String,
    created_at: OffsetDateTime,
    reversed_at: Option<OffsetDateTime>,
    reversed_by: Option<String>,
    reversal_reason_sealed: Option<Vec<u8>>,
}

/// What an organisation has paid, the newest first.
pub async fn received(
    tx: &mut TenantTx,
    vault: &Vault,
    id: Uuid,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Transfer>, TradeError> {
    Head::read(tx, id).await?;
    let tenant = tx.tenant();
    let rows: Vec<TransferRow> = sqlx::query_as(
        "SELECT payment_id, amount, currency, reference, order_id, recorded_by, created_at,
                reversed_at, reversed_by, reversal_reason_sealed
         FROM trade.payment
         WHERE tenant_id = $1 AND organisation_id = $2 AND ($3::uuid IS NULL OR payment_id < $3)
         ORDER BY payment_id DESC LIMIT $4",
    )
    .bind(tenant.0)
    .bind(id)
    .bind(after)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let own = vault.tenant(tenant);
    rows.into_iter()
        .map(|row| {
            let reversed = match (row.reversed_at, row.reversed_by, row.reversal_reason_sealed) {
                (Some(at), Some(by), Some(sealed)) => Some(Reversal {
                    at,
                    by,
                    reason: String::from_utf8(own.open(REASON, &sealed)?)
                        .map_err(|_| TradeError::Broken("a reason"))?,
                }),
                _ => None,
            };
            Ok(Transfer {
                id: row.payment_id,
                amount: Money::new(row.amount, Currency::parse(&row.currency)?),
                reference: row.reference,
                order_id: row.order_id,
                recorded_by: row.recorded_by,
                created_at: row.created_at,
                reversed,
            })
        })
        .collect()
}

/// One line of a statement. Exactly one of `debit` and `credit` is there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = StatementEntry)]
pub struct Entry {
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub at: OffsetDateTime,
    pub text: String,
    /// Adds to what is owed.
    #[schema(required)]
    pub debit: Option<Money>,
    #[schema(required)]
    pub credit: Option<Money>,
    /// Owed after this line. Below zero if the organisation has paid ahead.
    pub balance: Money,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Due {
    pub date: Date,
    pub amount: Money,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    /// Owed when the first day began.
    pub opening: Money,
    pub entries: Vec<Entry>,
    /// Owed when the last day ended.
    pub closing: Money,
    /// When `closing` must be paid. The amounts add up to it.
    pub due: Vec<Due>,
}

/// What the organisation of `who` bought and paid from `from` to `to`, both days
/// included. It is read from the ledger, so it cannot disagree with it.
pub async fn statement(
    tx: &mut TenantTx,
    who: CustomerId,
    from: Date,
    to: Date,
) -> Result<Statement, TradeError> {
    let days = (to - from).whole_days();
    if !(0..MAX_DAYS).contains(&days) {
        return Err(TradeError::Invalid(
            "`from` must not be after `to`, and at most 366 days are shown at once",
        ));
    }
    let end = to
        .next_day()
        .ok_or(TradeError::Invalid("`to` is too far in the future"))?;
    let head = Acting::read(tx, who).await?.organisation;
    let id = head.organisation_id;
    let currency = head.currency()?;
    let (start, end) = (day_start(from), day_start(end));
    let ledger::Statement {
        opening,
        lines,
        closing,
    } = ledger::statement(tx, id, currency, start, end).await?;

    let orders: Vec<Uuid> = lines.iter().filter_map(|line| line.order).collect();
    let orders = lynerrum_orders::references(tx, &orders).await?;
    let sources: Vec<Uuid> = lines
        .iter()
        .filter(|line| line.order.is_none())
        .map(|line| line.source)
        .collect();
    let transfers = transfers(tx, &sources).await?;
    let mut balance = opening;
    let mut entries = Vec::with_capacity(lines.len());
    for line in lines {
        balance = balance.checked_add(line.amount)?;
        let order = line.order.and_then(|id| orders.get(&id));
        let number = order.map_or("", |order| order.number.as_str());
        let mut text = match line.kind.as_str() {
            "sale" => format!("Order {number}"),
            "sale_returned" => format!("Credit note for order {number}"),
            "payment" => format!("Payment for order {number}"),
            "refund" => format!("Refund for order {number}"),
            "credit_payment_reversed" => match transfers.get(&line.source) {
                Some(reference) => format!("Payment taken back, {reference}"),
                None => "Payment taken back".to_owned(),
            },
            _ => match transfers.get(&line.source) {
                Some(reference) => format!("Payment received, {reference}"),
                None => "Payment received".to_owned(),
            },
        };
        if line.kind == "sale"
            && let Some(po) = order.and_then(|order| order.po_number.as_deref())
        {
            text.push_str(", your reference ");
            text.push_str(po);
        }
        let nothing = Money::new(0, currency);
        let owes = line.amount.minor() > 0;
        entries.push(Entry {
            at: line.at,
            text,
            debit: owes.then_some(line.amount),
            credit: (!owes)
                .then(|| nothing.checked_sub(line.amount))
                .transpose()?,
            balance,
        });
    }
    let due = ledger::due(tx, id, currency, end, TIME_ZONE, head.terms_days)
        .await?
        .into_iter()
        .map(|(date, amount)| Due { date, amount })
        .collect();
    Ok(Statement {
        opening,
        entries,
        closing,
        due,
    })
}

async fn transfers(tx: &mut TenantTx, ids: &[Uuid]) -> Result<BTreeMap<Uuid, String>, TradeError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT payment_id, reference FROM trade.payment
         WHERE tenant_id = $1 AND payment_id = ANY ($2)",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().collect())
}
