// SPDX-License-Identifier: AGPL-3.0-only
//! Where a shop's days begin. Invoices are dated in India, and so are reports and
//! statements, or they would not agree. There is no setting for it yet. India has
//! no summer time, so the distance from UTC is all there is to know.

use time::{Date, OffsetDateTime, UtcOffset};

/// The name that PostgreSQL knows it by.
pub const TIME_ZONE: &str = "Asia/Kolkata";

const OFFSET: UtcOffset = match UtcOffset::from_hms(5, 30, 0) {
    Ok(offset) => offset,
    Err(_) => UtcOffset::UTC,
};

/// The shop's date at this moment.
#[must_use]
pub fn local_date(at: OffsetDateTime) -> Date {
    at.to_offset(OFFSET).date()
}

/// The moment when this day begins in the shop.
#[must_use]
pub fn day_start(day: Date) -> OffsetDateTime {
    day.midnight().assume_offset(OFFSET)
}

#[cfg(test)]
mod tests {
    use time::{Duration, Month};

    use super::*;

    #[test]
    fn a_day_begins_before_it_does_in_greenwich() {
        let day = Date::from_calendar_date(2026, Month::April, 1).unwrap();
        let start = day_start(day);
        let there = start.to_offset(UtcOffset::UTC);
        assert_eq!((there.day(), there.hour(), there.minute()), (31, 18, 30));
        assert_eq!(local_date(start), day);
        assert_eq!(
            local_date(start - Duration::seconds(1)),
            day - Duration::DAY
        );
    }
}
