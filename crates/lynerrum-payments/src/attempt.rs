// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use lynerrum_journal::{Data, Kind, append};
use lynerrum_kernel::Money;
use lynerrum_vault::TenantVault;
use ring::hmac;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::check::note_difference;
use crate::gateway::{OpenOrder, is_gateway_id};
use crate::ledger::{self, Account};
use crate::outcome::{News, Outcome, announce};
use crate::refund::refund_whole;
use crate::settings::{credentials, is_enabled};
use crate::{PaymentError, bad_row, money};

/// The first question to the gateway about a payment, if it says nothing itself.
const FIRST_CHECK_SECONDS: i32 = 60;

/// A way to pay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method {
    /// Pretends. Only for shops that switched it on.
    Test,
    Razorpay,
    /// Cash on delivery.
    Cod,
    /// On account, for organisations.
    Credit,
}

impl Method {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Razorpay => "razorpay",
            Self::Cod => "cod",
            Self::Credit => "credit",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Test, Self::Razorpay, Self::Cod, Self::Credit]
            .into_iter()
            .find(|m| m.as_str() == text)
    }

    /// Where the money is once it is paid.
    pub(crate) fn account(self) -> Account {
        match self {
            Self::Test | Self::Razorpay => Account::Gateway,
            Self::Cod | Self::Credit => Account::Cash,
        }
    }

    /// Money that people hand over, so no gateway knows of it.
    pub(crate) fn by_hand(self) -> bool {
        matches!(self, Self::Cod | Self::Credit)
    }
}

/// See the picture in the crate documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Starting,
    Pending,
    Paid,
    Failed,
    Abandoned,
    Stuck,
}

impl State {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Pending => "pending",
            Self::Paid => "paid",
            Self::Failed => "failed",
            Self::Abandoned => "abandoned",
            Self::Stuck => "stuck",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Starting,
            Self::Pending,
            Self::Paid,
            Self::Failed,
            Self::Abandoned,
            Self::Stuck,
        ]
        .into_iter()
        .find(|s| s.as_str() == text)
    }

    pub(crate) fn is_open(self) -> bool {
        matches!(self, Self::Starting | Self::Pending)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewPayment {
    /// Chosen by the caller, as a UUID of version 7. Repeating a call is harmless.
    pub payment: Uuid,
    pub order: Uuid,
    /// The organisation that owes the money, for orders on account.
    pub party: Option<Uuid>,
    pub method: Method,
    pub amount: Money,
}

/// What has to happen before the buyer can pay.
#[derive(Clone, Debug)]
pub enum Next {
    /// Nothing: the money comes later, or has come.
    Nothing,
    /// Commit, call [`crate::Gateways::open`], then [`opened`].
    Open(OpenOrder),
    /// The browser opens Razorpay's window with these.
    Razorpay {
        key_id: String,
        gateway_order_id: String,
        amount: Money,
    },
    /// The browser shows the page of the test gateway.
    Test,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payment {
    pub id: Uuid,
    pub order: Uuid,
    pub method: Method,
    pub state: State,
    pub amount: Money,
    /// Returned to the buyer.
    pub refunded: Money,
    /// Asked for, and not refused. At least `refunded`.
    pub refund_total: Money,
    /// Taken back by the buyer's bank.
    pub charged_back: Money,
    pub gateway_order_id: Option<String>,
    pub gateway_payment_id: Option<String>,
    pub failure: Option<String>,
    pub created_at: OffsetDateTime,
    pub settled_at: Option<OffsetDateTime>,
}

impl Payment {
    /// What can still be refunded: neither asked for before nor taken by the bank.
    pub fn left(&self) -> Result<Money, PaymentError> {
        let gone = self.refund_total.checked_add(self.charged_back)?;
        let left = self.amount.checked_sub(gone)?;
        Ok(Money::new(left.minor().max(0), left.currency()))
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    payment_id: Uuid,
    order_id: Uuid,
    method: String,
    state: String,
    amount: i64,
    currency: String,
    refunded: i64,
    refund_total: i64,
    charged_back: i64,
    gateway_order_id: Option<String>,
    gateway_payment_id: Option<String>,
    failure: Option<String>,
    created_at: OffsetDateTime,
    settled_at: Option<OffsetDateTime>,
}

impl TryFrom<Row> for Payment {
    type Error = PaymentError;

    fn try_from(row: Row) -> Result<Self, PaymentError> {
        let amount = money(row.amount, &row.currency)?;
        Ok(Self {
            id: row.payment_id,
            order: row.order_id,
            method: Method::parse(&row.method).ok_or_else(|| bad_row("payment method"))?,
            state: State::parse(&row.state).ok_or_else(|| bad_row("payment state"))?,
            amount,
            refunded: Money::new(row.refunded, amount.currency()),
            refund_total: Money::new(row.refund_total, amount.currency()),
            charged_back: Money::new(row.charged_back, amount.currency()),
            gateway_order_id: row.gateway_order_id,
            gateway_payment_id: row.gateway_payment_id,
            failure: row.failure,
            created_at: row.created_at,
            settled_at: row.settled_at,
        })
    }
}

/// An order's bill, locked.
pub(crate) struct Bill {
    amount: i64,
    currency: String,
    pub party: Option<Uuid>,
    pub paid_by: Option<Uuid>,
}

async fn lock_bill(tx: &mut TenantTx, order: Uuid) -> Result<Bill, PaymentError> {
    let tenant = tx.tenant().0;
    let (amount, currency, party, paid_by) = sqlx::query_as(
        "SELECT amount, currency, party, paid_by FROM payments.bill
         WHERE tenant_id = $1 AND order_id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(order)
    .fetch_one(tx.conn())
    .await?;
    Ok(Bill {
        amount,
        currency,
        party,
        paid_by,
    })
}

/// Locks the money of an order. Whoever locks an order's own row and also calls this
/// crate must lock the money first, because a gateway's message does so too, and two
/// orders of locking make deadlocks. Harmless if nothing is owed yet.
pub async fn lock_order(tx: &mut TenantTx, order: Uuid) -> Result<(), PaymentError> {
    let tenant = tx.tenant().0;
    sqlx::query("SELECT 1 FROM payments.bill WHERE tenant_id = $1 AND order_id = $2 FOR UPDATE")
        .bind(tenant)
        .bind(order)
        .execute(tx.conn())
        .await?;
    Ok(())
}

/// One payment, as it is now.
pub async fn find(tx: &mut TenantTx, payment: Uuid) -> Result<Payment, PaymentError> {
    let tenant = tx.tenant().0;
    let row: Option<Row> = sqlx::query_as(
        "SELECT payment_id, order_id, method, state, amount, currency, refunded, refund_total,
                charged_back, gateway_order_id, gateway_payment_id, failure, created_at, settled_at
         FROM payments.attempt WHERE tenant_id = $1 AND payment_id = $2",
    )
    .bind(tenant)
    .bind(payment)
    .fetch_optional(tx.conn())
    .await?;
    row.ok_or(PaymentError::UnknownPayment)?.try_into()
}

/// The newest payments first, those before `before` if given, of one order or in one
/// state if given.
pub async fn list(
    tx: &mut TenantTx,
    order: Option<Uuid>,
    state: Option<State>,
    before: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Payment>, PaymentError> {
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT payment_id, order_id, method, state, amount, currency, refunded, refund_total,
                charged_back, gateway_order_id, gateway_payment_id, failure, created_at, settled_at
         FROM payments.attempt
         WHERE tenant_id = $1 AND ($2::uuid IS NULL OR order_id = $2)
           AND ($3::text IS NULL OR state = $3) AND ($4::uuid IS NULL OR payment_id < $4)
         ORDER BY payment_id DESC
         LIMIT $5",
    )
    .bind(tenant)
    .bind(order)
    .bind(state.map(State::as_str))
    .bind(before)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter().map(Payment::try_from).collect()
}

/// Locks the bill and then the payment, as everything that changes money does.
pub(crate) async fn lock(
    tx: &mut TenantTx,
    payment: Uuid,
) -> Result<(Bill, Payment), PaymentError> {
    let order = find(tx, payment).await?.order;
    let bill = lock_bill(tx, order).await?;
    let tenant = tx.tenant().0;
    sqlx::query(
        "SELECT 1 FROM payments.attempt WHERE tenant_id = $1 AND payment_id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(payment)
    .execute(tx.conn())
    .await?;
    // Read again: it may have changed while this waited.
    Ok((bill, find(tx, payment).await?))
}

/// Begins to pay for an order. Call it in the transaction that places the order, and
/// see the crate documentation for what comes next. Repeating it with the same
/// payment id changes nothing.
pub async fn start(
    tx: &mut TenantTx,
    vault: &TenantVault,
    new: &NewPayment,
) -> Result<Next, PaymentError> {
    if new.amount.minor() <= 0 {
        return Err(PaymentError::BadAmount);
    }
    if !is_enabled(tx, new.method).await? {
        return Err(PaymentError::NotOffered);
    }
    let tenant = tx.tenant().0;
    let code = new.amount.currency().code();
    sqlx::query(
        "INSERT INTO payments.bill (tenant_id, order_id, party, amount, currency)
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(new.order)
    .bind(new.party)
    .bind(new.amount.minor())
    .bind(code)
    .execute(tx.conn())
    .await?;
    let bill = lock_bill(tx, new.order).await?;
    if bill.amount != new.amount.minor() || bill.currency != code || bill.party != new.party {
        return Err(PaymentError::DifferentBill);
    }
    match find(tx, new.payment).await {
        Ok(known) if known.order == new.order && known.method == new.method => {
            return resume(tx, vault, new.payment).await;
        }
        Ok(_) => return Err(PaymentError::WrongState),
        Err(PaymentError::UnknownPayment) => {}
        Err(error) => return Err(error),
    }
    if bill.paid_by.is_some() {
        return Err(PaymentError::AlreadyPaid);
    }
    let open: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM payments.attempt
                        WHERE tenant_id = $1 AND order_id = $2 AND state IN ('starting', 'pending'))",
    )
    .bind(tenant)
    .bind(new.order)
    .fetch_one(tx.conn())
    .await?;
    if open {
        return Err(PaymentError::AttemptOpen);
    }
    let (state, check_after) = match new.method {
        Method::Razorpay => (State::Starting, Some(FIRST_CHECK_SECONDS)),
        Method::Test | Method::Cod | Method::Credit => (State::Pending, None),
    };
    sqlx::query(
        "INSERT INTO payments.attempt
             (tenant_id, payment_id, order_id, method, state, amount, currency, next_check_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, now() + make_interval(secs => $8))",
    )
    .bind(tenant)
    .bind(new.payment)
    .bind(new.order)
    .bind(new.method.as_str())
    .bind(state.as_str())
    .bind(new.amount.minor())
    .bind(code)
    .bind(check_after)
    .execute(tx.conn())
    .await?;
    resume(tx, vault, new.payment).await
}

/// What remains to be done for a payment that has begun.
pub async fn resume(
    tx: &mut TenantTx,
    vault: &TenantVault,
    payment: Uuid,
) -> Result<Next, PaymentError> {
    let payment = find(tx, payment).await?;
    Ok(match (payment.method, payment.state) {
        (Method::Test, State::Pending) => Next::Test,
        (Method::Razorpay, State::Starting) => Next::Open(OpenOrder {
            payment: payment.id,
            amount: payment.amount,
            credentials: credentials(tx, vault).await?,
        }),
        (Method::Razorpay, State::Pending) => Next::Razorpay {
            key_id: credentials(tx, vault).await?.key_id,
            gateway_order_id: payment
                .gateway_order_id
                .ok_or_else(|| bad_row("a pending payment without its order"))?,
            amount: payment.amount,
        },
        _ => Next::Nothing,
    })
}

/// Records the order that the gateway made for a payment. If another request was
/// faster, its order stays, and this one is never shown to the buyer.
pub async fn opened(
    tx: &mut TenantTx,
    vault: &TenantVault,
    payment: Uuid,
    gateway_order_id: &str,
) -> Result<Next, PaymentError> {
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE payments.attempt SET state = 'pending', gateway_order_id = $3
         WHERE tenant_id = $1 AND payment_id = $2 AND state = 'starting'",
    )
    .bind(tenant)
    .bind(payment)
    .bind(gateway_order_id)
    .execute(tx.conn())
    .await?;
    resume(tx, vault, payment).await
}

/// Money that arrived, as the gateway or a member of staff tells it.
pub(crate) struct Arrived<'a> {
    pub gateway_payment_id: Option<&'a str>,
    pub amount: i64,
    pub currency: &'a str,
}

/// Records that a payment was made. The one place where a payment becomes `paid`.
pub(crate) async fn settle(
    tx: &mut TenantTx,
    payment: Uuid,
    arrived: &Arrived<'_>,
) -> Result<Option<Outcome>, PaymentError> {
    let (bill, payment) = lock(tx, payment).await?;
    if payment.state == State::Paid {
        if let Some(id) = arrived.gateway_payment_id
            && payment.gateway_payment_id.as_deref() != Some(id)
        {
            second_charge(tx, &bill, &payment, id, arrived).await?;
        }
        return Ok(None);
    }
    if arrived.currency != payment.amount.currency().code() {
        note_difference(tx, payment.id, "currency", None).await?;
        return Ok(None);
    }
    if arrived.amount != payment.amount.minor() {
        note_difference(tx, payment.id, "amount", Some(arrived.amount)).await?;
        return Ok(None);
    }
    let tenant = tx.tenant().0;
    let changed = sqlx::query(
        "UPDATE payments.attempt
         SET state = 'paid', gateway_payment_id = $4, settled_at = now(), next_check_at = NULL,
             failure = NULL
         WHERE tenant_id = $1 AND payment_id = $2 AND state = $3",
    )
    .bind(tenant)
    .bind(payment.id)
    .bind(payment.state.as_str())
    .bind(arrived.gateway_payment_id)
    .execute(tx.conn())
    .await?;
    if changed.rows_affected() != 1 {
        return Err(PaymentError::WrongState);
    }
    book(tx, &bill, &payment).await?;

    let first = sqlx::query(
        "UPDATE payments.bill SET paid_by = $3
         WHERE tenant_id = $1 AND order_id = $2 AND paid_by IS NULL",
    )
    .bind(tenant)
    .bind(payment.order)
    .bind(payment.id)
    .execute(tx.conn())
    .await?;
    if first.rows_affected() == 0 {
        // Two attempts were paid, so one of them must go back.
        refund_whole(tx, payment.id).await?;
        return Ok(None);
    }
    let news = News::Paid {
        amount: payment.amount,
        method: payment.method,
    };
    announce(tx, &payment, news).await.map(Some)
}

/// Writes money that came in to the ledger and the journal.
async fn book(tx: &mut TenantTx, bill: &Bill, payment: &Payment) -> Result<(), PaymentError> {
    ledger::payment(
        tx,
        payment.id,
        payment.order,
        bill.party,
        payment.method.account(),
        payment.amount,
    )
    .await?;
    let data = Data::new()
        .id("payment_id", payment.id)
        .word("method", payment.method.as_str())
        .money("amount", payment.amount);
    append(tx, Kind::PaymentPaid, payment.order, data).await?;
    Ok(())
}

/// The gateway took money twice for one attempt. It is written down as a payment of
/// its own, and returned.
async fn second_charge(
    tx: &mut TenantTx,
    bill: &Bill,
    paid: &Payment,
    gateway_payment_id: &str,
    arrived: &Arrived<'_>,
) -> Result<(), PaymentError> {
    let tenant = tx.tenant().0;
    let extra = Payment {
        id: Uuid::now_v7(),
        amount: money(arrived.amount, arrived.currency)?,
        ..paid.clone()
    };
    let new = sqlx::query(
        "INSERT INTO payments.attempt
             (tenant_id, payment_id, order_id, method, state, amount, currency,
              gateway_payment_id, settled_at)
         VALUES ($1, $2, $3, $4, 'paid', $5, $6, $7, now())
         ON CONFLICT (tenant_id, gateway_payment_id) DO NOTHING",
    )
    .bind(tenant)
    .bind(extra.id)
    .bind(extra.order)
    .bind(extra.method.as_str())
    .bind(arrived.amount)
    .bind(arrived.currency)
    .bind(gateway_payment_id)
    .execute(tx.conn())
    .await?;
    if new.rows_affected() == 1 {
        book(tx, bill, &extra).await?;
        refund_whole(tx, extra.id).await?;
    }
    Ok(())
}

/// Ends an open payment without money.
pub(crate) async fn fail(
    tx: &mut TenantTx,
    payment: Uuid,
    to: State,
) -> Result<Option<Outcome>, PaymentError> {
    let (bill, payment) = lock(tx, payment).await?;
    if !payment.state.is_open() {
        return Ok(None);
    }
    let tenant = tx.tenant().0;
    let changed = sqlx::query(
        "UPDATE payments.attempt SET state = $4, settled_at = now()
         WHERE tenant_id = $1 AND payment_id = $2 AND state = $3",
    )
    .bind(tenant)
    .bind(payment.id)
    .bind(payment.state.as_str())
    .bind(to.as_str())
    .execute(tx.conn())
    .await?;
    if changed.rows_affected() != 1 {
        return Err(PaymentError::WrongState);
    }
    if bill.paid_by.is_some() {
        return Ok(None);
    }
    let news = match to {
        State::Failed => {
            let data = Data::new()
                .id("payment_id", payment.id)
                .word("method", payment.method.as_str())
                .money("amount", payment.amount);
            append(tx, Kind::PaymentFailed, payment.order, data).await?;
            News::Failed
        }
        State::Stuck => News::Stuck,
        _ => return Ok(None),
    };
    announce(tx, &payment, news).await.map(Some)
}

/// Gives up an open payment, because the order was cancelled or has expired. If it is
/// paid after all, there will be a [`News::Paid`]. Repeating it is harmless.
///
/// Returns whether it was open. If not, look at it: it may have been paid.
pub async fn abandon(tx: &mut TenantTx, payment: Uuid) -> Result<bool, PaymentError> {
    let (_, before) = lock(tx, payment).await?;
    fail(tx, payment, State::Abandoned).await?;
    Ok(before.state.is_open())
}

/// Records money that was handed over: cash on delivery, or a transfer for an order
/// on account.
pub async fn received(tx: &mut TenantTx, payment: Uuid) -> Result<Option<Outcome>, PaymentError> {
    let payment = find(tx, payment).await?;
    if !payment.method.by_hand() {
        return Err(PaymentError::WrongMethod);
    }
    if payment.state != State::Pending && payment.state != State::Paid {
        return Err(PaymentError::WrongState);
    }
    let arrived = Arrived {
        gateway_payment_id: None,
        amount: payment.amount.minor(),
        currency: payment.amount.currency().code(),
    };
    settle(tx, payment.id, &arrived).await
}

/// Lets a payment of the test gateway succeed or fail. The shop must still have the
/// test gateway switched on.
pub async fn test_outcome(
    tx: &mut TenantTx,
    payment: Uuid,
    paid: bool,
) -> Result<Option<Outcome>, PaymentError> {
    let payment = find(tx, payment).await?;
    if payment.method != Method::Test || !is_enabled(tx, Method::Test).await? {
        return Err(PaymentError::UnknownPayment);
    }
    if !paid {
        return fail(tx, payment.id, State::Failed).await;
    }
    if payment.state != State::Pending && payment.state != State::Paid {
        return Err(PaymentError::WrongState);
    }
    let arrived = Arrived {
        gateway_payment_id: None,
        amount: payment.amount.minor(),
        currency: payment.amount.currency().code(),
    };
    settle(tx, payment.id, &arrived).await
}

/// A payment that the buyer's browser says was made, with a signature that shows
/// that Razorpay said so.
#[derive(Clone, Copy, Debug)]
pub struct Claimed<'a> {
    pub gateway_payment_id: &'a str,
    pub signature: &'a str,
}

/// Checks what Razorpay's window gave to the browser. A right signature does not say
/// that the money was taken, so this settles nothing. It makes the payment due for a
/// question to the gateway at once: pass the result to [`crate::Gateways::look`] and
/// then to [`crate::checked`]. `None` means that nothing is left to ask.
///
/// <https://razorpay.com/docs/payments/server-integration/nodejs/payment-gateway/build-integration/>
pub async fn claimed(
    tx: &mut TenantTx,
    vault: &TenantVault,
    payment: Uuid,
    claim: Claimed<'_>,
) -> Result<Option<crate::Check>, PaymentError> {
    let payment = find(tx, payment).await?;
    let Some(gateway_order_id) = payment.gateway_order_id.as_deref() else {
        return Err(PaymentError::UnknownPayment);
    };
    if !is_gateway_id(claim.gateway_payment_id) {
        return Err(PaymentError::BadSignature);
    }
    let credentials = credentials(tx, vault).await?;
    let message = format!("{gateway_order_id}|{}", claim.gateway_payment_id);
    if !signature_is_right(&credentials.secret, message.as_bytes(), claim.signature) {
        return Err(PaymentError::BadSignature);
    }
    if payment.state == State::Paid {
        return Ok(None);
    }
    crate::check::one(&payment, credentials).map(Some)
}

/// Compares an HMAC-SHA256, written in hexadecimal, in constant time.
pub(crate) fn signature_is_right(secret: &[u8], message: &[u8], hex: &str) -> bool {
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let bytes: Option<Vec<u8>> = hex
        .as_bytes()
        .chunks(2)
        .map(|pair| match pair {
            [high, low] => Some(digit(*high)? << 4 | digit(*low)?),
            _ => None,
        })
        .collect();
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    bytes.is_some_and(|tag| hmac::verify(&key, message, &tag).is_ok())
}
