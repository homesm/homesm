//! The engine: which days a country's document gives an area in a year
//! (docs/contracts/holidays.md, "Rules" and "Moves off a weekend"). The
//! tool that compiles the files computes the same in its own engine; the test vectors
//! hold both to the same dates.

use std::collections::HashSet;
use std::sync::Arc;

use homesm_base::time::{civil_from_days, days_from_civil, days_in_month, weekday};

use crate::doc::{Base, DayDef, Document, Policy, Then, When};
use crate::{Area, Date, Day, Kind, Names};

/// YYYY-MM-DD as a day count.
pub fn parse_date(s: &str) -> Option<Date> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    ((1..=12).contains(&m) && (1..=days_in_month(y, m)).contains(&d)).then(|| days_from_civil(y, m, d))
}

/// Western Easter Sunday of a year (the Gregorian computus).
pub fn easter(y: i64) -> Date {
    let a = y % 19;
    let b = y / 100;
    let c = y % 100;
    let d = b / 4;
    let e = b % 4;
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let i = c / 4;
    let k = c % 4;
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = (h + l - 7 * m + 114) / 31;
    let day = (h + l - 7 * m + 114) % 31 + 1;
    days_from_civil(y, month as u32, day as u32)
}

/// Orthodox Easter Sunday of a year (the Julian computus), in the Gregorian calendar.
pub fn orthodox_easter(y: i64) -> Date {
    let a = y % 4;
    let b = y % 7;
    let c = y % 19;
    let d = (19 * c + 15) % 30;
    let e = (2 * a + 4 * b - d + 34).rem_euclid(7);
    let month = (d + e + 114) / 31;
    let day = (d + e + 114) % 31 + 1;
    days_from_civil(y, month as u32, day as u32) + (y / 100 - y / 400 - 2)
}

fn fixed(y: i64, m: u32, d: u32) -> Option<Date> {
    (d <= days_in_month(y, m)).then(|| days_from_civil(y, m, d))
}

fn nth_weekday(y: i64, m: u32, wd: u32, n: i8) -> Option<Date> {
    if n > 0 {
        let first = days_from_civil(y, m, 1);
        let d = first + (i64::from(wd) - i64::from(weekday(first))).rem_euclid(7) + 7 * (i64::from(n) - 1);
        (civil_from_days(d).1 == m).then_some(d)
    } else {
        let last = days_from_civil(y, m, days_in_month(y, m));
        Some(last - (i64::from(weekday(last)) - i64::from(wd)).rem_euclid(7))
    }
}

fn within(d: Date, since: Option<Date>, until: Option<Date>) -> bool {
    since.is_none_or(|s| d >= s) && until.is_none_or(|u| d <= u)
}

/// A day's date in a year; `None` when it has none that year. `depth` stops
/// days that name each other in a circle.
fn date_of(doc: &Document, i: usize, y: i64, depth: u32) -> Option<Date> {
    let day = doc.days.get(i)?;
    if let Some((_, d)) = day.dates.iter().find(|(yy, _)| *yy == y) {
        return *d;
    }
    if let Some((n, from)) = day.every
        && (y < from || (y - from) % n != 0)
    {
        return None;
    }
    let mut date = match day.base {
        Base::Date(m, d) => fixed(y, m, d)?,
        Base::Easter(n) => easter(y) + n,
        Base::Orthodox(n) => orthodox_easter(y) + n,
        Base::Nth(m, wd, n) => nth_weekday(y, m, wd, n)?,
        Base::OnOrAfter(m, d, wd) => {
            let start = fixed(y, m, d)?;
            start + (i64::from(wd) - i64::from(weekday(start))).rem_euclid(7)
        }
        Base::OnOrBefore(m, d, wd) => {
            let end = fixed(y, m, d)?;
            end - (i64::from(weekday(end)) - i64::from(wd)).rem_euclid(7)
        }
        Base::After(other, n) => {
            if depth > 16 {
                return None;
            }
            date_of(doc, other, y, depth + 1)? + n
        }
        Base::Table | Base::Unknown => return None,
    };
    for (when, then) in &day.moves {
        let meets = match *when {
            When::Weekdays(mask) => mask & (1 << weekday(date)) != 0,
            When::Easter(a, b) => {
                let e = easter(y);
                date >= e + a && date <= e + b
            }
            When::Orthodox(a, b) => {
                let e = orthodox_easter(y);
                date >= e + a && date <= e + b
            }
            When::Date(m, d) => fixed(y, m, d) == Some(date),
        };
        if meets {
            date = match *then {
                Then::Days(n) => date + n,
                Then::Next(wd) => date + 1 + (i64::from(wd) - i64::from(weekday(date + 1))).rem_euclid(7),
                Then::Previous(wd) => date - 1 - (i64::from(weekday(date - 1)) - i64::from(wd)).rem_euclid(7),
                Then::None => return None,
            };
        }
    }
    Some(date)
}

/// The area's id and those above it, the country last.
pub(crate) fn chain(doc: &Document, id: &str) -> Vec<Arc<str>> {
    let mut out: Vec<Arc<str>> = Vec::new();
    let mut at = Some(id.to_owned());
    while let Some(a) = at {
        let next = if let Some((p, _)) = a.split_once(':') {
            Some(p.to_owned())
        } else if let Some((p, _)) = a.split_once('-') {
            Some(p.to_owned())
        } else {
            None
        };
        out.push(Arc::from(a.as_str()));
        at = next;
    }
    if out.last().is_none_or(|c| **c != *doc.country) {
        out.push(Arc::from(doc.country.as_str()));
    }
    out
}

/// The kinds that count as days off in an area when nobody set them.
pub(crate) fn default_kinds<'a>(doc: &'a Document, chain: &[Arc<str>]) -> &'a [Kind] {
    chain
        .iter()
        .find_map(|id| {
            doc.areas
                .iter()
                .find(|a| a.id == *id)
                .and_then(|a| a.days_off.as_deref())
        })
        .unwrap_or(&doc.days_off)
}

/// The days of the week that are an area's weekend, 0 Sunday to 6 Saturday:
/// its own, else those of the nearest area above it.
pub(crate) fn weekend<'a>(doc: &'a Document, chain: &[Arc<str>]) -> &'a [u32] {
    chain
        .iter()
        .find_map(|id| {
            doc.areas
                .iter()
                .find(|a| a.id == *id)
                .and_then(|a| a.weekend.as_deref())
        })
        .unwrap_or(&doc.weekend)
}

/// Whether a day of a kind moves off a weekend where the law moves it: the
/// kinds that are a day off for someone (public, bank, government, local).
fn moves(kind: Kind) -> bool {
    matches!(kind, Kind::Public | Kind::Bank | Kind::Government | Kind::Local)
}

/// Whether a kind counts as a day off under a setting of kinds: a local day
/// counts where public ones do.
pub fn counts(kind: Kind, kinds: &[Kind]) -> bool {
    kinds.contains(&kind) || (kind == Kind::Local && kinds.contains(&Kind::Public))
}

fn policy_on(doc: &Document, day: &DayDef, date: Date) -> (Policy, Option<Arc<Names>>) {
    let general = doc.observed.iter().find(|o| within(date, o.since, o.until));
    match day.observed {
        Some(p) => (p, general.and_then(|o| o.name.clone())),
        None => general.map_or((Policy::None, None), |o| (o.policy, o.name.clone())),
    }
}

/// The days the document gives an area from the rules of a year, in date
/// order; a day moved off a weekend may fall in the year before or after.
pub fn compute(doc: &Document, area: &Area, y: i64) -> Vec<Day> {
    let Some(def) = doc.area(&area.id) else {
        return Vec::new();
    };
    let chain = chain(doc, &def.id);
    let defaults = default_kinds(doc, &chain);
    let setting: &[Kind] = area.kinds.as_deref().unwrap_or(defaults);
    let weekend = weekend(doc, &chain);
    let is_weekend = |d: Date| weekend.contains(&weekday(d));
    let valid = |id: &Arc<str>, date: Date| {
        doc.areas
            .iter()
            .find(|a| a.id == *id)
            .is_none_or(|a| within(date, a.since, a.until))
    };
    let suspended_on = |date: Date, kind: Kind| {
        doc.suspended.iter().any(|s| {
            s.areas.iter().any(|a| chain.contains(a))
                && within(date, Some(s.from), s.until)
                && s.kinds.as_ref().is_none_or(|k| k.contains(&kind))
        })
    };
    let country: Arc<str> = Arc::from(doc.country.as_str());
    let mut out: Vec<(Day, bool, usize)> = Vec::new();
    for (i, day) in doc.days.iter().enumerate() {
        let Some(kind) = day.kind else { continue };
        let Some(date) = date_of(doc, i, y, 0) else {
            continue;
        };
        if !within(date, day.since, day.until) {
            continue;
        }
        // The nearest area that says something of the day decides.
        let at = chain.iter().find_map(|id| {
            if day.areas.contains(id) && valid(id, date) {
                Some(Some(id))
            } else {
                day.except.contains(id).then_some(None)
            }
        });
        let Some(Some(at)) = at else { continue };
        let suspended = suspended_on(date, kind);
        let entry = Day {
            date,
            id: day.id.clone(),
            country: country.clone(),
            area: at.clone(),
            kind,
            who: day.who.clone(),
            part: day.part,
            names: day.name.clone(),
            note: day.note.clone(),
            source: doc.source(day.source),
            off: counts(kind, setting) && !suspended,
            suspended,
            observed_from: None,
            estimated: day.estimated.contains(&y),
        };
        out.push((entry, moves(kind) && !suspended, i));
    }
    out.sort_by_key(|(d, _, _)| d.date);

    // Moves off a weekend, in date order.
    let mut taken: HashSet<Date> = out
        .iter()
        .filter(|(_, by_default, _)| *by_default)
        .map(|(d, _, _)| d.date)
        .collect();
    let mut extra: Vec<Day> = Vec::new();
    for (entry, by_default, i) in &out {
        if !*by_default || !is_weekend(entry.date) {
            continue;
        }
        let Some(def) = doc.days.get(*i) else { continue };
        let (policy, name) = policy_on(doc, def, entry.date);
        let wd = weekday(entry.date);
        let to = match policy {
            Policy::SatFriSunMon => Some(if wd == 6 { entry.date - 1 } else { entry.date + 1 }),
            Policy::SunMon => (wd == 0).then_some(entry.date + 1),
            Policy::NextWorkday => {
                let mut to = entry.date + 1;
                while is_weekend(to) || taken.contains(&to) {
                    to += 1;
                }
                Some(to)
            }
            Policy::None => None,
        };
        let Some(to) = to else { continue };
        taken.insert(to);
        let names: Names = entry
            .names
            .iter()
            .map(|(lang, own)| {
                let template = name.as_ref().and_then(|n| n.get(lang).or_else(|| n.get("en")));
                (
                    lang.clone(),
                    template.map_or_else(|| own.clone(), |t| t.replacen("{name}", own, 1)),
                )
            })
            .collect();
        extra.push(Day {
            date: to,
            id: Arc::from(format!("{}.observed", entry.id)),
            names: Arc::new(names),
            observed_from: Some(entry.date),
            ..entry.clone()
        });
    }

    // Transfers: a weekday off.
    for t in &doc.transfers {
        if !t.areas.iter().any(|a| chain.contains(a)) {
            continue;
        }
        if let Some(off) = t.off.filter(|d| civil_from_days(*d).0 == y) {
            let (yy, m, d) = civil_from_days(off);
            extra.push(Day {
                date: off,
                id: Arc::from(format!("transfer_{yy:04}{m:02}{d:02}")),
                country: country.clone(),
                area: country.clone(),
                kind: Kind::Public,
                who: None,
                part: None,
                names: doc.transfer_name.clone().unwrap_or_else(|| {
                    Arc::new(Names::from([("en".to_owned(), "Day off moved".to_owned())]))
                }),
                note: None,
                source: doc.source(t.source),
                off: counts(Kind::Public, setting),
                suspended: false,
                observed_from: None,
                estimated: false,
            });
        }
    }
    let mut all: Vec<Day> = out.into_iter().map(|(d, _, _)| d).chain(extra).collect();
    all.sort_by_key(|d| d.date);
    all
}

/// The days of an area that fall in a year: those of its rules and of the
/// years around it, for days moved across New Year.
pub fn days_in(doc: &Document, area: &Area, year: i32) -> Vec<Day> {
    let y = i64::from(year.clamp(crate::FIRST_YEAR, crate::LAST_YEAR));
    (y - 1..=y + 1)
        .flat_map(|yy| compute(doc, area, yy))
        .filter(|d| civil_from_days(d.date).0 == y)
        .collect()
}

/// The days of an area from one day to another, both counted, in date order.
pub fn days_between(doc: &Document, area: &Area, from: Date, to: Date) -> Vec<Day> {
    let (y0, y1) = (civil_from_days(from).0, civil_from_days(to).0);
    let mut out = Vec::new();
    for y in y0..=y1.min(y0 + 3) {
        let year = i32::try_from(y).unwrap_or(crate::LAST_YEAR);
        out.extend(
            days_in(doc, area, year)
                .into_iter()
                .filter(|d| d.date >= from && d.date <= to),
        );
    }
    out
}

/// Whether a transfer makes a day of the area a workday.
pub fn worked(doc: &Document, area: &Area, date: Date) -> bool {
    let Some(def) = doc.area(&area.id) else {
        return false;
    };
    let chain = chain(doc, &def.id);
    doc.transfers
        .iter()
        .any(|t| t.work == Some(date) && t.areas.iter().any(|a| chain.contains(a)))
}

/// YYYY-MM-DD of a day count.
pub fn iso(d: Date) -> String {
    let (y, m, dd) = civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

/// One line for each day an area's rules give in a year, and for each
/// weekend day a transfer makes a workday, sorted: the compiling tool's engine
/// gives the same lines (its tools/lib/holidays.mjs, engineLines), and the
/// tests compare their SHA-256 over 1990 to 2100.
pub fn engine_lines(doc: &Document, area: &str, y: i64) -> Vec<String> {
    let time = |p: Option<crate::Part>| match p {
        None => "-".to_owned(),
        Some(crate::Part::From(m)) => format!("from{:02}:{:02}", m / 60, m % 60),
        Some(crate::Part::Until(m)) => format!("until{:02}:{:02}", m / 60, m % 60),
    };
    let mut lines: Vec<String> = compute(doc, &Area::new(area), y)
        .into_iter()
        .map(|d| {
            format!(
                "{} {} {} {} {} {} {} {} {}",
                iso(d.date),
                d.id,
                d.kind.as_str(),
                u8::from(d.off),
                u8::from(d.suspended),
                time(d.part),
                d.observed_from.map_or_else(|| "-".to_owned(), iso),
                u8::from(d.estimated),
                d.names.get("en").map_or("", String::as_str)
            )
        })
        .collect();
    if let Some(def) = doc.area(area) {
        let chain = chain(doc, &def.id);
        for t in &doc.transfers {
            if let Some(w) = t.work.filter(|w| civil_from_days(*w).0 == y)
                && t.areas.iter().any(|a| chain.contains(a))
            {
                lines.push(format!("{} work", iso(w)));
            }
        }
    }
    lines.sort();
    lines
}
