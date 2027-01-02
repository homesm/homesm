//! An iCalendar object as a CalDAV server or a link holds it: its
//! components, each property line kept as it came, read into [`Fields`]
//! and expanded into occurrences, and changed in place for a write
//! (read-modify-write): only the properties HomeSM maps are set, and every
//! other line (ORGANIZER, attendees' lines, X- properties, alarms HomeSM
//! does not change, attachments) is written back as it was.

use homesm_base::time::{DAY, SECOND, days_from_civil, format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;

use crate::fields::{Change, Fields, MAX_REMINDERS, Occ, When, date_basic, start_key, utc_basic};

/// The largest object read: one event with its overrides.
pub const MAX_OBJECT: usize = 256 * 1024;
/// Components and lines of one object, at most.
const MAX_COMPONENTS: usize = 500;
const MAX_LINES: usize = 5_000;

/// One component: its name, its property lines (unfolded, as they came)
/// and the components inside it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comp {
    pub name: String,
    pub lines: Vec<String>,
    pub children: Vec<Comp>,
}

/// A property line split: its name (upper case), its parameters as
/// written, its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prop<'a> {
    pub name: String,
    pub params: &'a str,
    pub value: &'a str,
}

impl Prop<'_> {
    /// A parameter's value, quotes taken off.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .split(';')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().trim_matches('"'))
    }
}

/// Splits a line at its first `:` outside quotes.
pub fn prop(line: &str) -> Option<Prop<'_>> {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => {
                let head = &line[..i];
                let (name, params) = match head.find(';') {
                    Some(j) => (&head[..j], &head[j + 1..]),
                    None => (head, ""),
                };
                return Some(Prop {
                    name: name.trim().to_ascii_uppercase(),
                    params,
                    value: &line[i + 1..],
                });
            }
            _ => {}
        }
    }
    None
}

/// Reads an object: the outermost component (a `VCALENDAR`).
pub fn parse(text: &str) -> Result<Comp, String> {
    if text.len() > MAX_OBJECT {
        return Err(format!("an object larger than {} KiB", MAX_OBJECT / 1024));
    }
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = raw.strip_prefix(' ').or_else(|| raw.strip_prefix('\t')) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
            }
            continue;
        }
        if raw.is_empty() {
            continue;
        }
        if lines.len() >= MAX_LINES {
            return Err("an object of too many lines".into());
        }
        lines.push(raw.to_owned());
    }
    let mut stack: Vec<Comp> = Vec::new();
    let mut root: Option<Comp> = None;
    let mut count = 0;
    for l in lines {
        let p = prop(&l);
        match p.as_ref().map(|p| p.name.as_str()) {
            Some("BEGIN") => {
                count += 1;
                if count > MAX_COMPONENTS || stack.len() > 8 {
                    return Err("an object of too many components".into());
                }
                let name = p.map(|p| p.value.trim().to_ascii_uppercase()).unwrap_or_default();
                stack.push(Comp {
                    name,
                    ..Comp::default()
                });
            }
            Some("END") => {
                let Some(c) = stack.pop() else {
                    return Err("an END without its BEGIN".into());
                };
                match stack.last_mut() {
                    Some(parent) => parent.children.push(c),
                    None => {
                        root = Some(c);
                        break;
                    }
                }
            }
            _ => {
                if let Some(c) = stack.last_mut() {
                    c.lines.push(l);
                }
            }
        }
    }
    let root = root.ok_or("not an iCalendar object")?;
    if root.name != "VCALENDAR" {
        return Err("not an iCalendar object".into());
    }
    Ok(root)
}

/// A line folded at 75 octets, as RFC 5545 asks, with CRLF.
fn fold(out: &mut String, line: &str) {
    let mut width = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if width + n > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += n;
    }
    out.push_str("\r\n");
}

impl Comp {
    /// The object written out.
    pub fn write(&self) -> String {
        let mut out = String::new();
        self.write_into(&mut out);
        out
    }
    fn write_into(&self, out: &mut String) {
        fold(out, &format!("BEGIN:{}", self.name));
        for l in &self.lines {
            fold(out, l);
        }
        for c in &self.children {
            c.write_into(out);
        }
        fold(out, &format!("END:{}", self.name));
    }
    pub fn get(&self, name: &str) -> Option<Prop<'_>> {
        self.lines.iter().filter_map(|l| prop(l)).find(|p| p.name == name)
    }
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = Prop<'a>> + 'a {
        self.lines
            .iter()
            .filter_map(|l| prop(l))
            .filter(move |p| p.name == name)
    }
    /// Sets a property: the first line of that name is replaced and any
    /// other of the name taken away; with none, it is added.
    pub fn set(&mut self, name: &str, params: &str, value: &str) {
        let line = if params.is_empty() {
            format!("{name}:{value}")
        } else {
            format!("{name};{params}:{value}")
        };
        let mut done = false;
        self.lines.retain_mut(|l| {
            if prop(l).is_some_and(|p| p.name == name) {
                if done {
                    return false;
                }
                *l = line.clone();
                done = true;
            }
            true
        });
        if !done {
            self.lines.push(line);
        }
    }
    pub fn remove(&mut self, name: &str) {
        self.lines.retain(|l| prop(l).is_none_or(|p| p.name != name));
    }
    pub fn events(&self) -> impl Iterator<Item = &Comp> {
        self.children.iter().filter(|c| c.name == "VEVENT")
    }
}

/// iCalendar text unescaped.
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

/// Text escaped for iCalendar.
pub fn escape(s: &str) -> String {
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

/// A zone by its `TZID`: an IANA name, or one with a path before it.
pub fn zone_of(tzid: &str) -> Option<TimeZone> {
    let id = tzid.trim().trim_matches('"');
    TimeZone::named(id).or_else(|| {
        [
            "Africa/",
            "America/",
            "Asia/",
            "Atlantic/",
            "Australia/",
            "Europe/",
            "Indian/",
            "Pacific/",
        ]
        .iter()
        .filter_map(|a| id.find(a))
        .min()
        .and_then(|i| TimeZone::named(&id[i..]))
    })
}

/// A `DTSTART`-like property read: a day, or an instant (UTC, in its
/// `TZID`, or floating in the calendar's zone).
pub fn when_of(p: &Prop<'_>, tz: &TimeZone) -> Option<When> {
    let v = p.value.trim();
    let date = |s: &str| -> Option<i64> {
        let y: i64 = s.get(0..4)?.parse().ok()?;
        let m: u32 = s.get(4..6)?.parse().ok()?;
        let d: u32 = s.get(6..8)?.parse().ok()?;
        ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| days_from_civil(y, m, d))
    };
    let day = date(v)?;
    if v.len() == 8 || p.param("VALUE").is_some_and(|x| x.eq_ignore_ascii_case("DATE")) {
        return Some(When::Day(day));
    }
    let t = v.get(9..15)?;
    let (h, mi, s): (u32, u32, u32) = (
        t.get(0..2)?.parse().ok()?,
        t.get(2..4)?.parse().ok()?,
        t.get(4..6)?.parse().ok()?,
    );
    let secs = h * 3600 + mi * 60 + s;
    if v.ends_with('Z') {
        return Some(When::At(day * DAY + i64::from(secs) * SECOND));
    }
    let zone = p.param("TZID").and_then(zone_of);
    Some(When::At(zone.as_ref().unwrap_or(tz).at_day_time(day, secs)))
}

/// A relative trigger in minutes before the start (`-PT15M`), when it is
/// one HomeSM keeps as a reminder.
fn trigger_minutes(alarm: &Comp) -> Option<u32> {
    let action = alarm.get("ACTION")?.value.trim().to_ascii_uppercase();
    if action != "DISPLAY" && action != "AUDIO" {
        return None;
    }
    let t = alarm.get("TRIGGER")?;
    if t.param("VALUE")
        .is_some_and(|v| v.eq_ignore_ascii_case("DATE-TIME"))
        || t.param("RELATED").is_some_and(|v| v.eq_ignore_ascii_case("END"))
    {
        return None;
    }
    let v = t.value.trim();
    let before = v.starts_with('-');
    let d = homesm_base::time::parse_duration(v.trim_start_matches(['-', '+']))?;
    if !before && d != 0 {
        return None;
    }
    u32::try_from(d / 60_000).ok()
}

/// Whether an address is one of the account's own (`mailto:` compared
/// without case).
fn own(addr: &str, own: &[String]) -> bool {
    let a = addr
        .trim()
        .trim_start_matches("mailto:")
        .trim_start_matches("MAILTO:");
    own.iter()
        .any(|o| o.trim_start_matches("mailto:").eq_ignore_ascii_case(a))
}

/// What HomeSM maps of one `VEVENT`. `own_addresses` are the account's own
/// calendar addresses: an attendee or an organiser who is another makes
/// the event a meeting.
pub fn fields_of(ev: &Comp, tz: &TimeZone, own_addresses: &[String]) -> Fields {
    let text = |n: &str| {
        ev.get(n)
            .map(|p| unescape(p.value))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let starts = ev.get("DTSTART").and_then(|p| when_of(&p, tz));
    let ends = ev.get("DTEND").and_then(|p| when_of(&p, tz)).or_else(|| {
        let d = ev
            .get("DURATION")
            .and_then(|p| homesm_base::time::parse_duration(p.value.trim().trim_start_matches('+')));
        match (starts, d) {
            (Some(When::Day(s)), Some(d)) => Some(When::Day(s + (d / DAY).max(1))),
            (Some(When::At(s)), Some(d)) => Some(When::At(s + d)),
            (Some(When::Day(s)), None) => Some(When::Day(s + 1)),
            (Some(When::At(s)), None) => Some(When::At(s)),
            _ => None,
        }
    });
    // A whole day that ends where it starts (some calendars share one so)
    // is that one day, as HomeSM's own reader takes it.
    let ends = match (starts, ends) {
        (Some(When::Day(s)), Some(When::Day(e))) if e <= s => Some(When::Day(s + 1)),
        (_, e) => e,
    };
    let class = ev.get("CLASS").map(|p| p.value.trim().to_ascii_uppercase());
    let access = ev
        .get("X-CALENDARSERVER-ACCESS")
        .map(|p| p.value.trim().to_ascii_uppercase());
    let private = class.is_some_and(|c| c != "PUBLIC")
        || access.is_some_and(|a| matches!(a.as_str(), "PRIVATE" | "CONFIDENTIAL" | "RESTRICTED"));
    let organizer_other = ev.get("ORGANIZER").is_some_and(|p| !own(p.value, own_addresses));
    let attendee_other = ev.all("ATTENDEE").any(|p| !own(p.value, own_addresses));
    let mut reminders: Vec<u32> = ev
        .children
        .iter()
        .filter(|c| c.name == "VALARM")
        .filter_map(trigger_minutes)
        .collect();
    reminders.sort_unstable();
    reminders.dedup();
    reminders.truncate(MAX_REMINDERS);
    Fields {
        title: text("SUMMARY"),
        starts,
        ends,
        zone: ev.get("DTSTART").and_then(|p| p.param("TZID").map(str::to_owned)),
        place: text("LOCATION"),
        notes: text("DESCRIPTION"),
        repeat: ev.get("RRULE").map(|p| p.value.trim().to_owned()),
        except: ev
            .all("EXDATE")
            .flat_map(|p| {
                let params = p.params.to_owned();
                p.value
                    .split(',')
                    .filter_map(|v| {
                        let one = Prop {
                            name: "EXDATE".into(),
                            params: &params,
                            value: v,
                        };
                        when_of(&one, tz).map(start_key)
                    })
                    .collect::<Vec<_>>()
            })
            .collect(),
        status: ev.get("STATUS").map(|p| p.value.trim().to_ascii_lowercase()),
        busy: !ev
            .get("TRANSP")
            .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("TRANSPARENT")),
        private,
        tags: ev
            .all("CATEGORIES")
            .flat_map(|p| {
                p.value
                    .split(',')
                    .map(|t| unescape(t).trim().to_owned())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
            })
            .take(crate::fields::MAX_TAGS)
            .collect(),
        reminders,
        meeting: organizer_other || attendee_other,
        declined: ev.all("ATTENDEE").any(|p| {
            own(p.value, own_addresses)
                && p.param("PARTSTAT")
                    .is_some_and(|s| s.eq_ignore_ascii_case("DECLINED"))
        }),
        addresses: ev
            .all("ATTENDEE")
            .map(|p| crate::fields::address(p.value))
            .take(crate::fields::MAX_ADDRESSES)
            .collect(),
    }
}

/// The original start's key of an override (its `RECURRENCE-ID`).
pub fn recurrence_key(ev: &Comp, tz: &TimeZone) -> Option<String> {
    ev.get("RECURRENCE-ID")
        .and_then(|p| when_of(&p, tz))
        .map(start_key)
}

/// The object's UID: its first event's.
pub fn uid(cal: &Comp) -> Option<String> {
    cal.events()
        .find_map(|e| e.get("UID"))
        .map(|p| p.value.trim().to_owned())
}

/// The series (or the single event) of an object, and its overrides.
pub fn split(cal: &Comp) -> (Option<&Comp>, Vec<&Comp>) {
    let mut master = None;
    let mut overrides = Vec::new();
    for e in cal.events() {
        if e.get("RECURRENCE-ID").is_some() {
            overrides.push(e);
        } else if master.is_none() {
            master = Some(e);
        }
    }
    (master, overrides)
}

/// The occurrences of an object from `from` to `to`, the series expanded
/// as the core's own calendars are (`homesm_ical`), each override in its
/// series' place, cancelled ones left out.
pub fn occurrences(cal: &Comp, tz: &TimeZone, own_addresses: &[String], from: i64, to: i64) -> Vec<Occ> {
    let (master, overrides) = split(cal);
    let mut out = Vec::new();
    let over: Vec<(String, Fields)> = overrides
        .iter()
        .filter_map(|o| Some((recurrence_key(o, tz)?, fields_of(o, tz, own_addresses))))
        .collect();
    if let Some(m) = master {
        let f = fields_of(m, tz, own_addresses);
        let repeats = f.repeat.is_some() || m.get("RDATE").is_some();
        if !repeats {
            if let (Some(s), Some(e)) = (f.starts, f.ends) {
                let (s, e) = (s.instant(tz), e.instant(tz).max(s.instant(tz)));
                if e > from && s < to && f.status.as_deref() != Some("cancelled") {
                    out.push(Occ {
                        key: None,
                        starts: s,
                        ends: e,
                        all_day: f.starts.is_some_and(When::is_day),
                        fields: f,
                        changed: false,
                    });
                }
            }
        } else {
            // The series alone, as a calendar of its own, for the reader of
            // HomeSM's calendars to expand.
            let mut alone = Comp {
                name: "VCALENDAR".into(),
                lines: vec!["VERSION:2.0".into()],
                children: Vec::new(),
            };
            let mut series = m.clone();
            series.children.clear();
            alone.children.push(series);
            let text = alone.write();
            let read = homesm_ical::ical::read_range(text.as_bytes(), tz, from, to).unwrap_or_default();
            let all_day = f.starts.is_some_and(When::is_day);
            for o in read.occurrences {
                let key = if all_day {
                    date_basic(tz.local_day(o.start))
                } else {
                    utc_basic(o.start)
                };
                if over.iter().any(|(k, _)| *k == key) {
                    continue;
                }
                out.push(Occ {
                    key: Some(key),
                    starts: o.start,
                    ends: o.end,
                    all_day,
                    fields: f.clone(),
                    changed: false,
                });
            }
        }
    }
    for (key, f) in over {
        let (Some(s), Some(e)) = (f.starts, f.ends) else {
            continue;
        };
        let (s, e) = (s.instant(tz), e.instant(tz));
        if f.status.as_deref() == Some("cancelled") || e <= from || s >= to {
            continue;
        }
        out.push(Occ {
            key: Some(key),
            starts: s,
            ends: e,
            all_day: f.starts.is_some_and(When::is_day),
            fields: f,
            changed: true,
        });
    }
    out.sort_by_key(|o| (o.starts, o.ends));
    out
}

fn when_prop(c: &mut Comp, name: &str, w: When, zone: Option<&str>) {
    match w {
        When::Day(d) => c.set(name, "VALUE=DATE", &date_basic(d)),
        When::At(t) => match zone.and_then(|z| TimeZone::named(z).map(|tz| (z, tz))) {
            Some((z, tz)) => {
                let civ = tz.civil(t);
                let local = format!(
                    "{:04}{:02}{:02}T{:02}{:02}{:02}",
                    civ.year, civ.month, civ.day, civ.hour, civ.minute, civ.second
                );
                c.set(name, &format!("TZID={z}"), &local);
            }
            None => c.set(name, "", &utc_basic(t)),
        },
    }
}

/// Applies a change to one `VEVENT` in place: only what the change names,
/// every other line kept as it came.
pub fn apply(ev: &mut Comp, change: &Change, current: &Fields) {
    let set_text = |ev: &mut Comp, name: &str, v: &Option<String>| match v {
        Some(t) => ev.set(name, "", &escape(t)),
        None => ev.remove(name),
    };
    if let Some(t) = &change.title {
        ev.set("SUMMARY", "", &escape(t));
    }
    let zone = change.zone.clone().or_else(|| current.zone.clone());
    if (change.starts.is_some() || change.zone.is_some())
        && let Some(s) = change.starts.or(current.starts)
    {
        when_prop(ev, "DTSTART", s, zone.as_deref());
    }
    if (change.ends.is_some() || change.zone.is_some() || change.starts.is_some())
        && let Some(e) = change.ends.or(current.ends)
    {
        ev.remove("DURATION");
        when_prop(ev, "DTEND", e, zone.as_deref());
    }
    if let Some(p) = &change.place {
        set_text(ev, "LOCATION", p);
    }
    if let Some(n) = &change.notes {
        set_text(ev, "DESCRIPTION", n);
    }
    if let Some(r) = &change.repeat {
        match r {
            Some(r) => ev.set("RRULE", "", r),
            None => ev.remove("RRULE"),
        }
    }
    if let Some(x) = &change.except {
        ev.remove("EXDATE");
        for k in x {
            let date = k.len() == 8;
            if date {
                ev.lines.push(format!("EXDATE;VALUE=DATE:{k}"));
            } else {
                ev.lines.push(format!("EXDATE:{k}"));
            }
        }
    }
    if let Some(s) = &change.status {
        ev.set("STATUS", "", &s.to_ascii_uppercase());
    }
    if let Some(b) = change.busy {
        ev.set("TRANSP", "", if b { "OPAQUE" } else { "TRANSPARENT" });
    }
    if let Some(p) = change.private {
        if p {
            ev.set("CLASS", "", "PRIVATE");
        } else if ev
            .get("CLASS")
            .is_some_and(|c| !c.value.trim().eq_ignore_ascii_case("PUBLIC"))
        {
            ev.remove("CLASS");
        }
    }
    if let Some(t) = &change.tags {
        ev.remove("CATEGORIES");
        if !t.is_empty() {
            let v: Vec<String> = t.iter().map(|x| escape(x)).collect();
            ev.lines.push(format!("CATEGORIES:{}", v.join(",")));
        }
    }
    if let Some(r) = &change.reminders {
        // The alarms HomeSM keeps as reminders are written again; any
        // other alarm (an e-mail one, one at a set time) stays as it is.
        ev.children
            .retain(|c| c.name != "VALARM" || trigger_minutes(c).is_none());
        for m in r {
            ev.children.push(Comp {
                name: "VALARM".into(),
                lines: vec![
                    "ACTION:DISPLAY".into(),
                    "DESCRIPTION:Reminder".into(),
                    format!("TRIGGER:-PT{m}M"),
                ],
                children: Vec::new(),
            });
        }
    }
    let seq = ev
        .get("SEQUENCE")
        .and_then(|p| p.value.trim().parse::<u32>().ok())
        .unwrap_or(0);
    ev.set("SEQUENCE", "", &(seq + 1).to_string());
    let now = utc_basic(now_ms());
    ev.set("DTSTAMP", "", &now);
    ev.set("LAST-MODIFIED", "", &now);
}

/// A new object of one event, from what the write names, with HomeSM's
/// marks: the HomeSM event it copies (`X-HOMESM-EVENT`) and the rule that
/// wrote it (`X-HOMESM-ORIGIN`). HomeSM never trusts them when it reads
/// them back: its own store says which are copies and what wrote them.
pub fn new_object(uid: &str, change: &Change, copy_of: Option<&str>, origin: Option<&str>) -> Comp {
    let mut ev = Comp {
        name: "VEVENT".into(),
        lines: vec![format!("UID:{uid}")],
        children: Vec::new(),
    };
    apply(&mut ev, change, &Fields::default());
    if let Some(c) = copy_of {
        ev.set("X-HOMESM-EVENT", "", &escape(c));
    }
    if let Some(o) = origin {
        ev.set("X-HOMESM-ORIGIN", "", &escape(o));
    }
    Comp {
        name: "VCALENDAR".into(),
        lines: vec!["VERSION:2.0".into(), "PRODID:-//HomeSM//calsync//EN".into()],
        children: vec![ev],
    }
}

/// Ends a series before the occurrence `key` (this and following: the old
/// series stops, a new one starts): an `UNTIL` one second before it.
pub fn end_series(ev: &mut Comp, key: &str) -> Result<(), String> {
    let rule = ev
        .get("RRULE")
        .ok_or("the event does not repeat")?
        .value
        .trim()
        .to_owned();
    let until = match crate::fields::key_when(key).ok_or("a bad key")? {
        // A series of whole days: until the day before.
        When::Day(d) => date_basic(d - 1),
        When::At(t) => utc_basic(t - SECOND),
    };
    let kept: Vec<&str> = rule
        .split(';')
        .filter(|p| {
            let k = p.split('=').next().unwrap_or_default().to_ascii_uppercase();
            k != "UNTIL" && k != "COUNT"
        })
        .collect();
    ev.set("RRULE", "", &format!("{};UNTIL={until}", kept.join(";")));
    Ok(())
}

/// The overrides of a series from the occurrence `key` on, taken out of
/// the object: those "this and following" moves to the series' rest.
pub fn take_overrides_from(cal: &mut Comp, key: &str, tz: &TimeZone) -> Vec<Comp> {
    let Some(at) = crate::fields::key_when(key).map(|w| w.instant(tz)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    cal.children.retain(|e| {
        let from = e.name == "VEVENT"
            && e.get("RECURRENCE-ID").is_some()
            && recurrence_key(e, tz)
                .and_then(|k| crate::fields::key_when(&k))
                .is_some_and(|w| w.instant(tz) >= at);
        if from {
            out.push(e.clone());
        }
        !from
    });
    out
}

/// An override moved to a series' rest: the rest's UID, its original start
/// moved as the rest's start moved (`mv`), and its own times with it when
/// it had not moved on its own. None when `mv` cannot move it.
pub fn moved_override(
    mut o: Comp,
    uid: &str,
    mv: &dyn Fn(When) -> Option<When>,
    tz: &TimeZone,
) -> Option<Comp> {
    let was = recurrence_key(&o, tz).and_then(|k| crate::fields::key_when(&k))?;
    let now = mv(was)?;
    let own = fields_of(&o, tz, &[]);
    o.set("UID", "", uid);
    o.remove("RECURRENCE-ID");
    o.lines.push(match now {
        When::Day(_) => format!("RECURRENCE-ID;VALUE=DATE:{}", start_key(now)),
        When::At(_) => format!("RECURRENCE-ID:{}", start_key(now)),
    });
    if now != was
        && own.starts.is_some_and(|s| s.instant(tz) == was.instant(tz))
        && let Some(end) = own.ends.and_then(mv)
    {
        apply(
            &mut o,
            &Change {
                starts: Some(now),
                ends: Some(end),
                ..Change::default()
            },
            &own,
        );
    }
    Some(o)
}

/// An instant as RFC 3339, for messages.
pub fn shown(ms: i64) -> String {
    format_rfc3339(ms)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const SERIES: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other//x//EN\r\nBEGIN:VEVENT\r\nUID:run@x\r\nDTSTAMP:20261101T010000Z\r\nDTSTART;TZID=Europe/London:20261123T073000\r\nDTEND;TZID=Europe/London:20261123T081500\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE\r\nSUMMARY:School run\r\nORGANIZER:mailto:amy@example.org\r\nX-OTHER-APP;A=1:keep me\r\n  exactly\r\nBEGIN:VALARM\r\nACTION:EMAIL\r\nTRIGGER:-PT1H\r\nEND:VALARM\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:run@x\r\nRECURRENCE-ID;TZID=Europe/London:20261125T073000\r\nDTSTART;TZID=Europe/London:20261125T090000\r\nDTEND;TZID=Europe/London:20261125T094500\r\nSUMMARY:School run (late)\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn tz() -> TimeZone {
        TimeZone::named("Europe/London").unwrap()
    }

    #[test]
    fn a_series_expands_with_its_override_in_place() {
        let c = parse(SERIES).unwrap();
        let from = homesm_dav::server::parse_utc("20261123T010000Z").unwrap();
        let occ = occurrences(
            &c,
            &tz(),
            &["mailto:amy@example.org".into()],
            from,
            from + 8 * DAY,
        );
        let keys: Vec<_> = occ.iter().map(|o| (o.key.clone().unwrap(), o.changed)).collect();
        assert_eq!(
            keys,
            vec![
                ("20261123T073000Z".into(), false),
                ("20261125T073000Z".into(), true),
                ("20261130T073000Z".into(), false)
            ]
        );
        assert_eq!(occ[1].fields.title.as_deref(), Some("School run (late)"));
        assert_eq!(
            occ[0].fields.reminders,
            vec![10],
            "only the display alarm is a reminder"
        );
        assert!(!occ[0].fields.meeting, "the organiser is the account itself");
        let other = occurrences(&c, &tz(), &[], from, from + 7 * DAY);
        assert!(other[0].fields.meeting, "another's organiser makes a meeting");
    }

    #[test]
    fn a_meeting_the_account_declined() {
        let text = "BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:m@x
DTSTART:20261124T130000Z
DTEND:20261124T140000Z
SUMMARY:Team lunch
ORGANIZER:mailto:boss@example.org
ATTENDEE;PARTSTAT=DECLINED:MAILTO:Amy@Example.org
ATTENDEE;PARTSTAT=ACCEPTED:mailto:ben@example.org
END:VEVENT
END:VCALENDAR
";
        let c = parse(text).unwrap();
        let ev = split(&c).0.unwrap();
        let mine = fields_of(ev, &tz(), &["mailto:amy@example.org".into()]);
        assert!(
            mine.meeting && mine.declined,
            "the account's own attendee declined"
        );
        assert_eq!(mine.addresses, vec!["amy@example.org", "ben@example.org"]);
        let bens = fields_of(ev, &tz(), &["mailto:ben@example.org".into()]);
        assert!(bens.meeting && !bens.declined, "another account accepted");
    }

    #[test]
    fn a_write_keeps_every_line_it_does_not_map() {
        let mut c = parse(SERIES).unwrap();
        let current = fields_of(split(&c).0.unwrap(), &tz(), &[]);
        let change = Change {
            title: Some("School run, Ben".into()),
            private: Some(true),
            reminders: Some(vec![5]),
            ..Change::default()
        };
        let ev = c
            .children
            .iter_mut()
            .find(|e| e.get("RECURRENCE-ID").is_none())
            .unwrap();
        apply(ev, &change, &current);
        let out = c.write();
        assert!(out.contains("SUMMARY:School run\\, Ben\r\n"), "{out}");
        assert!(out.contains("X-OTHER-APP;A=1:keep me exactly\r\n"), "{out}");
        assert!(out.contains("ORGANIZER:mailto:amy@example.org\r\n"));
        assert!(
            out.contains("ACTION:EMAIL"),
            "an alarm HomeSM does not keep stays"
        );
        assert!(out.contains("TRIGGER:-PT5M") && !out.contains("TRIGGER:-PT10M"));
        assert!(out.contains("CLASS:PRIVATE") && out.contains("SEQUENCE:1"));
        assert!(out.contains("RECURRENCE-ID;TZID=Europe/London:20261125T073000"));
        let again = parse(&out).unwrap();
        assert_eq!(
            fields_of(split(&again).0.unwrap(), &tz(), &[]).title.as_deref(),
            Some("School run, Ben")
        );
    }

    #[test]
    fn a_new_event_and_a_series_ended() {
        let change = Change {
            title: Some("Swim".into()),
            starts: Some(When::At(1_795_505_400_000)),
            ends: Some(When::At(1_795_509_000_000)),
            zone: Some("Europe/London".into()),
            repeat: Some(Some("FREQ=WEEKLY".into())),
            ..Change::default()
        };
        let mut c = new_object("n1@homesm", &change, Some("k2@homesm"), None);
        let text = c.write();
        assert!(text.contains("DTSTART;TZID=Europe/London:"), "{text}");
        assert!(text.contains("X-HOMESM-EVENT:k2@homesm"));
        let ev = c.children.first_mut().unwrap();
        end_series(ev, "20261201T073000Z").unwrap();
        assert_eq!(
            ev.get("RRULE").unwrap().value,
            "FREQ=WEEKLY;UNTIL=20261201T072959Z"
        );
    }
}
