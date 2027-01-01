//! What LG's appliances are in HomeSM's terms. A device's profile says
//! which properties it has, which can be read and written and what each
//! can be; its state (and each pushed report) gives their values, by
//! resource and property, per location where the appliance has several
//! (an oven's upper and lower cavity, a twin washer's main and mini drum).
//! The device's type gives its kind and which of the catalogue's
//! capabilities its properties make (`docs/modules/thinq.md`, "The
//! devices").
//!
//! The device types, resources, properties and values are those of LG's
//! ThinQ Connect API, as LG's own client library (`thinqconnect`,
//! Apache-2.0) and Home Assistant's integration (Apache-2.0, `NOTICE`)
//! read them; the recorded profiles and states of Home Assistant's tests
//! are its examples.

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_protocol::{Limits, Part, PartCapability, RpcError, code};
use serde_json::{Map, Value as Json, json};

use crate::store::Known;

/// A property's place: its location (empty for the appliance's only or
/// main one), its resource and its name.
pub type Key = (String, String, String);
/// A device's values by place.
pub type Flat = BTreeMap<Key, Json>;

/// The most values kept for one device.
pub const MAX_VALUES: usize = 300;

fn loc(name: &str) -> String {
    if name.eq_ignore_ascii_case("MAIN") {
        String::new()
    } else {
        name.chars().take(32).collect()
    }
}

fn location_of(o: &Map<String, Json>) -> String {
    o.get("location")
        .and_then(|l| l.get("locationName"))
        .or_else(|| o.get("locationName"))
        .and_then(Json::as_str)
        .map(loc)
        .unwrap_or_default()
}

fn put(out: &mut Flat, k: Key, v: &Json) {
    if out.len() < MAX_VALUES || out.contains_key(&k) {
        out.insert(k, v.clone());
    }
}

/// A state or a report, by place: `{"runState": {"currentState": …}}`, a
/// list of such by location, or resources that are lists by location
/// (`{"doorStatus": [{"locationName": "MAIN", "doorState": "CLOSE"}]}`).
pub fn flatten(state: &Json, out: &mut Flat) {
    let groups: Vec<&Map<String, Json>> = match state {
        Json::Array(a) => a.iter().filter_map(Json::as_object).take(8).collect(),
        Json::Object(o) => vec![o],
        _ => return,
    };
    for g in groups {
        let l = location_of(g);
        for (res, v) in g {
            if res == "location" || res == "locationName" {
                continue;
            }
            match v {
                Json::Object(props) => {
                    for (p, x) in props {
                        put(out, (l.clone(), res.clone(), p.clone()), x);
                    }
                }
                Json::Array(items) => {
                    for item in items.iter().filter_map(Json::as_object).take(8) {
                        if !item.contains_key("locationName") {
                            continue;
                        }
                        let il = location_of(item);
                        for (p, x) in item {
                            if p != "locationName" {
                                put(out, (il.clone(), res.clone(), p.clone()), x);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// What a property can be, from the profile.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Prop {
    pub readable: bool,
    pub writable: bool,
    pub kind: String,
    /// The values it may have (an enumeration's, a boolean's).
    pub read: Vec<String>,
    /// The values it may be set to.
    pub write: Vec<String>,
    /// A range it may be set within: minimum, maximum, step.
    pub range: Option<(f64, f64, f64)>,
}

pub type Profile = BTreeMap<Key, Prop>;

fn values(v: Option<&Json>) -> Vec<String> {
    v.and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .take(64)
                .map(|x| match x {
                    Json::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn range(v: Option<&Json>) -> Option<(f64, f64, f64)> {
    let o = v?.as_object()?;
    let min = o.get("min")?.as_f64()?;
    // A range the wrong way round is none.
    let max = o.get("max")?.as_f64().filter(|max| *max >= min)?;
    let step = o
        .get("step")
        .and_then(Json::as_f64)
        .filter(|s| *s > 0.0)
        .unwrap_or(1.0);
    Some((min, max, step))
}

fn prop(def: &Json) -> Option<Prop> {
    let mode = def.get("mode")?.as_array()?;
    let has = |m: &str| mode.iter().any(|x| x == m);
    let value = def.get("value");
    Some(Prop {
        readable: has("r"),
        writable: has("w"),
        kind: def
            .get("type")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned(),
        read: values(value.and_then(|v| v.get("r"))),
        write: values(value.and_then(|v| v.get("w"))),
        range: range(value.and_then(|v| v.get("w"))).or_else(|| range(value.and_then(|v| v.get("r")))),
    })
}

/// Reads a device's profile (`GET devices/{id}/profile`'s `property`).
pub fn profile(p: &Json) -> Profile {
    let mut out = Profile::new();
    let Some(property) = p.get("property") else {
        return out;
    };
    let groups: Vec<&Map<String, Json>> = match property {
        Json::Array(a) => a.iter().filter_map(Json::as_object).take(8).collect(),
        Json::Object(o) => vec![o],
        _ => return out,
    };
    for g in groups {
        let l = location_of(g);
        for (res, v) in g {
            if res == "location" {
                continue;
            }
            match v {
                Json::Object(props) => {
                    for (name, def) in props {
                        if let Some(pr) = prop(def)
                            && out.len() < MAX_VALUES
                        {
                            out.insert((l.clone(), res.clone(), name.clone()), pr);
                        }
                    }
                }
                Json::Array(items) => {
                    for item in items.iter().filter_map(Json::as_object).take(8) {
                        let il = if item.contains_key("locationName") {
                            location_of(item)
                        } else {
                            l.clone()
                        };
                        for (name, def) in item {
                            if let Some(pr) = prop(def)
                                && out.len() < MAX_VALUES
                            {
                                out.entry((il.clone(), res.clone(), name.clone())).or_insert(pr);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Whether the profile gives its properties by location (a list), so that
/// a command names the location it is for.
fn located(k: &Known) -> bool {
    k.profile.get("property").is_some_and(Json::is_array)
}

/// A part's id from a location: the main one `main`, the others by name.
pub fn part_id(l: &str) -> String {
    if l.is_empty() {
        "main".into()
    } else {
        let s: String = l
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        match s.chars().next() {
            Some(c) if c.is_ascii_lowercase() => s,
            _ => format!("l_{s}"),
        }
    }
}

fn location_from_part(part: &str) -> Option<String> {
    (part == "main").then(String::new)
}

// ------------------------------------------------------------ families

/// What kind of appliance a device type is, for its mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Runs programs: washers, dryers, dishwashers, stylers, ovens.
    Program,
    Fridge,
    AirConditioner,
    Purifier,
    Dehumidifier,
    Humidifier,
    Robot,
    Hood,
    CeilingFan,
    WaterHeater,
}

/// A device type's kind and family; `None` for those this module does not
/// show.
pub fn family(t: &str) -> Option<(Option<&'static str>, Family)> {
    Some(match t {
        "DEVICE_WASHER" | "DEVICE_WASHTOWER_WASHER" | "DEVICE_WASHCOMBO_MAIN" | "DEVICE_WASHCOMBO_MINI" => {
            (Some("washer"), Family::Program)
        }
        "DEVICE_DRYER" | "DEVICE_WASHTOWER_DRYER" => (Some("dryer"), Family::Program),
        "DEVICE_DISH_WASHER" => (Some("dishwasher"), Family::Program),
        "DEVICE_STYLER" => (None, Family::Program),
        "DEVICE_OVEN" | "DEVICE_MICROWAVE_OVEN" => (Some("oven"), Family::Program),
        "DEVICE_REFRIGERATOR" | "DEVICE_KIMCHI_REFRIGERATOR" | "DEVICE_WINE_CELLAR" => {
            (Some("fridge"), Family::Fridge)
        }
        "DEVICE_AIR_CONDITIONER" => (Some("air_conditioner"), Family::AirConditioner),
        "DEVICE_AIR_PURIFIER" | "DEVICE_AIR_PURIFIER_FAN" => (Some("air_purifier"), Family::Purifier),
        "DEVICE_DEHUMIDIFIER" => (Some("dehumidifier"), Family::Dehumidifier),
        "DEVICE_HUMIDIFIER" => (Some("humidifier"), Family::Humidifier),
        "DEVICE_ROBOT_CLEANER" => (Some("vacuum"), Family::Robot),
        "DEVICE_HOOD" => (Some("hood"), Family::Hood),
        "DEVICE_CEILING_FAN" => (Some("fan"), Family::CeilingFan),
        "DEVICE_WATER_HEATER" => (Some("water_heater"), Family::WaterHeater),
        _ => return None,
    })
}

const OPERATIONS: &[&str] = &[
    "washerOperationMode",
    "dryerOperationMode",
    "dishWasherOperationMode",
    "stylerOperationMode",
    "ovenOperationMode",
];

/// The writable operation of a location: its property and what it takes.
fn operation(pf: &Profile, l: &str) -> Option<(&'static str, Vec<String>)> {
    OPERATIONS.iter().find_map(|op| {
        pf.get(&(l.to_owned(), "operation".into(), (*op).into()))
            .filter(|p| p.writable)
            .map(|p| (*op, p.write.clone()))
    })
}

/// The power property of an appliance that is turned on and off.
fn power_prop(f: Family) -> &'static [&'static str] {
    match f {
        Family::AirConditioner => &["airConOperationMode"],
        Family::Purifier => &["airPurifierOperationMode", "airPurifierFanOperationMode"],
        Family::Dehumidifier => &["dehumidifierOperationMode"],
        Family::Humidifier => &["humidifierOperationMode"],
        Family::CeilingFan => &["ceilingfanOperationMode"],
        Family::WaterHeater => &["waterHeaterOperationMode"],
        _ => &[],
    }
}

fn job_prop(f: Family) -> Option<(&'static str, &'static str)> {
    Some(match f {
        Family::AirConditioner => ("airConJobMode", "currentJobMode"),
        Family::Purifier => ("airPurifierJobMode", "currentJobMode"),
        Family::Dehumidifier => ("dehumidifierJobMode", "currentJobMode"),
        Family::Humidifier => ("humidifierJobMode", "currentJobMode"),
        _ => return None,
    })
}

/// A run state in the catalogue's states.
pub fn run_state(s: &str) -> &'static str {
    match s {
        "POWER_OFF" => "off",
        "INITIAL" | "STANDBY" | "SLEEP" | "FROZEN_PREVENT_INITIAL" | "READY" => "idle",
        "RESERVED" => "delayed",
        "PAUSE" | "PAUSED" | "RINSE_HOLD" | "FROZEN_PREVENT_PAUSE" => "paused",
        "END" | "COMPLETE" | "DONE" | "COOKING_IS_DONE" => "finished",
        "ERROR" => "error",
        "ADD_DRAIN" | "DETERGENT_AMOUNT" | "CHANGE_CONDITION" | "DOOR_OPEN" => "action_required",
        _ => "running",
    }
}

/// An LG code in plain words: `RINSING` "Rinsing", `ERROR_DURING_WASHING`
/// "Error during washing".
pub fn words(code: &str) -> String {
    let special = match code {
        "RUNNING" => Some("Running"),
        "DETECTING" => Some("Weighing the load"),
        "DISPENSING" => Some("Dispensing detergent"),
        "ADD_DRAIN" => Some("Draining"),
        "STEAM_SOFTENING" => Some("Steam softening"),
        "FROZEN_PREVENT_RUNNING" => Some("Keeping from freezing"),
        _ => None,
    };
    if let Some(s) = special {
        return s.into();
    }
    let lower = code.to_ascii_lowercase().replace('_', " ");
    let mut c = lower.chars();
    match c.next() {
        Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
        None => String::new(),
    }
}

fn s<'a>(flat: &'a Flat, l: &str, res: &str, p: &str) -> Option<&'a str> {
    flat.get(&(l.to_owned(), res.to_owned(), p.to_owned()))?.as_str()
}
fn n(flat: &Flat, l: &str, res: &str, p: &str) -> Option<f64> {
    let v = flat.get(&(l.to_owned(), res.to_owned(), p.to_owned()))?;
    v.as_f64().or_else(|| v.as_str().and_then(|x| x.parse().ok()))
}
fn b(flat: &Flat, l: &str, res: &str, p: &str) -> Option<bool> {
    let v = flat.get(&(l.to_owned(), res.to_owned(), p.to_owned()))?;
    v.as_bool().or_else(|| v.as_str().map(|x| x == "true"))
}
fn readable(pf: &Profile, l: &str, res: &str, p: &str) -> bool {
    pf.get(&(l.to_owned(), res.to_owned(), p.to_owned()))
        .is_some_and(|x| x.readable)
}
fn writable<'a>(pf: &'a Profile, l: &str, res: &str, p: &str) -> Option<&'a Prop> {
    pf.get(&(l.to_owned(), res.to_owned(), p.to_owned()))
        .filter(|x| x.writable)
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn celsius(v: f64, unit: Option<&str>) -> f64 {
    if unit == Some("F") {
        round1((v - 32.0) * 5.0 / 9.0)
    } else {
        round1(v)
    }
}

fn thermostat_mode(m: &str) -> Option<&'static str> {
    Some(match m {
        "COOL" => "cool",
        "HEAT" => "heat",
        "AUTO" => "auto",
        "AIR_DRY" | "DRY" => "dry",
        "FAN" | "AIR_CLEAN" => "fan_only",
        _ => return None,
    })
}

/// The steps of a fan's strength, `AUTO` aside.
fn steps(p: &Prop) -> Vec<String> {
    let all = if p.write.is_empty() { &p.read } else { &p.write };
    all.iter().filter(|x| x.as_str() != "AUTO").cloned().collect()
}

/// The fan's strength property of a device.
fn wind(pf: &Profile) -> Option<(&'static str, &Prop)> {
    ["windStrength", "windStrengthLevel"].into_iter().find_map(|p| {
        pf.get(&(String::new(), "airFlow".into(), p.into()))
            .map(|x| (p, x))
    })
}

fn fan_speed(flat: &Flat, pf: &Profile) -> Option<f64> {
    if let Some(r) = pf.get(&(String::new(), "ventilation".into(), "fanSpeed".into()))
        && let (Some(v), Some((_, max, _))) = (n(flat, "", "ventilation", "fanSpeed"), r.range)
    {
        return Some((v / max.max(1.0) * 100.0).round().clamp(0.0, 100.0));
    }
    let (p, def) = wind(pf)?;
    let v = s(flat, "", "airFlow", p)?;
    let st = steps(def);
    let i = st.iter().position(|x| x == v)?;
    Some(((i + 1) as f64 * 100.0 / st.len() as f64).round())
}

fn level(v: &str) -> Option<Data> {
    Some(Data::Text(
        match v {
            "GOOD" => "good",
            "NORMAL" => "fair",
            "BAD" => "poor",
            "VERY_BAD" => "very_poor",
            _ => return None,
        }
        .into(),
    ))
}

fn vacuum_state(v: &str) -> &'static str {
    match v {
        "HOMING" => "returning",
        "CHARGING" | "DOCKING" | "CHARGE_COMPLETE" => "docked",
        "PAUSE" => "paused",
        "ERROR" => "error",
        "STANDBY" | "INITIAL" | "SLEEP" | "DIAGNOSIS" => "idle",
        _ => "cleaning",
    }
}

/// (part, capability, value, data) of a device now.
pub type Out = (String, &'static str, &'static str, Data);

/// The program's options as the device names them.
fn program_name(code: &str) -> String {
    words(code)
}

/// A device's values. `now` is for when a program ends.
pub fn readings(k: &Known, flat: &Flat, now: i64) -> Vec<Out> {
    let Some((_, fam)) = family(&k.device_type) else {
        return Vec::new();
    };
    let pf = profile(&k.profile);
    let mut out: Vec<Out> = Vec::new();
    let mut add = |part: &str, cap: &'static str, v: &'static str, d: Option<Data>| {
        if let Some(d) = d {
            out.push((part.to_owned(), cap, v, d));
        }
    };
    match fam {
        Family::Program => {
            let mut locations: Vec<String> = flat
                .keys()
                .filter(|(_, r, p)| r == "runState" && p == "currentState")
                .map(|(l, _, _)| l.clone())
                .collect();
            locations.dedup();
            for l in locations {
                let part = part_id(&l);
                let current = s(flat, &l, "runState", "currentState").unwrap_or("INITIAL");
                let state = run_state(current);
                let busy = matches!(state, "running" | "paused" | "delayed" | "action_required");
                add(
                    &part,
                    "operational_state",
                    "state",
                    Some(Data::Text(state.into())),
                );
                add(
                    &part,
                    "operational_state",
                    "phase",
                    Some(if busy && state != "delayed" {
                        Data::Text(words(current))
                    } else {
                        Data::Null
                    }),
                );
                let remain = n(flat, &l, "timer", "remainHour").unwrap_or(0.0) * 3600.0
                    + n(flat, &l, "timer", "remainMinute").unwrap_or(0.0) * 60.0
                    + n(flat, &l, "timer", "remainSecond").unwrap_or(0.0);
                let ends = if busy && remain > 0.0 && state != "paused" {
                    let end = now.saturating_add((remain * 1000.0) as i64);
                    let end = end.saturating_add(30_000) / 60_000 * 60_000;
                    Data::Text(homesm_base::time::format_rfc3339(end))
                } else {
                    Data::Null
                };
                add(&part, "operational_state", "ends_at", Some(ends));
                add(
                    &part,
                    "operational_state",
                    "remote_start",
                    b(flat, &l, "remoteControlEnable", "remoteControlEnabled").map(Data::Bool),
                );
                add(
                    &part,
                    "operational_state",
                    "program",
                    s(flat, &l, "dishWashingCourse", "currentDishWashingCourse")
                        .map(|c| Data::Text(program_name(c))),
                );
                if operation(&pf, &l).is_some_and(|(_, w)| {
                    w.iter().any(|x| x == "POWER_ON") && w.iter().any(|x| x == "POWER_OFF")
                }) {
                    add(&part, "onoff", "on", Some(Data::Bool(current != "POWER_OFF")));
                }
                if l.is_empty() {
                    add(
                        "door",
                        "contact",
                        "open",
                        s(flat, "", "doorStatus", "doorState").map(|d| Data::Bool(d == "OPEN")),
                    );
                }
            }
        }
        Family::Fridge => {
            add(
                "main",
                "contact",
                "open",
                s(flat, "", "doorStatus", "doorState").map(|d| Data::Bool(d == "OPEN")),
            );
            for (prop, part) in FRIDGE_SWITCHES {
                if readable(&pf, "", "refrigeration", prop) {
                    add(
                        part,
                        "onoff",
                        "on",
                        b(flat, "", "refrigeration", prop).map(Data::Bool),
                    );
                }
            }
        }
        Family::AirConditioner | Family::WaterHeater => {
            let p = power_prop(fam)[0];
            let on = s(flat, "", "operation", p).map(|v| v == "POWER_ON");
            add("main", "onoff", "on", on.map(Data::Bool));
            let unit = s(flat, "", "temperature", "unit");
            add(
                "main",
                "temperature_measurement",
                "temperature",
                n(flat, "", "temperature", "currentTemperature").map(|t| Data::Number(celsius(t, unit))),
            );
            add(
                "main",
                "thermostat",
                "setpoint",
                n(flat, "", "temperature", "targetTemperature").map(|t| Data::Number(celsius(t, unit))),
            );
            let mode = if on == Some(false) {
                Some("off")
            } else if fam == Family::WaterHeater {
                Some("heat")
            } else {
                s(flat, "", "airConJobMode", "currentJobMode").and_then(thermostat_mode)
            };
            add("main", "thermostat", "mode", mode.map(|m| Data::Text(m.into())));
            if fam == Family::AirConditioner {
                add("main", "fan", "speed", fan_speed(flat, &pf).map(Data::Number));
                add(
                    "main",
                    "fan",
                    "mode",
                    wind(&pf)
                        .and_then(|(p, _)| s(flat, "", "airFlow", p))
                        .map(|m| Data::Text(m.to_ascii_lowercase())),
                );
                add(
                    "main",
                    "humidity_measurement",
                    "humidity",
                    n(flat, "", "airQualitySensor", "humidity").map(Data::Number),
                );
                add(
                    "main",
                    "pm25_measurement",
                    "pm25",
                    n(flat, "", "airQualitySensor", "PM2").map(Data::Number),
                );
                add(
                    "main",
                    "pm10_measurement",
                    "pm10",
                    n(flat, "", "airQualitySensor", "PM10").map(Data::Number),
                );
            }
        }
        Family::Purifier | Family::Dehumidifier | Family::Humidifier | Family::CeilingFan => {
            let on = power_prop(fam)
                .iter()
                .find_map(|p| s(flat, "", "operation", p))
                .map(|v| Data::Bool(v == "POWER_ON"));
            add("main", "onoff", "on", on);
            add("main", "fan", "speed", fan_speed(flat, &pf).map(Data::Number));
            let mode = job_prop(fam)
                .and_then(|(r, p)| s(flat, "", r, p))
                .map(|m| Data::Text(m.to_ascii_lowercase()));
            add("main", "fan", "mode", mode);
            add(
                "main",
                "humidity_measurement",
                "humidity",
                n(flat, "", "humidity", "currentHumidity")
                    .or_else(|| n(flat, "", "airQualitySensor", "humidity"))
                    .map(Data::Number),
            );
            add(
                "main",
                "pm25_measurement",
                "pm25",
                n(flat, "", "airQualitySensor", "PM2").map(Data::Number),
            );
            add(
                "main",
                "pm10_measurement",
                "pm10",
                n(flat, "", "airQualitySensor", "PM10").map(Data::Number),
            );
            add(
                "main",
                "air_quality",
                "level",
                s(flat, "", "airQualitySensor", "totalPollutionLevel").and_then(level),
            );
        }
        Family::Robot => {
            add(
                "main",
                "vacuum",
                "state",
                s(flat, "", "runState", "currentState").map(|v| Data::Text(vacuum_state(v).into())),
            );
            add(
                "main",
                "battery",
                "level",
                n(flat, "", "battery", "percent").map(|p| Data::Number(p.clamp(0.0, 100.0))),
            );
            add(
                "main",
                "battery",
                "low",
                s(flat, "", "battery", "level")
                    .map(|l| Data::Bool(matches!(l, "LOW" | "WARNING" | "MOVELESS"))),
            );
        }
        Family::Hood => {
            add("main", "fan", "speed", fan_speed(flat, &pf).map(Data::Number));
            if let (Some(v), Some((_, max, _))) = (
                n(flat, "", "lamp", "lampBrightness"),
                pf.get(&(String::new(), "lamp".into(), "lampBrightness".into()))
                    .and_then(|p| p.range),
            ) {
                add("light", "onoff", "on", Some(Data::Bool(v > 0.0)));
                if v > 0.0 {
                    add(
                        "light",
                        "level",
                        "level",
                        Some(Data::Number((v / max.max(1.0) * 100.0).round())),
                    );
                }
            }
        }
    }
    out
}

const FRIDGE_SWITCHES: &[(&str, &str)] = &[
    ("expressMode", "express_mode"),
    ("rapidFreeze", "rapid_freeze"),
    ("expressFridge", "express_fridge"),
];

/// The parts of a device and its kind; `None` when there is nothing to show.
pub fn plan(k: &Known, flat: &Flat) -> Option<(Option<&'static str>, Vec<Part>)> {
    let (kind, fam) = family(&k.device_type)?;
    let pf = profile(&k.profile);
    let _ = flat;
    let mut parts: BTreeMap<String, Vec<PartCapability>> = BTreeMap::new();
    let mut push = |part: &str, pc: PartCapability| parts.entry(part.to_owned()).or_default().push(pc);
    match fam {
        Family::Program => {
            let mut locations: Vec<String> = pf
                .keys()
                .filter(|(_, r, p)| r == "runState" && p == "currentState")
                .map(|(l, _, _)| l.clone())
                .collect();
            locations.dedup();
            for l in locations {
                let part = part_id(&l);
                let mut v = vec!["phase", "ends_at"];
                if readable(&pf, &l, "remoteControlEnable", "remoteControlEnabled") {
                    v.push("remote_start");
                }
                let mut pc = PartCapability::new("operational_state");
                if let Some(c) = pf.get(&(
                    l.clone(),
                    "dishWashingCourse".into(),
                    "currentDishWashingCourse".into(),
                )) {
                    v.push("program");
                    pc = pc.with_limit(
                        "program",
                        Limits::new().options(c.read.iter().map(|x| program_name(x)).collect::<Vec<_>>()),
                    );
                }
                let mut features = Vec::new();
                if let Some((_, w)) = operation(&pf, &l) {
                    if w.iter().any(|x| x == "START") {
                        features.push("remote_start");
                    }
                    if w.iter().any(|x| x == "PAUSE") {
                        features.push("pause");
                    }
                    if w.iter().any(|x| x == "STOP") {
                        features.push("stop");
                    }
                    if w.iter().any(|x| x == "POWER_ON") && w.iter().any(|x| x == "POWER_OFF") {
                        push(&part, PartCapability::new("onoff"));
                    }
                }
                push(&part, pc.with_values(&v).with_features(&features));
                if l.is_empty() && readable(&pf, "", "doorStatus", "doorState") {
                    push("door", PartCapability::new("contact"));
                }
            }
        }
        Family::Fridge => {
            if readable(&pf, "", "doorStatus", "doorState") {
                push("main", PartCapability::new("contact"));
            }
            for (prop, part) in FRIDGE_SWITCHES {
                if readable(&pf, "", "refrigeration", prop) {
                    push(part, PartCapability::new("onoff"));
                }
            }
        }
        Family::AirConditioner | Family::WaterHeater => {
            if pf
                .keys()
                .any(|(_, r, p)| r == "operation" && power_prop(fam).contains(&p.as_str()))
            {
                push("main", PartCapability::new("onoff"));
            }
            if readable(&pf, "", "temperature", "currentTemperature") {
                push("main", PartCapability::new("temperature_measurement"));
            }
            if readable(&pf, "", "temperature", "targetTemperature") {
                let mut options = vec!["off".to_owned()];
                if fam == Family::WaterHeater {
                    options.push("heat".into());
                } else if let Some(j) =
                    pf.get(&(String::new(), "airConJobMode".into(), "currentJobMode".into()))
                {
                    for m in if j.write.is_empty() { &j.read } else { &j.write } {
                        if let Some(x) = thermostat_mode(m)
                            && !options.iter().any(|o| o == x)
                        {
                            options.push(x.into());
                        }
                    }
                }
                push(
                    "main",
                    PartCapability::new("thermostat").with_limit("mode", Limits::new().options(options)),
                );
            }
            if fam == Family::AirConditioner {
                if let Some((_, def)) = wind(&pf) {
                    let options: Vec<String> = def.read.iter().map(|x| x.to_ascii_lowercase()).collect();
                    push(
                        "main",
                        PartCapability::new("fan")
                            .with_values(&["mode"])
                            .with_limit("mode", Limits::new().options(options)),
                    );
                }
                for (p, cap) in [
                    ("humidity", "humidity_measurement"),
                    ("PM2", "pm25_measurement"),
                    ("PM10", "pm10_measurement"),
                ] {
                    if readable(&pf, "", "airQualitySensor", p) {
                        push("main", PartCapability::new(cap));
                    }
                }
            }
        }
        Family::Purifier | Family::Dehumidifier | Family::Humidifier | Family::CeilingFan => {
            if pf
                .keys()
                .any(|(_, r, p)| r == "operation" && power_prop(fam).contains(&p.as_str()))
            {
                push("main", PartCapability::new("onoff"));
            }
            if wind(&pf).is_some() {
                let mut pc = PartCapability::new("fan");
                if let Some((r, p)) = job_prop(fam)
                    && let Some(j) = pf.get(&(String::new(), r.into(), p.into()))
                {
                    pc = pc.with_values(&["mode"]).with_limit(
                        "mode",
                        Limits::new()
                            .options(j.read.iter().map(|x| x.to_ascii_lowercase()).collect::<Vec<_>>()),
                    );
                }
                push("main", pc);
            }
            if readable(&pf, "", "humidity", "currentHumidity")
                || readable(&pf, "", "airQualitySensor", "humidity")
            {
                push("main", PartCapability::new("humidity_measurement"));
            }
            for (p, cap) in [
                ("PM2", "pm25_measurement"),
                ("PM10", "pm10_measurement"),
                ("totalPollutionLevel", "air_quality"),
            ] {
                if readable(&pf, "", "airQualitySensor", p) {
                    push("main", PartCapability::new(cap));
                }
            }
        }
        Family::Robot => {
            if readable(&pf, "", "runState", "currentState") {
                push("main", PartCapability::new("vacuum"));
            }
            let mut bv = Vec::new();
            if readable(&pf, "", "battery", "percent") {
                bv.push("level");
            }
            if readable(&pf, "", "battery", "level") {
                bv.push("low");
            }
            if !bv.is_empty() {
                push("main", PartCapability::new("battery").with_values(&bv));
            }
        }
        Family::Hood => {
            if pf.contains_key(&(String::new(), "ventilation".into(), "fanSpeed".into())) {
                push("main", PartCapability::new("fan"));
            }
            if pf.contains_key(&(String::new(), "lamp".into(), "lampBrightness".into())) {
                push("light", PartCapability::new("onoff"));
                push("light", PartCapability::new("level"));
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    let out = parts
        .into_iter()
        .map(|(id, caps)| {
            let kind = match (fam, id.as_str()) {
                (Family::Hood, "light") => Some("light".to_owned()),
                _ => None,
            };
            Part::new(id, caps).kind(kind)
        })
        .collect();
    Some((kind, out))
}

/// What a notification is: `finished` for a program that ended (the state
/// says so too), else an `alert` of the appliance with its words.
pub fn push_event(code: &str) -> Option<String> {
    if code.ends_with("_IS_COMPLETE") || code.ends_with("_COMPLETE") || code.ends_with("_IS_DONE") {
        return None;
    }
    Some(words(code))
}

// ------------------------------------------------------------ commands

/// What a value must be for a command to be confirmed.
#[derive(Debug, Clone, PartialEq)]
pub enum Want {
    Is(Json),
    /// A run state among these of the catalogue's.
    Run(&'static [&'static str]),
    /// A number within this of it.
    Near(f64, f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cmd {
    pub payload: Json,
    pub expect: Vec<(Key, Want)>,
    /// Refused before it is sent: the appliance's own reason.
    pub refused: Option<String>,
}

/// Whether the values hold what a command expects.
pub fn holds(flat: &Flat, expect: &[(Key, Want)]) -> bool {
    expect.iter().all(|(k, w)| {
        let Some(v) = flat.get(k) else { return false };
        match w {
            Want::Is(x) => v == x,
            Want::Run(set) => v.as_str().is_some_and(|s| set.contains(&run_state(s))),
            Want::Near(x, d) => v.as_f64().is_some_and(|g| (g - x).abs() <= d + 1e-9),
        }
    })
}

fn bad(msg: impl Into<String>) -> RpcError {
    RpcError::new(code::INVALID_ARGUMENTS, msg.into())
}
fn unsupported(cap: &str, cmd: &str) -> RpcError {
    RpcError::new(code::UNSUPPORTED_COMMAND, format!("this part has no {cap}.{cmd}"))
}
fn arg_num(args: &BTreeMap<String, Data>, k: &str, min: f64, max: f64) -> Result<f64, RpcError> {
    let v = args
        .get(k)
        .and_then(Data::as_f64)
        .ok_or_else(|| bad(format!("{k} is needed, as a number")))?;
    if !v.is_finite() || v < min || v > max {
        return Err(bad(format!("{k} must be from {min} to {max}")));
    }
    Ok(v)
}
fn arg_text<'a>(args: &'a BTreeMap<String, Data>, k: &str) -> Result<&'a str, RpcError> {
    args.get(k)
        .and_then(Data::as_str)
        .ok_or_else(|| bad(format!("{k} is needed, as a text")))
}
fn only(args: &BTreeMap<String, Data>, allowed: &[&str]) -> Result<(), RpcError> {
    match args.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(bad(format!("no argument {k} here"))),
        None => Ok(()),
    }
}

fn key(l: &str, r: &str, p: &str) -> Key {
    (l.to_owned(), r.to_owned(), p.to_owned())
}

/// A payload of one or more resources, with the location named when the
/// device's profile is by location.
fn payload(k: &Known, l: &str, parts: &[(&str, &str, Json)]) -> Json {
    let mut o = Map::new();
    if located(k) {
        let name = if l.is_empty() { "MAIN" } else { l };
        o.insert("location".into(), json!({"locationName": name}));
    }
    for (r, p, v) in parts {
        let e = o.entry((*r).to_owned()).or_insert_with(|| json!({}));
        if let Some(m) = e.as_object_mut() {
            m.insert((*p).to_owned(), v.clone());
        }
    }
    Json::Object(o)
}

/// The nearest value of a range for a wanted one.
fn in_range(v: f64, (min, max, step): (f64, f64, f64)) -> f64 {
    let x = ((v - min) / step).round() * step + min;
    x.clamp(min, max)
}

/// A command's resources and properties, what confirms it, and its location.
type Built = (Vec<(&'static str, &'static str, Json)>, Vec<(Key, Want)>, String);

/// Translates one of the catalogue's commands for a part of the device.
pub fn command(
    k: &Known,
    flat: &Flat,
    part: &str,
    cap: &str,
    cmd: &str,
    args: &BTreeMap<String, Data>,
) -> Result<Cmd, RpcError> {
    let (_, fam) = family(&k.device_type).ok_or_else(|| unsupported(cap, cmd))?;
    let planned = plan(k, flat).ok_or_else(|| unsupported(cap, cmd))?;
    let p = planned
        .1
        .iter()
        .find(|p| p.part == part)
        .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("the device has no part {part}")))?;
    if !p.capabilities.iter().any(|c| c.capability == cap) {
        return Err(unsupported(cap, cmd));
    }
    let pf = profile(&k.profile);
    let mut refused = None;
    let (payload_parts, expect, l): Built = match (fam, cap, cmd) {
        (Family::Program, "operational_state", _) | (Family::Program, "onoff", _) => {
            let l = location_from_part(part).unwrap_or_else(|| part.to_ascii_uppercase());
            let (op, w) = operation(&pf, &l).ok_or_else(|| unsupported(cap, cmd))?;
            let current = key(&l, "runState", "currentState");
            let (value, want): (&str, &'static [&'static str]) = match (cap, cmd) {
                ("operational_state", "start") => {
                    only(args, &["program"])?;
                    if args.contains_key("program") {
                        return Err(bad("this appliance's programs are chosen on the appliance"));
                    }
                    ("START", &["running", "delayed"])
                }
                ("operational_state", "resume") => {
                    only(args, &[])?;
                    ("START", &["running"])
                }
                ("operational_state", "pause") => {
                    only(args, &[])?;
                    ("PAUSE", &["paused"])
                }
                ("operational_state", "stop") => {
                    only(args, &[])?;
                    ("STOP", &["idle", "finished", "off"])
                }
                ("onoff", "turn_on") => (
                    "POWER_ON",
                    &[
                        "idle",
                        "delayed",
                        "running",
                        "paused",
                        "action_required",
                        "finished",
                        "error",
                    ],
                ),
                ("onoff", "turn_off") => ("POWER_OFF", &["off"]),
                ("onoff", "toggle") => {
                    if s(flat, &l, "runState", "currentState") == Some("POWER_OFF") {
                        (
                            "POWER_ON",
                            &[
                                "idle",
                                "delayed",
                                "running",
                                "paused",
                                "action_required",
                                "finished",
                                "error",
                            ],
                        )
                    } else {
                        ("POWER_OFF", &["off"])
                    }
                }
                _ => return Err(unsupported(cap, cmd)),
            };
            if !w.iter().any(|x| x == value) {
                return Err(unsupported(cap, cmd));
            }
            if value == "START" && b(flat, &l, "remoteControlEnable", "remoteControlEnabled") == Some(false) {
                refused = Some(
                    "The appliance does not allow a start from afar now: turn on its remote start on the appliance first."
                        .to_owned(),
                );
            }
            (
                vec![("operation", op, json!(value))],
                vec![(current, Want::Run(want))],
                l,
            )
        }
        (Family::Fridge, "onoff", _) => {
            let prop = FRIDGE_SWITCHES
                .iter()
                .find(|(_, p)| *p == part)
                .map(|(x, _)| *x)
                .ok_or_else(|| unsupported(cap, cmd))?;
            writable(&pf, "", "refrigeration", prop).ok_or_else(|| unsupported(cap, cmd))?;
            only(args, &[])?;
            let on = match cmd {
                "turn_on" => true,
                "turn_off" => false,
                "toggle" => b(flat, "", "refrigeration", prop) != Some(true),
                _ => return Err(unsupported(cap, cmd)),
            };
            (
                vec![("refrigeration", prop, json!(on))],
                vec![(key("", "refrigeration", prop), Want::Is(json!(on)))],
                String::new(),
            )
        }
        (Family::Hood, "onoff" | "level", _) if part == "light" => {
            let r = pf
                .get(&key("", "lamp", "lampBrightness"))
                .filter(|p| p.writable)
                .and_then(|p| p.range)
                .ok_or_else(|| unsupported(cap, cmd))?;
            let v = match (cap, cmd) {
                ("onoff", "turn_on") => r.1,
                ("onoff", "turn_off") => r.0,
                ("onoff", "toggle") => {
                    if n(flat, "", "lamp", "lampBrightness").unwrap_or(0.0) > 0.0 {
                        r.0
                    } else {
                        r.1
                    }
                }
                ("level", "set_level") => {
                    only(args, &["level", "transition"])?;
                    in_range(arg_num(args, "level", 0.0, 100.0)? / 100.0 * r.1, r)
                }
                _ => return Err(unsupported(cap, cmd)),
            };
            (
                vec![("lamp", "lampBrightness", json!(v as i64))],
                vec![(key("", "lamp", "lampBrightness"), Want::Near(v, 0.0))],
                String::new(),
            )
        }
        (Family::Hood, "fan", "set_speed") => {
            only(args, &["speed"])?;
            let r = pf
                .get(&key("", "ventilation", "fanSpeed"))
                .filter(|p| p.writable)
                .and_then(|p| p.range)
                .ok_or_else(|| unsupported(cap, cmd))?;
            let v = in_range(arg_num(args, "speed", 0.0, 100.0)? / 100.0 * r.1, r);
            (
                vec![("ventilation", "fanSpeed", json!(v as i64))],
                vec![(key("", "ventilation", "fanSpeed"), Want::Near(v, 0.0))],
                String::new(),
            )
        }
        (_, "onoff", _) => {
            only(args, &[])?;
            let prop = power_prop(fam)
                .iter()
                .find(|p| writable(&pf, "", "operation", p).is_some())
                .ok_or_else(|| unsupported(cap, cmd))?;
            let on = match cmd {
                "turn_on" => true,
                "turn_off" => false,
                "toggle" => s(flat, "", "operation", prop) != Some("POWER_ON"),
                _ => return Err(unsupported(cap, cmd)),
            };
            let v = if on { "POWER_ON" } else { "POWER_OFF" };
            (
                vec![("operation", prop, json!(v))],
                vec![(key("", "operation", prop), Want::Is(json!(v)))],
                String::new(),
            )
        }
        (Family::AirConditioner | Family::WaterHeater, "thermostat", "set_setpoint") => {
            only(args, &["setpoint"])?;
            let v = arg_num(args, "setpoint", 4.0, 90.0)?;
            let unit = s(flat, "", "temperature", "unit").unwrap_or("C");
            let target = if unit == "F" {
                (v * 9.0 / 5.0 + 32.0).round()
            } else {
                v
            };
            let mode = s(flat, "", "airConJobMode", "currentJobMode");
            let prop = ["targetTemperature"]
                .into_iter()
                .chain(match mode {
                    Some("COOL") => Some("coolTargetTemperature"),
                    Some("HEAT") => Some("heatTargetTemperature"),
                    _ => None,
                })
                .find(|p| writable(&pf, "", "temperature", p).is_some())
                .ok_or_else(|| unsupported(cap, cmd))?;
            let def = writable(&pf, "", "temperature", prop).ok_or_else(|| unsupported(cap, cmd))?;
            let target = match def.range {
                Some(r) => {
                    let x = in_range(target, r);
                    if (x - target).abs() > r.2 {
                        return Err(bad(format!(
                            "the setpoint must be from {} to {} {unit}",
                            r.0, r.1
                        )));
                    }
                    x
                }
                None => target,
            };
            (
                vec![
                    ("temperature", prop, json!(target)),
                    ("temperature", "unit", json!(unit)),
                ],
                vec![(
                    key("", "temperature", "targetTemperature"),
                    Want::Near(target, 0.5),
                )],
                String::new(),
            )
        }
        (Family::AirConditioner | Family::WaterHeater, "thermostat", "set_mode") => {
            only(args, &["mode"])?;
            let want = arg_text(args, "mode")?;
            let power = power_prop(fam)[0];
            if want == "off" {
                (
                    vec![("operation", power, json!("POWER_OFF"))],
                    vec![(key("", "operation", power), Want::Is(json!("POWER_OFF")))],
                    String::new(),
                )
            } else if fam == Family::WaterHeater {
                if want != "heat" {
                    return Err(bad(format!("the water heater has no mode {want}")));
                }
                (
                    vec![("operation", power, json!("POWER_ON"))],
                    vec![(key("", "operation", power), Want::Is(json!("POWER_ON")))],
                    String::new(),
                )
            } else {
                let j = writable(&pf, "", "airConJobMode", "currentJobMode")
                    .ok_or_else(|| unsupported(cap, cmd))?;
                let m = j
                    .write
                    .iter()
                    .find(|m| thermostat_mode(m) == Some(want))
                    .ok_or_else(|| bad(format!("the air conditioner has no mode {want}")))?
                    .clone();
                let mut parts = Vec::new();
                let mut expect = vec![(
                    key("", "airConJobMode", "currentJobMode"),
                    Want::Is(json!(m.clone())),
                )];
                if s(flat, "", "operation", power) != Some("POWER_ON") {
                    parts.push(("operation", power, json!("POWER_ON")));
                    expect.push((key("", "operation", power), Want::Is(json!("POWER_ON"))));
                }
                parts.push(("airConJobMode", "currentJobMode", json!(m)));
                (parts, expect, String::new())
            }
        }
        (_, "fan", "set_speed") => {
            only(args, &["speed"])?;
            let (p, def) = wind(&pf)
                .filter(|(_, d)| d.writable)
                .ok_or_else(|| unsupported(cap, cmd))?;
            let st = steps(def);
            if st.is_empty() {
                return Err(unsupported(cap, cmd));
            }
            let sp = arg_num(args, "speed", 0.0, 100.0)?;
            let i = ((sp / 100.0 * st.len() as f64).ceil() as usize).clamp(1, st.len()) - 1;
            let v = st[i].clone();
            (
                vec![("airFlow", p, json!(v.clone()))],
                vec![(key("", "airFlow", p), Want::Is(json!(v)))],
                String::new(),
            )
        }
        (_, "fan", "set_mode") => {
            only(args, &["mode"])?;
            let want = arg_text(args, "mode")?.to_ascii_uppercase();
            if let Some((r, p)) = job_prop(fam)
                && let Some(j) = writable(&pf, "", r, p)
            {
                if !j.write.contains(&want) {
                    return Err(bad(format!("the fan has no mode {}", want.to_ascii_lowercase())));
                }
                (
                    vec![(r, p, json!(want.clone()))],
                    vec![(key("", r, p), Want::Is(json!(want)))],
                    String::new(),
                )
            } else {
                let (p, def) = wind(&pf)
                    .filter(|(_, d)| d.writable)
                    .ok_or_else(|| unsupported(cap, cmd))?;
                if !def.write.contains(&want) {
                    return Err(bad(format!("the fan has no mode {}", want.to_ascii_lowercase())));
                }
                (
                    vec![("airFlow", p, json!(want.clone()))],
                    vec![(key("", "airFlow", p), Want::Is(json!(want)))],
                    String::new(),
                )
            }
        }
        (Family::Robot, "vacuum", _) => {
            only(args, &[])?;
            let def =
                writable(&pf, "", "operation", "cleanOperationMode").ok_or_else(|| unsupported(cap, cmd))?;
            let paused = s(flat, "", "runState", "currentState") == Some("PAUSE");
            let (v, want): (&str, Want) = match cmd {
                "start" if paused && def.write.iter().any(|x| x == "RESUME") => {
                    ("RESUME", Want::Run(&["running"]))
                }
                "start" => ("START", Want::Run(&["running"])),
                "pause" => ("PAUSE", Want::Is(json!("PAUSE"))),
                "return_to_dock" => ("HOMING", Want::Is(json!("HOMING"))),
                _ => return Err(unsupported(cap, cmd)),
            };
            if !def.write.iter().any(|x| x == v) {
                return Err(unsupported(cap, cmd));
            }
            // The robot's run state is not a program's: "cleaning" is any
            // state that is not idle, docked, returning, paused or an error.
            let want = match want {
                Want::Run(_) => Want::Run(&["running", "action_required"]),
                w => w,
            };
            (
                vec![("operation", "cleanOperationMode", json!(v))],
                vec![(key("", "runState", "currentState"), want)],
                String::new(),
            )
        }
        _ => return Err(unsupported(cap, cmd)),
    };
    Ok(Cmd {
        payload: payload(k, &l, &payload_parts),
        expect,
        refused,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    fn dev(t: &str, profile: Json) -> Known {
        Known {
            id: "d".into(),
            device_type: t.into(),
            model: None,
            profile,
            events_until: 0,
        }
    }
    fn flat(v: Json) -> Flat {
        let mut f = Flat::new();
        flatten(&v, &mut f);
        f
    }
    fn find<'a>(r: &'a [Out], part: &str, cap: &str, v: &str) -> &'a Data {
        &r.iter()
            .find(|x| x.0 == part && x.1 == cap && x.2 == v)
            .unwrap_or_else(|| panic!("no {part}.{cap}.{v} in {r:?}"))
            .3
    }
    fn args(v: Json) -> BTreeMap<String, Data> {
        serde_json::from_value(v).unwrap()
    }

    /// Home Assistant's recorded washer (tests/components/lg_thinq).
    fn washer() -> Known {
        dev(
            "DEVICE_WASHER",
            json!({
                "notification": {"push": ["WASHING_IS_COMPLETE", "ERROR_DURING_WASHING"]},
                "property": [{
                    "cycle": {"cycleCount": {"mode": ["r"], "type": "number"}},
                    "detergent": {"detergentSetting": "NORMAL"},
                    "location": {"locationName": "MAIN"},
                    "operation": {"washerOperationMode": {"mode": ["w"], "type": "enum", "value": {"w": ["START", "STOP", "POWER_OFF", "POWER_ON"]}}},
                    "remoteControlEnable": {"remoteControlEnabled": {"mode": ["r"], "type": "boolean", "value": {"r": [false, true]}}},
                    "runState": {"currentState": {"mode": ["r"], "type": "enum", "value": {"r": ["END", "RUNNING", "PAUSE", "INITIAL", "RINSING", "POWER_OFF", "RESERVED", "ERROR", "SPINNING"]}}},
                    "timer": {
                        "remainHour": {"mode": ["r"], "type": "range", "value": {"r": {"max": 30, "min": 0, "step": 1}}},
                        "remainMinute": {"mode": ["r"], "type": "range", "value": {"r": {"max": 59, "min": 0, "step": 1}}}
                    }
                }]
            }),
        )
    }

    #[test]
    fn a_washer_runs_a_program() {
        let k = washer();
        let st = flat(json!({
            "cycle": {"cycleCount": 10}, "location": {"locationName": "MAIN"},
            "remoteControlEnable": {"remoteControlEnabled": true},
            "runState": {"currentState": "RINSING"},
            "timer": {"remainHour": 0, "remainMinute": 45}
        }));
        let (kind, parts) = plan(&k, &st).unwrap();
        assert_eq!(kind, Some("washer"));
        let op = parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "operational_state")
            .unwrap();
        assert_eq!(op.features, ["remote_start", "stop"]);
        assert!(parts[0].capabilities.iter().any(|c| c.capability == "onoff"));
        let r = readings(&k, &st, 1_000_000_000_000);
        assert_eq!(
            find(&r, "main", "operational_state", "state"),
            &Data::Text("running".into())
        );
        assert_eq!(
            find(&r, "main", "operational_state", "phase"),
            &Data::Text("Rinsing".into())
        );
        assert_eq!(
            find(&r, "main", "operational_state", "ends_at"),
            &Data::Text(homesm_base::time::format_rfc3339(
                (1_000_000_000_000 + 45 * 60_000 + 30_000) / 60_000 * 60_000
            ))
        );
        assert_eq!(find(&r, "main", "onoff", "on"), &Data::Bool(true));
        let c = command(&k, &st, "main", "operational_state", "stop", &BTreeMap::new()).unwrap();
        assert_eq!(
            c.payload,
            json!({"location": {"locationName": "MAIN"}, "operation": {"washerOperationMode": "STOP"}})
        );
        let mut st2 = st.clone();
        flatten(&json!({"runState": {"currentState": "INITIAL"}}), &mut st2);
        assert!(holds(&st2, &c.expect));
        assert!(!holds(&st, &c.expect));
        assert_eq!(
            command(&k, &st, "main", "operational_state", "pause", &BTreeMap::new())
                .unwrap_err()
                .code,
            code::UNSUPPORTED_COMMAND,
            "the washer takes no PAUSE"
        );
        flatten(
            &json!({"remoteControlEnable": {"remoteControlEnabled": false}, "runState": {"currentState": "INITIAL"}}),
            &mut st2,
        );
        let c = command(&k, &st2, "main", "operational_state", "start", &BTreeMap::new()).unwrap();
        assert!(c.refused.unwrap().contains("remote start"));
        flatten(&json!({"runState": {"currentState": "END"}}), &mut st2);
        let r = readings(&k, &st2, 0);
        assert_eq!(
            find(&r, "main", "operational_state", "state"),
            &Data::Text("finished".into())
        );
        assert_eq!(find(&r, "main", "operational_state", "ends_at"), &Data::Null);
        assert_eq!(push_event("WASHING_IS_COMPLETE"), None);
        assert_eq!(
            push_event("ERROR_DURING_WASHING").as_deref(),
            Some("Error during washing")
        );
    }

    /// Home Assistant's recorded air conditioner.
    fn ac() -> Known {
        dev(
            "DEVICE_AIR_CONDITIONER",
            json!({"property": {
                "airConJobMode": {"currentJobMode": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["AIR_CLEAN", "COOL", "AIR_DRY"], "w": ["AIR_CLEAN", "COOL", "AIR_DRY"]}}},
                "airFlow": {"windStrength": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["LOW", "MID", "HIGH", "AUTO"], "w": ["LOW", "MID", "HIGH", "AUTO"]}}},
                "airQualitySensor": {"PM2": {"mode": ["r"], "type": "number"}, "humidity": {"mode": ["r"], "type": "number"}},
                "operation": {"airConOperationMode": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["POWER_ON", "POWER_OFF"], "w": ["POWER_ON", "POWER_OFF"]}}},
                "temperature": {
                    "currentTemperature": {"mode": ["r"], "type": "number"},
                    "targetTemperature": {"mode": ["r", "w"], "type": "range", "value": {"r": {"max": 30, "min": 18, "step": 1}, "w": {"max": 30, "min": 18, "step": 1}}},
                    "unit": {"mode": ["r"], "type": "enum", "value": {"r": ["C", "F"]}}
                }
            }}),
        )
    }

    #[test]
    fn an_air_conditioner() {
        let k = ac();
        let st = flat(json!({
            "airConJobMode": {"currentJobMode": "COOL"}, "airFlow": {"windStrength": "MID"},
            "airQualitySensor": {"PM2": 24, "humidity": 40},
            "operation": {"airConOperationMode": "POWER_ON"},
            "temperature": {"currentTemperature": 25, "targetTemperature": 19, "unit": "C"}
        }));
        let (kind, parts) = plan(&k, &st).unwrap();
        assert_eq!(kind, Some("air_conditioner"));
        let th = parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "thermostat")
            .unwrap();
        assert_eq!(
            th.limits["mode"].options.clone().unwrap(),
            ["off", "fan_only", "cool", "dry"]
        );
        let r = readings(&k, &st, 0);
        assert_eq!(find(&r, "main", "thermostat", "mode"), &Data::Text("cool".into()));
        assert_eq!(find(&r, "main", "thermostat", "setpoint"), &Data::Number(19.0));
        assert_eq!(find(&r, "main", "fan", "speed"), &Data::Number(67.0));
        assert_eq!(find(&r, "main", "fan", "mode"), &Data::Text("mid".into()));
        assert_eq!(find(&r, "main", "pm25_measurement", "pm25"), &Data::Number(24.0));
        let c = command(
            &k,
            &st,
            "main",
            "thermostat",
            "set_setpoint",
            &args(json!({"setpoint": 22.4})),
        )
        .unwrap();
        assert_eq!(
            c.payload,
            json!({"temperature": {"targetTemperature": 22.0, "unit": "C"}})
        );
        assert_eq!(
            command(
                &k,
                &st,
                "main",
                "thermostat",
                "set_setpoint",
                &args(json!({"setpoint": 10}))
            )
            .unwrap_err()
            .code,
            code::INVALID_ARGUMENTS
        );
        let c = command(&k, &st, "main", "fan", "set_speed", &args(json!({"speed": 100}))).unwrap();
        assert_eq!(c.payload, json!({"airFlow": {"windStrength": "HIGH"}}));
        let mut off = st.clone();
        flatten(
            &json!({"operation": {"airConOperationMode": "POWER_OFF"}}),
            &mut off,
        );
        let c = command(
            &k,
            &off,
            "main",
            "thermostat",
            "set_mode",
            &args(json!({"mode": "dry"})),
        )
        .unwrap();
        assert_eq!(
            c.payload,
            json!({"operation": {"airConOperationMode": "POWER_ON"}, "airConJobMode": {"currentJobMode": "AIR_DRY"}})
        );
        assert_eq!(
            find(&readings(&k, &off, 0), "main", "thermostat", "mode"),
            &Data::Text("off".into())
        );
    }

    #[test]
    fn a_dehumidifier_a_hood_a_fridge_and_a_robot() {
        let k = dev(
            "DEVICE_DEHUMIDIFIER",
            json!({"property": {
                "airFlow": {"windStrengthLevel": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["LOW", "HIGH"], "w": ["LOW", "HIGH"]}}},
                "operation": {"dehumidifierOperationMode": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["POWER_ON", "POWER_OFF"], "w": ["POWER_ON", "POWER_OFF"]}}},
                "dehumidifierJobMode": {"currentJobMode": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["SMART_HUMIDITY", "INTENSIVE_DRY"], "w": ["SMART_HUMIDITY", "INTENSIVE_DRY"]}}},
                "humidity": {"currentHumidity": {"mode": ["r"], "type": "range", "value": {"r": {"max": 100, "min": 0, "step": 1}}}}
            }}),
        );
        let st = flat(
            json!({"airFlow": {"windStrengthLevel": "HIGH"}, "dehumidifierJobMode": {"currentJobMode": "SMART_HUMIDITY"},
                             "humidity": {"currentHumidity": 80, "targetHumidity": 55}, "operation": {"dehumidifierOperationMode": "POWER_ON"}}),
        );
        let r = readings(&k, &st, 0);
        assert_eq!(
            find(&r, "main", "humidity_measurement", "humidity"),
            &Data::Number(80.0)
        );
        assert_eq!(find(&r, "main", "fan", "speed"), &Data::Number(100.0));
        assert_eq!(
            find(&r, "main", "fan", "mode"),
            &Data::Text("smart_humidity".into())
        );
        let c = command(
            &k,
            &st,
            "main",
            "fan",
            "set_mode",
            &args(json!({"mode": "intensive_dry"})),
        )
        .unwrap();
        assert_eq!(
            c.payload,
            json!({"dehumidifierJobMode": {"currentJobMode": "INTENSIVE_DRY"}})
        );
        let c = command(&k, &st, "main", "onoff", "turn_off", &BTreeMap::new()).unwrap();
        assert_eq!(
            c.payload,
            json!({"operation": {"dehumidifierOperationMode": "POWER_OFF"}})
        );

        let hood = dev(
            "DEVICE_HOOD",
            json!({"property": {
                "ventilation": {"fanSpeed": {"mode": ["r", "w"], "type": "range", "value": {"r": {"max": 5, "min": 0, "step": 1}, "w": {"max": 5, "min": 0, "step": 1}}}},
                "lamp": {"lampBrightness": {"mode": ["r", "w"], "type": "range", "value": {"r": {"max": 2, "min": 0, "step": 1}, "w": {"max": 2, "min": 0, "step": 1}}}}
            }}),
        );
        let st = flat(json!({"ventilation": {"fanSpeed": 1}, "lamp": {"lampBrightness": 2}}));
        let (_, parts) = plan(&hood, &st).unwrap();
        assert_eq!(
            parts.iter().map(|p| p.part.as_str()).collect::<Vec<_>>(),
            ["light", "main"]
        );
        assert_eq!(parts[0].kind.as_deref(), Some("light"));
        let r = readings(&hood, &st, 0);
        assert_eq!(find(&r, "main", "fan", "speed"), &Data::Number(20.0));
        assert_eq!(find(&r, "light", "level", "level"), &Data::Number(100.0));
        let c = command(
            &hood,
            &st,
            "light",
            "level",
            "set_level",
            &args(json!({"level": 50})),
        )
        .unwrap();
        assert_eq!(c.payload, json!({"lamp": {"lampBrightness": 1}}));
        let c = command(
            &hood,
            &st,
            "main",
            "fan",
            "set_speed",
            &args(json!({"speed": 60})),
        )
        .unwrap();
        assert_eq!(c.payload, json!({"ventilation": {"fanSpeed": 3}}));

        let fridge = dev(
            "DEVICE_REFRIGERATOR",
            json!({"property": {
                "doorStatus": [{"locationName": "MAIN", "doorState": {"mode": ["r"], "type": "enum", "value": {"r": ["OPEN", "CLOSE"]}}}],
                "refrigeration": {"expressMode": {"mode": ["r", "w"], "type": "boolean", "value": {"r": [false, true], "w": [false, true]}}}
            }}),
        );
        let st = flat(
            json!({"doorStatus": [{"locationName": "MAIN", "doorState": "OPEN"}], "refrigeration": {"expressMode": false}}),
        );
        let r = readings(&fridge, &st, 0);
        assert_eq!(find(&r, "main", "contact", "open"), &Data::Bool(true));
        assert_eq!(find(&r, "express_mode", "onoff", "on"), &Data::Bool(false));
        let c = command(&fridge, &st, "express_mode", "onoff", "turn_on", &BTreeMap::new()).unwrap();
        assert_eq!(c.payload, json!({"refrigeration": {"expressMode": true}}));

        let robot = dev(
            "DEVICE_ROBOT_CLEANER",
            json!({"property": {
                "runState": {"currentState": {"mode": ["r"], "type": "enum", "value": {"r": ["CLEANING", "HOMING", "CHARGING", "PAUSE"]}}},
                "operation": {"cleanOperationMode": {"mode": ["w"], "type": "enum", "value": {"w": ["START", "PAUSE", "HOMING", "RESUME"]}}},
                "battery": {"percent": {"mode": ["r"], "type": "number"}}
            }}),
        );
        let st = flat(json!({"runState": {"currentState": "PAUSE"}, "battery": {"percent": 77}}));
        let r = readings(&robot, &st, 0);
        assert_eq!(find(&r, "main", "vacuum", "state"), &Data::Text("paused".into()));
        assert_eq!(find(&r, "main", "battery", "level"), &Data::Number(77.0));
        let c = command(&robot, &st, "main", "vacuum", "start", &BTreeMap::new()).unwrap();
        assert_eq!(c.payload, json!({"operation": {"cleanOperationMode": "RESUME"}}));
        assert!(family("DEVICE_WATER_PURIFIER").is_none());
    }

    #[test]
    fn locations_are_parts() {
        let mut f = Flat::new();
        flatten(
            &json!([
                {"location": {"locationName": "UPPER"}, "runState": {"currentState": "PREHEATING"}},
                {"location": {"locationName": "LOWER"}, "runState": {"currentState": "INITIAL"}}
            ]),
            &mut f,
        );
        assert_eq!(
            f[&("UPPER".into(), "runState".into(), "currentState".into())],
            json!("PREHEATING")
        );
        assert_eq!(part_id("UPPER"), "upper");
        assert_eq!(part_id(""), "main");
        assert_eq!(words("STEAM_SOFTENING"), "Steam softening");
        assert_eq!(run_state("RESERVED"), "delayed");
    }
}
