//! When a home's quiet hours are on (docs/contracts/api.md, "Quiet hours"):
//! from a time of day until another, past midnight when `until` is earlier,
//! starting on the days chosen. The times are the home's, in its time zone,
//! so the hours follow the clock when it changes for summer time. The rule
//! engine's `quiet_hours()` and the core's command path both ask here.

use homesm_base::time::{HOUR, weekday};
use homesm_base::tz::TimeZone;

/// The days looked at for the next change: a week and a day.
const LOOK_AHEAD_DAYS: i64 = 8;

/// The hours of a home's quiet hours, while they are switched on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    /// Seconds since midnight they start at.
    pub from: u32,
    /// Seconds since midnight they end at; at or before `from`, the next day.
    pub until: u32,
    /// The days they start on, bit 0 Sunday to bit 6 Saturday; every day
    /// when 0.
    pub days: u8,
}

impl QuietHours {
    /// Whether they start on a day of the week (0 = Sunday).
    fn starts_on(&self, wd: u32) -> bool {
        self.days == 0 || self.days & (1 << wd) != 0
    }

    /// Whether they are on at `t`.
    pub fn on_at(&self, tz: &TimeZone, t: i64) -> bool {
        let c = tz.civil(t);
        let today = weekday(c.days());
        let yesterday = (today + 6) % 7;
        let s = c.seconds_of_day();
        if self.from < self.until {
            self.starts_on(today) && s >= self.from && s < self.until
        } else {
            (self.starts_on(today) && s >= self.from) || (self.starts_on(yesterday) && s < self.until)
        }
    }

    /// The next instant after `t` at which they begin or end.
    pub fn next_change(&self, tz: &TimeZone, t: i64) -> Option<i64> {
        let now = self.on_at(tz, t);
        self.candidates(tz, t).find(|x| self.on_at(tz, *x) != now)
    }

    /// The next instant after `t` at which they begin.
    pub fn next_start(&self, tz: &TimeZone, t: i64) -> Option<i64> {
        let mut was = self.on_at(tz, t);
        for x in self.candidates(tz, t) {
            let on = self.on_at(tz, x);
            if on && !was {
                return Some(x);
            }
            was = on;
        }
        None
    }

    /// The instants after `t` at which they may begin or end, in order.
    fn candidates<'a>(&'a self, tz: &'a TimeZone, t: i64) -> impl Iterator<Item = i64> + 'a {
        let day = tz.local_day(t);
        let mut all: Vec<i64> = (day - 1..=day + LOOK_AHEAD_DAYS)
            .flat_map(|d| [instant(tz, d, self.from), instant(tz, d, self.until)])
            .filter(|x| *x > t)
            .collect();
        all.sort_unstable();
        all.dedup();
        all.into_iter()
    }
}

/// The instant a time of day is reached on a local day: a time the clocks
/// skip that day is reached when they skip it.
fn instant(tz: &TimeZone, day: i64, seconds: u32) -> i64 {
    let x = tz.at_day_time(day, seconds);
    if tz.civil(x).seconds_of_day() == seconds {
        return x;
    }
    // In the hour skipped: the change of offset before it, to the millisecond.
    let off = tz.offset_at(x);
    let (mut lo, mut hi) = (x - 3 * HOUR, x);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if tz.offset_at(mid) == off {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_base::time::{format_rfc3339, parse_rfc3339};

    fn at(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }
    fn tz() -> TimeZone {
        TimeZone::named("Europe/London").unwrap()
    }
    fn show(t: Option<i64>) -> String {
        t.map(format_rfc3339).unwrap_or_default()
    }
    const NIGHT: QuietHours = QuietHours {
        from: 22 * 3600,
        until: 7 * 3600,
        days: 0,
    };

    #[test]
    fn a_night_across_midnight() {
        let tz = tz();
        // Tuesday 10 November 2026, GMT (UTC+1).
        assert!(!NIGHT.on_at(&tz, at("2026-11-10T21:59:59Z")), "21:59");
        assert!(NIGHT.on_at(&tz, at("2026-11-10T22:00:00Z")), "22:00");
        assert!(NIGHT.on_at(&tz, at("2026-11-11T06:59:59Z")), "06:59 the next day");
        assert!(!NIGHT.on_at(&tz, at("2026-11-11T07:00:00Z")), "07:00");
        assert_eq!(
            show(NIGHT.next_change(&tz, at("2026-11-10T13:00:00Z"))),
            "2026-11-10T22:00:00.000Z"
        );
        assert_eq!(
            show(NIGHT.next_change(&tz, at("2026-11-10T22:00:00Z"))),
            "2026-11-11T07:00:00.000Z"
        );
        assert_eq!(
            show(NIGHT.next_start(&tz, at("2026-11-10T22:00:00Z"))),
            "2026-11-11T22:00:00.000Z",
            "while on, the next start is tomorrow's"
        );
    }

    #[test]
    fn the_days_they_start_on() {
        let tz = tz();
        // Friday and Saturday nights: 23:00 until 09:00.
        let weekend = QuietHours {
            from: 23 * 3600,
            until: 9 * 3600,
            days: (1 << 5) | (1 << 6),
        };
        assert!(!weekend.on_at(&tz, at("2026-11-12T23:30:00Z")), "Thursday 23:30");
        assert!(weekend.on_at(&tz, at("2026-11-13T23:30:00Z")), "Friday 23:30");
        assert!(
            weekend.on_at(&tz, at("2026-11-14T08:30:00Z")),
            "Saturday 08:30, from Friday"
        );
        assert!(
            weekend.on_at(&tz, at("2026-11-15T08:30:00Z")),
            "Sunday 08:30, from Saturday"
        );
        assert!(!weekend.on_at(&tz, at("2026-11-16T08:30:00Z")), "Monday 08:30");
        assert_eq!(
            show(weekend.next_start(&tz, at("2026-11-15T13:00:00Z"))),
            "2026-11-20T23:00:00.000Z",
            "the next Friday"
        );
        // Hours within a day: from 13:00 until 15:00 on weekdays.
        let nap = QuietHours {
            from: 13 * 3600,
            until: 15 * 3600,
            days: 0b011_1110,
        };
        assert!(nap.on_at(&tz, at("2026-11-10T13:30:00Z")));
        assert!(!nap.on_at(&tz, at("2026-11-14T13:30:00Z")), "not on Saturday");
    }

    #[test]
    fn summer_time_moves_the_instants_not_the_hours() {
        let tz = tz();
        // Saturday 24 October 2026 at 22:00 BST is 21:00 UTC; the clocks go
        // back that night, so 07:00 on Sunday is GMT, 07:00 UTC.
        assert_eq!(
            show(NIGHT.next_start(&tz, at("2026-10-24T13:00:00Z"))),
            "2026-10-24T21:00:00.000Z"
        );
        assert_eq!(
            show(NIGHT.next_change(&tz, at("2026-10-24T21:00:00Z"))),
            "2026-10-25T07:00:00.000Z"
        );
        // Spring: 22:00 GMT on 27 March 2027, the end at 07:00 BST (06:00 UTC).
        assert_eq!(
            show(NIGHT.next_change(&tz, at("2027-03-27T22:30:00Z"))),
            "2027-03-28T06:00:00.000Z"
        );
        // A start in the hour that is skipped begins when the clocks have moved.
        let early = QuietHours {
            from: 3600 + 1800,
            until: 5 * 3600,
            days: 0,
        };
        assert!(!early.on_at(&tz, at("2027-03-28T00:59:00Z")), "00:59 GMT");
        assert!(early.on_at(&tz, at("2027-03-28T01:00:00Z")), "02:00 BST");
        assert_eq!(
            show(early.next_start(&tz, at("2027-03-28T00:00:00Z"))),
            "2027-03-28T01:00:00.000Z"
        );
    }
}
