// SPDX-License-Identifier: AGPL-3.0-only
//! Codes from an authenticator application, as RFC 6238 describes, in the one form
//! that all of them support: SHA-1, 30 seconds, six digits.

use std::time::{SystemTime, UNIX_EPOCH};

use ring::hmac;

pub const SECRET_LEN: usize = 20;
const PERIOD: u64 = 30;

/// The number of the 30 seconds we are in.
#[must_use]
pub fn step_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() / PERIOD)
}

#[must_use]
pub fn code(secret: &[u8], step: u64) -> String {
    // SHA-1 is weak against collisions, which do not matter in an HMAC.
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let tag = tag.as_ref();
    let at = usize::from(tag[tag.len() - 1] & 15);
    let number = u32::from_be_bytes([tag[at] & 0x7f, tag[at + 1], tag[at + 2], tag[at + 3]]);
    format!("{:06}", number % 1_000_000)
}

/// The step that `given` belongs to, if it is newer than `last_used`. One step
/// before and after now is accepted, because clocks differ.
#[must_use]
pub fn matching_step(secret: &[u8], given: &str, now: u64, last_used: u64) -> Option<u64> {
    (now.saturating_sub(1)..=now + 1)
        .filter(|step| *step > last_used)
        .find(|step| code(secret, *step) == given)
}

/// Base32 without padding, as authenticators read it.
#[must_use]
pub fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in bytes {
        buffer = (buffer << 8 | u32::from(*byte)) & 0xffff;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[(buffer >> bits & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[(buffer << (5 - bits) & 31) as usize]));
    }
    out
}

/// What the picture to scan says.
#[must_use]
pub fn uri(secret: &[u8], shop: &str, account: &str) -> String {
    let encode = |text: &str| {
        let mut out = String::new();
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
                out.push(char::from(byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    };
    let (shop, account) = (encode(shop), encode(account));
    let secret = base32(secret);
    format!("otpauth://totp/{shop}:{account}?secret={secret}&issuer={shop}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"12345678901234567890";

    #[test]
    fn agrees_with_rfc_6238() {
        for (seconds, expected) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(code(SECRET, seconds / PERIOD), expected);
        }
    }

    #[test]
    fn a_code_works_once_and_near_its_time() {
        let given = code(SECRET, 100);
        for now in 99..=101 {
            assert_eq!(matching_step(SECRET, &given, now, 0), Some(100));
        }
        assert_eq!(matching_step(SECRET, &given, 102, 0), None);
        assert_eq!(matching_step(SECRET, &given, 98, 0), None);
        assert_eq!(matching_step(SECRET, &given, 100, 100), None);
    }

    #[test]
    fn base32_agrees_with_rfc_4648() {
        for (plain, expected) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(base32(plain.as_bytes()), expected);
        }
    }

    #[test]
    fn the_uri_escapes_names() {
        assert_eq!(
            uri(b"foobar", "A & B", "x@example.test"),
            "otpauth://totp/A%20%26%20B:x%40example.test?secret=MZXW6YTBOI&issuer=A%20%26%20B"
        );
    }
}
