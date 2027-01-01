//! Adaptive Lighting (docs/contracts/api.md, "Adaptive Lighting";
//! architecture.md, "Lighting without rules", A47): per home, the lights
//! that follow the sun's colour through the day by themselves.
//!
//! The colour of the day is a half sine from sunrise to sunset, warmest at
//! both ends and coolest at the middle of the day, and the warmest through
//! the night; with brightness, the level is 100 % by day and a half sine
//! down to the lowest level at the middle of the night. It moves in steps
//! of [`STEP_KELVIN`] and [`STEP_LEVEL`]: the core works out the moment of
//! the next step and sets one timer per home for it on the deadlines' task
//! ([`next_due`], [`due`]), at least [`MIN_GAP_MS`] after the step before.
//!
//! On the one command path ([`on_command`]) a command that turns on a light
//! that follows is preceded by the colour of the moment, and a colour (or a
//! followed level) from anything else pauses that light until it is turned
//! off. Its readings ([`on_readings`]) tell a light turned on outside HomeSM,
//! which is sent the colour at once, and a colour set at the light, which
//! pauses it too. Pauses are kept in `state.db`.
//!
//! The settings are a document with a format number in `home.db`
//! (`adaptive_lighting`, by home), in the record of changes as
//! `adaptive_lighting.changed` and undone like any change.

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::{get, post};
use homesm_base::sun::{SunDay, sun_day};
use homesm_base::time::{DAY, HOUR, format_rfc3339, now_ms};
use homesm_base::{Cause, CauseBy, Color, Data};
use homesm_protocol as proto;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use crate::api::{ApiError, Auth, Body, R, St, ok};
use crate::commands::{self, Who};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::{DeviceRec, Model, Right};

/// The format of the stored settings.
pub const FORMAT: i64 = 1;
/// The cause of what Adaptive Lighting sends.
pub const CAUSE_ID: &str = "adaptive_lighting";
/// The colour moves in steps of this many kelvin.
pub const STEP_KELVIN: f64 = 100.0;
/// The level moves in steps of this many percent.
pub const STEP_LEVEL: f64 = 5.0;
/// Two steps are at least this far apart.
pub const MIN_GAP_MS: i64 = 60_000;
/// A step fades over this long where the part fades.
pub const TRANSITION: &str = "PT5S";
/// A reading this soon after a command of Adaptive Lighting's own to the
/// part is its own.
pub const OWN_MS: i64 = 5_000;
/// A colour temperature within this of what was sent last is its own.
pub const KELVIN_TOLERANCE: f64 = 50.0;
/// A colour within this of what was sent last, in `x` and in `y`, is its own.
pub const XY_TOLERANCE: f64 = 0.01;
/// A level within this of what was sent last is its own, in percent.
pub const LEVEL_TOLERANCE: f64 = 2.0;
/// Places, single lights and exceptions the settings name at most.
pub const MAX_PLACES: usize = 50;
pub const MAX_LIGHTS: usize = 200;
pub const MAX_EXCEPT: usize = 200;
/// The key of the pauses in `state.db`'s `lighting_state`.
const PAUSES_KEY: &str = "adaptive_paused";
/// The sun's centre below the horizon at sunrise and sunset, as the `sun`
/// triggers have it.
const SUNRISE_DEPRESSION: f64 = 0.833;
/// Without a step in sight (the sun stays up or down), the next one is
/// looked for again after this long.
const LOOK_AGAIN_MS: i64 = DAY;
/// Two sun events further apart than this are not one day or night: the
/// sun stayed up or down in between.
const LONGEST_SPAN_MS: i64 = 26 * HOUR;

fn warmest() -> f64 {
    2200.0
}
fn coolest() -> f64 {
    5000.0
}
fn lowest_level() -> f64 {
    30.0
}

/// A device's part.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartRef {
    pub device: String,
    pub part: String,
}

/// A home's Adaptive Lighting, as the API takes and gives it
/// (`AdaptiveLightingSettings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Places whose lights follow, each with the places inside it.
    #[serde(default)]
    pub places: Vec<String>,
    /// Single lights that follow.
    #[serde(default)]
    pub lights: Vec<PartRef>,
    /// Lights in those places that do not.
    #[serde(default)]
    pub except: Vec<PartRef>,
    #[serde(default = "warmest")]
    pub warmest: f64,
    #[serde(default = "coolest")]
    pub coolest: f64,
    #[serde(default)]
    pub brightness: bool,
    #[serde(default = "lowest_level")]
    pub lowest_level: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            places: Vec::new(),
            lights: Vec::new(),
            except: Vec::new(),
            warmest: warmest(),
            coolest: coolest(),
            brightness: false,
            lowest_level: lowest_level(),
        }
    }
}

impl Settings {
    /// Whether any light may follow.
    pub fn any(&self) -> bool {
        !self.places.is_empty() || !self.lights.is_empty()
    }

    /// Whether a device's part is among those that follow: chosen alone, or
    /// in a chosen place, and not an exception.
    pub fn covers(&self, m: &Model, d: &DeviceRec, part: &str) -> bool {
        let is = |r: &PartRef| r.device == d.id && r.part == part;
        if self.except.iter().any(is) {
            return false;
        }
        self.lights.iter().any(is)
            || d.place
                .as_deref()
                .is_some_and(|p| self.places.iter().any(|q| m.place_contains(q, p)))
    }

    /// As one version: the stored document, with its format.
    fn version(&self) -> Json {
        let mut v = serde_json::to_value(self).unwrap_or(Json::Null);
        v["format"] = json!(FORMAT);
        v
    }

    /// Reads a stored document; one that cannot be read is the defaults.
    fn of(text: &str) -> Settings {
        let Ok(Json::Object(mut o)) = serde_json::from_str::<Json>(text) else {
            return Settings::default();
        };
        o.remove("format");
        serde_json::from_value(Json::Object(o)).unwrap_or_default()
    }

    /// The settings as the API checks them: `at` names the field at fault.
    fn check(&self, m: &Model, home: &str) -> Result<(), ApiError> {
        if self.places.len() > MAX_PLACES {
            return Err(ApiError::invalid(
                "/places",
                format!("at most {MAX_PLACES} places"),
            ));
        }
        for (i, p) in self.places.iter().enumerate() {
            if m.place_home(p) != Some(home) {
                return Err(ApiError::invalid(
                    format!("/places/{i}"),
                    "no such place in this home",
                ));
            }
            if self.places[..i].contains(p) {
                return Err(ApiError::invalid(
                    format!("/places/{i}"),
                    "this place is named twice",
                ));
            }
        }
        for (list, at, max) in [
            (&self.lights, "lights", MAX_LIGHTS),
            (&self.except, "except", MAX_EXCEPT),
        ] {
            if list.len() > max {
                return Err(ApiError::invalid(
                    format!("/{at}"),
                    format!("at most {max} lights"),
                ));
            }
            for (i, r) in list.iter().enumerate() {
                let found = m
                    .devices
                    .get(&r.device)
                    .filter(|d| d.home == home)
                    .and_then(|d| d.part(&r.part));
                if found.is_none() {
                    return Err(ApiError::invalid(
                        format!("/{at}/{i}"),
                        "no such light in this home",
                    ));
                }
                if list[..i].contains(r) {
                    return Err(ApiError::invalid(
                        format!("/{at}/{i}"),
                        "this light is named twice",
                    ));
                }
            }
        }
        let whole = |v: f64| v.fract() == 0.0;
        if !(1500.0..=9900.0).contains(&self.warmest) || !whole(self.warmest) {
            return Err(ApiError::invalid("/warmest", "whole kelvin from 1500 to 9900"));
        }
        if !(1600.0..=10000.0).contains(&self.coolest) || !whole(self.coolest) {
            return Err(ApiError::invalid("/coolest", "whole kelvin from 1600 to 10000"));
        }
        if self.coolest - self.warmest < STEP_KELVIN {
            return Err(ApiError::invalid(
                "/coolest",
                "at least 100 K cooler than the warmest",
            ));
        }
        if !(1.0..=100.0).contains(&self.lowest_level) || !whole(self.lowest_level) {
            return Err(ApiError::invalid(
                "/lowest_level",
                "a whole percent from 1 to 100",
            ));
        }
        Ok(())
    }

    /// The colour and level of a share of the day (`share`, from -1 at the
    /// middle of the night through 0 at sunrise and sunset to 1 at the
    /// middle of the day), in their steps.
    pub fn moment(&self, share: f64) -> Moment {
        let day = share.clamp(0.0, 1.0);
        let k = self.warmest + (self.coolest - self.warmest) * day;
        let kelvin =
            (self.warmest + ((k - self.warmest) / STEP_KELVIN).round() * STEP_KELVIN).min(self.coolest);
        let level = if self.brightness {
            let night = (-share).clamp(0.0, 1.0);
            let l = 100.0 - (100.0 - self.lowest_level) * night;
            (self.lowest_level + ((l - self.lowest_level) / STEP_LEVEL).round() * STEP_LEVEL).min(100.0)
        } else {
            100.0
        };
        Moment { kelvin, level }
    }
}

/// The colour and level of a moment, before each light's own range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moment {
    pub kelvin: f64,
    pub level: f64,
}

// ------------------------------------------------------------------ the sun's day

/// Sunrises and sunsets around a moment, at a place.
#[derive(Debug, Clone)]
pub struct SunTimes {
    /// (instant, whether it is a sunrise), in order.
    events: Vec<(i64, bool)>,
    latitude: f64,
    longitude: f64,
}

impl SunTimes {
    /// The sun's events from two days before `at` to three days after.
    pub fn around(at: i64, latitude: f64, longitude: f64) -> SunTimes {
        let day0 = at.div_euclid(DAY);
        let mut events = Vec::new();
        for d in day0 - 2..=day0 + 3 {
            if let SunDay::RisesAndSets { rise, set, .. } =
                sun_day(d, latitude, longitude, SUNRISE_DEPRESSION)
            {
                events.push((rise, true));
                events.push((set, false));
            }
        }
        events.sort_unstable();
        events.dedup();
        SunTimes {
            events,
            latitude,
            longitude,
        }
    }

    /// The day or night `t` is in: its start, its end and whether it is a
    /// day; none when the sun stays up or down.
    fn span(&self, t: i64) -> Option<(i64, i64, bool)> {
        let prev = self.events.iter().rev().find(|e| e.0 <= t)?;
        let next = self.events.iter().find(|e| e.0 > t)?;
        (prev.1 != next.1 && next.0 - prev.0 <= LONGEST_SPAN_MS).then_some((prev.0, next.0, prev.1))
    }

    /// The share of the day at `t`: 0 at sunrise and sunset, 1 at the
    /// middle of the day, -1 at the middle of the night; 1 or -1 where the
    /// sun stays up or down.
    pub fn share(&self, t: i64) -> f64 {
        match self.span(t) {
            Some((a, b, day)) => {
                let s = (PI * (t - a) as f64 / (b - a) as f64).sin();
                if day { s } else { -s }
            }
            None => match sun_day(
                t.div_euclid(DAY),
                self.latitude,
                self.longitude,
                SUNRISE_DEPRESSION,
            ) {
                SunDay::Up => 1.0,
                _ => -1.0,
            },
        }
    }

    /// The moments after `now` at which the share turns: each sunrise and
    /// sunset and the middle between two. Between two of them it only rises
    /// or only falls.
    fn turns(&self, now: i64) -> Vec<i64> {
        let mut out = Vec::new();
        for w in self.events.windows(2) {
            let (a, b) = (w[0].0, w[1].0);
            for t in [a, a + (b - a) / 2, b] {
                if t > now && !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        out.sort_unstable();
        out
    }
}

/// The first moment after `now` at which the colour or the level of the
/// settings changes, to the second; none in the days the sun's events are
/// known for.
pub fn next_change(s: &Settings, sun: &SunTimes, now: i64) -> Option<i64> {
    let q = |t: i64| s.moment(sun.share(t));
    let start = q(now);
    let mut a = now;
    for b in sun.turns(now) {
        if q(b) != start {
            // Between two turns the moment moves one way: the first second
            // of the new one is found by halving.
            let (mut lo, mut hi) = (a, b);
            while hi - lo > 1000 {
                let mid = lo + (hi - lo) / 2;
                if q(mid) == start {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return Some(hi);
        }
        a = b;
    }
    None
}

/// The white of a colour temperature as a colour: a point on the line of
/// white light (the Planckian locus), by the cubic approximation of Kim et
/// al., from 1667 K to 25000 K.
pub fn white_xy(kelvin: f64) -> [f64; 2] {
    let t = kelvin.clamp(1667.0, 25000.0);
    let (t2, t3) = (t * t, t * t * t);
    let x = if t <= 4000.0 {
        -0.266_123_9e9 / t3 - 0.234_358_9e6 / t2 + 0.877_695_6e3 / t + 0.179_910
    } else {
        -3.025_846_9e9 / t3 + 2.107_037_9e6 / t2 + 0.222_634_7e3 / t + 0.240_390
    };
    let (x2, x3) = (x * x, x * x * x);
    let y = if t <= 2222.0 {
        -1.106_381_4 * x3 - 1.348_110_20 * x2 + 2.185_558_32 * x - 0.202_196_83
    } else if t <= 4000.0 {
        -0.954_947_6 * x3 - 1.374_185_93 * x2 + 2.091_370_15 * x - 0.167_488_67
    } else {
        3.081_758_0 * x3 - 5.873_386_70 * x2 + 3.751_129_97 * x - 0.370_014_83
    };
    let r = |v: f64| (v * 10_000.0).round() / 10_000.0;
    [r(x), r(y)]
}

// ------------------------------------------------------------------ each light

/// How a light's colour is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum With {
    ColorTemperature,
    Color,
}

/// What of a light follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Follows {
    pub color: Option<With>,
    pub level: bool,
}

/// What of a light follows, if it is a light that can: one with
/// `color_temperature` or `color`, or `level` while brightness follows.
pub fn follows(s: &Settings, d: &DeviceRec, part: &str) -> Option<Follows> {
    if d.part_kind(part) != "light" {
        return None;
    }
    let color = if d.part_capability(part, "color_temperature").is_some() {
        Some(With::ColorTemperature)
    } else if d.part_capability(part, "color").is_some() {
        Some(With::Color)
    } else {
        None
    };
    let level = s.brightness && d.part_capability(part, "level").is_some();
    (color.is_some() || level).then_some(Follows { color, level })
}

/// What one light is given at a moment: its colour within its own range
/// and quiet hours, and its level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub kelvin: Option<f64>,
    pub xy: Option<[f64; 2]>,
    pub level: Option<f64>,
}

fn limit(d: &DeviceRec, part: &str, capability: &str, value: &str) -> (Option<f64>, Option<f64>) {
    d.part_capability(part, capability)
        .and_then(|pc| pc.limits.get(value))
        .map_or((None, None), |l| (l.min, l.max))
}

/// The home's quiet hours, while they are on and apply to the device.
fn quiet_of<'a>(m: &'a Model, d: &DeviceRec, now: i64) -> Option<&'a crate::quiet::Settings> {
    m.quiet
        .homes
        .get(&d.home)
        .filter(|q| q.on_at(m.tz_of(&d.home), now) && q.covers(m, d.place.as_deref()))
}

/// The moment's colour temperature for a light, no cooler than warm white
/// during quiet hours, before its own range.
fn quiet_kelvin(m: &Model, d: &DeviceRec, part: &str, kelvin: f64, now: i64) -> f64 {
    let (kmin, _) = limit(d, part, "color_temperature", "kelvin");
    match quiet_of(m, d, now).filter(|q| q.warm_light) {
        Some(_) => kelvin.min(crate::quiet::WARM_KELVIN.max(kmin.unwrap_or(f64::MIN))),
        None => kelvin,
    }
}

/// A light's target at a moment, with quiet hours where they apply to it.
pub fn target(m: &Model, f: Follows, d: &DeviceRec, part: &str, at: Moment, now: i64) -> Target {
    let quiet = quiet_of(m, d, now);
    let (kmin, kmax) = limit(d, part, "color_temperature", "kelvin");
    let kelvin = quiet_kelvin(m, d, part, at.kelvin, now);
    let mut level = at.level;
    let (lmin, _) = limit(d, part, "level", "level");
    if let Some(q) = quiet {
        level = level.min(q.light_level.max(lmin.unwrap_or(f64::MIN)));
    }
    Target {
        kelvin: (f.color == Some(With::ColorTemperature)).then(|| {
            kelvin.clamp(
                kmin.unwrap_or(1000.0),
                kmax.unwrap_or(10_000.0).max(kmin.unwrap_or(1000.0)),
            )
        }),
        xy: (f.color == Some(With::Color)).then(|| white_xy(kelvin)),
        level: f.level.then_some(level),
    }
}

/// What is paused of a light until it is turned off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paused {
    #[serde(default)]
    pub color: bool,
    #[serde(default)]
    pub level: bool,
}

/// What Adaptive Lighting last sent a light, and when.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Sent {
    target: Target,
    at: i64,
}

/// Every home's settings, the pauses, what was last sent each light, and
/// the next step each home is armed for.
#[derive(Debug, Default)]
pub struct Adaptive {
    pub homes: BTreeMap<String, Settings>,
    pub paused: BTreeMap<(String, String), Paused>,
    /// At most one entry per light that follows: an entry goes when the
    /// light no longer follows at the next step.
    sent: HashMap<(String, String), Sent>,
    armed: BTreeMap<String, i64>,
    /// The last step of each home, and its moment.
    last: BTreeMap<String, (i64, Moment)>,
}

impl Adaptive {
    /// A home's settings; the defaults (nothing follows) when it has none.
    pub fn of(&self, home: &str) -> Settings {
        self.homes.get(home).cloned().unwrap_or_default()
    }
    /// A home that is gone takes its settings with it.
    pub fn remove(&mut self, home: &str) {
        self.homes.remove(home);
        self.armed.remove(home);
        self.last.remove(home);
    }
    /// The next step of every home is worked out again: the time zone,
    /// the location or quiet hours changed.
    pub fn rearm(&mut self) {
        self.armed.clear();
    }
    /// What is paused of a light.
    pub fn paused_of(&self, device: &str, part: &str) -> Paused {
        self.paused
            .get(&(device.to_owned(), part.to_owned()))
            .copied()
            .unwrap_or_default()
    }
    fn set_paused(&mut self, device: &str, part: &str, p: Paused) -> bool {
        let key = (device.to_owned(), part.to_owned());
        let before = self.paused.get(&key).copied().unwrap_or_default();
        if p == Paused::default() {
            self.paused.remove(&key);
        } else {
            self.paused.insert(key, p);
        }
        before != p
    }
}

/// A light that follows, with what of it does, as the settings name it.
pub struct Light<'a> {
    pub d: &'a DeviceRec,
    pub part: &'a str,
    pub follows: Follows,
}

/// Every light of a home that follows.
pub fn lights<'a>(m: &'a Model, home: &str, s: &Settings) -> Vec<Light<'a>> {
    let mut out = Vec::new();
    if !s.any() {
        return out;
    }
    for d in m.devices.values().filter(|d| d.home == home) {
        for p in &d.info.parts {
            if s.covers(m, d, &p.part)
                && let Some(f) = follows(s, d, &p.part)
            {
                out.push(Light {
                    d,
                    part: &p.part,
                    follows: f,
                });
            }
        }
    }
    out
}

/// The moment of a home now, without its location none.
pub fn moment_of(m: &Model, home: &str, s: &Settings, now: i64) -> Option<(Moment, SunTimes)> {
    let (lat, lon) = m.location_of(home)?;
    let sun = SunTimes::around(now, lat, lon);
    Some((s.moment(sun.share(now)), sun))
}

fn reading(m: &Model, d: &str, part: &str, capability: &str, value: &str) -> Option<Data> {
    m.values
        .get(&(
            d.to_owned(),
            part.to_owned(),
            capability.to_owned(),
            value.to_owned(),
        ))
        .map(|v| v.data.clone())
}

fn is_on(m: &Model, d: &DeviceRec, part: &str) -> Option<bool> {
    if d.part_capability(part, "onoff").is_none() {
        return Some(true);
    }
    reading(m, &d.id, part, "onoff", "on").and_then(|v| v.as_bool())
}

fn xy_of(v: &Data) -> Option<[f64; 2]> {
    match v {
        Data::Color(c) => c.xy,
        _ => None,
    }
}

/// One command Adaptive Lighting sends: device, part, capability, command
/// and its arguments.
pub type Send = (String, String, &'static str, &'static str, Map<String, Json>);

/// The commands that bring a light from what it shows to its target,
/// leaving out what is paused and what is already so; with a transition
/// where the part fades.
fn sends_for(m: &Model, d: &DeviceRec, part: &str, t: &Target, paused: Paused, fade: bool) -> Vec<Send> {
    let mut out = Vec::new();
    let with = |mut a: Map<String, Json>| {
        if fade
            && d.part_capability(part, "level")
                .is_some_and(|pc| pc.features.iter().any(|f| f == "transition"))
        {
            a.insert("transition".into(), json!(TRANSITION));
        }
        a
    };
    if !paused.color {
        if let Some(k) = t.kelvin {
            let now = reading(m, &d.id, part, "color_temperature", "kelvin").and_then(|v| v.as_f64());
            if now.is_none_or(|n| (n - k).abs() > KELVIN_TOLERANCE) {
                out.push((
                    d.id.clone(),
                    part.to_owned(),
                    "color_temperature",
                    "set_color_temperature",
                    with(Map::from_iter([("kelvin".to_owned(), json!(k))])),
                ));
            }
        }
        if let Some([x, y]) = t.xy {
            let now = reading(m, &d.id, part, "color", "color").as_ref().and_then(xy_of);
            if now.is_none_or(|[a, b]| (a - x).abs() > XY_TOLERANCE || (b - y).abs() > XY_TOLERANCE) {
                out.push((
                    d.id.clone(),
                    part.to_owned(),
                    "color",
                    "set_color",
                    with(Map::from_iter([("color".to_owned(), json!({ "xy": [x, y] }))])),
                ));
            }
        }
    }
    if !paused.level
        && let Some(l) = t.level
    {
        let now = reading(m, &d.id, part, "level", "level").and_then(|v| v.as_f64());
        if now.is_none_or(|n| (n - l).abs() > LEVEL_TOLERANCE) {
            out.push((
                d.id.clone(),
                part.to_owned(),
                "level",
                "set_level",
                with(Map::from_iter([("level".to_owned(), json!(l))])),
            ));
        }
    }
    out
}

// ------------------------------------------------------------------ the command path

/// What Adaptive Lighting does with one command on the command path: the
/// commands sent before it (the colour, and the level, before a light that
/// follows comes on), and what it pauses.
#[derive(Debug, Default, PartialEq)]
pub struct OnCommand {
    pub before: Vec<(&'static str, &'static str, BTreeMap<String, Data>)>,
    pause: Option<Paused>,
    sent: Option<Target>,
}

/// What a command to a part means for Adaptive Lighting. A command of its
/// own changes nothing.
#[allow(clippy::too_many_arguments)]
pub fn on_command(
    m: &Model,
    d: &DeviceRec,
    part: &str,
    capability: &str,
    command: &str,
    cause: &Cause,
    now: i64,
) -> OnCommand {
    let mut out = OnCommand::default();
    if cause.by == CauseBy::System && cause.id.as_deref() == Some(CAUSE_ID) {
        return out;
    }
    let Some(s) = m.adaptive.homes.get(&d.home) else {
        return out;
    };
    if !s.covers(m, d, part) {
        return out;
    }
    let Some(f) = follows(s, d, part) else {
        return out;
    };
    let paused = m.adaptive.paused_of(&d.id, part);
    let off = is_on(m, d, part) != Some(true);
    let turns_on = off
        && matches!(
            (capability, command),
            ("onoff", "turn_on") | ("onoff", "toggle") | ("level", "set_level")
        );
    // A colour, or a level that follows, from anything else is paused.
    let mut p = paused;
    match (capability, command) {
        ("color_temperature", "set_color_temperature")
        | ("color", "set_color")
        | ("light_effect", "set_effect") => {
            p.color = f.color.is_some();
        }
        ("stored_scenes", "recall") => {
            p.color = f.color.is_some();
            p.level = f.level;
        }
        ("level", "set_level") => p.level = f.level,
        _ => {}
    }
    if p != paused {
        out.pause = Some(p);
    }
    if !turns_on {
        return out;
    }
    let Some((at, _)) = moment_of(m, &d.home, s, now) else {
        return out;
    };
    let mut t = target(m, f, d, part, at, now);
    if p.color {
        t.kelvin = None;
        t.xy = None;
    }
    // A command that sets its own level keeps it.
    if p.level || capability == "level" {
        t.level = None;
    }
    if let Some(k) = t.kelvin {
        out.before.push((
            "color_temperature",
            "set_color_temperature",
            BTreeMap::from([("kelvin".to_owned(), Data::Number(k))]),
        ));
    }
    if let Some(xy) = t.xy {
        out.before.push((
            "color",
            "set_color",
            BTreeMap::from([(
                "color".to_owned(),
                Data::Color(Color {
                    xy: Some(xy),
                    hs: None,
                    rgb: None,
                }),
            )]),
        ));
    }
    if let Some(l) = t.level {
        out.before.push((
            "level",
            "set_level",
            BTreeMap::from([("level".to_owned(), Data::Number(l))]),
        ));
    }
    if !out.before.is_empty() {
        out.sent = Some(t);
    }
    out
}

impl OnCommand {
    /// What the light's module is told for `command`. What is sent before
    /// may turn a light on by itself, and a toggle would turn it off again.
    pub fn told<'a>(&self, command: &'a str) -> &'a str {
        if command == "toggle" && !self.before.is_empty() {
            "turn_on"
        } else {
            command
        }
    }

    /// Keeps what the command paused and what was sent before it; whether
    /// the pauses changed.
    pub fn apply(&self, m: &mut Model, device: &str, part: &str, now: i64) -> bool {
        if let Some(t) = self.sent {
            m.adaptive
                .sent
                .insert((device.to_owned(), part.to_owned()), Sent { target: t, at: now });
        }
        match self.pause {
            Some(p) => m.adaptive.set_paused(device, part, p),
            None => false,
        }
    }
}

/// Whether Adaptive Lighting sent a light something within [`OWN_MS`]: what
/// the light reports then is its own, the colour sent before it came on
/// included, which has no operation of its own.
pub fn sent_lately(m: &Model, device: &str, part: &str, now: i64) -> bool {
    m.adaptive
        .sent
        .get(&(device.to_owned(), part.to_owned()))
        .is_some_and(|s| now - s.at <= OWN_MS)
}

/// The cause of what Adaptive Lighting sends.
pub fn cause() -> Cause {
    Cause::new(CauseBy::System, CAUSE_ID)
}

// ------------------------------------------------------------------ readings

/// What the lights reported: a light that follows and was turned on is
/// sent the colour of the moment when it shows another; one turned off
/// ends its pause; a colour (or followed level) it shows that Adaptive
/// Lighting did not send pauses it. `changes` are the changed readings
/// with their causes, as the core passes them on.
pub fn on_readings(
    core: &Arc<Core>,
    changes: &[(crate::model::ValueKey, Option<Data>, Data, Option<Cause>)],
) {
    let now = now_ms();
    let mut sends: Vec<(String, Send)> = Vec::new();
    let mut paused_changed: Vec<String> = Vec::new();
    {
        let mut m = lock(&core.model);
        if m.adaptive.homes.is_empty() {
            return;
        }
        for (key, old, new, cause) in changes {
            let (device, part, capability, value) = (&key.0, &key.1, key.2.as_str(), key.3.as_str());
            if !matches!(
                (capability, value),
                ("onoff", "on") | ("color_temperature", "kelvin") | ("color", "color") | ("level", "level")
            ) || old.is_none()
            {
                continue;
            }
            let Some(d) = m.devices.get(device) else { continue };
            let Some(s) = m.adaptive.homes.get(&d.home) else {
                continue;
            };
            if !s.covers(&m, d, part) {
                continue;
            }
            let Some(f) = follows(s, d, part) else { continue };
            let home = d.home.clone();
            let ours = cause
                .as_ref()
                .is_some_and(|c| c.by == CauseBy::System && c.id.as_deref() == Some(CAUSE_ID));
            let sent = m.adaptive.sent.get(&(device.clone(), part.clone())).copied();
            let recent = sent.is_some_and(|x| now - x.at <= OWN_MS);
            if (capability, value) == ("onoff", "on") {
                match new.as_bool() {
                    Some(false) => {
                        if m.adaptive.set_paused(device, part, Paused::default()) {
                            paused_changed.push(home);
                        }
                    }
                    Some(true) if old.as_ref().and_then(Data::as_bool) == Some(false) && !recent => {
                        let paused = m.adaptive.paused_of(device, part);
                        let Some(d) = m.devices.get(device) else { continue };
                        if let Some((at, _)) = moment_of(&m, &home, s, now) {
                            let t = target(&m, f, d, part, at, now);
                            for x in sends_for(&m, d, part, &t, paused, false) {
                                sends.push((home.clone(), x));
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }
            if ours || recent || is_on(&m, d, part) != Some(true) {
                continue;
            }
            // Within what was sent last: its own.
            let near = sent.is_some_and(|x| match value {
                "kelvin" => x
                    .target
                    .kelvin
                    .zip(new.as_f64())
                    .is_some_and(|(a, b)| (a - b).abs() <= KELVIN_TOLERANCE),
                "color" => x.target.xy.zip(xy_of(new)).is_some_and(|([a, b], [c, e])| {
                    (a - c).abs() <= XY_TOLERANCE && (b - e).abs() <= XY_TOLERANCE
                }),
                _ => x
                    .target
                    .level
                    .zip(new.as_f64())
                    .is_some_and(|(a, b)| (a - b).abs() <= LEVEL_TOLERANCE),
            });
            if near {
                continue;
            }
            let mut p = m.adaptive.paused_of(device, part);
            match value {
                "level" if f.level => p.level = true,
                "kelvin" | "color" if f.color.is_some() => p.color = true,
                _ => continue,
            }
            if m.adaptive.set_paused(device, part, p) {
                paused_changed.push(home);
            }
        }
        for (_, (d, p, ..)) in &sends {
            let t = target_now(&m, d, p, now);
            if let Some(t) = t {
                m.adaptive
                    .sent
                    .insert((d.clone(), p.clone()), Sent { target: t, at: now });
            }
        }
    }
    paused_changed.sort();
    paused_changed.dedup();
    if !paused_changed.is_empty() {
        save_pauses(core);
        for h in &paused_changed {
            publish(core, h);
        }
    }
    let mut by_home: BTreeMap<String, Vec<Send>> = BTreeMap::new();
    for (h, x) in sends {
        by_home.entry(h).or_default().push(x);
    }
    for (h, list) in by_home {
        send(core, &h, list);
    }
}

/// A light's target now, if it follows.
fn target_now(m: &Model, device: &str, part: &str, now: i64) -> Option<Target> {
    let d = m.devices.get(device)?;
    let s = m.adaptive.homes.get(&d.home)?;
    let f = follows(s, d, part).filter(|_| s.covers(m, d, part))?;
    let (at, _) = moment_of(m, &d.home, s, now)?;
    Some(target(m, f, d, part, at, now))
}

// ------------------------------------------------------------------ steps

/// The next moment of a home's step: the colour or the level changes, or
/// quiet hours begin or end; at least [`MIN_GAP_MS`] after the last step.
fn next_of(m: &Model, home: &str, s: &Settings, now: i64) -> Option<i64> {
    let (_, sun) = moment_of(m, home, s, now)?;
    let quiet = m
        .quiet
        .hours(home)
        .and_then(|q| q.next_change(m.tz_of(home), now));
    let next = [next_change(s, &sun, now), quiet]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(now + LOOK_AGAIN_MS);
    let floor = m
        .adaptive
        .last
        .get(home)
        .map_or(i64::MIN, |(at, _)| at + MIN_GAP_MS);
    Some(next.max(floor))
}

/// The next step of any home whose lights follow: on the deadlines' timer.
pub fn next_due(core: &Core) -> Option<i64> {
    if core.is_safe_mode() {
        return None;
    }
    let now = now_ms();
    let mut m = lock(&core.model);
    let todo: Vec<(String, i64)> = m
        .adaptive
        .homes
        .iter()
        .filter(|(h, s)| s.any() && !m.adaptive.armed.contains_key(*h))
        .filter_map(|(h, s)| Some((h.clone(), next_of(&m, h, s, now)?)))
        .collect();
    m.adaptive.armed.extend(todo);
    m.adaptive.armed.values().min().copied()
}

/// Takes the steps of the homes whose moment has come; on every wake of the
/// deadlines' task.
pub fn due(core: &Arc<Core>) {
    let now = now_ms();
    let homes: Vec<String> = {
        let mut m = lock(&core.model);
        let homes: Vec<String> = m
            .adaptive
            .armed
            .iter()
            .filter(|(_, t)| **t <= now)
            .map(|(h, _)| h.clone())
            .collect();
        for h in &homes {
            m.adaptive.armed.remove(h);
        }
        homes
    };
    if core.is_safe_mode() {
        return;
    }
    for h in homes {
        step(core, &h, false);
    }
}

/// What a step sends in a home now: each light that follows, is on, is not
/// all paused and can be reached, what changed for it.
pub fn step_sends(m: &Model, home: &str, now: i64) -> Vec<Send> {
    let Some(s) = m.adaptive.homes.get(home) else {
        return Vec::new();
    };
    let Some((at, _)) = moment_of(m, home, s, now) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for l in lights(m, home, s) {
        if l.d.info.availability == proto::Availability::Offline || is_on(m, l.d, l.part) != Some(true) {
            continue;
        }
        let t = target(m, l.follows, l.d, l.part, at, now);
        let paused = m.adaptive.paused_of(&l.d.id, l.part);
        out.extend(sends_for(m, l.d, l.part, &t, paused, true));
    }
    out
}

/// A home's step: what changed is sent to its lights that are on, and the
/// next step is set. `forced` sends the moment even when it did not move
/// (new settings, a pause ended).
fn step(core: &Arc<Core>, home: &str, forced: bool) {
    let now = now_ms();
    let list = {
        let mut m = lock(&core.model);
        let Some(s) = m.adaptive.homes.get(home).cloned() else {
            return;
        };
        let Some((at, _)) = moment_of(&m, home, &s, now) else {
            return;
        };
        let moved = m.adaptive.last.get(home).is_none_or(|(_, x)| *x != at);
        if !moved && !forced {
            return;
        }
        if moved {
            m.adaptive.last.insert(home.to_owned(), (now, at));
        }
        let list = step_sends(&m, home, now);
        // What was sent, for telling its readings; lights that no longer
        // follow are forgotten.
        let mut kept: HashMap<(String, String), Sent> = HashMap::new();
        for l in lights(&m, home, &s) {
            let k = (l.d.id.clone(), l.part.to_owned());
            if let Some(x) = m.adaptive.sent.get(&k) {
                kept.insert(k, *x);
            }
        }
        for (d, p, ..) in &list {
            if let Some(t) = target_now(&m, d, p, now) {
                kept.insert((d.clone(), p.clone()), Sent { target: t, at: now });
            }
        }
        let others: Vec<(String, String)> = m
            .adaptive
            .sent
            .keys()
            .filter(|(d, _)| m.devices.get(d).is_some_and(|x| x.home != home))
            .cloned()
            .collect();
        for k in others {
            if let Some(x) = m.adaptive.sent.get(&k).copied() {
                kept.insert(k, x);
            }
        }
        m.adaptive.sent = kept;
        list
    };
    core.wake.notify_one();
    publish(core, home);
    if !list.is_empty() {
        send(core, home, list);
    }
}

/// Sends commands of Adaptive Lighting's own, one after another.
fn send(core: &Arc<Core>, home: &str, list: Vec<Send>) {
    let (core, home) = (core.clone(), home.to_owned());
    tokio::spawn(async move {
        let who = Who::home(&home);
        for (device, part, capability, command, args) in list {
            if let Err(e) = commands::command(
                &core,
                &who,
                &device,
                &part,
                capability,
                command,
                &args,
                commands::DEFAULT_TIMEOUT_MS,
                cause(),
                None,
            )
            .await
            {
                tracing::info!(
                    "adaptive lighting: {device} {part} was not sent its colour: {}",
                    e.message
                );
            }
        }
    });
}

// ------------------------------------------------------------------ storing

/// Reads every home's settings from `home.db` and the pauses from
/// `state.db`; a pause of a light that is off goes.
pub fn load(
    home: &rusqlite::Connection,
    state: &rusqlite::Connection,
    m: &Model,
) -> Result<Adaptive, String> {
    let mut st = home
        .prepare("SELECT home, doc FROM adaptive_lighting")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let paused: Vec<(PartRef, Paused)> = state
        .query_row(
            "SELECT doc FROM lighting_state WHERE key = ?1",
            [PAUSES_KEY],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|d| serde_json::from_str::<Vec<(PartRef, Paused)>>(&d).ok())
        .unwrap_or_default();
    let paused = paused
        .into_iter()
        .filter(|(r, _)| {
            m.devices
                .get(&r.device)
                .is_some_and(|d| is_on(m, d, &r.part) != Some(false))
        })
        .map(|(r, p)| ((r.device, r.part), p))
        .collect();
    Ok(Adaptive {
        homes: rows.into_iter().map(|(h, d)| (h, Settings::of(&d))).collect(),
        paused,
        ..Adaptive::default()
    })
}

/// A command paused a light, or ended its pause: kept, and its page told.
pub fn paused_changed(core: &Arc<Core>, device: &str) {
    save_pauses(core);
    let home = lock(&core.model).device_home(device).map(str::to_owned);
    if let Some(h) = home {
        publish(core, &h);
    }
}

/// Keeps the pauses in `state.db`.
fn save_pauses(core: &Arc<Core>) {
    let list: Vec<(PartRef, Paused)> = lock(&core.model)
        .adaptive
        .paused
        .iter()
        .map(|((d, p), x)| {
            (
                PartRef {
                    device: d.clone(),
                    part: p.clone(),
                },
                *x,
            )
        })
        .collect();
    let doc = serde_json::to_string(&list).unwrap_or_else(|_| "[]".into());
    core.db.post(move |dbs| {
        let _ = dbs.state.execute(
            "INSERT OR REPLACE INTO lighting_state (key, doc) VALUES (?1, ?2)",
            params![PAUSES_KEY, doc],
        );
    });
}

/// A home's settings as one version (`change.schema.json`'s
/// `adaptive_lighting`), read from `home.db`: the defaults when it has none.
pub fn snap(home: &rusqlite::Connection, subject: &str) -> Option<Json> {
    let doc: Option<String> = home
        .query_row(
            "SELECT doc FROM adaptive_lighting WHERE home = ?1",
            [subject],
            |r| r.get(0),
        )
        .ok();
    Some(doc.map_or_else(Settings::default, |d| Settings::of(&d)).version())
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/adaptive-lighting", get(get_settings).put(put_settings))
        .route("/adaptive-lighting/resume", post(resume))
}

fn light_json(m: &Model, l: &Light<'_>, at: Option<Moment>, now: i64) -> Json {
    let p = m.adaptive.paused_of(&l.d.id, l.part);
    let mut follows = Vec::new();
    if l.follows.color.is_some() {
        follows.push("color");
    }
    if l.follows.level {
        follows.push("level");
    }
    let mut paused = Vec::new();
    if p.color && l.follows.color.is_some() {
        paused.push("color");
    }
    if p.level && l.follows.level {
        paused.push("level");
    }
    let mut v = json!({ "device": l.d.id, "part": l.part, "follows": follows, "paused": paused });
    match l.follows.color {
        Some(With::ColorTemperature) => v["with"] = json!("color_temperature"),
        Some(With::Color) => v["with"] = json!("color"),
        None => {}
    }
    if let Some(at) = at {
        let t = target(m, l.follows, l.d, l.part, at, now);
        // A light set by colour shows the white of the moment's colour
        // temperature (within quiet hours).
        let kelvin = match l.follows.color {
            Some(With::ColorTemperature) => t.kelvin,
            Some(With::Color) => Some(quiet_kelvin(m, l.d, l.part, at.kelvin, now)),
            None => None,
        };
        if let Some(k) = kelvin {
            v["kelvin"] = json!(k.round() as i64);
        }
        if let Some(lv) = t.level {
            v["level"] = json!(lv.round() as i64);
        }
    }
    v
}

/// A home's Adaptive Lighting as the API's `AdaptiveLighting`: the
/// settings, with the places and lights that still exist, the moment and
/// each light that follows.
pub fn answer(m: &Model, home: &str, now: i64) -> Json {
    let mut s = m.adaptive.of(home);
    s.places.retain(|p| m.place_home(p) == Some(home));
    let exists = |r: &PartRef| {
        m.devices
            .get(&r.device)
            .is_some_and(|d| d.home == home && d.part(&r.part).is_some())
    };
    s.lights.retain(exists);
    s.except.retain(exists);
    let mut v = serde_json::to_value(&s).unwrap_or(Json::Null);
    let moment = moment_of(m, home, &s, now);
    v["needs_location"] = json!(moment.is_none());
    if let Some((at, sun)) = &moment {
        let mut n = json!({ "kelvin": at.kelvin.round() as i64, "level": at.level.round() as i64 });
        if let Some(t) = next_change(&s, sun, now) {
            n["next_step"] = json!(format_rfc3339(t));
        }
        v["now"] = n;
    }
    let at = moment.map(|(a, _)| a);
    v["following"] = Json::Array(
        lights(m, home, &s)
            .iter()
            .map(|l| light_json(m, l, at, now))
            .collect(),
    );
    v
}

/// Tells the pages that show a home's Adaptive Lighting.
pub fn publish(core: &Core, home: &str) {
    core.bus.send(
        Topic::AdaptiveLighting {
            home: home.to_owned(),
        },
        Json::Null,
    );
}

async fn get_settings(State(core): St, Auth(p): Auth) -> R {
    let m = lock(&core.model);
    ok(answer(&m, &p.home, now_ms()))
}

fn may_configure(p: &crate::api::Principal) -> Result<(), ApiError> {
    if p.is_admin() || p.rights.home >= Right::Configure {
        Ok(())
    } else {
        Err(ApiError::forbidden("you may not change Adaptive Lighting"))
    }
}

async fn put_settings(State(core): St, Auth(p): Auth, Body(s): Body<Settings>) -> R {
    may_configure(&p)?;
    s.check(&lock(&core.model), &p.home)?;
    let (home, by, doc) = (p.home.clone(), p.person.clone(), s.version().to_string());
    core.db
        .call(move |dbs| {
            let before = snap(&dbs.home, &home);
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO adaptive_lighting (home, doc) VALUES (?1, ?2)",
                    params![home, doc],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "adaptive_lighting.changed", &home, before)
        })
        .await?;
    {
        let mut m = lock(&core.model);
        m.adaptive.armed.remove(&p.home);
        m.adaptive.homes.insert(p.home.clone(), s);
    }
    // The lights that follow now and are on take the moment at once.
    step(&core, &p.home, true);
    let m = lock(&core.model);
    ok(answer(&m, &p.home, now_ms()))
}

async fn resume(State(core): St, Auth(p): Auth, Body(r): Body<PartRef>) -> R {
    let now = now_ms();
    let sends = {
        let mut m = lock(&core.model);
        if p.device_right(&m, &r.device) < Right::Control {
            return Err(ApiError::not_found("light"));
        }
        let s = m.adaptive.homes.get(&p.home).cloned().unwrap_or_default();
        let follows_now = m
            .devices
            .get(&r.device)
            .filter(|d| d.home == p.home && s.covers(&m, d, &r.part))
            .and_then(|d| follows(&s, d, &r.part));
        let Some(f) = follows_now else {
            return Err(ApiError::not_found("light"));
        };
        m.adaptive.set_paused(&r.device, &r.part, Paused::default());
        let mut sends = Vec::new();
        if let (Some(d), Some((at, _))) = (m.devices.get(&r.device), moment_of(&m, &p.home, &s, now))
            && is_on(&m, d, &r.part) == Some(true)
        {
            let t = target(&m, f, d, &r.part, at, now);
            sends = sends_for(&m, d, &r.part, &t, Paused::default(), true);
            if !sends.is_empty() {
                m.adaptive
                    .sent
                    .insert((r.device.clone(), r.part.clone()), Sent { target: t, at: now });
            }
        }
        sends
    };
    save_pauses(&core);
    publish(&core, &p.home);
    if !sends.is_empty() {
        send(&core, &p.home, sends);
    }
    let m = lock(&core.model);
    let s = m.adaptive.of(&p.home);
    let at = moment_of(&m, &p.home, &s, now).map(|(a, _)| a);
    let light = lights(&m, &p.home, &s)
        .into_iter()
        .find(|l| l.d.id == r.device && l.part == r.part)
        .map(|l| light_json(&m, &l, at, now))
        .ok_or_else(|| ApiError::not_found("light"))?;
    ok(light)
}

#[cfg(test)]
mod tests;
