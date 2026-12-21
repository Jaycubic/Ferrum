// SPDX-License-Identifier: AGPL-3.0-only

/// One strategy measured once.
pub struct Round {
    pub strategy: &'static str,
    pub millis: u64,
    /// From a buyer asking to the buyer being told, including the wait for a
    /// connection.
    pub latencies_us: Vec<u64>,
    pub errors: u64,
    pub stock: u64,
    /// Units reserved, by the buyers' count or the database's, whichever is more.
    pub reserved: u64,
}

pub struct Report {
    pub rounds: Vec<Round>,
}

impl Report {
    fn of<'a>(&'a self, strategy: &'a str) -> impl Iterator<Item = &'a Round> {
        self.rounds.iter().filter(move |r| r.strategy == strategy)
    }

    /// Median over the rounds of reservations per second.
    pub fn per_second(&self, strategy: &str) -> u64 {
        median(self.of(strategy).map(Round::per_second))
    }

    /// Median over the rounds of a latency percentile, in microseconds.
    pub fn percentile(&self, strategy: &str, percent: usize) -> u64 {
        median(self.of(strategy).map(|r| r.percentile(percent)))
    }

    pub fn errors(&self, strategy: &str) -> u64 {
        self.of(strategy).map(|r| r.errors).sum()
    }

    pub fn oversold(&self, strategy: &str) -> u64 {
        self.of(strategy).map(Round::oversold).sum()
    }

    /// 1 if anything was oversold, else 0.
    pub fn exit_code(&self) -> u8 {
        u8::from(self.rounds.iter().any(|r| r.oversold() > 0))
    }
}

impl Round {
    pub fn per_second(&self) -> u64 {
        self.latencies_us.len() as u64 * 1_000 / self.millis.max(1)
    }

    /// Nearest rank.
    pub fn percentile(&self, percent: usize) -> u64 {
        let mut sorted = self.latencies_us.clone();
        sorted.sort_unstable();
        let rank = (sorted.len() * percent).div_ceil(100).max(1);
        sorted.get(rank - 1).copied().unwrap_or(0)
    }

    fn oversold(&self) -> u64 {
        self.reserved.saturating_sub(self.stock)
    }
}

fn median(values: impl Iterator<Item = u64>) -> u64 {
    let mut values: Vec<u64> = values.collect();
    values.sort_unstable();
    values.get(values.len() / 2).copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(reserved: u64, stock: u64) -> Round {
        Round {
            strategy: "test",
            millis: 1_000,
            latencies_us: vec![1_000; usize::try_from(reserved).unwrap()],
            errors: 0,
            stock,
            reserved,
        }
    }

    #[test]
    fn oversold_is_detected() {
        let report = Report {
            rounds: vec![round(101, 100)],
        };
        assert_eq!(report.oversold("test"), 1);
        assert_eq!(report.exit_code(), 1);
    }

    #[test]
    fn selling_exactly_everything_is_fine() {
        let report = Report {
            rounds: vec![round(100, 100)],
        };
        assert_eq!(report.oversold("test"), 0);
        assert_eq!(report.exit_code(), 0);
    }

    #[test]
    fn figures_are_medians_of_the_rounds() {
        let report = Report {
            rounds: vec![round(100, 900), round(900, 900), round(300, 900)],
        };
        assert_eq!(report.per_second("test"), 300);
        assert_eq!(report.percentile("test", 99), 1_000);
    }

    #[test]
    fn percentile_uses_the_nearest_rank() {
        let mut one = round(100, 100);
        one.latencies_us = (1..=100).rev().collect();
        let report = Report { rounds: vec![one] };
        assert_eq!(report.percentile("test", 50), 50);
        assert_eq!(report.percentile("test", 99), 99);
    }
}
