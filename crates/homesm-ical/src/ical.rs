//! iCalendar (RFC 5545) as calendar services share it: Google's secret
//! address in iCal format, Outlook's published calendar, Nextcloud's
//! subscription link. Read into the occurrences of its events from a day
//! back to 30 days ahead, the recurring ones expanded.
//!
//! What is read: `VEVENT`s with `SUMMARY`, `DTSTART`, `DTEND` or `DURATION`
//! (a `DATE` for all day, a `DATE-TIME` in UTC, with a `TZID`, or floating,
//! in the calendar's own zone), `STATUS:CANCELLED`, `RRULE` (`FREQ` daily,
//! weekly, monthly or yearly with `INTERVAL`, `COUNT`, `UNTIL`, `BYDAY` with
//! ordinals such as `2MO` and `-1FR`, `BYMONTHDAY`, `BYMONTH`, `BYSETPOS`,
//! `WKST`), `RDATE`, `EXDATE`, and `RECURRENCE-ID` for occurrences changed
//! or cancelled one by one. Zones are the program's own (their current
//! rules), by IANA name or Windows name; `VTIMEZONE` is not read. Other
//! components (to-dos, alarms) are skipped.
//!
//! Every limit is written down: the body, a line, the events kept, the
//! occurrences kept, and the steps of all expansions together, which also
//! bounds the time it takes.

use std::collections::{HashMap, HashSet};

use homesm_base::time::{
    DAY, SECOND, civil_from_days, days_from_civil, days_in_month, parse_duration, weekday,
};
use homesm_base::tz::TimeZone;

use crate::calendar::Occurrence;
use crate::kept::{Event, When};

/// The largest calendar taken.
pub const BODY_LIMIT: usize = 2 * 1024 * 1024;
/// Events kept for expansion (those that recur or reach the time read).
pub const MAX_EVENTS: usize = 5_000;
/// Occurrences kept, the earliest first.
pub const MAX_OCCURRENCES: usize = 500;
/// The time read: from a day back to 30 days ahead.
pub const BACK: i64 = DAY;
pub const AHEAD: i64 = 30 * DAY;
/// Days and periods looked at by all expansions together.
pub const MAX_STEPS: usize = 200_000;
/// A line, folded lines joined; a longer one is skipped.
const MAX_LINE: usize = 16 * 1024;
/// Time zones named in one calendar; times in more are read as floating.
const MAX_ZONES: usize = 32;
/// Dates excluded from one event.
const MAX_EXDATES: usize = 1_000;
/// A title is cut here.
pub const MAX_TITLE: usize = 100;
/// The title of an event without one.
const NO_TITLE: &str = "(no title)";
/// Notes kept of an event read in, in characters.
pub const MAX_NOTES: usize = 500;
/// Events read in from one file to be kept.
pub const MAX_IMPORT: usize = 1_000;

/// What a calendar gave.
#[derive(Debug, Default)]
pub struct Read {
    pub occurrences: Vec<Occurrence>,
    /// Events read (recurring ones or ones in the time read).
    pub events: usize,
    /// Events left out: past the limit, or with a recurrence this reader
    /// does not expand (then only their first occurrence is kept).
    pub left_out: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Zone {
    Utc,
    Named(usize),
    Floating,
}

/// A date, or a date and a time in a zone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Stamp {
    /// Days since 1970, local to its zone.
    pub(crate) day: i64,
    /// Seconds since midnight; `None` for a date (all day).
    pub(crate) secs: Option<u32>,
    pub(crate) zone: Zone,
}

pub(crate) struct Ctx<'a> {
    home: &'a TimeZone,
    zones: Vec<TimeZone>,
    by_name: HashMap<String, Option<usize>>,
}

impl<'a> Ctx<'a> {
    pub(crate) fn new(home: &'a TimeZone) -> Ctx<'a> {
        Ctx {
            home,
            zones: Vec::new(),
            by_name: HashMap::new(),
        }
    }

    fn zone(&mut self, tzid: &str) -> Zone {
        if let Some(z) = self.by_name.get(tzid) {
            return z.map_or(Zone::Floating, Zone::Named);
        }
        if self.by_name.len() >= MAX_ZONES {
            return Zone::Floating;
        }
        let found = iana(tzid).and_then(|n| TimeZone::named(&n));
        let idx = found.map(|tz| {
            self.zones.push(tz);
            self.zones.len() - 1
        });
        self.by_name.insert(tzid.to_owned(), idx);
        idx.map_or(Zone::Floating, Zone::Named)
    }

    pub(crate) fn instant(&self, s: &Stamp) -> i64 {
        match (s.secs, s.zone) {
            (None, _) => self.home.at_day_time(s.day, 0),
            (Some(x), Zone::Utc) => s.day * DAY + i64::from(x) * SECOND,
            (Some(x), Zone::Named(i)) => self.zones.get(i).unwrap_or(self.home).at_day_time(s.day, x),
            (Some(x), Zone::Floating) => self.home.at_day_time(s.day, x),
        }
    }
}

/// Windows' zone names, as Outlook and Exchange write them, to IANA's.
const WINDOWS: &[(&str, &str)] = &[
    ("UTC", "UTC"),
    ("Coordinated Universal Time", "UTC"),
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("Romance Standard Time", "Europe/Paris"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("FLE Standard Time", "Europe/Kiev"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("South Africa Standard Time", "Africa/Johannesburg"),
    ("Egypt Standard Time", "Africa/Cairo"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("Arab Standard Time", "Asia/Riyadh"),
    ("Pakistan Standard Time", "Asia/Karachi"),
    ("India Standard Time", "Asia/Kolkata"),
    ("SE Asia Standard Time", "Asia/Bangkok"),
    ("China Standard Time", "Asia/Shanghai"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("Korea Standard Time", "Asia/Seoul"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("E. Australia Standard Time", "Australia/Brisbane"),
    ("Cen. Australia Standard Time", "Australia/Adelaide"),
    ("W. Australia Standard Time", "Australia/Perth"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
    ("Eastern Standard Time", "America/New_York"),
    ("Central Standard Time", "America/Chicago"),
    ("Mountain Standard Time", "America/Denver"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("Central Standard Time (Mexico)", "America/Mexico_City"),
    ("SA Pacific Standard Time", "America/Bogota"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("Argentina Standard Time", "America/Argentina/Buenos_Aires"),
];

/// Older Outlook writes a zone's display name, `(UTC+01:00) Amsterdam,
/// London, …`: known by a city in it.
const DISPLAY_CITIES: &[(&str, &str)] = &[
    ("Amsterdam", "Europe/Berlin"),
    ("Ljubljana", "Europe/Budapest"),
    ("Warsaw", "Europe/Warsaw"),
    ("Paris", "Europe/Paris"),
    ("London", "Europe/London"),
    ("Helsinki", "Europe/Kiev"),
    ("Athens", "Europe/Bucharest"),
    ("Moscow", "Europe/Moscow"),
    ("Eastern Time", "America/New_York"),
    ("Central Time", "America/Chicago"),
    ("Mountain Time", "America/Denver"),
    ("Pacific Time", "America/Los_Angeles"),
];

const AREAS: &[&str] = &[
    "Africa/",
    "America/",
    "Antarctica/",
    "Asia/",
    "Atlantic/",
    "Australia/",
    "Europe/",
    "Indian/",
    "Pacific/",
];

/// The IANA name of a `TZID`: IANA's own, Windows' name, Outlook's display
/// name, or a name with a path before it (`/mozilla.org/…/Europe/London`).
fn iana(tzid: &str) -> Option<String> {
    let id = tzid.trim().trim_matches('"');
    if id.is_empty() {
        return None;
    }
    if matches!(id, "Z" | "GMT" | "Etc/GMT" | "Etc/UTC") {
        return Some("UTC".into());
    }
    if let Some((_, n)) = WINDOWS.iter().find(|(w, _)| w.eq_ignore_ascii_case(id)) {
        return Some((*n).to_owned());
    }
    if id.starts_with("(UTC") || id.starts_with("(GMT") {
        return DISPLAY_CITIES
            .iter()
            .find(|(c, _)| id.contains(c))
            .map(|(_, n)| (*n).to_owned())
            .or_else(|| (id.starts_with("(UTC)") || id.starts_with("(GMT)")).then(|| "UTC".into()));
    }
    if let Some(i) = AREAS.iter().filter_map(|a| id.find(a)).min() {
        return Some(id[i..].to_owned());
    }
    Some(id.to_owned())
}

// ---------------------------------------------------------------- lines

/// Calls `f` with each logical line: folded lines joined, the line breaks
/// (CRLF or LF) taken off.
pub(crate) fn each_line(text: &str, mut f: impl FnMut(&str)) {
    let mut cur = String::new();
    let mut too_long = false;
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(cont) = raw.strip_prefix([' ', '\t']) {
            if cur.len() + cont.len() <= MAX_LINE {
                cur.push_str(cont);
            } else {
                too_long = true;
            }
            continue;
        }
        if !cur.is_empty() && !too_long {
            f(&cur);
        }
        cur.clear();
        too_long = raw.len() > MAX_LINE;
        if !too_long {
            cur.push_str(raw);
        }
    }
    if !cur.is_empty() && !too_long {
        f(&cur);
    }
}

pub(crate) struct Prop<'a> {
    pub(crate) name: String,
    params: Vec<(String, String)>,
    pub(crate) value: &'a str,
}

impl Prop<'_> {
    pub(crate) fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// `NAME;PARAM=value;PARAM="quoted":value`.
pub(crate) fn prop(line: &str) -> Option<Prop<'_>> {
    let end = line.find([';', ':'])?;
    let name = line[..end].trim().to_ascii_uppercase();
    let b = line.as_bytes();
    let mut params = Vec::new();
    let mut i = end;
    while b.get(i) == Some(&b';') {
        i += 1;
        let eq = line.get(i..)?.find('=')? + i;
        let pname = line[i..eq].trim().to_ascii_uppercase();
        i = eq + 1;
        let mut val = String::new();
        loop {
            if b.get(i) == Some(&b'"') {
                let close = line.get(i + 1..)?.find('"')? + i + 1;
                val.push_str(&line[i + 1..close]);
                i = close + 1;
            } else {
                let stop = line.get(i..)?.find([',', ';', ':']).map_or(line.len(), |k| k + i);
                val.push_str(&line[i..stop]);
                i = stop;
            }
            if b.get(i) == Some(&b',') {
                val.push(',');
                i += 1;
                continue;
            }
            break;
        }
        if params.len() < 16 {
            params.push((pname, val));
        }
    }
    if b.get(i) != Some(&b':') {
        return None;
    }
    Some(Prop {
        name,
        params,
        value: line.get(i + 1..)?,
    })
}

/// A text value: escapes undone, line breaks and runs of spaces made one
/// space, cut to [`MAX_TITLE`] characters.
fn title(s: &str) -> String {
    one_line(s, MAX_TITLE)
}

/// A text value on one line, as [`title`] reads it, cut to `max` characters.
pub(crate) fn one_line(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(4 * max));
    let mut it = s.chars();
    let mut space = false;
    let mut n = 0;
    while let Some(c) = it.next() {
        let c = if c == '\\' {
            match it.next() {
                Some('n' | 'N') => ' ',
                Some(x) => x,
                None => break,
            }
        } else {
            c
        };
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            n += 1;
            space = false;
        }
        if n >= max {
            out.pop();
            out.push('…');
            return out;
        }
        out.push(c);
        n += 1;
    }
    out
}

/// A longer text (an event's notes): escapes undone, line breaks kept, cut
/// to [`MAX_NOTES`] characters.
pub(crate) fn notes(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        let c = if c == '\\' {
            match it.next() {
                Some('n' | 'N') => '\n',
                Some(x) => x,
                None => break,
            }
        } else {
            c
        };
        if c.is_control() && c != '\n' {
            continue;
        }
        if out.chars().count() >= MAX_NOTES {
            break;
        }
        out.push(c);
    }
    out.trim().to_owned()
}

fn parse_date(s: &str) -> Option<i64> {
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: u32 = s.get(4..6)?.parse().ok()?;
    let d: u32 = s.get(6..8)?.parse().ok()?;
    ((1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)).then(|| days_from_civil(y, m, d))
}

/// A `DATE` or `DATE-TIME` value: `20261110`, `20261110T090000`,
/// `20261110T080000Z`, in the zone its `TZID` names.
fn stamp(value: &str, date_param: bool, tzid: Option<&str>, ctx: &mut Ctx) -> Option<Stamp> {
    let v = value.trim();
    let day = parse_date(v.get(0..8)?)?;
    if date_param || v.len() == 8 {
        return Some(Stamp {
            day,
            secs: None,
            zone: Zone::Floating,
        });
    }
    let rest = v.get(8..)?.strip_prefix('T')?;
    let (hms, utc) = match rest.strip_suffix('Z') {
        Some(r) => (r, true),
        None => (rest, false),
    };
    if hms.len() != 6 || !hms.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: u32 = hms.get(0..2)?.parse().ok()?;
    let m: u32 = hms.get(2..4)?.parse().ok()?;
    let s: u32 = hms.get(4..6)?.parse::<u32>().ok()?.min(59);
    if h > 23 || m > 59 {
        return None;
    }
    let zone = if utc {
        Zone::Utc
    } else {
        tzid.map_or(Zone::Floating, |z| ctx.zone(z))
    };
    Some(Stamp {
        day,
        secs: Some(h * 3600 + m * 60 + s),
        zone,
    })
}

pub(crate) fn stamp_of(p: &Prop, ctx: &mut Ctx) -> Option<Stamp> {
    let date = p.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
    stamp(p.value, date, p.param("TZID"), ctx)
}

fn stamps_of(p: &Prop, ctx: &mut Ctx, into: &mut Vec<Stamp>) {
    let date = p.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
    for v in p.value.split(',') {
        if into.len() >= MAX_EXDATES {
            return;
        }
        if let Some(s) = stamp(v, date, p.param("TZID"), ctx) {
            into.push(s);
        }
    }
}

// ---------------------------------------------------------------- events

#[derive(Debug, Default)]
struct Raw {
    uid: String,
    summary: Option<String>,
    start: Option<Stamp>,
    end: Option<Stamp>,
    duration: Option<i64>,
    rrule: Option<String>,
    rdates: Vec<Stamp>,
    exdates: Vec<Stamp>,
    recurrence_id: Option<Stamp>,
    cancelled: bool,
    /// `TENTATIVE` or `CANCELLED`; confirmed when left out.
    status: Option<&'static str>,
    description: Option<String>,
    location: Option<String>,
    /// `GEO`: where the place is.
    geo: Option<crate::kept::Point>,
    categories: Vec<String>,
    /// `CLASS` other than `PUBLIC` (or one this reader does not know), or
    /// CalDAV's `X-CALENDARSERVER-ACCESS` other than `PUBLIC`.
    private: bool,
    /// `TRANSP:TRANSPARENT`.
    free: bool,
    sequence: u32,
    created: Option<i64>,
    modified: Option<i64>,
    /// `ATTENDEE` and `ORGANIZER` lines as read.
    attendees: Vec<String>,
    /// Relative display and audio alarms, minutes before the start.
    alarms: Vec<u32>,
}

/// An alarm being read: its action and its trigger.
#[derive(Default)]
struct Alarm {
    shown: bool,
    minutes: Option<u32>,
}

/// A `DATE-TIME` in UTC (`CREATED`, `LAST-MODIFIED`).
fn utc_stamp(v: &str) -> Option<i64> {
    let s = stamp(v, false, None, &mut Ctx::new(&TimeZone::utc()))?;
    (s.zone == Zone::Utc).then(|| s.day * DAY + i64::from(s.secs.unwrap_or(0)) * SECOND)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Rule {
    freq: Freq,
    interval: i64,
    count: Option<u32>,
    until: Option<Stamp>,
    /// (ordinal, weekday 0 = Sunday); ordinal 0 for every such day.
    by_day: Vec<(i32, u32)>,
    by_month_day: Vec<i32>,
    by_month: Vec<u32>,
    by_set_pos: Vec<i32>,
    /// The day weeks start on, 0 = Sunday.
    wkst: u32,
}

fn weekday_of(s: &str) -> Option<u32> {
    Some(match s {
        "SU" => 0,
        "MO" => 1,
        "TU" => 2,
        "WE" => 3,
        "TH" => 4,
        "FR" => 5,
        "SA" => 6,
        _ => return None,
    })
}

fn ints<T: std::str::FromStr>(v: &str, ok: impl Fn(&T) -> bool) -> Option<Vec<T>> {
    let mut out = Vec::new();
    for x in v.split(',').take(64) {
        let n: T = x.trim().trim_start_matches('+').parse().ok()?;
        if !ok(&n) {
            return None;
        }
        out.push(n);
    }
    Some(out)
}

/// An `RRULE`; `None` for one this reader does not expand.
pub(crate) fn rule(s: &str, ctx: &mut Ctx) -> Option<Rule> {
    let mut r = Rule {
        freq: Freq::Daily,
        interval: 1,
        count: None,
        until: None,
        by_day: Vec::new(),
        by_month_day: Vec::new(),
        by_month: Vec::new(),
        by_set_pos: Vec::new(),
        wkst: 1,
    };
    let mut freq = None;
    for part in s.split(';') {
        let (k, v) = part.split_once('=')?;
        let v = v.trim();
        match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => {
                freq = Some(match v.to_ascii_uppercase().as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    _ => return None,
                })
            }
            "INTERVAL" => r.interval = v.parse::<i64>().ok().filter(|n| (1..=1000).contains(n))?,
            "COUNT" => r.count = Some(v.parse::<u32>().ok().filter(|n| *n >= 1)?),
            "UNTIL" => r.until = Some(stamp(v, false, None, ctx)?),
            "BYDAY" => {
                for d in v.split(',').take(64) {
                    let d = d.trim().to_ascii_uppercase();
                    let cut = d.len().checked_sub(2)?;
                    let wd = weekday_of(d.get(cut..)?)?;
                    let ord = match d.get(..cut)? {
                        "" => 0,
                        n => n
                            .trim_start_matches('+')
                            .parse::<i32>()
                            .ok()
                            .filter(|n| *n != 0 && (-53..=53).contains(n))?,
                    };
                    r.by_day.push((ord, wd));
                }
            }
            "BYMONTHDAY" => r.by_month_day = ints(v, |n: &i32| *n != 0 && (-31..=31).contains(n))?,
            "BYMONTH" => r.by_month = ints(v, |n: &u32| (1..=12).contains(n))?,
            "BYSETPOS" => r.by_set_pos = ints(v, |n: &i32| *n != 0 && (-366..=366).contains(n))?,
            "WKST" => r.wkst = weekday_of(&v.to_ascii_uppercase())?,
            // Not expanded: by year day, week number, hour, minute, second.
            "BYYEARDAY" | "BYWEEKNO" | "BYHOUR" | "BYMINUTE" | "BYSECOND" | "RSCALE" => return None,
            _ => {}
        }
    }
    r.freq = freq?;
    r.by_month.sort_unstable();
    r.by_month.dedup();
    Some(r)
}

/// The days of a month with the weekdays of `by_day`, ordinals counted in
/// the month.
fn month_weekdays(y: i64, m: u32, by_day: &[(i32, u32)], out: &mut Vec<u32>) {
    let n = days_in_month(y, m);
    let first = days_from_civil(y, m, 1);
    for (ord, wd) in by_day {
        let days: Vec<u32> = (1..=n)
            .filter(|d| weekday(first + i64::from(*d) - 1) == *wd)
            .collect();
        pick(&days, *ord, out);
    }
}

fn pick<T: Copy>(list: &[T], ord: i32, out: &mut Vec<T>) {
    match ord {
        0 => out.extend_from_slice(list),
        o if o > 0 => out.extend(list.get(o as usize - 1).copied()),
        o => out.extend(
            list.len()
                .checked_sub(o.unsigned_abs() as usize)
                .and_then(|i| list.get(i))
                .copied(),
        ),
    }
}

fn month_days(y: i64, m: u32, by_month_day: &[i32], out: &mut Vec<u32>) {
    let n = days_in_month(y, m) as i32;
    for d in by_month_day {
        let day = if *d > 0 { *d } else { n + 1 + d };
        if (1..=n).contains(&day) {
            out.push(day as u32);
        }
    }
}

/// The days of one month that a monthly rule (or a yearly one by month) gives.
fn in_month(r: &Rule, y: i64, m: u32, start_day: u32) -> Vec<i64> {
    let mut days: Vec<u32> = Vec::new();
    if !r.by_month_day.is_empty() {
        month_days(y, m, &r.by_month_day, &mut days);
        if !r.by_day.is_empty() {
            let first = days_from_civil(y, m, 1);
            days.retain(|d| {
                r.by_day
                    .iter()
                    .any(|(_, wd)| weekday(first + i64::from(*d) - 1) == *wd)
            });
        }
    } else if !r.by_day.is_empty() {
        month_weekdays(y, m, &r.by_day, &mut days);
    } else if start_day <= days_in_month(y, m) {
        days.push(start_day);
    }
    days.into_iter().map(|d| days_from_civil(y, m, d)).collect()
}

fn month_index(day: i64) -> i64 {
    let (y, m, _) = civil_from_days(day);
    y * 12 + i64::from(m) - 1
}

fn week_start(day: i64, wkst: u32) -> i64 {
    day - i64::from((weekday(day) + 7 - wkst) % 7)
}

/// The candidate days of one period, in order, with `BYSETPOS` applied.
fn period_days(r: &Rule, period: i64, start: i64) -> Vec<i64> {
    let (_, m0, d0) = civil_from_days(start);
    let month_ok = |d: i64| {
        r.by_month.is_empty() || {
            let (_, m, _) = civil_from_days(d);
            r.by_month.contains(&m)
        }
    };
    let mut days: Vec<i64> = match r.freq {
        Freq::Daily => {
            let d = period;
            let (y, m, dd) = civil_from_days(d);
            let ok = month_ok(d)
                && (r.by_month_day.is_empty() || {
                    let mut ds = Vec::new();
                    month_days(y, m, &r.by_month_day, &mut ds);
                    ds.contains(&dd)
                })
                && (r.by_day.is_empty() || r.by_day.iter().any(|(_, wd)| weekday(d) == *wd));
            if ok { vec![d] } else { Vec::new() }
        }
        Freq::Weekly => {
            let wds: Vec<u32> = if r.by_day.is_empty() {
                vec![weekday(start)]
            } else {
                r.by_day.iter().map(|(_, wd)| *wd).collect()
            };
            (0..7)
                .map(|k| period + k)
                .filter(|d| wds.contains(&weekday(*d)) && month_ok(*d))
                .collect()
        }
        Freq::Monthly => {
            let (y, m) = (period.div_euclid(12), (period.rem_euclid(12) + 1) as u32);
            if r.by_month.is_empty() || r.by_month.contains(&m) {
                in_month(r, y, m, d0)
            } else {
                Vec::new()
            }
        }
        Freq::Yearly => {
            let y = period;
            if !r.by_month.is_empty() {
                r.by_month.iter().flat_map(|m| in_month(r, y, *m, d0)).collect()
            } else if !r.by_month_day.is_empty() {
                (1..=12).flat_map(|m| in_month(r, y, m, d0)).collect()
            } else if !r.by_day.is_empty() {
                // Weekdays of the year, ordinals counted in the year.
                let first = days_from_civil(y, 1, 1);
                let last = days_from_civil(y + 1, 1, 1);
                let mut out = Vec::new();
                for (ord, wd) in &r.by_day {
                    let all: Vec<i64> = (first..last).filter(|d| weekday(*d) == *wd).collect();
                    pick(&all, *ord, &mut out);
                }
                out
            } else if d0 <= days_in_month(y, m0) {
                vec![days_from_civil(y, m0, d0)]
            } else {
                Vec::new()
            }
        }
    };
    days.sort_unstable();
    days.dedup();
    if r.by_set_pos.is_empty() {
        return days;
    }
    let mut out = Vec::new();
    for p in &r.by_set_pos {
        pick(&days, *p, &mut out);
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The first period of a rule, moved on (in whole intervals) to near
/// `target` when the rule has no count.
fn first_period(r: &Rule, start: i64, target: i64) -> (i64, i64) {
    let (y0, _, _) = civil_from_days(start);
    let (p0, step, tp) = match r.freq {
        Freq::Daily => (start, r.interval, target),
        Freq::Weekly => (
            week_start(start, r.wkst),
            7 * r.interval,
            week_start(target, r.wkst),
        ),
        Freq::Monthly => (month_index(start), r.interval, month_index(target)),
        Freq::Yearly => (y0, r.interval, civil_from_days(target).0),
    };
    if r.count.is_some() || tp <= p0 {
        return (p0, step);
    }
    let k = (tp - p0).div_euclid(step);
    (p0 + k * step, step)
}

/// The start days of a recurring event, from its first one, until `to`.
pub(crate) fn expand(
    r: &Rule,
    first: &Stamp,
    ctx: &Ctx,
    back_to: i64,
    to: i64,
    budget: &mut usize,
) -> Vec<i64> {
    let start = first.day;
    let mut out = vec![start];
    let mut n: u32 = 1;
    let until = r.until.map(|u| (u, ctx.instant(&u)));
    let target = back_to.div_euclid(DAY) - 2;
    let (mut period, step) = first_period(r, start, target);
    let last_day = to.div_euclid(DAY) + 2;
    while *budget > 0 {
        *budget -= 1;
        let begins = match r.freq {
            Freq::Daily | Freq::Weekly => period,
            Freq::Monthly => days_from_civil(period.div_euclid(12), (period.rem_euclid(12) + 1) as u32, 1),
            Freq::Yearly => days_from_civil(period, 1, 1),
        };
        if begins > last_day {
            break;
        }
        for d in period_days(r, period, start) {
            *budget = budget.saturating_sub(1);
            if d <= start {
                continue;
            }
            let at = ctx.instant(&Stamp { day: d, ..*first });
            if let Some((u, ui)) = until {
                let past = match u.secs {
                    None => d > u.day,
                    Some(_) => at > ui,
                };
                if past {
                    return out;
                }
            }
            if at > to {
                return out;
            }
            n += 1;
            if r.count.is_some_and(|c| n > c) {
                return out;
            }
            out.push(d);
        }
        period += step;
    }
    out
}

// ---------------------------------------------------------------- reading

/// Reads a calendar into its occurrences around `now`, all-day events and
/// floating times in `home`.
pub fn read(body: &[u8], home: &TimeZone, now: i64) -> Result<Read, String> {
    read_range(body, home, now - BACK, now + AHEAD)
}

/// The VEVENTs of a calendar, those single ones that ended before `from`
/// left out when it is given; and how many were left out past the limit.
fn parse(text: &str, ctx: &mut Ctx, from: Option<i64>) -> (Vec<Raw>, usize) {
    let mut events: Vec<Raw> = Vec::new();
    let mut left_out = 0;
    let mut cur: Option<Raw> = None;
    let mut nested = 0usize;
    let mut in_event = false;
    let mut alarm: Option<Alarm> = None;
    each_line(text, |line| {
        let Some(p) = prop(line) else { return };
        match p.name.as_str() {
            "BEGIN" if in_event && nested == 0 && p.value.trim().eq_ignore_ascii_case("VALARM") => {
                nested += 1;
                alarm = Some(Alarm::default());
            }
            "END" if in_event && nested == 1 && alarm.is_some() => {
                nested -= 1;
                if let (Some(a), Some(ev)) = (alarm.take(), cur.as_mut())
                    && a.shown
                    && let Some(m) = a.minutes
                    && ev.alarms.len() < crate::kept::MAX_REMINDERS
                    && !ev.alarms.contains(&m)
                {
                    ev.alarms.push(m);
                }
            }
            _ if in_event && nested == 1 && alarm.is_some() => {
                if let Some(a) = alarm.as_mut() {
                    match p.name.as_str() {
                        "ACTION" => {
                            let v = p.value.trim();
                            a.shown = v.eq_ignore_ascii_case("DISPLAY") || v.eq_ignore_ascii_case("AUDIO");
                        }
                        // Relative to the start only.
                        "TRIGGER"
                            if p.param("VALUE").is_none()
                                && p.param("RELATED").is_none_or(|r| r.eq_ignore_ascii_case("START")) =>
                        {
                            a.minutes = crate::kept::trigger_minutes(p.value);
                        }
                        _ => {}
                    }
                }
            }
            "BEGIN" if in_event => nested += 1,
            "BEGIN" if p.value.trim().eq_ignore_ascii_case("VEVENT") => {
                in_event = true;
                cur = Some(Raw::default());
            }
            "END" if in_event && nested > 0 => nested -= 1,
            "END" if in_event => {
                in_event = false;
                let Some(ev) = cur.take() else { return };
                let Some(start) = ev.start else { return };
                // A single event that ended before the time read is of no use.
                let single = ev.rrule.is_none() && ev.rdates.is_empty() && ev.recurrence_id.is_none();
                let end = ev.end.map_or(ctx.instant(&start) + DAY, |e| ctx.instant(&e));
                if single && from.is_some_and(|f| end.max(ctx.instant(&start) + ev.duration.unwrap_or(0)) < f)
                {
                    return;
                }
                if events.len() >= MAX_EVENTS {
                    left_out += 1;
                    return;
                }
                events.push(ev);
            }
            _ if in_event && nested == 0 => {
                let Some(ev) = cur.as_mut() else { return };
                match p.name.as_str() {
                    "UID" => ev.uid = p.value.trim().chars().take(256).collect(),
                    "SUMMARY" => ev.summary = Some(title(p.value)),
                    "DESCRIPTION" => ev.description = Some(notes(p.value)),
                    "DTSTART" => ev.start = stamp_of(&p, ctx),
                    "DTEND" => ev.end = stamp_of(&p, ctx),
                    "DURATION" => ev.duration = parse_duration(p.value.trim().trim_start_matches('+')),
                    "RRULE" => ev.rrule = Some(p.value.trim().chars().take(1024).collect()),
                    "RDATE" => stamps_of(&p, ctx, &mut ev.rdates),
                    "EXDATE" => stamps_of(&p, ctx, &mut ev.exdates),
                    "RECURRENCE-ID" => ev.recurrence_id = stamp_of(&p, ctx),
                    "STATUS" => {
                        let v = p.value.trim();
                        ev.cancelled = v.eq_ignore_ascii_case("CANCELLED");
                        ev.status = if ev.cancelled {
                            Some("cancelled")
                        } else if v.eq_ignore_ascii_case("TENTATIVE") {
                            Some("tentative")
                        } else {
                            None
                        };
                    }
                    "LOCATION" => {
                        ev.location =
                            Some(one_line(p.value, crate::kept::MAX_PLACE)).filter(|s| !s.is_empty())
                    }
                    "GEO" => ev.geo = crate::kept::Point::parse(p.value),
                    "CATEGORIES" => {
                        for c in split_list(p.value) {
                            let c = one_line(&c, crate::kept::MAX_TAG);
                            if !c.is_empty()
                                && ev.categories.len() < crate::kept::MAX_TAGS
                                && !ev.categories.contains(&c)
                            {
                                ev.categories.push(c);
                            }
                        }
                    }
                    // RFC 5545: a class this reader does not know is private.
                    "CLASS" => ev.private = !p.value.trim().eq_ignore_ascii_case("PUBLIC"),
                    "X-CALENDARSERVER-ACCESS" => ev.private |= !p.value.trim().eq_ignore_ascii_case("PUBLIC"),
                    "TRANSP" => ev.free = p.value.trim().eq_ignore_ascii_case("TRANSPARENT"),
                    "SEQUENCE" => ev.sequence = p.value.trim().parse().unwrap_or(0),
                    "CREATED" => ev.created = utc_stamp(p.value),
                    "LAST-MODIFIED" => ev.modified = utc_stamp(p.value),
                    "ATTENDEE" | "ORGANIZER"
                        if ev.attendees.len() < crate::kept::MAX_ATTENDEES
                            && line.len() <= crate::kept::MAX_ATTENDEE_LINE =>
                    {
                        ev.attendees.push(line.to_owned());
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    });
    (events, left_out)
}

/// A list value (`CATEGORIES:a,b\,c`), split at commas that are not escaped.
fn split_list(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = v.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                cur.push('\\');
                if let Some(n) = it.next() {
                    cur.push(n);
                }
            }
            ',' => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
        if out.len() >= 64 {
            return out;
        }
    }
    out.push(cur);
    out
}

pub(crate) fn calendar_text(body: &[u8]) -> Result<std::borrow::Cow<'_, str>, String> {
    let text = String::from_utf8_lossy(body);
    if !text.contains("BEGIN:VCALENDAR") {
        return Err("the answer is not a calendar in iCalendar format".into());
    }
    Ok(text)
}

/// The occurrences of a calendar's events from `from` to `to`, the
/// recurring ones expanded, within the limits above.
pub fn read_range(body: &[u8], home: &TimeZone, from: i64, to: i64) -> Result<Read, String> {
    let text = calendar_text(body)?;
    let mut ctx = Ctx {
        home,
        zones: Vec::new(),
        by_name: HashMap::new(),
    };
    let (events, left_out) = parse(&text, &mut ctx, Some(from));
    let mut read = Read {
        events: events.len(),
        left_out,
        ..Read::default()
    };
    // Occurrences changed one by one, by the event they belong to.
    let mut changed: HashMap<&str, Vec<Stamp>> = HashMap::new();
    for ev in &events {
        if let Some(rid) = ev.recurrence_id
            && !ev.uid.is_empty()
        {
            changed.entry(ev.uid.as_str()).or_default().push(rid);
        }
    }
    let mut budget = MAX_STEPS;
    let mut out: Vec<Occurrence> = Vec::new();
    for ev in &events {
        if ev.cancelled {
            continue;
        }
        let Some(start) = ev.start else { continue };
        let name = ev
            .summary
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| NO_TITLE.to_owned());
        let all_day = start.secs.is_none();
        let first = ctx.instant(&start);
        let days = if all_day {
            match (ev.end, ev.duration) {
                (Some(e), _) if e.secs.is_none() => (e.day - start.day).max(1),
                (None, Some(d)) => (d / DAY).max(1),
                _ => 1,
            }
        } else {
            0
        };
        let length = match (ev.end, ev.duration) {
            (Some(e), _) => (ctx.instant(&e) - first).max(0),
            (None, Some(d)) => d.max(0),
            _ => 0,
        };
        // The rule is read before the closure below borrows the zones.
        let parsed = match (&ev.rrule, ev.recurrence_id) {
            (Some(text), None) => Some(rule(text, &mut ctx)),
            _ => None,
        };
        let occurrence = |s: &Stamp| {
            let st = ctx.instant(s);
            let en = if s.secs.is_none() {
                ctx.home.at_day_time(s.day + days, 0)
            } else {
                st + length
            };
            (st, en)
        };
        let mut starts: Vec<Stamp> = vec![start];
        if ev.recurrence_id.is_none() {
            if let Some(parsed) = parsed {
                match parsed {
                    Some(r) => {
                        starts = expand(&r, &start, &ctx, from - length - days * DAY, to, &mut budget)
                            .into_iter()
                            .map(|day| Stamp { day, ..start })
                            .collect();
                    }
                    None => read.left_out += 1,
                }
            }
            starts.extend(ev.rdates.iter().copied());
        }
        // By start and by day, so that a long series with many of them is not
        // compared with each.
        let (skip_at, skip_days): (Vec<&Stamp>, Vec<&Stamp>) = ev
            .exdates
            .iter()
            .chain(
                ev.recurrence_id
                    .is_none()
                    .then(|| changed.get(ev.uid.as_str()))
                    .flatten()
                    .into_iter()
                    .flatten(),
            )
            .partition(|x| x.secs.is_some());
        let skip_at: HashSet<i64> = skip_at.into_iter().map(|x| ctx.instant(x)).collect();
        let skip_days: HashSet<i64> = skip_days.into_iter().map(|x| x.day).collect();
        for s in starts {
            let (st, en) = occurrence(&s);
            let excluded = skip_at.contains(&st) || skip_days.contains(&s.day);
            if excluded || st >= to || (en <= from && st < from) {
                continue;
            }
            out.push(Occurrence {
                id: None,
                start: st,
                end: en,
                title: name.clone(),
                all_day,
            });
        }
    }
    out.sort_by(|a, b| (a.start, a.end, &a.title).cmp(&(b.start, b.end, &b.title)));
    out.dedup();
    if out.len() > MAX_OCCURRENCES {
        read.left_out += out.len() - MAX_OCCURRENCES;
        out.truncate(MAX_OCCURRENCES);
    }
    read.occurrences = out;
    Ok(read)
}

/// Whether this reader expands a repeat rule (`FREQ=WEEKLY;BYDAY=MO`).
pub fn rule_ok(text: &str) -> bool {
    let utc = TimeZone::utc();
    let mut ctx = Ctx {
        home: &utc,
        zones: Vec::new(),
        by_name: HashMap::new(),
    };
    rule(text, &mut ctx).is_some()
}

/// Days looked ahead for the next day of a repeat: a year, then ten.
const NEXT_AHEAD: [i64; 2] = [400, 4_000];

/// The first day after `after` on which a repeat rule falls that starts on
/// `start` (days since 1970; the start itself counts when it is later),
/// for a list's item that repeats in place: `None` when the rule ends
/// before (`UNTIL`, `COUNT`), falls on no day within ten years, or is not
/// one this reader expands.
pub fn next_day(text: &str, start: i64, after: i64) -> Option<i64> {
    let utc = TimeZone::utc();
    let mut ctx = Ctx {
        home: &utc,
        zones: Vec::new(),
        by_name: HashMap::new(),
    };
    let r = rule(text, &mut ctx)?;
    let first = Stamp {
        day: start,
        secs: None,
        zone: Zone::Floating,
    };
    let mut budget = MAX_STEPS;
    for ahead in NEXT_AHEAD {
        let to = (after.max(start) + ahead) * DAY;
        let days = expand(&r, &first, &ctx, after * DAY, to, &mut budget);
        if let Some(d) = days.into_iter().find(|d| *d > after) {
            return Some(d);
        }
        if budget == 0 {
            break;
        }
    }
    None
}

/// The day on which a repeat rule that starts on `start` falls for the
/// `count`th time (its last day, when it ends or its steps do before), the
/// steps taken off `budget`: `None` when that is spent, or for a rule this
/// reader does not expand.
pub(crate) fn nth_day(text: &str, start: i64, count: u32, budget: &mut usize) -> Option<i64> {
    let utc = TimeZone::utc();
    let mut ctx = Ctx {
        home: &utc,
        zones: Vec::new(),
        by_name: HashMap::new(),
    };
    let r = rule(text, &mut ctx)?;
    let first = Stamp {
        day: start,
        secs: None,
        zone: Zone::Floating,
    };
    if *budget == 0 {
        return None;
    }
    let mut own = MAX_STEPS.min(*budget);
    let given = own;
    let to = days_from_civil(9999, 12, 31) * DAY;
    let days = expand(&r, &first, &ctx, start * DAY, to, &mut own);
    *budget -= given - own;
    days.get(count.saturating_sub(1) as usize)
        .or(days.last())
        .copied()
}

/// A calendar's events as a calendar kept in HomeSM holds them, to be read
/// in from a file another program wrote: each event with its start and end
/// in its own zone (the zone its `TZID` names; the home's for a floating
/// time or a date; an end in another zone keeps that zone), its rule when it repeats (one this reader expands; else
/// only its first occurrence is kept), the occurrences it leaves out, those
/// changed on their own (`RECURRENCE-ID`, kept with their series as
/// overrides), its notes, place with its `GEO` point, categories as tags, status, class, free or
/// busy, sequence, creation and change, relative display and audio alarms
/// as reminders, and its attendee and organiser lines. An occurrence
/// changed on its own whose series is not in the file becomes an event of
/// its own, as an added date (`RDATE`) does. `X-HOMESM-*` properties are
/// not read. At most [`MAX_IMPORT`] events; the number left out comes
/// second.
pub fn events(body: &[u8], home: &TimeZone) -> Result<(Vec<Event>, usize), String> {
    let text = calendar_text(body)?;
    let mut ctx = Ctx {
        home,
        zones: Vec::new(),
        by_name: HashMap::new(),
    };
    let (raws, mut left_out) = parse(&text, &mut ctx, None);
    let when = |s: &Stamp, ctx: &Ctx| match s.secs {
        None => When::Day(s.day),
        Some(_) => When::At(ctx.instant(s)),
    };
    let zone_name = |s: &Stamp, ctx: &Ctx| -> Option<String> {
        match (s.secs, s.zone) {
            (Some(_), Zone::Named(i)) => ctx.zones.get(i).map(|z| z.name.clone()),
            _ => None,
        }
    };
    let ends = |r: &Raw, start: &Stamp, ctx: &Ctx| match (start.secs, r.end, r.duration) {
        (None, Some(e), _) if e.secs.is_none() => When::Day(e.day.max(start.day + 1)),
        (None, None, Some(d)) => When::Day(start.day + (d / DAY).max(1)),
        (None, _, _) => When::Day(start.day + 1),
        (Some(_), Some(e), _) => When::At(ctx.instant(&e).max(ctx.instant(start))),
        (Some(_), None, Some(d)) => When::At(ctx.instant(start) + d.max(0)),
        (Some(_), None, None) => When::At(ctx.instant(start)),
    };
    let title_of = |r: &Raw| {
        r.summary
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| NO_TITLE.to_owned())
    };
    // The series in the file, by UID: a changed occurrence goes with it.
    let series: std::collections::HashSet<&str> = raws
        .iter()
        .filter(|r| r.recurrence_id.is_none() && r.rrule.is_some() && !r.uid.is_empty())
        .map(|r| r.uid.as_str())
        .collect();
    let mut overrides: HashMap<&str, Vec<crate::kept::Override>> = HashMap::new();
    for r in &raws {
        let (Some(rid), Some(start)) = (r.recurrence_id, r.start) else {
            continue;
        };
        if !series.contains(r.uid.as_str()) {
            continue;
        }
        let list = overrides.entry(r.uid.as_str()).or_default();
        if list.len() >= crate::kept::MAX_OVERRIDES {
            left_out += 1;
            continue;
        }
        list.push(crate::kept::Override {
            of: when(&rid, &ctx),
            start: when(&start, &ctx),
            end: ends(r, &start, &ctx),
            title: r.summary.clone().filter(|s| !s.is_empty()),
            place: r.location.clone(),
            status: r.status.map(str::to_owned),
            notes: r.description.clone().filter(|d| !d.is_empty()),
        });
    }
    let mut out: Vec<Event> = Vec::new();
    for (n, r) in raws.iter().enumerate() {
        let Some(start) = r.start else { continue };
        // A changed occurrence of a series in the file is that series'.
        if r.recurrence_id.is_some() && series.contains(r.uid.as_str()) {
            continue;
        }
        let uid = if r.uid.is_empty() {
            format!("imported-{n}")
        } else {
            r.uid.clone()
        };
        let title = title_of(r);
        let begin = when(&start, &ctx);
        let end = ends(r, &start, &ctx);
        let length = match (begin, end) {
            (When::At(a), When::At(b)) => b - a,
            (When::Day(a), When::Day(b)) => b - a,
            _ => 0,
        };
        let repeat = match (&r.rrule, r.recurrence_id) {
            (Some(text), None) => {
                if rule(text, &mut ctx).is_some() {
                    Some(text.clone())
                } else {
                    left_out += 1;
                    None
                }
            }
            _ => None,
        };
        let id = match r.recurrence_id {
            Some(rid) => match when(&rid, &ctx) {
                When::Day(d) => format!("{uid}-{d}"),
                When::At(t) => format!("{uid}-{t}"),
            },
            None => uid.clone(),
        };
        let mut except: Vec<When> = Vec::new();
        if repeat.is_some() {
            except.extend(r.exdates.iter().map(|x| when(x, &ctx)));
            except.sort();
            except.dedup();
        }
        let mut e = Event::new(id, title, begin, end);
        e.zone = zone_name(&start, &ctx);
        // An end written in a zone of its own (a flight's arrival) keeps it.
        e.end_zone = r
            .end
            .and_then(|x| zone_name(&x, &ctx))
            .filter(|z| Some(z) != e.zone.as_ref());
        e.overrides = if repeat.is_some() {
            overrides.remove(r.uid.as_str()).unwrap_or_default()
        } else {
            Vec::new()
        };
        e.repeat = repeat;
        e.except = except;
        e.notes = r.description.clone().filter(|d| !d.is_empty());
        e.place = r.location.clone();
        e.point = r.geo.filter(|_| e.place.is_some());
        e.tags = r.categories.clone();
        e.status = r.status.map(str::to_owned);
        e.busy = !r.free;
        // What a changed occurrence has as its series has it, it takes from its series.
        for o in &mut e.overrides {
            if o.title.as_deref() == Some(e.title.as_str()) {
                o.title = None;
            }
            if o.place == e.place {
                o.place = None;
            }
            if o.notes == e.notes {
                o.notes = None;
            }
            if o.status == e.status {
                o.status = None;
            }
        }
        e.private = r.private;
        e.reminders = r.alarms.clone();
        e.attendees = r.attendees.clone();
        e.sequence = r.sequence;
        e.created = r.created;
        e.modified = r.modified;
        if r.recurrence_id.is_none() {
            for (k, rd) in r.rdates.iter().enumerate() {
                let b = when(rd, &ctx);
                let en = match b {
                    When::Day(d) => When::Day(d + length.max(1)),
                    When::At(t) => When::At(t + length),
                };
                let mut x = e.clone();
                x.uid = format!("{uid}-rdate-{k}");
                x.start = b;
                x.end = en;
                x.zone = zone_name(rd, &ctx).or_else(|| e.zone.clone());
                x.repeat = None;
                x.except = Vec::new();
                x.overrides = Vec::new();
                out.push(x);
            }
        }
        out.push(e);
    }
    // The series first, in the order the file had them.
    out.sort_by_key(|e| e.uid.contains("-rdate-"));
    if out.len() > MAX_IMPORT {
        left_out += out.len() - MAX_IMPORT;
        out.truncate(MAX_IMPORT);
    }
    Ok((out, left_out))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_base::time::{HOUR, format_rfc3339, parse_rfc3339};

    fn at(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }

    fn cal(events: &str) -> Vec<u8> {
        format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Test//EN\r\n{events}END:VCALENDAR\r\n")
            .into_bytes()
    }

    fn starts(r: &Read) -> Vec<String> {
        r.occurrences.iter().map(|o| format_rfc3339(o.start)).collect()
    }

    fn lj() -> TimeZone {
        TimeZone::named("Europe/London").unwrap()
    }

    #[test]
    fn lines_unfold_and_titles_read() {
        let body = cal(concat!(
            "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261110T090000Z\r\nDTEND:20261110T100000Z\r\n",
            "SUMMARY:Dentist\\, then\r\n  the post office\\nand home\r\n",
            "BEGIN:VALARM\r\nTRIGGER:-PT15M\r\nSUMMARY:Alarm text\r\nEND:VALARM\r\nEND:VEVENT\r\n",
        ));
        let r = read(&body, &lj(), at("2026-11-10T01:00:00Z")).unwrap();
        assert_eq!(r.occurrences.len(), 1);
        let o = &r.occurrences[0];
        assert_eq!(o.title, "Dentist, then the post office and home");
        assert_eq!(
            (o.start, o.end),
            (at("2026-11-10T09:00:00Z"), at("2026-11-10T10:00:00Z"))
        );
        assert!(!o.all_day);
        // LF only, and a parameter in quotes with a colon in it.
        let p = prop("DTSTART;TZID=\"(UTC+01:00) Amsterdam, Berlin: x\";X=1:20261110T090000").unwrap();
        assert_eq!(p.param("TZID"), Some("(UTC+01:00) Amsterdam, Berlin: x"));
        assert_eq!(p.value, "20261110T090000");
        assert!(read(b"<html>login</html>", &lj(), 0).is_err());
        let long = "x".repeat(300);
        assert_eq!(title(&long).chars().count(), MAX_TITLE);
    }

    #[test]
    fn all_day_floating_and_zones() {
        let body = cal(concat!(
            "BEGIN:VEVENT\r\nUID:holiday\r\nDTSTART;VALUE=DATE:20261111\r\nDTEND;VALUE=DATE:20261113\r\nSUMMARY:Trip\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:float\r\nDTSTART:20261110T180000\r\nDURATION:PT1H30M\r\nSUMMARY:Choir\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:win\r\nDTSTART;TZID=W. Europe Standard Time:20261110T090000\r\nDTEND;TZID=W. Europe Standard Time:20261110T100000\r\nSUMMARY:Work\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:ny\r\nDTSTART;TZID=Eastern Standard Time:20261110T090000\r\nSUMMARY:Call\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:moz\r\nDTSTART;TZID=/mozilla.org/20050126_1/Europe/London:20261110T090000\r\nSUMMARY:London\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:x\r\nDTSTART;TZID=Nowhere/Special:20261110T070000\r\nSUMMARY:Unknown zone\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:gone\r\nDTSTART:20261110T130000Z\r\nSTATUS:CANCELLED\r\nSUMMARY:Off\r\nEND:VEVENT\r\n",
        ));
        let r = read(&body, &lj(), at("2026-11-10T01:00:00Z")).unwrap();
        let by = |t: &str| r.occurrences.iter().find(|o| o.title == t).unwrap();
        // All day: local midnight to midnight, two days.
        let trip = by("Trip");
        assert!(trip.all_day);
        assert_eq!(
            (trip.start, trip.end),
            (at("2026-11-11T00:00:00Z"), at("2026-11-13T00:00:00Z"))
        );
        // Floating: the calendar's zone.
        assert_eq!(by("Choir").start, at("2026-11-10T18:00:00Z"));
        assert_eq!(by("Choir").end, at("2026-11-10T19:30:00Z"));
        // Windows names.
        assert_eq!(by("Work").start, at("2026-11-10T08:00:00Z"));
        assert_eq!(by("Call").start, at("2026-11-10T14:00:00Z"));
        assert_eq!(by("Call").end, by("Call").start, "no end: it ends as it begins");
        assert_eq!(by("London").start, at("2026-11-10T09:00:00Z"));
        assert_eq!(
            by("Unknown zone").start,
            at("2026-11-10T07:00:00Z"),
            "read as floating"
        );
        assert!(r.occurrences.iter().all(|o| o.title != "Off"));
        assert_eq!(
            iana("Central Europe Standard Time").as_deref(),
            Some("Europe/Budapest")
        );
        assert_eq!(iana("FLE Standard Time").as_deref(), Some("Europe/Kiev"));
        assert_eq!(iana("UTC").as_deref(), Some("UTC"));
        assert_eq!(iana("GMT Standard Time").as_deref(), Some("Europe/London"));
        assert_eq!(
            iana("Pacific Standard Time").as_deref(),
            Some("America/Los_Angeles")
        );
        assert_eq!(
            iana("(UTC+01:00) Belgrade, Bratislava, Budapest, Ljubljana, Prague").as_deref(),
            Some("Europe/Budapest")
        );
    }

    #[test]
    fn a_weekly_event_keeps_its_hour_across_the_change_to_winter_time() {
        // Every Thursday 09:00 in London; summer time ends on 25 October 2026.
        let body = cal(concat!(
            "BEGIN:VEVENT\r\nUID:w\r\nDTSTART;TZID=Europe/London:20261015T090000\r\n",
            "DTEND;TZID=Europe/London:20261015T100000\r\nRRULE:FREQ=WEEKLY;BYDAY=TH\r\nSUMMARY:Team\r\nEND:VEVENT\r\n",
        ));
        let r = read(&body, &lj(), at("2026-10-21T13:00:00Z")).unwrap();
        let s = starts(&r);
        assert_eq!(s[0], "2026-10-22T08:00:00.000Z", "09:00 summer time");
        assert_eq!(s[1], "2026-10-29T09:00:00.000Z", "09:00 winter time");
        assert_eq!(r.occurrences[1].end - r.occurrences[1].start, HOUR);
        assert_eq!(s.len(), 5, "to 20 November");
    }

    #[test]
    fn counts_untils_intervals_and_days_of_the_month() {
        let now = at("2026-11-10T01:00:00Z");
        let one_at = |rule: &str, start: &str, now: i64| {
            let body = cal(&format!(
                "BEGIN:VEVENT\r\nUID:r\r\nDTSTART:{start}\r\nDTEND:{start}\r\nRRULE:{rule}\r\nSUMMARY:R\r\nEND:VEVENT\r\n"
            ));
            starts(&read(&body, &TimeZone::utc(), now).unwrap())
        };
        let one = |rule: &str, start: &str| one_at(rule, start, now);
        // A count from long ago is used up; from yesterday it is not.
        assert!(one("FREQ=DAILY;COUNT=3", "20260101T110000Z").is_empty());
        assert_eq!(
            one("FREQ=DAILY;COUNT=3", "20261109T110000Z"),
            [
                "2026-11-09T11:00:00.000Z",
                "2026-11-10T11:00:00.000Z",
                "2026-11-11T11:00:00.000Z"
            ]
        );
        // Every other day from a start long ago, without a count.
        let s = one("FREQ=DAILY;INTERVAL=2", "20200101T110000Z");
        assert_eq!(s[0], "2026-11-09T11:00:00.000Z");
        assert_eq!(s[1], "2026-11-11T11:00:00.000Z");
        // Until, inclusive.
        assert_eq!(
            one("FREQ=DAILY;UNTIL=20261111T110000Z", "20261109T110000Z").len(),
            3
        );
        assert_eq!(one("FREQ=DAILY;UNTIL=20261110", "20261109T110000Z").len(), 2);
        // The second Monday and the last Friday of each month, to 30 days ahead.
        assert_eq!(
            one("FREQ=MONTHLY;BYDAY=2MO", "20260112T100000Z"),
            ["2026-11-09T10:00:00.000Z"]
        );
        assert_eq!(
            one_at(
                "FREQ=MONTHLY;BYDAY=2MO",
                "20260112T100000Z",
                at("2026-12-01T01:00:00Z")
            ),
            ["2026-12-14T10:00:00.000Z"]
        );
        assert_eq!(
            one("FREQ=MONTHLY;BYDAY=-1FR", "20260130T100000Z"),
            ["2026-11-27T10:00:00.000Z"]
        );
        assert_eq!(
            one_at(
                "FREQ=MONTHLY;BYDAY=-1FR",
                "20260130T100000Z",
                at("2026-12-20T01:00:00Z")
            ),
            ["2026-12-25T10:00:00.000Z"]
        );
        // The last weekday of the month, as Outlook writes it.
        assert_eq!(
            one(
                "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
                "20260130T100000Z"
            )[0],
            "2026-11-30T10:00:00.000Z"
        );
        // The 31st only in months that have one; the last day of each month.
        assert_eq!(
            one_at(
                "FREQ=MONTHLY;BYMONTHDAY=31",
                "20260131T100000Z",
                at("2026-11-01T01:00:00Z")
            ),
            ["2026-10-31T10:00:00.000Z"]
        );
        assert_eq!(
            one_at(
                "FREQ=MONTHLY;BYMONTHDAY=31",
                "20260131T100000Z",
                at("2026-12-20T01:00:00Z")
            ),
            ["2026-12-31T10:00:00.000Z"]
        );
        assert_eq!(
            one("FREQ=MONTHLY;BYMONTHDAY=-1", "20260131T100000Z")[0],
            "2026-11-30T10:00:00.000Z"
        );
        // Yearly: a birthday; a day of a month by weekday.
        assert_eq!(
            one("FREQ=YEARLY", "19801125T010000Z")[0],
            "2026-11-25T01:00:00.000Z"
        );
        assert_eq!(
            one("FREQ=YEARLY;BYMONTH=11;BYDAY=4TH", "20201126T130000Z")[0],
            "2026-11-26T13:00:00.000Z"
        );
        // Weekly on two days, every other week, weeks starting on Sunday.
        let s = one("FREQ=WEEKLY;INTERVAL=2;BYDAY=TU,TH;WKST=SU", "20261103T090000Z");
        assert_eq!(
            s[..3],
            [
                "2026-11-17T09:00:00.000Z",
                "2026-11-19T09:00:00.000Z",
                "2026-12-01T09:00:00.000Z"
            ]
        );
        // Not expanded: by the hour. Only its first occurrence, which is past.
        assert!(one("FREQ=HOURLY", "20261108T110000Z").is_empty());
    }

    #[test]
    fn exceptions_and_changed_occurrences() {
        let body = cal(concat!(
            "BEGIN:VEVENT\r\nUID:yoga@x\r\nDTSTART;TZID=Europe/London:20261102T180000\r\nDURATION:PT1H\r\n",
            "RRULE:FREQ=DAILY;COUNT=14\r\nEXDATE;TZID=Europe/London:20261111T180000,20261112T180000\r\n",
            "SUMMARY:Yoga\r\nEND:VEVENT\r\n",
            // The 13th moved to 19:00 and renamed; the 14th cancelled.
            "BEGIN:VEVENT\r\nUID:yoga@x\r\nRECURRENCE-ID;TZID=Europe/London:20261113T180000\r\n",
            "DTSTART;TZID=Europe/London:20261113T190000\r\nDTEND;TZID=Europe/London:20261113T200000\r\nSUMMARY:Yoga (late)\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:yoga@x\r\nRECURRENCE-ID;TZID=Europe/London:20261114T180000\r\n",
            "DTSTART;TZID=Europe/London:20261114T180000\r\nSTATUS:CANCELLED\r\nSUMMARY:Yoga\r\nEND:VEVENT\r\n",
            // An all-day series with a date excluded.
            "BEGIN:VEVENT\r\nUID:bins\r\nDTSTART;VALUE=DATE:20261110\r\nRRULE:FREQ=WEEKLY\r\nEXDATE;VALUE=DATE:20261117\r\nSUMMARY:Bins\r\nEND:VEVENT\r\n",
        ));
        let r = read(&body, &lj(), at("2026-11-10T13:00:00Z")).unwrap();
        let yoga: Vec<String> = r
            .occurrences
            .iter()
            .filter(|o| o.title.starts_with("Yoga"))
            .map(|o| format!("{} {}", format_rfc3339(o.start), o.title))
            .collect();
        assert_eq!(
            yoga,
            [
                "2026-11-09T18:00:00.000Z Yoga",
                "2026-11-10T18:00:00.000Z Yoga",
                "2026-11-13T19:00:00.000Z Yoga (late)",
                "2026-11-15T18:00:00.000Z Yoga"
            ]
        );
        let bins: Vec<String> = r
            .occurrences
            .iter()
            .filter(|o| o.title == "Bins")
            .map(|o| format_rfc3339(o.start))
            .collect();
        assert_eq!(
            bins[..2],
            ["2026-11-10T00:00:00.000Z", "2026-11-24T00:00:00.000Z"]
        );
    }

    #[test]
    fn limits_hold() {
        // Many single events long past are dropped; recurring ones from long
        // ago are expanded only near now; the steps are bounded.
        let mut events = String::new();
        for i in 0..20_000 {
            events.push_str(&format!(
                "BEGIN:VEVENT\r\nUID:p{i}\r\nDTSTART:2015{:02}{:02}T100000Z\r\nSUMMARY:Old {i}\r\nEND:VEVENT\r\n",
                1 + i % 12,
                1 + i % 28
            ));
        }
        for i in 0..100 {
            events.push_str(&format!(
                "BEGIN:VEVENT\r\nUID:d{i}\r\nDTSTART:20000101T{:02}0000Z\r\nRRULE:FREQ=DAILY\r\nSUMMARY:Daily {i}\r\nEND:VEVENT\r\n",
                i % 24
            ));
        }
        let body = cal(&events);
        assert!(body.len() < BODY_LIMIT);
        let started = std::time::Instant::now();
        let r = read(&body, &TimeZone::utc(), at("2026-11-10T01:00:00Z")).unwrap();
        println!(
            "{} KiB, {} events kept, {} occurrences, in {:?}",
            body.len() / 1024,
            r.events,
            r.occurrences.len(),
            started.elapsed()
        );
        assert_eq!(r.events, 100);
        assert_eq!(r.occurrences.len(), MAX_OCCURRENCES);
        assert!(r.left_out > 0);
        assert!(r.occurrences.windows(2).all(|w| w[0].start <= w[1].start));
        assert!(r.occurrences[0].start >= at("2026-11-09T01:00:00Z"));
    }

    #[test]
    fn the_next_day_of_a_repeat() {
        let d = |s: &str| {
            let (y, m, dd) = (&s[0..4], &s[5..7], &s[8..10]);
            days_from_civil(y.parse().unwrap(), m.parse().unwrap(), dd.parse().unwrap())
        };
        let mon = d("2026-11-09");
        assert_eq!(
            next_day("FREQ=WEEKLY;BYDAY=MO", mon, d("2026-11-11")),
            Some(d("2026-11-16"))
        );
        assert_eq!(next_day("FREQ=WEEKLY;BYDAY=MO", mon, mon), Some(d("2026-11-16")));
        assert_eq!(
            next_day("FREQ=WEEKLY;INTERVAL=2", mon, mon),
            Some(d("2026-11-23"))
        );
        assert_eq!(
            next_day("FREQ=WEEKLY;INTERVAL=2", mon, d("2026-11-24")),
            Some(d("2026-12-07"))
        );
        assert_eq!(next_day("FREQ=DAILY;INTERVAL=3", mon, mon), Some(mon + 3));
        // A day the month lacks is skipped, as RFC 5545 says.
        assert_eq!(
            next_day("FREQ=MONTHLY", d("2026-01-31"), d("2026-01-31")),
            Some(d("2026-03-31"))
        );
        assert_eq!(
            next_day("FREQ=MONTHLY;BYDAY=-1FR", mon, mon),
            Some(d("2026-11-27"))
        );
        assert_eq!(
            next_day("FREQ=YEARLY", d("2024-02-29"), d("2024-02-29")),
            Some(d("2028-02-29"))
        );
        // A start later than `after` is the next day itself.
        assert_eq!(next_day("FREQ=WEEKLY;BYDAY=MO", mon, mon - 1), Some(mon));
        assert_eq!(next_day("FREQ=WEEKLY;UNTIL=20261115", mon, mon), None);
        assert_eq!(next_day("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30", mon, mon), None);
        assert_eq!(next_day("FREQ=HOURLY", mon, mon), None);
    }
}
