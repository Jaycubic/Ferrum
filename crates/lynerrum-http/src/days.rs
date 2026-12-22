// SPDX-License-Identifier: AGPL-3.0-only
//! Days in the part of an address after `?`. They are days of the shop.

use lynerrum_storefront::local_date;
use serde::Deserialize;
use time::format_description::well_known::Iso8601;
use time::{Date, OffsetDateTime};

use crate::problem::Problem;

/// The most days that one answer covers.
pub const MAX_DAYS: i64 = 366;

fn wrong(detail: &'static str) -> Problem {
    Problem::refused("invalid_query", detail)
}

/// A day such as 2026-04-01, and no other way to write it.
pub fn day(text: &str) -> Result<Date, Problem> {
    Date::parse(text, &Iso8601::DATE)
        .ok()
        .filter(|day| day.to_string() == text)
        .ok_or_else(|| wrong("A day must be written as 2026-04-01."))
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Days {
    from: Option<String>,
    to: Option<String>,
}

impl Days {
    /// Both days are included. Without them it is this month until today.
    pub fn range(&self) -> Result<(Date, Date), Problem> {
        range(self.from.as_deref(), self.to.as_deref())
    }
}

pub fn range(from: Option<&str>, to: Option<&str>) -> Result<(Date, Date), Problem> {
    let to = match to {
        Some(text) => day(text)?,
        None => today(),
    };
    let from = match from {
        Some(text) => day(text)?,
        None => to.replace_day(1).unwrap_or(to),
    };
    if !(0..MAX_DAYS).contains(&(to - from).whole_days()) || to.next_day().is_none() {
        return Err(wrong(
            "`from` must not be after `to`, and an answer covers at most 366 days.",
        ));
    }
    Ok((from, to))
}

pub fn today() -> Date {
    local_date(OffsetDateTime::now_utc())
}

/// The first and the last day of a month such as 2026-04.
pub fn month(text: &str) -> Result<(Date, Date), Problem> {
    let first = Some(text)
        .filter(|text| text.len() == 7)
        .and_then(|text| day(&format!("{text}-01")).ok())
        .ok_or_else(|| wrong("A month must be written as 2026-04."))?;
    let last = first
        .replace_day(first.month().length(first.year()))
        .map_err(|_| wrong("There is no such month."))?;
    Ok((first, last))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_read_strictly() {
        assert_eq!(day("2026-04-01").unwrap().to_string(), "2026-04-01");
        for bad in [
            "",
            "2026-4-1",
            "20260401",
            "2026-02-30",
            "2026-W14-3",
            "2026-04-01T00",
        ] {
            assert!(day(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_range_is_at_most_a_leap_year() {
        assert!(range(Some("2028-01-01"), Some("2028-12-31")).is_ok());
        assert!(range(Some("2028-01-01"), Some("2029-01-01")).is_err());
        assert!(range(Some("2028-01-02"), Some("2028-01-01")).is_err());
        assert!(range(None, None).is_ok());
    }

    #[test]
    fn a_month_ends_on_its_last_day() {
        let (first, last) = month("2028-02").unwrap();
        assert_eq!(first.to_string(), "2028-02-01");
        assert_eq!(last.to_string(), "2028-02-29");
        assert!(month("2028-13").is_err() && month("2028-2").is_err());
    }
}
