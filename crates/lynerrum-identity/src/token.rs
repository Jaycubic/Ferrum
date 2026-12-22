// SPDX-License-Identifier: AGPL-3.0-only

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lynerrum_vault::{TenantVault, VaultError};

const BYTES: usize = 32;

/// 256 random bits that prove something to whoever holds them. Only a keyed hash
/// is stored, so nobody who reads the database can use one.
#[derive(Clone)]
pub struct Token(String);

impl Token {
    pub fn generate() -> Result<Self, VaultError> {
        let mut bytes = [0u8; BYTES];
        getrandom::fill(&mut bytes).map_err(|_| VaultError::Crypto)?;
        Ok(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    /// `None` for text that cannot be a token.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(text).ok()?;
        (bytes.len() == BYTES).then(|| Self(text.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn hash(&self, vault: &TenantVault, purpose: &str) -> Result<Vec<u8>, VaultError> {
        Ok(vault.index(purpose, self.0.as_bytes())?.to_vec())
    }
}

/// `length` random digits.
pub(crate) fn digits(length: usize) -> Result<String, VaultError> {
    pick(b"0123456789", length)
}

/// A code to write on paper: no letters or digits that look alike.
pub(crate) fn recovery_code() -> Result<String, VaultError> {
    let code = pick(b"abcdefghjkmnpqrstuvwxyz23456789", 12)?;
    let (a, rest) = code.split_at(4);
    let (b, c) = rest.split_at(4);
    Ok(format!("{a}-{b}-{c}"))
}

fn pick(alphabet: &[u8], length: usize) -> Result<String, VaultError> {
    // Bytes past the last whole run of the alphabet would favour its first letters.
    let fair = 256 - 256 % alphabet.len();
    let mut out = String::with_capacity(length);
    let mut bytes = [0u8; 32];
    while out.len() < length {
        getrandom::fill(&mut bytes).map_err(|_| VaultError::Crypto)?;
        for byte in bytes.iter().map(|b| usize::from(*b)).filter(|b| *b < fair) {
            if out.len() < length {
                out.push(char::from(alphabet[byte % alphabet.len()]));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_long_and_differ() {
        let (a, b) = (Token::generate().unwrap(), Token::generate().unwrap());
        assert_eq!(a.as_str().len(), 43);
        assert_ne!(a.as_str(), b.as_str());
        assert!(Token::parse(a.as_str()).is_some());
        for bad in ["", "abc", &"A".repeat(44), &"/".repeat(43)] {
            assert!(Token::parse(bad).is_none());
        }
    }

    #[test]
    fn codes_have_their_shape() {
        let code = digits(6).unwrap();
        assert!(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(recovery_code().unwrap().len(), 14);
    }
}
