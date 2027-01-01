//! Quiet hours (docs/contracts/api.md, "Quiet hours"; architecture.md,
//! "Access"): per home, the hours in which what rules, routines and scenes
//! send goes out quieter. Lights come on and are set no brighter than the
//! quiet level and no cooler than warm white, speakers no louder than the
//! quiet volume, and a rule's notifications arrive silently.
//!
//! The change is made on the one command path, after the rights and the
//! arguments are checked and before the module is called ([`shape`]): the
//! rule or routine stays as it is, the operation says what was changed, and
//! a person's own command, a module's and the core's are never changed. At
//! the moment quiet hours begin the core may turn down what is on, with a
//! cause of its own; that moment is a timer on the deadlines' task, set again
//! when the settings or the time zone change ([`next_due`], [`due`]).
//!
//! The settings are a document with a format number in `home.db`
//! (`quiet_hours`, by home), in the record of changes as
//! `quiet_hours.changed` and undone like any change.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{format_rfc3339, now_ms, parse_time_of_day};
use homesm_base::{Cause, CauseBy, Data};
use homesm_rules::QuietHours;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use crate::api::{ApiError, Auth, Body, R, St, ok};
use crate::commands::{self, Who};
use crate::core::{Core, lock};
use crate::model::{DeviceRec, Model};

/// The format of the stored settings.
pub const FORMAT: i64 = 1;
/// The quiet light level and volume when none is chosen, in percent.
pub const DEFAULT_PERCENT: f64 = 20.0;
/// "Warm light": white light is set no cooler than this, in kelvin. A part
/// whose warmest white is cooler is set to its warmest.
pub const WARM_KELVIN: f64 = 2700.0;
/// Places quiet hours may name at most.
pub const MAX_PLACES: usize = 50;
/// The cause of what the core turns down when quiet hours begin.
pub const CAUSE_ID: &str = "quiet_hours";
/// Kinds of part quiet hours never change, whatever they have.
const NEVER: [&str; 2] = ["siren", "alarm"];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn percent() -> f64 {
    DEFAULT_PERCENT
}
fn yes() -> bool {
    true
}

/// A home's quiet hours, as the API takes and gives them (`QuietHoursSettings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub on: bool,
    pub from: String,
    pub until: String,
    /// The days they start on; every day when empty.
    #[serde(default)]
    pub days: Vec<String>,
    /// The places they apply to, each with its inner places; the whole home
    /// when empty.
    #[serde(default)]
    pub places: Vec<String>,
    #[serde(default = "percent")]
    pub light_level: f64,
    #[serde(default = "yes")]
    pub warm_light: bool,
    #[serde(default = "percent")]
    pub volume: f64,
    #[serde(default = "yes")]
    pub silent_notifications: bool,
    #[serde(default)]
    pub dim_at_start: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            on: false,
            from: "22:00".into(),
            until: "07:00".into(),
            days: Vec::new(),
            places: Vec::new(),
            light_level: DEFAULT_PERCENT,
            warm_light: true,
            volume: DEFAULT_PERCENT,
            silent_notifications: true,
            dim_at_start: false,
        }
    }
}

impl Settings {
    /// Their hours while they are switched on.
    pub fn hours(&self) -> Option<QuietHours> {
        if !self.on {
            return None;
        }
        let days = self
            .days
            .iter()
            .filter_map(|d| DAYS.iter().position(|x| x == d))
            .fold(0u8, |b, i| b | (1 << i));
        Some(QuietHours {
            from: parse_time_of_day(&self.from)?,
            until: parse_time_of_day(&self.until)?,
            days,
        })
    }

    /// Whether they are on at `t` in a time zone.
    pub fn on_at(&self, tz: &homesm_base::tz::TimeZone, t: i64) -> bool {
        self.hours().is_some_and(|q| q.on_at(tz, t))
    }

    /// Whether they apply to a device in `place`: in the whole home, or in
    /// one of the places or a place inside one.
    pub fn covers(&self, m: &Model, place: Option<&str>) -> bool {
        if self.places.is_empty() {
            return true;
        }
        place.is_some_and(|p| self.places.iter().any(|q| m.place_contains(q, p)))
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
        let time = |s: &str, at: &str| {
            parse_time_of_day(s)
                .filter(|_| s.len() == 5)
                .ok_or_else(|| ApiError::invalid(at, "a time of day such as 22:00"))
        };
        let (from, until) = (time(&self.from, "/from")?, time(&self.until, "/until")?);
        if from == until {
            return Err(ApiError::invalid(
                "/until",
                "they end at another time than they begin",
            ));
        }
        for (i, d) in self.days.iter().enumerate() {
            if !DAYS.contains(&d.as_str()) {
                return Err(ApiError::invalid(
                    format!("/days/{i}"),
                    "a day as mon, tue, wed, thu, fri, sat or sun",
                ));
            }
            if self.days[..i].contains(d) {
                return Err(ApiError::invalid(format!("/days/{i}"), "this day is named twice"));
            }
        }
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
        for (v, at) in [(self.light_level, "/light_level"), (self.volume, "/volume")] {
            if !(0.0..=100.0).contains(&v) || v.fract() != 0.0 {
                return Err(ApiError::invalid(at, "a whole percent from 0 to 100"));
            }
        }
        Ok(())
    }
}

/// Every home's quiet hours, in the home model, and the start each home's
/// is armed for when something is turned down then.
#[derive(Debug, Default)]
pub struct Quiet {
    pub homes: BTreeMap<String, Settings>,
    armed: BTreeMap<String, i64>,
}

impl Quiet {
    /// A home's settings; the defaults (off) when it has none.
    pub fn of(&self, home: &str) -> Settings {
        self.homes.get(home).cloned().unwrap_or_default()
    }
    /// A home's hours while they are switched on.
    pub fn hours(&self, home: &str) -> Option<QuietHours> {
        self.homes.get(home).and_then(Settings::hours)
    }
    /// A home that is gone takes its settings with it.
    pub fn remove(&mut self, home: &str) {
        self.homes.remove(home);
        self.armed.remove(home);
    }
}

/// Reads every home's settings from `home.db`.
pub fn load(home: &rusqlite::Connection) -> Result<Quiet, String> {
    let mut st = home
        .prepare("SELECT home, doc FROM quiet_hours")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    Ok(Quiet {
        homes: rows.into_iter().map(|(h, d)| (h, Settings::of(&d))).collect(),
        armed: BTreeMap::new(),
    })
}

/// A home's settings as one version (`change.schema.json`'s `quiet_hours`),
/// read from `home.db`: the defaults when it has none.
pub fn snap(home: &rusqlite::Connection, subject: &str) -> Option<Json> {
    let doc: Option<String> = home
        .query_row("SELECT doc FROM quiet_hours WHERE home = ?1", [subject], |r| {
            r.get(0)
        })
        .ok();
    Some(doc.map_or_else(Settings::default, |d| Settings::of(&d)).version())
}

// ------------------------------------------------------------------ the command path

/// What quiet hours change of one command.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    /// The arguments sent in place of those asked for.
    pub args: BTreeMap<String, Data>,
    /// A command sent first: the quiet level before a light is turned on.
    pub before: Option<(&'static str, &'static str, BTreeMap<String, Data>)>,
    /// What was changed, as the API's `Operation.quiet_hours`.
    pub note: Json,
}

/// The lowest a part's argument may be, by its own limits.
fn part_min(d: &DeviceRec, part: &str, capability: &str, arg: &str) -> Option<f64> {
    d.part_capability(part, capability)?.limits.get(arg)?.min
}

fn number(m: &Model, d: &DeviceRec, part: &str, capability: &str, value: &str) -> Option<f64> {
    let key = (
        d.id.clone(),
        part.to_owned(),
        capability.to_owned(),
        value.to_owned(),
    );
    m.values.get(&key)?.data.as_f64()
}

/// What the home's quiet hours change of a command on its way out, if
/// anything: only one caused by a rule, a routine or a scene that does not
/// ignore them, to a part in a quiet place while they are on. A light's
/// level is capped at the quiet level, a light turned on is set to the quiet
/// level first (`set_level` alone does not switch every light on), its
/// colour temperature is capped at warm white, a volume at the quiet volume.
/// Sirens, alarms and everything else go as they are.
#[allow(clippy::too_many_arguments)]
pub fn shape(
    m: &Model,
    d: &DeviceRec,
    part: &str,
    capability: &str,
    command: &str,
    args: &BTreeMap<String, Data>,
    cause: &Cause,
    ignores: bool,
    now: i64,
) -> Option<Shape> {
    // Room Lighting's commands are held back as a rule's are.
    let automation = matches!(cause.by, CauseBy::Rule | CauseBy::Routine | CauseBy::Scene)
        || crate::room_lighting::is_ours(cause);
    if ignores || !automation {
        return None;
    }
    let s = m.quiet.homes.get(&d.home)?;
    if !s.on_at(m.tz_of(&d.home), now) || !s.covers(m, d.place.as_deref()) {
        return None;
    }
    let kind = d.part_kind(part);
    if NEVER.contains(&kind.as_str()) || Catalogue::get().is_protected_kind(&kind) {
        return None;
    }
    let light = kind == "light";
    let level = s
        .light_level
        .max(part_min(d, part, "level", "level").unwrap_or(f64::MIN));
    let capped = |arg: &str, cap: f64| -> Option<Shape> {
        let asked = args.get(arg)?.as_f64()?;
        if asked <= cap {
            return None;
        }
        let mut out = args.clone();
        out.insert(arg.to_owned(), Data::Number(cap));
        Some(Shape {
            args: out,
            before: None,
            note: json!({ "value": arg, "asked": asked, "sent": cap }),
        })
    };
    match (capability, command) {
        ("level", "set_level") if light => capped("level", level),
        ("color_temperature", "set_color_temperature") if light && s.warm_light => {
            let warm = WARM_KELVIN.max(part_min(d, part, "color_temperature", "kelvin").unwrap_or(f64::MIN));
            capped("kelvin", warm)
        }
        ("volume", "set_volume") => capped("volume", s.volume),
        ("onoff", "turn_on") if light && d.part_capability(part, "level").is_some() => {
            // A light at the quiet level or below comes back as it was.
            if number(m, d, part, "level", "level").is_some_and(|l| l <= level) {
                return None;
            }
            Some(Shape {
                args: args.clone(),
                before: Some((
                    "level",
                    "set_level",
                    BTreeMap::from([("level".to_owned(), Data::Number(level))]),
                )),
                note: json!({ "value": "level", "sent": level }),
            })
        }
        _ => None,
    }
}

/// Whether a rule's notification in a home arrives silently now.
pub fn silences(core: &Core, home: &str, now: i64) -> bool {
    let m = lock(&core.model);
    m.quiet
        .homes
        .get(home)
        .is_some_and(|s| s.silent_notifications && s.on_at(m.tz_of(home), now))
}

// ------------------------------------------------------------------ when they begin

/// The next moment quiet hours begin in a home that turns down what is on
/// then: on the deadlines' timer.
pub fn next_due(core: &Core) -> Option<i64> {
    if core.is_safe_mode() {
        return None;
    }
    let now = now_ms();
    let mut m = lock(&core.model);
    let starts: Vec<(String, i64)> = m
        .quiet
        .homes
        .iter()
        .filter(|(h, s)| s.dim_at_start && !m.quiet.armed.contains_key(*h))
        .filter_map(|(h, s)| Some((h.clone(), s.hours()?.next_start(m.tz_of(h), now)?)))
        .collect();
    m.quiet.armed.extend(starts);
    m.quiet.armed.values().min().copied()
}

/// Turns down what is on in the homes whose quiet hours have just begun; on
/// every wake of the deadlines' task. Every start is worked out again after
/// it, so that a change of the settings or the time zone moves it.
pub fn due(core: &Arc<Core>) {
    let now = now_ms();
    let begun: Vec<String> = {
        let mut m = lock(&core.model);
        let begun = m
            .quiet
            .armed
            .iter()
            .filter(|(_, t)| **t <= now)
            .map(|(h, _)| h.clone())
            .collect();
        m.quiet.armed.clear();
        begun
    };
    if core.is_safe_mode() {
        return;
    }
    for home in begun {
        turn_down(core, &home);
    }
}

/// A command that turns something down: device, part, capability, command
/// and its arguments.
pub type TurnDown = (String, String, &'static str, &'static str, Map<String, Json>);

/// What is turned down when quiet hours begin in a home: each light in a
/// quiet place that is on brighter than the quiet level, each speaker louder
/// than the quiet volume.
pub fn turn_downs(m: &Model, home: &str) -> Vec<TurnDown> {
    let Some(s) = m.quiet.homes.get(home) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for d in m
        .devices
        .values()
        .filter(|d| d.home == home && s.covers(m, d.place.as_deref()))
    {
        for p in &d.info.parts {
            let kind = d.part_kind(&p.part);
            if NEVER.contains(&kind.as_str()) || Catalogue::get().is_protected_kind(&kind) {
                continue;
            }
            let on = m
                .values
                .get(&(d.id.clone(), p.part.clone(), "onoff".to_owned(), "on".to_owned()))
                .and_then(|v| v.data.as_bool());
            let level = s
                .light_level
                .max(part_min(d, &p.part, "level", "level").unwrap_or(f64::MIN));
            if kind == "light"
                && on == Some(true)
                && number(m, d, &p.part, "level", "level").is_some_and(|l| l > level)
            {
                let args = Map::from_iter([("level".to_owned(), json!(level))]);
                out.push((d.id.clone(), p.part.clone(), "level", "set_level", args));
            }
            if d.part_capability(&p.part, "volume").is_some()
                && number(m, d, &p.part, "volume", "volume").is_some_and(|v| v > s.volume)
            {
                let args = Map::from_iter([("volume".to_owned(), json!(s.volume))]);
                out.push((d.id.clone(), p.part.clone(), "volume", "set_volume", args));
            }
        }
    }
    out
}

fn turn_down(core: &Arc<Core>, home: &str) {
    let list = turn_downs(&lock(&core.model), home);
    if list.is_empty() {
        return;
    }
    tracing::info!("quiet hours began in {home}: {} turned down", list.len());
    let (core, home) = (core.clone(), home.to_owned());
    tokio::spawn(async move {
        let who = Who::home(&home);
        let cause = Cause::new(CauseBy::System, CAUSE_ID);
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
                cause.clone(),
                None,
            )
            .await
            {
                tracing::info!("quiet hours: {device} {part} was not turned down: {}", e.message);
            }
        }
    });
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/quiet-hours", get(get_settings).put(put_settings))
}

/// A home's quiet hours as the API's `QuietHours`: the settings, with the
/// places that still exist, whether they are on now and when that changes.
fn answer(m: &Model, home: &str, now: i64) -> Json {
    let mut s = m.quiet.of(home);
    s.places.retain(|p| m.place_home(p) == Some(home));
    let tz = m.tz_of(home);
    let mut v = serde_json::to_value(&s).unwrap_or(Json::Null);
    v["in_effect"] = json!(s.on_at(tz, now));
    if let Some(n) = s.hours().and_then(|q| q.next_change(tz, now)) {
        v["next_change"] = json!(format_rfc3339(n));
    }
    v
}

async fn get_settings(State(core): St, Auth(p): Auth) -> R {
    let m = lock(&core.model);
    ok(answer(&m, &p.home, now_ms()))
}

async fn put_settings(State(core): St, Auth(p): Auth, Body(s): Body<Settings>) -> R {
    p.need_admin()?;
    s.check(&lock(&core.model), &p.home)?;
    let (home, by, doc) = (p.home.clone(), p.person.clone(), s.version().to_string());
    core.db
        .call(move |dbs| {
            let before = snap(&dbs.home, &home);
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO quiet_hours (home, doc) VALUES (?1, ?2)",
                    params![home, doc],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "quiet_hours.changed", &home, before)
        })
        .await?;
    {
        let mut m = lock(&core.model);
        m.quiet.armed.remove(&p.home);
        m.quiet.homes.insert(p.home.clone(), s);
        // Adaptive Lighting keeps to them: its next step is worked out again.
        m.adaptive.rearm();
    }
    // Rules that read them are worked out again, and the start is set again;
    // so is the home's mode, which they may make Night.
    crate::automation::time_changed(&core, std::slice::from_ref(&p.home));
    core.wake.notify_one();
    crate::presence::mode_inputs_changed(&core);
    let m = lock(&core.model);
    ok(answer(&m, &p.home, now_ms()))
}

#[cfg(test)]
mod tests;
