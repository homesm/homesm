//! When things happen: the next time of day on given weekdays, the next
//! sunrise or sunset, and whether the sun is up, in the home's time zone.

use homesm_base::sun::{SunDay, sun_day};
use homesm_base::time::{DAY, weekday};
use homesm_base::tz::TimeZone;

use crate::doc::{SunEvent, Weekday};

/// The sun's centre below the horizon at sunrise and sunset, degrees.
pub(crate) const SUNRISE_DEPRESSION: f64 = 0.833;
/// … at dawn and dusk (civil twilight).
pub(crate) const TWILIGHT_DEPRESSION: f64 = 6.0;
/// How many days ahead a sun event is looked for (polar night lasts months).
const SUN_SEARCH_DAYS: i64 = 370;

/// The next instant after `now` at local time `seconds` (since midnight),
/// on one of `days` (every day when `None`). In the hour skipped when the
/// clocks go forward, the time after the change; in the hour repeated when
/// they go back, the first of the two.
pub(crate) fn next_time_of_day(
    tz: &TimeZone,
    now: i64,
    seconds: u32,
    days: Option<&[Weekday]>,
) -> Option<i64> {
    let today = tz.local_day(now);
    for d in today - 1..=today + 8 {
        if let Some(days) = days
            && !days.iter().any(|w| w.number() == weekday(d))
        {
            continue;
        }
        let t = tz.at_day_time(d, seconds);
        if t > now {
            return Some(t);
        }
    }
    None
}

/// The next local midnight after `now`.
pub(crate) fn next_midnight(tz: &TimeZone, now: i64) -> i64 {
    tz.at_day_time(tz.local_day(now) + 1, 0)
}

fn event_on(day: i64, lat: f64, lon: f64, ev: SunEvent) -> Option<i64> {
    let depression = match ev {
        SunEvent::Sunrise | SunEvent::Sunset => SUNRISE_DEPRESSION,
        SunEvent::Dawn | SunEvent::Dusk => TWILIGHT_DEPRESSION,
    };
    match sun_day(day, lat, lon, depression) {
        SunDay::RisesAndSets { rise, set, .. } => Some(match ev {
            SunEvent::Sunrise | SunEvent::Dawn => rise,
            SunEvent::Sunset | SunEvent::Dusk => set,
        }),
        SunDay::Up | SunDay::Down => None,
    }
}

/// The next instant after `now` of a sun event moved by `offset` ms.
pub(crate) fn next_sun_event(now: i64, lat: f64, lon: f64, ev: SunEvent, offset: i64) -> Option<i64> {
    let day0 = now.div_euclid(DAY);
    for d in day0 - 2..=day0 + SUN_SEARCH_DAYS {
        if let Some(t) = event_on(d, lat, lon, ev) {
            let t = t + offset;
            if t > now {
                return Some(t);
            }
        }
    }
    None
}

/// Whether the sun is up at `now`, by the same sunrise and sunset the sun
/// triggers use, and when that next changes.
pub fn sun_state(now: i64, lat: f64, lon: f64) -> (bool, Option<i64>) {
    let day0 = now.div_euclid(DAY);
    let mut up = match sun_day(day0, lat, lon, SUNRISE_DEPRESSION) {
        SunDay::Up => Some(true),
        SunDay::Down => Some(false),
        SunDay::RisesAndSets { .. } => None,
    };
    let mut last: Option<(i64, bool)> = None;
    let mut next: Option<i64> = None;
    for d in day0 - 2..=day0 + SUN_SEARCH_DAYS {
        if let SunDay::RisesAndSets { rise, set, .. } = sun_day(d, lat, lon, SUNRISE_DEPRESSION) {
            for (t, is_rise) in [(rise, true), (set, false)] {
                if t <= now {
                    if last.is_none_or(|(lt, _)| t > lt) {
                        last = Some((t, is_rise));
                    }
                } else if next.is_none_or(|n| t < n) {
                    next = Some(t);
                }
            }
        }
        if next.is_some() && d > day0 + 1 {
            break;
        }
    }
    if up.is_none() {
        up = Some(last.is_some_and(|(_, is_rise)| is_rise));
    }
    (up.unwrap_or(false), next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::time::{format_rfc3339, parse_rfc3339};

    fn ms(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }

    #[test]
    fn time_of_day_across_daylight_saving() {
        let tz = TimeZone::named("Europe/London").unwrap();
        // 29 March 2026: 01:30 does not exist; it becomes 02:30 summer time.
        let t = next_time_of_day(&tz, ms("2026-03-29T00:00:00Z"), 5400, None).unwrap();
        assert_eq!(format_rfc3339(t), "2026-03-29T01:30:00.000Z");
        // 25 October 2026: 01:30 happens twice; the first one counts, once.
        let t = next_time_of_day(&tz, ms("2026-10-25T00:00:00Z"), 5400, None).unwrap();
        assert_eq!(format_rfc3339(t), "2026-10-25T00:30:00.000Z");
        let t2 = next_time_of_day(&tz, t, 5400, None).unwrap();
        assert_eq!(format_rfc3339(t2), "2026-10-26T01:30:00.000Z");
        // Weekdays: Saturday 7 November 2026, next Monday 07:00 GMT.
        let t = next_time_of_day(&tz, ms("2026-11-07T11:00:00Z"), 7 * 3600, Some(&[Weekday::Mon])).unwrap();
        assert_eq!(format_rfc3339(t), "2026-11-09T07:00:00.000Z");
    }

    #[test]
    fn sun_in_london() {
        let now = ms("2026-11-07T13:00:00Z");
        let (up, next) = sun_state(now, 51.51, -0.13);
        assert!(up);
        let set = next_sun_event(now, 51.51, -0.13, SunEvent::Sunset, 0).unwrap();
        assert_eq!(next, Some(set));
        let (up_after, _) = sun_state(set + 1, 51.51, -0.13);
        assert!(!up_after);
        let early = next_sun_event(now, 51.51, -0.13, SunEvent::Sunset, -20 * 60_000).unwrap();
        assert_eq!(early, set - 20 * 60_000);
    }
}
