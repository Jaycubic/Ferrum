// SPDX-License-Identifier: AGPL-3.0-only
//! Ways to reach a person, each in one form, so that the same address always has
//! the same keyed hash. None of these types has `Debug`.

use lynerrum_kernel::{PlaceError, check_place};
use lynerrum_vault::{TenantVault, VaultError};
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
        check_place(&self.state_code, &self.pincode).map_err(|e| {
            IdentityError::Invalid(match e {
                PlaceError::UnknownState => {
                    "`state_code` is not a GST state code. Choose the state of the address"
                }
                PlaceError::OtherState => {
                    "`state_code` does not fit `pincode`. Choose the state that this pincode is \
                     in, or correct the pincode"
                }
            })
        })?;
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

    fn at(state: &str, pincode: &str) -> Result<Address, IdentityError> {
        Address {
            name: "Asha Example".into(),
            phone: "9800000001".into(),
            line1: "2 Sample Street".into(),
            line2: None,
            city: "Example".into(),
            state_code: state.into(),
            pincode: pincode.into(),
        }
        .checked()
    }

    #[test]
    fn a_state_must_exist() {
        for bad in ["00", "25", "28", "39", "96", "97", "99", "1", "KA", "290"] {
            let Err(IdentityError::Invalid(text)) = at(bad, "560001") else {
                panic!("{bad}");
            };
            assert!(text.starts_with("`state_code`"), "{text}");
        }
    }

    #[test]
    fn a_state_must_fit_the_pincode() {
        // Capitals, places with a state of their own inside another, and prefixes
        // that states share.
        for (state, pincode) in [
            ("07", "110001"),
            ("27", "400001"),
            ("29", "560001"),
            ("36", "500034"),
            ("37", "500034"),
            ("30", "403001"),
            ("27", "403001"),
            ("26", "396210"),
            ("24", "396001"),
            ("26", "362520"),
            ("34", "605001"),
            ("33", "605001"),
            ("34", "533464"),
            ("34", "673310"),
            ("32", "673310"),
            ("31", "682555"),
            ("35", "744101"),
            ("11", "737101"),
            ("38", "194101"),
            ("01", "194101"),
            ("05", "248001"),
            ("09", "248001"),
            ("04", "160017"),
            ("03", "160055"),
        ] {
            assert!(at(state, pincode).is_ok(), "{state} {pincode}");
        }
        for (state, pincode) in [
            ("29", "400001"),
            ("27", "560001"),
            ("06", "110001"),
            ("07", "201301"),
            ("30", "400001"),
            ("36", "520001"),
            ("19", "781001"),
        ] {
            let Err(IdentityError::Invalid(text)) = at(state, pincode) else {
                panic!("{state} {pincode}");
            };
            assert!(text.contains("`state_code`") && text.contains("`pincode`"));
        }
    }

    #[test]
    fn a_pincode_that_the_list_does_not_know_is_accepted() {
        // The army's post, and a prefix between two ranges.
        for state in ["01", "13", "29"] {
            assert!(at(state, "900056").is_ok() && at(state, "199001").is_ok());
        }
    }
}
