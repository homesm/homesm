//! People's presence and the household (docs/contracts/api.md, "People and
//! presence"; architecture.md, A38).
//!
//! Each tracked person's state is worked out from the hand and from their
//! sources (device parts with `presence`): home at once when any source sees
//! them, away once every source that knows has lost them for their leave
//! delay, the later of the hand and the sources wins, sources that know
//! nothing freeze the state as stale, and a first state is not a change.
//! The household is worked out from the residents, never set by hand except
//! for a holiday.
//!
//! Everything is kept per home of the installation, by `(home, person)`,
//! with the one home's place id (`p_home`) until several homes share an
//! installation: the settings in `home.db` (`person_presence`, `household`),
//! the state in `state.db` (`presence_state`, `household_state`). It lives
//! in the home model, under its lock, so that rules read it with the rest.
//! One task sleeps until the next timer: a pending leave, the end of sleep,
//! a stale state becoming unknown, the home confirmed empty, a holiday's
//! start or end, quiet hours beginning or ending while they make the home's
//! mode Night. Nothing polls.
//!
//! The home's mode (api.md, "The home's mode"; architecture.md, A48) is
//! worked out here too, from the household, the holiday and quiet hours,
//! each time a change is applied: a mode chosen by hand or by a rule holds
//! until the mode worked out changes, then the home follows that one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use homesm_base::time::{
    DAY, HOUR, MINUTE, format_duration, format_rfc3339, now_ms, parse_duration, parse_rfc3339,
};
use homesm_base::{Cause, CauseBy, Data, Quality};
use homesm_rules::{HomeMode, Occupancy, PresenceChange, PresenceInput, PresenceSet, Role};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, St, no_content, ok};
use crate::core::{Core, lock};
use crate::db::Dbs;
use crate::events::Topic;
use crate::model::{Model, Person, Right, ValueKey, ValueNames};

/// The home of this installation, by its place's id. Presence is kept per
/// home already, so that several homes can share one installation later.
pub const HOME: &str = "p_home";
/// Sources one person may have.
pub const MAX_SOURCES: usize = 8;
pub const DEFAULT_LEAVE_DELAY: i64 = 2 * MINUTE;
pub const MAX_LEAVE_DELAY: i64 = 30 * MINUTE;
/// A state no source has known anything about for this long becomes unknown.
pub const STALE_TO_UNKNOWN: i64 = 24 * HOUR;
/// Asleep ends by itself after this long.
pub const MAX_ASLEEP: i64 = 16 * HOUR;
/// More changes than this within an hour make a person's state unsteady.
pub const UNSTEADY: usize = 6;
/// Parts that confirm the home is empty.
pub const MAX_ACTIVITY_PARTS: usize = 20;
pub const DEFAULT_WINDOW: i64 = 10 * MINUTE;
pub const DEFAULT_AT_MOST: i64 = HOUR;
/// A holiday's days at most.
pub const MAX_HOLIDAY_DAYS: i64 = 90;
/// A page of a person's history at most.
pub const MAX_HISTORY_PAGE: usize = 500;
/// "Active now": an open event connection, or a request this recently.
pub const ACTIVE_MS: i64 = 2 * MINUTE;
/// People in a home at most (the topic carries all of them).
pub const MAX_PEOPLE: usize = 100;

/// A device part: device, part.
pub type Src = (String, String);

// ------------------------------------------------------------------ settings

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Share {
    #[default]
    Household,
    Administrators,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffBy {
    Person,
    Administrator,
}

/// A person's presence settings in one home.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub role: Role,
    pub tracking: bool,
    /// While tracking is off: who turned it off.
    pub off_by: Option<OffBy>,
    pub share: Share,
    pub sources: Vec<Src>,
    pub leave_delay: i64,
    /// Whether the person's own phone says where they are (zones.rs).
    pub own_location: bool,
    /// Whether those who see their presence see them on the map.
    pub on_map: bool,
    /// While `on_map` is off: who turned it off.
    pub map_off_by: Option<OffBy>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            role: Role::Resident,
            tracking: true,
            off_by: None,
            share: Share::Household,
            sources: Vec::new(),
            leave_delay: DEFAULT_LEAVE_DELAY,
            own_location: false,
            on_map: true,
            map_off_by: None,
        }
    }
}

fn off_str(o: OffBy) -> &'static str {
    match o {
        OffBy::Person => "person",
        OffBy::Administrator => "administrator",
    }
}

fn off_of(s: Option<&str>) -> Option<OffBy> {
    match s {
        Some("person") => Some(OffBy::Person),
        Some("administrator") => Some(OffBy::Administrator),
        _ => None,
    }
}

pub(crate) fn role_str(r: Role) -> &'static str {
    match r {
        Role::Resident => "resident",
        Role::Visitor => "visitor",
    }
}

pub(crate) fn role_of(s: &str) -> Option<Role> {
    match s {
        "resident" => Some(Role::Resident),
        "visitor" => Some(Role::Visitor),
        _ => None,
    }
}

fn parts_json(list: &[Src]) -> Json {
    json!(
        list.iter()
            .map(|(d, p)| json!({ "device": d, "part": p }))
            .collect::<Vec<_>>()
    )
}

fn parts_of(v: &Json) -> Vec<Src> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| Some((x["device"].as_str()?.to_owned(), x["part"].as_str()?.to_owned())))
        .collect()
}

impl Settings {
    /// As the API's `PresenceSettings`.
    pub fn json(&self) -> Json {
        let mut v = json!({
            "role": role_str(self.role),
            "tracking": self.tracking,
            "share": match self.share { Share::Household => "household", Share::Administrators => "administrators" },
            "sources": parts_json(&self.sources),
            "leave_delay": format_duration(self.leave_delay),
        });
        if let (false, Some(o)) = (self.tracking, self.off_by) {
            v["tracking_off_by"] = json!(off_str(o));
        }
        v["own_location"] = json!(self.own_location);
        v["on_map"] = json!(self.on_map);
        if let (false, Some(o)) = (self.on_map, self.map_off_by) {
            v["on_map_off_by"] = json!(off_str(o));
        }
        v
    }
    /// Where the person is on the map, as `person_presence.position`
    /// keeps it: none for the defaults.
    fn position_doc(&self) -> Option<String> {
        if !self.own_location && self.on_map {
            return None;
        }
        let mut v = json!({ "own": self.own_location, "map": self.on_map });
        if let (false, Some(o)) = (self.on_map, self.map_off_by) {
            v["map_off_by"] = json!(off_str(o));
        }
        Some(v.to_string())
    }
    fn with_position(mut self, doc: Option<&str>) -> Settings {
        let v: Json = doc
            .and_then(|d| serde_json::from_str(d).ok())
            .unwrap_or(Json::Null);
        self.own_location = v["own"].as_bool().unwrap_or(false);
        self.on_map = v["map"].as_bool().unwrap_or(true);
        self.map_off_by = if self.on_map {
            None
        } else {
            off_of(v["map_off_by"].as_str())
        };
        self
    }
}

/// The household's settings in one home.
#[derive(Debug, Clone, PartialEq)]
pub struct HouseholdSettings {
    /// Parts that must be quiet before the home counts as empty.
    pub parts: Vec<Src>,
    pub window: i64,
    pub at_most: i64,
    pub holiday: Option<Holiday>,
    /// Whether a calendar's event only suggests the holiday (the default),
    /// or sets it by itself from a trusted calendar.
    pub from_calendars: FromCalendars,
}

/// What a calendar's event that covers everyone who lives here does to the
/// home's holiday (api.md, "The holiday from a calendar").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FromCalendars {
    #[default]
    Suggest,
    Automatic,
}

impl FromCalendars {
    pub fn as_str(self) -> &'static str {
        match self {
            FromCalendars::Suggest => "suggest",
            FromCalendars::Automatic => "automatic",
        }
    }
}

impl Default for HouseholdSettings {
    fn default() -> Self {
        HouseholdSettings {
            parts: Vec::new(),
            window: DEFAULT_WINDOW,
            at_most: DEFAULT_AT_MOST,
            holiday: None,
            from_calendars: FromCalendars::Suggest,
        }
    }
}

impl HouseholdSettings {
    fn activity_json(&self) -> Json {
        json!({ "parts": parts_json(&self.parts), "window": format_duration(self.window), "at_most": format_duration(self.at_most) })
    }
}

/// What changes the home's mode by itself (`HomeModeSettings`), a document
/// with a format number in `home.db` (`home_mode`, by home).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeSettings {
    pub away_when_empty: bool,
    pub night_with_quiet_hours: bool,
    pub night_when_asleep: bool,
}

/// The format of the stored settings of the mode.
pub const MODE_FORMAT: i64 = 1;

impl Default for ModeSettings {
    fn default() -> Self {
        ModeSettings {
            away_when_empty: true,
            night_with_quiet_hours: true,
            night_when_asleep: true,
        }
    }
}

impl ModeSettings {
    fn json(&self) -> Json {
        serde_json::to_value(self).unwrap_or(Json::Null)
    }
    /// As stored: with its format.
    fn doc(&self) -> String {
        let mut v = self.json();
        v["format"] = json!(MODE_FORMAT);
        v.to_string()
    }
    /// Reads a stored document; one that cannot be read is the defaults.
    fn of(text: &str) -> ModeSettings {
        let Ok(Json::Object(mut o)) = serde_json::from_str::<Json>(text) else {
            return ModeSettings::default();
        };
        o.remove("format");
        serde_json::from_value(Json::Object(o)).unwrap_or_default()
    }
}

/// A holiday for the whole home, in its time zone.
#[derive(Debug, Clone, PartialEq)]
pub struct Holiday {
    pub from: Option<String>,
    pub until: String,
    pub end_on_return: bool,
    /// The calendar's event it follows, when a calendar suggested or set it.
    pub event: Option<HolidayEvent>,
}

/// The event a holiday follows: its calendar and id, and whether the
/// calendar set it by itself. Its title is read at each reader's level,
/// never kept.
#[derive(Debug, Clone)]
pub struct HolidayEvent {
    pub calendar: String,
    pub event: String,
    pub automatic: bool,
    /// The event as it was last seen whole (from the index or its store's
    /// change), to read its title at each reader's level: held in memory
    /// only, never written, and no part of a comparison.
    pub seen: Option<Arc<crate::calendar::Item>>,
}

impl PartialEq for HolidayEvent {
    fn eq(&self, o: &Self) -> bool {
        (&self.calendar, &self.event, self.automatic) == (&o.calendar, &o.event, o.automatic)
    }
}

impl Eq for HolidayEvent {}

impl Holiday {
    fn json(&self) -> Json {
        let mut v = json!({ "until": self.until, "end_on_return": self.end_on_return });
        if let Some(f) = &self.from {
            v["from"] = json!(f);
        }
        if let Some(e) = &self.event {
            v["event"] = json!({ "calendar": e.calendar, "event": e.event, "automatic": e.automatic });
        }
        v
    }
    fn of(v: &Json) -> Option<Holiday> {
        Some(Holiday {
            from: v["from"].as_str().map(str::to_owned),
            until: v["until"].as_str()?.to_owned(),
            end_on_return: v["end_on_return"].as_bool().unwrap_or(true),
            event: None,
        })
    }
    /// As stored: with the event it follows.
    fn stored(v: &Json) -> Option<Holiday> {
        let mut h = Holiday::of(v)?;
        h.event = v.get("event").and_then(|e| {
            Some(HolidayEvent {
                calendar: e["calendar"].as_str()?.to_owned(),
                event: e["event"].as_str()?.to_owned(),
                automatic: e["automatic"].as_bool().unwrap_or(false),
                seen: None,
            })
        });
        Some(h)
    }
    /// When it begins; at once without a first day.
    fn start(&self, tz: &homesm_base::tz::TimeZone) -> i64 {
        self.from
            .as_deref()
            .and_then(crate::hours::day_of)
            .map_or(i64::MIN, |d| tz.at_day_time(d, 0))
    }
    /// The end of its last day.
    fn end(&self, tz: &homesm_base::tz::TimeZone) -> i64 {
        crate::hours::day_of(&self.until).map_or(i64::MIN, |d| tz.at_day_time(d + 1, 0))
    }
    fn on(&self, tz: &homesm_base::tz::TimeZone, now: i64) -> bool {
        now >= self.start(tz) && now < self.end(tz)
    }
}

/// Sets or ends the home's holiday as a person does by hand, from a
/// calendar's event: kept in `home.db`, recorded as `presence.changed`,
/// the household and the home's mode worked out again.
pub async fn set_holiday(
    core: &Arc<Core>,
    home: &str,
    holiday: Option<Holiday>,
    by: Option<String>,
) -> Result<(), String> {
    let next = {
        let m = lock(&core.model);
        let mut next = m
            .presence
            .home(home)
            .map(|hp| hp.household.clone())
            .unwrap_or_default();
        next.holiday = holiday;
        next
    };
    let (activity, text, from_calendars, h) = (
        next.activity_json().to_string(),
        next.holiday.as_ref().map(|h| h.json().to_string()),
        next.from_calendars.as_str(),
        home.to_owned(),
    );
    core.db
        .call(move |dbs| {
            let before = snap_household(&dbs.home);
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO household (home, activity, holiday, holiday_from_calendars) VALUES (?1, ?2, ?3, ?4)",
                    params![h, activity, text, from_calendars],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, by.as_deref(), "presence.changed", "home", before)
        })
        .await?;
    let out = {
        let mut m = lock(&core.model);
        let hp = m.presence.at(home);
        hp.household.holiday = next.holiday;
        let mut out = Out::new(home);
        out.push = true;
        out
    };
    apply(core, out);
    crate::automation::calendar::day_types_changed(core, &[home.to_owned()]);
    Ok(())
}

/// The home's holiday, its setting from calendars, and its residents.
pub fn holiday_of(m: &Model, home: &str) -> (Option<Holiday>, FromCalendars) {
    match m.presence.home(home) {
        Some(hp) => (hp.household.holiday.clone(), hp.household.from_calendars),
        None => (None, FromCalendars::Suggest),
    }
}

/// Whether the home's holiday covers a local day (days since 1970): the
/// home's `vacation` day type (rules.md, "Day types").
pub fn holiday_covers(m: &Model, home: &str, tz: &homesm_base::tz::TimeZone, day: i64) -> bool {
    let Some((a, b)) = holiday_span(m, home, tz) else {
        return false;
    };
    let start = tz.at_day_time(day, 0);
    let end = tz.at_day_time(day + 1, 0);
    a < end && b > start
}

/// When the home's holiday begins and ends, if it has one.
pub fn holiday_span(m: &Model, home: &str, tz: &homesm_base::tz::TimeZone) -> Option<(i64, i64)> {
    let h = m
        .presence
        .home(home)
        .and_then(|hp| hp.household.holiday.as_ref())?;
    Some((h.start(tz), h.end(tz)))
}

// ------------------------------------------------------------------ state

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    #[default]
    Unknown,
    Home,
    Away,
}

impl Where {
    pub fn as_str(self) -> &'static str {
        match self {
            Where::Unknown => "unknown",
            Where::Home => "home",
            Where::Away => "away",
        }
    }
}

/// What decided a presence (the API's `PresenceBy`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum By {
    Manual {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person: Option<String>,
    },
    Rule {
        id: String,
    },
    Source {
        device: String,
        part: String,
    },
    /// The person's own phone said where they are (zones.rs).
    Location,
}

/// A tracked person's presence in one home, as `state.db` keeps it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PersonState {
    #[serde(default)]
    pub state: Where,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asleep_since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<By>,
    /// The sources' verdict, as last worked out.
    #[serde(default)]
    pub verdict: Where,
    /// A pending leave: when the verdict turned away while the person was home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leave_from: Option<i64>,
    /// The source that lost the person last, for the departure's entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leave_by: Option<Src>,
    /// The person's own phone lost them last.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub leave_own: bool,
    /// Since when no source knows anything, while the state is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_since: Option<i64>,
    /// The last changes between home and away, for "unsteady".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<i64>,
}

impl PersonState {
    fn unsteady(&self, now: i64) -> bool {
        self.changes.iter().filter(|t| **t > now - HOUR).count() > UNSTEADY
    }
    fn moved(&mut self, now: i64) {
        self.changes.push(now);
        if self.changes.len() > UNSTEADY + 1 {
            self.changes.remove(0);
        }
    }
    fn leaving_at(&self, delay: i64) -> Option<i64> {
        (self.state == Where::Home && self.verdict == Where::Away)
            .then_some(self.leave_from?)
            .map(|f| f + delay)
    }
    /// As the API's `Presence`; `full` for the person and administrators.
    pub fn json(&self, full: bool, now: i64, leave_delay: i64) -> Json {
        let mut v = json!({ "state": self.state.as_str() });
        if let Some(s) = self.since {
            v["since"] = json!(format_rfc3339(s));
        }
        if let Some(a) = self.asleep_since {
            v["asleep"] = json!(true);
            v["asleep_since"] = json!(format_rfc3339(a));
        }
        if full {
            if let Some(b) = &self.by {
                v["by"] = serde_json::to_value(b).unwrap_or(Json::Null);
            }
            if self.stale_since.is_some() {
                v["stale"] = json!(true);
            }
            if self.unsteady(now) {
                v["unsteady"] = json!(true);
            }
            if let Some(l) = self.leaving_at(leave_delay) {
                v["leaving"] = json!(format_rfc3339(l));
            }
        }
        v
    }
}

/// The household's state in one home, as `state.db` keeps it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HouseState {
    #[serde(default)]
    pub occupancy: Occupancy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emptying: Option<Emptying>,
    /// Whether the holiday was on when last looked at.
    #[serde(default)]
    pub holiday_on: bool,
    /// The home's mode; none until it is first worked out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeState>,
}

/// The home's mode, who chose it, and the mode worked out by itself when
/// it was last looked at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeState {
    pub mode: HomeMode,
    pub since: i64,
    /// A person by hand or a rule; none when HomeSM set it by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<By>,
    pub automatic: HomeMode,
}

impl ModeState {
    /// As the API's `HomeModeState`.
    fn json(&self) -> Json {
        let mut v = json!({ "mode": self.mode.as_str(), "since": format_rfc3339(self.since), "automatic": self.automatic.as_str() });
        if let Some(b) = &self.by {
            v["by"] = serde_json::to_value(b).unwrap_or(Json::Null);
        }
        v
    }
}

/// The last resident left, and the chosen parts are to be quiet first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Emptying {
    pub since: i64,
    /// The last departure, or the last movement since.
    pub quiet: i64,
    pub until: i64,
    /// The last one to leave.
    pub person: String,
}

impl Emptying {
    fn at(&self, window: i64) -> i64 {
        (self.quiet + window).min(self.until)
    }
}

/// Presence in one home.
#[derive(Debug, Default)]
pub struct HomePresence {
    /// Every person of the home; one without a row has the defaults.
    pub settings: BTreeMap<String, Settings>,
    /// The tracked people.
    pub state: BTreeMap<String, PersonState>,
    pub household: HouseholdSettings,
    /// What changes the home's mode by itself.
    pub mode_settings: ModeSettings,
    pub house: HouseState,
    /// The role of each person in a group, which counts in place of their
    /// own (groups.rs).
    roles: BTreeMap<String, Role>,
}

impl HomePresence {
    /// A person's settings as presence counts them: with their group's
    /// role while they are in one.
    fn settings(&self, person: &str) -> Settings {
        let mut s = self.own_settings(person);
        if let Some(r) = self.roles.get(person) {
            s.role = *r;
        }
        s
    }
    /// A person's own settings, as they set them and `home.db` keeps them.
    fn own_settings(&self, person: &str) -> Settings {
        self.settings.get(person).cloned().unwrap_or_default()
    }
}

/// Presence in every home of the installation.
#[derive(Debug, Default)]
pub struct Presence {
    pub homes: BTreeMap<String, HomePresence>,
    /// Whose source a device is: home, person.
    owners: HashMap<String, (String, String)>,
    /// In a household, the roles groups give, the same in every home.
    group_roles_all: BTreeMap<String, Role>,
    /// In a building, the roles each home's groups give, by home: kept
    /// for a home that has no presence of its own yet (a flat whose
    /// people have no presence rows, after a start), so that it never
    /// counts a guest as one who lives there.
    group_roles_by_home: BTreeMap<String, BTreeMap<String, Role>>,
}

/// Works out whose source each device is again, and marks the devices.
fn reindex(m: &mut Model) {
    m.presence.index();
    for d in m.devices.values_mut() {
        d.person = m.presence.owner_of(&d.id).map(str::to_owned);
    }
}

impl Presence {
    pub fn home(&self, home: &str) -> Option<&HomePresence> {
        self.homes.get(home)
    }
    /// The person a device is a source of, if any.
    pub fn owner_of(&self, device: &str) -> Option<&str> {
        self.owners.get(device).map(|(_, p)| p.as_str())
    }
    fn index(&mut self) {
        self.owners.clear();
        for (h, hp) in &self.homes {
            for (p, s) in &hp.settings {
                for (d, _) in &s.sources {
                    self.owners.insert(d.clone(), (h.clone(), p.clone()));
                }
            }
        }
    }
    pub(crate) fn at(&mut self, home: &str) -> &mut HomePresence {
        let roles = self
            .group_roles_by_home
            .get(home)
            .unwrap_or(&self.group_roles_all);
        self.homes.entry(home.to_owned()).or_insert_with(|| HomePresence {
            roles: roles.clone(),
            ..HomePresence::default()
        })
    }
    /// The role a person has in a home, as presence counts them: with their
    /// group's role, also in a home that has no presence of its own yet.
    pub fn role(&self, home: &str, person: &str) -> Role {
        match self.homes.get(home) {
            Some(hp) => hp.settings(person).role,
            None => self
                .group_roles_by_home
                .get(home)
                .unwrap_or(&self.group_roles_all)
                .get(person)
                .copied()
                .unwrap_or_default(),
        }
    }
    /// The roles groups give their people: `all` in every home (a
    /// household), or each home's own (a building).
    pub fn set_group_roles(
        &mut self,
        all: BTreeMap<String, Role>,
        by_home: BTreeMap<String, BTreeMap<String, Role>>,
    ) {
        for (h, hp) in self.homes.iter_mut() {
            hp.roles = by_home.get(h).cloned().unwrap_or_else(|| all.clone());
        }
        self.group_roles_all = all;
        self.group_roles_by_home = by_home;
    }
    /// The roles groups give, by home.
    pub fn group_roles(&self) -> BTreeMap<String, BTreeMap<String, Role>> {
        self.homes
            .iter()
            .map(|(h, hp)| (h.clone(), hp.roles.clone()))
            .collect()
    }
}

// ------------------------------------------------------------------ loading

/// What is read at start.
pub struct Loaded {
    settings: Vec<(String, String, Settings)>,
    households: Vec<(String, HouseholdSettings)>,
    modes: Vec<(String, ModeSettings)>,
    states: Vec<(String, String, PersonState)>,
    houses: Vec<(String, HouseState)>,
}

pub fn load(dbs: &mut Dbs) -> Result<Loaded, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let settings = {
        let mut st = dbs
            .home
            .prepare("SELECT home, person, role, tracking, tracking_off_by, share, leave_delay_ms, sources, position FROM person_presence")
            .map_err(e)?;
        st.query_map([], |r| {
            let sources: String = r.get(7)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                Settings {
                    role: role_of(&r.get::<_, String>(2)?).unwrap_or_default(),
                    tracking: r.get::<_, i64>(3)? != 0,
                    off_by: match r.get::<_, Option<String>>(4)?.as_deref() {
                        Some("person") => Some(OffBy::Person),
                        Some("administrator") => Some(OffBy::Administrator),
                        _ => None,
                    },
                    share: if r.get::<_, String>(5)? == "administrators" {
                        Share::Administrators
                    } else {
                        Share::Household
                    },
                    leave_delay: r.get::<_, i64>(6)?.clamp(0, MAX_LEAVE_DELAY),
                    sources: parts_of(&serde_json::from_str(&sources).unwrap_or(Json::Null)),
                    ..Settings::default()
                }
                .with_position(r.get::<_, Option<String>>(8)?.as_deref()),
            ))
        })
        .map_err(e)?
        .flatten()
        .collect()
    };
    let households = {
        let mut st = dbs
            .home
            .prepare("SELECT home, activity, holiday, holiday_from_calendars FROM household")
            .map_err(e)?;
        st.query_map([], |r| {
            let a: Json = serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or(Json::Null);
            let holiday: Option<String> = r.get(2)?;
            Ok((
                r.get::<_, String>(0)?,
                HouseholdSettings {
                    parts: parts_of(&a["parts"]),
                    window: a["window"]
                        .as_str()
                        .and_then(parse_duration)
                        .unwrap_or(DEFAULT_WINDOW),
                    at_most: a["at_most"]
                        .as_str()
                        .and_then(parse_duration)
                        .unwrap_or(DEFAULT_AT_MOST),
                    holiday: holiday
                        .and_then(|h| serde_json::from_str::<Json>(&h).ok())
                        .and_then(|h| Holiday::stored(&h)),
                    from_calendars: match r.get::<_, Option<String>>(3)?.as_deref() {
                        Some("automatic") => FromCalendars::Automatic,
                        _ => FromCalendars::Suggest,
                    },
                },
            ))
        })
        .map_err(e)?
        .flatten()
        .collect()
    };
    let modes = {
        let mut st = dbs.home.prepare("SELECT home, doc FROM home_mode").map_err(e)?;
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(e)?
            .flatten()
            .map(|(h, d)| (h, ModeSettings::of(&d)))
            .collect()
    };
    let mut states: Vec<(String, String, PersonState)> = {
        let mut st = dbs
            .state
            .prepare("SELECT home, person, doc FROM presence_state")
            .map_err(e)?;
        st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(e)?
        .flatten()
        .filter_map(|(h, p, d)| Some((h, p, serde_json::from_str(&d).ok()?)))
        .collect()
    };
    // Who was home before presence was worked out: kept as set by hand.
    let old: Vec<(String, bool, i64)> = {
        let mut st = dbs
            .state
            .prepare("SELECT person, home, at FROM presence")
            .map_err(e)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?)))
            .map_err(e)?
            .flatten()
            .collect()
    };
    for (person, home, at) in old {
        if !states.iter().any(|(h, p, _)| h == HOME && *p == person) {
            states.push((
                HOME.to_owned(),
                person.clone(),
                PersonState {
                    state: if home { Where::Home } else { Where::Away },
                    since: Some(at),
                    by: Some(By::Manual { person: Some(person) }),
                    ..PersonState::default()
                },
            ));
        }
    }
    if !states.is_empty() {
        let tx = dbs.state.unchecked_transaction().map_err(|e| e.to_string())?;
        for (h, p, s) in &states {
            tx.execute(
                "INSERT OR IGNORE INTO presence_state (home, person, doc) VALUES (?1, ?2, ?3)",
                params![h, p, serde_json::to_string(s).unwrap_or_default()],
            )
            .map_err(e)?;
        }
        tx.execute("DELETE FROM presence", []).map_err(e)?;
        tx.commit().map_err(e)?;
    }
    let houses: Vec<(String, HouseState)> = {
        let mut st = dbs
            .state
            .prepare("SELECT home, doc FROM household_state")
            .map_err(e)?;
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(e)?
            .flatten()
            .filter_map(|(h, d)| Some((h, serde_json::from_str(&d).ok()?)))
            .collect()
    };
    modes::seed(dbs, &houses)?;
    Ok(Loaded {
        settings,
        households,
        modes,
        states,
        houses,
    })
}

/// Puts what was read into the model, after the people are in it.
pub fn install(m: &mut Model, l: Loaded) {
    let people: Vec<String> = m.people.keys().cloned().collect();
    let hp = m.presence.at(HOME);
    for p in &people {
        hp.settings.insert(p.clone(), Settings::default());
    }
    for (h, p, s) in l.settings {
        if people.contains(&p) {
            m.presence.at(&h).settings.insert(p, s);
        }
    }
    for (h, s) in l.households {
        m.presence.at(&h).household = s;
    }
    for (h, s) in l.modes {
        m.presence.at(&h).mode_settings = s;
    }
    for (h, s) in l.houses {
        m.presence.at(&h).house = s;
    }
    for (h, p, s) in l.states {
        let hp = m.presence.at(&h);
        if hp.settings.get(&p).is_some_and(|x| x.tracking) {
            hp.state.insert(p, s);
        }
    }
    for hp in m.presence.homes.values_mut() {
        let tracked: Vec<String> = hp
            .settings
            .iter()
            .filter(|(_, s)| s.tracking)
            .map(|(p, _)| p.clone())
            .collect();
        for p in tracked {
            hp.state.entry(p).or_default();
        }
    }
    reindex(m);
}

// ------------------------------------------------------------------ what a change gives

/// Something that happened, said once the model's lock is released.
#[derive(Debug, Clone)]
enum Ev {
    Person {
        person: String,
        name: String,
        change: PresenceChange,
        by: Option<By>,
        cause: Option<Cause>,
    },
    House {
        from: Occupancy,
        to: Occupancy,
        person: Option<String>,
        change: Option<PresenceChange>,
        cause: Option<Cause>,
    },
    Holiday(bool),
    /// The home's mode changed, at `at`.
    Mode {
        from: HomeMode,
        to: HomeMode,
        cause: Option<Cause>,
        at: i64,
    },
    /// A person left a zone (`from`) and came into another (`to`), either
    /// of them none (zones.rs).
    Zone {
        person: String,
        from: Option<String>,
        to: Option<String>,
        cause: Option<Cause>,
    },
    /// Nothing rules fire on, but what they read changed.
    Other,
}

#[derive(Debug, Default)]
struct Out {
    home: String,
    evs: Vec<Ev>,
    /// People whose state to write; `None` deletes it.
    save: BTreeMap<String, Option<PersonState>>,
    house: Option<HouseState>,
    /// The holiday ended by itself or with a resident's return.
    holiday_ended: bool,
    push: bool,
}

impl Out {
    fn new(home: &str) -> Out {
        Out {
            home: home.to_owned(),
            ..Out::default()
        }
    }
    fn changed(&self) -> bool {
        self.push || !self.evs.is_empty() || !self.save.is_empty() || self.house.is_some()
    }
}

/// The cause of a change a source made: the source's module.
fn source_cause(m: &Model, device: &str) -> Option<Cause> {
    m.devices.get(device).map(|d| Cause {
        by: CauseBy::Module,
        id: Some(d.module.clone()),
        parent: None,
    })
}

fn name_of(m: &Model, person: &str) -> String {
    m.people
        .get(person)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| person.to_owned())
}

/// What said where a person is: one of their sources, or their own phone.
#[derive(Debug, Clone, PartialEq)]
enum Said {
    Part(Src),
    Own,
}

impl Said {
    fn by(&self) -> By {
        match self {
            Said::Part((device, part)) => By::Source {
                device: device.clone(),
                part: part.clone(),
            },
            Said::Own => By::Location,
        }
    }
    fn cause(&self, m: &Model, person: &str) -> Option<Cause> {
        match self {
            Said::Part((d, _)) => source_cause(m, d),
            Said::Own => Some(Cause {
                by: CauseBy::Person,
                id: Some(person.to_owned()),
                parent: None,
            }),
        }
    }
}

/// The sources' verdict for a person: home when any is home, away when none
/// is and one is away, unknown otherwise; with what decided it. A tag or a
/// phone on the network reads its `present`; a part with a place, and the
/// person's own phone while its place counts, read whether it is in the
/// home's circle (zones.rs).
fn verdict(m: &Model, home: &str, person: &str, s: &Settings, now: i64) -> (Where, Option<Said>) {
    let mut away: Option<(i64, Said)> = None;
    let mut lost = |at: i64, by: Said| {
        if away.as_ref().is_none_or(|(t, _)| at > *t) {
            away = Some((at, by));
        }
    };
    for src in &s.sources {
        let key: ValueNames = (src.0.clone(), src.1.clone(), "presence".into(), "present".into());
        if let Some(v) = m.values.get(&key) {
            if v.quality != Quality::Fresh {
                continue;
            }
            match v.data {
                Data::Bool(true) => return (Where::Home, Some(Said::Part(src.clone()))),
                Data::Bool(false) => lost(v.since, Said::Part(src.clone())),
                _ => {}
            }
            continue;
        }
        if crate::zones::fix_of(m, &src.0, &src.1, true).is_none() {
            continue;
        }
        match m.whereabouts.part_spot(&src.0, &src.1) {
            Some(sp) if sp.near == Where::Home => return (Where::Home, Some(Said::Part(src.clone()))),
            Some(sp) if sp.near == Where::Away => lost(sp.at, Said::Part(src.clone())),
            _ => {}
        }
    }
    if s.own_location
        && let Some(sp) = m.whereabouts.own_spot(home, person, now)
    {
        match sp.near {
            Where::Home => return (Where::Home, Some(Said::Own)),
            Where::Away => lost(sp.at, Said::Own),
            Where::Unknown => {}
        }
    }
    match away {
        Some((_, by)) => (Where::Away, Some(by)),
        None => (Where::Unknown, None),
    }
}

/// One person's change of presence: what it is, who made it.
struct Change<'a> {
    person: &'a str,
    by: Option<By>,
    cause: Option<Cause>,
    now: i64,
}

/// Works out the household again after a change of `change` (by `who`).
fn settle(m: &mut Model, out: &mut Out, change: Option<(PresenceChange, &Change<'_>)>) {
    let tz = m.tz_of(&out.home).clone();
    let Some(hp) = m.presence.homes.get_mut(&out.home) else {
        return;
    };
    let mut home = 0;
    let mut asleep = 0;
    for (p, st) in &hp.state {
        let s = hp.settings(p);
        if s.role == Role::Resident && s.tracking && st.state == Where::Home {
            home += 1;
            asleep += st.asleep_since.is_some() as u32;
        }
    }
    let before = hp.house.clone();
    let prev = hp.house.occupancy;
    let now = change.map_or_else(now_ms, |(_, c)| c.now);
    let left = matches!(change, Some((PresenceChange::Leaves, c))
        if hp.settings(c.person).role == Role::Resident);
    let new = if home > 0 {
        hp.house.emptying = None;
        if asleep == home {
            Occupancy::EveryoneAsleep
        } else {
            Occupancy::SomeoneHome
        }
    } else if hp.house.emptying.is_some() {
        Occupancy::SomeoneHome
    } else if prev != Occupancy::NobodyHome && left && !hp.household.parts.is_empty() {
        let Some((_, c)) = change else { return };
        hp.house.emptying = Some(Emptying {
            since: now,
            quiet: now,
            until: now + hp.household.at_most,
            person: c.person.to_owned(),
        });
        Occupancy::SomeoneHome
    } else {
        Occupancy::NobodyHome
    };
    hp.house.occupancy = new;
    // A resident's return ends a holiday that ends so.
    if let Some((PresenceChange::Arrives, c)) = change
        && hp.settings(c.person).role == Role::Resident
        && hp
            .household
            .holiday
            .as_ref()
            .is_some_and(|h| h.end_on_return && h.on(&tz, now))
    {
        hp.household.holiday = None;
        hp.house.holiday_on = false;
        out.holiday_ended = true;
        out.evs.push(Ev::Holiday(false));
    }
    if new != prev {
        out.evs.push(Ev::House {
            from: prev,
            to: new,
            person: change.map(|(_, c)| c.person.to_owned()),
            change: change.map(|(ch, _)| ch),
            cause: change.and_then(|(_, c)| c.cause.clone()),
        });
    }
    if hp.house != before {
        out.house = Some(hp.house.clone());
        out.push = true;
    }
}

/// Moves a tracked person to `to`, firing `change` unless it is a first state.
fn move_to(m: &mut Model, out: &mut Out, c: &Change<'_>, to: Where) {
    let name = name_of(m, c.person);
    let Some(hp) = m.presence.homes.get_mut(&out.home) else {
        return;
    };
    let Some(st) = hp.state.get_mut(c.person) else {
        return;
    };
    if st.state == to {
        return;
    }
    let first = st.state == Where::Unknown;
    st.state = to;
    st.since = Some(c.now);
    st.by = c.by.clone();
    st.leave_from = None;
    st.leave_by = None;
    st.leave_own = false;
    if to != Where::Home {
        st.asleep_since = None;
    }
    if !first && to != Where::Unknown {
        st.moved(c.now);
    }
    out.save.insert(c.person.to_owned(), Some(st.clone()));
    out.push = true;
    if first || to == Where::Unknown {
        out.evs.push(Ev::Other);
        settle(m, out, None);
        return;
    }
    let change = if to == Where::Home {
        PresenceChange::Arrives
    } else {
        PresenceChange::Leaves
    };
    out.evs.push(Ev::Person {
        person: c.person.to_owned(),
        name,
        change,
        by: c.by.clone(),
        cause: c.cause.clone(),
    });
    settle(m, out, Some((change, c)));
}

/// Asleep or awake; asleep makes the person home first.
fn sleep(m: &mut Model, out: &mut Out, c: &Change<'_>, asleep: bool) {
    if asleep {
        move_to(m, out, c, Where::Home);
    }
    let name = name_of(m, c.person);
    let Some(st) = m
        .presence
        .homes
        .get_mut(&out.home)
        .and_then(|hp| hp.state.get_mut(c.person))
    else {
        return;
    };
    if st.asleep_since.is_some() == asleep || st.state != Where::Home {
        return;
    }
    st.asleep_since = asleep.then_some(c.now);
    out.save.insert(c.person.to_owned(), Some(st.clone()));
    out.push = true;
    let change = if asleep {
        PresenceChange::FallsAsleep
    } else {
        PresenceChange::WakesUp
    };
    out.evs.push(Ev::Person {
        person: c.person.to_owned(),
        name,
        change,
        by: c.by.clone(),
        cause: c.cause.clone(),
    });
    settle(m, out, Some((change, c)));
}

/// The sources' verdict for a person changed, or may have.
fn follow(m: &mut Model, out: &mut Out, person: &str, now: i64) {
    let Some(hp) = m.presence.homes.get(&out.home) else {
        return;
    };
    let Some(s) = Some(hp.settings(person)).filter(|s| s.tracking) else {
        return;
    };
    let home = out.home.clone();
    let (v, src) = verdict(m, &home, person, &s, now);
    let Some(st) = m
        .presence
        .homes
        .get_mut(&out.home)
        .map(|hp| hp.state.entry(person.to_owned()).or_default())
    else {
        return;
    };
    if st.verdict == v {
        return;
    }
    st.verdict = v;
    let state = st.state;
    match v {
        Where::Home => {
            st.stale_since = None;
            st.leave_from = None;
            st.leave_by = None;
            st.leave_own = false;
        }
        Where::Away => {
            st.stale_since = None;
            if state == Where::Home {
                st.leave_from.get_or_insert(now);
                st.leave_by = match &src {
                    Some(Said::Part(x)) => Some(x.clone()),
                    _ => None,
                };
                st.leave_own = src == Some(Said::Own);
            }
        }
        Where::Unknown => {
            if state != Where::Unknown && (!s.sources.is_empty() || s.own_location) {
                st.stale_since.get_or_insert(now);
            }
        }
    }
    out.save.insert(person.to_owned(), Some(st.clone()));
    out.push = true;
    let by_src = |src: &Option<Said>| src.as_ref().map(Said::by);
    let cause = src.as_ref().and_then(|x| x.cause(m, person));
    match (v, state) {
        (Where::Home, Where::Home) | (Where::Unknown, _) => {}
        (Where::Home, _) => {
            let c = Change {
                person,
                by: by_src(&src),
                cause,
                now,
            };
            move_to(m, out, &c, Where::Home);
        }
        (Where::Away, Where::Unknown) => {
            let c = Change {
                person,
                by: by_src(&src),
                cause,
                now,
            };
            move_to(m, out, &c, Where::Away);
        }
        (Where::Away, Where::Home) if s.leave_delay == 0 => {
            let c = Change {
                person,
                by: by_src(&src),
                cause,
                now,
            };
            move_to(m, out, &c, Where::Away);
        }
        (Where::Away, _) => {}
    }
}

/// The zone a person is in now, as their latest place says: none while
/// home; `None` while no place of theirs counts (the zone stays as it was).
fn zone_now(
    m: &Model,
    home: &str,
    person: &str,
    s: &Settings,
    now: i64,
) -> Option<(Option<String>, Option<Said>)> {
    let st = m.presence.home(home)?.state.get(person)?;
    if st.state == Where::Home {
        return Some((None, None));
    }
    let mut best: Option<(i64, Option<String>, Said)> = None;
    for src in &s.sources {
        if crate::zones::fix_of(m, &src.0, &src.1, true).is_none() {
            continue;
        }
        if let Some(sp) = m.whereabouts.part_spot(&src.0, &src.1)
            && best.as_ref().is_none_or(|b| sp.at > b.0)
        {
            best = Some((sp.at, sp.zone.clone(), Said::Part(src.clone())));
        }
    }
    if s.own_location
        && let Some(sp) = m.whereabouts.own_spot(home, person, now)
        && best.as_ref().is_none_or(|b| sp.at > b.0)
    {
        best = Some((sp.at, sp.zone.clone(), Said::Own));
    }
    best.map(|(_, z, by)| (z, Some(by)))
}

/// Works out the zone of a tracked person again: a change of it, once it
/// was known, is a person leaving one zone and coming into another. Kept
/// in memory only (zones.rs).
fn follow_zone(m: &mut Model, out: &mut Out, person: &str, now: i64) {
    let home = out.home.clone();
    let Some(s) = m
        .presence
        .home(&home)
        .map(|hp| hp.settings(person))
        .filter(|s| s.tracking)
    else {
        m.whereabouts.forget_zone(&home, person);
        return;
    };
    let Some((zone, said)) = zone_now(m, &home, person, &s, now) else {
        return;
    };
    let cause = said.as_ref().and_then(|x| x.cause(m, person));
    let pz = m.whereabouts.person_zone_mut(&home, person);
    if pz.known && pz.zone == zone {
        return;
    }
    let first = !pz.known;
    let from = std::mem::replace(&mut pz.zone, zone.clone());
    pz.known = true;
    pz.since = now;
    out.push = true;
    if !first {
        out.evs.push(Ev::Zone {
            person: person.to_owned(),
            from,
            to: zone,
            cause,
        });
    }
}

/// The places of these people's sources or own phones changed (zones.rs):
/// their presence and zones are worked out again and said.
pub fn follow_places(core: &Arc<Core>, people: Vec<(String, String)>) {
    if people.is_empty() {
        return;
    }
    let now = now_ms();
    let mut outs: Vec<Out> = Vec::new();
    {
        let mut m = lock(&core.model);
        for (home, person) in people {
            let mut out = Out::new(&home);
            follow(&mut m, &mut out, &person, now);
            follow_zone(&mut m, &mut out, &person, now);
            if out.changed() {
                outs.push(out);
            }
        }
    }
    for out in outs {
        apply(core, out);
    }
}

// ------------------------------------------------------------------ changes from the core

/// Readings of `seen` came, and `changes` changed: sources and the parts
/// that confirm the home is empty are looked at.
pub fn on_readings(core: &Arc<Core>, seen: &[ValueKey], changes: &[(ValueKey, Option<Data>, Data)]) {
    let now = now_ms();
    let mut outs = Vec::new();
    {
        let mut m = lock(&core.model);
        let homes: Vec<String> = m.presence.homes.keys().cloned().collect();
        for home in homes {
            let mut out = Out::new(&home);
            let mut people: Vec<String> = Vec::new();
            for k in seen.iter().filter(|k| k.2 == "presence" && k.3 == "present") {
                if let Some((h, p)) = m.presence.owners.get(&k.0)
                    && *h == home
                    && !people.contains(p)
                {
                    people.push(p.clone());
                }
            }
            for p in people {
                follow(&mut m, &mut out, &p, now);
            }
            activity_seen(&mut m, &mut out, changes, now);
            if out.changed() {
                outs.push(out);
            }
        }
    }
    for out in outs {
        apply(core, out);
    }
}

/// Values of these devices became stale (their module stopped).
pub fn on_stale(core: &Arc<Core>, keys: &[ValueKey]) {
    on_readings(core, keys, &[]);
}

/// Movement, a door opening or closing, a player starting, among the parts
/// that confirm the home is empty, while it is being confirmed.
fn activity_seen(m: &mut Model, out: &mut Out, changes: &[(ValueKey, Option<Data>, Data)], now: i64) {
    let Some(hp) = m.presence.homes.get_mut(&out.home) else {
        return;
    };
    let Some(e) = hp.house.emptying.as_mut() else {
        return;
    };
    let moved = changes.iter().any(|(k, old, new)| {
        hp.household.parts.iter().any(|(d, p)| *d == k.0 && *p == k.1)
            && match (k.2.as_str(), k.3.as_str()) {
                ("occupancy", "occupied") => *new == Data::Bool(true),
                ("contact", _) => old.is_some(),
                ("media_playback", "state") => *new == Data::Text("playing".into()),
                _ => false,
            }
    });
    if moved {
        e.quiet = now;
        out.house = Some(hp.house.clone());
        out.push = true;
    }
}

/// What a person, an administrator, a tool or a rule sets by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Set {
    Home,
    Away,
    Asleep,
    Awake,
}

impl From<PresenceSet> for Set {
    fn from(s: PresenceSet) -> Set {
        match s {
            PresenceSet::Home => Set::Home,
            PresenceSet::Away => Set::Away,
            PresenceSet::Asleep => Set::Asleep,
            PresenceSet::Awake => Set::Awake,
        }
    }
}

pub fn presence_off(name: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "presence_off",
        format!("{name}'s presence is not followed: their tracking is off"),
    )
}

/// Sets a person's presence by hand. Answers whether anything changed.
pub fn set(
    core: &Arc<Core>,
    home: &str,
    person: &str,
    what: Set,
    by: By,
    cause: Cause,
) -> Result<bool, ApiError> {
    let now = now_ms();
    let out = {
        let mut m = lock(&core.model);
        let name = m
            .people
            .get(person)
            .map(|p| p.name.clone())
            .ok_or_else(|| ApiError::not_found("person"))?;
        let hp = m.presence.at(home);
        if !hp.settings(person).tracking {
            return Err(presence_off(&name));
        }
        let st = hp.state.entry(person.to_owned()).or_default();
        // The hand knows: nothing is stale, and no leave is pending.
        let (was_stale, was_leaving) = (st.stale_since.take().is_some(), st.leave_from.is_some());
        if matches!(what, Set::Home | Set::Asleep) {
            st.leave_from = None;
            st.leave_by = None;
        }
        let mut out = Out::new(home);
        if was_stale || (was_leaving && matches!(what, Set::Home | Set::Asleep)) {
            out.save.insert(person.to_owned(), Some(st.clone()));
            out.push = true;
        }
        let c = Change {
            person,
            by: Some(by),
            cause: Some(cause),
            now,
        };
        match what {
            Set::Home => move_to(&mut m, &mut out, &c, Where::Home),
            Set::Away => move_to(&mut m, &mut out, &c, Where::Away),
            Set::Asleep => sleep(&mut m, &mut out, &c, true),
            Set::Awake => sleep(&mut m, &mut out, &c, false),
        }
        out
    };
    let changed = out.changed();
    if changed {
        apply(core, out);
    }
    Ok(changed)
}

/// A rule's or routine's step marks people (`Output::Presence`), one at a time.
pub fn from_rule(core: &Arc<Core>, home: &str, people: &[String], what: PresenceSet, cause: Cause) {
    let by = By::Rule {
        id: cause.id.clone().unwrap_or_default(),
    };
    for p in people {
        if let Err(e) = set(core, home, p, what.into(), by.clone(), cause.clone()) {
            tracing::debug!("a rule's presence step for {p}: {}", e.message);
        }
    }
}

// ------------------------------------------------------------------ the home's mode

/// The mode a home works out by itself at `now`: Holiday while it is on
/// holiday; Away while nobody who lives here is home (one of them known);
/// Night while someone is home and everyone at home is asleep, or during
/// quiet hours; Home otherwise, as its settings allow.
pub fn own_mode(m: &Model, home: &str, now: i64) -> HomeMode {
    let h = household(m, home);
    let s = m
        .presence
        .home(home)
        .map(|hp| hp.mode_settings)
        .unwrap_or_default();
    if h.on_holiday {
        HomeMode::Holiday
    } else if s.away_when_empty && h.residents_known > 0 && h.occupancy == Occupancy::NobodyHome {
        HomeMode::Away
    } else if (s.night_when_asleep && h.occupancy == Occupancy::EveryoneAsleep)
        || (s.night_with_quiet_hours && m.quiet.hours(home).is_some_and(|q| q.on_at(m.tz_of(home), now)))
    {
        HomeMode::Night
    } else {
        HomeMode::Home
    }
}

/// Whether the mode worked out by itself is not the one last looked at.
fn mode_due(m: &Model, home: &str, now: i64) -> bool {
    let Some(hp) = m.presence.home(home) else {
        return false;
    };
    hp.house
        .mode
        .as_ref()
        .is_none_or(|s| s.automatic != own_mode(m, home, now))
}

/// Works out the home's mode again: when the mode worked out by itself
/// changed, the home follows it; a first mode is not a change.
fn follow_mode(m: &mut Model, out: &mut Out, now: i64) {
    let own = own_mode(m, &out.home, now);
    let Some(hp) = m.presence.homes.get_mut(&out.home) else {
        return;
    };
    match hp.house.mode.as_mut() {
        None => {
            hp.house.mode = Some(ModeState {
                mode: own,
                since: now,
                by: None,
                automatic: own,
            });
        }
        Some(st) if st.automatic != own => {
            st.automatic = own;
            if st.mode != own {
                out.evs.push(Ev::Mode {
                    from: st.mode,
                    to: own,
                    cause: None,
                    at: now,
                });
                st.mode = own;
                st.since = now;
                st.by = None;
            }
        }
        Some(_) => return,
    }
    out.house = Some(hp.house.clone());
    out.push = true;
}

/// Chooses the home's mode by hand or from a rule: Home, Away or Night. It
/// holds until the mode worked out by itself changes. Refused while the
/// home is on holiday; answers whether it changed.
pub fn set_mode(
    core: &Arc<Core>,
    home: &str,
    mode: HomeMode,
    by: By,
    cause: Cause,
) -> Result<bool, ApiError> {
    if mode == HomeMode::Holiday {
        return Err(ApiError::invalid(
            "/mode",
            "a holiday is set with its days: PATCH /presence with holiday",
        ));
    }
    let now = now_ms();
    let out = {
        let mut m = lock(&core.model);
        let mut out = Out::new(home);
        follow_mode(&mut m, &mut out, now);
        let hp = m.presence.at(home);
        if hp.house.holiday_on {
            return Err(ApiError::conflict(
                "the home is on holiday: end the holiday first",
            ));
        }
        let Some(st) = hp.house.mode.as_mut() else {
            return Ok(false);
        };
        if st.mode != mode {
            out.evs.push(Ev::Mode {
                from: st.mode,
                to: mode,
                cause: Some(cause),
                at: now,
            });
            st.mode = mode;
            st.since = now;
            st.by = Some(by);
            out.house = Some(hp.house.clone());
            out.push = true;
        }
        out
    };
    let changed = out
        .evs
        .iter()
        .any(|e| matches!(e, Ev::Mode { cause: Some(_), .. }));
    if out.changed() {
        apply(core, out);
    }
    Ok(changed)
}

/// A rule's or routine's step sets the home's mode (`Output::SetHomeMode`).
pub fn mode_from_rule(core: &Arc<Core>, home: &str, mode: HomeMode, cause: Cause) {
    let by = By::Rule {
        id: cause.id.clone().unwrap_or_default(),
    };
    if let Err(e) = set_mode(core, home, mode, by, cause) {
        tracing::debug!("a rule's step for the home's mode: {}", e.message);
    }
}

/// Something the home's mode is worked out from changed outside presence
/// (quiet hours, their settings, the time zone): the timer task looks again.
pub fn mode_inputs_changed(core: &Core) {
    core.presence_wake.notify_one();
}

// ------------------------------------------------------------------ timers

/// When the next timer of presence is due.
fn next_at(m: &Model) -> Option<i64> {
    let mut next: Option<i64> = None;
    let mut at = |t: i64| next = Some(next.map_or(t, |n| n.min(t)));
    for (home, hp) in &m.presence.homes {
        let tz = m.tz_of(home);
        for (p, st) in &hp.state {
            let delay = hp.settings(p).leave_delay;
            if let Some(l) = st.leaving_at(delay) {
                at(l);
            }
            if let Some(a) = st.asleep_since {
                at(a + MAX_ASLEEP);
            }
            if let Some(s) = st.stale_since {
                at(s + STALE_TO_UNKNOWN);
            }
        }
        if let Some(e) = &hp.house.emptying {
            at(e.at(hp.household.window));
        }
        if let Some(h) = &hp.household.holiday {
            let now = now_ms();
            for t in [h.start(tz), h.end(tz)] {
                if t > now {
                    at(t);
                }
            }
        }
        // Quiet hours beginning or ending, while they make the home's mode Night.
        if hp.mode_settings.night_with_quiet_hours
            && let Some(t) = m.quiet.hours(home).and_then(|q| q.next_change(tz, now_ms()))
        {
            at(t);
        }
    }
    next
}

/// The first timer that is due, applied; `None` when none is.
fn tick_one(m: &mut Model, now: i64) -> Option<Out> {
    let homes: Vec<String> = m.presence.homes.keys().cloned().collect();
    for home in homes {
        let tz = m.tz_of(&home).clone();
        let mut out = Out::new(&home);
        let hp = m.presence.homes.get(&home)?;
        // A holiday that began or ended.
        let on = hp.household.holiday.as_ref().is_some_and(|h| h.on(&tz, now));
        let ended = hp.household.holiday.as_ref().is_some_and(|h| h.end(&tz) <= now);
        if on != hp.house.holiday_on || ended {
            let hp = m.presence.at(&home);
            hp.house.holiday_on = on;
            if ended {
                hp.household.holiday = None;
                out.holiday_ended = true;
            }
            out.house = Some(hp.house.clone());
            out.evs.push(Ev::Holiday(on));
            return Some(out);
        }
        // The home confirmed empty.
        if let Some(e) = hp.house.emptying.clone()
            && e.at(hp.household.window) <= now
        {
            let hp = m.presence.at(&home);
            hp.house.emptying = None;
            let from = hp.house.occupancy;
            hp.house.occupancy = Occupancy::NobodyHome;
            if from != Occupancy::NobodyHome {
                out.evs.push(Ev::House {
                    from,
                    to: Occupancy::NobodyHome,
                    person: Some(e.person.clone()),
                    change: Some(PresenceChange::Leaves),
                    cause: None,
                });
            }
            out.house = Some(hp.house.clone());
            out.push = true;
            return Some(out);
        }
        for (p, st) in &hp.state {
            let s = hp.settings(p);
            if st.leaving_at(s.leave_delay).is_some_and(|l| l <= now) {
                let p = p.clone();
                let said = if st.leave_own {
                    Some(Said::Own)
                } else {
                    st.leave_by.clone().map(Said::Part)
                };
                let cause = said.as_ref().and_then(|x| x.cause(m, &p));
                let c = Change {
                    person: &p,
                    by: said.as_ref().map(Said::by),
                    cause,
                    now,
                };
                move_to(m, &mut out, &c, Where::Away);
                return Some(out);
            }
            if st.asleep_since.is_some_and(|a| a + MAX_ASLEEP <= now) {
                let p = p.clone();
                let c = Change {
                    person: &p,
                    by: None,
                    cause: None,
                    now,
                };
                sleep(m, &mut out, &c, false);
                return Some(out);
            }
            if st.stale_since.is_some_and(|s| s + STALE_TO_UNKNOWN <= now) {
                let p = p.clone();
                if let Some(st) = m.presence.at(&home).state.get_mut(&p) {
                    st.stale_since = None;
                }
                let c = Change {
                    person: &p,
                    by: None,
                    cause: None,
                    now,
                };
                move_to(m, &mut out, &c, Where::Unknown);
                return Some(out);
            }
        }
        // The mode worked out by itself changed (quiet hours began or ended,
        // their settings or the time zone changed, or the core started).
        if mode_due(m, &home, now) {
            follow_mode(m, &mut out, now);
            return Some(out);
        }
    }
    None
}

/// Whether the task below has something to work out now: for the maker of a
/// demo's home, which moves the clock.
pub(crate) fn due(core: &Core) -> bool {
    next_at(&lock(&core.model)).is_some_and(|t| t <= now_ms())
}

/// Starts the task that sleeps until the next timer of presence.
pub fn start(core: &Arc<Core>) {
    let core = core.clone();
    tokio::spawn(async move {
        loop {
            // One change at a time, each said before the next is worked out.
            for _ in 0..1000 {
                let out = tick_one(&mut lock(&core.model), now_ms());
                match out {
                    Some(out) => apply(&core, out),
                    None => break,
                }
            }
            let next = next_at(&lock(&core.model));
            let wait = next.map(|t| (t - now_ms()).clamp(0, 30 * DAY) as u64);
            tokio::select! {
                _ = core.presence_wake.notified() => {}
                _ = tokio::time::sleep(std::time::Duration::from_millis(wait.unwrap_or(u64::MAX / 4))), if wait.is_some() => {}
                _ = core.stop.notified() => return,
            }
        }
    });
}

// ------------------------------------------------------------------ saying it

fn change_text(name: &str, c: PresenceChange) -> String {
    match c {
        PresenceChange::Arrives => format!("{name} arrived home"),
        PresenceChange::Leaves => format!("{name} left home"),
        PresenceChange::FallsAsleep => format!("{name} went to sleep"),
        PresenceChange::WakesUp => format!("{name} woke up"),
    }
}

/// Writes, records and says what a change gave; the home's mode is worked
/// out again first.
fn apply(core: &Arc<Core>, mut out: Out) {
    {
        let mut m = lock(&core.model);
        let now = now_ms();
        follow_mode(&mut m, &mut out, now);
        // Coming home or leaving changes a person's zone too.
        let people: Vec<String> = m
            .presence
            .home(&out.home)
            .map(|hp| hp.state.keys().cloned().collect())
            .unwrap_or_default();
        for p in people {
            follow_zone(&mut m, &mut out, &p, now);
        }
    }
    let home = out.home.clone();
    let rows: Vec<(String, Option<String>)> = out
        .save
        .iter()
        .map(|(p, s)| {
            (
                p.clone(),
                s.as_ref().map(|s| serde_json::to_string(s).unwrap_or_default()),
            )
        })
        .collect();
    let house = out
        .house
        .as_ref()
        .map(|h| serde_json::to_string(h).unwrap_or_default());
    let h2 = home.clone();
    if !rows.is_empty() || house.is_some() {
        core.db.post(move |dbs| {
            for (p, doc) in rows {
                let _ = match doc {
                    Some(d) => dbs.state.execute(
                        "INSERT OR REPLACE INTO presence_state (home, person, doc) VALUES (?1, ?2, ?3)",
                        params![h2, p, d],
                    ),
                    None => dbs.state.execute(
                        "DELETE FROM presence_state WHERE home = ?1 AND person = ?2",
                        params![h2, p],
                    ),
                };
            }
            if let Some(d) = house {
                let _ = dbs.state.execute(
                    "INSERT OR REPLACE INTO household_state (home, doc) VALUES (?1, ?2)",
                    params![h2, d],
                );
            }
        });
    }
    if out.holiday_ended {
        let h2 = home.clone();
        core.db.post(move |dbs| {
            let _ = dbs
                .home
                .execute("UPDATE household SET holiday = NULL WHERE home = ?1", params![h2]);
        });
    }
    for ev in &out.evs {
        match ev {
            Ev::Person {
                person,
                name,
                change,
                by,
                cause,
            } => {
                let (device, part) = match by {
                    Some(By::Source { device, part }) => (Some(device.as_str()), Some(part.as_str())),
                    _ => (None, None),
                };
                let data = match change {
                    PresenceChange::Arrives => json!({ "person": person, "home": true, "place": home }),
                    PresenceChange::Leaves => json!({ "person": person, "home": false, "place": home }),
                    PresenceChange::FallsAsleep => json!({ "person": person, "asleep": true, "place": home }),
                    PresenceChange::WakesUp => json!({ "person": person, "asleep": false, "place": home }),
                };
                core.activity_in(
                    &home,
                    "person",
                    device,
                    part,
                    None,
                    None,
                    Some(&data),
                    None,
                    cause.as_ref(),
                    Some(change_text(name, *change)),
                );
                crate::automation::presence(
                    core,
                    &home,
                    &PresenceInput::Person {
                        person: person.clone(),
                        change: *change,
                        zone: None,
                        cause: cause.clone(),
                    },
                );
            }
            // Never in the activity log: where someone goes is theirs.
            Ev::Zone {
                person,
                from,
                to,
                cause,
            } => {
                for (change, zone) in [(PresenceChange::Leaves, from), (PresenceChange::Arrives, to)] {
                    let Some(zone) = zone.clone() else { continue };
                    crate::automation::presence(
                        core,
                        &home,
                        &PresenceInput::Person {
                            person: person.clone(),
                            change,
                            zone: Some(zone),
                            cause: cause.clone(),
                        },
                    );
                }
            }
            Ev::House {
                from,
                to,
                person,
                change,
                cause,
            } => {
                let text = match to {
                    Occupancy::NobodyHome => "the home is empty",
                    Occupancy::EveryoneAsleep => "everyone at home is asleep",
                    Occupancy::SomeoneHome => "someone is home",
                };
                core.activity_in(
                    &home,
                    "presence",
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({ "occupancy": to.as_str(), "place": home })),
                    None,
                    cause.as_ref(),
                    Some(text.into()),
                );
                let input = match change {
                    Some(c) => PresenceInput::Household {
                        from: *from,
                        to: *to,
                        person: person.clone(),
                        change: *c,
                        cause: cause.clone(),
                    },
                    None => PresenceInput::Other,
                };
                crate::automation::presence(core, &home, &input);
            }
            Ev::Holiday(on) => {
                core.activity_in(
                    &home,
                    "presence",
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({ "holiday": on, "place": home })),
                    None,
                    None,
                    Some(
                        if *on {
                            "the holiday began"
                        } else {
                            "the holiday ended"
                        }
                        .into(),
                    ),
                );
                crate::automation::presence(core, &home, &PresenceInput::Other);
            }
            Ev::Mode { from, to, cause, at } => {
                // Kept for the energy's usual (modes.rs).
                modes::write(core, &home, *at, *to);
                core.activity_in(
                    &home,
                    "presence",
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({ "home_mode": to.as_str(), "place": home })),
                    None,
                    cause.as_ref(),
                    Some(format!("the home's mode is now {}", to.as_str())),
                );
                crate::automation::presence(
                    core,
                    &home,
                    &PresenceInput::HomeMode {
                        from: *from,
                        to: *to,
                        cause: cause.clone(),
                    },
                );
            }
            Ev::Other => crate::automation::presence(core, &home, &PresenceInput::Other),
        }
    }
    core.bus.send(Topic::Presence { home: home.clone() }, Json::Null);
    crate::zones::map_changed(core, &home);
    core.presence_wake.notify_one();
}

// ------------------------------------------------------------------ who sees what

/// How much of a person's presence the asker sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// The person themselves and administrators.
    Full,
    /// Others who live here, while the person shares it.
    Brief,
    No,
}

/// The asker's view of `target`'s presence in `home`.
pub fn seen(m: &Model, home: &str, asker: &Principal, target: &str) -> Seen {
    if asker.person == target || asker.is_admin() {
        return Seen::Full;
    }
    let Some(hp) = m.presence.home(home) else {
        return Seen::No;
    };
    let me = hp.settings(&asker.person);
    let them = hp.settings(target);
    if me.role == Role::Resident && them.tracking && them.share == Share::Household {
        Seen::Brief
    } else {
        Seen::No
    }
}

/// Whether a person lives in a home, as presence counts them: with their
/// group's role, also in a home that has no presence of its own yet
/// ([`Presence::role`]).
pub fn lives_here(m: &Model, home: &str, person: &str) -> bool {
    m.presence.role(home, person) == Role::Resident
}

/// Whether the asker sees the household: administrators and residents,
/// as their groups say also where the home has no presence of its own yet.
pub fn sees_household(m: &Model, home: &str, asker: &Principal) -> bool {
    asker.is_admin() || m.presence.role(home, &asker.person) == Role::Resident
}

/// A person's presence as the asker may see it; `None` when not tracked or
/// not seen.
pub fn presence_json(m: &Model, home: &str, person: &str, seen: Seen) -> Option<Json> {
    if seen == Seen::No {
        return None;
    }
    let hp = m.presence.home(home)?;
    let s = Some(hp.settings(person)).filter(|s| s.tracking)?;
    let st = hp.state.get(person)?;
    let mut v = st.json(seen == Seen::Full, now_ms(), s.leave_delay);
    if let Some(pz) = m.whereabouts.person_zone(home, person)
        && let Some(z) = pz.zone.as_ref().filter(|_| st.state != Where::Home)
    {
        v["zone"] = json!(z);
        v["zone_since"] = json!(format_rfc3339(pz.since));
    }
    Some(v)
}

/// The colour of a person's avatar: theirs, or one from the id.
pub fn colour(p: &Person) -> String {
    const COLOURS: [&str; 12] = [
        "green", "teal", "blue", "indigo", "violet", "pink", "red", "orange", "amber", "olive", "brown",
        "slate",
    ];
    if let Some(c) = &p.colour {
        return c.clone();
    }
    let h =
        p.id.bytes()
            .fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    COLOURS[(h % 12) as usize].to_owned()
}

pub fn is_colour(c: &str) -> bool {
    matches!(
        c,
        "green"
            | "teal"
            | "blue"
            | "indigo"
            | "violet"
            | "pink"
            | "red"
            | "orange"
            | "amber"
            | "olive"
            | "brown"
            | "slate"
    )
}

/// Who a person is, for whoever may learn their name: `id`, `name`,
/// `kids_name` (what the children call them, when set), `colour` and
/// `picture`; never where they are.
pub fn named_json(m: &Model, p: &Person) -> Json {
    let mut v = json!({ "id": p.id, "name": p.name, "colour": colour(p) });
    if let Some(k) = &p.kids_name {
        v["kids_name"] = json!(k);
    }
    if let Some(pic) = crate::pictures::version(m, &p.id) {
        v["picture"] = json!(pic);
    }
    v
}

/// A person as the API's `Person`, as the asker sees them; `None` when the
/// asker does not see them at all.
pub fn person_json(m: &Model, p: &Person, home: &str, seen: Seen, active: Option<Json>) -> Option<Json> {
    let presence = presence_json(m, home, &p.id, seen);
    let mut v = named_json(m, p);
    match seen {
        Seen::No => return None,
        Seen::Brief if presence.is_none() => return None,
        Seen::Brief => {}
        Seen::Full => {
            let s = m
                .presence
                .home(home)
                .map(|hp| hp.settings(&p.id))
                .unwrap_or_default();
            v["sign_in"] = json!(p.user.is_some());
            if let Some(u) = &p.user {
                v["user"] = json!(u);
            }
            // What the person may do, with their group's; their own rights,
            // in a building the membership's in this home.
            let effective = crate::building::rights_in(m, p, home).unwrap_or_default();
            let own = if m.building.on {
                m.building
                    .membership(home, &p.id)
                    .map_or_else(|| effective.clone(), |x| x.own.clone())
            } else {
                p.own.clone()
            };
            v["rights"] = json!(own);
            v["effective"] = json!(effective);
            let groups = m.groups.ids_of(&crate::groups::scope(m, home), &p.id);
            if !groups.is_empty() {
                v["groups"] = json!(groups);
            }
            let inst = m.building.installation(&p.id);
            if m.building.on && inst > Right::None {
                v["installation"] = json!(inst);
            }
            v["second_step_set"] = json!(p.second_step);
            v["role"] = json!(role_str(m.presence.role(home, &p.id)));
            v["tracking"] = json!(s.tracking);
            if let Some(a) = active {
                v["active"] = a;
            }
        }
    }
    if let Some(pr) = presence {
        match pr["state"].as_str() {
            Some("home") => v["home"] = json!(true),
            Some("away") => v["home"] = json!(false),
            _ => {}
        }
        v["presence"] = pr;
    }
    Some(v)
}

/// The rules' view of a person.
pub fn info(m: &Model, home: &str, person: &str) -> Option<homesm_rules::PersonInfo> {
    let p = m.people.get(person)?;
    let hp = m.presence.home(home);
    let s = hp.map(|hp| hp.settings(person)).unwrap_or_default();
    let st = hp.and_then(|hp| hp.state.get(person)).filter(|_| s.tracking);
    Some(homesm_rules::PersonInfo {
        id: p.id.clone(),
        name: p.name.clone(),
        home: st.and_then(|st| match st.state {
            Where::Home => Some(true),
            Where::Away => Some(false),
            Where::Unknown => None,
        }),
        asleep: st.is_some_and(|st| st.asleep_since.is_some()),
        // Its group's role also in a home with no presence of its own yet.
        role: m.presence.role(home, person),
        tracked: s.tracking,
        signs_in: p.user.is_some(),
        zone: st
            .filter(|st| st.state == Where::Away)
            .and_then(|_| m.whereabouts.person_zone(home, person))
            .and_then(|pz| pz.zone.clone()),
    })
}

/// The rules' view of the household.
pub fn household(m: &Model, home: &str) -> homesm_rules::Household {
    let mut h = homesm_rules::Household::default();
    let Some(hp) = m.presence.home(home) else { return h };
    for (p, st) in &hp.state {
        let s = hp.settings(p);
        if !s.tracking {
            continue;
        }
        match (s.role, st.state) {
            (Role::Resident, Where::Home) => {
                h.residents_known += 1;
                h.residents_home += 1;
            }
            (Role::Resident, Where::Away) => h.residents_known += 1,
            (Role::Visitor, Where::Home) => h.visitors_home += 1,
            _ => {}
        }
    }
    h.occupancy = hp.house.occupancy;
    h.on_holiday = hp.house.holiday_on;
    h.home_mode = hp.house.mode.as_ref().map_or_else(|| h.own_mode(), |s| s.mode);
    h
}

/// The household and the people as the asker may see them (`Household`).
pub fn household_json(m: &Model, home: &str, asker: &Principal) -> Json {
    let mut people = Vec::new();
    if let Some(hp) = m.presence.home(home) {
        for (id, p) in &m.people {
            let s = hp.settings(id);
            // In a building, a home's people are its members.
            let member = !m.building.on || m.building.membership(home, id).is_some();
            if !s.tracking || !member || people.len() >= MAX_PEOPLE {
                continue;
            }
            let seen = seen(m, home, asker, id);
            if let Some(pr) = presence_json(m, home, id, seen) {
                people.push(json!({ "id": id, "name": p.name, "colour": colour(p), "role": role_str(s.role), "presence": pr }));
            }
        }
    }
    let mut v = json!({ "people": people });
    if !sees_household(m, home, asker) {
        return v;
    }
    let h = household(m, home);
    v["occupancy"] = json!(h.occupancy.as_str());
    v["residents_home"] = json!(h.residents_home);
    v["residents_known"] = json!(h.residents_known);
    v["visitors_home"] = json!(h.visitors_home);
    if let Some(hp) = m.presence.home(home) {
        if let Some(e) = &hp.house.emptying {
            v["emptying"] = json!({
                "since": format_rfc3339(e.since),
                "at": format_rfc3339(e.at(hp.household.window)),
                "until": format_rfc3339(e.until),
            });
        }
        if let Some(hol) = &hp.household.holiday {
            v["holiday"] = hol.json();
            // Its event only to who sees its calendar: the ids at busy, the
            // title at titles; the title is read now, never kept.
            v["holiday"].as_object_mut().map(|o| o.remove("event"));
            if let Some(e) = &hol.event
                && let Some(seen) = crate::calendar_rules::holiday_event_json(m, home, Some(&asker.person), e)
            {
                v["holiday"]["event"] = seen;
            }
        }
        if let Some(st) = &hp.house.mode {
            v["home_mode"] = st.json();
        }
        if asker.is_admin() || asker.rights.home >= Right::Configure {
            v["activity"] = hp.household.activity_json();
            v["home_mode_settings"] = hp.mode_settings.json();
            v["holiday_from_calendars"] = json!(hp.household.from_calendars.as_str());
        }
    }
    v
}

/// Whether the person uses HomeSM now, and when they last did (`Active`).
pub fn active_json(core: &Core, person: &str) -> Json {
    let now = now_ms();
    let last = lock(&core.tokens)
        .values()
        .filter(|t| t.person == person && (t.kind == "signed_in_device" || t.kind == crate::app_link::KIND))
        .filter_map(|t| t.last_used)
        .max();
    // In a demo nobody signs in: a person was there as its story tells it.
    let last = core.demo.as_ref().map_or(last, |d| d.last_act(person));
    let open = core.events_open.of(person) > 0;
    let mut v = json!({ "now": open || last.is_some_and(|l| now - l < ACTIVE_MS) });
    if let Some(l) = last {
        v["last"] = json!(format_rfc3339(l));
    }
    v
}

// ------------------------------------------------------------------ people coming and going

/// A person was added: their settings in the home (`visitor` when their
/// rights have hours), written when they differ from the defaults.
pub fn person_added(core: &Arc<Core>, home: &str, person: &str, visitor: bool) {
    let s = Settings {
        role: if visitor { Role::Visitor } else { Role::Resident },
        ..Settings::default()
    };
    {
        let mut m = lock(&core.model);
        let hp = m.presence.at(home);
        hp.settings.insert(person.to_owned(), s.clone());
        hp.state.insert(person.to_owned(), PersonState::default());
    }
    if visitor {
        let (p, h) = (person.to_owned(), home.to_owned());
        core.db.post(move |dbs| {
            let _ = write_settings(&dbs.home, &h, &p, &s);
        });
    }
}

/// A person was removed: their presence goes, and their history with it.
pub fn person_removed(core: &Arc<Core>, person: &str) {
    let mut outs = Vec::new();
    {
        let mut m = lock(&core.model);
        let homes: Vec<String> = m.presence.homes.keys().cloned().collect();
        for home in homes {
            let hp = m.presence.at(&home);
            let had = hp.settings.remove(person).is_some();
            hp.state.remove(person);
            if had {
                let mut out = Out::new(&home);
                out.save.insert(person.to_owned(), None);
                settle(&mut m, &mut out, None);
                outs.push(out);
            }
        }
        reindex(&mut m);
    }
    lock(&core.history).forget_person(person);
    lock(&core.model).whereabouts.forget_person(person);
    let p = person.to_owned();
    core.db.post(move |dbs| {
        if let Err(e) = delete_history(dbs, &p) {
            tracing::warn!("deleting the presence history of {p}: {e}");
        }
    });
    for out in outs {
        apply(core, out);
    }
}

/// The roles groups give changed in `homes`: their households are worked
/// out again, and their pages and rules told.
pub fn roles_changed(core: &Arc<Core>, homes: &[String]) {
    let mut outs = Vec::new();
    {
        let mut m = lock(&core.model);
        for home in homes {
            let mut out = Out::new(home);
            settle(&mut m, &mut out, None);
            out.push = true;
            out.evs.push(Ev::Other);
            outs.push(out);
        }
    }
    for out in outs {
        apply(core, out);
    }
}

/// A person left one home (a membership ended): their presence there goes.
pub fn left_home(core: &Arc<Core>, home: &str, person: &str) {
    let out = {
        let mut m = lock(&core.model);
        m.whereabouts.forget_zone(home, person);
        let hp = m.presence.at(home);
        let had = hp.settings.remove(person).is_some() | hp.state.remove(person).is_some();
        let out = had.then(|| {
            let mut out = Out::new(home);
            out.save.insert(person.to_owned(), None);
            settle(&mut m, &mut out, None);
            out
        });
        reindex(&mut m);
        out
    };
    if let Some(out) = out {
        apply(core, out);
    }
}

// ------------------------------------------------------------------ storage of settings

pub fn write_settings(
    home_db: &rusqlite::Connection,
    home: &str,
    person: &str,
    s: &Settings,
) -> Result<(), String> {
    home_db
        .execute(
            "INSERT OR REPLACE INTO person_presence (home, person, role, tracking, tracking_off_by, share, leave_delay_ms, sources, position)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                home,
                person,
                role_str(s.role),
                s.tracking as i64,
                s.off_by.filter(|_| !s.tracking).map(|o| match o {
                    OffBy::Person => "person",
                    OffBy::Administrator => "administrator",
                }),
                match s.share {
                    Share::Household => "household",
                    Share::Administrators => "administrators",
                },
                s.leave_delay,
                parts_json(&s.sources).to_string(),
                s.position_doc(),
            ],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// A person's presence settings as one version (`change.schema.json`'s
/// `presence`), read from `home.db`.
pub fn snap_settings(home_db: &rusqlite::Connection, person: &str) -> Option<Json> {
    home_db
        .query_row("SELECT 1 FROM person WHERE id = ?1", [person], |_| Ok(()))
        .ok()?;
    let row = home_db
        .query_row(
            "SELECT role, tracking, tracking_off_by, share, leave_delay_ms, sources, position FROM person_presence WHERE home = ?1 AND person = ?2",
            params![crate::changes::current_home(), person],
            |r| {
                Ok(Settings {
                    role: role_of(&r.get::<_, String>(0)?).unwrap_or_default(),
                    tracking: r.get::<_, i64>(1)? != 0,
                    off_by: match r.get::<_, Option<String>>(2)?.as_deref() {
                        Some("person") => Some(OffBy::Person),
                        Some("administrator") => Some(OffBy::Administrator),
                        _ => None,
                    },
                    share: if r.get::<_, String>(3)? == "administrators" {
                        Share::Administrators
                    } else {
                        Share::Household
                    },
                    leave_delay: r.get(4)?,
                    sources: parts_of(&serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or(Json::Null)),
                    ..Settings::default()
                }
                .with_position(r.get::<_, Option<String>>(6)?.as_deref()))
            },
        )
        .ok()
        .unwrap_or_default();
    let mut v = row.json();
    v["format"] = json!(crate::changes::FORMAT);
    Some(v)
}

/// The household's settings as one version (`change.schema.json`'s
/// `household`), read from `home.db`.
pub fn snap_household(home_db: &rusqlite::Connection) -> Option<Json> {
    let row: Option<(String, Option<String>)> = home_db
        .query_row(
            "SELECT activity, holiday FROM household WHERE home = ?1",
            [crate::changes::current_home()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let d = HouseholdSettings::default();
    let mut v = json!({ "format": crate::changes::FORMAT, "activity": d.activity_json() });
    if let Some((a, h)) = row {
        if let Ok(a) = serde_json::from_str::<Json>(&a) {
            v["activity"] = a;
        }
        if let Some(h) = h.and_then(|h| serde_json::from_str::<Json>(&h).ok()) {
            v["holiday"] = h;
        }
    }
    // What changes the mode by itself, when the home chose something of its own.
    let mode: Option<String> = home_db
        .query_row(
            "SELECT doc FROM home_mode WHERE home = ?1",
            [crate::changes::current_home()],
            |r| r.get(0),
        )
        .ok();
    if let Some(d) = mode
        .map(|d| ModeSettings::of(&d))
        .filter(|s| *s != ModeSettings::default())
    {
        v["home_mode"] = d.json();
    }
    Some(v)
}

// ------------------------------------------------------------------ history

/// Whether an activity row is a change of this person's presence: theirs
/// by `data`, or older ones by their cause.
fn row_is(
    person: &str,
    data: Option<&Json>,
    cause_by: Option<&str>,
    cause_id: Option<&str>,
) -> Option<&'static str> {
    let d = data?;
    let mine = match d.get("person").and_then(Json::as_str) {
        Some(p) => p == person,
        None => cause_by == Some("person") && cause_id == Some(person),
    };
    if !mine {
        return None;
    }
    match (
        d.get("home").and_then(Json::as_bool),
        d.get("asleep").and_then(Json::as_bool),
    ) {
        (Some(true), _) => Some("arrived"),
        (Some(false), _) => Some("left"),
        (_, Some(true)) => Some("asleep"),
        (_, Some(false)) => Some("awake"),
        _ => None,
    }
}

fn entry_json(row: &crate::history::ActivityRow, change: &str) -> Json {
    let mut v = json!({ "at": format_rfc3339(row.t), "change": change });
    let by = match (&row.device, &row.part, row.cause_by.as_deref()) {
        (Some(d), Some(p), _) => Some(json!({ "kind": "source", "device": d, "part": p })),
        (_, _, Some("person")) => Some(json!({ "kind": "manual", "person": row.cause_id })),
        (_, _, Some("rule" | "routine" | "scene")) => Some(json!({ "kind": "rule", "id": row.cause_id })),
        _ => None,
    };
    if let Some(b) = by {
        v["by"] = b;
    }
    v
}

const HISTORY_SQL: &str =
    "SELECT id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text
    FROM activity WHERE what = 'person' AND t < ?2 AND data IS NOT NULL
    AND (json_extract(data, '$.person') = ?1 OR (json_extract(data, '$.person') IS NULL AND cause_id = ?1))
    ORDER BY t DESC, id DESC LIMIT ?3";

/// A person's changes before `before`, newest first: the unwritten ones and
/// those in the history files.
fn read_history(
    dbs: &Dbs,
    person: &str,
    before: i64,
    limit: usize,
    pending: Vec<crate::history::ActivityRow>,
) -> Result<(Vec<Json>, bool), String> {
    let mut rows: Vec<crate::history::ActivityRow> = pending
        .into_iter()
        .filter(|r| r.what == "person" && r.t < before)
        .collect();
    let now = now_ms();
    let mut files = dbs.history_files(now - 400 * DAY, now);
    files.reverse();
    for path in files {
        if rows.len() > limit {
            break;
        }
        let Some(c) = crate::db::open_week_read(&path)? else {
            continue;
        };
        let Ok(mut st) = c.prepare(HISTORY_SQL) else {
            continue;
        };
        let found = st
            .query_map(params![person, before, (limit + 1) as i64], |r| {
                Ok(crate::history::ActivityRow {
                    id: r.get(0)?,
                    t: r.get(1)?,
                    what: r.get(2)?,
                    device: r.get(3)?,
                    part: r.get(4)?,
                    capability: r.get(5)?,
                    value: r.get(6)?,
                    data: r.get(7)?,
                    outcome: r.get(8)?,
                    cause_by: r.get(9)?,
                    cause_id: r.get(10)?,
                    parent: r.get(11)?,
                    text: r.get(12)?,
                    // A person's entries are read by person, in every home.
                    home: None,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.extend(found.flatten());
    }
    let mut seen = HashSet::new();
    rows.retain(|r| seen.insert(r.id));
    rows.sort_by(|a, b| b.t.cmp(&a.t).then(b.id.cmp(&a.id)));
    let mut out = Vec::new();
    for r in &rows {
        let data: Option<Json> = r.data.as_deref().and_then(|d| serde_json::from_str(d).ok());
        if let Some(change) = row_is(
            person,
            data.as_ref(),
            r.cause_by.as_deref(),
            r.cause_id.as_deref(),
        ) {
            out.push(entry_json(r, change));
        }
    }
    let more = out.len() > limit;
    out.truncate(limit);
    Ok((out, more))
}

/// Deletes a person's presence history from every week's file: those left
/// at an older format too (their upgrade at start failed), whose activity
/// has the same columns, so that their upgrade at a later start brings
/// none of it back. A file of a newer format, whose layout is not known
/// here, is not deleted from; the others are, and then the error names it.
pub(crate) fn delete_history(dbs: &mut Dbs, person: &str) -> Result<usize, String> {
    let now = now_ms();
    let mut n = 0;
    let mut left = Vec::new();
    for path in dbs.history_files(now - 400 * DAY, now) {
        let c = rusqlite::Connection::open(&path).map_err(|e| e.to_string())?;
        let _ = c.execute_batch("PRAGMA busy_timeout = 2000;");
        match crate::db::upgrade::week_format(&c).map_err(|e| e.to_string())? {
            None => continue,
            Some(f) if (0..=crate::db::HISTORY_FORMAT).contains(&f) => {}
            Some(f) => {
                left.push(crate::history::not_deleted(&path, f));
                continue;
            }
        }
        n += c
            .execute(
                "DELETE FROM activity WHERE what = 'person' AND data IS NOT NULL
                 AND (json_extract(data, '$.person') = ?1
                   OR (json_extract(data, '$.person') IS NULL AND cause_id = ?1 AND cause_by = 'person'
                       AND (json_extract(data, '$.home') IS NOT NULL OR json_extract(data, '$.asleep') IS NOT NULL)))",
                [person],
            )
            .map_err(|e| e.to_string())?;
    }
    if !left.is_empty() {
        return Err(format!("The presence history: {}.", left.join("; ")));
    }
    Ok(n)
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/presence", get(household_get).patch(household_patch))
        .route("/presence/home-mode", axum::routing::put(home_mode_put))
        .route("/people/{id}/presence", get(settings_get).put(settings_put))
        .route(
            "/people/{id}/presence/history",
            get(history_get).delete(history_delete),
        )
}

async fn household_get(State(core): St, Auth(p): Auth) -> R {
    let m = lock(&core.model);
    ok(household_json(&m, &p.home, &p))
}

fn duration_in(v: &Json, at: &str, min: i64, max: i64) -> Result<i64, ApiError> {
    v.as_str()
        .and_then(parse_duration)
        .filter(|d| (min..=max).contains(d))
        .ok_or_else(|| {
            ApiError::invalid(
                at,
                format!(
                    "an ISO 8601 duration from {} to {}",
                    format_duration(min),
                    format_duration(max)
                ),
            )
        })
}

/// A list of device parts the asker may see, each with one of `caps`.
fn parts_in(
    m: &Model,
    p: &Principal,
    v: &Json,
    at: &str,
    max: usize,
    caps: &[&str],
) -> Result<Vec<Src>, ApiError> {
    let list = v
        .as_array()
        .ok_or_else(|| ApiError::invalid(at, "a list of device parts"))?;
    if list.len() > max {
        return Err(ApiError::invalid(at, format!("at most {max}")));
    }
    let mut out: Vec<Src> = Vec::new();
    for (i, x) in list.iter().enumerate() {
        let here = format!("{at}/{i}");
        let (Some(d), Some(part)) = (x["device"].as_str(), x["part"].as_str()) else {
            return Err(ApiError::invalid(here, "a device and a part"));
        };
        let dev = m
            .devices
            .get(d)
            .filter(|_| p.device_right(m, d) >= Right::See)
            .ok_or_else(|| ApiError::invalid(format!("{here}/device"), "no such device"))?;
        let has = dev.info.parts.iter().find(|x| x.part == part).is_some_and(|x| {
            x.capabilities
                .iter()
                .any(|c| caps.contains(&c.capability.as_str()))
        });
        if !has {
            return Err(ApiError::invalid(
                format!("{here}/part"),
                format!("this part has none of {}", caps.join(", ")),
            ));
        }
        let s = (d.to_owned(), part.to_owned());
        if !out.contains(&s) {
            out.push(s);
        }
    }
    Ok(out)
}

async fn household_patch(State(core): St, Auth(p): Auth, Body(b): Body<Json>) -> R {
    if !(p.is_admin() || p.rights.home >= Right::Configure) {
        return Err(ApiError::forbidden(
            "only a person who may configure the home changes this",
        ));
    }
    let Some(o) = b.as_object().filter(|o| !o.is_empty()) else {
        return Err(ApiError::invalid(
            "",
            "activity, holiday, home_mode_settings or more of them",
        ));
    };
    if let Some(k) = o.keys().find(|k| {
        ![
            "activity",
            "holiday",
            "home_mode_settings",
            "holiday_from_calendars",
        ]
        .contains(&k.as_str())
    }) {
        return Err(ApiError::invalid(
            format!("/{k}"),
            "not a setting of the household",
        ));
    }
    let (mut next, mut mode_settings, tz) = {
        let m = lock(&core.model);
        let hp = m.presence.home(&p.home);
        (
            hp.map(|hp| hp.household.clone()).unwrap_or_default(),
            hp.map(|hp| hp.mode_settings).unwrap_or_default(),
            m.tz_of(&p.home).clone(),
        )
    };
    if let Some(ms) = o.get("home_mode_settings") {
        mode_settings = serde_json::from_value(ms.clone()).map_err(|_| {
            ApiError::invalid(
                "/home_mode_settings",
                "away_when_empty, night_with_quiet_hours and night_when_asleep, each true or false",
            )
        })?;
    }
    if let Some(a) = o.get("activity") {
        let m = lock(&core.model);
        next.parts = parts_in(
            &m,
            &p,
            &a["parts"],
            "/activity/parts",
            MAX_ACTIVITY_PARTS,
            &["occupancy", "contact", "media_playback"],
        )?;
        next.window = duration_in(&a["window"], "/activity/window", MINUTE, 60 * MINUTE)?;
        next.at_most = duration_in(&a["at_most"], "/activity/at_most", HOUR, 4 * HOUR)?;
    }
    if let Some(f) = o.get("holiday_from_calendars") {
        next.from_calendars = serde_json::from_value(f.clone())
            .map_err(|_| ApiError::invalid("/holiday_from_calendars", "suggest or automatic"))?;
    }
    if let Some(h) = o.get("holiday") {
        next.holiday = if h.is_null() {
            None
        } else {
            let hol = Holiday::of(h)
                .ok_or_else(|| ApiError::invalid("/holiday/until", "the last day: 2026-12-24"))?;
            let until = crate::hours::day_of(&hol.until)
                .ok_or_else(|| ApiError::invalid("/holiday/until", "a day such as 2026-12-24"))?;
            let today = tz.local_day(now_ms());
            let from = match &hol.from {
                Some(f) => crate::hours::day_of(f)
                    .ok_or_else(|| ApiError::invalid("/holiday/from", "a day such as 2026-12-20"))?,
                None => today,
            };
            if until < from {
                return Err(ApiError::invalid(
                    "/holiday/until",
                    "the last day is before the first",
                ));
            }
            if until < today {
                return Err(ApiError::invalid("/holiday/until", "the last day has passed"));
            }
            if until - from + 1 > MAX_HOLIDAY_DAYS {
                return Err(ApiError::invalid(
                    "/holiday/until",
                    format!("a holiday is at most {MAX_HOLIDAY_DAYS} days"),
                ));
            }
            Some(hol)
        };
    }
    let (activity, holiday, mode_doc, from_calendars) = (
        next.activity_json().to_string(),
        next.holiday.as_ref().map(|h| h.json().to_string()),
        mode_settings.doc(),
        next.from_calendars.as_str(),
    );
    let (by, h) = (p.person.clone(), p.home.clone());
    core.db
        .call(move |dbs| {
            let before = snap_household(&dbs.home);
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO household (home, activity, holiday, holiday_from_calendars) VALUES (?1, ?2, ?3, ?4)",
                    params![h, activity, holiday, from_calendars],
                )
                .map_err(|e| e.to_string())?;
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO home_mode (home, doc) VALUES (?1, ?2)",
                    params![h, mode_doc],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "presence.changed", "home", before)
        })
        .await?;
    let out = {
        let mut m = lock(&core.model);
        let hp = m.presence.at(&p.home);
        hp.household = next;
        hp.mode_settings = mode_settings;
        let mut out = Out::new(&p.home);
        // Without parts, a confirmation under way ends now: the timer finds it due.
        if hp.household.parts.is_empty()
            && let Some(e) = hp.house.emptying.as_mut()
        {
            e.until = now_ms();
        }
        out.push = true;
        out
    };
    apply(&core, out);
    // The home's holiday is its day type vacation.
    crate::automation::calendar::day_types_changed(&core, std::slice::from_ref(&p.home));
    let m = lock(&core.model);
    ok(household_json(&m, &p.home, &p))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModeBody {
    mode: String,
}

/// Chooses the home's mode by hand: a person who sees the household and
/// may control the home.
async fn home_mode_put(State(core): St, Auth(p): Auth, Body(b): Body<ModeBody>) -> R {
    {
        let m = lock(&core.model);
        if !sees_household(&m, &p.home, &p) || !(p.is_admin() || p.rights.home >= Right::Control) {
            return Err(ApiError::forbidden(
                "only a person who lives here and may control the home chooses its mode",
            ));
        }
    }
    let mode = HomeMode::parse(&b.mode).ok_or_else(|| ApiError::invalid("/mode", "home, away or night"))?;
    let by = By::Manual {
        person: Some(p.person.clone()),
    };
    set_mode(&core, &p.home, mode, by, p.cause())?;
    let m = lock(&core.model);
    ok(household_json(&m, &p.home, &p))
}

/// The asker may see and change a person's presence settings: the person
/// and administrators.
fn may_set(core: &Core, p: &Principal, id: &str) -> Result<(), ApiError> {
    {
        let m = lock(&core.model);
        // In a building, a home's people are its members.
        let member = !m.building.on || p.person == id || m.building.membership(&p.home, id).is_some();
        if !m.people.contains_key(id) || !member {
            return Err(ApiError::not_found("person"));
        }
    }
    if p.person == id || p.is_admin() {
        Ok(())
    } else {
        Err(ApiError::forbidden("only the person and administrators see this"))
    }
}

async fn settings_get(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    may_set(&core, &p, &id)?;
    let m = lock(&core.model);
    let s = m
        .presence
        .home(&p.home)
        .map(|hp| hp.own_settings(&id))
        .unwrap_or_default();
    ok(s.json())
}

async fn settings_put(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<Json>) -> R {
    may_set(&core, &p, &id)?;
    let own = p.person == id;
    let (old, next) = {
        let m = lock(&core.model);
        let person = m.people.get(&id).ok_or_else(|| ApiError::not_found("person"))?;
        let old = m
            .presence
            .home(&p.home)
            .map(|hp| hp.own_settings(&id))
            .unwrap_or_default();
        let role = b["role"]
            .as_str()
            .and_then(role_of)
            .ok_or_else(|| ApiError::invalid("/role", "resident or visitor"))?;
        if role != old.role && !p.is_admin() {
            return Err(ApiError::forbidden(
                "only an administrator sets whether a person lives here",
            ));
        }
        let tracking = b["tracking"]
            .as_bool()
            .ok_or_else(|| ApiError::invalid("/tracking", "true or false"))?;
        let share = match b["share"].as_str() {
            Some("household") => Share::Household,
            Some("administrators") => Share::Administrators,
            _ => return Err(ApiError::invalid("/share", "household or administrators")),
        };
        let leave_delay = duration_in(&b["leave_delay"], "/leave_delay", 0, MAX_LEAVE_DELAY)?;
        let sources = parts_in(
            &m,
            &p,
            &b["sources"],
            "/sources",
            MAX_SOURCES,
            &["presence", "location", "vehicle"],
        )?;
        for (d, _) in &sources {
            if let Some((_, other)) = m.presence.owners.get(d)
                && *other != id
            {
                let who = m.people.get(other).map(|x| x.name.clone()).unwrap_or_default();
                return Err(ApiError::conflict(format!("this device is {who}'s already")));
            }
        }
        let signs_in = person.user.is_some();
        let mut off_by = old.off_by;
        if tracking != old.tracking {
            if signs_in && !own && tracking && old.off_by == Some(OffBy::Person) {
                return Err(presence_off(&person.name));
            }
            if !signs_in && !p.is_admin() {
                return Err(ApiError::forbidden(
                    "an administrator follows a person without a sign-in",
                ));
            }
            off_by = (!tracking).then_some(if own { OffBy::Person } else { OffBy::Administrator });
        }
        // The person's own phone says where they are only when they let it.
        let own_location = match &b["own_location"] {
            Json::Null => old.own_location,
            v => v
                .as_bool()
                .ok_or_else(|| ApiError::invalid("/own_location", "true or false"))?,
        };
        if own_location && !old.own_location && !own {
            return Err(ApiError::forbidden(
                "only the person lets their own phone say where they are",
            ));
        }
        // Being on the map is the person's, as tracking is.
        let on_map = match &b["on_map"] {
            Json::Null => old.on_map,
            v => v
                .as_bool()
                .ok_or_else(|| ApiError::invalid("/on_map", "true or false"))?,
        };
        let mut map_off_by = old.map_off_by;
        if on_map != old.on_map {
            if signs_in && !own && on_map && old.map_off_by == Some(OffBy::Person) {
                return Err(presence_off(&person.name));
            }
            if !signs_in && !p.is_admin() {
                return Err(ApiError::forbidden(
                    "an administrator shows a person without a sign-in on the map",
                ));
            }
            map_off_by = (!on_map).then_some(if own { OffBy::Person } else { OffBy::Administrator });
        }
        (
            old.clone(),
            Settings {
                role,
                tracking,
                off_by: if tracking { None } else { off_by },
                share,
                sources,
                leave_delay,
                own_location,
                on_map,
                map_off_by: if on_map { None } else { map_off_by },
            },
        )
    };
    let (id2, s2, by, h2) = (id.clone(), next.clone(), p.person.clone(), p.home.clone());
    core.db
        .call(move |dbs| {
            let before = snap_settings(&dbs.home, &id2);
            write_settings(&dbs.home, &h2, &id2, &s2)?;
            crate::changes::record(&dbs.home, Some(&by), "person.presence", &id2, before)
        })
        .await?;
    let now = now_ms();
    let out = {
        let mut m = lock(&core.model);
        let hp = m.presence.at(&p.home);
        hp.settings.insert(id.clone(), next.clone());
        let mut out = Out::new(&p.home);
        if !next.own_location && old.own_location {
            m.whereabouts.forget_own(&id);
        }
        let hp = m.presence.at(&p.home);
        if !next.tracking {
            hp.state.remove(&id);
            out.save.insert(id.clone(), None);
        } else if !old.tracking {
            hp.state.insert(id.clone(), PersonState::default());
            out.save.insert(id.clone(), Some(PersonState::default()));
        }
        reindex(&mut m);
        if next.tracking {
            // The sources' verdict as it is now; a new source counts from now.
            if next.sources != old.sources
                && let Some(st) = m.presence.at(&p.home).state.get_mut(&id)
            {
                st.verdict = Where::Unknown;
                if next.sources.is_empty() {
                    st.stale_since = None;
                    st.leave_from = None;
                }
            }
            follow(&mut m, &mut out, &id, now);
        } else {
            m.whereabouts.forget_zone(&p.home, &id);
        }
        settle(&mut m, &mut out, None);
        out.push = true;
        if next.role != old.role || next.tracking != old.tracking {
            out.evs.push(Ev::Other);
        }
        out
    };
    apply(&core, out);
    // Devices that became someone's, or no one's, are shown again.
    for d in next.sources.iter().chain(old.sources.iter()).map(|s| &s.0) {
        core.device_removed(d);
        core.device_changed(d);
    }
    core.access_changed();
    // Whether someone lives here is who `residents` is in chat.
    if next.role != old.role {
        crate::chat::members::people_changed(&core);
    }
    let m = lock(&core.model);
    let s = m
        .presence
        .home(&p.home)
        .map(|hp| hp.own_settings(&id))
        .unwrap_or_default();
    ok(s.json())
}

#[derive(Deserialize)]
struct HistoryQuery {
    before: Option<String>,
    limit: Option<usize>,
}

async fn history_get(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Query(q): Query<HistoryQuery>,
) -> R {
    may_set(&core, &p, &id)?;
    let before = match &q.before {
        Some(b) => parse_rfc3339(b).ok_or_else(|| ApiError::invalid("/before", "an RFC 3339 instant"))?,
        None => i64::MAX,
    };
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_HISTORY_PAGE);
    // What is not written yet beside the files, on the database thread: a
    // batch being written is in one of them.
    let shared = core.history.clone();
    let (changes, more) = core
        .db
        .call(move |dbs| {
            let pending: Vec<crate::history::ActivityRow> = lock(&shared)
                .unwritten_activity()
                .filter(|r| r.what == "person" && r.t < before)
                .cloned()
                .collect();
            read_history(dbs, &id, before, limit, pending)
        })
        .await?;
    let mut v = json!({ "changes": changes });
    if more {
        v["more"] = json!(true);
    }
    ok(v)
}

async fn history_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    may_set(&core, &p, &id)?;
    lock(&core.history).forget_person(&id);
    let id2 = id.clone();
    core.db.call(move |dbs| delete_history(dbs, &id2)).await?;
    let name = name_of(&lock(&core.model), &id);
    let text = if p.person == id {
        "deleted their presence history".to_owned()
    } else {
        format!("deleted the presence history of {name}")
    };
    core.activity(
        "person",
        None,
        None,
        None,
        None,
        None,
        Some("confirmed"),
        Some(&p.cause()),
        Some(text),
    );
    no_content()
}

pub mod modes;
pub(crate) mod past;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod mode_tests;

#[cfg(test)]
mod modes_tests;
