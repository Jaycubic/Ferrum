// SPDX-License-Identifier: AGPL-3.0-only
//! Mails to the buyer. They are queued in the transaction that makes them true, and
//! the worker sends them.

use std::fmt::Write as _;

use lynerrum_db::TenantTx;
use lynerrum_identity::queue_mail;
use lynerrum_kernel::Money;
use lynerrum_vault::Vault;

use crate::OrderError;
use crate::head::{Buyer, Head};
use crate::place::TOKEN;

pub(crate) enum Letter<'a> {
    Waiting,
    Confirmed,
    Unplaceable,
    Cancelled(Option<&'a str>),
    Dispatched {
        carrier: &'a str,
        tracking: Option<&'a str>,
    },
    Refunded(Money),
}

/// `1299.00 INR`: the same in every language, and exact.
fn plain(money: Money) -> String {
    let unit = 10i64.pow(u32::from(money.currency().exponent()));
    let (whole, rest) = (money.minor() / unit, money.minor() % unit);
    let digits = usize::from(money.currency().exponent());
    let code = money.currency().code();
    if digits == 0 {
        format!("{whole} {code}")
    } else {
        format!("{whole}.{rest:0digits$} {code}")
    }
}

/// Queues a mail, unless the buyer has been forgotten.
pub(crate) async fn send(
    tx: &mut TenantTx,
    vault: &Vault,
    head: &Head,
    letter: Letter<'_>,
) -> Result<(), OrderError> {
    let Some(sealed) = &head.buyer else {
        return Ok(());
    };
    let own = vault.tenant(tx.tenant());
    let buyer = Buyer::open(&own, sealed)?;
    let number = &head.number;
    let total = plain(head.total()?);
    let (subject, mut text) = match letter {
        Letter::Waiting => (
            format!("Order {number} waits for approval"),
            format!("We have your order {number} for {total}. It goes ahead when it is approved."),
        ),
        Letter::Confirmed => (
            format!("Order {number} is confirmed"),
            format!("Thank you. We have your order {number} for {total} and are packing it."),
        ),
        Letter::Unplaceable => (
            format!("Your payment for order {number} is coming back"),
            format!(
                "Your payment for order {number} arrived after its time had ended, and the \
                 products are no longer available. We are returning {total} to the way you paid."
            ),
        ),
        Letter::Cancelled(note) => {
            let mut text = format!("Order {number} was cancelled.");
            if let Some(note) = note {
                let _ = write!(text, "\n\n{note}");
            }
            text.push_str("\n\nIf you had paid, the money goes back to the way you paid.");
            (format!("Order {number} was cancelled"), text)
        }
        Letter::Dispatched { carrier, tracking } => {
            let mut text = format!("A parcel of order {number} is on its way with {carrier}.");
            if let Some(tracking) = tracking {
                let _ = write!(text, " Its tracking number is {tracking}.");
            }
            (format!("Order {number} is on its way"), text)
        }
        Letter::Refunded(amount) => (
            format!("A refund for order {number}"),
            format!(
                "We returned {} for order {number} to the way you paid. A bank can take a few \
                 days to show it.",
                plain(amount)
            ),
        ),
    };
    // Asked now and not when the order was placed, so that a shop that moves behind
    // another website also takes its older orders along.
    let public = lynerrum_storefront::public_address(tx).await?;
    if let Some(url) = public.as_ref().or(head.shop_url.as_ref()) {
        let token = String::from_utf8(own.open(TOKEN, &head.token_sealed)?)
            .map_err(|_| OrderError::Broken("an order's token"))?;
        let _ = write!(
            text,
            "\n\nSee the order: {url}/orders/{number}?token={token}\nKeep this link to yourself. \
             Whoever has it can see the order."
        );
    }
    let _ = write!(text, "\n\n{}", head.shop_name);
    queue_mail(tx, vault, &buyer.email, &subject, &text).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use lynerrum_kernel::Currency;

    use super::*;

    #[test]
    fn amounts_are_exact() {
        assert_eq!(plain(Money::new(129_900, Currency::INR)), "1299.00 INR");
        assert_eq!(plain(Money::new(5, Currency::INR)), "0.05 INR");
    }
}
