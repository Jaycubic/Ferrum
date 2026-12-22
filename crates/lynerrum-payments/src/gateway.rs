// SPDX-License-Identifier: AGPL-3.0-only
//! The calls to payment gateways. Nothing here touches the database, and nothing
//! here may be called inside a transaction.
//!
//! Razorpay, from its public documentation:
//! - Orders: <https://razorpay.com/docs/api/orders/create/>
//! - Payments of an order: <https://razorpay.com/docs/api/orders/fetch-payments/>
//! - Capture: <https://razorpay.com/docs/api/payments/capture/>
//! - Refunds: <https://razorpay.com/docs/api/refunds/create-normal/>, with the header
//!   `X-Refund-Idempotency`

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use lynerrum_kernel::Money;
use lynerrum_net::{Call, Client, NetError};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use time::OffsetDateTime;
use url::Url;
use uuid::Uuid;

use crate::check::Check;
use crate::refund::{DueRefund, RefundStep};

const RAZORPAY: &str = "https://api.razorpay.com/v1/";
/// An answer lists the payments of one order, each about a kilobyte.
const MAX_ANSWER: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GatewayError {
    /// The gateway understood the request and said no. Nothing happened there.
    #[error("the gateway refused: {0}")]
    Refused(String),
    /// The gateway may or may not have done it. Ask again.
    #[error("no clear answer from the gateway: {0}")]
    Unclear(String),
}

/// A key pair for the gateway. The secret is never printed.
#[derive(Clone)]
pub(crate) struct Credentials {
    pub key_id: String,
    pub secret: Vec<u8>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Credentials({}, ..)", self.key_id)
    }
}

/// A payment that must be announced to the gateway before the buyer can pay.
#[derive(Clone, Debug)]
pub struct OpenOrder {
    pub payment: Uuid,
    pub amount: Money,
    pub(crate) credentials: Credentials,
}

/// A payment as the gateway tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capture {
    pub gateway_payment_id: String,
    pub amount: i64,
    pub currency: String,
    /// The money has gone back already, without Lynerrum's doing.
    pub returned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefundStatus {
    Pending,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefundSeen {
    pub gateway_refund_id: String,
    pub status: RefundStatus,
}

/// The way out to every gateway. Cloning it is cheap.
#[derive(Clone, Debug)]
pub struct Gateways {
    client: Client,
    /// `None` is the real one.
    razorpay: Option<Url>,
}

impl Default for Gateways {
    fn default() -> Self {
        Self::new(Client::default())
    }
}

#[derive(Deserialize)]
struct RazorpayOrder {
    id: String,
    amount: i64,
    currency: String,
}

#[derive(Deserialize)]
struct Items<T> {
    items: Vec<T>,
}

#[derive(Deserialize)]
struct RazorpayPayment {
    id: String,
    amount: i64,
    currency: String,
    status: String,
}

#[derive(Deserialize)]
struct RazorpayRefund {
    id: String,
    amount: i64,
    receipt: Option<String>,
    status: String,
}

impl RazorpayRefund {
    fn seen(self) -> Result<RefundSeen, GatewayError> {
        let status = match self.status.as_str() {
            "processed" => RefundStatus::Done,
            "pending" => RefundStatus::Pending,
            "failed" => RefundStatus::Failed,
            _ => return Err(unclear("unknown refund status")),
        };
        Ok(RefundSeen {
            gateway_refund_id: self.id,
            status,
        })
    }
}

fn unclear(what: &str) -> GatewayError {
    GatewayError::Unclear(what.to_owned())
}

/// Ids go into addresses, so an id with anything unusual in it is refused.
pub(crate) fn is_gateway_id(id: &str) -> bool {
    (4..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The gateway's code for an error, without its free text, which may name a person.
fn error_code(body: &[u8]) -> String {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    ["reason", "code"]
        .iter()
        .filter_map(|field| value["error"][field].as_str())
        .find(|code| {
            (1..=64).contains(&code.len())
                && *code != "NA"
                && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .unwrap_or("no reason given")
        .to_ascii_lowercase()
}

impl Gateways {
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client,
            razorpay: None,
        }
    }

    /// Calls a stand-in for Razorpay instead, whose address ends in `/v1/`. The
    /// client still refuses everything but public HTTPS unless it is made for tests.
    #[must_use]
    pub fn with_razorpay_at(client: Client, base: Url) -> Self {
        Self {
            client,
            razorpay: Some(base),
        }
    }

    async fn razorpay<T: DeserializeOwned>(
        &self,
        credentials: &Credentials,
        path: &str,
        body: Option<Value>,
        once: Option<Uuid>,
    ) -> Result<T, GatewayError> {
        let base = match &self.razorpay {
            Some(base) => base.clone(),
            None => Url::parse(RAZORPAY).map_err(|_| unclear("bad address"))?,
        };
        let url = base.join(path).map_err(|_| unclear("bad address"))?;
        let mut pair = credentials.key_id.clone().into_bytes();
        pair.push(b':');
        pair.extend_from_slice(&credentials.secret);
        let mut headers = vec![("authorization", format!("Basic {}", STANDARD.encode(pair)))];
        if let Some(once) = once {
            headers.push(("x-refund-idempotency", once.to_string()));
        }
        let (method, body) = match body {
            Some(body) => {
                headers.push(("content-type", "application/json".to_owned()));
                (lynerrum_net::Method::Post, body.to_string().into_bytes())
            }
            None => (lynerrum_net::Method::Get, Vec::new()),
        };
        let call = Call {
            method,
            url: &url,
            headers,
            body,
            max_answer: MAX_ANSWER,
        };
        let answer = self
            .client
            .send(call)
            .await
            .map_err(|error: NetError| unclear(error.code()))?;
        match answer.status {
            200..=299 => {
                serde_json::from_slice(&answer.body).map_err(|_| unclear("unreadable answer"))
            }
            400 | 404 | 422 => Err(GatewayError::Refused(error_code(&answer.body))),
            // Wrong keys, too many requests, the same request still running, a fault
            // at the gateway: all of these can pass.
            status => Err(GatewayError::Unclear(format!("status {status}"))),
        }
    }

    /// Announces a payment. Returns the gateway's order id for [`crate::opened`].
    pub async fn open(&self, order: &OpenOrder) -> Result<String, GatewayError> {
        // A receipt must be new each time, and this may be a second try.
        let moment = OffsetDateTime::now_utc().unix_timestamp() % 1_000_000;
        let body = json!({
            "amount": order.amount.minor(),
            "currency": order.amount.currency().code(),
            "receipt": format!("{}-{moment}", order.payment.simple()),
        });
        let made: RazorpayOrder = self
            .razorpay(&order.credentials, "orders", Some(body), None)
            .await?;
        if made.amount != order.amount.minor()
            || made.currency != order.amount.currency().code()
            || !is_gateway_id(&made.id)
        {
            return Err(unclear("the order that came back is not the one sent"));
        }
        Ok(made.id)
    }

    /// Asks which payments were made for an order, and takes one that was approved
    /// but not yet taken if the order still wants it. Give the answer to
    /// [`crate::checked`].
    pub async fn look(&self, check: &Check) -> Result<Vec<Capture>, GatewayError> {
        let Some(asked) = &check.at_gateway else {
            return Ok(Vec::new());
        };
        let path = format!("orders/{}/payments", asked.gateway_order_id);
        let found: Items<RazorpayPayment> =
            self.razorpay(&asked.credentials, &path, None, None).await?;
        let mut payments = found.items;
        let taken = |p: &RazorpayPayment| p.status == "captured";
        if check.wanted && !payments.iter().any(taken) {
            let approved = payments.iter_mut().find(|p| {
                p.status == "authorized"
                    && p.amount == check.amount.minor()
                    && p.currency == check.amount.currency().code()
                    && is_gateway_id(&p.id)
            });
            if let Some(payment) = approved {
                let path = format!("payments/{}/capture", payment.id);
                let body = json!({ "amount": payment.amount, "currency": payment.currency });
                *payment = self
                    .razorpay(&asked.credentials, &path, Some(body), None)
                    .await?;
            }
        }
        Ok(payments
            .into_iter()
            .filter(|p| matches!(p.status.as_str(), "captured" | "refunded"))
            .filter(|p| is_gateway_id(&p.id))
            .map(|p| Capture {
                returned: p.status == "refunded",
                gateway_payment_id: p.id,
                amount: p.amount,
                currency: p.currency,
            })
            .collect())
    }

    /// Asks for a refund, or how one is doing. Asking twice pays once: the gateway
    /// knows the refund by its id. Give the answer to [`crate::refund_answer`].
    pub async fn refund(&self, due: &DueRefund) -> Result<RefundSeen, GatewayError> {
        let (credentials, path) = match &due.step {
            RefundStep::Test => {
                return Ok(RefundSeen {
                    gateway_refund_id: format!("test_{}", due.refund.simple()),
                    status: RefundStatus::Done,
                });
            }
            RefundStep::Ask {
                credentials,
                gateway_refund_id,
            } => {
                let path = format!("refunds/{gateway_refund_id}");
                let seen: RazorpayRefund = self.razorpay(credentials, &path, None, None).await?;
                return seen.seen();
            }
            RefundStep::Send {
                credentials,
                gateway_payment_id,
            } => (credentials, format!("payments/{gateway_payment_id}/refund")),
        };
        let receipt = due.refund.to_string();
        let body = json!({ "amount": due.amount.minor(), "speed": "normal", "receipt": receipt });
        let refused = match self
            .razorpay::<RazorpayRefund>(credentials, &path, Some(body), Some(due.refund))
            .await
        {
            Ok(made) if made.amount == due.amount.minor() => return made.seen(),
            Ok(_) => return Err(unclear("the refund that came back is not the one sent")),
            Err(GatewayError::Refused(reason)) => reason,
            Err(unclear) => return Err(unclear),
        };
        // An earlier attempt whose answer was lost may have worked, and the gateway
        // may have forgotten that this is the same request. Look before believing.
        let path = path.replace("/refund", "/refunds?count=100");
        let known: Items<RazorpayRefund> = self.razorpay(credentials, &path, None, None).await?;
        let mine = known
            .items
            .into_iter()
            .find(|r| r.receipt.as_deref() == Some(receipt.as_str()));
        match mine {
            Some(refund) => refund.seen(),
            None => Err(GatewayError::Refused(refused)),
        }
    }
}
