// SPDX-License-Identifier: AGPL-3.0-only
//! Limits on how often somebody may ask.
//!
//! They live in this process. Nothing depends on them for correctness: a second
//! process, or a restart, only makes them more generous.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher as _, Hash};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::problem::Problem;

/// `burst` requests at once, and after that one `every` so often.
#[derive(Clone, Copy, Debug)]
pub struct Rule {
    pub name: &'static str,
    burst: u32,
    every: Duration,
}

impl Rule {
    pub const fn new(name: &'static str, burst: u32, every: Duration) -> Self {
        Self { name, burst, every }
    }
}

const fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// Everything one address sends. A page with many pictures fits in the burst.
pub const ADDRESS: Rule = Rule::new("address", 600, ms(20));
/// Passwords, codes and invitations from one address.
pub const ADDRESS_SIGN_IN: Rule = Rule::new("address sign-in", 20, ms(6_000));
pub const ADDRESS_QUOTE: Rule = Rule::new("address quote", 60, ms(1_000));
/// Coupon codes typed into a cart: enough for a person, too few to guess one.
pub const ADDRESS_COUPON: Rule = Rule::new("address coupon", 20, ms(6_000));
pub const ADDRESS_CHECKOUT: Rule = Rule::new("address checkout", 15, ms(10_000));
/// Passwords for one account, from everywhere together.
pub const ACCOUNT_SIGN_IN: Rule = Rule::new("account sign-in", 10, ms(60_000));
/// Codes mailed to one person, so that nobody can fill a stranger's inbox.
pub const ACCOUNT_CODE: Rule = Rule::new("account code", 4, ms(300_000));
/// New shops that strangers open, all together.
pub const SIGN_UPS: Rule = Rule::new("sign-ups", 20, ms(180_000));
/// Lists for spreadsheets. Each reads a whole table.
pub const CALLER_EXPORT: Rule = Rule::new("caller export", 10, ms(60_000));
/// Members that one customer adds to an organisation. Each gets a mail.
pub const CUSTOMER_INVITE: Rule = Rule::new("customer invite", 20, ms(60_000));
/// Extensions that a shop adds, and trial runs of them. Both take processor time that
/// all shops share, and a person who writes a rule needs only a few.
pub const TENANT_UPLOAD: Rule = Rule::new("tenant upload", 10, ms(30_000));
pub const TENANT_TRIAL: Rule = Rule::new("tenant trial", 10, ms(6_000));
/// One key, member of staff or customer.
pub const CALLER: Rule = Rule::new("caller", 600, ms(10));
/// One shop, so that a busy one leaves room for the others.
pub const TENANT: Rule = Rule::new("tenant", 4_000, ms(1));

/// Entries kept at once. Each is some 40 bytes.
const CAPACITY: usize = 100_000;
/// Searching for finished entries reads them all, so it is done rarely.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

/// Counts requests with one time stamp for each caller: the moment when their whole
/// burst is free again.
#[derive(Debug)]
pub struct Limiter {
    /// Random, so that nobody can choose keys that collide.
    hasher: RandomState,
    entries: Mutex<Entries>,
    capacity: usize,
    on: bool,
}

#[derive(Debug)]
struct Entries {
    free_at: HashMap<u64, Instant>,
    swept: Option<Instant>,
}

impl Limiter {
    pub fn new(on: bool) -> Self {
        Self::with_capacity(on, CAPACITY)
    }

    fn with_capacity(on: bool, capacity: usize) -> Self {
        Self {
            hasher: RandomState::new(),
            entries: Mutex::new(Entries {
                free_at: HashMap::new(),
                swept: None,
            }),
            capacity,
            on,
        }
    }

    /// Counts one request, or refuses it and says how long to wait. A refused
    /// request does not count, so waiting always helps.
    pub fn check(&self, rule: Rule, who: impl Hash) -> Result<(), Problem> {
        if !self.on {
            return Ok(());
        }
        self.check_at(rule, who, Instant::now()).map_err(|wait| {
            tracing::warn!(rule = rule.name, "too many requests");
            Problem::too_many_requests(wait)
        })
    }

    fn check_at(&self, rule: Rule, who: impl Hash, now: Instant) -> Result<(), Duration> {
        let mut key = self.hasher.hash_one((rule.name, who));
        // A panic elsewhere cannot leave the map half changed.
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if !entries.free_at.contains_key(&key) && entries.free_at.len() >= self.capacity {
            let due = entries.swept.is_none_or(|at| now >= at + SWEEP_EVERY);
            if due {
                entries.free_at.retain(|_, free_at| *free_at > now);
                entries.swept = Some(now);
            }
            if entries.free_at.len() >= self.capacity {
                // Under attack from very many places: newcomers share one entry.
                key = self.hasher.hash_one(rule.name);
            }
        }
        let free_at = entries.free_at.get(&key).copied().unwrap_or(now).max(now);
        let after = free_at + rule.every;
        let latest = now + rule.every * rule.burst;
        if after > latest {
            return Err(after - latest);
        }
        entries.free_at.insert(key, after);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: Rule = Rule::new("test", 3, Duration::from_secs(10));

    fn seconds(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn a_burst_and_then_one_at_a_time() {
        let limiter = Limiter::new(true);
        let start = Instant::now();
        for _ in 0..3 {
            assert!(limiter.check_at(RULE, "a", start).is_ok());
        }
        assert_eq!(limiter.check_at(RULE, "a", start), Err(seconds(10)));
        assert_eq!(
            limiter.check_at(RULE, "a", start + seconds(4)),
            Err(seconds(6))
        );
        assert!(limiter.check_at(RULE, "a", start + seconds(10)).is_ok());
        assert!(limiter.check_at(RULE, "a", start + seconds(10)).is_err());
        // Others are not affected, and a long pause gives no more than one burst.
        assert!(limiter.check_at(RULE, "b", start).is_ok());
        for _ in 0..3 {
            assert!(limiter.check_at(RULE, "a", start + seconds(9_999)).is_ok());
        }
        assert!(limiter.check_at(RULE, "a", start + seconds(9_999)).is_err());
    }

    #[test]
    fn memory_is_bounded() {
        let limiter = Limiter::with_capacity(true, 100);
        let start = Instant::now();
        let refused = (0..1_000)
            .filter(|n| limiter.check_at(RULE, n, start).is_err())
            .count();
        let count = || limiter.entries.lock().unwrap().free_at.len();
        assert!(count() <= 101, "{}", count());
        assert!(refused > 800, "{refused}");
        // Later there is room again.
        assert!(limiter.check_at(RULE, "new", start + seconds(60)).is_ok());
        assert!(count() < 5, "{}", count());
    }
}
