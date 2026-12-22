// SPDX-License-Identifier: AGPL-3.0-only
//! What an extension is told, and what it may answer.

use std::collections::BTreeMap;

use lynerrum_kernel::{Currency, Money, Qty, VariantId};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::sandbox::Fault;

/// Most products in one cart, as elsewhere in Lynerrum.
pub const MAX_LINES: usize = 200;
const MAX_LABEL: usize = 80;
const MAX_MESSAGE: usize = 200;
const MAX_REFUSALS: usize = 10;

/// The moment at which an extension is asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Hook {
    /// Proposes money off for products in the cart.
    Discount,
    /// Proposes a lower delivery cost.
    Shipping,
    /// Says why an order must not be placed.
    Validate,
}

impl Hook {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Discount => "discount",
            Self::Shipping => "shipping",
            Self::Validate => "validate",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        [Self::Discount, Self::Shipping, Self::Validate]
            .into_iter()
            .find(|hook| hook.as_str() == text)
    }
}

/// What an extension learns about an order. It never holds a name, an email, a
/// phone number or a street.
#[derive(Clone, Debug)]
pub struct Cart {
    pub currency: Currency,
    /// Each product once.
    pub lines: Vec<CartLine>,
    pub coupon: Option<String>,
    pub pincode: Option<String>,
    /// The delivery cost before any extension.
    pub shipping: Option<Money>,
}

#[derive(Clone, Debug)]
pub struct CartLine {
    pub variant: VariantId,
    pub sku: String,
    pub quantity: Qty,
    pub unit: Money,
    /// What the line costs now, after earlier steps. A discount cannot exceed it.
    pub total: Money,
}

#[derive(Serialize)]
struct Input<'a> {
    hook: Hook,
    currency: &'static str,
    lines: Vec<InputLine<'a>>,
    coupon: Option<&'a str>,
    pincode: Option<&'a str>,
    shipping: Option<i64>,
}

#[derive(Serialize)]
struct InputLine<'a> {
    variant_id: Uuid,
    sku: &'a str,
    quantity: u32,
    unit: i64,
    total: i64,
}

impl Cart {
    /// Refuses a cart that an extension could not be asked about: a mistake of the
    /// caller, not of the extension.
    pub(crate) fn check(&self) -> Result<(), &'static str> {
        if self.lines.len() > MAX_LINES {
            return Err("the cart has more than 200 lines");
        }
        if self.totals().len() != self.lines.len() {
            return Err("a product is in the cart twice");
        }
        let amounts = self
            .lines
            .iter()
            .flat_map(|line| [line.unit, line.total])
            .chain(self.shipping);
        for amount in amounts {
            if amount.currency() != self.currency || amount.minor() < 0 {
                return Err("an amount is negative or in another currency");
            }
        }
        Ok(())
    }

    /// What each line costs, in minor units.
    pub(crate) fn totals(&self) -> BTreeMap<Uuid, i64> {
        self.lines
            .iter()
            .map(|line| (line.variant.0, line.total.minor()))
            .collect()
    }

    pub(crate) fn input(&self, hook: Hook) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(&Input {
            hook,
            currency: self.currency.code(),
            lines: self
                .lines
                .iter()
                .map(|line| InputLine {
                    variant_id: line.variant.0,
                    sku: &line.sku,
                    quantity: line.quantity.get(),
                    unit: line.unit.minor(),
                    total: line.total.minor(),
                })
                .collect(),
            coupon: self.coupon.as_deref(),
            pincode: self.pincode.as_deref(),
            shipping: self.shipping.map(Money::minor),
        })
    }
}

/// Money off one line. It always has a label, so the price can be explained.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discount {
    pub extension: Uuid,
    pub variant: VariantId,
    pub label: String,
    /// Above zero, and with all others never more than the line's total.
    pub amount: Money,
}

/// A delivery cost instead of the shop's own, and never above it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shipping {
    pub extension: Uuid,
    pub label: String,
    pub cost: Money,
}

/// Why an order must not be placed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub extension: Uuid,
    pub variant: Option<VariantId>,
    pub message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscountOutput {
    discounts: Vec<RawDiscount>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDiscount {
    variant_id: Uuid,
    label: String,
    amount: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShippingOutput {
    shipping: Option<RawShipping>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawShipping {
    label: String,
    amount: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ValidateOutput {
    refusals: Vec<RawRefusal>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRefusal {
    #[serde(default)]
    variant_id: Option<Uuid>,
    message: String,
}

fn output(reason: impl Into<String>) -> Fault {
    Fault::Output(reason.into())
}

fn read<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, Fault> {
    serde_json::from_slice(bytes).map_err(|error| output(error.to_string()))
}

/// Text that people will read. It is shown as text, never as HTML.
fn text(name: &str, value: &str, longest: usize) -> Result<String, Fault> {
    let value = value.trim();
    let hidden =
        |c: char| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if value.is_empty() || value.chars().count() > longest || value.chars().any(hidden) {
        return Err(output(format!(
            "`{name}` must be 1 to {longest} visible characters"
        )));
    }
    Ok(value.to_owned())
}

/// Reads discounts and takes them off `left`, the money each line still costs. If
/// one is wrong, none of this extension's count, and `left` stays as it was.
pub(crate) fn discounts(
    extension: Uuid,
    bytes: &[u8],
    cart: &Cart,
    left: &mut BTreeMap<Uuid, i64>,
) -> Result<Vec<Discount>, Fault> {
    let raw = read::<DiscountOutput>(bytes)?.discounts;
    if raw.len() > MAX_LINES {
        return Err(output("`discounts` has more than 200 entries"));
    }
    let mut after = left.clone();
    let mut discounts = Vec::with_capacity(raw.len());
    for one in raw {
        let line = after
            .get_mut(&one.variant_id)
            .ok_or_else(|| output("`variant_id` is not in the cart"))?;
        if one.amount <= 0 || one.amount > *line {
            return Err(output(
                "`amount` must be above zero and not more than the line costs",
            ));
        }
        *line -= one.amount;
        discounts.push(Discount {
            extension,
            variant: VariantId(one.variant_id),
            label: text("label", &one.label, MAX_LABEL)?,
            amount: Money::new(one.amount, cart.currency),
        });
    }
    *left = after;
    Ok(discounts)
}

pub(crate) fn shipping(
    extension: Uuid,
    bytes: &[u8],
    cart: &Cart,
) -> Result<Option<Shipping>, Fault> {
    let Some(raw) = read::<ShippingOutput>(bytes)?.shipping else {
        return Ok(None);
    };
    // The product page has already promised a cost, so it can only fall.
    let most = cart
        .shipping
        .ok_or_else(|| output("this cart has no delivery cost yet"))?;
    if raw.amount < 0 || raw.amount > most.minor() {
        return Err(output(
            "`amount` must be from zero to the delivery cost of the shop",
        ));
    }
    Ok(Some(Shipping {
        extension,
        label: text("label", &raw.label, MAX_LABEL)?,
        cost: Money::new(raw.amount, cart.currency),
    }))
}

pub(crate) fn refusals(extension: Uuid, bytes: &[u8], cart: &Cart) -> Result<Vec<Refusal>, Fault> {
    let raw = read::<ValidateOutput>(bytes)?.refusals;
    if raw.len() > MAX_REFUSALS {
        return Err(output("`refusals` has more than 10 entries"));
    }
    let known = cart.totals();
    raw.into_iter()
        .map(|one| {
            if one.variant_id.is_some_and(|id| !known.contains_key(&id)) {
                return Err(output("`variant_id` is not in the cart"));
            }
            Ok(Refusal {
                extension,
                variant: one.variant_id.map(VariantId),
                message: text("message", &one.message, MAX_MESSAGE)?,
            })
        })
        .collect()
}
