// SPDX-License-Identifier: AGPL-3.0-only
//! What text from a tenant may look like.

use crate::{StorefrontError, invalid};

type Check = Result<(), StorefrontError>;

/// Visible text of a limited length, without the marks that turn its direction
/// round and so make a line read as something else.
pub fn text(field: &str, value: &str, longest: usize) -> Check {
    if value.trim().is_empty() || value.trim() != value {
        return Err(invalid(format!(
            "`{field}` must not be empty or have spaces around it"
        )));
    }
    if value.chars().count() > longest {
        return Err(invalid(format!(
            "`{field}` is longer than {longest} characters"
        )));
    }
    let hidden = |c: char| {
        (c.is_control() && c != '\n')
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if value.chars().any(hidden) {
        return Err(invalid(format!("`{field}` has an invisible character")));
    }
    Ok(())
}

pub fn at_most(field: &str, count: usize, most: usize) -> Check {
    if count > most {
        return Err(invalid(format!("`{field}` has more than {most} entries")));
    }
    Ok(())
}

pub fn digits(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|b| b.is_ascii_digit())
}

pub fn email(field: &str, value: &str) -> Check {
    let good = value.len() <= 254
        && value.is_ascii()
        && value.bytes().all(|b| b.is_ascii_graphic())
        && !value.contains(['<', '>', '"', '\'', '(', ')', ',', ';', ':', '\\'])
        && value.split_once('@').is_some_and(|(name, host)| {
            !name.is_empty() && host.contains('.') && !host.contains('@') && !host.ends_with('.')
        });
    if good {
        Ok(())
    } else {
        Err(invalid(format!("`{field}` is not an email address")))
    }
}

pub fn phone(field: &str, value: &str) -> Check {
    let count = value.bytes().filter(u8::is_ascii_digit).count();
    let shape = value
        .bytes()
        .enumerate()
        .all(|(i, b)| b.is_ascii_digit() || b == b' ' || b == b'-' || (b == b'+' && i == 0));
    if shape && (6..=15).contains(&count) && value.len() <= 24 {
        Ok(())
    } else {
        Err(invalid(format!(
            "`{field}` must be a phone number, such as +91 98765 43210"
        )))
    }
}

/// An Indian tax number, with its check character.
pub fn gstin(field: &str, value: &str) -> Check {
    const SET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let shape = value.len() == 15
        && value.bytes().enumerate().all(|(i, b)| match i {
            0 | 1 | 7..=10 => b.is_ascii_digit(),
            2..=6 | 11 => b.is_ascii_uppercase(),
            13 => b == b'Z',
            _ => b.is_ascii_digit() || b.is_ascii_uppercase(),
        });
    let place = |b: u8| SET.iter().position(|c| *c == b);
    let sum: Option<usize> = value
        .bytes()
        .take(14)
        .enumerate()
        .try_fold(0, |sum, (i, b)| {
            let product = place(b)? * (1 + i % 2);
            Some(sum + product / 36 + product % 36)
        });
    let right = sum.map(|sum| (36 - sum % 36) % 36) == value.bytes().last().and_then(place);
    if shape && right {
        Ok(())
    } else {
        Err(invalid(format!("`{field}` is not a valid GSTIN")))
    }
}

/// A page of this shop, or a secure page elsewhere. Never a script.
pub fn link(field: &str, value: &str) -> Check {
    let plain = value.len() <= 500
        && value.bytes().all(|b| b.is_ascii_graphic())
        && !value.contains(['\\', '"', '\'', '<', '>', '`']);
    let local = value.starts_with('/') && !value.starts_with("//");
    let secure = value
        .strip_prefix("https://")
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_alphanumeric()));
    if plain && (local || secure) {
        Ok(())
    } else {
        Err(invalid(format!(
            "`{field}` must be a path such as /c/shirts, or start with https://"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gstin_needs_its_check_character() {
        assert!(gstin("g", "27AAPFU0939F1ZV").is_ok());
        for bad in [
            "27AAPFU0939F1ZW",
            "27aapfu0939f1zv",
            "27AAPFU0939F1Z",
            "",
            "é7AAPFU0939F1Z",
        ] {
            assert!(gstin("g", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn links_cannot_run_or_leave_unnoticed() {
        for good in ["/", "/c/shirts?sort=new", "https://example.test/a"] {
            assert!(link("l", good).is_ok(), "{good}");
        }
        for bad in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "data:text/html,x",
            "//evil.test",
            "/\\evil.test",
            "http://example.test",
            "https://",
            "https:///x",
            "",
            "/a b",
            "/\"onclick=",
            "/a\u{0}",
            " /a",
        ] {
            assert!(link("l", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn contacts_have_the_right_shape() {
        assert!(email("e", "help@example.test").is_ok());
        for bad in [
            "help",
            "@example.test",
            "a@b",
            "a b@example.test",
            "a@b@c.test",
            "<a>@b.test",
        ] {
            assert!(email("e", bad).is_err(), "{bad}");
        }
        assert!(phone("p", "+91 98765 43210").is_ok());
        for bad in ["", "12345", "98765+43210", "call me"] {
            assert!(phone("p", bad).is_err(), "{bad}");
        }
    }
}
