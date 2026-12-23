// SPDX-License-Identifier: AGPL-3.0-only

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lynerrum_vault::{TenantVault, VaultError};

const BYTES: usize = 24;
/// Without letters and digits that look alike.
const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 192 random bits that open a cart or an order to whoever holds them. The database
/// has only a keyed hash, or a sealed copy.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub(crate) fn generate() -> Result<Self, VaultError> {
        let mut bytes = [0u8; BYTES];
        getrandom::fill(&mut bytes).map_err(|_| VaultError::Crypto)?;
        Ok(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    /// `None` for text that cannot be one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(text).ok()?;
        (bytes.len() == BYTES).then(|| Self(text.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn hash(&self, vault: &TenantVault, purpose: &str) -> Result<Vec<u8>, VaultError> {
        Ok(vault.index(purpose, self.0.as_bytes())?.to_vec())
    }
}

/// A number for an order. It is random, so it tells nobody how much a shop sells,
/// and orders need no counter to queue for. The hyphens keep it readable and keep
/// ten digits, which could be a telephone number, from standing together.
pub(crate) fn order_number() -> Result<String, VaultError> {
    // Bytes past the last whole run of the alphabet would favour its first letters.
    let fair = 256 - 256 % ALPHABET.len();
    let mut out = String::from("F");
    let mut left = 9;
    while left > 0 {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| VaultError::Crypto)?;
        for byte in bytes.iter().map(|b| usize::from(*b)).filter(|b| *b < fair) {
            if left == 0 {
                break;
            }
            if left % 3 == 0 {
                out.push('-');
            }
            out.push(char::from(ALPHABET[byte % ALPHABET.len()]));
            left -= 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_one_shape() {
        for _ in 0..200 {
            let number = order_number().unwrap();
            assert_eq!(number.len(), 13, "{number}");
            assert!(number.starts_with("F-"));
            assert_eq!(number.matches('-').count(), 3);
        }
    }

    #[test]
    fn a_secret_is_read_back() {
        let secret = Secret::generate().unwrap();
        assert_eq!(
            Secret::parse(secret.as_str()).map(|s| s.0),
            Some(secret.0.clone())
        );
        assert!(Secret::parse("short").is_none());
        assert!(Secret::parse("").is_none());
    }
}
