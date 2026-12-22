// SPDX-License-Identifier: AGPL-3.0-only
//! Quotes that anybody can check with the shop's published key.
//!
//! The signed bytes are the quote as **canonical JSON**, so that a program in any
//! language can make them again from the quote it received:
//!
//! 1. Remove the member `signature`. Keep all others, also those that are null.
//! 2. Sort the members of every object by name, by the bytes of the name. All names
//!    are ASCII. Keep the order of arrays.
//! 3. Write no spaces or line breaks between tokens.
//! 4. Write whole numbers with their digits only, and a `-` in front when negative.
//!    There are no other numbers, and none is beyond 2^53 - 1.
//! 5. In strings escape only `"` and `\` with a backslash, and control characters
//!    below U+0020 as `\b`, `\t`, `\n`, `\f`, `\r`, or `\u00` and two lower-case
//!    hexadecimal digits. Write everything else as it is.
//! 6. Encode as UTF-8.
//!
//! This is RFC 8785 for the values that quotes have, and what `JSON.stringify` gives
//! in JavaScript once the members are sorted. `clients/ts/test-vectors/quote.json` has
//! an example with its key and signature.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lynerrum_vault::TenantVault;
use serde_json::Value;
use time::{Duration, OffsetDateTime};

use crate::{PricingError, Quote};

/// How long a quote holds.
pub const QUOTE_LIFETIME: Duration = Duration::minutes(15);
const PURPOSE: &str = "quote";

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    #[error("the signature does not fit this quote and this shop")]
    BadSignature,
    #[error("the quote has expired")]
    Expired,
}

/// The JSON of a value as the rules above say, without step 1.
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn write(value: &Value, out: &mut String) {
    match value {
        Value::Object(members) => {
            // Not left to the map, whose order depends on a feature of the library.
            let mut names: Vec<&String> = members.keys().collect();
            names.sort_unstable();
            out.push('{');
            for (i, name) in names.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(&Value::String(name.clone()), out);
                out.push(':');
                write(&members[name], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(item, out);
            }
            out.push(']');
        }
        // For these the library already writes what the rules ask.
        plain => out.push_str(&plain.to_string()),
    }
}

/// What is signed.
fn message(quote: &Quote) -> Result<String, PricingError> {
    let mut value =
        serde_json::to_value(quote).map_err(|_| PricingError::Broken("a quote is not JSON"))?;
    if let Some(members) = value.as_object_mut() {
        members.remove("signature");
    }
    Ok(canonical_json(&value))
}

pub fn sign_quote(vault: &TenantVault, quote: &mut Quote) -> Result<(), PricingError> {
    let signature = vault.signer(PURPOSE)?.sign(message(quote)?.as_bytes());
    quote.signature = URL_SAFE_NO_PAD.encode(signature);
    Ok(())
}

/// The key that checks a shop's quotes, in base64url.
pub fn public_key(vault: &TenantVault) -> Result<String, PricingError> {
    Ok(URL_SAFE_NO_PAD.encode(vault.signer(PURPOSE)?.public_key()))
}

/// Checks that this shop made the quote, that nothing in it was changed, and that it
/// still holds.
pub fn verify_quote(
    public_key: &str,
    quote: &Quote,
    now: OffsetDateTime,
) -> Result<(), VerifyError> {
    let bad = |_| VerifyError::BadSignature;
    let key = URL_SAFE_NO_PAD.decode(public_key).map_err(bad)?;
    let signature = URL_SAFE_NO_PAD.decode(&quote.signature).map_err(bad)?;
    let message = message(quote).map_err(|_| VerifyError::BadSignature)?;
    if !lynerrum_vault::verify(&key, message.as_bytes(), &signature) {
        return Err(VerifyError::BadSignature);
    }
    if now >= quote.expires_at {
        return Err(VerifyError::Expired);
    }
    Ok(())
}
