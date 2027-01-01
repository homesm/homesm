//! Events of calendars kept in HomeSM made, changed and removed: one path
//! for the API, the capability's commands (rules, routines, assistants)
//! and imports. A change names the fields it sets ([`Change`]); it reaches
//! the whole event, one occurrence (kept with its series as a changed
//! occurrence) or one occurrence and those after it (the series ends
//! before it and a new one starts there). Every write moves the calendar's
//! change counter on, and a removal leaves a tombstone, in the same
//! transaction ([`super::store`]).

use std::sync::Arc;

use homesm_base::Cause;
use homesm_base::time::{DAY, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_ical::ical;
use homesm_ical::kept::{self, Event, Override, When};
use serde::Deserialize;
use serde_json::Value as Json;

use super::store::{self, Row};
use super::{MAX_EVENTS, MAX_NOTES, MAX_PEOPLE, MAX_TITLE};
use crate::api::ApiError;
use crate::calendar::{MAX_ICON, MAX_LISTS, Marks};
use crate::core::{Core, lock};
use crate::model::Model;

/// Characters of a repeat rule.
pub const MAX_RULE: usize = 256;
/// Occurrences one repeating event leaves out.
pub const MAX_EXCEPT: usize = 100;
/// Copies of one event in synced calendars (`also_in`).
pub const MAX_COPIES: usize = 5;
/// The colours an event or a calendar may have (the API's `Colour`).
pub const COLOURS: [&str; 12] = [
    "green", "teal", "blue", "indigo", "violet", "pink", "red", "orange", "amber", "olive", "brown", "slate",
];

/// What a change sets; a field left out stays, `Some(None)` takes it away.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub title: Option<String>,
    pub starts: Option<String>,
    pub ends: Option<String>,
    #[serde(skip)]
    pub duration: Option<i64>,
    pub all_day: Option<bool>,
    #[serde(default, deserialize_with = "some_or_null")]
    pub repeat: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_or_null")]
    pub repeat_skip: Option<Option<String>>,
    pub except: Option<Vec<String>>,
    #[serde(default, deserialize_with = "some_or_null")]
    pub notes: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_or_null")]
    pub zone: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_or_null")]
    pub place: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_or_null")]
    pub place_zone: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_or_null")]
    pub place_point: Option<Option<PointIn>>,
    #[serde(default, deserialize_with = "some_or_null")]
    pub end_zone: Option<Option<String>>,
    pub people: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    #[serde(default, deserialize_with = "some_or_null")]
    pub colour: Option<Option<String>>,
    pub status: Option<String>,
    pub busy: Option<bool>,
    pub private: Option<bool>,
    pub reminders: Option<Vec<u32>>,
    pub also_in: Option<Vec<String>>,
    /// HomeSM's own (`icon`, `star`, `lists`): never sent to an account.
    #[serde(default, deserialize_with = "some_or_null")]
    pub icon: Option<Option<String>>,
    pub star: Option<bool>,
    pub lists: Option<Vec<String>>,
}

/// A place's point as the API gives it (`PlacePoint`).
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointIn {
    pub latitude: f64,
    pub longitude: f64,
}

impl PointIn {
    fn point(&self) -> Result<kept::Point, ApiError> {
        kept::Point::of(self.latitude, self.longitude)
            .ok_or_else(|| ApiError::invalid("/place_point", "a latitude and a longitude on the globe"))
    }
}

fn some_or_null<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

impl Change {
    /// A change from a capability command's arguments (lists as text).
    pub fn of_args(args: &std::collections::BTreeMap<String, homesm_base::Data>) -> Result<Change, ApiError> {
        use homesm_base::Data;
        let text = |k: &str| args.get(k).and_then(Data::as_str).map(str::to_owned);
        let opt = |k: &str| text(k).map(|s| (!s.trim().is_empty()).then(|| s.trim().to_owned()));
        let list = |k: &str| {
            text(k).map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|x| !x.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
        };
        let flag = |k: &str| match args.get(k) {
            Some(Data::Bool(b)) => Some(*b),
            _ => None,
        };
        let reminders = match list("reminders") {
            Some(l) => Some(
                l.iter()
                    .map(|m| m.parse::<u32>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| ApiError::invalid("/args/reminders", "minutes, separated by commas"))?,
            ),
            None => None,
        };
        let duration = match text("duration") {
            Some(d) => Some(
                homesm_base::time::parse_duration(&d)
                    .ok_or_else(|| ApiError::invalid("/args/duration", "a duration such as PT1H"))?,
            ),
            None => None,
        };
        Ok(Change {
            title: text("title"),
            starts: text("starts"),
            ends: text("ends"),
            duration,
            all_day: flag("all_day"),
            repeat: opt("repeat"),
            repeat_skip: None,
            except: list("except"),
            notes: opt("notes"),
            zone: opt("zone"),
            place: opt("place"),
            place_zone: opt("place_zone"),
            place_point: None,
            end_zone: None,
            people: list("people"),
            tags: list("tags"),
            colour: None,
            status: text("status"),
            busy: flag("busy"),
            private: flag("private"),
            reminders,
            also_in: None,
            icon: None,
            star: None,
            lists: None,
        })
    }

    /// Only what a changed occurrence keeps of its own.
    fn only_occurrence_fields(&self) -> Result<(), ApiError> {
        let bad = [
            ("/repeat", self.repeat.is_some()),
            ("/repeat_skip", self.repeat_skip.is_some()),
            ("/except", self.except.is_some()),
            ("/zone", self.zone.is_some()),
            ("/place_zone", self.place_zone.is_some()),
            ("/place_point", self.place_point.is_some()),
            ("/end_zone", self.end_zone.is_some()),
            ("/people", self.people.is_some()),
            ("/tags", self.tags.is_some()),
            ("/colour", self.colour.is_some()),
            ("/busy", self.busy.is_some()),
            ("/private", self.private.is_some()),
            ("/reminders", self.reminders.is_some()),
            ("/also_in", self.also_in.is_some()),
            ("/all_day", self.all_day.is_some()),
            ("/icon", self.icon.is_some()),
            ("/star", self.star.is_some()),
            ("/lists", self.lists.is_some()),
        ];
        match bad.iter().find(|(_, b)| *b) {
            Some((f, _)) => Err(ApiError::invalid(
                *f,
                "one occurrence changes only its starts, ends, title, place, status and notes",
            )),
            None => Ok(()),
        }
    }
}

/// What part of a repeating event a change or a removal reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    This,
    Following,
    All,
}

impl Scope {
    pub fn parse(s: Option<&str>) -> Result<Scope, ApiError> {
        Ok(match s {
            None | Some("all") => Scope::All,
            Some("this") => Scope::This,
            Some("following") => Scope::Following,
            Some(_) => return Err(ApiError::invalid("scope", "this, following or all")),
        })
    }
}

fn one_line(field: &str, s: &str, max: usize) -> Result<String, ApiError> {
    let t: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = t.chars().count();
    if n == 0 || n > max {
        return Err(ApiError::invalid(
            field,
            format!("a text of 1 to {max} characters"),
        ));
    }
    Ok(t)
}

fn day_of(field: &str, s: &str) -> Result<i64, ApiError> {
    crate::hours::day_of(s.get(0..10).unwrap_or(s))
        .ok_or_else(|| ApiError::invalid(field, "a date such as 2026-11-12"))
}

fn instant_of(field: &str, s: &str) -> Result<i64, ApiError> {
    parse_rfc3339(s).ok_or_else(|| ApiError::invalid(field, "an instant such as 2026-11-12T17:00:00Z"))
}

/// An event's icon as given: an emoji or a sign of at most 16 characters,
/// without spaces.
pub fn icon_of(s: &str) -> Result<String, ApiError> {
    let t = s.trim();
    let n = t.chars().count();
    if n == 0 || n > MAX_ICON || t.chars().any(char::is_whitespace) {
        return Err(ApiError::invalid(
            "/icon",
            "an emoji or a sign of at most 16 characters",
        ));
    }
    Ok(t.to_owned())
}

/// Whether a device is a list of a home.
pub fn is_list(m: &Model, home: &str, id: &str) -> bool {
    m.devices
        .get(id)
        .is_some_and(|d| d.module == crate::lists::MODULE && d.home == home)
}

/// The lists a change by someone who sees `seen` gives an event that links
/// `old`: the lists they asked for, each one they may see, and the links to
/// lists they may not see, which stay while those lists are there. At most
/// [`MAX_LISTS`] in all, those included: a fourth is refused naming none.
pub fn merged_lists(
    m: &Model,
    home: &str,
    asked: &[String],
    old: &[String],
    seen: &[String],
) -> Result<Vec<String>, ApiError> {
    let mut out: Vec<String> = old
        .iter()
        .filter(|l| !seen.contains(l) && is_list(m, home, l))
        .cloned()
        .collect();
    for (i, l) in asked.iter().enumerate() {
        if !seen.contains(l) || !is_list(m, home, l) {
            return Err(ApiError::invalid(
                format!("/lists/{i}"),
                "a list of this home that you may see",
            ));
        }
        if !out.contains(l) {
            out.push(l.clone());
        }
    }
    if out.len() > MAX_LISTS {
        return Err(ApiError::invalid("/lists", "This event already has 3 lists"));
    }
    Ok(out)
}

/// Whether a person is one of a home's.
pub fn of_home(m: &Model, home: &str, person: &str) -> bool {
    m.people.contains_key(person) && (!m.building.on || m.building.membership(home, person).is_some())
}

/// What a change is checked against.
pub struct Ctx<'a> {
    pub m: &'a Model,
    pub home: &'a str,
    pub tz: &'a TimeZone,
}

/// The event a change makes, over the one it changes; every field checked
/// at its place.
pub fn apply(c: &Change, old: Option<&Row>, ctx: &Ctx) -> Result<Row, ApiError> {
    let oe = old.map(|o| &o.event);
    let title = match (&c.title, oe) {
        (Some(t), _) => one_line("/title", t, MAX_TITLE)?,
        (None, Some(o)) => o.title.clone(),
        (None, None) => return Err(ApiError::invalid("/title", "a title is needed")),
    };
    let was_day = oe.is_some_and(|o| matches!(o.start, When::Day(_)));
    let all_day = c.all_day.unwrap_or(was_day);
    let starts = c
        .starts
        .clone()
        .or_else(|| oe.map(|o| store::when_text(o.start)))
        .ok_or_else(|| ApiError::invalid("/starts", "when it starts is needed"))?;
    let ends = c.ends.clone().or_else(|| {
        if c.starts.is_some() && c.duration.is_none() && oe.is_some() {
            // A new start without an end keeps the event's length.
            return None;
        }
        oe.map(|o| match o.end {
            When::Day(d) => store::date_text(d - 1),
            When::At(t) => format_rfc3339(t),
        })
    });
    let length_before = oe.map(|o| match (o.start, o.end) {
        (When::At(a), When::At(b)) => b - a,
        (When::Day(a), When::Day(b)) => (b - a) * DAY,
        _ => 0,
    });
    let (start, end) = if all_day {
        let s = day_of("/starts", &starts)?;
        let e = match (&ends, c.duration, length_before) {
            (Some(e), _, _) => day_of("/ends", e)?,
            (None, Some(d), _) => s + (d / DAY - 1).max(0),
            (None, None, Some(l)) => s + (l / DAY - 1).max(0),
            (None, None, None) => s,
        };
        if e < s {
            return Err(ApiError::invalid("/ends", "the last day is the first or later"));
        }
        if e - s > 366 {
            return Err(ApiError::invalid("/ends", "at most a year of days"));
        }
        (When::Day(s), When::Day(e + 1))
    } else {
        let s = instant_of("/starts", &starts)?;
        let e = match (&ends, c.duration, length_before) {
            (Some(e), _, _) => instant_of("/ends", e)?,
            (None, Some(d), _) => s + d,
            (None, None, Some(l)) => s + l,
            (None, None, None) => s,
        };
        if e < s {
            return Err(ApiError::invalid("/ends", "it ends when it starts or later"));
        }
        if e - s > 366 * DAY {
            return Err(ApiError::invalid("/ends", "at most a year long"));
        }
        (When::At(s), When::At(e))
    };
    let repeat = match &c.repeat {
        Some(Some(r)) => {
            let r = r.trim().trim_start_matches("RRULE:").to_owned();
            if r.len() > MAX_RULE || !ical::rule_ok(&r) {
                return Err(ApiError::invalid(
                    "/repeat",
                    "a rule such as FREQ=WEEKLY;BYDAY=MO (daily, weekly, monthly or yearly)",
                ));
            }
            Some(r)
        }
        Some(None) => None,
        None => oe.and_then(|o| o.repeat.clone()),
    };
    let repeat_skip = match &c.repeat_skip {
        Some(Some(s))
            if matches!(
                s.as_str(),
                "workdays_only" | "skip_public_holidays" | "skip_school_holidays"
            ) =>
        {
            Some(s.clone())
        }
        Some(Some(_)) => {
            return Err(ApiError::invalid(
                "/repeat_skip",
                "workdays_only, skip_public_holidays or skip_school_holidays",
            ));
        }
        Some(None) => None,
        None => old.and_then(|o| o.repeat_skip.clone()),
    };
    let except = match &c.except {
        Some(list) => {
            if list.len() > MAX_EXCEPT {
                return Err(ApiError::invalid("/except", "at most 100"));
            }
            let mut out = Vec::new();
            for (i, x) in list.iter().enumerate() {
                let at = format!("/except/{i}");
                out.push(if all_day {
                    When::Day(day_of(&at, x)?)
                } else {
                    When::At(instant_of(&at, x)?)
                });
            }
            out.sort();
            out.dedup();
            out
        }
        None => oe.map(|o| o.except.clone()).unwrap_or_default(),
    };
    let notes = match &c.notes {
        Some(Some(n)) => {
            let n = n.trim().to_owned();
            if n.chars().count() > MAX_NOTES {
                return Err(ApiError::invalid("/notes", "at most 500 characters"));
            }
            (!n.is_empty()).then_some(n)
        }
        Some(None) => None,
        None => oe.and_then(|o| o.notes.clone()),
    };
    let zone = match &c.zone {
        Some(Some(z)) => {
            if z.len() > 64 || TimeZone::named(z).is_none() {
                return Err(ApiError::invalid(
                    "/zone",
                    "an IANA time zone such as Europe/London",
                ));
            }
            (z != &ctx.tz.name).then(|| z.clone())
        }
        Some(None) => None,
        None => oe.and_then(|o| o.zone.clone()),
    };
    let place = match &c.place {
        Some(Some(p)) if p.trim().is_empty() => None,
        Some(Some(p)) => Some(one_line("/place", p, kept::MAX_PLACE)?),
        Some(None) => None,
        None => oe.and_then(|o| o.place.clone()),
    };
    let (place_zone, point) = place_of(c, old, place.as_deref(), ctx)?;
    let end_zone = match &c.end_zone {
        Some(Some(_)) if all_day => {
            return Err(ApiError::invalid(
                "/end_zone",
                "only an event with times ends in a zone of its own",
            ));
        }
        Some(Some(z)) => {
            if z.len() > 64 || TimeZone::named(z).is_none() {
                return Err(ApiError::invalid(
                    "/end_zone",
                    "an IANA time zone such as America/New_York",
                ));
            }
            Some(z.clone())
        }
        Some(None) => None,
        None => oe.and_then(|o| o.end_zone.clone()).filter(|_| !all_day),
    }
    // The start's own zone is no zone of its own.
    .filter(|z| z != zone.as_deref().unwrap_or(&ctx.tz.name));
    let people = match &c.people {
        Some(list) => {
            if list.len() > MAX_PEOPLE {
                return Err(ApiError::invalid("/people", "at most 10 people"));
            }
            let mut out: Vec<String> = Vec::new();
            for (i, p) in list.iter().enumerate() {
                if !of_home(ctx.m, ctx.home, p) {
                    return Err(ApiError::invalid(format!("/people/{i}"), "a person of this home"));
                }
                if !out.contains(p) {
                    out.push(p.clone());
                }
            }
            out
        }
        None => old.map(|o| o.people.clone()).unwrap_or_default(),
    };
    let tags = match &c.tags {
        Some(list) => {
            if list.len() > kept::MAX_TAGS {
                return Err(ApiError::invalid("/tags", "at most 10 tags"));
            }
            let mut out: Vec<String> = Vec::new();
            for (i, t) in list.iter().enumerate() {
                let t = one_line(&format!("/tags/{i}"), t, kept::MAX_TAG)?;
                if !out.contains(&t) {
                    out.push(t);
                }
            }
            out
        }
        None => oe.map(|o| o.tags.clone()).unwrap_or_default(),
    };
    let colour = match &c.colour {
        Some(Some(x)) if COLOURS.contains(&x.as_str()) => Some(x.clone()),
        Some(Some(_)) => return Err(ApiError::invalid("/colour", "one of the colours people have")),
        Some(None) => None,
        None => old.and_then(|o| o.colour.clone()),
    };
    let status = match c.status.as_deref() {
        Some("confirmed") => None,
        Some(s @ ("tentative" | "cancelled")) => Some(s.to_owned()),
        Some(_) => return Err(ApiError::invalid("/status", "confirmed, tentative or cancelled")),
        None => oe.and_then(|o| o.status.clone()),
    };
    let reminders = match &c.reminders {
        Some(list) => {
            if list.len() > kept::MAX_REMINDERS || list.iter().any(|m| *m > kept::MAX_REMINDER) {
                return Err(ApiError::invalid(
                    "/reminders",
                    "at most 3, each 0 to 40,320 minutes",
                ));
            }
            let mut l = list.clone();
            l.sort_unstable();
            l.dedup();
            l
        }
        None => oe.map(|o| o.reminders.clone()).unwrap_or_default(),
    };
    let copies = match &c.also_in {
        Some(list) => {
            if list.len() > MAX_COPIES {
                return Err(ApiError::invalid("/also_in", "at most 5 calendars"));
            }
            for (i, d) in list.iter().enumerate() {
                let synced = ctx
                    .m
                    .devices
                    .get(d)
                    .is_some_and(|x| x.module == super::SYNC_MODULE && x.home == ctx.home);
                if !synced {
                    return Err(ApiError::invalid(
                        format!("/also_in/{i}"),
                        "a synced calendar of this home",
                    ));
                }
            }
            list.clone()
        }
        None => old.map(|o| o.copies.clone()).unwrap_or_default(),
    };
    let mut overrides = oe.map(|o| o.overrides.clone()).unwrap_or_default();
    let mut except = except;
    if let Some(o) = oe.filter(|o| o.repeat.is_some() && o.start != start) {
        // The series' start moved: the occurrences it leaves out and those
        // changed on their own move with it, so that they keep naming the
        // same occurrences (expansion matches them by their exact original
        // start). A series that turns from times into whole days, or back,
        // has no such occurrences any more: they go.
        let ez = zone
            .as_deref()
            .and_then(TimeZone::named)
            .unwrap_or_else(|| ctx.tz.clone());
        let mv = |x: When| moved_with(&ez, o.start, start, x);
        if c.except.is_none() {
            except = except.into_iter().filter_map(mv).collect();
        }
        overrides = overrides
            .into_iter()
            .filter_map(|mut v| {
                let of = mv(v.of)?;
                if v.start == v.of {
                    // Not moved on its own: it stays where its series is.
                    v.end = mv(v.end)?;
                    v.start = of;
                }
                v.of = of;
                Some(v)
            })
            .collect();
    }
    let mut e = Event::new(oe.map(|o| o.uid.clone()).unwrap_or_default(), title, start, end);
    e.zone = zone;
    e.except = if repeat.is_some() { except } else { Vec::new() };
    e.overrides = if repeat.is_some() { overrides } else { Vec::new() };
    e.repeat = repeat;
    e.notes = notes;
    e.place = place;
    e.point = point;
    e.end_zone = end_zone;
    e.tags = tags;
    e.status = status;
    e.busy = c.busy.unwrap_or(oe.is_none_or(|o| o.busy));
    e.private = c.private.unwrap_or(oe.is_some_and(|o| o.private));
    e.reminders = reminders;
    e.attendees = oe.map(|o| o.attendees.clone()).unwrap_or_default();
    e.sequence = oe.map_or(0, |o| o.sequence + 1);
    let now = now_ms();
    let mut row = match old {
        Some(o) => o.clone(),
        None => Row::new("", Event::new("", "", start, end), now),
    };
    row.event = e;
    row.people = people;
    row.colour = colour;
    row.place_zone = place_zone;
    row.repeat_skip = if row.event.repeat.is_some() {
        repeat_skip
    } else {
        None
    };
    row.copies = copies;
    row.marks = marks_of(c, old, ctx)?;
    row.changed = now;
    Ok(row)
}

/// The zone and point of an event's place after a change: as given (a
/// point without a zone, or with a zone that is no longer one of the
/// home's, in the home's circle that holds it), else as they were while the
/// place's text stays the same; a new text alone has none.
fn place_of(
    c: &Change,
    old: Option<&Row>,
    place: Option<&str>,
    ctx: &Ctx,
) -> Result<(Option<String>, Option<kept::Point>), ApiError> {
    if place.is_none() {
        if c.place_point.as_ref().is_some_and(Option::is_some)
            || c.place_zone.as_ref().is_some_and(Option::is_some)
        {
            return Err(ApiError::invalid("/place", "a point or a zone goes with a place"));
        }
        return Ok((None, None));
    }
    let same_text = old.is_some_and(|o| o.event.place.as_deref() == place);
    let point = match &c.place_point {
        Some(Some(p)) => Some(p.point()?),
        Some(None) => None,
        None if same_text => old.and_then(|o| o.event.point),
        None => None,
    };
    let zone = match &c.place_zone {
        Some(Some(z)) if z.len() <= 64 && super::places::is_zone(ctx.m, ctx.home, z) => Some(z.clone()),
        // A zone removed in Settings › Zones since the place was chosen: the
        // circle that holds its point now, if any.
        Some(Some(_)) => point.and_then(|p| super::places::zone_at(ctx.m, ctx.home, p)),
        // A point found by the address search comes without a zone: the
        // circle that holds it.
        Some(None) if c.place_point.as_ref().is_some_and(Option::is_some) => {
            point.and_then(|p| super::places::zone_at(ctx.m, ctx.home, p))
        }
        Some(None) => None,
        None if c.place_point.is_some() => point.and_then(|p| super::places::zone_at(ctx.m, ctx.home, p)),
        None if same_text => old.and_then(|o| o.place_zone.clone()),
        None => None,
    };
    Ok((zone, point))
}

/// The icon, star and lists a change gives an event, over its old ones.
/// `lists` is the whole list by now ([`merged_lists`]): each a list of the
/// home, at most [`MAX_LISTS`].
fn marks_of(c: &Change, old: Option<&Row>, ctx: &Ctx) -> Result<Marks, ApiError> {
    let was = old.map(|o| &o.marks);
    let icon = match &c.icon {
        Some(Some(i)) => Some(icon_of(i)?),
        Some(None) => None,
        None => was.and_then(|w| w.icon.clone()),
    };
    let lists = match &c.lists {
        Some(list) => {
            let mut out: Vec<String> = Vec::new();
            for (i, l) in list.iter().enumerate() {
                // A link it had stays as it was; a new one names a list of the home.
                let had = was.is_some_and(|w| w.lists.contains(l));
                if !had && !is_list(ctx.m, ctx.home, l) {
                    return Err(ApiError::invalid(format!("/lists/{i}"), "a list of this home"));
                }
                if !out.contains(l) {
                    out.push(l.clone());
                }
            }
            if out.len() > MAX_LISTS {
                return Err(ApiError::invalid("/lists", "This event already has 3 lists"));
            }
            out
        }
        None => was.map(|w| w.lists.clone()).unwrap_or_default(),
    };
    Ok(Marks {
        icon,
        star: c.star.unwrap_or(was.is_some_and(|w| w.star)),
        lists,
    })
}

/// Who writes: the person, and what made the change (a rule's origin).
pub struct Writer {
    pub person: Option<String>,
    pub cause: Option<Cause>,
}

impl Writer {
    pub(crate) fn origin(&self) -> Option<Cause> {
        self.cause.clone().filter(|c| c.by == homesm_base::CauseBy::Rule)
    }
}

fn limit(msg: &str) -> ApiError {
    ApiError::new(axum::http::StatusCode::TOO_MANY_REQUESTS, "limit_reached", msg)
}

/// The home of a calendar kept in HomeSM and its people.
fn calendar_of(core: &Core, id: &str) -> Result<(String, Vec<String>, usize), ApiError> {
    let c = lock(&core.calendars);
    let x = c
        .cals
        .get(id)
        .filter(|x| x.kept())
        .ok_or_else(|| ApiError::not_found("calendar"))?;
    Ok((x.home.clone(), x.sharing.people.clone(), x.events))
}

/// Adds an event; answers it as stored.
pub async fn add(core: &Arc<Core>, id: &str, change: &Change, w: &Writer) -> Result<Row, ApiError> {
    let (home, _, count) = calendar_of(core, id)?;
    if count >= MAX_EVENTS {
        return Err(limit("at most 1,000 events in a calendar"));
    }
    let tz = core.home_time_zone(&home);
    let mut row = {
        let m = lock(&core.model);
        apply(
            change,
            None,
            &Ctx {
                m: &m,
                home: &home,
                tz: &tz,
            },
        )?
    };
    row.calendar = id.to_owned();
    row.event.uid = format!("{}@homesm", homesm_base::ids::random(16));
    row.created_by = w.person.clone();
    row.origin = w.origin();
    let r = row.clone();
    let row = core
        .db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let mut r = r;
            store::write(&tx, &mut r)?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(r)
        })
        .await
        .map_err(ApiError::internal)?;
    after_write(core, id, &row, None).await;
    track(core, id, "added", &row, None, w);
    super::copies::after(core, id, None, Some(&row));
    Ok(row)
}

/// Writes an event whole as a phone's calendar app sent it (CalDAV's
/// `PUT`): new, or in place of `old` with what only HomeSM keeps of it
/// already in `row`; with the name the phone gave a new one when it is not
/// the event's own (`calendar_href`). Its `added` or `changed` follows, and
/// its copies.
pub async fn put_whole(
    core: &Arc<Core>,
    id: &str,
    row: Row,
    old: Option<&Row>,
    href: Option<String>,
    w: &Writer,
) -> Result<Row, ApiError> {
    let (_, _, count) = calendar_of(core, id)?;
    if old.is_none() && count >= MAX_EVENTS {
        return Err(limit("at most 1,000 events in a calendar"));
    }
    let mut r = row;
    r.calendar = id.to_owned();
    if old.is_none() {
        r.created_by = w.person.clone();
        r.origin = w.origin();
    }
    let id2 = id.to_owned();
    let row = core
        .db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let mut r = r;
            store::write(&tx, &mut r)?;
            if let Some(n) = href {
                tx.execute(
                    "INSERT OR REPLACE INTO calendar_href (calendar, name, event) VALUES (?1, ?2, ?3)",
                    rusqlite::params![id2, n, r.event.uid],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(r)
        })
        .await
        .map_err(ApiError::internal)?;
    after_write(core, id, &row, old).await;
    match old {
        Some(o) => track(core, id, "changed", &row, Some(changed_fields(o, &row)), w),
        None => track(core, id, "added", &row, None, w),
    }
    super::copies::after(core, id, old, Some(&row));
    Ok(row)
}

/// One event, notes included.
pub async fn read(core: &Core, id: &str, event: &str) -> Result<Row, ApiError> {
    let (id2, ev2) = (id.to_owned(), event.to_owned());
    core.db
        .call(move |dbs| store::one(&dbs.home, &id2, &ev2))
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("event"))
}

/// The original start of an occurrence id of an event (`<event>~<rid>`).
pub fn occurrence_start(event: &str, occurrence: &str) -> Result<When, ApiError> {
    let bad = || ApiError::invalid("occurrence", "an occurrence of this event");
    let rest = occurrence
        .strip_prefix(event)
        .and_then(|r| r.strip_prefix('~'))
        .ok_or_else(bad)?;
    kept::rid_of(rest).ok_or_else(bad)
}

/// An instant of a series moved as its start moved from `from` to `to`: by
/// as many days and as much local time of day, in the event's zone, so
/// that 17:00 moved to 17:30 is 17:30 on a summer-time day too. None when
/// the series turned from times into whole days or back.
fn moved_with(tz: &TimeZone, from: When, to: When, x: When) -> Option<When> {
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

/// The occurrence's own start and end in an event as it is now.
fn occurrence_times(e: &Event, of: When) -> (When, When) {
    if let Some(o) = e.overrides.iter().find(|o| o.of == of) {
        return (o.start, o.end);
    }
    let end = match (of, e.start, e.end) {
        (When::Day(d), When::Day(a), When::Day(b)) => When::Day(d + (b - a)),
        (When::At(t), When::At(a), When::At(b)) => When::At(t + (b - a)),
        _ => of,
    };
    (of, end)
}

/// A rule's `UNTIL` in place of its `COUNT` and `UNTIL`: the series ends
/// before `before`.
fn ended_before(rule: &str, before: When) -> String {
    let mut parts: Vec<String> = rule
        .split(';')
        .filter(|p| {
            let k = p.split('=').next().unwrap_or("").trim().to_ascii_uppercase();
            k != "COUNT" && k != "UNTIL"
        })
        .map(str::to_owned)
        .collect();
    let until = match before {
        When::Day(d) => kept::rid(When::Day(d - 1)),
        When::At(t) => kept::rid(When::At(t - 1000)),
    };
    parts.push(format!("UNTIL={until}"));
    parts.join(";")
}

/// The rule of the series that starts at a split: its `COUNT` less the
/// occurrences before the split, if it has one.
fn rule_from(e: &Event, tz: &TimeZone, at: When) -> Option<String> {
    let rule = e.repeat.as_deref()?;
    let count = rule.split(';').find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case("COUNT")
            .then(|| v.trim().parse::<u32>().ok())?
    });
    let Some(count) = count else {
        return Some(rule.to_owned());
    };
    let before =
        homesm_ical::expand::days_of(e, tz, e.start.instant(tz), at.instant(tz) - 1, &mut 200_000).len();
    let left = count.saturating_sub(before as u32).max(1);
    Some(
        rule.split(';')
            .map(|p| {
                if p.split('=')
                    .next()
                    .is_some_and(|k| k.trim().eq_ignore_ascii_case("COUNT"))
                {
                    format!("COUNT={left}")
                } else {
                    p.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(";"),
    )
}

/// Changes an event, all of it, one occurrence, or from one occurrence on;
/// answers the event as it is now (with `following`, the new series).
pub async fn change(
    core: &Arc<Core>,
    id: &str,
    event: &str,
    occurrence: Option<&str>,
    scope: Scope,
    c: &Change,
    w: &Writer,
) -> Result<Row, ApiError> {
    let (home, _, count) = calendar_of(core, id)?;
    let old = read(core, id, event).await?;
    let tz = core.home_time_zone(&home);
    let of = match occurrence {
        Some(o) if o != event => Some(occurrence_start(event, o)?),
        _ => None,
    };
    let repeats = old.event.repeat.is_some();
    // "This and following" from the series' first occurrence is the whole
    // series: ending it before its own start would leave that occurrence,
    // which its start always is (RFC 5545).
    let scope = if scope == Scope::Following && of.is_some_and(|o| o <= old.event.start) {
        Scope::All
    } else {
        scope
    };
    let ctx_ok = |f: &dyn Fn(&Ctx) -> Result<Row, ApiError>| {
        let m = lock(&core.model);
        f(&Ctx {
            m: &m,
            home: &home,
            tz: &tz,
        })
    };
    let mut writes: Vec<Row> = Vec::new();
    let answer: Row;
    match (of, scope, repeats) {
        (Some(of), Scope::This, true) => {
            c.only_occurrence_fields()?;
            let (st, en) = occurrence_times(&old.event, of);
            let base = old
                .event
                .overrides
                .iter()
                .find(|o| o.of == of)
                .cloned()
                .unwrap_or(Override {
                    of,
                    start: st,
                    end: en,
                    title: None,
                    place: None,
                    status: None,
                    notes: None,
                });
            // The occurrence as an event of its own, to check the change.
            let mut single = old.clone();
            single.event.repeat = None;
            single.event.start = base.start;
            single.event.end = base.end;
            single.event.title = base.title.clone().unwrap_or_else(|| old.event.title.clone());
            single.event.place = base.place.clone().or_else(|| old.event.place.clone());
            single.event.notes = base.notes.clone().or_else(|| old.event.notes.clone());
            single.event.status = base.status.clone().or_else(|| old.event.status.clone());
            let now = ctx_ok(&|ctx| apply(c, Some(&single), ctx))?;
            let ov = Override {
                of,
                start: now.event.start,
                end: now.event.end,
                title: (now.event.title != old.event.title).then(|| now.event.title.clone()),
                place: (now.event.place != old.event.place)
                    .then(|| now.event.place.clone())
                    .flatten(),
                status: (now.event.status != old.event.status)
                    .then(|| now.event.status.clone().unwrap_or_else(|| "confirmed".into())),
                notes: (now.event.notes != old.event.notes)
                    .then(|| now.event.notes.clone())
                    .flatten(),
            };
            let mut row = old.clone();
            row.event.overrides.retain(|o| o.of != of);
            if row.event.overrides.len() >= kept::MAX_OVERRIDES {
                return Err(limit("at most 100 changed occurrences in an event"));
            }
            row.event.overrides.push(ov);
            row.event.overrides.sort_by_key(|o| o.of);
            row.event.sequence += 1;
            row.changed = now_ms();
            answer = row.clone();
            writes.push(row);
        }
        (Some(of), Scope::Following, true) => {
            if count >= MAX_EVENTS {
                return Err(limit("at most 1,000 events in a calendar"));
            }
            let rule = old.event.repeat.clone().unwrap_or_default();
            let mut ended = old.clone();
            ended.event.repeat = Some(ended_before(&rule, of));
            ended.event.overrides.retain(|o| o.of < of);
            ended.event.except.retain(|x| *x < of);
            ended.event.sequence += 1;
            ended.changed = now_ms();
            // The new series starts at the occurrence, with the change.
            let (st, en) = occurrence_times(&old.event, of);
            let mut next = old.clone();
            next.event.start = st;
            next.event.end = en;
            next.event.repeat = rule_from(
                &old.event,
                &crate::calendars::zone_of(&old.event, &tz, &mut Default::default()),
                of,
            );
            next.event.overrides.retain(|o| o.of >= of);
            next.event.except.retain(|x| *x >= of);
            let mut made = ctx_ok(&|ctx| apply(c, Some(&next), ctx))?;
            made.event.uid = format!("{}@homesm", homesm_base::ids::random(16));
            made.event.sequence = 0;
            made.created = now_ms();
            made.added = now_ms();
            made.created_by = w.person.clone().or(old.created_by.clone());
            made.origin = w.origin().or(old.origin.clone());
            answer = made.clone();
            writes.push(ended);
            writes.push(made);
        }
        (Some(of), Scope::All, true) => {
            // Moving this occurrence moves every one by as much.
            let (st, en) = occurrence_times(&old.event, of);
            let mut c2 = c.clone();
            let shift = |given: &Option<String>, was: When, base: When| -> Result<Option<String>, ApiError> {
                let Some(g) = given else { return Ok(None) };
                let delta = match (store::when_of(g), was) {
                    (Some(When::At(n)), When::At(w)) => n - w,
                    (Some(When::Day(n)), When::Day(w)) => (n - w) * DAY,
                    _ => return Ok(Some(g.clone())),
                };
                Ok(Some(match base {
                    When::At(b) => format_rfc3339(b + delta),
                    When::Day(b) => store::date_text(b + delta / DAY),
                }))
            };
            c2.starts = shift(&c.starts, st, old.event.start)?;
            let end_base = match old.event.end {
                When::Day(d) => When::Day(d - 1),
                w => w,
            };
            let en_last = match en {
                When::Day(d) => When::Day(d - 1),
                w => w,
            };
            c2.ends = shift(&c.ends, en_last, end_base)?;
            let row = ctx_ok(&|ctx| apply(&c2, Some(&old), ctx))?;
            answer = row.clone();
            writes.push(row);
        }
        _ => {
            let row = ctx_ok(&|ctx| apply(c, Some(&old), ctx))?;
            answer = row.clone();
            writes.push(row);
        }
    }
    let list = writes.clone();
    let id2 = id.to_owned();
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            for mut r in list {
                r.calendar = id2.clone();
                store::write(&tx, &mut r)?;
            }
            tx.commit().map_err(|e| e.to_string())
        })
        .await
        .map_err(ApiError::internal)?;
    let mut answer = answer;
    answer.calendar = id.to_owned();
    after_write(core, id, &answer, Some(&old)).await;
    if scope == Scope::Following && of.is_some() && repeats {
        // The series ended before the occurrence, and a new one began.
        track(core, id, "changed", &writes[0], Some("repeat".into()), w);
        track(core, id, "added", &answer, None, w);
        super::copies::after(core, id, Some(&old), writes.first());
        super::copies::after(core, id, None, Some(&answer));
    } else {
        super::copies::after(core, id, Some(&old), Some(&answer));
        track(
            core,
            id,
            "changed",
            &answer,
            Some(changed_fields(&old, &answer)),
            w,
        );
    }
    Ok(answer)
}

/// What a removal of an event changed, for its undo: the event as it was
/// before, and as the removal left it (none when it went whole).
#[derive(Debug, Clone)]
pub struct Removed {
    pub before: Row,
    pub after: Option<Row>,
}

/// Removes an event, one occurrence of it, or one and those after it;
/// answers what undoes it.
pub async fn remove(
    core: &Arc<Core>,
    id: &str,
    event: &str,
    occurrence: Option<&str>,
    scope: Scope,
    w: &Writer,
) -> Result<Removed, ApiError> {
    calendar_of(core, id)?;
    let old = read(core, id, event).await?;
    let of = match occurrence {
        Some(o) if o != event => Some(occurrence_start(event, o)?),
        _ => None,
    };
    // From the series' first occurrence on is the whole event.
    let of = of.filter(|o| !(scope == Scope::Following && *o <= old.event.start));
    let now = now_ms();
    let (id2, ev2) = (id.to_owned(), event.to_owned());
    let mut kind = "changed";
    let mut after = None;
    match (of, scope, old.event.repeat.clone()) {
        (Some(of), Scope::This, Some(_)) => {
            let mut row = old.clone();
            row.event.overrides.retain(|o| o.of != of);
            if !row.event.except.contains(&of) {
                if row.event.except.len() >= MAX_EXCEPT {
                    return Err(limit("at most 100 occurrences left out of an event"));
                }
                row.event.except.push(of);
                row.event.except.sort();
            }
            row.event.sequence += 1;
            row.changed = now;
            after = write_rows(core, id, vec![row]).await?.pop();
        }
        (Some(of), Scope::Following, Some(rule)) => {
            let mut row = old.clone();
            row.event.repeat = Some(ended_before(&rule, of));
            row.event.overrides.retain(|o| o.of < of);
            row.event.except.retain(|x| *x < of);
            row.event.sequence += 1;
            row.changed = now;
            after = write_rows(core, id, vec![row]).await?.pop();
        }
        _ => {
            kind = "removed";
            core.db
                .call(move |dbs| {
                    let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
                    store::remove(&tx, &id2, &ev2, now)?;
                    tx.commit().map_err(|e| e.to_string())
                })
                .await
                .map_err(ApiError::internal)?;
        }
    }
    after_write(core, id, &old, None).await;
    let what = (kind == "changed").then(|| {
        if scope == Scope::Following {
            "repeat"
        } else {
            "except"
        }
        .to_owned()
    });
    track(core, id, kind, &old, what, w);
    super::copies::after(core, id, Some(&old), after.as_ref());
    Ok(Removed { before: old, after })
}

/// Undoes a removal: the event as it was before, with its id and UID, its
/// notes, people, copies and origin, written again as a change of its
/// calendar; `changed_since` when the event changed after the removal or
/// was added again.
pub async fn undo(core: &Arc<Core>, id: &str, r: Removed, w: &Writer) -> Result<Row, ApiError> {
    let (_, _, count) = calendar_of(core, id)?;
    if r.after.is_none() && count >= MAX_EVENTS {
        return Err(limit("at most 1,000 events in a calendar"));
    }
    let (id2, ev2) = (id.to_owned(), r.before.event.uid.clone());
    let current = core
        .db
        .call(move |dbs| store::one(&dbs.home, &id2, &ev2))
        .await
        .map_err(ApiError::internal)?;
    let since = || {
        ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "changed_since",
            "the event was changed since it was removed",
        )
    };
    let mut row = r.before.clone();
    match (&r.after, &current) {
        (None, None) => {}
        (Some(a), Some(n)) if a.change == n.change => {
            row.event.sequence = n.event.sequence.saturating_add(1);
        }
        _ => return Err(since()),
    }
    row.changed = now_ms();
    let row = write_rows(core, id, vec![row])
        .await?
        .pop()
        .ok_or_else(|| ApiError::internal("the event was not written"))?;
    after_write(core, id, &row, current.as_ref()).await;
    match &current {
        None => track(core, id, "added", &row, None, w),
        Some(n) => track(core, id, "changed", &row, Some(changed_fields(n, &row)), w),
    }
    // The removal took the copies along; the undo brings them back as the
    // event was (added again, or changed back).
    super::copies::after(core, id, current.as_ref(), Some(&row));
    Ok(row)
}

/// The fields a change set, as `changed`'s data names them.
pub(crate) fn changed_fields(a: &Row, b: &Row) -> String {
    let (x, y) = (&a.event, &b.event);
    let mut out: Vec<&str> = Vec::new();
    let mut f = |name: &'static str, differs: bool| {
        if differs {
            out.push(name);
        }
    };
    f("title", x.title != y.title);
    f("starts", x.start != y.start);
    f("ends", x.end != y.end);
    f(
        "all_day",
        matches!(x.start, When::Day(_)) != matches!(y.start, When::Day(_)),
    );
    f("zone", x.zone != y.zone || x.end_zone != y.end_zone);
    f("repeat", x.repeat != y.repeat || a.repeat_skip != b.repeat_skip);
    f("except", x.except != y.except);
    f("overrides", x.overrides != y.overrides);
    f("notes", x.notes != y.notes);
    f(
        "place",
        x.place != y.place || a.place_zone != b.place_zone || x.point != y.point,
    );
    f("people", a.people != b.people);
    f("tags", x.tags != y.tags);
    f("colour", a.colour != b.colour);
    f("status", x.status != y.status);
    f("busy", x.busy != y.busy);
    f("private", x.private != y.private);
    f("reminders", x.reminders != y.reminders);
    f("also_in", a.copies != b.copies);
    out.join(",")
}

/// The calendar's `track` event of a change in its store (capabilities.md):
/// `added`, `changed` (with what changed) or `removed`, with the event's
/// facts and the cause of what made the change; the log keeps them at its
/// level ([`super::log_data`]). An import fires none.
fn track(core: &Arc<Core>, id: &str, kind: &'static str, row: &Row, changed: Option<String>, w: &Writer) {
    let Some(mid) = lock(&core.model).devices.get(id).map(|d| d.module_device.clone()) else {
        return;
    };
    let Some((home, sharing, colour)) = lock(&core.calendars)
        .cals
        .get(id)
        .map(|x| (x.home.clone(), x.sharing.clone(), x.colour.clone()))
    else {
        return;
    };
    let tz = core.home_time_zone(&home);
    let e = &row.event;
    let mut c = homesm_protocol::CalendarOccurrence::new(
        e.uid.clone(),
        e.uid.clone(),
        e.start.instant(&tz),
        e.end.instant(&tz),
    )
    .uid(e.uid.clone())
    .all_day(matches!(e.start, When::Day(_)))
    .zone(e.zone.clone())
    .place(e.place.clone())
    .tags(e.tags.clone())
    .status(e.status.clone().filter(|s| s != "confirmed"))
    .busy((!e.busy).then_some(false))
    .private(e.private)
    .meeting(e.meeting())
    .repeats(e.repeat.is_some())
    .reminders(e.reminders.clone())
    .colour(row.colour.clone())
    .origin(row.origin.clone());
    c.title = Some(e.title.clone());
    let o = crate::calendar::Occurrence {
        calendar: id.to_owned(),
        occurrence: c,
        people: if row.people.is_empty() {
            sharing.people.clone()
        } else {
            row.people.clone()
        },
        marks: row.marks.clone(),
        created_by: row.created_by.clone(),
        place_zone: row.place_zone.clone(),
        place_point: e.point,
        end_zone: e.end_zone.clone(),
    };
    let mut data = super::facts(&o, &e.title);
    if let Some(ch) = &changed {
        data.insert("changed".to_owned(), homesm_base::Data::Text(ch.clone()));
    }
    let ev = homesm_protocol::Event::new(mid, super::PART, super::CAP, kind)
        .data(data)
        .cause(w.cause.clone());
    core.module_events(super::MODULE, vec![ev]);
    // The rules' added, changed and removed, each at its reader's level, with
    // what made the change: the store's own change, never the index's.
    let moment = match kind {
        "added" => homesm_rules::StoreMoment::Added,
        "removed" => homesm_rules::StoreMoment::Removed,
        _ => homesm_rules::StoreMoment::Changed,
    };
    let item = crate::calendar::item_of(&o, &sharing, colour.as_deref(), false);
    let fields: Vec<String> = changed
        .as_deref()
        .map(|c| {
            c.split(',')
                .filter(|f| !f.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    crate::automation::calendar::store_change(core, &home, moment, &item, fields, w.cause.clone());
}

/// Writes events in one transaction; answers them as written.
async fn write_rows(core: &Core, id: &str, rows: Vec<Row>) -> Result<Vec<Row>, ApiError> {
    let id2 = id.to_owned();
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let mut out = Vec::with_capacity(rows.len());
            for mut r in rows {
                r.calendar = id2.clone();
                store::write(&tx, &mut r)?;
                out.push(r);
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(out)
        })
        .await
        .map_err(ApiError::internal)
}

/// After a write: the calendar is worked out again in the index, its
/// values and timer follow, and the range the event spans, before the
/// write (`old`) and after it, is read again by the pages that show it: a
/// board showing the old date of a moved event updates too.
pub async fn after_write(core: &Arc<Core>, id: &str, row: &Row, old: Option<&Row>) {
    super::rebuild(core, id).await;
    let (mut from, mut to) = span_of(row);
    if let Some((a, b)) = old.map(span_of) {
        from = from.min(a);
        to = to.max(b);
    }
    super::changed(core, id, from, to);
}

/// The range an event's occurrences can touch, a day either side: to its
/// end, or 400 days ahead for a series.
fn span_of(row: &Row) -> (i64, i64) {
    let tz = TimeZone::utc();
    let from = row.event.start.instant(&tz) - DAY;
    let to = if row.event.repeat.is_some() {
        now_ms() + 400 * DAY
    } else {
        row.event.end.instant(&tz) + DAY
    };
    (from, to.max(from))
}

/// The occurrence `remove_event` means by its title: the one that begins
/// within a minute of `starts`, or else the next of that title not yet
/// over; with its event's id and whether it repeats.
pub async fn by_title(
    core: &Arc<Core>,
    id: &str,
    title: &str,
    starts: Option<i64>,
    viewer: Option<&crate::calendar::Viewer>,
) -> Option<(String, String, bool)> {
    let (home, sharing) = {
        let c = lock(&core.calendars);
        let x = c.cals.get(id)?;
        (x.home.clone(), x.sharing.clone())
    };
    let now = now_ms();
    let same = |t: Option<&str>| t.is_some_and(|t| t.trim().eq_ignore_ascii_case(title.trim()));
    // Only an event the reader sees whole is matched by its title: one they
    // see below full is as if it were not there.
    let whole = |o: &crate::calendar::Occurrence| {
        viewer.is_none_or(|v| {
            let item = crate::calendar::item_of(o, &sharing, None, false);
            crate::calendar::seen(v, crate::calendar::Surface::App, &item)
                .is_some_and(|i| i.detail == crate::calendar::Detail::Full)
        })
    };
    let pick = |list: &[crate::calendar::Occurrence]| -> Option<(String, String, bool)> {
        let found = match starts {
            Some(t) => list
                .iter()
                .filter(|o| same(o.occurrence.title.as_deref()) && whole(o))
                .find(|o| (o.occurrence.starts - t).abs() < MINUTE),
            None => list
                .iter()
                .filter(|o| same(o.occurrence.title.as_deref()) && o.occurrence.ends > now && whole(o))
                .min_by_key(|o| o.occurrence.starts),
        }?;
        Some((
            found.occurrence.event.clone(),
            found.occurrence.occurrence.clone(),
            found.occurrence.repeats,
        ))
    };
    let in_index: Vec<crate::calendar::Occurrence> = lock(&core.calendars)
        .index
        .get(&home)
        .map(|h| h.of_calendar(id).collect())
        .unwrap_or_default();
    if let Some(x) = pick(&in_index) {
        return Some(x);
    }
    // Past the index: the calendar's events with that title, a year on.
    let (from, to) = match starts {
        Some(t) => (t - MINUTE, t + MINUTE),
        None => (now, now + 400 * DAY),
    };
    let (id2, t2) = (id.to_owned(), title.trim().to_owned());
    let rows: Vec<Row> = core
        .db
        .call(move |dbs| {
            Ok(store::of_calendar(&dbs.home, &id2, None, false)?
                .into_iter()
                .filter(|r| r.event.title.trim().eq_ignore_ascii_case(&t2))
                .collect())
        })
        .await
        .ok()?;
    let tz = core.home_time_zone(&home);
    let skips = super::Skips::of(core, &home, from, to);
    let (list, _) = super::expand_rows(&rows, &[], &tz, &skips, from, to);
    pick(&list)
}

/// Whether a calendar already has an event of this title at this start
/// ("find or add"); its id.
pub async fn find(
    core: &Arc<Core>,
    id: &str,
    title: &str,
    starts: i64,
    viewer: Option<&crate::calendar::Viewer>,
) -> Option<String> {
    by_title(core, id, title, Some(starts), viewer)
        .await
        .map(|(e, _, _)| e)
}

/// Reads an iCalendar file's events into a calendar kept in HomeSM: added
/// to its events, or in their place; answers how many were added and left
/// out.
/// Brings in an iCalendar file's events. With `replace`, the calendar's
/// events `whole` says the asker sees whole are removed first, in the same
/// transaction, and the others stay. Gives how many were added, left out
/// and kept in place.
pub async fn import(
    core: &Arc<Core>,
    id: &str,
    ics: &str,
    replace: bool,
    whole: &(dyn Fn(&Row) -> bool + Sync),
    w: &Writer,
) -> Result<(usize, usize, usize), ApiError> {
    let (home, _, _) = calendar_of(core, id)?;
    let tz = core.home_time_zone(&home);
    let (events, mut left_out) =
        ical::events(ics.as_bytes(), &tz).map_err(|e| ApiError::invalid("/ics", e))?;
    let id2 = id.to_owned();
    let rows_now: Vec<Row> = core
        .db
        .call(move |dbs| store::of_calendar(&dbs.home, &id2, None, false))
        .await
        .map_err(ApiError::internal)?;
    let (gone, existing): (Vec<String>, Vec<String>) = if replace {
        let (gone, kept): (Vec<&Row>, Vec<&Row>) = rows_now.iter().partition(|r| whole(r));
        (
            gone.iter().map(|r| r.event.uid.clone()).collect(),
            kept.iter().map(|r| r.event.uid.clone()).collect(),
        )
    } else {
        (Vec::new(), rows_now.iter().map(|r| r.event.uid.clone()).collect())
    };
    let kept = if replace { existing.len() } else { 0 };
    let room = MAX_EVENTS.saturating_sub(existing.len());
    let now = now_ms();
    let mut rows: Vec<Row> = Vec::new();
    for mut e in events {
        if rows.len() >= room {
            left_out += 1;
            continue;
        }
        // An event whose uid the calendar has already gets one of its own.
        if existing.contains(&e.uid) || rows.iter().any(|r| r.event.uid == e.uid) || e.uid.len() > 256 {
            e.uid = format!("{}@homesm", homesm_base::ids::random(16));
        }
        e.title = e.title.chars().take(MAX_TITLE).collect();
        e.notes = e.notes.map(|n| n.chars().take(MAX_NOTES).collect());
        e.except.truncate(MAX_EXCEPT);
        if e.repeat.as_ref().is_some_and(|r| r.len() > MAX_RULE) {
            e.repeat = None;
            e.overrides.clear();
            left_out += 1;
        }
        if e.zone.as_deref() == Some(tz.name.as_str()) {
            e.zone = None;
        }
        let created = e.created.unwrap_or(now);
        let changed = e.modified.unwrap_or(now);
        let mut r = Row::new(id, e, now);
        r.created = created;
        r.changed = changed;
        r.created_by = w.person.clone();
        rows.push(r);
    }
    let n = rows.len();
    let id2 = id.to_owned();
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            for g in &gone {
                store::remove(&tx, &id2, g, now)?;
            }
            for mut r in rows {
                store::write(&tx, &mut r)?;
            }
            tx.commit().map_err(|e| e.to_string())
        })
        .await
        .map_err(ApiError::internal)?;
    super::rebuild(core, id).await;
    super::changed(core, id, now - 400 * DAY, now + 400 * DAY);
    Ok((n, left_out, kept))
}

/// An instant given as text, for the capability's arguments.
pub fn instant_arg(field: &str, v: Option<&Json>) -> Result<Option<i64>, ApiError> {
    match v.and_then(Json::as_str) {
        Some(s) => Ok(Some(instant_of(field, s)?)),
        None => Ok(None),
    }
}
