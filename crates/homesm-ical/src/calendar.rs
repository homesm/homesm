//! A calendar device: its values (what happens now, what comes next,
//! today's events) and its events (an event started, ended, or comes
//! soon) at given moments, from the occurrences [`crate::ical`] read.

use homesm_base::Data;
use homesm_base::time::{MINUTE, format_rfc3339};
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Serialize};

pub const CAPABILITY: &str = "calendar";
/// A value of several titles is cut here.
pub const MAX_TEXT: usize = 255;
/// An event more late than this (the machine was asleep) is not sent.
pub const LATE: i64 = 5 * MINUTE;
/// How often a calendar may be read, in minutes, and how often by default.
pub const EVERY: (u32, u32, u32) = (5, 60, 15);
/// How long before an event `soon` happens, in minutes, at most and by default.
pub const SOON: (u32, u32) = (1440, 30);

/// One occurrence of an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrence {
    /// Milliseconds since 1970.
    pub start: i64,
    pub end: i64,
    pub title: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_day: bool,
    /// The occurrence's own id at Google, for `remove_event`; none for a
    /// calendar read from its link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

impl Occurrence {
    fn on_at(&self, t: i64) -> bool {
        self.start <= t && t < self.end
    }
}

/// Titles joined with ", ", the same title once, cut at [`MAX_TEXT`].
fn join<'a>(titles: impl Iterator<Item = &'a str>) -> Data {
    let mut seen: Vec<&str> = Vec::new();
    for t in titles {
        if !seen.contains(&t) {
            seen.push(t);
        }
    }
    if seen.is_empty() {
        return Data::Null;
    }
    let all = seen.join(", ");
    if all.chars().count() <= MAX_TEXT {
        return Data::Text(all);
    }
    let mut cut: String = all.chars().take(MAX_TEXT - 1).collect();
    cut.push('…');
    Data::Text(cut)
}

/// The values at `now`; none (`Null`) where nothing is.
pub fn values(occ: &[Occurrence], now: i64, tz: &TimeZone) -> Vec<(&'static str, Data)> {
    let event = join(occ.iter().filter(|o| o.on_at(now)).map(|o| o.title.as_str()));
    let next = occ.iter().map(|o| o.start).filter(|s| *s > now).min();
    let next_event = next.map_or(Data::Null, |s| {
        join(occ.iter().filter(|o| o.start == s).map(|o| o.title.as_str()))
    });
    let day = tz.local_day(now);
    let (from, to) = (tz.at_day_time(day, 0), tz.at_day_time(day + 1, 0));
    let today = join(
        occ.iter()
            .filter(|o| o.start < to && (o.end > from || (o.end == o.start && o.start >= from)))
            .map(|o| o.title.as_str()),
    );
    vec![
        ("event", event),
        ("next_event", next_event),
        (
            "next_starts",
            next.map_or(Data::Null, |s| Data::Text(format_rfc3339(s))),
        ),
        ("today", today),
    ]
}

/// The events that happen after `after` and up to `upto`, in order: at
/// one moment, what ends before what starts, and `soon` last.
pub fn moments(occ: &[Occurrence], after: i64, upto: i64, soon_ms: i64) -> Vec<(i64, &'static str, String)> {
    let mut out: Vec<(i64, u8, &'static str, String)> = Vec::new();
    let within = |t: i64| t > after && t <= upto;
    for o in occ {
        if within(o.start) {
            out.push((o.start, 1, "started", o.title.clone()));
        }
        if within(o.end) {
            // An event that takes no time ends after it starts.
            let rank = if o.end == o.start { 2 } else { 0 };
            out.push((o.end, rank, "ended", o.title.clone()));
        }
        if soon_ms > 0 && within(o.start - soon_ms) {
            out.push((o.start - soon_ms, 3, "soon", o.title.clone()));
        }
    }
    out.sort_by_key(|a| (a.0, a.1));
    out.into_iter().map(|(t, _, e, title)| (t, e, title)).collect()
}

/// When something changes next: an event starts, ends or comes soon, or
/// the calendar's day ends.
pub fn next_change(occ: &[Occurrence], now: i64, tz: &TimeZone, soon_ms: i64) -> i64 {
    let midnight = tz.at_day_time(tz.local_day(now) + 1, 0);
    occ.iter()
        .flat_map(|o| {
            [
                o.start,
                o.end,
                if soon_ms > 0 { o.start - soon_ms } else { i64::MAX },
            ]
        })
        .filter(|t| *t > now)
        .fold(midnight, i64::min)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_base::time::{HOUR, parse_rfc3339};

    fn at(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }

    fn occ(start: &str, end: &str, title: &str) -> Occurrence {
        Occurrence {
            id: None,
            start: at(start),
            end: at(end),
            title: title.into(),
            all_day: false,
        }
    }

    #[test]
    fn values_now_next_and_today() {
        let tz = TimeZone::named("Europe/London").unwrap();
        let list = vec![
            occ("2026-11-10T00:00:00Z", "2026-11-11T00:00:00Z", "Holiday"),
            occ("2026-11-10T09:00:00Z", "2026-11-10T10:00:00Z", "Dentist"),
            occ("2026-11-10T09:30:00Z", "2026-11-10T11:00:00Z", "Call"),
            occ("2026-11-10T18:00:00Z", "2026-11-10T19:00:00Z", "Choir"),
            occ("2026-11-10T18:00:00Z", "2026-11-10T18:30:00Z", "Bins"),
            occ("2026-11-11T08:00:00Z", "2026-11-11T09:00:00Z", "Tomorrow"),
        ];
        let v = values(&list, at("2026-11-10T09:45:00Z"), &tz);
        assert_eq!(v[0], ("event", Data::Text("Holiday, Dentist, Call".into())));
        assert_eq!(v[1], ("next_event", Data::Text("Choir, Bins".into())));
        assert_eq!(
            v[2],
            ("next_starts", Data::Text("2026-11-10T18:00:00.000Z".into()))
        );
        assert_eq!(
            v[3],
            ("today", Data::Text("Holiday, Dentist, Call, Choir, Bins".into()))
        );
        // Between events: none now.
        let v = values(&list[1..], at("2026-11-10T13:00:00Z"), &tz);
        assert_eq!(v[0], ("event", Data::Null));
        let v = values(&[], at("2026-11-10T13:00:00Z"), &tz);
        assert!(v.iter().all(|(_, d)| *d == Data::Null));
        let many: Vec<Occurrence> = (0..40)
            .map(|i| {
                occ(
                    "2026-11-10T09:00:00Z",
                    "2026-11-10T10:00:00Z",
                    &format!("Meeting number {i}"),
                )
            })
            .collect();
        let Data::Text(t) = &values(&many, at("2026-11-10T09:10:00Z"), &tz)[0].1 else {
            panic!()
        };
        assert_eq!(t.chars().count(), MAX_TEXT);
    }

    #[test]
    fn events_at_their_moments() {
        let tz = TimeZone::utc();
        let list = vec![
            occ("2026-11-10T09:00:00Z", "2026-11-10T10:00:00Z", "A"),
            occ("2026-11-10T10:00:00Z", "2026-11-10T10:00:00Z", "Reminder"),
            occ("2026-11-10T10:00:00Z", "2026-11-10T11:00:00Z", "B"),
        ];
        let m = moments(
            &list,
            at("2026-11-10T08:00:00Z"),
            at("2026-11-10T10:00:00Z"),
            30 * MINUTE,
        );
        let names: Vec<String> = m
            .iter()
            .map(|(t, e, x)| format!("{} {e} {x}", format_rfc3339(*t)))
            .collect();
        assert_eq!(
            names,
            [
                "2026-11-10T08:30:00.000Z soon A",
                "2026-11-10T09:00:00.000Z started A",
                "2026-11-10T09:30:00.000Z soon Reminder",
                "2026-11-10T09:30:00.000Z soon B",
                "2026-11-10T10:00:00.000Z ended A",
                "2026-11-10T10:00:00.000Z started Reminder",
                "2026-11-10T10:00:00.000Z started B",
                "2026-11-10T10:00:00.000Z ended Reminder",
            ]
        );
        // Nothing twice: the next span starts after the last.
        assert!(moments(&list, at("2026-11-10T10:00:00Z"), at("2026-11-10T10:30:00Z"), 0).is_empty());
        assert_eq!(
            next_change(&list, at("2026-11-10T08:00:00Z"), &tz, 30 * MINUTE),
            at("2026-11-10T08:30:00Z")
        );
        assert_eq!(
            next_change(&list, at("2026-11-10T10:00:00Z"), &tz, 0),
            at("2026-11-10T11:00:00Z")
        );
        assert_eq!(
            next_change(&[], at("2026-11-10T10:00:00Z"), &tz, 0),
            at("2026-11-11T00:00:00Z"),
            "at midnight, today changes"
        );
        assert_eq!(
            next_change(&list, at("2026-11-10T12:00:00Z"), &tz, 0),
            at("2026-11-10T12:00:00Z") + 12 * HOUR
        );
    }
}
