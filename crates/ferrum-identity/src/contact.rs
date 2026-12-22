// SPDX-License-Identifier: AGPL-3.0-only
//! Ways to reach a person, each in one form, so that the same address always has
//! the same keyed hash. None of these types has `Debug`.

use ferrum_vault::{TenantVault, VaultError};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::IdentityError;

/// An email address in lower case.
#[derive(Clone, PartialEq, Eq)]
pub struct Email(String);

impl Email {
    /// Accepts what mail servers in practice accept. Only a code sent to an address
    /// proves that it exists.
    pub fn parse(text: &str) -> Result<Self, IdentityError> {
        const BAD: IdentityError = IdentityError::Invalid("`email` is not an email address");
        let text = text.trim().to_ascii_lowercase();
        let (local, domain) = text.rsplit_once('@').ok_or(BAD)?;
        let local_ok = (1..=64).contains(&local.len())
            && !local.starts_with('.')
            && !local.ends_with('.')
            && !local.contains("..")
            && local
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~.".contains(&b));
        let domain_ok = domain.len() <= 190
            && domain.contains('.')
            && domain.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        if local_ok && domain_ok {
            Ok(Self(text))
        } else {
            Err(BAD)
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn index(&self, vault: &TenantVault) -> Result<Vec<u8>, VaultError> {
        Ok(vault.index("identity.email", self.0.as_bytes())?.to_vec())
    }
}

/// A telephone number as digits, with a `+` before a country code.
#[derive(Clone, PartialEq, Eq)]
pub struct Phone(String);

impl Phone {
    pub fn parse(text: &str) -> Result<Self, IdentityError> {
        const BAD: IdentityError = IdentityError::Invalid("`phone` is not a telephone number");
        let text = text.trim();
        let mut number = String::with_capacity(16);
        for (at, c) in text.char_indices() {
            match c {
                '0'..='9' => number.push(c),
                '+' if at == 0 => number.push(c),
                ' ' | '-' | '(' | ')' | '.' => {}
                _ => return Err(BAD),
            }
        }
        let digits = number.trim_start_matches('+').len();
        // Ten digits, or ten after a zero, is how a number is written within India.
        let national = number.strip_prefix('0').unwrap_or(&number);
        if national.len() == 10 && national.starts_with(['6', '7', '8', '9']) {
            return Ok(Self(format!("+91{national}")));
        }
        if (8..=15).contains(&digits) {
            Ok(Self(number))
        } else {
            Err(BAD)
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn index(&self, vault: &TenantVault) -> Result<Vec<u8>, VaultError> {
        Ok(vault.index("identity.phone", self.0.as_bytes())?.to_vec())
    }
}

/// Checks a person's name: 1 to 100 characters on one line.
pub fn name(text: &str) -> Result<String, IdentityError> {
    line(text, 100).ok_or(IdentityError::Invalid(
        "`name` must have 1 to 100 characters on one line",
    ))
}

fn line(text: &str, max: usize) -> Option<String> {
    let text = text.trim();
    let good =
        !text.is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control);
    good.then(|| text.to_owned())
}

/// A postal address in India.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Address {
    pub name: String,
    pub phone: String,
    pub line1: String,
    pub line2: Option<String>,
    pub city: String,
    /// The two digits that GST uses for a state, such as 29.
    pub state_code: String,
    pub pincode: String,
}

impl Address {
    /// The same address with spaces trimmed, or the rule it breaks.
    pub fn checked(self) -> Result<Self, IdentityError> {
        let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(&self.state_code, 2) {
            return Err(IdentityError::Invalid("`state_code` must be two digits"));
        }
        if !digits(&self.pincode, 6) || self.pincode.starts_with('0') {
            return Err(IdentityError::Invalid("`pincode` must be six digits"));
        }
        Ok(Self {
            name: name(&self.name)?,
            phone: Phone::parse(&self.phone)?.0,
            line1: line(&self.line1, 200).ok_or(IdentityError::Invalid(
                "`line1` must have 1 to 200 characters",
            ))?,
            line2: match self.line2.as_deref().map(str::trim) {
                None | Some("") => None,
                Some(text) => Some(line(text, 200).ok_or(IdentityError::Invalid(
                    "`line2` may have at most 200 characters",
                ))?),
            },
            city: line(&self.city, 100).ok_or(IdentityError::Invalid(
                "`city` must have 1 to 100 characters",
            ))?,
            state_code: self.state_code,
            pincode: self.pincode,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_has_one_form() {
        let one = Email::parse(" Asha.Rao@Example.TEST ").unwrap();
        assert_eq!(one.as_str(), "asha.rao@example.test");
        for bad in [
            "",
            "a",
            "@example.test",
            "a@",
            "a@b",
            "a b@example.test",
            "a@exa mple.test",
            "a\r\nBcc: x@example.test",
            "a@example.test\r\nx",
            "<a@example.test>",
            "a..b@example.test",
            "a@-example.test",
        ] {
            assert!(Email::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_number_has_one_form() {
        for same in ["9800000001", "098000 00001", "+91 98000-00001"] {
            assert_eq!(Phone::parse(same).unwrap().as_str(), "+919800000001");
        }
        for bad in ["", "12", "98000x00001", "9+800000001", &"1".repeat(16)] {
            assert!(Phone::parse(bad).is_err(), "{bad:?}");
        }
    }
}
