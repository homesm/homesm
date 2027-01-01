//! Room Lighting (docs/contracts/api.md, "Room Lighting"; architecture.md,
//! "Lighting without rules", A47): a room's lights run from its motion and
//! presence sensors, set up on one screen with no rule to write.
//!
//! The lights come on when a sensor that turns them on starts to see
//! someone, none is on, the room is not held and it is dark, at the level of
//! the period of the day; they go off once every sensor has seen no one for
//! the off time; a change by hand holds them as a person left them, for at
//! least the hold time and then until the room has been empty for the off
//! time. Each room has one exact timer on the deadlines' task for the next
//! of these ([`next_due`], [`due`]), set again when a sensor or a light
//! changes ([`on_readings`], [`commanded`]).
//!
//! Each thing it does is a run ([`Run`]), with why, kept with the holds in
//! `state.db`; its commands carry the cause `{by: system, id:
//! room_lighting/<room>, parent: <run>}`, so a light's activity entry opens
//! the run. The settings are a document with a format number in `home.db`
//! (`room_lighting`, by room), in the record of changes as
//! `room_lighting.changed` and `room_lighting.removed`, undone like any
//! change.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use homesm_base::time::{
    HOUR, MINUTE, format_duration, format_rfc3339, now_ms, parse_duration, parse_time_of_day,
};
use homesm_base::{Cause, CauseBy, Data, Quality};
use homesm_protocol as proto;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use crate::adaptive::PartRef;
use crate::api::{ApiError, Auth, Body, Principal, R, St, no_content, ok};
use crate::commands::{self, Who};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::{Model, Right};

/// The format of the stored settings.
pub const FORMAT: i64 = 1;
/// The start of the cause's id of what Room Lighting sends: the room's id
/// follows.
pub const CAUSE_PREFIX: &str = "room_lighting/";
/// Rooms with Room Lighting in a home at most.
pub const MAX_ROOMS: usize = 200;
/// Lights and sensors one room's uses at most.
pub const MAX_LIGHTS: usize = 50;
pub const MAX_SENSORS: usize = 20;
/// Periods of the day at most.
pub const MAX_PERIODS: usize = 4;
/// Runs kept per room.
pub const MAX_RUNS: usize = 20;
/// A change a light reports this soon after a command HomeSM sent it is
/// that command's.
pub const OWN_MS: i64 = 5_000;
const _: () = assert!(OWN_MS <= crate::ops::RECENT);
/// Nothing is turned off, and no change is taken for one by hand, this soon
/// after the core starts, while the modules report.
pub const START_GRACE_MS: i64 = 2 * MINUTE;
const MIN_OFF_MS: i64 = MINUTE;
const MAX_OFF_MS: i64 = 4 * HOUR;
const MAX_HOLD_MS: i64 = 8 * HOUR;
const MAX_LUX: f64 = 100_000.0;
/// A room's moment that is already past when it is worked out is taken
/// this long after.
const PAST_MS: i64 = 1_000;
/// The key of the holds and runs in `state.db`'s `lighting_state`.
const STATE_KEY: &str = "room_lighting";
const NAMES: [&str; 4] = ["morning", "day", "evening", "night"];

fn yes() -> bool {
    true
}
fn off_after() -> String {
    "PT5M".into()
}
fn hold() -> String {
    "PT30M".into()
}
fn periods() -> Vec<Period> {
    vec![
        Period {
            name: "day".into(),
            from: "07:00".into(),
            level: Some(100.0),
            stay_off: false,
        },
        Period {
            name: "evening".into(),
            from: "19:00".into(),
            level: Some(60.0),
            stay_off: false,
        },
        Period {
            name: "night".into(),
            from: "23:00".into(),
            level: Some(10.0),
            stay_off: false,
        },
    ]
}
fn is_false(b: &bool) -> bool {
    !*b
}

/// A sensor Room Lighting watches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sensor {
    pub device: String,
    pub part: String,
    /// It turns the lights on when it starts to see someone; without, it
    /// only keeps them on while it sees someone.
    #[serde(default = "yes")]
    pub turns_on: bool,
}

/// A period of the day, from its time until the next period's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Period {
    pub name: String,
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f64>,
    /// In this period the lights are not turned on.
    #[serde(default, skip_serializing_if = "is_false")]
    pub stay_off: bool,
}

/// The light level below which the lights are turned on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dark {
    pub device: String,
    pub part: String,
    pub below: f64,
}

/// One room's Room Lighting, as the API takes and gives it
/// (`RoomLightingSettings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default = "yes")]
    pub on: bool,
    pub lights: Vec<PartRef>,
    pub sensors: Vec<Sensor>,
    #[serde(default = "periods")]
    pub periods: Vec<Period>,
    #[serde(default = "off_after")]
    pub off_after: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark: Option<Dark>,
    #[serde(default = "hold")]
    pub hold: String,
}

impl Settings {
    fn off_ms(&self) -> i64 {
        parse_duration(&self.off_after).unwrap_or(5 * MINUTE)
    }
    fn hold_ms(&self) -> i64 {
        parse_duration(&self.hold).unwrap_or(30 * MINUTE)
    }

    /// As one version: the stored document, with its format.
    fn version(&self) -> Json {
        let mut v = serde_json::to_value(self).unwrap_or(Json::Null);
        v["format"] = json!(FORMAT);
        v
    }

    /// Reads a stored document.
    fn of(text: &str) -> Option<Settings> {
        let Ok(Json::Object(mut o)) = serde_json::from_str::<Json>(text) else {
            return None;
        };
        o.remove("format");
        serde_json::from_value(Json::Object(o)).ok()
    }

    /// The settings as the API checks them: `at` names the field at fault.
    fn check(&self, m: &Model, home: &str) -> Result<(), ApiError> {
        let part_with = |at: String, device: &str, part: &str, capability: &str| -> Result<(), ApiError> {
            m.devices
                .get(device)
                .filter(|d| d.home == home)
                .and_then(|d| d.part_capability(part, capability))
                .map(|_| ())
                .ok_or_else(|| ApiError::invalid(at, format!("no part with {capability} in this home")))
        };
        if self.lights.is_empty() || self.lights.len() > MAX_LIGHTS {
            return Err(ApiError::invalid("/lights", format!("1 to {MAX_LIGHTS} lights")));
        }
        for (i, r) in self.lights.iter().enumerate() {
            part_with(format!("/lights/{i}"), &r.device, &r.part, "onoff")?;
            if self.lights[..i].contains(r) {
                return Err(ApiError::invalid(
                    format!("/lights/{i}"),
                    "this light is named twice",
                ));
            }
        }
        if self.sensors.is_empty() || self.sensors.len() > MAX_SENSORS {
            return Err(ApiError::invalid(
                "/sensors",
                format!("1 to {MAX_SENSORS} sensors"),
            ));
        }
        for (i, s) in self.sensors.iter().enumerate() {
            part_with(format!("/sensors/{i}"), &s.device, &s.part, "occupancy")?;
            if self.sensors[..i]
                .iter()
                .any(|x| x.device == s.device && x.part == s.part)
            {
                return Err(ApiError::invalid(
                    format!("/sensors/{i}"),
                    "this sensor is named twice",
                ));
            }
        }
        if !self.sensors.iter().any(|s| s.turns_on) {
            return Err(ApiError::invalid(
                "/sensors",
                "at least one sensor turns the lights on",
            ));
        }
        if self.periods.is_empty() || self.periods.len() > MAX_PERIODS {
            return Err(ApiError::invalid(
                "/periods",
                format!("1 to {MAX_PERIODS} periods"),
            ));
        }
        for (i, p) in self.periods.iter().enumerate() {
            if !NAMES.contains(&p.name.as_str()) {
                return Err(ApiError::invalid(
                    format!("/periods/{i}/name"),
                    "morning, day, evening or night",
                ));
            }
            if self.periods[..i].iter().any(|x| x.name == p.name) {
                return Err(ApiError::invalid(
                    format!("/periods/{i}/name"),
                    "this period is named twice",
                ));
            }
            if parse_time_of_day(&p.from).is_none() || p.from.len() != 5 {
                return Err(ApiError::invalid(
                    format!("/periods/{i}/from"),
                    "a time of day such as 19:00",
                ));
            }
            if self.periods[..i].iter().any(|x| x.from == p.from) {
                return Err(ApiError::invalid(
                    format!("/periods/{i}/from"),
                    "another period begins at this time",
                ));
            }
            match p.level {
                Some(l) if (1.0..=100.0).contains(&l) && l.fract() == 0.0 => {}
                None if p.stay_off => {}
                _ => {
                    return Err(ApiError::invalid(
                        format!("/periods/{i}/level"),
                        "a whole percent from 1 to 100",
                    ));
                }
            }
        }
        match parse_duration(&self.off_after) {
            Some(ms) if (MIN_OFF_MS..=MAX_OFF_MS).contains(&ms) => {}
            _ => return Err(ApiError::invalid("/off_after", "from 1 minute to 4 hours")),
        }
        match parse_duration(&self.hold) {
            Some(ms) if (0..=MAX_HOLD_MS).contains(&ms) => {}
            _ => return Err(ApiError::invalid("/hold", "at most 8 hours")),
        }
        if let Some(d) = &self.dark {
            part_with("/dark".into(), &d.device, &d.part, "illuminance_measurement")?;
            if !(1.0..=MAX_LUX).contains(&d.below) {
                return Err(ApiError::invalid("/dark/below", "from 1 to 100,000 lux"));
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ runs

/// What happened to one light in a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LightOutcome {
    pub device: String,
    pub part: String,
    /// `sent`, `confirmed`, `failed`, `unknown`.
    pub outcome: String,
    /// The operations of its commands.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<String>,
}

/// One thing Room Lighting did, with why (`RoomLightingRun`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub at: i64,
    /// `turned_on`, `turned_off`, `level`, `held`, `not_on`.
    pub what: String,
    /// `motion`, `nobody`, `period`, `by_hand`, `bright`, `stays_off`.
    pub because: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensor: Option<PartRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<PartRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lux: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub below: Option<f64>,
    /// How long the room had been empty, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_for: Option<i64>,
    /// The earliest a hold ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lights: Vec<LightOutcome>,
    #[serde(default = "one")]
    pub times: u32,
}

fn one() -> u32 {
    1
}

impl Run {
    fn new(what: &str, because: &str, now: i64) -> Run {
        Run {
            id: homesm_base::ids::new("op_light_"),
            at: now,
            what: what.into(),
            because: because.into(),
            sensor: None,
            light: None,
            period: None,
            level: None,
            lux: None,
            below: None,
            empty_for: None,
            until: None,
            lights: Vec::new(),
            times: 1,
        }
    }

    /// As the API's `RoomLightingRun`.
    pub fn json(&self) -> Json {
        let mut v = serde_json::to_value(self).unwrap_or(Json::Null);
        v["at"] = json!(format_rfc3339(self.at));
        if let Some(t) = self.until {
            v["until"] = json!(format_rfc3339(t));
        }
        if let Some(e) = self.empty_for {
            v["empty_for"] = json!(format_duration(e));
        }
        if let Some(o) = v.as_object_mut() {
            if self.times <= 1 {
                o.remove("times");
            }
            if let Some(Json::Array(ls)) = o.get_mut("lights") {
                for l in ls {
                    if let Some(lo) = l.as_object_mut() {
                        lo.remove("ops");
                    }
                }
            }
        }
        v
    }

    /// The same as another in a row: counted, not listed again.
    fn same(&self, o: &Run) -> bool {
        self.what == o.what && self.because == o.because && self.sensor == o.sensor && self.period == o.period
    }
}

/// A room's state that is not in the home's values: its hold, its runs,
/// the period it was last seen in and the moment it is armed for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoomState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_since: Option<i64>,
    #[serde(default)]
    pub runs: VecDeque<Run>,
    #[serde(skip)]
    period: Option<String>,
    #[serde(skip)]
    armed: Option<i64>,
}

impl RoomState {
    fn push(&mut self, run: Run) -> String {
        if let Some(last) = self.runs.front_mut()
            && last.same(&run)
        {
            last.times = last.times.saturating_add(1);
            last.at = run.at;
            last.until = run.until.or(last.until);
            return last.id.clone();
        }
        let id = run.id.clone();
        self.runs.push_front(run);
        self.runs.truncate(MAX_RUNS);
        id
    }
}

/// Every room's settings, by room, with the room's home; each room's state;
/// when the core started.
#[derive(Debug, Default)]
pub struct RoomLighting {
    pub rooms: BTreeMap<String, (String, Settings)>,
    pub state: BTreeMap<String, RoomState>,
    pub started: i64,
}

impl RoomLighting {
    /// The rooms that use a device's part as a light.
    fn rooms_of_light<'a>(&'a self, device: &'a str, part: &'a str) -> impl Iterator<Item = &'a String> + 'a {
        self.rooms
            .iter()
            .filter(move |(_, (_, s))| s.lights.iter().any(|r| r.device == device && r.part == part))
            .map(|(r, _)| r)
    }
    /// The rooms that use a device's part as a sensor.
    fn rooms_of_sensor<'a>(
        &'a self,
        device: &'a str,
        part: &'a str,
    ) -> impl Iterator<Item = &'a String> + 'a {
        self.rooms
            .iter()
            .filter(move |(_, (_, s))| s.sensors.iter().any(|x| x.device == device && x.part == part))
            .map(|(r, _)| r)
    }
    /// A home that is gone takes its rooms with it.
    pub fn remove_home(&mut self, home: &str) {
        let gone: Vec<String> = self
            .rooms
            .iter()
            .filter(|(_, (h, _))| h == home)
            .map(|(r, _)| r.clone())
            .collect();
        for r in gone {
            self.rooms.remove(&r);
            self.state.remove(&r);
        }
    }
    /// Every room's next moment is worked out again: the time zone or the
    /// clock changed.
    pub fn rearm(&mut self) {
        for st in self.state.values_mut() {
            st.armed = None;
        }
    }
}

// ------------------------------------------------------------------ what the home shows

fn value<'a>(
    m: &'a Model,
    device: &str,
    part: &str,
    capability: &str,
    value: &str,
) -> Option<&'a crate::model::ValueState> {
    m.values
        .get(&(
            device.to_owned(),
            part.to_owned(),
            capability.to_owned(),
            value.to_owned(),
        ))
        .filter(|v| matches!(v.quality, Quality::Fresh | Quality::Stale))
}

/// Whether any sensor sees someone now.
pub fn occupied(m: &Model, s: &Settings) -> bool {
    s.sensors.iter().any(|x| {
        value(m, &x.device, &x.part, "occupancy", "occupied").is_some_and(|v| v.data == Data::Bool(true))
    })
}

/// Since when every sensor has seen no one: when the last of them stopped;
/// the core's start when none has a reading.
pub fn empty_since(m: &Model, s: &Settings, started: i64) -> i64 {
    s.sensors
        .iter()
        .filter_map(|x| value(m, &x.device, &x.part, "occupancy", "occupied"))
        .map(|v| v.since)
        .max()
        .unwrap_or(started)
}

/// Since when the lights are on: the latest of those that are on to come
/// on; none while every light is off.
pub fn lights_on_since(m: &Model, s: &Settings) -> Option<i64> {
    s.lights
        .iter()
        .filter_map(|r| value(m, &r.device, &r.part, "onoff", "on"))
        .filter(|v| v.data == Data::Bool(true))
        .map(|v| v.since)
        .max()
}

/// The period of the day at `now` in a home's time zone, with when it
/// began, and when the next period begins.
pub fn period_at<'a>(m: &Model, home: &str, s: &'a Settings, now: i64) -> Option<(&'a Period, i64, i64)> {
    let tz = m.tz_of(home);
    let today = tz.local_day(now);
    let mut began: Option<(&Period, i64)> = None;
    let mut next: Option<i64> = None;
    for p in &s.periods {
        let Some(sec) = parse_time_of_day(&p.from) else {
            continue;
        };
        for d in today - 1..=today + 1 {
            let t = tz.at_day_time(d, sec);
            if t <= now {
                if began.is_none_or(|(_, b)| t > b) {
                    began = Some((p, t));
                }
            } else if next.is_none_or(|n| t < n) {
                next = Some(t);
            }
        }
    }
    let (p, b) = began?;
    Some((p, b, next?))
}

/// The moment a room next acts: its lights going off, a hold ending, a
/// period beginning.
pub fn next_at(
    m: &Model,
    home: &str,
    s: &Settings,
    st: &RoomState,
    started: i64,
    now: i64,
) -> Option<(i64, &'static str)> {
    if !s.on {
        return None;
    }
    let mut best: Option<(i64, &'static str)> = period_at(m, home, s, now).map(|(_, _, n)| (n, "period"));
    let mut take = |t: i64, what: &'static str| {
        if best.is_none_or(|(b, _)| t < b) {
            best = Some((t, what));
        }
    };
    if !occupied(m, s) {
        let empty = empty_since(m, s, started);
        match (lights_on_since(m, s), st.held_since) {
            (Some(on), held) => {
                let mut t = empty.max(on) + s.off_ms();
                if let Some(h) = held {
                    t = t.max(h + s.hold_ms());
                }
                take(t.max(started + START_GRACE_MS), "turn_off");
            }
            (None, Some(h)) => take((h + s.hold_ms()).max(empty + s.off_ms()), "hold_ends"),
            (None, None) => {}
        }
    }
    best
}

/// Whether a light follows the brightness of Adaptive Lighting, whose level
/// Room Lighting leaves to it.
fn adaptive_level(m: &Model, device: &str, part: &str) -> bool {
    m.devices.get(device).is_some_and(|d| {
        m.adaptive.homes.get(&d.home).is_some_and(|a| {
            a.covers(m, d, part) && crate::adaptive::follows(a, d, part).is_some_and(|f| f.level)
        })
    })
}

/// A command Room Lighting sends: device, part, capability, command, args.
pub type Send = (String, String, &'static str, &'static str, Map<String, Json>);

fn on_sends(m: &Model, s: &Settings, level: Option<f64>) -> Vec<Send> {
    let mut out = Vec::new();
    for r in &s.lights {
        let Some(d) = m.devices.get(&r.device) else {
            continue;
        };
        if let Some(l) = level
            && d.part_capability(&r.part, "level").is_some()
            && !adaptive_level(m, &r.device, &r.part)
        {
            out.push((
                r.device.clone(),
                r.part.clone(),
                "level",
                "set_level",
                Map::from_iter([("level".to_owned(), json!(l))]),
            ));
        }
        out.push((r.device.clone(), r.part.clone(), "onoff", "turn_on", Map::new()));
    }
    out
}

fn off_sends(m: &Model, s: &Settings) -> Vec<Send> {
    s.lights
        .iter()
        .filter(|r| value(m, &r.device, &r.part, "onoff", "on").is_some_and(|v| v.data == Data::Bool(true)))
        .map(|r| (r.device.clone(), r.part.clone(), "onoff", "turn_off", Map::new()))
        .collect()
}

fn level_sends(m: &Model, s: &Settings, level: f64) -> Vec<Send> {
    s.lights
        .iter()
        .filter(|r| value(m, &r.device, &r.part, "onoff", "on").is_some_and(|v| v.data == Data::Bool(true)))
        .filter(|r| {
            m.devices
                .get(&r.device)
                .is_some_and(|d| d.part_capability(&r.part, "level").is_some())
        })
        .filter(|r| !adaptive_level(m, &r.device, &r.part))
        .map(|r| {
            (
                r.device.clone(),
                r.part.clone(),
                "level",
                "set_level",
                Map::from_iter([("level".to_owned(), json!(level))]),
            )
        })
        .collect()
}

/// What Room Lighting decides for a room, and the commands it sends.
#[derive(Debug, Clone, PartialEq)]
pub struct Act {
    pub run: Run,
    pub sends: Vec<Send>,
    /// The hold ends.
    pub release: bool,
}

/// A sensor that turns the lights on started to see someone.
pub fn on_motion(
    m: &Model,
    home: &str,
    s: &Settings,
    st: &RoomState,
    sensor: &PartRef,
    now: i64,
) -> Option<Act> {
    if !s.on || st.held_since.is_some() || lights_on_since(m, s).is_some() {
        return None;
    }
    let (p, ..) = period_at(m, home, s, now)?;
    let mut run = Run::new("not_on", "stays_off", now);
    run.sensor = Some(sensor.clone());
    run.period = Some(p.name.clone());
    if p.stay_off {
        return Some(Act {
            run,
            sends: Vec::new(),
            release: false,
        });
    }
    if let Some(d) = &s.dark
        && let Some(lux) = value(m, &d.device, &d.part, "illuminance_measurement", "illuminance")
            .and_then(|v| v.data.as_f64())
        && lux >= d.below
    {
        run.because = "bright".into();
        run.lux = Some(lux);
        run.below = Some(d.below);
        return Some(Act {
            run,
            sends: Vec::new(),
            release: false,
        });
    }
    run.what = "turned_on".into();
    run.because = "motion".into();
    run.level = p.level;
    if let Some(d) = &s.dark
        && let Some(lux) = value(m, &d.device, &d.part, "illuminance_measurement", "illuminance")
            .and_then(|v| v.data.as_f64())
    {
        run.lux = Some(lux);
        run.below = Some(d.below);
    }
    Some(Act {
        run,
        sends: on_sends(m, s, p.level),
        release: false,
    })
}

/// The room's moment came, or something changed: what is due now.
pub fn on_time(m: &Model, home: &str, s: &Settings, st: &RoomState, started: i64, now: i64) -> Option<Act> {
    if !s.on {
        return None;
    }
    let occ = occupied(m, s);
    let empty = empty_since(m, s, started);
    let held_until = st.held_since.map(|h| h + s.hold_ms());
    let on = lights_on_since(m, s);
    if !occ && now >= started + START_GRACE_MS {
        let quiet_long = |since: i64| now >= since + s.off_ms();
        match on {
            Some(on_since) if quiet_long(empty.max(on_since)) && held_until.is_none_or(|h| now >= h) => {
                let mut run = Run::new("turned_off", "nobody", now);
                run.empty_for = Some(now - empty);
                return Some(Act {
                    run,
                    sends: off_sends(m, s),
                    release: st.held_since.is_some(),
                });
            }
            None if st.held_since.is_some() && quiet_long(empty) && held_until.is_none_or(|h| now >= h) => {
                // A hold of lights a person turned off ends: nothing to send.
                let mut run = Run::new("released", "nobody", now);
                run.empty_for = Some(now - empty);
                return Some(Act {
                    run,
                    sends: Vec::new(),
                    release: true,
                });
            }
            _ => {}
        }
    }
    // A period began: the lights that are on take its level.
    let (p, ..) = period_at(m, home, s, now)?;
    if st.period.as_deref().is_some_and(|x| x != p.name) && st.held_since.is_none() && on.is_some() {
        let level = p.level.filter(|_| !p.stay_off)?;
        let mut run = Run::new("level", "period", now);
        run.period = Some(p.name.clone());
        run.level = Some(level);
        let sends = level_sends(m, s, level);
        if sends.is_empty() {
            return None;
        }
        return Some(Act {
            run,
            sends,
            release: false,
        });
    }
    None
}

/// A hold for a change by hand of one of the lights.
fn hold_run(s: &Settings, light: &PartRef, now: i64) -> Option<Run> {
    let ms = s.hold_ms();
    if ms == 0 || !s.on {
        return None;
    }
    let mut run = Run::new("held", "by_hand", now);
    run.light = Some(light.clone());
    run.until = Some(now + ms);
    Some(run)
}

// ------------------------------------------------------------------ carrying it out

fn cause_of(room: &str, run: &str) -> Cause {
    Cause {
        by: CauseBy::System,
        id: Some(format!("{CAUSE_PREFIX}{room}")),
        parent: Some(run.to_owned()),
    }
}

/// Whether a cause is Room Lighting's.
pub fn is_ours(c: &Cause) -> bool {
    c.by == CauseBy::System && c.id.as_deref().is_some_and(|i| i.starts_with(CAUSE_PREFIX))
}

/// Keeps a run and the room's new state, sends its commands, tells the
/// pages, keeps the state in `state.db`: a new run or a hold that began or
/// ended is written at once; a run counted again in the one before it waits
/// for the next write, as the lights' outcomes do.
fn carry_out(core: &Arc<Core>, room: &str, act: Act) {
    let (home, run_id, sends, keep) = {
        let mut m = lock(&core.model);
        let now = act.run.at;
        let Some((home, _)) = m.room_lighting.rooms.get(room).cloned() else {
            return;
        };
        let st = m.room_lighting.state.entry(room.to_owned()).or_default();
        let held = st.held_since;
        if act.release {
            st.held_since = None;
        }
        if act.run.what == "held" {
            st.held_since = Some(now);
        }
        let mut run = act.run;
        run.lights = act
            .sends
            .iter()
            .filter(|(.., cap, _, _)| *cap == "onoff" || run.what == "level")
            .map(|(d, p, ..)| LightOutcome {
                device: d.clone(),
                part: p.clone(),
                outcome: "sent".into(),
                ops: Vec::new(),
            })
            .collect();
        let id = st.push(run);
        let new = st.runs.front().is_some_and(|r| r.times == 1);
        st.armed = None;
        (home, id, act.sends, new || act.release || held != st.held_since)
    };
    if keep {
        save(core);
    }
    publish(core, &home);
    core.wake.notify_one();
    if sends.is_empty() {
        return;
    }
    let (core, room) = (core.clone(), room.to_owned());
    tokio::spawn(async move {
        let who = Who::home(&home);
        let cause = cause_of(&room, &run_id);
        for (device, part, capability, command, args) in sends {
            let r = commands::command(
                &core,
                &who,
                &device,
                &part,
                capability,
                command,
                &args,
                commands::DEFAULT_TIMEOUT_MS,
                cause.clone(),
                None,
            )
            .await;
            let (op, failed) = match r {
                Ok(j) => (j["id"].as_str().map(str::to_owned), j["state"] == "failed"),
                Err(e) => {
                    tracing::info!(
                        "room lighting: {device} {part} was not sent {command}: {}",
                        e.message
                    );
                    (None, true)
                }
            };
            let mut m = lock(&core.model);
            if let Some(l) = m
                .room_lighting
                .state
                .get_mut(&room)
                .and_then(|st| st.runs.iter_mut().find(|r| r.id == run_id))
                .and_then(|r| r.lights.iter_mut().find(|l| l.device == device && l.part == part))
            {
                if let Some(op) = op {
                    l.ops.push(op);
                }
                if failed {
                    l.outcome = "failed".into();
                }
            }
        }
    });
}

/// A command of Room Lighting's ended: its light's outcome in the run.
pub fn op_ended(core: &Arc<Core>, op: &crate::ops::Op) {
    if !is_ours(&op.cause) {
        return;
    }
    let Some(room) = op.cause.id.as_deref().and_then(|i| i.strip_prefix(CAUSE_PREFIX)) else {
        return;
    };
    let home = {
        let mut m = lock(&core.model);
        let Some(home) = m.room_lighting.rooms.get(room).map(|(h, _)| h.clone()) else {
            return;
        };
        let Some(l) = m
            .room_lighting
            .state
            .get_mut(room)
            .and_then(|st| {
                st.runs
                    .iter_mut()
                    .find(|r| Some(&r.id) == op.cause.parent.as_ref())
            })
            .and_then(|r| r.lights.iter_mut().find(|l| l.ops.contains(&op.id)))
        else {
            return;
        };
        // The worst of its commands' outcomes.
        let rank = |s: &str| match s {
            "failed" => 3,
            "unknown" => 2,
            "sent" => 1,
            _ => 0,
        };
        let now = if op.state == "confirmed" && l.ops.last() == Some(&op.id) && l.outcome == "sent" {
            "confirmed".to_owned()
        } else if rank(&op.state) > rank(&l.outcome) {
            op.state.clone()
        } else {
            l.outcome.clone()
        };
        l.outcome = now;
        home
    };
    // Written with the room's next run or hold.
    publish(core, &home);
}

/// What the sensors and lights reported: a sensor that turns the lights on
/// starting to see someone may turn them on; a change of a light at the
/// light itself holds the room; anything else moves the room's timer.
pub fn on_readings(
    core: &Arc<Core>,
    changes: &[(crate::model::ValueKey, Option<Data>, Data, Option<Cause>)],
) {
    let now = now_ms();
    let mut acts: Vec<(String, Act)> = Vec::new();
    let mut moved = Vec::new();
    {
        let mut m = lock(&core.model);
        if m.room_lighting.rooms.is_empty() {
            return;
        }
        let ops = lock(&core.ops);
        for (key, old, new, cause) in changes {
            let (device, part, cap, val) = (key.0.as_str(), key.1.as_str(), key.2.as_str(), key.3.as_str());
            let Some(old) = old else { continue };
            match (cap, val) {
                ("occupancy", "occupied") => {
                    let rooms: Vec<String> = m.room_lighting.rooms_of_sensor(device, part).cloned().collect();
                    for room in rooms {
                        moved.push(room.clone());
                        let Some((home, s)) = m.room_lighting.rooms.get(&room).cloned() else {
                            continue;
                        };
                        if !m.places.contains_key(&room) {
                            continue;
                        }
                        let turns_on = s
                            .sensors
                            .iter()
                            .any(|x| x.device == device && x.part == part && x.turns_on);
                        if turns_on && old == &Data::Bool(false) && new == &Data::Bool(true) {
                            let st = m.room_lighting.state.get(&room).cloned().unwrap_or_default();
                            let sensor = PartRef {
                                device: device.to_owned(),
                                part: part.to_owned(),
                            };
                            if let Some(a) = on_motion(&m, &home, &s, &st, &sensor, now) {
                                acts.push((room, a));
                            }
                        }
                    }
                }
                ("onoff", "on") | ("level", "level") => {
                    let rooms: Vec<String> = m.room_lighting.rooms_of_light(device, part).cloned().collect();
                    if rooms.is_empty() {
                        continue;
                    }
                    // At the light itself: no cause, or the device's, and no
                    // command of HomeSM's to it just before; not while the
                    // modules report after a start.
                    let at_light = cause.as_ref().is_none_or(|c| c.by == CauseBy::Device)
                        && !ops.recent_on_part(device, part, now, OWN_MS)
                        && !crate::adaptive::sent_lately(&m, device, part, now)
                        && now >= m.room_lighting.started + START_GRACE_MS;
                    for room in rooms {
                        moved.push(room.clone());
                        if !at_light {
                            continue;
                        }
                        let Some((_, s)) = m.room_lighting.rooms.get(&room).cloned() else {
                            continue;
                        };
                        let light = PartRef {
                            device: device.to_owned(),
                            part: part.to_owned(),
                        };
                        if let Some(run) = hold_run(&s, &light, now) {
                            acts.push((
                                room,
                                Act {
                                    run,
                                    sends: Vec::new(),
                                    release: false,
                                },
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        for r in &moved {
            if let Some(st) = m.room_lighting.state.get_mut(r) {
                st.armed = None;
            }
        }
    }
    let woke = !moved.is_empty();
    for (room, a) in acts {
        carry_out(core, &room, a);
    }
    if woke {
        let homes: Vec<String> = {
            let m = lock(&core.model);
            let mut h: Vec<String> = moved
                .iter()
                .filter_map(|r| m.room_lighting.rooms.get(r).map(|(h, _)| h.clone()))
                .collect();
            h.sort();
            h.dedup();
            h
        };
        for h in homes {
            publish(core, &h);
        }
        core.wake.notify_one();
    }
}

/// A command on the command path to one of a room's lights: by hand (a
/// person, or a document a person ran by hand), turning it on or off or
/// setting its level, it holds the room. Answers the holds it took.
#[allow(clippy::too_many_arguments)]
pub fn commanded(
    m: &mut Model,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    cause: &Cause,
    by_hand: bool,
    now: i64,
) -> Vec<(String, Act)> {
    if !(cause.by == CauseBy::Person || by_hand) || is_ours(cause) {
        return Vec::new();
    }
    if !matches!(
        (capability, command),
        ("onoff", "turn_on") | ("onoff", "turn_off") | ("onoff", "toggle") | ("level", "set_level")
    ) {
        return Vec::new();
    }
    let rooms: Vec<String> = m.room_lighting.rooms_of_light(device, part).cloned().collect();
    let mut out = Vec::new();
    for room in rooms {
        let Some((_, s)) = m.room_lighting.rooms.get(&room) else {
            continue;
        };
        let light = PartRef {
            device: device.to_owned(),
            part: part.to_owned(),
        };
        if let Some(run) = hold_run(s, &light, now) {
            out.push((
                room,
                Act {
                    run,
                    sends: Vec::new(),
                    release: false,
                },
            ));
        }
    }
    out
}

/// Carries out the holds a command took.
pub fn held(core: &Arc<Core>, holds: Vec<(String, Act)>) {
    for (room, a) in holds {
        carry_out(core, &room, a);
    }
}

// ------------------------------------------------------------------ the timer

/// The next moment any room acts: on the deadlines' timer.
pub fn next_due(core: &Core) -> Option<i64> {
    if core.is_safe_mode() {
        return None;
    }
    let now = now_ms();
    let mut m = lock(&core.model);
    let started = m.room_lighting.started;
    let todo: Vec<(String, Option<i64>, Option<String>)> = m
        .room_lighting
        .rooms
        .iter()
        .filter(|(r, _)| m.places.contains_key(*r))
        .filter(|(r, _)| m.room_lighting.state.get(*r).is_none_or(|st| st.armed.is_none()))
        .map(|(r, (h, s))| {
            let st = m.room_lighting.state.get(r).cloned().unwrap_or_default();
            // A moment already past is taken a second on: what is due then
            // is done, and a room never wakes the task over and over.
            let next =
                next_at(&m, h, s, &st, started, now).map(|(t, _)| if t <= now { now + PAST_MS } else { t });
            let period = period_at(&m, h, s, now).map(|(p, ..)| p.name.clone());
            (r.clone(), next, period)
        })
        .collect();
    for (r, next, period) in todo {
        let st = m.room_lighting.state.entry(r).or_default();
        st.armed = Some(next.unwrap_or(i64::MAX));
        if st.period.is_none() {
            st.period = period;
        }
    }
    m.room_lighting
        .state
        .values()
        .filter_map(|st| st.armed)
        .filter(|t| *t != i64::MAX)
        .min()
}

/// Acts in the rooms whose moment has come; on every wake of the
/// deadlines' task.
pub fn due(core: &Arc<Core>) {
    if core.is_safe_mode() {
        return;
    }
    let now = now_ms();
    let acts: Vec<(String, Act)> = {
        let mut m = lock(&core.model);
        let started = m.room_lighting.started;
        let rooms: Vec<String> = m
            .room_lighting
            .state
            .iter()
            .filter(|(_, st)| st.armed.is_some_and(|t| t <= now))
            .map(|(r, _)| r.clone())
            .collect();
        let mut out = Vec::new();
        for r in rooms {
            let Some((h, s)) = m.room_lighting.rooms.get(&r).cloned() else {
                m.room_lighting.state.remove(&r);
                continue;
            };
            let st = m.room_lighting.state.get(&r).cloned().unwrap_or_default();
            let act = on_time(&m, &h, &s, &st, started, now);
            let period = period_at(&m, &h, &s, now).map(|(p, ..)| p.name.clone());
            if let Some(x) = m.room_lighting.state.get_mut(&r) {
                x.armed = None;
                x.period = period;
            }
            if let Some(a) = act {
                out.push((r, a));
            }
        }
        out
    };
    for (r, a) in acts {
        carry_out(core, &r, a);
    }
}

// ------------------------------------------------------------------ storing

/// Reads every room's settings from `home.db` and the holds and runs from
/// `state.db`.
pub fn load(home: &rusqlite::Connection, state: &rusqlite::Connection) -> Result<RoomLighting, String> {
    let mut st = home
        .prepare("SELECT place, home, doc FROM room_lighting")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let rooms: BTreeMap<String, (String, Settings)> = rows
        .into_iter()
        .filter_map(|(p, h, d)| Some((p, (h, Settings::of(&d)?))))
        .collect();
    let mut kept: BTreeMap<String, RoomState> = state
        .query_row(
            "SELECT doc FROM lighting_state WHERE key = ?1",
            [STATE_KEY],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or_default();
    kept.retain(|r, _| rooms.contains_key(r));
    Ok(RoomLighting {
        rooms,
        state: kept,
        started: now_ms(),
    })
}

/// Keeps the holds and runs in `state.db`.
fn save(core: &Arc<Core>) {
    let doc = serde_json::to_string(&lock(&core.model).room_lighting.state).unwrap_or_else(|_| "{}".into());
    core.db.post(move |dbs| {
        let _ = dbs.state.execute(
            "INSERT OR REPLACE INTO lighting_state (key, doc) VALUES (?1, ?2)",
            params![STATE_KEY, doc],
        );
    });
}

/// A room's settings as one version (`change.schema.json`'s
/// `room_lighting`), read from `home.db`; none when it has none.
pub fn snap(home: &rusqlite::Connection, subject: &str) -> Option<Json> {
    let doc: String = home
        .query_row("SELECT doc FROM room_lighting WHERE place = ?1", [subject], |r| {
            r.get(0)
        })
        .ok()?;
    Settings::of(&doc).map(|s| s.version())
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/room-lighting", get(list))
        .route(
            "/room-lighting/{place}",
            get(get_one).put(put_one).delete(delete_one),
        )
        .route("/room-lighting/{place}/runs", get(runs))
        .route("/room-lighting/{place}/release", post(release))
}

/// One room's Room Lighting as the API's `RoomLighting`.
pub fn room_json(m: &Model, room: &str, now: i64) -> Option<Json> {
    let (home, s) = m.room_lighting.rooms.get(room)?;
    let place = m.places.get(room)?;
    let mut s = s.clone();
    let exists = |d: &str| m.devices.get(d).is_some_and(|x| &x.home == home);
    s.lights.retain(|r| exists(&r.device));
    s.sensors.retain(|x| exists(&x.device));
    if s.dark.as_ref().is_some_and(|d| !exists(&d.device)) {
        s.dark = None;
    }
    let st = m.room_lighting.state.get(room).cloned().unwrap_or_default();
    let started = m.room_lighting.started;
    let mut v = serde_json::to_value(&s).unwrap_or(Json::Null);
    v["place"] = json!(room);
    v["name"] = json!(place.name);
    let mut state = json!({
        "occupied": occupied(m, &s),
        "lights_on": lights_on_since(m, &s).is_some(),
    });
    if let Some((p, ..)) = period_at(m, home, &s, now) {
        state["period"] = json!(p.name);
    }
    if let Some(h) = st.held_since {
        state["held_until"] = json!(format_rfc3339(h + s.hold_ms()));
    }
    if let Some((t, what)) = next_at(m, home, &s, &st, started, now) {
        state["next"] = json!({ "what": what, "at": format_rfc3339(t.max(now)) });
    }
    let unreachable: Vec<Json> = s
        .lights
        .iter()
        .map(|r| (&r.device, &r.part))
        .chain(s.sensors.iter().map(|x| (&x.device, &x.part)))
        .filter(|(d, _)| {
            m.devices
                .get(*d)
                .is_some_and(|x| x.info.availability == proto::Availability::Offline)
        })
        .map(|(d, p)| json!({ "device": d, "part": p }))
        .collect();
    state["unreachable"] = Json::Array(unreachable);
    v["state"] = state;
    if let Some(r) = st.runs.front() {
        v["last_run"] = r.json();
    }
    Some(v)
}

/// Every room's of a home that the asker may see.
pub fn list_json(m: &Model, p: &Principal, now: i64) -> Json {
    Json::Array(
        m.room_lighting
            .rooms
            .iter()
            .filter(|(r, (h, _))| h == &p.home && p.place_right(m, r) >= Right::See)
            .filter_map(|(r, _)| room_json(m, r, now))
            .collect(),
    )
}

/// Tells the pages that show a home's Room Lighting.
pub fn publish(core: &Core, home: &str) {
    core.bus.send(
        Topic::RoomLighting {
            home: home.to_owned(),
        },
        Json::Null,
    );
}

fn room_of(m: &Model, p: &Principal, place: &str, need: Right) -> Result<(), ApiError> {
    let kind = m.places.get(place).map(|x| x.kind.as_str());
    if !p.has_place(m, place)
        || !matches!(kind, Some("room" | "zone"))
        || p.place_right(m, place) < Right::See
    {
        return Err(ApiError::not_found("room"));
    }
    if p.place_right(m, place) < need {
        return Err(ApiError::forbidden("you may not change this room's lighting"));
    }
    Ok(())
}

async fn list(State(core): St, Auth(p): Auth) -> R {
    let m = lock(&core.model);
    ok(list_json(&m, &p, now_ms()))
}

async fn get_one(State(core): St, Auth(p): Auth, Path(place): Path<String>) -> R {
    let m = lock(&core.model);
    room_of(&m, &p, &place, Right::See)?;
    room_json(&m, &place, now_ms())
        .map(ok)
        .unwrap_or_else(|| Err(ApiError::not_found("room lighting")))
}

async fn runs(State(core): St, Auth(p): Auth, Path(place): Path<String>) -> R {
    let m = lock(&core.model);
    room_of(&m, &p, &place, Right::See)?;
    if !m.room_lighting.rooms.contains_key(&place) {
        return Err(ApiError::not_found("room lighting"));
    }
    let list = m
        .room_lighting
        .state
        .get(&place)
        .map(|st| st.runs.iter().map(Run::json).collect())
        .unwrap_or_default();
    ok(Json::Array(list))
}

async fn put_one(State(core): St, Auth(p): Auth, Path(place): Path<String>, Body(s): Body<Settings>) -> R {
    {
        let m = lock(&core.model);
        room_of(&m, &p, &place, Right::Configure)?;
        s.check(&m, &p.home)?;
        let count = m
            .room_lighting
            .rooms
            .values()
            .filter(|(h, _)| h == &p.home)
            .count();
        if !m.room_lighting.rooms.contains_key(&place) && count >= MAX_ROOMS {
            return Err(ApiError::invalid(
                "",
                format!("at most {MAX_ROOMS} rooms with Room Lighting"),
            ));
        }
    }
    let (home, by, doc, room) = (
        p.home.clone(),
        p.person.clone(),
        s.version().to_string(),
        place.clone(),
    );
    core.db
        .call(move |dbs| {
            let before = snap(&dbs.home, &room);
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO room_lighting (place, home, doc) VALUES (?1, ?2, ?3)",
                    params![room, home, doc],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "room_lighting.changed", &room, before)
        })
        .await?;
    {
        let mut m = lock(&core.model);
        m.room_lighting.rooms.insert(place.clone(), (p.home.clone(), s));
        // New settings start from what the room is now: no hold, the period
        // of now, the moment worked out again.
        let st = m.room_lighting.state.entry(place.clone()).or_default();
        st.held_since = None;
        st.armed = None;
        st.period = None;
    }
    save(&core);
    publish(&core, &p.home);
    core.wake.notify_one();
    let m = lock(&core.model);
    room_json(&m, &place, now_ms())
        .map(ok)
        .unwrap_or_else(|| Err(ApiError::not_found("room lighting")))
}

async fn delete_one(State(core): St, Auth(p): Auth, Path(place): Path<String>) -> R {
    {
        let m = lock(&core.model);
        room_of(&m, &p, &place, Right::Configure)?;
        if !m.room_lighting.rooms.contains_key(&place) {
            return Err(ApiError::not_found("room lighting"));
        }
    }
    let (by, room) = (p.person.clone(), place.clone());
    core.db
        .call(move |dbs| {
            let before = snap(&dbs.home, &room);
            dbs.home
                .execute("DELETE FROM room_lighting WHERE place = ?1", params![room])
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "room_lighting.removed", &room, before)
        })
        .await?;
    {
        let mut m = lock(&core.model);
        m.room_lighting.rooms.remove(&place);
        m.room_lighting.state.remove(&place);
    }
    save(&core);
    publish(&core, &p.home);
    no_content()
}

async fn release(State(core): St, Auth(p): Auth, Path(place): Path<String>) -> R {
    {
        let mut m = lock(&core.model);
        room_of(&m, &p, &place, Right::Control)?;
        if !m.room_lighting.rooms.contains_key(&place) {
            return Err(ApiError::not_found("room lighting"));
        }
        if let Some(st) = m.room_lighting.state.get_mut(&place) {
            st.held_since = None;
            st.armed = None;
        }
    }
    save(&core);
    publish(&core, &p.home);
    core.wake.notify_one();
    let m = lock(&core.model);
    room_json(&m, &place, now_ms())
        .map(ok)
        .unwrap_or_else(|| Err(ApiError::not_found("room lighting")))
}

#[cfg(test)]
mod tests;
