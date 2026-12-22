// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use argon2::password_hash::{PasswordHash, SaltString};
use argon2::{Algorithm, Argon2, Params, PasswordHasher as _, PasswordVerifier as _, Version};
use tokio::sync::Semaphore;

use crate::{Email, IdentityError};

const MIN_CHARS: usize = 12;
/// Long enough for any phrase, short enough that hashing it is not work.
const MAX_BYTES: usize = 256;
const COMMON: &str = include_str!("common_passwords.txt");

/// Hashing is slow on purpose. This many at once, whatever arrives, leaves the
/// other cores and the memory to shoppers.
static GATE: Semaphore = Semaphore::const_new(3);
const PATIENCE: Duration = Duration::from_secs(3);

/// A password that is good enough to use. It has no `Debug`.
pub struct NewPassword(String);

impl NewPassword {
    pub fn new(text: String, email: &Email) -> Result<Self, IdentityError> {
        if text.chars().count() < MIN_CHARS {
            return Err(IdentityError::WeakPassword(
                "Use at least 12 characters. A few words in a row are easy to remember.",
            ));
        }
        if text.len() > MAX_BYTES {
            return Err(IdentityError::WeakPassword("Use at most 256 bytes."));
        }
        let lower = text.to_lowercase();
        // `Password2026!` is as common as `password`.
        let stem = lower.trim_matches(|c: char| !c.is_alphabetic());
        let mut different: Vec<char> = lower.chars().collect();
        different.sort_unstable();
        different.dedup();
        let local = email.as_str().split('@').next().unwrap_or_default();
        let common = COMMON.lines().any(|line| line == lower || line == stem)
            || different.len() < 5
            || lower == email.as_str()
            || stem == local.trim_matches(|c: char| !c.is_alphabetic()) && !stem.is_empty();
        if common {
            return Err(IdentityError::WeakPassword(
                "Many people use this password, or it is easy to guess. Choose another.",
            ));
        }
        Ok(Self(text))
    }

    pub(crate) async fn hash(self) -> Result<String, IdentityError> {
        run(move || {
            let mut salt = [0u8; 16];
            getrandom::fill(&mut salt).map_err(|_| IdentityError::Hash)?;
            let salt = SaltString::encode_b64(&salt).map_err(|_| IdentityError::Hash)?;
            hasher()?
                .hash_password(self.0.as_bytes(), &salt)
                .map(|hash| hash.to_string())
                .map_err(|_| IdentityError::Hash)
        })
        .await
    }
}

/// Compares a password with a stored hash. With no hash it does the same work and
/// says no, so that an unknown address takes as long as a known one.
pub async fn matches(password: String, stored: Option<String>) -> Result<bool, IdentityError> {
    if password.len() > MAX_BYTES {
        return Ok(false);
    }
    run(move || match stored {
        Some(stored) => {
            let stored = PasswordHash::new(&stored).map_err(|_| IdentityError::Hash)?;
            Ok(hasher()?
                .verify_password(password.as_bytes(), &stored)
                .is_ok())
        }
        None => {
            let mut out = [0u8; 32];
            hasher()?
                .hash_password_into(password.as_bytes(), &[0u8; 16], &mut out)
                .map_err(|_| IdentityError::Hash)?;
            Ok(false)
        }
    })
    .await
}

/// OWASP's setting for argon2id: 19 MiB, two passes, one lane.
fn hasher() -> Result<Argon2<'static>, IdentityError> {
    let params = Params::new(19 * 1024, 2, 1, Some(32)).map_err(|_| IdentityError::Hash)?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

async fn run<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, IdentityError> + Send + 'static,
) -> Result<T, IdentityError> {
    let permit = tokio::time::timeout(PATIENCE, GATE.acquire())
        .await
        .map_err(|_| IdentityError::Overloaded)?
        .map_err(|_| IdentityError::Overloaded)?;
    // The permit goes with the work: a caller who leaves does not free a place
    // while the hashing goes on.
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|_| IdentityError::Hash)?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email() -> Email {
        Email::parse("asha.the.manager@example.test").unwrap()
    }

    #[test]
    fn weak_passwords_are_refused() {
        for weak in [
            "",
            "short",
            "elevenchars",
            "passwordpassword",
            "Password2026!",
            "Welcome@12345",
            "qwertyuiop123",
            "aaaaaaaaaaaaaaaa",
            "abababababab",
            "123456789012",
            "asha.the.manager@example.test",
            "Asha.The.Manager99",
            &"x1y2z".repeat(60),
        ] {
            assert!(
                NewPassword::new(weak.to_owned(), &email()).is_err(),
                "{weak}"
            );
        }
        for good in ["teal ladder orbit", "gT7#mq9!Lw2z", "चाय और बिस्कुट शाम को"]
        {
            assert!(
                NewPassword::new(good.to_owned(), &email()).is_ok(),
                "{good}"
            );
        }
    }

    #[tokio::test]
    async fn only_the_right_password_matches() {
        let password = format!("teal ladder {}", crate::token::recovery_code().unwrap());
        let hash = NewPassword::new(password.clone(), &email()).unwrap();
        let hash = hash.hash().await.unwrap();
        assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(matches(password.clone(), Some(hash.clone())).await.unwrap());
        assert!(
            !matches(password.replace("ladder", "laddeR"), Some(hash))
                .await
                .unwrap()
        );
        assert!(!matches(password, None).await.unwrap());
    }

    #[tokio::test]
    async fn hashing_never_uses_more_than_its_share_of_cores() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NOW: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        let mut all = tokio::task::JoinSet::new();
        for _ in 0..12 {
            all.spawn(run(|| {
                let now = NOW.fetch_add(1, Ordering::SeqCst) + 1;
                MOST.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(20));
                NOW.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            }));
        }
        while let Some(done) = all.join_next().await {
            done.unwrap().unwrap();
        }
        assert!(MOST.load(Ordering::SeqCst) <= 3);
    }
}
