// SPDX-License-Identifier: AGPL-3.0-only
//! Where a shop delivers, how long it takes and what it costs. A date is shown only
//! when it follows from these rules, and it says so.

use std::collections::BTreeSet;

use lynerrum_db::TenantTx;
use lynerrum_kernel::{Currency, Money};
use serde::{Deserialize, Serialize};
use time::{Date, Duration, OffsetDateTime, UtcOffset};
use utoipa::ToSchema;

use crate::{PaymentMethod, StorefrontError, check, invalid, store};

const MAX_ZONES: usize = 100;
const MAX_PREFIXES: usize = 500;
const MAX_DAYS: u16 = 90;
/// Digits of an Indian pincode.
const PINCODE: usize = 6;

/// Places that share a delivery time and cost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Zone {
    /// First digits of the pincodes. The longest one that fits decides. An empty
    /// text stands for everywhere else.
    pub prefixes: Vec<String>,
    /// Days after the order until it arrives at the earliest, and at the latest.
    pub min_days: u16,
    pub max_days: u16,
    pub cost: Money,
    /// Delivery is free from this order total on.
    pub free_above: Option<Money>,
    pub cash_on_delivery: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DeliveryRules {
    /// The GST code of the state that goods leave from, such as `27`.
    pub origin_state: String,
    pub zones: Vec<Zone>,
}

impl DeliveryRules {
    pub fn check(&self) -> Result<(), StorefrontError> {
        if !check::digits(&self.origin_state, 2) {
            return Err(invalid("`origin_state` must be two digits, such as 27"));
        }
        check::at_most("zones", self.zones.len(), MAX_ZONES)?;
        let mut seen = BTreeSet::new();
        let mut count = 0;
        for zone in &self.zones {
            count += zone.prefixes.len();
            check::at_most("prefixes", count, MAX_PREFIXES)?;
            if zone.prefixes.is_empty() {
                return Err(invalid("a zone has no `prefixes`"));
            }
            for prefix in &zone.prefixes {
                if prefix.len() > PINCODE || !check::digits(prefix, prefix.len()) {
                    return Err(invalid("`prefixes` must be up to six digits each"));
                }
                if !seen.insert(prefix) {
                    return Err(invalid(format!("the prefix `{prefix}` is there twice")));
                }
            }
            if zone.min_days > zone.max_days || zone.max_days > MAX_DAYS {
                return Err(invalid(format!(
                    "`min_days` must not be above `max_days`, nor that above {MAX_DAYS}"
                )));
            }
            if zone.amounts().any(|amount| amount.minor() < 0) {
                return Err(invalid("`cost` and `free_above` must not be negative"));
            }
        }
        Ok(())
    }

    pub(crate) fn only_in(&self, currency: Currency) -> bool {
        self.zones
            .iter()
            .flat_map(Zone::amounts)
            .all(|amount| amount.currency() == currency)
    }

    fn find(&self, pincode: &str) -> Option<(&Zone, &str)> {
        self.zones
            .iter()
            .flat_map(|zone| zone.prefixes.iter().map(move |p| (zone, p.as_str())))
            .filter(|(_, prefix)| pincode.starts_with(prefix))
            .max_by_key(|(_, prefix)| prefix.len())
    }
}

impl Zone {
    fn amounts(&self) -> impl Iterator<Item = Money> {
        [Some(self.cost), self.free_above].into_iter().flatten()
    }
}

/// A promise of delivery that follows from the shop's rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub origin_state: String,
    pub earliest: Date,
    pub latest: Date,
    pub cost: Money,
    pub free_above: Option<Money>,
    /// True only if the shop also takes cash on delivery at all.
    pub cash_on_delivery: bool,
    /// What the dates rest on.
    pub source: String,
}

impl Delivery {
    /// The cost for an order whose goods cost `total` after discounts.
    #[must_use]
    pub fn cost_for(&self, total: Money) -> Money {
        let free = self.free_above.is_some_and(|from| {
            from.currency() == total.currency() && total.minor() >= from.minor()
        });
        if free {
            Money::new(0, self.cost.currency())
        } else {
            self.cost
        }
    }
}

/// What the shop promises for a pincode, for an order placed at `now`. `None` when
/// it does not deliver there.
pub async fn delivery(
    tx: &mut TenantTx,
    pincode: &str,
    now: OffsetDateTime,
) -> Result<Option<Delivery>, StorefrontError> {
    if !check::digits(pincode, PINCODE) || pincode.starts_with('0') {
        return Err(invalid("`pincode` must be six digits and not start with 0"));
    }
    let Some(rules) = store::delivery_rules(tx).await? else {
        return Ok(None);
    };
    let methods = store::settings(tx).await?.payment_methods;
    let cash = methods.contains(&PaymentMethod::Cod);
    promise(&rules, pincode, now, cash)
}

fn promise(
    rules: &DeliveryRules,
    pincode: &str,
    now: OffsetDateTime,
    cash: bool,
) -> Result<Option<Delivery>, StorefrontError> {
    let Some((zone, prefix)) = rules.find(pincode) else {
        return Ok(None);
    };
    // Days begin at midnight in India, not in Greenwich.
    let india = UtcOffset::from_hms(5, 30, 0).map_err(|_| invalid("the time is out of range"))?;
    let now = now.to_offset(india);
    let day = |days: u16| {
        now.date()
            .checked_add(Duration::days(i64::from(days)))
            .ok_or_else(|| invalid("the time is out of range"))
    };
    let place = if prefix.is_empty() {
        "all other pincodes".to_owned()
    } else {
        format!("pincodes starting {prefix}")
    };
    Ok(Some(Delivery {
        origin_state: rules.origin_state.clone(),
        earliest: day(zone.min_days)?,
        latest: day(zone.max_days)?,
        cost: zone.cost,
        free_above: zone.free_above,
        cash_on_delivery: zone.cash_on_delivery && cash,
        source: format!(
            "The shop's delivery time for {place}: {} to {} days, counted from {} at {:02}:{:02} \
             India time",
            zone.min_days,
            zone.max_days,
            now.date(),
            now.hour(),
            now.minute(),
        ),
    }))
}

#[cfg(test)]
mod tests {
    use time::Month;

    use super::*;

    fn inr(minor: i64) -> Money {
        Money::new(minor, Currency::INR)
    }

    fn zone(prefixes: &[&str], days: (u16, u16), cost: i64) -> Zone {
        Zone {
            prefixes: prefixes.iter().map(|p| (*p).to_owned()).collect(),
            min_days: days.0,
            max_days: days.1,
            cost: inr(cost),
            free_above: Some(inr(50_000)),
            cash_on_delivery: true,
        }
    }

    fn rules(zones: Vec<Zone>) -> DeliveryRules {
        DeliveryRules {
            origin_state: "27".into(),
            zones,
        }
    }

    /// 20:00 in Greenwich is already the next day in India.
    fn evening() -> OffsetDateTime {
        Date::from_calendar_date(2026, Month::December, 30)
            .unwrap()
            .with_hms(20, 0, 0)
            .unwrap()
            .assume_utc()
    }

    #[test]
    fn the_longest_prefix_decides() {
        let rules = rules(vec![
            zone(&["4"], (3, 5), 4_000),
            zone(&["400", "11"], (1, 2), 2_000),
        ]);
        rules.check().unwrap();
        let cost = |pin| {
            let promise = promise(&rules, pin, evening(), true).unwrap();
            promise.map(|p| p.cost.minor())
        };
        assert_eq!(cost("400001"), Some(2_000));
        assert_eq!(cost("411001"), Some(4_000));
        assert_eq!(cost("110001"), Some(2_000));
        assert_eq!(cost("560001"), None);
    }

    #[test]
    fn dates_are_counted_in_india_and_say_where_they_come_from() {
        let rules = rules(vec![zone(&[""], (1, 4), 0)]);
        let got = promise(&rules, "560001", evening(), false)
            .unwrap()
            .unwrap();
        let date = |y, m, d| Date::from_calendar_date(y, m, d).unwrap();
        assert_eq!(got.earliest, date(2027, Month::January, 1));
        assert_eq!(got.latest, date(2027, Month::January, 4));
        assert!(got.source.contains("1 to 4 days"), "{}", got.source);
        assert!(got.source.contains("2026-12-31 at 01:30"), "{}", got.source);
        // The zone allows cash, but the shop does not take it.
        assert!(!got.cash_on_delivery);
    }

    #[test]
    fn delivery_is_free_from_the_limit_on() {
        let rules = rules(vec![zone(&[""], (1, 4), 4_000)]);
        let got = promise(&rules, "560001", evening(), true).unwrap().unwrap();
        assert_eq!(got.cost_for(inr(49_999)), inr(4_000));
        assert_eq!(got.cost_for(inr(50_000)), inr(0));
    }

    #[test]
    fn rules_that_cannot_be_kept_are_refused() {
        let mut state = rules(vec![]);
        state.origin_state = "MH".into();
        let mut negative = zone(&["1"], (1, 2), 0);
        negative.free_above = Some(inr(-1));
        for bad in [
            state,
            rules(vec![zone(&[], (1, 2), 0)]),
            rules(vec![zone(&["4", "4"], (1, 2), 0)]),
            rules(vec![zone(&["4"], (1, 2), 0), zone(&["4"], (1, 2), 0)]),
            rules(vec![zone(&["4x"], (1, 2), 0)]),
            rules(vec![zone(&["4000011"], (1, 2), 0)]),
            rules(vec![zone(&["4"], (3, 2), 0)]),
            rules(vec![zone(&["4"], (1, 91), 0)]),
            rules(vec![zone(&["4"], (1, 2), -1)]),
            rules(vec![negative]),
            rules(vec![zone(&["4"], (1, 2), 0); 101]),
        ] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
    }
}
