//! The occurrences of one event kept in HomeSM, worked out from its fields
//! ([`crate::kept::Event`]) with no round trip through iCalendar text: its
//! repeat in its own zone (so a weekly 09:00 stays 09:00 there across
//! either zone's summer time), the occurrences it leaves out, those a
//! holiday-aware repeat skips, and those changed on their own in place of
//! the occurrence they change. Bounded by the caller's budget of steps, as
//! [`crate::ical::read_range`] is.

use homesm_base::time::DAY;
use homesm_base::tz::TimeZone;

use crate::ical::{self, Ctx, Stamp, Zone};
use crate::kept::{Event, When};

/// One occurrence: its original start (its `RECURRENCE-ID`), its times,
/// and the changed occurrence it is, if it is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Occ {
    pub of: When,
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    /// The index of the event's override that this occurrence is.
    pub over: Option<usize>,
}

/// What [`occurrences`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expanded {
    /// The earliest first.
    pub list: Vec<Occ>,
    /// The budget ran out: later occurrences may be missing.
    pub cut: bool,
    /// Its repeat is not one this reader expands: its first occurrence
    /// alone.
    pub unexpanded: bool,
}

/// The day and time of an instant in a zone, as the expansion takes it.
fn stamp_in(w: When, tz: &TimeZone) -> Stamp {
    match w {
        When::Day(d) => Stamp {
            day: d,
            secs: None,
            zone: Zone::Floating,
        },
        When::At(t) => {
            let c = tz.civil(t);
            Stamp {
                day: c.days(),
                secs: Some(c.hour * 3600 + c.minute * 60 + c.second),
                zone: Zone::Floating,
            }
        }
    }
}

/// The occurrences of `e` that overlap `from` to `to` (an occurrence that
/// takes no time: that starts within it), in `tz`, the event's own zone.
/// `skip` says of a local day whether a holiday-aware repeat leaves it
/// out; it is asked only for the occurrences of a repeat, never for a
/// single event or a changed occurrence.
pub fn occurrences(
    e: &Event,
    tz: &TimeZone,
    from: i64,
    to: i64,
    skip: &dyn Fn(i64) -> bool,
    budget: &mut usize,
) -> Expanded {
    let mut out = Expanded::default();
    let mut ctx = Ctx::new(tz);
    let first = stamp_in(e.start, tz);
    let all_day = first.secs.is_none();
    let days = match (e.start, e.end) {
        (When::Day(a), When::Day(b)) => (b - a).max(1),
        _ => 0,
    };
    let length = match (e.start, e.end) {
        (When::At(a), When::At(b)) => (b - a).max(0),
        _ => 0,
    };
    let rule = e.repeat.as_deref().map(|r| ical::rule(r, &mut ctx));
    let repeats = matches!(rule, Some(Some(_)));
    let starts: Vec<i64> = match rule {
        Some(Some(r)) => {
            let list = ical::expand(&r, &first, &ctx, from - length - days * DAY, to, budget);
            if *budget == 0 {
                out.cut = true;
            }
            list
        }
        Some(None) => {
            out.unexpanded = true;
            vec![first.day]
        }
        None => vec![first.day],
    };
    let overlaps = |st: i64, en: i64| st < to && (en > from || (en == st && st >= from));
    for d in starts {
        let s = Stamp { day: d, ..first };
        let st = ctx.instant(&s);
        let en = if all_day {
            tz.at_day_time(d + days, 0)
        } else {
            st + length
        };
        let of = if all_day { When::Day(d) } else { When::At(st) };
        if repeats {
            let left_out = e.except.iter().any(|x| match x {
                When::At(t) => !all_day && *t == st,
                When::Day(x) => *x == d,
            });
            if left_out || skip(d) {
                continue;
            }
        }
        if e.overrides.iter().any(|o| o.of == of) {
            continue;
        }
        if overlaps(st, en) {
            out.list.push(Occ {
                of,
                start: st,
                end: en,
                all_day,
                over: None,
            });
        }
    }
    if repeats {
        for (i, o) in e.overrides.iter().enumerate() {
            let st = o.start.instant(tz);
            let en = o.end.instant(tz).max(st);
            if overlaps(st, en) {
                out.list.push(Occ {
                    of: o.of,
                    start: st,
                    end: en,
                    all_day: matches!(o.start, When::Day(_)),
                    over: Some(i),
                });
            }
        }
    }
    out.list.sort_by_key(|o| (o.start, o.end));
    out
}

/// The local days from `from` to `to` (both included) on which a repeat
/// of `e` falls, before what it leaves out: the days a holiday-aware
/// repeat is checked against when it is written out as `EXDATE`s.
pub fn days_of(e: &Event, tz: &TimeZone, from: i64, to: i64, budget: &mut usize) -> Vec<When> {
    let Some(text) = e.repeat.as_deref() else {
        return Vec::new();
    };
    let mut ctx = Ctx::new(tz);
    let Some(r) = ical::rule(text, &mut ctx) else {
        return Vec::new();
    };
    let first = stamp_in(e.start, tz);
    ical::expand(&r, &first, &ctx, from, to, budget)
        .into_iter()
        .map(|d| match first.secs {
            None => When::Day(d),
            Some(_) => When::At(ctx.instant(&Stamp { day: d, ..first })),
        })
        .filter(|w| {
            let t = w.instant(tz);
            t >= from && t <= to
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::kept::Override;
    use homesm_base::time::{days_from_civil, format_rfc3339, parse_rfc3339};

    fn at(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }

    #[test]
    fn a_weekly_event_keeps_its_own_zone_across_both_summer_times() {
        // 09:00 in New York every Monday, seen from London: the US moves
        // its clocks on 8 March 2026, Europe on 29 March; in the weeks
        // between, the event is at 14:00 in London, else 15:00.
        let ny = TimeZone::named("America/New_York").unwrap();
        let mut e = Event::new(
            "standup",
            "Stand-up",
            When::At(at("2026-02-02T14:00:00Z")),
            When::At(at("2026-02-02T14:30:00Z")),
        );
        e.zone = Some("America/New_York".into());
        e.repeat = Some("FREQ=WEEKLY;BYDAY=MO".into());
        let mut budget = 10_000;
        let x = occurrences(
            &e,
            &ny,
            at("2026-03-01T00:00:00Z"),
            at("2026-04-07T00:00:00Z"),
            &|_| false,
            &mut budget,
        );
        let starts: Vec<String> = x.list.iter().map(|o| format_rfc3339(o.start)).collect();
        assert_eq!(
            starts,
            [
                "2026-03-02T14:00:00.000Z",
                "2026-03-09T13:00:00.000Z",
                "2026-03-16T13:00:00.000Z",
                "2026-03-23T13:00:00.000Z",
                "2026-03-30T13:00:00.000Z",
                "2026-04-06T13:00:00.000Z"
            ]
        );
        // Every one of them is 09:00 in New York.
        assert!(x.list.iter().all(|o| ny.civil(o.start).hour == 9));
    }

    #[test]
    fn changed_occurrences_stay_with_their_series_and_skipped_days_go() {
        let tz = TimeZone::named("Europe/London").unwrap();
        let mut e = Event::new(
            "s",
            "Swimming",
            When::At(at("2026-12-01T17:00:00Z")),
            When::At(at("2026-12-01T18:00:00Z")),
        );
        e.repeat = Some("FREQ=DAILY;COUNT=10".into());
        e.except = vec![When::At(at("2026-12-02T17:00:00Z"))];
        e.overrides = vec![Override {
            of: When::At(at("2026-12-03T17:00:00Z")),
            start: When::At(at("2026-12-03T19:00:00Z")),
            end: When::At(at("2026-12-03T20:00:00Z")),
            title: Some("Swimming, late".into()),
            place: None,
            status: None,
            notes: None,
        }];
        let weekend = |d: i64| homesm_base::time::weekday(d).is_multiple_of(6);
        let mut budget = 10_000;
        let x = occurrences(
            &e,
            &tz,
            at("2026-12-01T01:00:00Z"),
            at("2026-12-31T01:00:00Z"),
            &weekend,
            &mut budget,
        );
        let days: Vec<(String, bool)> = x
            .list
            .iter()
            .map(|o| (format_rfc3339(o.start), o.over.is_some()))
            .collect();
        // 1 to 10 December: the 2nd left out, the 3rd moved, the weekend of 5 and 6 skipped.
        assert_eq!(days.len(), 7, "{days:?}");
        assert_eq!(days[1], ("2026-12-03T19:00:00.000Z".into(), true));
        assert!(
            !days
                .iter()
                .any(|(d, _)| d.starts_with("2026-12-05") || d.starts_with("2026-12-06"))
        );
        let all = days_of(
            &e,
            &tz,
            at("2026-12-01T01:00:00Z"),
            at("2026-12-31T01:00:00Z"),
            &mut 10_000,
        );
        assert_eq!(all.len(), 10);
    }

    #[test]
    fn whole_days_last_midnight_to_midnight_in_their_zone() {
        let tz = TimeZone::named("Europe/London").unwrap();
        let d = days_from_civil(2026, 3, 28);
        let mut e = Event::new("h", "Trip", When::Day(d), When::Day(d + 2));
        e.repeat = Some("FREQ=YEARLY".into());
        let x = occurrences(
            &e,
            &tz,
            at("2026-03-01T01:00:00Z"),
            at("2027-04-01T01:00:00Z"),
            &|_| false,
            &mut 10_000,
        );
        assert_eq!(x.list.len(), 2);
        let o = x.list[0];
        assert!(o.all_day);
        assert_eq!(o.start, tz.at_day_time(d, 0));
        // Over the night summer time begins: 47 hours.
        assert_eq!(o.end - o.start, 47 * 3_600_000);
        assert_eq!(o.of, When::Day(d));
    }
}
