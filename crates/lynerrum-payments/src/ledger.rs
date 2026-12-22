// SPDX-License-Identifier: AGPL-3.0-only
//! A double-entry ledger that is only ever added to.
//!
//! Debits are positive and credits negative, and the postings of an entry add up to
//! nothing. PostgreSQL checks that in the only function that can write here, and no
//! role may change or delete an entry; a mistake is corrected with a new one. The
//! same cause (order, payment, refund) is written down once, so every function here
//! may be repeated. Each returns `false` if it was written down before.
//!
//! | Entry | Debit | Credit |
//! |---|---|---|
//! | [`sale`] | `receivable` | `sales`, `shipping`, `tax` |
//! | [`sale_returned`] | `returns`, `shipping`, `tax` | `receivable` |
//! | payment | `gateway` or `cash` | `receivable` |
//! | refund | `receivable` | `gateway` or `cash` |
//! | [`credit_payment`] | `cash` | `receivable` |
//! | [`reverse_credit_payment`] | `receivable` | `cash` |
//! | charge-back | `chargebacks` | `gateway` |
//!
//! `receivable` carries the organisation that owes, so [`owed_by`] is the credit an
//! organisation has used. An order that is sold and paid, or cancelled and refunded,
//! leaves nothing there. Money that came for an order that was never sold shows as a
//! negative `receivable` until it is returned.
//!
//! An organisation can pay one order ([`crate::received`]) or an amount towards all
//! it owes ([`credit_payment`]). Each transfer is recorded in one of these ways, and
//! the trade module, which knows the bank's reference, refuses the second.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_journal::{Data, Kind, append};
use lynerrum_kernel::{Currency, Money};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{Payment, PaymentError, bad_row, money};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Account {
    /// Money that a gateway holds for the shop.
    Gateway,
    /// Money in the shop's own hands or bank.
    Cash,
    /// What buyers owe.
    Receivable,
    Sales,
    Shipping,
    /// Tax collected, which belongs to the state.
    Tax,
    Returns,
    Chargebacks,
}

impl Account {
    pub const ALL: [Self; 8] = [
        Self::Gateway,
        Self::Cash,
        Self::Receivable,
        Self::Sales,
        Self::Shipping,
        Self::Tax,
        Self::Returns,
        Self::Chargebacks,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::Cash => "cash",
            Self::Receivable => "receivable",
            Self::Sales => "sales",
            Self::Shipping => "shipping",
            Self::Tax => "tax",
            Self::Returns => "returns",
            Self::Chargebacks => "chargebacks",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == text)
    }
}

struct Entry<'a> {
    kind: &'static str,
    source: Uuid,
    order: Option<Uuid>,
    /// Account, organisation, and amount: positive for a debit.
    postings: &'a [(Account, Option<Uuid>, Money)],
}

async fn post(tx: &mut TenantTx, entry: Entry<'_>) -> Result<bool, PaymentError> {
    let mut accounts = Vec::new();
    let mut parties = Vec::new();
    let mut amounts = Vec::new();
    let currency = entry.postings.first().ok_or(PaymentError::BadAmount)?;
    let currency = currency.2.currency();
    let mut sum = Money::new(0, currency);
    for (account, party, amount) in entry.postings {
        // Also refuses a mix of currencies.
        sum = sum.checked_add(*amount)?;
        if amount.minor() != 0 {
            accounts.push(account.as_str());
            parties.push(*party);
            amounts.push(amount.minor());
        }
    }
    if sum.minor() != 0 {
        return Err(PaymentError::DoesNotAddUp);
    }
    Ok(
        sqlx::query_scalar("SELECT payments.post($1, $2, $3, $4, $5, $6, $7)")
            .bind(entry.kind)
            .bind(entry.source)
            .bind(entry.order)
            .bind(currency.code())
            .bind(accounts)
            .bind(parties)
            .bind(amounts)
            .fetch_one(tx.conn())
            .await?,
    )
}

fn negative(amount: Money) -> Result<Money, PaymentError> {
    Ok(Money::new(0, amount.currency()).checked_sub(amount)?)
}

/// What was sold, or came back. `total` must be the sum of the other three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Goods {
    pub order: Uuid,
    /// The organisation that owes, for a sale on account.
    pub party: Option<Uuid>,
    /// Goods after discounts and without tax.
    pub net: Money,
    /// Without tax.
    pub shipping: Money,
    pub tax: Money,
    pub total: Money,
}

impl Goods {
    fn check(&self) -> Result<(), PaymentError> {
        let sum = self
            .net
            .checked_add(self.shipping)?
            .checked_add(self.tax)?
            .checked_sub(self.total)?;
        if self.total.minor() <= 0
            || [self.net, self.shipping, self.tax]
                .iter()
                .any(|m| m.minor() < 0)
        {
            return Err(PaymentError::BadAmount);
        }
        if sum.minor() == 0 {
            Ok(())
        } else {
            Err(PaymentError::DoesNotAddUp)
        }
    }
}

/// Records a sale, on account or not. Call it once for an order, when it is sure:
/// when it is paid, or when an order on credit or cash on delivery is accepted.
pub async fn sale(tx: &mut TenantTx, goods: &Goods) -> Result<bool, PaymentError> {
    goods.check()?;
    let entry = Entry {
        kind: "sale",
        source: goods.order,
        order: Some(goods.order),
        postings: &[
            (Account::Receivable, goods.party, goods.total),
            (Account::Sales, None, negative(goods.net)?),
            (Account::Shipping, None, negative(goods.shipping)?),
            (Account::Tax, None, negative(goods.tax)?),
        ],
    };
    post(tx, entry).await
}

/// Records goods that came back, or a cancelled sale: a credit note. `source` is the
/// return, or the order when all of it is cancelled. This moves no money; see
/// [`crate::refund`].
pub async fn sale_returned(
    tx: &mut TenantTx,
    source: Uuid,
    goods: &Goods,
) -> Result<bool, PaymentError> {
    goods.check()?;
    let entry = Entry {
        kind: "sale_returned",
        source,
        order: Some(goods.order),
        postings: &[
            (Account::Returns, None, goods.net),
            (Account::Shipping, None, goods.shipping),
            (Account::Tax, None, goods.tax),
            (Account::Receivable, goods.party, negative(goods.total)?),
        ],
    };
    post(tx, entry).await
}

pub(crate) async fn payment(
    tx: &mut TenantTx,
    payment: Uuid,
    order: Uuid,
    party: Option<Uuid>,
    to: Account,
    amount: Money,
) -> Result<bool, PaymentError> {
    let entry = Entry {
        kind: "payment",
        source: payment,
        order: Some(order),
        postings: &[
            (to, None, amount),
            (Account::Receivable, party, negative(amount)?),
        ],
    };
    post(tx, entry).await
}

pub(crate) async fn refund(
    tx: &mut TenantTx,
    refund: Uuid,
    payment: &Payment,
    amount: Money,
) -> Result<bool, PaymentError> {
    let party = party_of(tx, payment.order).await?;
    let entry = Entry {
        kind: "refund",
        source: refund,
        order: Some(payment.order),
        postings: &[
            (Account::Receivable, party, amount),
            (payment.method.account(), None, negative(amount)?),
        ],
    };
    post(tx, entry).await
}

async fn party_of(tx: &mut TenantTx, order: Uuid) -> Result<Option<Uuid>, PaymentError> {
    let tenant = tx.tenant().0;
    Ok(
        sqlx::query_scalar(
            "SELECT party FROM payments.bill WHERE tenant_id = $1 AND order_id = $2",
        )
        .bind(tenant)
        .bind(order)
        .fetch_one(tx.conn())
        .await?,
    )
}

pub(crate) async fn charge_back(
    tx: &mut TenantTx,
    source: Uuid,
    payment: &Payment,
    amount: Money,
) -> Result<bool, PaymentError> {
    let entry = Entry {
        kind: "charge_back",
        source,
        order: Some(payment.order),
        postings: &[
            (Account::Chargebacks, None, amount),
            (payment.method.account(), None, negative(amount)?),
        ],
    };
    post(tx, entry).await
}

/// Records money that an organisation paid towards all it owes. `source` is the
/// caller's id for this transfer.
pub async fn credit_payment(
    tx: &mut TenantTx,
    source: Uuid,
    party: Uuid,
    amount: Money,
) -> Result<bool, PaymentError> {
    if amount.minor() <= 0 {
        return Err(PaymentError::BadAmount);
    }
    let entry = Entry {
        kind: "credit_payment",
        source,
        order: None,
        postings: &[
            (Account::Cash, None, amount),
            (Account::Receivable, Some(party), negative(amount)?),
        ],
    };
    let new = post(tx, entry).await?;
    if new {
        let data = Data::new()
            .id("transfer_id", source)
            .money("amount", amount);
        append(tx, Kind::CreditPaid, party, data).await?;
    }
    Ok(new)
}

/// Takes back what [`credit_payment`] wrote down with the same `source`, because it
/// was a mistake. The first entry stays. The caller knows its `party` and `amount`.
pub async fn reverse_credit_payment(
    tx: &mut TenantTx,
    source: Uuid,
    party: Uuid,
    amount: Money,
) -> Result<bool, PaymentError> {
    if amount.minor() <= 0 {
        return Err(PaymentError::BadAmount);
    }
    let entry = Entry {
        kind: "credit_payment_reversed",
        source,
        order: None,
        postings: &[
            (Account::Receivable, Some(party), amount),
            (Account::Cash, None, negative(amount)?),
        ],
    };
    let new = post(tx, entry).await?;
    if new {
        let data = Data::new()
            .id("transfer_id", source)
            .money("amount", amount);
        append(tx, Kind::CreditReversed, party, data).await?;
    }
    Ok(new)
}

/// What each account holds: debits less credits. Accounts never used are left out.
pub async fn balances(tx: &mut TenantTx) -> Result<Vec<(Account, Money)>, PaymentError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT p.account, e.currency, sum(p.amount)::bigint
         FROM payments.posting AS p
         JOIN payments.entry AS e ON e.tenant_id = p.tenant_id AND e.entry_id = p.entry_id
         WHERE p.tenant_id = $1
         GROUP BY p.account, e.currency
         ORDER BY p.account, e.currency",
    )
    .bind(tenant)
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter()
        .map(|(account, currency, amount)| {
            let account = Account::parse(&account).ok_or_else(|| bad_row("ledger account"))?;
            Ok((account, money(amount, &currency)?))
        })
        .collect()
}

/// What an organisation owes now. To enforce a credit limit, first lock the
/// organisation, so that two orders cannot both use the last of it.
pub async fn owed_by(
    tx: &mut TenantTx,
    party: Uuid,
    currency: Currency,
) -> Result<Money, PaymentError> {
    let tenant = tx.tenant().0;
    let owed: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(p.amount), 0)::bigint
         FROM payments.posting AS p
         JOIN payments.entry AS e ON e.tenant_id = p.tenant_id AND e.entry_id = p.entry_id
         WHERE p.tenant_id = $1 AND p.party = $2 AND p.account = 'receivable' AND e.currency = $3",
    )
    .bind(tenant)
    .bind(party)
    .bind(currency.code())
    .fetch_one(tx.conn())
    .await?;
    Ok(Money::new(owed, currency))
}

/// What these organisations have used of their credit: sales on account, less what
/// came back and what was paid. Organisations that never bought are left out.
///
/// Orders paid in another way do not count. Money that came for one of them and must
/// go back would otherwise look like credit to spend.
///
/// To enforce a limit, first lock the organisation, as for [`owed_by`].
pub async fn on_account(
    tx: &mut TenantTx,
    parties: &[Uuid],
    currency: Currency,
) -> Result<BTreeMap<Uuid, Money>, PaymentError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT p.party, sum(p.amount)::bigint
         FROM payments.posting AS p
         JOIN payments.entry AS e ON e.tenant_id = $1 AND e.entry_id = p.entry_id
         WHERE p.tenant_id = $1 AND p.party = ANY ($2) AND p.account = 'receivable'
           AND e.currency = $3
           AND (e.kind IN ('credit_payment', 'credit_payment_reversed') OR EXISTS (
               SELECT 1 FROM payments.attempt AS a
               WHERE a.tenant_id = $1 AND a.order_id = e.order_id AND a.method = 'credit'))
         GROUP BY p.party",
    )
    .bind(tenant)
    .bind(parties)
    .bind(currency.code())
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(party, used)| (party, Money::new(used, currency)))
        .collect())
}

/// When what an organisation owes just before `to` must be paid: each order
/// `terms_days` after the day it was sold, in `zone`. Money that is not for one order
/// pays the oldest first. The amounts add up to what is owed, or to nothing when the
/// organisation has paid ahead.
pub async fn due(
    tx: &mut TenantTx,
    party: Uuid,
    currency: Currency,
    to: OffsetDateTime,
    zone: &str,
    terms_days: i32,
) -> Result<Vec<(Date, Money)>, PaymentError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Date, i64)> = sqlx::query_as(
        "WITH one AS (
             SELECT e.order_id, sum(p.amount) AS amount,
                    COALESCE(min(e.at) FILTER (WHERE e.kind = 'sale'), min(e.at)) AS sold_at
             FROM payments.posting AS p
             JOIN payments.entry AS e ON e.tenant_id = $1 AND e.entry_id = p.entry_id
             WHERE p.tenant_id = $1 AND p.party = $2 AND p.account = 'receivable'
               AND e.currency = $3 AND e.at < $4
             GROUP BY e.order_id
         ),
         paid AS (SELECT COALESCE(-sum(amount) FILTER (WHERE amount < 0), 0) AS amount FROM one),
         owed AS (
             SELECT (sold_at AT TIME ZONE $5)::date + $6 AS day, amount,
                    sum(amount) OVER (ORDER BY sold_at, order_id) AS up_to
             FROM one WHERE amount > 0
         )
         SELECT owed.day, sum(LEAST(owed.amount, owed.up_to - paid.amount))::bigint
         FROM owed CROSS JOIN paid
         WHERE owed.up_to > paid.amount
         GROUP BY owed.day ORDER BY owed.day",
    )
    .bind(tenant)
    .bind(party)
    .bind(currency.code())
    .bind(to)
    .bind(zone)
    .bind(terms_days)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(day, amount)| (day, Money::new(amount, currency)))
        .collect())
}

/// What is still open on one order: positive if the buyer owes, negative if money
/// must go back.
pub async fn open_on_order(
    tx: &mut TenantTx,
    order: Uuid,
    currency: Currency,
) -> Result<Money, PaymentError> {
    let tenant = tx.tenant().0;
    let open: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(p.amount), 0)::bigint
         FROM payments.entry AS e
         JOIN payments.posting AS p ON p.tenant_id = e.tenant_id AND p.entry_id = e.entry_id
         WHERE e.tenant_id = $1 AND e.order_id = $2 AND e.currency = $3
           AND p.account = 'receivable'",
    )
    .bind(tenant)
    .bind(order)
    .bind(currency.code())
    .fetch_one(tx.conn())
    .await?;
    Ok(Money::new(open, currency))
}

/// One line of an organisation's statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementLine {
    pub at: OffsetDateTime,
    /// `sale`, `sale_returned`, `payment`, `refund`, `credit_payment` or
    /// `credit_payment_reversed`.
    pub kind: String,
    /// The order, payment, refund, return or transfer behind it.
    pub source: Uuid,
    pub order: Option<Uuid>,
    /// Positive when it adds to what is owed.
    pub amount: Money,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    /// Owed just before `from`.
    pub opening: Money,
    pub lines: Vec<StatementLine>,
    /// Owed just before `to`: `opening` and all lines together.
    pub closing: Money,
}

/// The most lines a statement may have.
pub const MAX_STATEMENT: usize = 5_000;

/// What an organisation bought and paid from `from` until just before `to`.
/// [`PaymentError::TooLong`] if there are more than [`MAX_STATEMENT`] lines: ask
/// for a shorter time.
pub async fn statement(
    tx: &mut TenantTx,
    party: Uuid,
    currency: Currency,
    from: OffsetDateTime,
    to: OffsetDateTime,
) -> Result<Statement, PaymentError> {
    let tenant = tx.tenant().0;
    let opening: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(p.amount), 0)::bigint
         FROM payments.posting AS p
         JOIN payments.entry AS e ON e.tenant_id = p.tenant_id AND e.entry_id = p.entry_id
         WHERE p.tenant_id = $1 AND p.party = $2 AND p.account = 'receivable' AND e.currency = $3
           AND e.at < $4",
    )
    .bind(tenant)
    .bind(party)
    .bind(currency.code())
    .bind(from)
    .fetch_one(tx.conn())
    .await?;
    let rows: Vec<(OffsetDateTime, String, Uuid, Option<Uuid>, i64)> = sqlx::query_as(
        "SELECT e.at, e.kind, e.source_id, e.order_id, p.amount
         FROM payments.posting AS p
         JOIN payments.entry AS e ON e.tenant_id = p.tenant_id AND e.entry_id = p.entry_id
         WHERE p.tenant_id = $1 AND p.party = $2 AND p.account = 'receivable' AND e.currency = $3
           AND e.at >= $4 AND e.at < $5
         ORDER BY e.at, e.entry_id
         LIMIT $6",
    )
    .bind(tenant)
    .bind(party)
    .bind(currency.code())
    .bind(from)
    .bind(to)
    .bind(i64::try_from(MAX_STATEMENT + 1).unwrap_or(i64::MAX))
    .fetch_all(tx.conn())
    .await?;
    if rows.len() > MAX_STATEMENT {
        return Err(PaymentError::TooLong);
    }
    let opening = Money::new(opening, currency);
    let mut closing = opening;
    let mut lines = Vec::with_capacity(rows.len());
    for (at, kind, source, order, amount) in rows {
        let amount = Money::new(amount, currency);
        closing = closing.checked_add(amount)?;
        lines.push(StatementLine {
            at,
            kind,
            source,
            order,
            amount,
        });
    }
    Ok(Statement {
        opening,
        lines,
        closing,
    })
}
