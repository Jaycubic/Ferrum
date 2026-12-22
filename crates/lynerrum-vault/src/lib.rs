// SPDX-License-Identifier: AGPL-3.0-only
//! Keys for Lynerrum.
//!
//! One master key, kept outside the database, gives each tenant its own keys. A
//! copy of the database alone therefore shows no names, addresses or secrets, and
//! one tenant's sealed value cannot be opened as another's. `purpose` keeps uses
//! apart: a value sealed for one purpose does not open for another.

use std::fmt;

use lynerrum_kernel::TenantId;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use ring::{hkdf, hmac};

/// First byte of every sealed value, so that the format can change later.
const VERSION: u8 = 1;
const KEY_LEN: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("the master key must be 64 hexadecimal characters")]
    BadMasterKey,
    /// Changed, cut short, or sealed for another tenant or purpose.
    #[error("the sealed value cannot be opened")]
    CannotOpen,
    #[error("the system gave no random numbers, or refused a key")]
    Crypto,
}

/// The master key. It never appears in `Debug` output.
#[derive(Clone)]
pub struct Vault {
    master: hkdf::Prk,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Vault(..)")
    }
}

impl Vault {
    /// Reads a master key of 32 random bytes written as 64 hexadecimal characters.
    pub fn from_hex(text: &str) -> Result<Self, VaultError> {
        let text = text.trim().as_bytes();
        if text.len() != KEY_LEN * 2 {
            return Err(VaultError::BadMasterKey);
        }
        let mut key = [0u8; KEY_LEN];
        for (byte, pair) in key.iter_mut().zip(text.chunks_exact(2)) {
            *byte = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        let master = hkdf::Salt::new(hkdf::HKDF_SHA256, b"lynerrum master v1").extract(&key);
        Ok(Self { master })
    }

    /// The keys of one tenant.
    #[must_use]
    pub fn tenant(&self, tenant: TenantId) -> TenantVault {
        TenantVault {
            master: self.master.clone(),
            scope: *tenant.0.as_bytes(),
        }
    }

    /// Keys of the installation itself, for operators' secrets.
    #[must_use]
    pub fn platform(&self) -> TenantVault {
        TenantVault {
            master: self.master.clone(),
            scope: [0; 16],
        }
    }
}

fn digit(c: u8) -> Result<u8, VaultError> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(VaultError::BadMasterKey),
    }
}

/// One tenant's keys.
#[derive(Clone)]
pub struct TenantVault {
    master: hkdf::Prk,
    scope: [u8; 16],
}

impl fmt::Debug for TenantVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TenantVault(..)")
    }
}

impl TenantVault {
    fn key(&self, usage: &[u8], purpose: &str) -> Result<[u8; KEY_LEN], VaultError> {
        let mut key = [0u8; KEY_LEN];
        self.master
            .expand(&[usage, &self.scope, purpose.as_bytes()], hkdf::HKDF_SHA256)
            .and_then(|okm| okm.fill(&mut key))
            .map_err(|_| VaultError::Crypto)?;
        Ok(key)
    }

    fn cipher(&self, purpose: &str) -> Result<LessSafeKey, VaultError> {
        UnboundKey::new(&CHACHA20_POLY1305, &self.key(b"seal", purpose)?)
            .map(LessSafeKey::new)
            .map_err(|_| VaultError::Crypto)
    }

    /// Encrypts a value. Sealing the same value twice gives different bytes.
    pub fn seal(&self, purpose: &str, plain: &[u8]) -> Result<Vec<u8>, VaultError> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| VaultError::Crypto)?;
        let mut sealed = plain.to_vec();
        self.cipher(purpose)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from([VERSION]),
                &mut sealed,
            )
            .map_err(|_| VaultError::Crypto)?;
        let mut out = Vec::with_capacity(1 + NONCE_LEN + sealed.len());
        out.push(VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    /// Decrypts what [`Self::seal`] made for the same tenant and purpose.
    pub fn open(&self, purpose: &str, sealed: &[u8]) -> Result<Vec<u8>, VaultError> {
        let (&version, rest) = sealed.split_first().ok_or(VaultError::CannotOpen)?;
        if version != VERSION || rest.len() < NONCE_LEN {
            return Err(VaultError::CannotOpen);
        }
        let (nonce, body) = rest.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| VaultError::CannotOpen)?;
        let mut body = body.to_vec();
        let plain = self
            .cipher(purpose)?
            .open_in_place(nonce, Aad::from([VERSION]), &mut body)
            .map_err(|_| VaultError::CannotOpen)?;
        Ok(plain.to_vec())
    }

    /// A keyed hash, to find a sealed value again without opening every row. Bring
    /// the value to one form first, for example lower case for an email address.
    pub fn index(&self, purpose: &str, value: &[u8]) -> Result<[u8; 32], VaultError> {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.key(b"index", purpose)?);
        hmac::sign(&key, value)
            .as_ref()
            .try_into()
            .map_err(|_| VaultError::Crypto)
    }

    /// An Ed25519 key pair for signatures that others can check.
    pub fn signer(&self, purpose: &str) -> Result<Signer, VaultError> {
        Ed25519KeyPair::from_seed_unchecked(&self.key(b"sign", purpose)?)
            .map(Signer)
            .map_err(|_| VaultError::Crypto)
    }
}

pub struct Signer(Ed25519KeyPair);

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Signer(..)")
    }
}

impl Signer {
    #[must_use]
    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.0.sign(message).as_ref().to_vec()
    }

    #[must_use]
    pub fn public_key(&self) -> Vec<u8> {
        self.0.public_key().as_ref().to_vec()
    }
}

/// Checks a signature with a published key.
#[must_use]
pub fn verify(public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(message, signature)
        .is_ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use uuid::Uuid;

    use super::*;

    const MASTER: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    fn two() -> (TenantVault, TenantVault) {
        let vault = Vault::from_hex(MASTER).unwrap();
        (
            vault.tenant(TenantId(Uuid::from_u128(1))),
            vault.tenant(TenantId(Uuid::from_u128(2))),
        )
    }

    #[test]
    fn opens_only_for_the_same_tenant_and_purpose() {
        let (a, b) = two();
        let sealed = a.seal("email", b"x@example.test").unwrap();
        assert_eq!(a.open("email", &sealed).unwrap(), b"x@example.test");
        assert!(b.open("email", &sealed).is_err());
        assert!(a.open("phone", &sealed).is_err());
        assert_ne!(sealed, a.seal("email", b"x@example.test").unwrap());
    }

    #[test]
    fn refuses_changed_and_short_values() {
        let (a, _) = two();
        let sealed = a.seal("email", b"hello").unwrap();
        for i in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[i] ^= 1;
            assert!(a.open("email", &bad).is_err(), "byte {i}");
            assert!(a.open("email", &sealed[..i]).is_err(), "length {i}");
        }
    }

    #[test]
    fn index_is_stable_and_differs_by_tenant() {
        let (a, b) = two();
        assert_eq!(a.index("e", b"v").unwrap(), a.index("e", b"v").unwrap());
        assert_ne!(a.index("e", b"v").unwrap(), b.index("e", b"v").unwrap());
        assert_ne!(a.index("e", b"v").unwrap(), a.index("f", b"v").unwrap());
    }

    #[test]
    fn signatures_check_only_with_the_right_key() {
        let (a, b) = two();
        let (a, b) = (a.signer("quote").unwrap(), b.signer("quote").unwrap());
        let signature = a.sign(b"message");
        assert!(verify(&a.public_key(), b"message", &signature));
        assert!(!verify(&a.public_key(), b"massage", &signature));
        assert!(!verify(&b.public_key(), b"message", &signature));
    }

    #[test]
    fn bad_master_keys_are_refused_and_never_printed() {
        assert!(Vault::from_hex("").is_err());
        assert!(Vault::from_hex(&"g".repeat(64)).is_err());
        assert!(Vault::from_hex(&"é".repeat(32)).is_err());
        assert_eq!(
            format!("{:?}", Vault::from_hex(MASTER).unwrap()),
            "Vault(..)"
        );
    }
}
