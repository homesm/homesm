//! A calendar kept in HomeSM: its events whole (a title, a start and an
//! end or whole days in the event's own zone, an end in a zone of its own,
//! how it repeats, the days it is left out and the occurrences changed on
//! their own, notes, a place with its point on the map, tags, a status, busy, private, reminders, the attendees it was brought
//! in with, its sequence), expanded into occurrences from these fields
//! ([`crate::expand`]), written out as iCalendar for other calendar
//! programs at the level each event is served at ([`write`]), and read in
//! from a file another program wrote ([`crate::ical::events`]).

use homesm_base::time::{MINUTE, SECOND, civil_from_days, format_rfc3339};
use homesm_base::tz::TimeZone;

/// When an event begins or ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum When {
    /// A day (days since 1970) for an event of whole days; an end is the
    /// day after its last.
    Day(i64),
    /// An instant, milliseconds since 1970.
    At(i64),
}

impl When {
    /// The instant it stands for in a zone.
    pub fn instant(&self, tz: &TimeZone) -> i64 {
        match self {
            When::Day(d) => tz.at_day_time(*d, 0),
            When::At(t) => *t,
        }
    }
}

/// Attendee and organiser lines one event keeps, as they were read.
pub const MAX_ATTENDEES: usize = 11;
/// Bytes of one attendee or organiser line kept.
pub const MAX_ATTENDEE_LINE: usize = 1024;
/// Reminders of one event.
pub const MAX_REMINDERS: usize = 3;
/// The most minutes before an event a reminder may be: four weeks.
pub const MAX_REMINDER: u32 = 40_320;
/// Tags of one event, and characters of a tag.
pub const MAX_TAGS: usize = 10;
pub const MAX_TAG: usize = 32;
/// Characters of a place.
pub const MAX_PLACE: usize = 200;
/// Occurrences of one series changed on their own.
pub const MAX_OVERRIDES: usize = 100;
/// `EXDATE` lines one holiday-aware repeat is written out with.
pub const MAX_SKIPPED: usize = 500;

/// A place's point on the map, to 5 decimals (about a metre): iCalendar's
/// `GEO`, written `51.50634;-0.16229`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Point {
    /// Hundred-thousandths of a degree.
    lat: i32,
    lon: i32,
}

impl Point {
    /// A point from degrees, rounded to 5 decimals; none outside the globe.
    pub fn of(latitude: f64, longitude: f64) -> Option<Point> {
        if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
            return None;
        }
        // Within ±18,000,000: an i32 holds it.
        Some(Point {
            lat: (latitude * 1e5).round() as i32,
            lon: (longitude * 1e5).round() as i32,
        })
    }

    /// A point as `GEO` writes it (`51.50634;-0.16229`), or with a comma.
    pub fn parse(s: &str) -> Option<Point> {
        let (a, b) = s.trim().split_once([';', ','])?;
        Point::of(a.trim().parse().ok()?, b.trim().parse().ok()?)
    }

    pub fn latitude(&self) -> f64 {
        f64::from(self.lat) / 1e5
    }

    pub fn longitude(&self) -> f64 {
        f64::from(self.lon) / 1e5
    }
}

impl std::fmt::Display for Point {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let deg = |v: i32| {
            let sign = if v < 0 { "-" } else { "" };
            let a = v.unsigned_abs();
            format!("{sign}{}.{:05}", a / 100_000, a % 100_000)
        };
        write!(f, "{};{}", deg(self.lat), deg(self.lon))
    }
}

/// One occurrence of a series changed on its own, kept with its series by
/// its original start (its `RECURRENCE-ID`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Override {
    /// The occurrence's original start.
    pub of: When,
    pub start: When,
    pub end: When,
    pub title: Option<String>,
    pub place: Option<String>,
    /// `confirmed`, `tentative` or `cancelled`; the series' when left out.
    pub status: Option<String>,
    pub notes: Option<String>,
}

/// One event of a kept calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub uid: String,
    pub title: String,
    pub start: When,
    pub end: When,
    /// The IANA zone its times repeat in; the home's when left out.
    pub zone: Option<String>,
    /// The IANA zone its end is written in, when it is not `zone`'s (a
    /// flight's arrival): `DTEND`'s own `TZID`.
    pub end_zone: Option<String>,
    /// An iCalendar `RRULE` (`FREQ=WEEKLY;BYDAY=MO`), when it repeats.
    pub repeat: Option<String>,
    /// The starts of occurrences left out.
    pub except: Vec<When>,
    /// Occurrences changed on their own.
    pub overrides: Vec<Override>,
    pub notes: Option<String>,
    pub place: Option<String>,
    /// Where its place is (`GEO`).
    pub point: Option<Point>,
    pub tags: Vec<String>,
    /// `confirmed` when left out, `tentative` or `cancelled`.
    pub status: Option<String>,
    /// Whether its time counts as busy (`TRANSP`).
    pub busy: bool,
    /// `CLASS` other than `PUBLIC`.
    pub private: bool,
    /// Minutes before it starts.
    pub reminders: Vec<u32>,
    /// The `ATTENDEE` and `ORGANIZER` lines it was read with; any makes it
    /// a meeting.
    pub attendees: Vec<String>,
    pub sequence: u32,
    /// `CREATED` and `LAST-MODIFIED` as read, milliseconds since 1970.
    pub created: Option<i64>,
    pub modified: Option<i64>,
}

impl Event {
    /// A single event with a title and its times, confirmed and busy.
    pub fn new(uid: impl Into<String>, title: impl Into<String>, start: When, end: When) -> Event {
        Event {
            uid: uid.into(),
            title: title.into(),
            start,
            end,
            zone: None,
            end_zone: None,
            repeat: None,
            except: Vec::new(),
            overrides: Vec::new(),
            notes: None,
            place: None,
            point: None,
            tags: Vec::new(),
            status: None,
            busy: true,
            private: false,
            reminders: Vec::new(),
            attendees: Vec::new(),
            sequence: 0,
            created: None,
            modified: None,
        }
    }

    /// Attendees or an organiser.
    pub fn meeting(&self) -> bool {
        !self.attendees.is_empty()
    }
}

/// How much of an event is written out (api.md, "Calendars kept in
/// HomeSM": what an event carries is an allow-list by its level).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// Everything it was read with.
    Full,
    /// Its times, repeat, title, place, status, busy and sequence.
    Titles,
    /// Its times and repeat, both ends in its start's zone: "Busy",
    /// `CLASS:PRIVATE`.
    Busy,
}

/// One event to write out: at its level, with the days a holiday-aware
/// repeat leaves out besides its own `except`.
#[derive(Debug, Clone, Copy)]
pub struct Written<'a> {
    pub event: &'a Event,
    pub shown: Shown,
    pub skipped: &'a [When],
}

/// What a written calendar carries beyond its events.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// `VALARM`s for its reminders (a phone that takes reminders from
    /// HomeSM gets none).
    pub alarms: bool,
    /// `ATTENDEE` and `ORGANIZER` lines at `full` (a feed never has them).
    pub attendees: bool,
}

/// A text as iCalendar writes it: `\`, `;`, `,` and line breaks escaped.
pub(crate) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// A content line folded at 75 octets, as RFC 5545 asks, with CRLF.
pub(crate) fn line(out: &mut String, text: &str) {
    let mut n = 0;
    for c in text.chars() {
        let len = c.len_utf8();
        if n + len > 75 {
            out.push_str("\r\n ");
            n = 1;
        }
        out.push(c);
        n += len;
    }
    out.push_str("\r\n");
}

fn date(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}{m:02}{d:02}")
}

/// An instant in UTC: `20261110T080000Z`.
pub(crate) fn utc(t: i64) -> String {
    let s = format_rfc3339(t - t.rem_euclid(SECOND));
    // 2026-11-10T08:00:00.000Z
    let b: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    format!("{}T{}Z", b.get(0..8).unwrap_or(""), b.get(8..14).unwrap_or(""))
}

/// An occurrence's original start in iCalendar's form, as an occurrence id
/// carries it: `20261124T070000Z`, or `20261124` for whole days.
pub fn rid(w: When) -> String {
    match w {
        When::Day(d) => date(d),
        When::At(t) => utc(t),
    }
}

/// An occurrence id's original start (`20261124T070000Z`, `20261124`).
pub fn rid_of(s: &str) -> Option<When> {
    let day = |v: &str| -> Option<i64> {
        if v.len() != 8 || !v.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let y: i64 = v.get(0..4)?.parse().ok()?;
        let m: u32 = v.get(4..6)?.parse().ok()?;
        let d: u32 = v.get(6..8)?.parse().ok()?;
        ((1..=12).contains(&m) && (1..=homesm_base::time::days_in_month(y, m)).contains(&d))
            .then(|| homesm_base::time::days_from_civil(y, m, d))
    };
    if s.len() == 8 {
        return day(s).map(When::Day);
    }
    let t = s.strip_suffix('Z')?;
    let (d, hms) = t.split_once('T')?;
    if hms.len() != 6 || !hms.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i64 = hms.get(0..2)?.parse().ok()?;
    let m: i64 = hms.get(2..4)?.parse().ok()?;
    let sec: i64 = hms.get(4..6)?.parse().ok()?;
    if h > 23 || m > 59 || sec > 59 {
        return None;
    }
    Some(When::At(
        day(d)? * homesm_base::time::DAY + ((h * 60 + m) * 60 + sec) * SECOND,
    ))
}

/// An instant as local time in a zone: `20261110T090000`.
fn local(t: i64, tz: &TimeZone) -> String {
    let c = tz.civil(t);
    let (y, m, d) = civil_from_days(c.days());
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}", c.hour, c.minute, c.second)
}

/// The property `NAME` with a start or an end: a date, local time with the
/// zone's `TZID` when it has a `VTIMEZONE`, else UTC.
pub(crate) fn stamp(name: &str, w: When, tz: &TimeZone, zoned: bool) -> String {
    match w {
        When::Day(d) => format!("{name};VALUE=DATE:{}", date(d)),
        When::At(t) if zoned => format!("{name};TZID={}:{}", tz.name, local(t, tz)),
        When::At(t) => format!("{name}:{}", utc(t)),
    }
}

/// The zones of a calendar written out: the home's first, then each other
/// zone its events name, with whether each has a `VTIMEZONE`.
struct Zones {
    list: Vec<(TimeZone, Option<String>)>,
    utc: TimeZone,
}

impl Zones {
    fn of(&mut self, name: Option<&str>) -> (&TimeZone, bool) {
        let idx = match name {
            None => 0,
            Some(n) => match self.list.iter().position(|(z, _)| z.name == n) {
                Some(i) => i,
                None => match TimeZone::named(n) {
                    Some(z) if self.list.len() < 32 => {
                        let v = z.vtimezone();
                        self.list.push((z, v));
                        self.list.len() - 1
                    }
                    _ => 0,
                },
            },
        };
        match self.list.get(idx).or(self.list.first()) {
            Some((z, v)) => (z, v.is_some()),
            None => (&self.utc, false),
        }
    }
}

/// A calendar as an iCalendar file: `VCALENDAR` with a `VTIMEZONE` for
/// each zone its events are in, one `VEVENT` per event in the order given
/// and one per changed occurrence (`RECURRENCE-ID`), each at the level it
/// is written at.
pub fn write(name: &str, events: &[Event], tz: &TimeZone, now: i64) -> String {
    let items: Vec<Written> = events
        .iter()
        .map(|e| Written {
            event: e,
            shown: Shown::Full,
            skipped: &[],
        })
        .collect();
    write_shown(
        name,
        &items,
        tz,
        now,
        Options {
            alarms: true,
            attendees: true,
        },
    )
}

/// As [`write`], each event at its own level and with the days a
/// holiday-aware repeat leaves out, as `EXDATE` lines.
pub fn write_shown(name: &str, items: &[Written], tz: &TimeZone, now: i64, opts: Options) -> String {
    let mut zones = Zones {
        list: vec![(tz.clone(), tz.vtimezone())],
        utc: TimeZone::utc(),
    };
    // Every zone first, so that the VTIMEZONEs come before the events.
    for w in items {
        zones.of(w.event.zone.as_deref());
        if w.shown != Shown::Busy {
            zones.of(w.event.end_zone.as_deref());
        }
    }
    let mut out = String::new();
    line(&mut out, "BEGIN:VCALENDAR");
    line(&mut out, "VERSION:2.0");
    line(&mut out, "PRODID:-//HomeSM//HomeSM//EN");
    line(&mut out, "CALSCALE:GREGORIAN");
    line(&mut out, &format!("X-WR-CALNAME:{}", escape(name)));
    if zones.list.first().is_some_and(|(_, v)| v.is_some()) {
        line(&mut out, &format!("X-WR-TIMEZONE:{}", tz.name));
    }
    for (_, v) in &zones.list {
        if let Some(v) = v {
            out.push_str(v);
        }
    }
    let stamped = utc(now);
    for w in items {
        let e = w.event;
        let (z, zoned) = zones.of(e.zone.as_deref());
        let z = (z.clone(), zoned);
        // An end in a zone of its own is written in it, except at `busy`.
        let ez = match e.end_zone.as_deref().filter(|_| w.shown != Shown::Busy) {
            Some(n) if Some(n) != e.zone.as_deref() => {
                let (x, xz) = zones.of(Some(n));
                (x.clone(), xz)
            }
            _ => z.clone(),
        };
        event_lines(&mut out, e, None, w.shown, w.skipped, (&z, &ez), &stamped, opts);
        if e.repeat.is_some() {
            for o in &e.overrides {
                event_lines(&mut out, e, Some(o), w.shown, &[], (&z, &ez), &stamped, opts);
            }
        }
    }
    line(&mut out, "END:VCALENDAR");
    out
}

#[allow(clippy::too_many_arguments)]
fn event_lines(
    out: &mut String,
    e: &Event,
    over: Option<&Override>,
    shown: Shown,
    skipped: &[When],
    ((tz, zoned), (end_tz, end_zoned)): (&(TimeZone, bool), &(TimeZone, bool)),
    stamped: &str,
    opts: Options,
) {
    let zoned = *zoned;
    line(out, "BEGIN:VEVENT");
    line(out, &format!("UID:{}", escape(&e.uid)));
    line(out, &format!("DTSTAMP:{stamped}"));
    let (start, end) = over.map_or((e.start, e.end), |o| (o.start, o.end));
    if let Some(o) = over {
        line(out, &stamp("RECURRENCE-ID", o.of, tz, zoned));
    }
    line(out, &stamp("DTSTART", start, tz, zoned));
    line(out, &stamp("DTEND", end, end_tz, *end_zoned));
    let title = over.and_then(|o| o.title.as_deref()).unwrap_or(&e.title);
    match shown {
        Shown::Busy => line(out, "SUMMARY:Busy"),
        _ => line(out, &format!("SUMMARY:{}", escape(title))),
    }
    if shown != Shown::Busy
        && let Some(p) = over
            .and_then(|o| o.place.as_deref())
            .or(e.place.as_deref())
            .filter(|p| !p.is_empty())
    {
        line(out, &format!("LOCATION:{}", escape(p)));
        // The point goes with the event's own place, not an occurrence's other one.
        if let Some(g) = e.point.filter(|_| over.is_none_or(|o| o.place.is_none())) {
            line(out, &format!("GEO:{g}"));
        }
    }
    let status = over.and_then(|o| o.status.as_deref()).or(e.status.as_deref());
    if let Some(s) = status.filter(|s| *s != "confirmed") {
        line(out, &format!("STATUS:{}", s.to_ascii_uppercase()));
    }
    if !e.busy {
        line(out, "TRANSP:TRANSPARENT");
    }
    if e.sequence > 0 {
        line(out, &format!("SEQUENCE:{}", e.sequence));
    }
    if shown == Shown::Busy || (shown == Shown::Full && e.private) {
        line(out, "CLASS:PRIVATE");
    }
    if over.is_none()
        && let Some(r) = &e.repeat
    {
        line(out, &format!("RRULE:{r}"));
        let mut ex: Vec<When> = e.except.iter().chain(skipped.iter()).copied().collect();
        ex.sort();
        ex.dedup();
        for x in ex.iter().take(e.except.len() + MAX_SKIPPED) {
            line(out, &stamp("EXDATE", *x, tz, zoned));
        }
    }
    if shown == Shown::Full {
        let notes = over.and_then(|o| o.notes.as_deref()).or(e.notes.as_deref());
        if let Some(n) = notes.filter(|n| !n.is_empty()) {
            line(out, &format!("DESCRIPTION:{}", escape(n)));
        }
        if !e.tags.is_empty() {
            let tags: Vec<String> = e.tags.iter().map(|t| escape(t)).collect();
            line(out, &format!("CATEGORIES:{}", tags.join(",")));
        }
        if opts.attendees {
            for a in &e.attendees {
                line(out, a);
            }
        }
        if opts.alarms {
            for m in &e.reminders {
                line(out, "BEGIN:VALARM");
                line(out, "ACTION:DISPLAY");
                line(out, &format!("DESCRIPTION:{}", escape(title)));
                line(out, &format!("TRIGGER:-PT{m}M"));
                line(out, "END:VALARM");
            }
        }
    }
    line(out, "END:VEVENT");
}

/// Minutes in a `TRIGGER` before its start (`-PT15M`, `-P1D`); none for
/// one after its start or at a date.
pub(crate) fn trigger_minutes(v: &str) -> Option<u32> {
    let v = v.trim();
    let before = v.strip_prefix('-')?;
    let ms = homesm_base::time::parse_duration(before)?;
    let m = u32::try_from(ms / MINUTE).ok()?;
    (m <= MAX_REMINDER).then_some(m)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_base::time::{days_from_civil, parse_rfc3339};

    #[test]
    fn a_calendar_written_out_reads_back() {
        let tz = TimeZone::named("Europe/London").unwrap();
        let at = |s: &str| When::At(parse_rfc3339(s).unwrap());
        let mut yoga = Event::new(
            "e1@homesm",
            "Yoga; with Amy, at 9",
            at("2026-11-02T09:00:00Z"),
            at("2026-11-02T10:00:00Z"),
        );
        yoga.repeat = Some("FREQ=WEEKLY;BYDAY=MO".into());
        yoga.except = vec![at("2026-11-09T09:00:00Z")];
        yoga.notes = Some("Bring the mat\nand water".into());
        yoga.place = Some("Hall".into());
        yoga.tags = vec!["sport".into(), "amy".into()];
        yoga.reminders = vec![15];
        yoga.overrides = vec![Override {
            of: at("2026-11-23T09:00:00Z"),
            start: at("2026-11-23T11:00:00Z"),
            end: at("2026-11-23T12:00:00Z"),
            title: Some("Yoga, later".into()),
            place: None,
            status: None,
            notes: None,
        }];
        let holiday = Event::new(
            "e2@homesm",
            "Holiday",
            When::Day(days_from_civil(2026, 11, 12)),
            When::Day(days_from_civil(2026, 11, 14)),
        );
        let events = vec![yoga, holiday];
        let now = parse_rfc3339("2026-11-10T08:00:00Z").unwrap();
        let text = write("Family", &events, &tz, now);
        assert!(text.contains("BEGIN:VTIMEZONE\r\nTZID:Europe/London\r\n"));
        assert!(text.contains("RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU"));
        assert!(text.contains("DTSTART;TZID=Europe/London:20261102T090000\r\n"));
        assert!(text.contains("EXDATE;TZID=Europe/London:20261109T090000\r\n"));
        assert!(text.contains("RECURRENCE-ID;TZID=Europe/London:20261123T090000\r\n"));
        assert!(text.contains("SUMMARY:Yoga\\; with Amy\\, at 9\r\n"));
        assert!(text.contains("DESCRIPTION:Bring the mat\\nand water\r\n"));
        assert!(text.contains("LOCATION:Hall\r\n"));
        assert!(text.contains("CATEGORIES:sport,amy\r\n"));
        assert!(text.contains("TRIGGER:-PT15M\r\n"));
        assert!(text.contains("DTSTART;VALUE=DATE:20261112\r\n"));
        assert!(text.lines().all(|l| l.len() <= 76));
        let read = crate::ical::read(text.as_bytes(), &tz, now).unwrap();
        let yoga: Vec<_> = read
            .occurrences
            .iter()
            .filter(|o| o.title.starts_with("Yoga"))
            .collect();
        // From a day back to 30 days ahead: 16, 23 (moved), 30 November and 7 December (the 9th left out).
        assert_eq!(yoga.len(), 4, "{yoga:?}");
        assert_eq!(yoga[0].start, parse_rfc3339("2026-11-16T09:00:00Z").unwrap());
        assert_eq!(yoga[1].start, parse_rfc3339("2026-11-23T11:00:00Z").unwrap());
        let mut back = crate::ical::events(text.as_bytes(), &tz).unwrap().0;
        // The zone it was written in is kept.
        assert_eq!(back[0].zone.as_deref(), Some("Europe/London"));
        back[0].zone = None;
        assert_eq!(back, events);
    }

    #[test]
    fn levels_write_an_allow_list() {
        let tz = TimeZone::utc();
        let mut e = Event::new("p@homesm", "Doctor: canary", When::At(0), When::At(3_600_000));
        e.notes = Some("secret notes".into());
        e.place = Some("Clinic".into());
        e.tags = vec!["health".into()];
        e.attendees = vec!["ATTENDEE;CN=Amy:mailto:amy@example.org".into()];
        e.reminders = vec![10];
        for (shown, has, lacks) in [
            (
                Shown::Titles,
                vec!["SUMMARY:Doctor: canary", "LOCATION:Clinic"],
                vec!["secret", "health", "ATTENDEE", "VALARM"],
            ),
            (
                Shown::Busy,
                vec!["SUMMARY:Busy", "CLASS:PRIVATE"],
                vec!["canary", "Clinic", "secret", "health", "ATTENDEE", "VALARM"],
            ),
        ] {
            let text = write_shown(
                "X",
                &[Written {
                    event: &e,
                    shown,
                    skipped: &[],
                }],
                &tz,
                0,
                Options {
                    alarms: true,
                    attendees: true,
                },
            );
            for h in has {
                assert!(text.contains(h), "{shown:?} {h}");
            }
            for l in lacks {
                assert!(!text.contains(l), "{shown:?} {l}");
            }
        }
        let feed = write_shown(
            "X",
            &[Written {
                event: &e,
                shown: Shown::Full,
                skipped: &[],
            }],
            &tz,
            0,
            Options {
                alarms: false,
                attendees: false,
            },
        );
        assert!(feed.contains("secret notes") && !feed.contains("ATTENDEE") && !feed.contains("VALARM"));
    }

    #[test]
    fn occurrence_ids() {
        let t = parse_rfc3339("2026-11-24T08:00:00Z").unwrap();
        assert_eq!(rid(When::At(t)), "20261124T080000Z");
        assert_eq!(rid_of("20261124T080000Z"), Some(When::At(t)));
        let d = days_from_civil(2026, 11, 24);
        assert_eq!(rid(When::Day(d)), "20261124");
        assert_eq!(rid_of("20261124"), Some(When::Day(d)));
        assert_eq!(rid_of("20261324"), None);
        assert_eq!(trigger_minutes("-PT15M"), Some(15));
        assert_eq!(trigger_minutes("-P1D"), Some(1440));
        assert_eq!(trigger_minutes("PT5M"), None);
    }

    #[test]
    fn a_flight_keeps_both_zones_and_a_place_its_point() {
        let home = TimeZone::named("Europe/London").unwrap();
        // London 10:00 (10:00 UTC) to New York 13:00 (18:00 UTC).
        let mut flight = Event::new(
            "f1@homesm",
            "Flight to New York",
            When::At(parse_rfc3339("2026-11-29T10:00:00Z").unwrap()),
            When::At(parse_rfc3339("2026-11-29T18:00:00Z").unwrap()),
        );
        flight.zone = Some("Europe/London".into());
        flight.end_zone = Some("America/New_York".into());
        flight.place = Some("London Airport".into());
        flight.point = Point::of(51.470_024, -0.454_281);
        let now = parse_rfc3339("2026-11-25T08:00:00Z").unwrap();
        let text = write("Amy", std::slice::from_ref(&flight), &home, now);
        assert!(
            text.contains("DTSTART;TZID=Europe/London:20261129T100000\r\n"),
            "{text}"
        );
        assert!(
            text.contains("DTEND;TZID=America/New_York:20261129T130000\r\n"),
            "{text}"
        );
        assert!(text.contains("BEGIN:VTIMEZONE\r\nTZID:America/New_York\r\n"));
        assert!(text.contains("LOCATION:London Airport\r\nGEO:51.47002;-0.45428\r\n"));
        let back = crate::ical::events(text.as_bytes(), &home).unwrap().0;
        assert_eq!(back[0].start, flight.start);
        assert_eq!(back[0].end, flight.end);
        assert_eq!(back[0].zone.as_deref(), Some("Europe/London"));
        assert_eq!(back[0].end_zone.as_deref(), Some("America/New_York"));
        assert_eq!(back[0].point, flight.point);
        // At busy neither the place, its point nor the other zone goes out.
        let busy = write_shown(
            "Amy",
            &[Written {
                event: &flight,
                shown: Shown::Busy,
                skipped: &[],
            }],
            &home,
            now,
            Options::default(),
        );
        assert!(
            !busy.contains("GEO") && !busy.contains("New_York") && !busy.contains("Airport"),
            "{busy}"
        );
        assert!(
            busy.contains("DTEND;TZID=Europe/London:20261129T180000\r\n"),
            "{busy}"
        );
    }

    #[test]
    fn points_to_five_decimals() {
        let p = Point::parse("51.506341;-0.1622851").unwrap();
        assert_eq!(p.to_string(), "51.50634;-0.16229");
        assert_eq!(
            Point::parse("-0.000004,0.5").unwrap().to_string(),
            "0.00000;0.50000"
        );
        assert_eq!(Point::parse("-0.5;0").unwrap().to_string(), "-0.50000;0.00000");
        assert!(Point::parse("91;0").is_none() && Point::parse("x;1").is_none());
    }

    #[test]
    fn long_lines_are_folded() {
        let mut out = String::new();
        line(&mut out, &format!("SUMMARY:{}", "ž".repeat(60)));
        assert!(out.split("\r\n").all(|l| l.len() <= 75));
        assert_eq!(
            out.replace("\r\n ", ""),
            format!("SUMMARY:{}\r\n", "ž".repeat(60))
        );
    }
}
