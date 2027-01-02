//! Calendars for the home's rules (rules.md, "Calendars in rules" and "Day
//! types"): what a home's engine reads of its calendars, through the core's
//! calendar seams (`crate::calendar`: the horizon index and the one level
//! function `seen`), the day types from the home's holidays (the crate
//! `homesm-holidays`, its `trait Holidays`), the workday helpers' own days,
//! the home's holiday and the calendars marked days off or vacation; the
//! fired marks, kept in `state.db`'s table `calendar_fired` and written at
//! once, not with the history's batch; and what calendars tell the rules.
//!
//! The index and each calendar's settings (owner, levels, grants, mark,
//! trust) are the core's calendar module's (A91, A94). This module reaches
//! them in two places only: [`whole_items`] for the index and
//! [`settings_of`] for a calendar's settings.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use homesm_base::Cause;
use homesm_holidays::{Holidays, Kind};
use homesm_rules::calendar::{self as rcal, CalInfo, CalItem, Detail, ItemKind, Status};
use homesm_rules::{DayType, FiredMark, Marks, Reader, StoreChange, StoreMoment};
use rusqlite::{Connection, OpenFlags, params};

use crate::calendar::{self, Item, Level, Owner, Sharing, Surface, Viewer};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

/// The capability of calendars.
pub const CALENDAR: &str = "calendar";
/// A holiday layer's id: `holidays:` and the area.
pub const LAYER: &str = "holidays:";

// ------------------------------------------------------------------ seams

/// A calendar's settings as its owner and the administrators set them: who
/// owns it, who sees it at which level, its mark and whether it is trusted.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    pub sharing: Arc<Sharing>,
    /// `days_off` or `vacation`: its events are a person's days off.
    pub mark: Option<String>,
    /// A synced calendar's account gave the permission to write.
    pub account_writes: bool,
    /// A limit cut it (`too_large`).
    pub too_large: bool,
}

/// What a calendar's owner shares (calendar.rs), as the model keeps it for
/// every calendar device; a home calendar at `full` for any other id.
pub(crate) fn sharing_of(m: &Model, id: &str) -> Arc<Sharing> {
    m.calendars
        .get(id)
        .cloned()
        .unwrap_or_else(|| Arc::new(Sharing::home()))
}

/// The settings of a calendar of the home, as the core's calendars keep
/// them (calendars.rs): its sharing, its mark, its account's permission to
/// write and whether a limit cut it. Every calendar from before the owners
/// and levels is the home's at `full`.
pub(crate) fn settings_of(core: &Core, m: &Model, id: &str) -> Settings {
    let sharing = sharing_of(m, id);
    let c = lock(&core.calendars);
    let x = c.cals.get(id);
    let account_writes = x.is_some_and(|x| match x.sync.as_ref().map(|s| s.account.write) {
        Some(homesm_protocol::AccountWrite::Granted) => true,
        Some(homesm_protocol::AccountWrite::Password) => x.edit,
        _ => false,
    });
    let too_large = x.is_some_and(|x| {
        x.sync
            .as_ref()
            .is_some_and(|s| s.state == homesm_protocol::SyncState::TooLarge)
            || c.index.get(&x.home).is_some_and(|h| h.left_out(id) > 0)
    });
    Settings {
        mark: x.and_then(|x| x.mark.clone()),
        account_writes,
        too_large,
        sharing,
    }
}

/// The whole occurrences of a home's calendars from `from` to `to` (every
/// calendar when `calendars` is empty), from the core's horizon index, each
/// an [`Item`] with its calendar's sharing and colour. A reader passes every
/// one through [`calendar::seen`] before any of it reaches a person or a rule.
/// A copy of a HomeSM event in a synced calendar is not an event of its
/// own: its original has the moments, the reminders and the days.
pub(crate) fn whole_items(core: &Core, home: &str, calendars: &[String], from: i64, to: i64) -> Vec<Item> {
    items_of(core, home, calendars, from, to, false)
}

/// [`whole_items`] of every calendar of the home, only the occurrences with
/// a reminder of their own: the reminders' planner, after every change of
/// an event, makes no other occurrence whole.
pub(crate) fn reminder_items(core: &Core, home: &str, from: i64, to: i64) -> Vec<Item> {
    items_of(core, home, &[], from, to, true)
}

fn items_of(core: &Core, home: &str, calendars: &[String], from: i64, to: i64, reminders: bool) -> Vec<Item> {
    let filter = calendar::Filter {
        calendars: calendars
            .iter()
            .filter(|c| !c.starts_with(LAYER))
            .cloned()
            .collect(),
        copies: false,
        reminders,
        ..calendar::Filter::default()
    };
    // Only holiday layers named: no calendar's occurrences.
    if filter.calendars.is_empty() && !calendars.is_empty() {
        return Vec::new();
    }
    let c = lock(&core.calendars);
    let Some(index) = c.index.get(home) else {
        return Vec::new();
    };
    calendar::horizon(index, from, to, &filter)
        .filter_map(|o| {
            let x = c.cals.get(&o.calendar)?;
            Some(calendar::item_from(o, &x.sharing, x.colour.as_deref(), !x.kept()))
        })
        .collect()
}

/// Days of holiday layers one read gives at most: a year of a home's five
/// areas is far below it.
const MAX_LAYER_DAYS: usize = 2_000;

/// The days of the home's holiday layers from `from` to `to` as whole items
/// (`holidays:<area>`), named by the home's language: those `calendars`
/// names, or every layer of the home when it is empty ("every calendar"
/// takes the home's holiday layers in), and their school holidays where
/// the home takes them in, each period one item over its days on the school layer
/// (`holidays:DE-MV:bbs` where the home names a school type, else the
/// region's own, `holidays:DE-MV:school_holidays`), as the API
/// gives them (so that "the evening before school holidays" fires there).
/// Read from the holidays' store with the model held, so
/// never through a path that locks the model.
pub(crate) fn layer_items(
    core: &Core,
    m: &Model,
    home: &str,
    calendars: &[String],
    from: i64,
    to: i64,
) -> Vec<Item> {
    let tz = m.tz_of(home);
    let areas = core.holidays.home_areas(home, &tz.name);
    let named = |id: &str| calendars.is_empty() || calendars.iter().any(|c| c == id);
    let lang = m.home_language();
    let sharing = Arc::new(Sharing::home());
    let (a, b) = (tz.local_day(from), tz.local_day((to - 1).max(from)));
    let mut out = Vec::new();
    for area in areas {
        let id = format!("{LAYER}{}", area.id);
        if !named(&id) {
            continue;
        }
        let Some(doc) = core.holidays.store.country(area.country()) else {
            continue;
        };
        for d in homesm_holidays::days_between(&doc, &area, a, b) {
            if out.len() >= MAX_LAYER_DAYS {
                return out;
            }
            out.push(Item {
                kind: calendar::ItemKind::Holiday,
                calendar: id.clone(),
                event: d.id.to_string(),
                // As the API names a holiday's occurrence.
                occurrence: format!(
                    "{}~{}",
                    d.id,
                    homesm_ical::kept::rid(homesm_ical::kept::When::Day(d.date))
                ),
                uid: None,
                starts: tz.at_day_time(d.date, 0),
                ends: tz.at_day_time(d.date + 1, 0),
                all_day: true,
                zone: None,
                title: Some(d.name_in(&lang, &doc.languages).chars().take(100).collect()),
                place: None,
                place_zone: None,
                place_point: None,
                end_zone: None,
                people: Vec::new(),
                tags: Vec::new(),
                status: None,
                busy: false,
                private: false,
                reminders: Vec::new(),
                marks: Default::default(),
                created_by: None,
                colour: None,
                origin: None,
                meeting: false,
                declined: false,
                repeats: false,
                changed: false,
                also_in: Vec::new(),
                synced: false,
                detail: calendar::Detail::Full,
                sharing: sharing.clone(),
            });
        }
    }
    // School holidays on the school layer, as the API gives them.
    let setting = core.holidays.setting_of(home, None, &tz.name);
    for (area, p, languages) in crate::holidays::school_on_layers(core, &setting, a, b) {
        let id = format!("{LAYER}{area}");
        if !named(&id) {
            continue;
        }
        if out.len() >= MAX_LAYER_DAYS {
            return out;
        }
        let event = format!(
            "{}{}",
            crate::calendars::api::SCHOOL,
            homesm_ical::kept::rid(homesm_ical::kept::When::Day(p.from))
        );
        out.push(Item {
            kind: calendar::ItemKind::Holiday,
            calendar: id,
            event: event.clone(),
            occurrence: event,
            uid: None,
            starts: tz.at_day_time(p.from, 0),
            ends: tz.at_day_time(p.until + 1, 0),
            all_day: true,
            zone: None,
            title: Some(p.name_in(&lang, &languages).chars().take(100).collect()),
            place: None,
            place_zone: None,
            place_point: None,
            end_zone: None,
            people: Vec::new(),
            tags: Vec::new(),
            status: None,
            busy: false,
            private: false,
            reminders: Vec::new(),
            marks: Default::default(),
            created_by: None,
            colour: None,
            origin: None,
            meeting: false,
            declined: false,
            repeats: false,
            changed: false,
            also_in: Vec::new(),
            synced: false,
            detail: calendar::Detail::Full,
            sharing: sharing.clone(),
        });
    }
    out
}

// ------------------------------------------------------------------ levels

/// The core's viewer for a rule's reader: its saver, their groups in the
/// home and the lists they may see (every list of the home for a rule
/// nobody saved, which runs as the home's administrator).
pub(crate) fn viewer(m: &Model, home: &str, person: Option<&str>) -> Viewer {
    let groups = match person {
        Some(p) => Viewer::groups_of(m, home, p),
        None => Vec::new(),
    };
    Viewer {
        person: person.map(str::to_owned),
        groups,
        lists: calendar::lists_seen(m, home, person),
    }
}

/// The level a person (none: a rule nobody saved) sees a calendar at: the
/// one level function ([`Sharing::level`]), as the API and [`calendar::seen`]
/// give it, for whoever may see its device; a holiday layer in full, and a
/// personal calendar never to a rule nobody saved.
pub(crate) fn level_of(m: &Model, home: &str, sharing: &Sharing, calendar: &str, v: &Viewer) -> Level {
    if calendar.starts_with(LAYER) {
        return Level::Full;
    }
    if sharing.hidden {
        return Level::Hidden;
    }
    let sees = match &v.person {
        Some(p) => right_on(m, p, calendar) >= Right::See,
        // A rule nobody saved reads home calendars as everyone may.
        None => sharing.owner == Owner::Home && m.device_home(calendar) == Some(home),
    };
    if !sees {
        return Level::Hidden;
    }
    sharing.level(v.person.as_deref(), &v.groups)
}

/// A person's right on a calendar's device: the home's device rights with
/// the calendar's owner's levels and grants over them (calendar.rs).
fn right_on(m: &Model, person: &str, calendar: &str) -> Right {
    let rights = m.people.get(person).map(|x| x.rights.clone()).unwrap_or_default();
    m.right_of(Some(person), &rights, calendar)
}

fn detail_of(l: Level) -> Option<Detail> {
    match l {
        Level::Hidden => None,
        Level::Busy => Some(Detail::Busy),
        Level::Titles => Some(Detail::Titles),
        Level::Full => Some(Detail::Full),
    }
}

/// An item cut by the level function, as a rule reads it.
pub(crate) fn rule_item(item: &Item) -> CalItem {
    let detail = match item.detail {
        calendar::Detail::Busy => Detail::Busy,
        calendar::Detail::Titles => Detail::Titles,
        calendar::Detail::Full => Detail::Full,
    };
    let calendar_people = match &item.sharing.owner {
        Owner::Person(p) => std::iter::once(p.clone())
            .chain(item.sharing.people.iter().cloned())
            .collect(),
        Owner::Home => item.sharing.people.clone(),
    };
    CalItem {
        kind: match item.kind {
            calendar::ItemKind::Event => ItemKind::Event,
            calendar::ItemKind::Holiday => ItemKind::Holiday,
        },
        calendar: item.calendar.clone(),
        event: item.event.clone(),
        occurrence: item.occurrence.clone(),
        uid: item.uid.clone(),
        starts: item.starts,
        ends: item.ends,
        all_day: item.all_day,
        title: item.title.clone().filter(|_| detail >= Detail::Titles),
        place: item.place.clone().filter(|_| detail >= Detail::Titles),
        people: if detail >= Detail::Full {
            item.people.clone()
        } else {
            Vec::new()
        },
        tags: if detail >= Detail::Full {
            item.tags.clone()
        } else {
            Vec::new()
        },
        status: match item.status.as_deref() {
            Some("tentative") => Status::Tentative,
            Some("cancelled") => Status::Cancelled,
            _ => Status::Confirmed,
        },
        busy: item.busy,
        // At `full` only: the level function leaves them out below it.
        reminders: item.reminders.clone(),
        // The loop guard reads where an event came from at every level.
        origin: item
            .origin
            .as_ref()
            .filter(|c| c.by == homesm_base::CauseBy::Rule)
            .and_then(|c| c.id.clone()),
        copy: false,
        calendar_people,
        // The lists it links that the reader may see, from `titles` up
        // (the level function cut the rest).
        lists: item.marks.lists.clone(),
        detail,
    }
}

/// The items of a home's calendars as a reader sees them on a surface: each
/// through the level function, the trusted ones alone for `trusted_only`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn items_as(
    core: &Core,
    m: &Model,
    home: &str,
    reader: &Reader,
    surface: Surface,
    calendars: &[String],
    from: i64,
    to: i64,
) -> Vec<CalItem> {
    if gone(m, home, reader) {
        return Vec::new();
    }
    let v = viewer(m, home, reader.person.as_deref());
    let mut whole = whole_items(core, home, calendars, from, to);
    whole.extend(layer_items(core, m, home, calendars, from, to));
    let mut out: Vec<CalItem> = whole
        .iter()
        .filter(|i| !reader.trusted_only || i.calendar.starts_with(LAYER) || i.sharing.trusted)
        .filter_map(|i| calendar::seen(&v, surface, i))
        .map(|i| rule_item(&i))
        .collect();
    out.sort_by_key(|i| i.starts);
    out
}

/// A reader saved by a person who has left the home: it reads no calendar
/// (its rule's calendar steps stopped, `calendar_steps_stopped`).
pub(crate) fn gone(m: &Model, home: &str, reader: &Reader) -> bool {
    reader
        .person
        .as_deref()
        .is_some_and(|p| !crate::calendars::edit::of_home(m, home, p))
}

/// A calendar of the home as a reader sees it.
pub(crate) fn info_as(core: &Core, m: &Model, home: &str, reader: &Reader, id: &str) -> Option<CalInfo> {
    if gone(m, home, reader) {
        return None;
    }
    let v = viewer(m, home, reader.person.as_deref());
    if let Some(area) = id.strip_prefix(LAYER) {
        let zone = m.tz_of(home).name.clone();
        // A region's own school layer, or an area's.
        let (has, name) = match area.strip_suffix(crate::holidays::SCHOOL_LAYER) {
            Some(region) => (
                crate::holidays::school_layer_ids(core, &core.holidays.home(home, &zone))
                    .iter()
                    .any(|s| s == area),
                format!("School holidays {region}"),
            ),
            None => (
                core.holidays.home_areas(home, &zone).iter().any(|a| a.id == area),
                format!("Holidays {area}"),
            ),
        };
        return has.then(|| CalInfo {
            id: id.to_owned(),
            name,
            layer: true,
            level: Some(Detail::Full),
            order: u32::MAX - 1,
            ..CalInfo::default()
        });
    }
    let d = m.devices.get(id).filter(|d| m.device_home(&d.id) == Some(home))?;
    let cap = d
        .info
        .parts
        .iter()
        .flat_map(|p| p.capabilities.iter())
        .find(|c| c.capability == CALENDAR)?;
    let s = settings_of(core, m, id);
    if reader.trusted_only && !s.sharing.trusted {
        return None;
    }
    let level = detail_of(level_of(m, home, &s.sharing, id, &v));
    let owner = match &s.sharing.owner {
        Owner::Person(p) => Some(p.clone()),
        Owner::Home => None,
    };
    // As the API's: Control on the calendar (a personal one's owner and
    // `edit` grants) and its events seen whole.
    // A child of the home writes to no calendar but their own.
    let writable = match &v.person {
        Some(p) => right_on(m, p, id) >= Right::Control && !crate::calendars::kids::barred(m, home, p, id),
        // A rule nobody saved writes to home calendars, as the home.
        None => owner.is_none(),
    } && level == Some(Detail::Full);
    let order = m
        .devices
        .values()
        .filter(|x| x.kind == "calendar" && m.device_home(&x.id) == Some(home))
        .filter(|x| x.name.to_lowercase() < d.name.to_lowercase())
        .count() as u32;
    Some(CalInfo {
        id: id.to_owned(),
        name: d.name.clone(),
        layer: false,
        owner,
        features: cap.features.clone(),
        trusted: s.sharing.trusted,
        synced: d.module != "calendars",
        account_writes: s.account_writes || d.module == "calendars",
        speakers: s.sharing.speakers,
        level,
        writable,
        order,
        too_large: s.too_large,
    })
}

/// Every calendar a reader sees, the home's holiday layers included, in order.
pub(crate) fn list_as(core: &Core, m: &Model, home: &str, reader: &Reader) -> Vec<CalInfo> {
    let mut ids: Vec<String> = m
        .devices
        .values()
        .filter(|d| m.device_home(&d.id) == Some(home))
        .filter(|d| {
            d.info
                .parts
                .iter()
                .any(|p| p.capabilities.iter().any(|c| c.capability == CALENDAR))
        })
        .map(|d| d.id.clone())
        .collect();
    let zone = m.tz_of(home).name.clone();
    ids.extend(
        core.holidays
            .home_areas(home, &zone)
            .into_iter()
            .map(|a| format!("{LAYER}{}", a.id)),
    );
    // The regions' own school layers.
    ids.extend(
        crate::holidays::school_layer_ids(core, &core.holidays.home(home, &zone))
            .into_iter()
            .map(|s| format!("{LAYER}{s}")),
    );
    let mut out: Vec<CalInfo> = ids
        .iter()
        .filter_map(|id| info_as(core, m, home, reader, id))
        .filter(|c| c.level.is_some())
        .collect();
    out.sort_by(|a, b| a.order.cmp(&b.order).then(a.id.cmp(&b.id)));
    for (i, c) in out.iter_mut().enumerate() {
        c.order = i as u32;
    }
    out
}

// ------------------------------------------------------------------ day types

/// The day types of a holiday: a public holiday, a half day or a school
/// holiday, when it is a day off under the area's kinds; optional and
/// observance days are workdays, shown.
pub(crate) fn types_of_holiday(d: &homesm_holidays::Day) -> Option<DayType> {
    if !d.off || d.suspended {
        return None;
    }
    if d.part.is_some() {
        return Some(DayType::HalfDay);
    }
    match d.kind {
        Kind::School => Some(DayType::SchoolHoliday),
        Kind::Public | Kind::Bank | Kind::Government | Kind::Local => Some(DayType::PublicHoliday),
        Kind::Optional | Kind::Observance => None,
    }
}

/// Every type that holds on a local day (days since 1970) for the home or
/// a person (rules.md, "Day types"): see [`DayFacts::types`].
pub(crate) fn day_types(
    core: &Core,
    m: &Model,
    home: &str,
    reader: &Reader,
    day: i64,
    person: Option<&str>,
) -> Vec<DayType> {
    let tz = m.tz_of(home).clone();
    let (from, to) = (tz.at_day_time(day, 0), tz.at_day_time(day + 1, 0));
    DayFacts::of(core, m, home, reader, person, from, to).types(core, day)
}

/// What the day types of a home or a person need of the model, copied once
/// while it is held, so that a range of days (`/calendar/days`, up to 400)
/// is worked out with the model let go: the home's zone and holiday areas
/// (a person's own area for a person), the home's holiday, and for a person
/// the events of their calendars marked `days_off` or `vacation` from `from`
/// to `to` that the reader sees at `titles` or above (trusted calendars
/// alone for `trusted_only`).
pub(crate) struct DayFacts {
    home: String,
    person: Option<String>,
    tz: homesm_base::tz::TimeZone,
    areas: Vec<homesm_holidays::Area>,
    /// The home's holiday: when it begins and ends.
    holiday: Option<(i64, i64)>,
    /// The person's marked events: (starts, ends, vacation).
    marked: Vec<(i64, i64, bool)>,
}

impl DayFacts {
    pub(crate) fn of(
        core: &Core,
        m: &Model,
        home: &str,
        reader: &Reader,
        person: Option<&str>,
        from: i64,
        to: i64,
    ) -> DayFacts {
        let tz = m.tz_of(home).clone();
        let areas = match person.and_then(|p| core.holidays.area_of(home, Some(p), &tz.name)) {
            Some(a) => vec![a],
            None => core.holidays.home_areas(home, &tz.name),
        };
        let mut marked = Vec::new();
        if let Some(p) = person {
            let v = viewer(m, home, reader.person.as_deref());
            for i in whole_items(core, home, &[], from, to) {
                let s = settings_of(core, m, &i.calendar);
                let Some(mark) = s.mark.as_deref() else { continue };
                if reader.trusted_only && !s.sharing.trusted {
                    continue;
                }
                let Some(seen) = calendar::seen(&v, Surface::Rule, &i) else {
                    continue;
                };
                if seen.detail < calendar::Detail::Titles || !rule_item(&seen).is_for(p) {
                    continue;
                }
                marked.push((i.starts, i.ends, mark == "vacation"));
            }
        }
        DayFacts {
            home: home.to_owned(),
            person: person.map(str::to_owned),
            holiday: crate::presence::holiday_span(m, home, &tz),
            tz,
            areas,
            marked,
        }
    }

    /// Every type that holds on a local day (days since 1970): the holidays
    /// of the areas with the kinds that count as days off, a transfer's
    /// worked weekend, the school holidays, the workday helpers'
    /// own days off and days on, the home's holiday as `vacation`, and the
    /// person's marked events. Takes no lock of the model.
    pub(crate) fn types(&self, core: &Core, day: i64) -> Vec<DayType> {
        // The weekend is the one of the first area, which decides the days off.
        let mut out = match self.areas.first() {
            Some(a) if core.holidays.store.is_weekend(a, day) => vec![DayType::Weekend],
            Some(_) => vec![DayType::Workday],
            None => rcal::plain_day_types(day),
        };
        for a in &self.areas {
            if core.holidays.store.worked(a, day) {
                out.retain(|t| *t != DayType::Weekend);
                out.push(DayType::Workday);
            }
            for d in core.holidays.store.on(a, day) {
                if let Some(t) = types_of_holiday(&d) {
                    out.push(t);
                }
            }
        }
        // School holidays, where the setting takes them in: the day type
        // holds whatever counts as a day off (rules.md, "Day types").
        if crate::holidays::in_school_holidays(core, &self.home, self.person.as_deref(), &self.tz.name, day) {
            out.push(DayType::SchoolHoliday);
        }
        // The workday helpers' own days.
        if let Some((off, on)) = lock(&core.own_days).get(&self.home) {
            if off.contains(&day) {
                out.push(DayType::DayOff);
            }
            if on.contains(&day) {
                out.retain(|t| *t != DayType::Weekend);
                out.push(DayType::Workday);
            }
        }
        let (from, to) = (self.tz.at_day_time(day, 0), self.tz.at_day_time(day + 1, 0));
        // The home's holiday is the home's vacation, and a person's who lives here.
        if self.holiday.is_some_and(|(a, b)| a < to && b > from) {
            out.push(DayType::Vacation);
        }
        // The person's calendars marked days off or vacation, as the index
        // gives an item to a day.
        for (s, e, vacation) in &self.marked {
            if *s < to && (*e > from || (*e == *s && *s >= from)) {
                out.push(if *vacation {
                    DayType::Vacation
                } else {
                    DayType::DayOff
                });
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

/// A home's own days off and days on, as days since 1970.
pub type OwnDays = (Vec<i64>, Vec<i64>);

/// Reads the workday helpers' own days again (at start and when a helper
/// changes) and tells the homes' rules that day types may have changed.
pub fn own_days_changed(core: &Arc<Core>) {
    let all: Vec<(String, Vec<String>, Vec<String>)> = lock(&core.helpers)
        .settings
        .iter()
        .filter(|(_, s)| s.kind == "workday")
        .map(|(id, s)| {
            (
                id.clone(),
                s.days_off.clone().unwrap_or_default(),
                s.days_on.clone().unwrap_or_default(),
            )
        })
        .collect();
    let mut by_home: BTreeMap<String, OwnDays> = BTreeMap::new();
    {
        let m = lock(&core.model);
        for (id, off, on) in all {
            let Some(home) = m.device_home(&id) else { continue };
            let e = by_home.entry(home.to_owned()).or_default();
            e.0.extend(off.iter().filter_map(|d| crate::hours::day_of(d)));
            e.1.extend(on.iter().filter_map(|d| crate::hours::day_of(d)));
        }
    }
    let homes: Vec<String> = {
        let mut own = lock(&core.own_days);
        let mut changed: Vec<String> = by_home
            .iter()
            .filter(|(h, v)| own.get(*h) != Some(*v))
            .map(|(h, _)| h.clone())
            .collect();
        changed.extend(own.keys().filter(|h| !by_home.contains_key(*h)).cloned());
        *own = by_home;
        changed
    };
    day_types_changed(core, &homes);
}

// ------------------------------------------------------------------ fired marks

/// How long a mark's write waits for `state.db`, at most.
const MARKS_BUSY_MS: i64 = 2000;
/// Marks fired and not yet written, at most: an engine call fires far fewer
/// (a calendar trigger keeps at most 200 moments for an instant).
const MAX_PENDING_MARKS: usize = 4_000;
/// The table is pruned (48 hours, 2,000 a home) at most this often.
const MARKS_PRUNE_MS: i64 = homesm_base::time::MINUTE;

/// The fired marks of the homes' calendar triggers, in `state.db`'s table
/// `calendar_fired`, on the store's own connection. An engine's mark waits
/// here until the engine's call has let go of the core's locks; the marks
/// of one call are then written in one transaction with a full sync (one
/// fsync), before anything the call's runs asked for is carried out
/// ([`MarksStore::flush`] in `automation.rs`): a mark is on disk before the
/// run's first step leaves the core, so that a restart, even after a crash,
/// does not run a moment twice. Kept 48 hours, at most 2,000 a home.
pub struct MarksStore {
    conn: Mutex<Connection>,
    /// (home, mark, when it fired), in the order fired.
    pending: Mutex<Vec<(String, FiredMark, i64)>>,
    /// When the table was last pruned.
    pruned: Mutex<i64>,
}

/// A home's engine's way to the marks' store.
pub struct MarksDb {
    home: String,
    store: Arc<MarksStore>,
}

/// Opens the marks' own connection to `state.db`: one for the core.
pub fn open_marks(dir: &Path) -> Result<Arc<MarksStore>, String> {
    let conn = Connection::open_with_flags(
        dir.join("state.db"),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("state.db: {e}"))?;
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA busy_timeout = {MARKS_BUSY_MS};
         CREATE TABLE IF NOT EXISTS calendar_fired (
            home TEXT NOT NULL, rule TEXT NOT NULL, trigger TEXT NOT NULL, occurrence TEXT NOT NULL,
            moment TEXT NOT NULL, planned INTEGER NOT NULL, fired INTEGER NOT NULL,
            PRIMARY KEY (home, rule, trigger, occurrence, moment, planned)) WITHOUT ROWID;"
    ))
    .map_err(|e| format!("state.db calendar_fired: {e}"))?;
    Ok(Arc::new(MarksStore {
        conn: Mutex::new(conn),
        pending: Mutex::new(Vec::new()),
        pruned: Mutex::new(0),
    }))
}

impl MarksDb {
    pub fn new(home: &str, store: Arc<MarksStore>) -> MarksDb {
        MarksDb {
            home: home.to_owned(),
            store,
        }
    }
}

fn moment_of(s: &str) -> Option<homesm_rules::doc::Moment> {
    serde_json::from_value(serde_json::Value::String(s.to_owned())).ok()
}

impl Marks for MarksDb {
    /// Keeps the mark for [`MarksStore::flush`]: no disk while the engine
    /// holds the core's locks.
    fn write(&mut self, mark: &FiredMark) -> Result<(), String> {
        let mut p = lock(&self.store.pending);
        if p.len() >= MAX_PENDING_MARKS {
            return Err(format!(
                "{MAX_PENDING_MARKS} fired marks wait to be written, the most there may be"
            ));
        }
        p.push((self.home.clone(), mark.clone(), homesm_base::time::now_ms()));
        Ok(())
    }
}

impl MarksStore {
    /// Writes the marks fired since the last write in one transaction (one
    /// fsync), and prunes the table at most once a minute. Called with none
    /// of the core's locks held, before what the engine asked for is
    /// carried out. A call that finds another's write going waits for it,
    /// so no call carries out its runs before their marks are on disk.
    pub fn flush(&self) {
        let mut conn = lock(&self.conn);
        let marks = std::mem::take(&mut *lock(&self.pending));
        if marks.is_empty() {
            return;
        }
        let now = homesm_base::time::now_ms();
        let prune = {
            let mut at = lock(&self.pruned);
            let due = now - *at >= MARKS_PRUNE_MS;
            if due {
                *at = now;
            }
            due
        };
        if let Err(e) = write_marks(&mut conn, &marks, prune, now) {
            // The runs go on: a mark that could not be written may let a
            // moment run twice after a crash.
            tracing::warn!("calendar triggers' fired marks: state.db calendar_fired: {e}");
        }
    }

    /// The marks a home's triggers fired in the last 48 hours, as `state.db`
    /// keeps them.
    pub fn read(&self, home: &str, now: i64) -> Vec<(FiredMark, i64)> {
        read_marks(&lock(&self.conn), home, now)
    }
}

fn write_marks(
    conn: &mut Connection,
    marks: &[(String, FiredMark, i64)],
    prune: bool,
    now: i64,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    {
        let mut st = tx.prepare_cached(
            "INSERT OR REPLACE INTO calendar_fired (home, rule, trigger, occurrence, moment, planned, fired)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for (home, m, fired) in marks {
            st.execute(params![
                home,
                m.rule,
                m.trigger,
                m.occurrence,
                m.moment.as_str(),
                m.planned,
                fired
            ])?;
        }
    }
    if prune {
        // Kept 48 hours and 2,000 a home, the earliest planned going first.
        let mut homes: Vec<&str> = marks.iter().map(|(h, _, _)| h.as_str()).collect();
        homes.sort_unstable();
        homes.dedup();
        tx.execute(
            "DELETE FROM calendar_fired WHERE planned < ?1",
            params![now - rcal::FIRED_KEPT_MS],
        )?;
        for home in homes {
            tx.execute(
                "DELETE FROM calendar_fired WHERE home = ?1 AND planned IN (
                    SELECT planned FROM calendar_fired WHERE home = ?1 ORDER BY planned DESC LIMIT -1 OFFSET ?2)",
                params![home, rcal::MAX_FIRED as i64],
            )?;
        }
    }
    tx.commit()
}

/// The marks a home's triggers fired in the last 48 hours, as `state.db` keeps them.
pub fn read_marks(conn: &Connection, home: &str, now: i64) -> Vec<(FiredMark, i64)> {
    let Ok(mut st) = conn.prepare(
        "SELECT rule, trigger, occurrence, moment, planned, fired FROM calendar_fired WHERE home = ?1 AND planned >= ?2",
    ) else {
        return Vec::new();
    };
    let rows = st.query_map(params![home, now - rcal::FIRED_KEPT_MS], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
        ))
    });
    let Ok(rows) = rows else { return Vec::new() };
    rows.flatten()
        .filter_map(|(rule, trigger, occurrence, moment, planned, fired)| {
            Some((
                FiredMark {
                    rule,
                    trigger,
                    occurrence,
                    moment: moment_of(&moment)?,
                    planned,
                },
                fired,
            ))
        })
        .collect()
}

// ------------------------------------------------------------------ traces, the preview and Try with this event

/// An item as a reader sees it now, by its calendar and occurrence, from
/// the index; none when it is not there or the reader does not see it.
pub(crate) fn item_now(
    core: &Core,
    m: &Model,
    home: &str,
    reader: &Reader,
    surface: Surface,
    cal: &str,
    occurrence: &str,
) -> Option<CalItem> {
    let now = homesm_base::time::now_ms();
    let cals = [cal.to_owned()];
    items_as(
        core,
        m,
        home,
        reader,
        surface,
        &cals,
        now - rcal::HORIZON_BACK_MS,
        now + rcal::HORIZON_AHEAD_MS,
    )
    .into_iter()
    .find(|i| i.occurrence == occurrence)
}

/// A text field of an item for a reader: its text at their level, or
/// "(private event)" (also for an event no longer in the index).
fn field_text(item: Option<&CalItem>, field: &str) -> String {
    let t = item.and_then(|i| match field {
        "title" => i.title.clone(),
        "place" => i.place.clone(),
        "people" if i.detail >= Detail::Full => Some(i.people.join(", ")),
        "tags" if i.detail >= Detail::Full => Some(i.tags.join(", ")),
        "origin" if i.detail >= Detail::Full => i.origin.clone(),
        _ => None,
    });
    t.unwrap_or_else(|| rcal::PRIVATE_EVENT.to_owned())
}

fn fill_value(v: &mut serde_json::Value, item: Option<&CalItem>) {
    match v {
        serde_json::Value::Object(o) => {
            if let Some(r) = o
                .get("calendar_item")
                .cloned()
                .filter(|r| r.get("field").is_some())
            {
                let text = match r.get("field").and_then(serde_json::Value::as_str) {
                    Some(f) => field_text(item, f),
                    None => rcal::PRIVATE_EVENT.to_owned(),
                };
                *v = serde_json::json!({ "text": text });
                return;
            }
            for x in o.values_mut() {
                fill_value(x, item);
            }
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| fill_value(x, item)),
        _ => {}
    }
}

/// Fills in the calendar text a document's traces keep as references, at
/// a reader's level on a surface (rules.md, "Traces"): the event that
/// started a run (its title, place, calendar), the parts of a condition
/// worked out from calendar text, and the notes' `{event_title}` and
/// `{event_place}`. What the reader may not see reads "(private event)".
pub(crate) fn fill_traces(
    core: &Core,
    m: &Model,
    home: &str,
    reader: Option<&str>,
    surface: Surface,
    traces: &mut serde_json::Value,
) {
    let r = Reader {
        person: reader.map(str::to_owned),
        trusted_only: false,
    };
    let Some(list) = traces.as_array_mut() else { return };
    for t in list {
        let refd = t["trigger"]["facts"]["calendar_item"].clone();
        let item = match (refd["calendar"].as_str(), refd["occurrence"].as_str()) {
            (Some(c), Some(o)) => item_now(core, m, home, &r, surface, c, o),
            _ => None,
        };
        if refd.is_object()
            && let Some(f) = t["trigger"]["facts"].as_object_mut()
        {
            f.insert(
                "event_title".into(),
                serde_json::json!(field_text(item.as_ref(), "title")),
            );
            if item.as_ref().is_some_and(|i| i.place.is_some()) {
                f.insert(
                    "event_place".into(),
                    serde_json::json!(field_text(item.as_ref(), "place")),
                );
            }
            if let Some(c) = refd["calendar"].as_str()
                && let Some(i) = info_as(core, m, home, &r, c).filter(|i| i.level.is_some())
            {
                f.insert("event_calendar".into(), serde_json::json!(i.name));
            }
        }
        if let Some(c) = t.get_mut("condition") {
            fill_value(c, item.as_ref());
        }
        if let Some(steps) = t["steps"].as_array_mut() {
            for st in steps {
                if let Some(n) = st["note"].as_str() {
                    let n = n
                        .replace("{event_title}", &field_text(item.as_ref(), "title"))
                        .replace("{event_place}", &field_text(item.as_ref(), "place"));
                    st["note"] = serde_json::json!(n);
                }
            }
        }
    }
}

/// The API's `RuleMoments` from the engine's preview.
pub(crate) fn moments_json(
    now: i64,
    days: i64,
    list: &[(String, rcal::Planned, Option<String>)],
    more: bool,
    next: Option<&(String, rcal::Planned, Option<String>)>,
) -> serde_json::Value {
    use homesm_base::time::format_rfc3339;
    let one = |(trigger, p, title): &(String, rcal::Planned, Option<String>)| {
        let mut v = serde_json::json!({
            "trigger": trigger,
            "calendar": p.calendar,
            "occurrence": p.occurrence,
            "moment": p.moment.as_str(),
            "at": format_rfc3339(p.at),
        });
        if let Some(t) = title {
            v["title"] = serde_json::json!(t);
        }
        v
    };
    let mut v = serde_json::json!({
        "from": format_rfc3339(now),
        "to": format_rfc3339(now + days * 86_400_000),
        "moments": list.iter().map(one).collect::<Vec<_>>(),
        "more": more,
    });
    if let Some(n) = next {
        v["next"] = one(n);
    }
    v
}

/// The lower of two levels of one item: what both readers see.
fn lower(a: CalItem, b: &CalItem) -> CalItem {
    let mut i = a;
    if b.detail < i.detail {
        i.detail = b.detail;
    }
    if i.detail < Detail::Full {
        i.people.clear();
        i.tags.clear();
    }
    if i.detail < Detail::Titles {
        i.title = None;
        i.place = None;
    }
    i
}

/// Try with this event (`pretend_calendar`): a dry run of a rule as an
/// occurrence's moment would start its calendar trigger, with the item at
/// the lower of the levels of the rule's saver and the asker; an
/// occurrence the asker does not see is refused. Gives the run's id.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_with_event(
    core: &Arc<Core>,
    home: &str,
    rule: &str,
    asker: &str,
    trigger: Option<&str>,
    cal: &str,
    occurrence: &str,
    moment: homesm_rules::doc::Moment,
) -> Result<String, String> {
    let saver = lock(&core.auto)
        .changed
        .get(&(home.to_owned(), homesm_rules::DocKind::Rule, rule.to_owned()))
        .and_then(|(_, by)| by.clone());
    let item = {
        let m = lock(&core.model);
        let mine = item_now(
            core,
            &m,
            home,
            &Reader::person(asker),
            Surface::App,
            cal,
            occurrence,
        )
        .ok_or("there is no such occurrence that you see")?;
        let theirs = item_now(
            core,
            &m,
            home,
            &Reader {
                person: saver,
                trusted_only: false,
            },
            Surface::Rule,
            cal,
            occurrence,
        )
        .ok_or("the rule's saver does not see this occurrence")?;
        lower(theirs, &mine)
    };
    super::with_engine(core, home, |e, h, now| {
        e.try_with_event(h, now, rule, trigger, item, moment)
    })
}

// ------------------------------------------------------------------ what calendars tell the rules

/// Calendars of a home changed in the index: its rules plan their moments
/// again and read their calendar functions again. Fires nothing by itself.
pub fn calendars_changed(core: &Arc<Core>, home: &str, calendars: &[String]) {
    if core.is_safe_mode() {
        return;
    }
    super::with_existing(core, home, |e, h, now| e.calendars_changed(h, now, calendars));
    crate::calendar_rules::changed(core, home);
}

/// The day types of homes may have changed: their areas or kinds, a
/// holiday, the workday helpers' own days, a calendar's mark.
pub fn day_types_changed(core: &Arc<Core>, homes: &[String]) {
    // The wake-up alarms of their people follow, in the safe mode too.
    crate::helpers::alarm::homes_changed(core, homes);
    if core.is_safe_mode() {
        return;
    }
    for home in homes {
        super::with_existing(core, home, |e, h, now| e.day_types_changed(h, now));
    }
}

/// A calendar's store took a change (`added`, `changed`, `removed`): the
/// home's rules hear it, each at its reader's level, with the change's
/// cause. `item` is the event whole, as it is now (or was, removed).
pub fn store_change(
    core: &Arc<Core>,
    home: &str,
    moment: StoreMoment,
    item: &Item,
    fields: Vec<String>,
    cause: Option<Cause>,
) {
    if core.is_safe_mode() {
        return;
    }
    let readers: Vec<Reader> = {
        let a = lock(&core.auto);
        a.engine(home).map(|e| e.calendar_readers()).unwrap_or_default()
    };
    let seen: Vec<(Reader, Option<CalItem>)> = {
        let m = lock(&core.model);
        readers
            .into_iter()
            .map(|r| {
                let v = viewer(&m, home, r.person.as_deref());
                let trusted = !r.trusted_only || item.sharing.trusted;
                let it = calendar::seen(&v, Surface::Rule, item)
                    .filter(|_| trusted && !gone(&m, home, &r))
                    .map(|i| rule_item(&i));
                (r, it)
            })
            .collect()
    };
    let change = StoreChange {
        moment,
        calendar: item.calendar.clone(),
        occurrence: item.occurrence.clone(),
        seen,
        fields,
        cause,
    };
    super::with_existing(core, home, |e, h, now| e.on_calendar_change(h, now, &change));
    // The home's holiday follows an event that covers everyone.
    crate::calendar_rules::holiday_event(core, home, moment, item);
}

/// A store change a module sends for one of its calendars (`calsync`'s
/// `added`, `changed` and `removed`, feature `track`): the event as its
/// facts give it, with the calendar's sharing and the people the core keeps
/// for it, through [`store_change`] with the event's cause. Any other event
/// of a calendar, and a calendar the core does not hold, pass.
pub fn module_store_change(
    core: &Arc<Core>,
    device: &str,
    event: &str,
    data: &BTreeMap<String, homesm_base::Data>,
    cause: Option<Cause>,
) {
    use homesm_base::Data;
    let moment = match event {
        "added" => StoreMoment::Added,
        "changed" => StoreMoment::Changed,
        "removed" => StoreMoment::Removed,
        _ => return,
    };
    let Some((home, sharing, colour, kept)) = lock(&core.calendars)
        .cals
        .get(device)
        .map(|x| (x.home.clone(), x.sharing.clone(), x.colour.clone(), x.kept()))
    else {
        return;
    };
    // A calendar kept in HomeSM tells the rules itself, with the whole event.
    if kept {
        return;
    }
    let text = |k: &str| match data.get(k) {
        Some(Data::Text(t)) => Some(t.clone()),
        _ => None,
    };
    let flag = |k: &str, d: bool| match data.get(k) {
        Some(Data::Bool(b)) => *b,
        _ => d,
    };
    // An instant as a number of ms or as RFC 3339 text.
    let instant = |k: &str| match data.get(k) {
        Some(Data::Number(n)) => Some(*n as i64),
        Some(Data::Text(t)) => homesm_base::time::parse_rfc3339(t),
        _ => None,
    };
    let list = |k: &str| -> Vec<String> {
        text(k)
            .map(|t| {
                t.split(',')
                    .map(str::trim)
                    .filter(|x| !x.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let Some(ev) = text("event") else { return };
    let occurrence = text("occurrence").unwrap_or_else(|| ev.clone());
    let starts = instant("starts").unwrap_or(0);
    let ends = instant("ends").unwrap_or(starts);
    let mut c = homesm_protocol::CalendarOccurrence::new(occurrence, ev.clone(), starts, ends)
        .all_day(flag("all_day", false))
        .place(text("place"))
        .tags(list("tags"))
        .busy((!flag("busy", true)).then_some(false))
        .private(flag("private", false));
    c.title = text("text").filter(|t| !t.is_empty());
    // The people the core keeps for the event, and the origin the
    // module keeps, are in the index when the event is in its window.
    let (people, origin) = {
        let x = lock(&core.calendars);
        x.index
            .get(&home)
            .and_then(|h| h.first_of_event(device, &ev))
            .map(|o| (o.people.clone(), o.occurrence.origin.clone()))
            .unwrap_or_else(|| (sharing.people.clone(), None))
    };
    let o = calendar::Occurrence {
        calendar: device.to_owned(),
        occurrence: c,
        people,
        marks: Default::default(),
        created_by: None,
        place_zone: None,
        place_point: None,
        end_zone: None,
    };
    let mut item = calendar::item_of(&o, &sharing, colour.as_deref(), true);
    // The rule that wrote it: as the index has it, else the module's
    // `origin` fact (`rule:<id>`).
    item.origin = origin.or_else(|| {
        let t = text("origin")?;
        let id = t.strip_prefix("rule:")?;
        (!id.is_empty()).then(|| Cause {
            by: homesm_base::CauseBy::Rule,
            id: Some(id.to_owned()),
            parent: None,
        })
    });
    let fields = list("changed");
    store_change(core, &home, moment, &item, fields, cause);
}

#[cfg(test)]
mod core_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(rule: &str, planned: i64) -> FiredMark {
        FiredMark {
            rule: rule.into(),
            trigger: "t".into(),
            occurrence: "e1".into(),
            moment: homesm_rules::doc::Moment::Starts,
            planned,
        }
    }

    #[test]
    fn marks_are_on_disk_at_the_flush_in_one_transaction_and_kept_48_hours() {
        let dir = std::env::temp_dir().join(format!("homesm-marks-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let store = open_marks(&dir).unwrap();
        let mut m = MarksDb::new("p_home", store.clone());
        let now = homesm_base::time::now_ms();
        m.write(&mark("old", now - 49 * 3_600_000)).unwrap();
        m.write(&mark("piano", now - 60_000)).unwrap();
        // Another connection, as a core started again would open, reads it.
        let other = Connection::open(dir.join("state.db")).unwrap();
        // The log's frames: a commit writes one for each page it changed.
        let frames = |c: &Connection, mode: &str| -> i64 {
            c.query_row(&format!("PRAGMA wal_checkpoint({mode})"), [], |r| r.get(1))
                .unwrap()
        };
        frames(&other, "TRUNCATE");
        assert!(
            read_marks(&other, "p_home", now - 50 * 3_600_000).is_empty(),
            "nothing on disk while the engine holds the core's locks"
        );
        store.flush();
        // Two marks and the prune, all on the table's one page: one commit
        // writes it once; a commit for each would write it three times.
        assert_eq!(frames(&other, "PASSIVE"), 1, "one transaction");
        let read = read_marks(&other, "p_home", now);
        assert_eq!(read.len(), 1, "the old one was pruned");
        assert_eq!(read[0].0, mark("piano", now - 60_000));
        assert!(read_marks(&other, "p_flat", now).is_empty());
        // Within the minute no prune: a mark older than 48 hours stays until
        // the next one, the reading leaves it out.
        m.write(&mark("older", now - 50 * 3_600_000)).unwrap();
        store.flush();
        assert_eq!(read_marks(&other, "p_home", now).len(), 1);
        let all: i64 = other
            .query_row("SELECT count(*) FROM calendar_fired", [], |r| r.get(0))
            .unwrap();
        assert_eq!(all, 2);
        drop((m, store, other));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn holiday_kinds_become_day_types() {
        let mut d = homesm_holidays::Day {
            date: 0,
            id: "x".into(),
            country: "GB".into(),
            area: "GB-SCT".into(),
            kind: Kind::Public,
            who: None,
            part: None,
            names: Arc::new(BTreeMap::new()),
            note: None,
            source: None,
            off: true,
            suspended: false,
            observed_from: None,
            estimated: false,
        };
        assert_eq!(types_of_holiday(&d), Some(DayType::PublicHoliday));
        d.part = Some(homesm_holidays::Part::From(12 * 60));
        assert_eq!(types_of_holiday(&d), Some(DayType::HalfDay));
        d.part = None;
        d.kind = Kind::Optional;
        assert_eq!(types_of_holiday(&d), None);
        d.kind = Kind::School;
        assert_eq!(types_of_holiday(&d), Some(DayType::SchoolHoliday));
        d.off = false;
        assert_eq!(types_of_holiday(&d), None);
    }
}
