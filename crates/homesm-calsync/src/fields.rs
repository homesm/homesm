//! An event as HomeSM maps it from any provider ([`Fields`]), what a write
//! changes of it ([`Change`], from the capability's arguments), the
//! three-way merge of a change against the account's own ([`merge`]), and
//! the occurrence the core's index takes ([`Occ`]).

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_base::time::{DAY, MINUTE, civil_from_days, parse_duration, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Serialize};

/// Characters of a title, a place and notes written, as HomeSM's own
/// calendars keep them.
pub const MAX_TITLE: usize = 100;
pub const MAX_PLACE: usize = 200;
pub const MAX_NOTES: usize = 500;
/// Tags and reminders of an event.
pub const MAX_TAGS: usize = 10;
pub const MAX_REMINDERS: usize = 3;
/// Dates an event leaves out, written.
pub const MAX_EXCEPT: usize = 100;
/// The longest event written: 30 days.
pub const MAX_LENGTH: i64 = 30 * DAY;

/// A time: an instant, or a day (days since 1970) for an event of whole
/// days.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    At(i64),
    Day(i64),
}

impl When {
    pub fn instant(self, tz: &TimeZone) -> i64 {
        match self {
            When::At(t) => t,
            When::Day(d) => tz.at_day_time(d, 0),
        }
    }
    pub fn is_day(self) -> bool {
        matches!(self, When::Day(_))
    }
}

/// `YYYYMMDD` of a day.
pub fn date_basic(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}{m:02}{d:02}")
}

/// UTC in iCalendar's form: `20261124T073000Z`.
pub fn utc_basic(ms: i64) -> String {
    homesm_dav::client::utc(ms)
}

/// An instant of a series moved as its start moved from `from` to `to`: by
/// as many days and as much local time of day in the series' zone, so that
/// 17:00 moved to 17:30 is 17:30 on a summer-time day too. None when the
/// series turned from times into whole days or back.
pub fn moved_with(tz: &TimeZone, from: When, to: When, x: When) -> Option<When> {
    match (from, to, x) {
        (When::Day(a), When::Day(b), When::Day(d)) => Some(When::Day(d + (b - a))),
        (When::At(a), When::At(b), When::At(t)) => {
            let local = |ms: i64| {
                let l = ms + tz.offset_at(ms) * 1000;
                (l.div_euclid(DAY), l.rem_euclid(DAY) / 1000)
            };
            let ((da, sa), (db, sb), (dt, st)) = (local(a), local(b), local(t));
            let secs = st + (sb - sa);
            let day = dt + (db - da) + secs.div_euclid(86_400);
            Some(When::At(tz.at_day_time(day, secs.rem_euclid(86_400) as u32)))
        }
        _ => None,
    }
}

/// The key of an occurrence's original start, as occurrence ids carry it.
pub fn start_key(w: When) -> String {
    match w {
        When::At(t) => utc_basic(t),
        When::Day(d) => date_basic(d),
    }
}

/// What HomeSM maps of an event: the same for Google, Graph, CalDAV and
/// links. Everything else the provider keeps is never read into it and
/// never written over.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts: Option<When>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends: Option<When>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub busy: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reminders: Vec<u32>,
    /// Attendees other than the account itself, or another's organiser.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub meeting: bool,
    /// A meeting the account's own attendee declined.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub declined: bool,
    /// The attendees' addresses, small letters, at most [`MAX_ADDRESSES`]:
    /// held only to find the module's own accounts among them, never kept
    /// or sent.
    #[serde(skip)]
    pub addresses: Vec<String>,
}

/// Attendees' addresses read of one event.
pub const MAX_ADDRESSES: usize = 50;

/// An attendee's address as compared: without `mailto:`, in small letters.
pub fn address(a: &str) -> String {
    let a = a.trim();
    let a = a
        .strip_prefix("mailto:")
        .or_else(|| a.strip_prefix("MAILTO:"))
        .unwrap_or(a);
    a.to_ascii_lowercase()
}

fn yes() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}

/// The fields a merge compares one by one, by name.
pub const MERGED: &[&str] = &[
    "title",
    "starts",
    "ends",
    "zone",
    "place",
    "notes",
    "repeat",
    "except",
    "status",
    "busy",
    "private",
    "tags",
    "reminders",
];

impl Fields {
    /// One field, as JSON, for comparing and keeping.
    pub fn get(&self, name: &str) -> serde_json::Value {
        let v = serde_json::to_value(self).unwrap_or_default();
        match name {
            "busy" => serde_json::Value::Bool(self.busy),
            "private" => serde_json::Value::Bool(self.private),
            _ => v.get(name).cloned().unwrap_or(serde_json::Value::Null),
        }
    }
}

/// One change a write makes: every field it names, the rest left as the
/// account has it. `Some(None)` takes a field away.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts: Option<When>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends: Option<When>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub except: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reminders: Option<Vec<u32>>,
    /// One occurrence moved that moves its whole series by as much: that
    /// occurrence's start and end before it moved. `starts` and `ends` are
    /// then its new times, and the series' own are worked out from what
    /// the account holds when the write goes out ([`Change::resolved`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<(i64, i64)>,
}

impl Change {
    /// The change with a move of one occurrence turned into the series'
    /// own times (`series`, as the account holds it now): moved by as much
    /// as that occurrence, whole days by whole days.
    pub fn resolved(&self, series: &Fields, tz: &TimeZone) -> Change {
        let Some((s0, e0)) = self.moved else {
            return self.clone();
        };
        let shift = |new: Option<When>, was: i64, base: Option<When>| -> Option<When> {
            let delta = new?.instant(tz) - was;
            Some(match base? {
                When::At(t) => When::At(t + delta),
                When::Day(d) => When::Day(d + (delta + DAY / 2).div_euclid(DAY)),
            })
        };
        Change {
            starts: shift(self.starts, s0, series.starts),
            ends: shift(self.ends, e0, series.ends),
            moved: None,
            ..self.clone()
        }
    }

    /// The names of the fields it changes.
    pub fn names(&self) -> Vec<&'static str> {
        let mut n = Vec::new();
        let mut push = |b: bool, s: &'static str| {
            if b {
                n.push(s)
            }
        };
        push(self.title.is_some(), "title");
        push(self.starts.is_some(), "starts");
        push(self.ends.is_some(), "ends");
        push(self.zone.is_some(), "zone");
        push(self.place.is_some(), "place");
        push(self.notes.is_some(), "notes");
        push(self.repeat.is_some(), "repeat");
        push(self.except.is_some(), "except");
        push(self.status.is_some(), "status");
        push(self.busy.is_some(), "busy");
        push(self.private.is_some(), "private");
        push(self.tags.is_some(), "tags");
        push(self.reminders.is_some(), "reminders");
        n
    }
    pub fn is_empty(&self) -> bool {
        self.names().is_empty()
    }
    /// The fields after this change.
    pub fn apply(&self, f: &Fields) -> Fields {
        let mut out = f.clone();
        if let Some(v) = &self.title {
            out.title = Some(v.clone());
        }
        if let Some(v) = self.starts {
            out.starts = Some(v);
        }
        if let Some(v) = self.ends {
            out.ends = Some(v);
        }
        if let Some(v) = &self.zone {
            out.zone = Some(v.clone());
        }
        if let Some(v) = &self.place {
            out.place = v.clone();
        }
        if let Some(v) = &self.notes {
            out.notes = v.clone();
        }
        if let Some(v) = &self.repeat {
            out.repeat = v.clone();
        }
        if let Some(v) = &self.except {
            out.except = v.clone();
        }
        if let Some(v) = &self.status {
            out.status = Some(v.clone());
        }
        if let Some(v) = self.busy {
            out.busy = v;
        }
        if let Some(v) = self.private {
            out.private = v;
        }
        if let Some(v) = &self.tags {
            out.tags = v.clone();
        }
        if let Some(v) = &self.reminders {
            out.reminders = v.clone();
        }
        out
    }
    /// Takes away the field `name`.
    pub fn drop_field(&mut self, name: &str) {
        match name {
            "title" => self.title = None,
            "starts" => self.starts = None,
            "ends" => self.ends = None,
            "zone" => self.zone = None,
            "place" => self.place = None,
            "notes" => self.notes = None,
            "repeat" => self.repeat = None,
            "except" => self.except = None,
            "status" => self.status = None,
            "busy" => self.busy = None,
            "private" => self.private = None,
            "tags" => self.tags = None,
            "reminders" => self.reminders = None,
            _ => {}
        }
    }
    /// Every field set to what `f` holds: a whole event as a change.
    pub fn whole(f: &Fields) -> Change {
        Change {
            title: f.title.clone(),
            starts: f.starts,
            ends: f.ends,
            zone: f.zone.clone(),
            place: Some(f.place.clone()),
            notes: Some(f.notes.clone()),
            repeat: Some(f.repeat.clone()),
            except: Some(f.except.clone()),
            status: f.status.clone(),
            busy: Some(f.busy),
            private: Some(f.private),
            tags: Some(f.tags.clone()),
            reminders: Some(f.reminders.clone()),
            moved: None,
        }
    }
}

/// The three-way merge of HomeSM's change against what the account holds
/// now (`theirs`), both from the last synced copy (`base`): a field only
/// HomeSM changed is written; one only the account changed stays; one both
/// changed to different values is the account's, and HomeSM's value is
/// given back as the other version. Returns the change still to write and
/// the clashed fields with HomeSM's values.
pub fn merge(base: &Fields, theirs: &Fields, mine: &Change) -> (Change, BTreeMap<String, serde_json::Value>) {
    let ours = mine.apply(base);
    let mut left = mine.clone();
    let mut other = BTreeMap::new();
    for name in mine.names() {
        let (b, t, o) = (base.get(name), theirs.get(name), ours.get(name));
        if t == o {
            // Already as HomeSM wants it: nothing to write.
            left.drop_field(name);
        } else if t != b {
            // Both changed it: the account's version wins.
            left.drop_field(name);
            other.insert(name.to_owned(), o);
        }
    }
    (left, other)
}

/// Why the arguments of a write were refused: the text for error 1003.
pub type Bad = String;

fn text_arg(args: &BTreeMap<String, Data>, name: &str) -> Option<String> {
    match args.get(name)? {
        Data::Text(s) => Some(s.clone()),
        Data::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn one_line(s: &str, max: usize) -> String {
    let t: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    t.chars().take(max).collect()
}

/// An instant argument: milliseconds, or RFC 3339 text.
pub fn instant_arg(args: &BTreeMap<String, Data>, name: &str) -> Result<Option<i64>, Bad> {
    match args.get(name) {
        None | Some(Data::Null) => Ok(None),
        Some(Data::Number(n)) if n.is_finite() => Ok(Some(*n as i64)),
        Some(Data::Text(s)) => parse_rfc3339(s)
            .map(Some)
            .ok_or_else(|| format!("{name} is not a time")),
        Some(_) => Err(format!("{name} is not a time")),
    }
}

fn duration_arg(args: &BTreeMap<String, Data>) -> Result<Option<i64>, Bad> {
    match args.get("duration") {
        None | Some(Data::Null) => Ok(None),
        Some(Data::Number(n)) if *n > 0.0 => Ok(Some(*n as i64)),
        Some(Data::Text(s)) => parse_duration(s)
            .filter(|d| *d > 0 && *d <= MAX_LENGTH)
            .map(Some)
            .ok_or_else(|| "duration is not a length of at most 30 days".to_owned()),
        Some(_) => Err("duration is not a length".into()),
    }
}

fn list(s: &str, max: usize) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().take(32).collect())
        .take(max)
        .collect()
}

/// The change an `add_event` or a `change_event` asks, in the calendar's
/// zone `tz` (whole days counted there). `existing` is the event's current
/// fields for a change, so that a new start keeps the length.
pub fn change_of(
    args: &BTreeMap<String, Data>,
    tz: &TimeZone,
    existing: Option<&Fields>,
) -> Result<Change, Bad> {
    let mut c = Change::default();
    if let Some(t) = text_arg(args, "title") {
        let t = one_line(&t, MAX_TITLE);
        if t.is_empty() {
            return Err("title is empty".into());
        }
        c.title = Some(t);
    }
    let all_day = args
        .get("all_day")
        .and_then(Data::as_bool)
        .unwrap_or_else(|| existing.and_then(|e| e.starts).is_some_and(When::is_day));
    let starts = instant_arg(args, "starts")?;
    let ends = instant_arg(args, "ends")?;
    let length = duration_arg(args)?;
    if let Some(s) = starts {
        let old_len = existing
            .and_then(|e| Some(e.ends?.instant(tz) - e.starts?.instant(tz)))
            .filter(|l| *l > 0);
        let e = match (ends, length) {
            (Some(e), _) => e,
            (None, Some(l)) => s + l,
            (None, None) => s + old_len.unwrap_or(if all_day { DAY } else { 60 * MINUTE }),
        };
        if e <= s || e - s > MAX_LENGTH {
            return Err("ends must be after starts, within 30 days".into());
        }
        if all_day {
            let d0 = tz.local_day(s);
            let old_days = existing
                .and_then(|x| match (x.starts?, x.ends?) {
                    (When::Day(a), When::Day(b)) => Some(b - a),
                    _ => None,
                })
                .filter(|d| *d > 0);
            let d1 = match (ends, length) {
                (Some(e), _) => tz.local_day(e - 1).max(d0) + 1,
                (None, Some(l)) => d0 + (l + DAY - 1) / DAY,
                (None, None) => d0 + old_days.unwrap_or(1),
            };
            c.starts = Some(When::Day(d0));
            c.ends = Some(When::Day(d1));
        } else {
            c.starts = Some(When::At(s));
            c.ends = Some(When::At(e));
        }
    } else if let Some(e) = ends {
        let s = existing.and_then(|x| x.starts).map(|w| w.instant(tz));
        if s.is_none_or(|s| e <= s) {
            return Err("ends must be after starts".into());
        }
        c.ends = Some(if all_day {
            When::Day(tz.local_day(e - 1) + 1)
        } else {
            When::At(e)
        });
    }
    if let Some(z) = text_arg(args, "zone") {
        if TimeZone::named(&z).is_none() {
            return Err(format!("zone {z} is not a time zone"));
        }
        c.zone = Some(z);
    }
    if let Some(p) = text_arg(args, "place") {
        let p = one_line(&p, MAX_PLACE);
        c.place = Some((!p.is_empty()).then_some(p));
    }
    if let Some(n) = text_arg(args, "notes") {
        let n: String = n.chars().take(MAX_NOTES).collect();
        c.notes = Some((!n.trim().is_empty()).then_some(n));
    }
    if let Some(r) = text_arg(args, "repeat") {
        let r = r.trim().trim_start_matches("RRULE:").to_owned();
        if r.is_empty() {
            c.repeat = Some(None);
        } else if homesm_ical::ical::rule_ok(&r) {
            c.repeat = Some(Some(r));
        } else {
            return Err("repeat is not a rule HomeSM can say".into());
        }
    }
    if let Some(x) = text_arg(args, "except") {
        let mut out = Vec::new();
        for item in x
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(MAX_EXCEPT)
        {
            let w = parse_rfc3339(item)
                .map(When::At)
                .or_else(|| day_of(item).map(When::Day))
                .ok_or_else(|| format!("except holds {item}, which is not a start"))?;
            out.push(start_key(w));
        }
        c.except = Some(out);
    }
    if let Some(s) = text_arg(args, "status") {
        if !["confirmed", "tentative", "cancelled"].contains(&s.as_str()) {
            return Err("status is confirmed, tentative or cancelled".into());
        }
        c.status = Some(s);
    }
    c.busy = args.get("busy").and_then(Data::as_bool);
    c.private = args.get("private").and_then(Data::as_bool);
    if let Some(t) = text_arg(args, "tags") {
        c.tags = Some(list(&t, MAX_TAGS));
    }
    if let Some(r) = text_arg(args, "reminders") {
        let mut out = Vec::new();
        for m in r.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let v: u32 = m
                .parse()
                .map_err(|_| format!("reminders holds {m}, which is not minutes"))?;
            if v > 40_320 {
                return Err("a reminder is at most 4 weeks before".into());
            }
            out.push(v);
        }
        out.truncate(MAX_REMINDERS);
        c.reminders = Some(out);
    }
    Ok(c)
}

/// The original start an occurrence key names (`20261124T073000Z`, or a
/// day `20261124`): none for anything else, a key with a character that is
/// not ASCII included.
pub fn key_when(key: &str) -> Option<When> {
    if !key.is_ascii() {
        return None;
    }
    if key.len() == 8 {
        day_of(&format!(
            "{}-{}-{}",
            key.get(0..4)?,
            key.get(4..6)?,
            key.get(6..8)?
        ))
        .map(When::Day)
    } else {
        homesm_dav::server::parse_utc(key).map(When::At)
    }
}

/// Whether `key` is an occurrence key as the module makes them, in its one
/// form: the original start in iCalendar's UTC form, or a date.
pub fn key_ok(key: &str) -> bool {
    key_when(key).is_some_and(|w| start_key(w) == key)
}

/// The occurrence key of an occurrence id (`<event>~<key>`), checked: none
/// for an id with no key, `Err` for one whose key is not in the module's
/// form.
pub fn occurrence_key<'a>(event: &str, occurrence: &'a str) -> Result<Option<&'a str>, Bad> {
    if occurrence == event {
        return Ok(None);
    }
    match occurrence.split_once('~') {
        Some((e, k)) if e == event && key_ok(k) => Ok(Some(k)),
        _ => Err("occurrence is not an occurrence of this event".into()),
    }
}

/// The rest of a series split at the occurrence `key` (this and
/// following): the series as the account has it from that occurrence on,
/// with the change on it; none when the change is only to end the series.
pub fn rest_of(theirs: &Fields, change: &Change, key: &str, tz: &TimeZone) -> Option<Change> {
    if change.is_empty() {
        return None;
    }
    let start = key_when(key)?;
    let len = theirs.ends?.instant(tz) - theirs.starts?.instant(tz);
    let mut from = theirs.clone();
    from.starts = Some(start);
    from.ends = Some(match start {
        When::Day(d) => When::Day(d + (len / DAY).max(1)),
        When::At(t) => When::At(t + len),
    });
    // The dates the series leaves out from the split on stay left out in
    // the rest, moved as its start moves.
    let at = start.instant(tz);
    from.except
        .retain(|x| key_when(x).is_some_and(|w| w.instant(tz) >= at));
    // A series that a count ends keeps its end: the rest repeats as many
    // times as the old one had left from the split on.
    let left = theirs
        .repeat
        .as_deref()
        .and_then(count_of)
        .map(|n| n.saturating_sub(count_before(theirs, tz, at)).max(1));
    from.repeat = theirs.repeat.as_ref().map(|r| {
        r.split(';')
            .map(|p| match left {
                Some(n) if p.to_ascii_uppercase().starts_with("COUNT=") => format!("COUNT={n}"),
                _ => p.to_owned(),
            })
            .collect::<Vec<_>>()
            .join(";")
    });
    let mut out = change.apply(&from);
    if let Some(new) = out.starts
        && new != start
        && change.except.is_none()
    {
        let ez = theirs
            .zone
            .as_deref()
            .and_then(TimeZone::named)
            .unwrap_or_else(|| tz.clone());
        out.except = out
            .except
            .iter()
            .filter_map(|k| key_when(k))
            .filter_map(|w| moved_with(&ez, start, new, w))
            .map(start_key)
            .collect();
    }
    Some(Change::whole(&out))
}

/// A rule's `COUNT`.
fn count_of(rule: &str) -> Option<usize> {
    rule.split(';').find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case("COUNT")
            .then(|| v.trim().parse().ok())
            .flatten()
    })
}

/// How many occurrences a series has before `at` as its rule counts them
/// (dates left out count, as `COUNT` counts them).
fn count_before(theirs: &Fields, tz: &TimeZone, at: i64) -> usize {
    let (Some(s), Some(e), Some(rule)) = (theirs.starts, theirs.ends, theirs.repeat.as_deref()) else {
        return 0;
    };
    let zone = theirs.zone.as_deref().filter(|z| TimeZone::named(z).is_some());
    let stamp = |name: &str, w: When| match (w, zone) {
        (When::Day(d), _) => format!("{name};VALUE=DATE:{}", date_basic(d)),
        (When::At(t), Some(z)) => {
            let c = TimeZone::named(z).unwrap_or_else(|| tz.clone()).civil(t);
            format!(
                "{name};TZID={z}:{:04}{:02}{:02}T{:02}{:02}{:02}",
                c.year, c.month, c.day, c.hour, c.minute, c.second
            )
        }
        (When::At(t), None) => format!("{name}:{}", utc_basic(t)),
    };
    let text = [
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        "BEGIN:VEVENT".to_owned(),
        "UID:count".to_owned(),
        stamp("DTSTART", s),
        stamp("DTEND", e),
        "SUMMARY:x".to_owned(),
        format!("RRULE:{rule}"),
        "END:VEVENT".to_owned(),
        "END:VCALENDAR".to_owned(),
    ]
    .join("\r\n");
    homesm_ical::ical::read_range(text.as_bytes(), tz, s.instant(tz) - 1, at)
        .map(|r| r.occurrences.len() + r.left_out)
        .unwrap_or(0)
}

/// A date `2026-11-24` in days since 1970.
pub fn day_of(s: &str) -> Option<i64> {
    let b = s.trim();
    let (y, rest) = b.split_once('-')?;
    let (m, d) = rest.split_once('-')?;
    let (y, m, d): (i64, u32, u32) = (y.parse().ok()?, m.parse().ok()?, d.get(0..2)?.parse().ok()?);
    if !(0..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(homesm_base::time::days_from_civil(y, m, d))
}

/// One occurrence of an event, as the index takes it: from it the
/// protocol's `CalendarOccurrence` is made.
#[derive(Debug, Clone, PartialEq)]
pub struct Occ {
    /// The original start's key (`20261124T073000Z`, `20261124`); none for
    /// a single event.
    pub key: Option<String>,
    pub starts: i64,
    pub ends: i64,
    pub all_day: bool,
    pub fields: Fields,
    /// Changed on its own (an override).
    pub changed: bool,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn f(title: &str, place: Option<&str>) -> Fields {
        Fields {
            title: Some(title.into()),
            place: place.map(str::to_owned),
            busy: true,
            starts: Some(When::At(0)),
            ends: Some(When::At(3_600_000)),
            ..Fields::default()
        }
    }

    #[test]
    fn a_merge_keeps_both_sides_and_gives_back_a_clash() {
        let base = f("Dentist", Some("Town"));
        // The account moved the place; HomeSM changed the title and the place.
        let theirs = f("Dentist", Some("Clinic"));
        let mine = Change {
            title: Some("Dentist, Amy".into()),
            place: Some(Some("Old town".into())),
            ..Change::default()
        };
        let (left, other) = merge(&base, &theirs, &mine);
        assert_eq!(left.title.as_deref(), Some("Dentist, Amy"));
        assert!(left.place.is_none(), "the account's place wins");
        assert_eq!(other.get("place"), Some(&serde_json::json!("Old town")));
        // A change the account already has writes nothing.
        let (left, other) = merge(
            &base,
            &f("Dentist, Amy", Some("Town")),
            &Change {
                title: Some("Dentist, Amy".into()),
                ..Change::default()
            },
        );
        assert!(left.is_empty() && other.is_empty());
    }

    #[test]
    fn arguments_become_a_change() {
        let tz = TimeZone::named("Europe/London").unwrap();
        let mut a = BTreeMap::new();
        a.insert("title".into(), Data::Text("  Swim   gala ".into()));
        a.insert("starts".into(), Data::Number(1_795_505_400_000.0));
        a.insert("duration".into(), Data::Text("PT45M".into()));
        a.insert("tags".into(), Data::Text("kids, sport,,".into()));
        a.insert("reminders".into(), Data::Text("10,60".into()));
        let c = change_of(&a, &tz, None).unwrap();
        assert_eq!(c.title.as_deref(), Some("Swim gala"));
        assert_eq!(c.ends, Some(When::At(1_795_505_400_000 + 45 * MINUTE)));
        assert_eq!(
            c.tags.as_deref(),
            Some(&["kids".to_owned(), "sport".to_owned()][..])
        );
        assert_eq!(c.reminders, Some(vec![10, 60]));
        a.insert("all_day".into(), Data::Bool(true));
        a.remove("duration");
        let c = change_of(&a, &tz, None).unwrap();
        assert!(matches!((c.starts, c.ends), (Some(When::Day(d0)), Some(When::Day(d1))) if d1 == d0 + 1));
        a.insert("repeat".into(), Data::Text("FREQ=SOMETIMES".into()));
        assert!(change_of(&a, &tz, None).is_err());
    }
}
