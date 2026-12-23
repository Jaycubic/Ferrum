// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_kernel::Money;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::JournalError;

macro_rules! kinds {
    ($($(#[$doc:meta])* $name:ident = $text:literal,)*) => {
        /// What can happen. The text never changes once it is in use.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Kind { $($(#[$doc])* $name,)* }

        impl Kind {
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$name => $text,)* }
            }
        }
    };
}

kinds! {
    OrderPlaced = "order.placed",
    OrderPaid = "order.paid",
    OrderDispatched = "order.dispatched",
    OrderDelivered = "order.delivered",
    OrderCompleted = "order.completed",
    OrderCancelled = "order.cancelled",
    OrderExpired = "order.expired",
    OrderRefunded = "order.refunded",
    OrderApproved = "order.approved",
    OrderRejected = "order.rejected",
    InvoiceIssued = "invoice.issued",
    ReturnRequested = "return.requested",
    ReturnChanged = "return.changed",
    StockLow = "stock.low",
    StockReceived = "stock.received",
    ProductUpdated = "product.updated",
    PriceChanged = "price.changed",
    PromotionChanged = "promotion.changed",
    PaymentPaid = "payment.paid",
    PaymentFailed = "payment.failed",
    PaymentCharged = "payment.charged_back",
    RefundRequested = "refund.requested",
    RefundDone = "refund.done",
    RefundFailed = "refund.failed",
    CreditPaid = "credit.paid",
    CreditReversed = "credit.payment_reversed",
    CreditChanged = "credit.changed",
    StaffChanged = "staff.changed",
    KeyCreated = "key.created",
    KeyRevoked = "key.revoked",
    SettingsChanged = "settings.changed",
    GatewayChanged = "gateway.changed",
    WebhookChanged = "webhook.changed",
    SupplierChanged = "supplier.changed",
    ReviewPublished = "review.published",
    ReviewHidden = "review.hidden",
    CustomerErased = "customer.erased",
    DataExported = "data.exported",
    SupportAccess = "support.access",
}

impl Kind {
    /// Those a webhook can subscribe to.
    pub const PUBLIC: &[Self] = &[
        Self::OrderPlaced,
        Self::OrderPaid,
        Self::OrderDispatched,
        Self::OrderCompleted,
        Self::OrderCancelled,
        Self::OrderRefunded,
        Self::ReturnRequested,
        Self::StockLow,
        Self::ProductUpdated,
    ];

    #[must_use]
    pub fn public(text: &str) -> Option<Self> {
        Self::PUBLIC.iter().copied().find(|k| k.as_str() == text)
    }
}

/// Parts of field names that announce personal data or a secret.
const FORBIDDEN: [&str; 26] = [
    "address", "birth", "card", "city", "contact", "email", "first", "gstin", "ip", "last",
    "line1", "line2", "mail", "mobile", "name", "note", "pan", "password", "person", "phone",
    "pincode", "secret", "text", "token", "upi", "vpa",
];
const MAX_KEY: usize = 40;
const MAX_REFERENCE: usize = 40;
const MAX_DIGITS: usize = 9;

/// The data of an event, made only of parts that cannot hold a sentence, a name or
/// an address. Names of fields are fixed in the program, and those that announce
/// personal data are refused. A mistake is reported by [`crate::append`].
#[derive(Clone, Debug, Default)]
pub struct Data {
    fields: Map<String, Value>,
    refused: Option<&'static str>,
}

impl Data {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn with(mut self, key: &'static str, value: Value) -> Self {
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
        if key.is_empty() || key.len() > MAX_KEY || !key.bytes().all(plain) {
            self.refused = Some("this field name");
        } else if key.split('_').any(|part| FORBIDDEN.contains(&part)) {
            self.refused = Some("a field for personal data");
        } else {
            self.fields.insert(key.to_owned(), value);
        }
        self
    }

    #[must_use]
    pub fn id(self, key: &'static str, id: Uuid) -> Self {
        self.with(key, json!(id))
    }

    /// An id that may be missing.
    #[must_use]
    pub fn maybe_id(self, key: &'static str, id: Option<Uuid>) -> Self {
        self.with(key, json!(id))
    }

    #[must_use]
    pub fn money(self, key: &'static str, money: Money) -> Self {
        let code = money.currency().code();
        self.with(key, json!({ "amount": money.minor(), "currency": code }))
    }

    #[must_use]
    pub fn count(self, key: &'static str, count: i64) -> Self {
        self.with(key, json!(count))
    }

    #[must_use]
    pub fn flag(self, key: &'static str, flag: bool) -> Self {
        self.with(key, json!(flag))
    }

    /// A word that is fixed in the program, such as a state.
    #[must_use]
    pub fn word(self, key: &'static str, word: &'static str) -> Self {
        self.with(key, json!(word))
    }

    /// A number that Lynerrum gave out, such as an order or invoice number: capitals,
    /// digits, `-` and `/`, beginning with a capital. Ten digits in a row are refused,
    /// because that is a phone number.
    #[must_use]
    pub fn reference(mut self, key: &'static str, reference: &str) -> Self {
        let plain =
            |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'-' | b'/');
        let digits = reference
            .split(|c: char| !c.is_ascii_digit())
            .map(str::len)
            .max()
            .unwrap_or(0);
        if reference.len() > MAX_REFERENCE
            || !reference.starts_with(|c: char| c.is_ascii_uppercase())
            || !reference.bytes().all(plain)
            || digits > MAX_DIGITS
        {
            self.refused = Some("this reference");
            return self;
        }
        self.with(key, json!(reference))
    }

    /// Who acted, as a word and an id: `staff:<id>` or `key:<id>`. Anything else is refused,
    /// so that no name or address can stand here.
    #[must_use]
    pub fn actor(mut self, actor: &str) -> Self {
        let known = actor.split_once(':').is_some_and(|(word, id)| {
            matches!(word, "staff" | "key") && Uuid::parse_str(id).is_ok()
        });
        if !known {
            self.refused = Some("this actor");
            return self;
        }
        self.with("actor", json!(actor))
    }

    pub(crate) fn finish(self) -> Result<Value, JournalError> {
        match self.refused {
            Some(what) => Err(JournalError::Refused(what)),
            None => Ok(Value::Object(self.fields)),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lynerrum_kernel::Currency;

    use super::*;

    #[test]
    fn an_actor_is_a_word_and_an_id() {
        let id = Uuid::now_v7();
        for actor in [format!("staff:{id}"), format!("key:{id}")] {
            let data = Data::new().actor(&actor).finish().unwrap();
            assert_eq!(data["actor"], json!(actor));
        }
        for actor in ["staff:asha@example.test", "Asha Rao", "staff:", ""] {
            assert!(Data::new().actor(actor).finish().is_err(), "{actor}");
        }
        let other = format!("asha:{id}");
        assert!(Data::new().actor(&other).finish().is_err());
    }

    #[test]
    fn personal_fields_are_refused() {
        for key in [
            "email",
            "customer_email",
            "phone",
            "name",
            "customer_name",
            "address",
            "shipping_address",
            "line1",
            "pincode",
            "gstin",
            "ip",
            "note",
            "password",
            "vpa",
            "Email",
            "e mail",
            "",
        ] {
            assert!(Data::new().word(key, "x").finish().is_err(), "{key}");
            assert!(Data::new().count(key, 1).finish().is_err(), "{key}");
        }
    }

    #[test]
    fn a_reference_cannot_carry_a_person() {
        for good in ["FE-000123", "INV/2026-27/00042", "A1"] {
            assert!(Data::new().reference("number", good).finish().is_ok());
        }
        for bad in [
            "",
            "9876543210",
            "P9876543210",
            "+919876543210",
            "a@example.test",
            "Asha Example",
            "asha",
            "A\n",
        ] {
            let data = Data::new().reference("number", bad);
            assert!(data.finish().is_err(), "{bad}");
        }
    }

    #[test]
    fn data_is_plain_json() {
        let data = Data::new()
            .id("order_id", Uuid::nil())
            .money("total", Money::new(129_900, Currency::INR))
            .count("lines", 2)
            .word("method", "cod")
            .finish()
            .unwrap();
        let expected = json!({
            "order_id": "00000000-0000-0000-0000-000000000000",
            "total": { "amount": 129_900, "currency": "INR" }, "lines": 2, "method": "cod",
        });
        assert_eq!(data, expected);
    }

    #[test]
    fn kinds_are_distinct() {
        let mut names: Vec<_> = Kind::ALL.iter().map(|k| k.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Kind::ALL.len());
    }
}
