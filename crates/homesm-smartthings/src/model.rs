//! What SmartThings' devices are in HomeSM's terms: a device's kind from
//! its maker's category, a part per component, the catalogue's
//! capabilities from SmartThings' own, their values converted, and the
//! catalogue's commands translated into SmartThings' commands with the
//! values that confirm them (`docs/modules/smartthings.md`, "The devices").
//!
//! The names of SmartThings' capabilities, attributes, values and
//! categories are those of its published capability reference; which of
//! them belong together on a device follows Home Assistant's SmartThings
//! integration (Apache-2.0, `NOTICE`).

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_protocol::{Limits, Part, PartCapability, RpcError, code};
use serde_json::{Value as Json, json};

use crate::store::{Component, Known};

/// One attribute's value as SmartThings last reported it.
#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    pub value: Json,
    pub unit: Option<String>,
}

/// A component's attributes: capability → attribute → value.
pub type Caps = BTreeMap<String, BTreeMap<String, Attr>>;
/// A device's attributes by component.
pub type Status = BTreeMap<String, Caps>;

/// The largest number of attributes kept for one device.
pub const MAX_ATTRS: usize = 400;

/// Reads `GET /v1/devices/{id}/status`: `{"components": {"main":
/// {"switch": {"switch": {"value": "on"}}}}}`.
pub fn parse_status(v: &Json) -> Status {
    let mut out = Status::new();
    let mut n = 0;
    let Some(comps) = v.get("components").and_then(Json::as_object) else {
        return out;
    };
    for (c, caps) in comps {
        let Some(caps) = caps.as_object() else { continue };
        for (cap, attrs) in caps {
            let Some(attrs) = attrs.as_object() else { continue };
            for (a, at) in attrs {
                if n >= MAX_ATTRS {
                    return out;
                }
                let Some(value) = at.get("value") else { continue };
                if value.is_null() {
                    continue;
                }
                n += 1;
                out.entry(c.clone())
                    .or_default()
                    .entry(cap.clone())
                    .or_default()
                    .insert(
                        a.clone(),
                        Attr {
                            value: value.clone(),
                            unit: at.get("unit").and_then(Json::as_str).map(str::to_owned),
                        },
                    );
            }
        }
    }
    out
}

/// A device event's new value, kept in the status.
pub fn apply(
    st: &mut Status,
    component: &str,
    capability: &str,
    attribute: &str,
    value: &Json,
    unit: Option<&str>,
) {
    let count: usize = st.values().flat_map(|c| c.values()).map(BTreeMap::len).sum();
    let known = st
        .get(component)
        .and_then(|c| c.get(capability))
        .is_some_and(|c| c.contains_key(attribute));
    if !known && count >= MAX_ATTRS {
        return;
    }
    st.entry(component.to_owned())
        .or_default()
        .entry(capability.to_owned())
        .or_default()
        .insert(
            attribute.to_owned(),
            Attr {
                value: value.clone(),
                unit: unit.map(str::to_owned),
            },
        );
}

/// Reads an item of `GET /v1/devices`.
pub fn known(v: &Json) -> Option<Known> {
    let id = v.get("deviceId")?.as_str()?.to_owned();
    let text = |p: &str| {
        v.pointer(p)
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(100).collect::<String>())
    };
    let components = v
        .get("components")?
        .as_array()?
        .iter()
        .take(16)
        .filter_map(|c| {
            let id = c.get("id")?.as_str()?.to_owned();
            let capabilities = c
                .get("capabilities")?
                .as_array()?
                .iter()
                .filter_map(|x| x.get("id").and_then(Json::as_str).map(str::to_owned))
                .take(64)
                .collect();
            let cats = c.get("categories").and_then(Json::as_array);
            let cat = |t: &str| {
                cats.and_then(|cs| {
                    cs.iter()
                        .find(|x| x.get("categoryType").and_then(Json::as_str) == Some(t))
                        .and_then(|x| x.get("name").and_then(Json::as_str))
                        .map(str::to_owned)
                })
            };
            Some(Component {
                id,
                label: c
                    .get("label")
                    .and_then(Json::as_str)
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(|l| l.chars().take(60).collect()),
                capabilities,
                category: cat("manufacturer").or_else(|| cat("user")),
            })
        })
        .collect();
    let maker = text("/ocf/manufacturerName")
        .or_else(|| text("/viper/manufacturerName"))
        .or_else(|| text("/manufacturerName").filter(|m| m != "SmartThingsCommunity" && m != "SmartThings"))
        .or_else(|| text("/deviceManufacturerCode"));
    let model = text("/ocf/modelNumber")
        .or_else(|| text("/viper/modelName"))
        .or_else(|| text("/name"));
    Some(Known {
        id,
        maker,
        model,
        model_id: text("/deviceTypeName").or_else(|| text("/presentationId")),
        integration: text("/type"),
        components,
    })
}

/// A device's kind from its maker's category of its main component.
pub fn kind(category: &str) -> Option<&'static str> {
    Some(match category {
        "Light" => "light",
        "Switch" => "switch",
        "SmartPlug" => "plug",
        "ContactSensor" | "Door" => "contact_sensor",
        "MotionSensor" | "PresenceSensor" => "motion_sensor",
        "LeakSensor" | "WaterFreezeDetector" => "leak_sensor",
        "TempHumiditySensor" | "TempSensor" | "HumiditySensor" => "climate_sensor",
        "LightSensor" => "light_sensor",
        "PowerMeter" | "CurbPowerMeter" => "power_meter",
        "Thermostat" => "thermostat",
        "Blind" | "Shade" => "blind",
        "GarageDoor" => "garage_door",
        "SmartLock" => "lock",
        "Fan" => "fan",
        "AirPurifier" => "air_purifier",
        "AirQualityDetector" => "air_quality_sensor",
        "WaterValve" | "GasValve" => "valve",
        "Siren" => "siren",
        "SmokeDetector" => "smoke_sensor",
        "Television" | "Projector" => "tv",
        "Speaker" | "NetworkAudio" | "VoiceAssistance" => "speaker",
        "Receiver" | "HomeTheater" | "SetTop" | "BluRayPlayer" | "UPnPMediaRenderer" => "media_player",
        "RobotCleaner" => "vacuum",
        "Washer" => "washer",
        "Dryer" => "dryer",
        "Dishwasher" => "dishwasher",
        "Oven" | "Range" | "Microwave" => "oven",
        "Cooktop" | "Stove" => "cooktop",
        "KitchenHood" => "hood",
        "Refrigerator" | "KimchiRefrigerator" | "CubeRefrigerator" | "WineCellar" => "fridge",
        "CoffeeMaker" => "coffee_maker",
        "WaterHeater" => "water_heater",
        "Humidifier" => "humidifier",
        "Dehumidifier" => "dehumidifier",
        "AirConditioner" => "air_conditioner",
        "Button" | "RemoteController" => "remote",
        "DoorBell" => "doorbell",
        "Camera" => "camera",
        _ => return None,
    })
}

/// A part's id from a component's: `main`, `switch1`, `freezer`;
/// SmartThings' camel case in snake case.
pub fn part_id(component: &str) -> String {
    let mut out = String::new();
    for c in component.chars().take(48) {
        if c.is_ascii_uppercase() {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let out = out.trim_matches('_').to_owned();
    match out.chars().next() {
        Some(c) if c.is_ascii_lowercase() => out,
        Some(_) => format!("c_{out}"),
        None => "component".into(),
    }
}

// ------------------------------------------------------------ the values

fn attr<'a>(cs: &'a Caps, cap: &str, a: &str) -> Option<&'a Attr> {
    cs.get(cap)?.get(a)
}
fn text<'a>(cs: &'a Caps, cap: &str, a: &str) -> Option<&'a str> {
    attr(cs, cap, a)?.value.as_str()
}
fn num(cs: &Caps, cap: &str, a: &str) -> Option<f64> {
    let v = &attr(cs, cap, a)?.value;
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}
fn unit<'a>(cs: &'a Caps, cap: &str, a: &str) -> Option<&'a str> {
    attr(cs, cap, a)?.unit.as_deref()
}
fn list(cs: &Caps, cap: &str, a: &str) -> Vec<String> {
    attr(cs, cap, a)
        .and_then(|x| x.value.as_array())
        .map(|l| {
            l.iter()
                .filter_map(Json::as_str)
                .take(32)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}
fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// A temperature in °C, from °F when the unit says so.
fn celsius(v: f64, unit: Option<&str>) -> f64 {
    match unit {
        Some("F") => round1((v - 32.0) * 5.0 / 9.0),
        _ => round1(v),
    }
}

/// SmartThings' thermostat modes in the catalogue's.
fn thermostat_mode(m: &str) -> Option<&'static str> {
    Some(match m {
        "off" => "off",
        "heat" | "emergency heat" | "auxheatonly" | "eco" | "away" | "rush hour" => "heat",
        "cool" => "cool",
        "auto" | "aIComfort" | "autocool" | "autoheat" => "auto",
        "fanonly" | "fan only" | "wind" | "fan" | "fanOnly" => "fan_only",
        "dryair" | "dry" => "dry",
        _ => return None,
    })
}

fn modes(supported: &[String], has_switch: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if has_switch {
        out.push("off".into());
    }
    for m in supported {
        if let Some(x) = thermostat_mode(m)
            && !out.iter().any(|o| o == x)
        {
            out.push(x.into());
        }
    }
    out
}

/// The operating-state capabilities of appliances, with their job state.
const OPERATING: &[(&str, &str)] = &[
    ("washerOperatingState", "washerJobState"),
    ("dryerOperatingState", "dryerJobState"),
    ("dishwasherOperatingState", "dishwasherJobState"),
    ("ovenOperatingState", "ovenJobState"),
];

fn operating(c: &Component) -> Option<(&'static str, &'static str)> {
    OPERATING
        .iter()
        .find(|(cap, _)| c.capabilities.iter().any(|x| x == cap))
        .copied()
}

/// A job state in plain words, for the phase.
fn phase(job: &str) -> Option<String> {
    let words = match job {
        "none" | "finish" | "finished" | "ready" => return None,
        "weightSensing" => "Weighing the load".into(),
        "preWash" | "prewash" => "Prewash".into(),
        "wash" | "aIWash" | "airWash" | "airwash" => "Washing".into(),
        "rinse" | "aIRinse" => "Rinsing".into(),
        "spin" | "aISpin" => "Spinning".into(),
        "drying" | "aIDrying" => "Drying".into(),
        "cooling" => "Cooling".into(),
        "wrinklePrevent" => "Keeping creases out".into(),
        "delayWash" => "Waiting to start".into(),
        "preDrain" => "Draining".into(),
        "preheat" | "preheating" => "Preheating".into(),
        "cooking" => "Cooking".into(),
        other => {
            // camelCase as words.
            let mut s = String::new();
            for (i, ch) in other.chars().take(40).enumerate() {
                if ch.is_ascii_uppercase() && i > 0 {
                    s.push(' ');
                    s.push(ch.to_ascii_lowercase());
                } else if i == 0 {
                    s.push(ch.to_ascii_uppercase());
                } else {
                    s.push(ch);
                }
            }
            s
        }
    };
    Some(words)
}

fn op_state(cs: &Caps, cap: &str, job_attr: &str) -> Option<&'static str> {
    let machine = text(cs, cap, "machineState")?;
    let job = text(cs, cap, job_attr).unwrap_or("none");
    if text(cs, "switch", "switch") == Some("off") {
        return Some("off");
    }
    Some(match (machine, job) {
        (_, "delayWash") => "delayed",
        ("run" | "running", _) => "running",
        ("pause" | "paused", _) => "paused",
        (_, "finish" | "finished") => "finished",
        ("stop" | "ready", _) => "idle",
        _ => "idle",
    })
}

/// The robot's movement in the catalogue's states.
fn vacuum_state(m: &str) -> Option<&'static str> {
    Some(match m {
        "cleaning" | "point" | "after" | "reserve_cleaning" => "cleaning",
        "homing" => "returning",
        "charging" => "docked",
        "idle" | "powerOff" | "reserve" => "idle",
        "pause" => "paused",
        "alarm" => "error",
        _ => return None,
    })
}

const TURBO: &[&str] = &["off", "on", "silence", "extraSilence"];

/// The European common air quality index (CAQI) in the catalogue's levels.
fn caqi(v: f64) -> &'static str {
    match v {
        x if x < 25.0 => "good",
        x if x < 50.0 => "fair",
        x if x < 75.0 => "moderate",
        x if x <= 100.0 => "poor",
        _ => "very_poor",
    }
}

/// What the fan's speed is, from its level (0 to 4) or percent, or from an
/// air conditioner's fan mode among its modes.
fn fan_speed(cs: &Caps) -> Option<f64> {
    if let Some(p) = num(cs, "fanSpeedPercent", "percent") {
        return Some(p.clamp(0.0, 100.0));
    }
    if let Some(l) = num(cs, "fanSpeed", "fanSpeed") {
        return Some((l * 25.0).clamp(0.0, 100.0));
    }
    let mode = text(cs, "airConditionerFanMode", "fanMode")?;
    let steps: Vec<String> = list(cs, "airConditionerFanMode", "supportedAcFanModes")
        .into_iter()
        .filter(|m| m != "auto")
        .collect();
    let i = steps.iter().position(|m| m == mode)?;
    Some(((i + 1) as f64 * 100.0 / steps.len() as f64).round())
}

/// The catalogue's values of one component: (capability, value, data).
fn component_values(c: &Component, cs: &Caps) -> Vec<(&'static str, &'static str, Data)> {
    let has = |cap: &str| c.capabilities.iter().any(|x| x == cap);
    let mut out: Vec<(&'static str, &'static str, Data)> = Vec::new();
    let mut put = |cap: &'static str, value: &'static str, d: Option<Data>| {
        if let Some(d) = d {
            out.push((cap, value, d));
        }
    };
    if has("switch") {
        put(
            "onoff",
            "on",
            text(cs, "switch", "switch").map(|s| Data::Bool(s == "on")),
        );
    }
    if has("switchLevel") && !has("windowShade") {
        put(
            "level",
            "level",
            num(cs, "switchLevel", "level").map(|l| Data::Number(l.clamp(0.0, 100.0))),
        );
    }
    if has("colorTemperature") {
        put(
            "color_temperature",
            "kelvin",
            num(cs, "colorTemperature", "colorTemperature").map(Data::Number),
        );
    }
    if has("colorControl")
        && let (Some(h), Some(s)) = (
            num(cs, "colorControl", "hue"),
            num(cs, "colorControl", "saturation"),
        )
    {
        put(
            "color",
            "color",
            Some(Data::Color(homesm_base::Color {
                xy: None,
                hs: Some([round1((h * 3.6).clamp(0.0, 360.0)), round1(s.clamp(0.0, 100.0))]),
                rgb: None,
            })),
        );
    }
    if has("temperatureMeasurement") {
        put(
            "temperature_measurement",
            "temperature",
            num(cs, "temperatureMeasurement", "temperature")
                .map(|t| Data::Number(celsius(t, unit(cs, "temperatureMeasurement", "temperature")))),
        );
    }
    if has("relativeHumidityMeasurement") {
        put(
            "humidity_measurement",
            "humidity",
            num(cs, "relativeHumidityMeasurement", "humidity").map(Data::Number),
        );
    }
    if has("illuminanceMeasurement") {
        put(
            "illuminance_measurement",
            "illuminance",
            num(cs, "illuminanceMeasurement", "illuminance").map(Data::Number),
        );
    }
    if has("contactSensor") {
        put(
            "contact",
            "open",
            text(cs, "contactSensor", "contact").map(|s| Data::Bool(s == "open")),
        );
    }
    if has("motionSensor") {
        put(
            "occupancy",
            "occupied",
            text(cs, "motionSensor", "motion").map(|s| Data::Bool(s == "active")),
        );
    }
    if has("presenceSensor") {
        put(
            "presence",
            "present",
            text(cs, "presenceSensor", "presence").map(|s| Data::Bool(s == "present")),
        );
    }
    if has("waterSensor") {
        put(
            "water_leak",
            "leak",
            text(cs, "waterSensor", "water").map(|s| Data::Bool(s == "wet")),
        );
    }
    if has("smokeDetector") {
        put(
            "smoke",
            "detected",
            text(cs, "smokeDetector", "smoke").map(|s| Data::Bool(s == "detected")),
        );
    }
    if has("carbonMonoxideDetector") {
        put(
            "carbon_monoxide",
            "detected",
            text(cs, "carbonMonoxideDetector", "carbonMonoxide").map(|s| Data::Bool(s == "detected")),
        );
    }
    if has("battery") {
        put(
            "battery",
            "level",
            num(cs, "battery", "battery").map(|b| Data::Number(b.clamp(0.0, 100.0))),
        );
    }
    if has("lock") {
        put(
            "lock",
            "state",
            text(cs, "lock", "lock").and_then(|s| match s {
                "locked" => Some(Data::Text("locked".into())),
                "unlocked" | "unlocked with timeout" => Some(Data::Text("unlocked".into())),
                _ => None,
            }),
        );
    }
    if has("powerMeter") {
        put(
            "power_measurement",
            "power",
            num(cs, "powerMeter", "power").map(Data::Number),
        );
        if has("voltageMeasurement") {
            put(
                "power_measurement",
                "voltage",
                num(cs, "voltageMeasurement", "voltage").map(Data::Number),
            );
        }
    }
    if has("energyMeter") {
        put(
            "energy_meter",
            "imported",
            num(cs, "energyMeter", "energy").map(|e| match unit(cs, "energyMeter", "energy") {
                Some("Wh") => Data::Number(e.round()),
                _ => Data::Number((e * 1000.0).round()),
            }),
        );
    } else if has("powerConsumptionReport") {
        put(
            "energy_meter",
            "imported",
            attr(cs, "powerConsumptionReport", "powerConsumption")
                .and_then(|a| a.value.get("energy"))
                .and_then(Json::as_f64)
                .map(|e| Data::Number(e.round())),
        );
    }
    if has("windowShade") {
        let shade = text(cs, "windowShade", "windowShade");
        let level = num(cs, "windowShadeLevel", "shadeLevel").or_else(|| num(cs, "switchLevel", "level"));
        let pos = level.or(match shade {
            Some("open") => Some(100.0),
            Some("closed") => Some(0.0),
            _ => None,
        });
        put(
            "window_covering",
            "position",
            pos.map(|p| Data::Number(p.clamp(0.0, 100.0))),
        );
        put(
            "window_covering",
            "moving",
            shade.map(|s| {
                Data::Text(
                    match s {
                        "opening" => "opening",
                        "closing" => "closing",
                        _ => "stopped",
                    }
                    .into(),
                )
            }),
        );
    } else if let Some(cap) = ["doorControl", "garageDoorControl"].into_iter().find(|c| has(c)) {
        let door = text(cs, cap, "door");
        put(
            "window_covering",
            "position",
            door.and_then(|d| match d {
                "open" => Some(Data::Number(100.0)),
                "closed" => Some(Data::Number(0.0)),
                _ => None,
            }),
        );
        put(
            "window_covering",
            "moving",
            door.map(|d| {
                Data::Text(
                    match d {
                        "opening" => "opening",
                        "closing" => "closing",
                        _ => "stopped",
                    }
                    .into(),
                )
            }),
        );
    }
    if let Some(t) = thermostat(c, cs) {
        put("thermostat", "setpoint", t.setpoint.map(Data::Number));
        put("thermostat", "mode", t.mode.map(|m| Data::Text(m.into())));
        put("thermostat", "action", t.action.map(|a| Data::Text(a.into())));
    }
    if has("fanSpeed") || has("fanSpeedPercent") || has("airConditionerFanMode") {
        put("fan", "speed", fan_speed(cs).map(Data::Number));
        if has("airConditionerFanMode") {
            put(
                "fan",
                "mode",
                text(cs, "airConditionerFanMode", "fanMode").map(|m| Data::Text(m.into())),
            );
        }
    }
    if has("mediaPlayback") {
        put(
            "media_playback",
            "state",
            text(cs, "mediaPlayback", "playbackStatus").map(|s| {
                Data::Text(
                    match s {
                        "playing" | "fast forwarding" | "rewinding" | "buffering" => "playing",
                        "paused" => "paused",
                        _ => "stopped",
                    }
                    .into(),
                )
            }),
        );
        if let Some(t) = attr(cs, "audioTrackData", "audioTrackData").map(|a| &a.value) {
            for (k, v) in [("title", "title"), ("artist", "artist"), ("album", "album")] {
                put(
                    "media_playback",
                    v,
                    t.get(k)
                        .and_then(Json::as_str)
                        .filter(|s| !s.is_empty())
                        .map(|s| Data::Text(s.chars().take(255).collect())),
                );
            }
        }
    }
    if has("audioVolume") {
        put(
            "volume",
            "volume",
            num(cs, "audioVolume", "volume").map(|v| Data::Number(v.clamp(0.0, 100.0))),
        );
        if has("audioMute") {
            put(
                "volume",
                "muted",
                text(cs, "audioMute", "mute").map(|m| Data::Bool(m == "muted")),
            );
        }
    }
    if let Some((cap, job)) = operating(c) {
        put(
            "operational_state",
            "state",
            op_state(cs, cap, job).map(|s| Data::Text(s.into())),
        );
        let st = op_state(cs, cap, job);
        let busy = matches!(st, Some("running" | "paused" | "delayed"));
        put(
            "operational_state",
            "phase",
            Some(
                text(cs, cap, job)
                    .filter(|_| busy)
                    .and_then(phase)
                    .map(Data::Text)
                    .unwrap_or(Data::Null),
            ),
        );
        put(
            "operational_state",
            "ends_at",
            Some(
                text(cs, cap, "completionTime")
                    .filter(|_| busy)
                    .and_then(homesm_base::time::parse_rfc3339)
                    .map(|t| Data::Text(homesm_base::time::format_rfc3339(t)))
                    .unwrap_or(Data::Null),
            ),
        );
        if has_progress(cap) {
            put(
                "operational_state",
                "progress",
                num(cs, cap, "progress").map(|p| Data::Number(p.clamp(0.0, 100.0))),
            );
        }
        if has("remoteControlStatus") {
            put(
                "operational_state",
                "remote_start",
                attr(cs, "remoteControlStatus", "remoteControlEnabled").map(|a| {
                    Data::Bool(
                        a.value
                            .as_bool()
                            .unwrap_or_else(|| a.value.as_str() == Some("true")),
                    )
                }),
            );
        }
    }
    if has("robotCleanerMovement") {
        put(
            "vacuum",
            "state",
            text(cs, "robotCleanerMovement", "robotCleanerMovement")
                .and_then(vacuum_state)
                .map(|s| Data::Text(s.into())),
        );
        if has("robotCleanerTurboMode") {
            put(
                "vacuum",
                "fan_speed",
                text(cs, "robotCleanerTurboMode", "robotCleanerTurboMode")
                    .filter(|m| TURBO.contains(m))
                    .map(|m| Data::Text(m.into())),
            );
        }
    }
    if has("valve") {
        put(
            "valve",
            "state",
            text(cs, "valve", "valve")
                .map(|v| Data::Text(if v == "open" { "open" } else { "closed" }.into())),
        );
    }
    if has("alarm") {
        put(
            "siren",
            "active",
            text(cs, "alarm", "alarm").map(|a| Data::Bool(a != "off")),
        );
    }
    if has("airQualitySensor") {
        put(
            "air_quality",
            "level",
            num(cs, "airQualitySensor", "airQuality").map(|v| Data::Text(caqi(v).into())),
        );
    }
    if has("dustSensor") || has("fineDustSensor") {
        put(
            "pm25_measurement",
            "pm25",
            num(cs, "dustSensor", "fineDustLevel")
                .or_else(|| num(cs, "fineDustSensor", "fineDustLevel"))
                .map(Data::Number),
        );
    }
    if has("dustSensor") {
        put(
            "pm10_measurement",
            "pm10",
            num(cs, "dustSensor", "dustLevel").map(Data::Number),
        );
    }
    if has("carbonDioxideMeasurement") {
        put(
            "co2_measurement",
            "co2",
            num(cs, "carbonDioxideMeasurement", "carbonDioxide").map(Data::Number),
        );
    }
    if has("tvocMeasurement") {
        put(
            "tvoc_measurement",
            "tvoc",
            num(cs, "tvocMeasurement", "tvocLevel").map(|v| match unit(cs, "tvocMeasurement", "tvocLevel") {
                Some("ppb") => Data::Number(v / 1000.0),
                _ => Data::Number(v),
            }),
        );
    }
    if has("atmosphericPressureMeasurement") {
        put(
            "pressure_measurement",
            "pressure",
            num(cs, "atmosphericPressureMeasurement", "atmosphericPressure").map(|v| {
                match unit(cs, "atmosphericPressureMeasurement", "atmosphericPressure") {
                    Some("hPa") | Some("mbar") => Data::Number(round1(v)),
                    _ => Data::Number(round1(v * 10.0)),
                }
            }),
        );
    }
    out
}

fn has_progress(cap: &str) -> bool {
    matches!(cap, "dishwasherOperatingState" | "ovenOperatingState")
}

struct Thermo {
    setpoint: Option<f64>,
    mode: Option<&'static str>,
    action: Option<&'static str>,
    /// The setpoint's attribute: heatingSetpoint or coolingSetpoint.
    setpoint_cap: &'static str,
    ac: bool,
}

/// A thermostat or an air conditioner: its setpoint by the mode it is in.
fn thermostat(c: &Component, cs: &Caps) -> Option<Thermo> {
    let has = |cap: &str| c.capabilities.iter().any(|x| x == cap);
    let heat = has("thermostatHeatingSetpoint");
    let cool = has("thermostatCoolingSetpoint");
    let ac = has("airConditionerMode");
    if !(heat || cool) || !(ac || has("thermostatMode")) {
        return None;
    }
    let mode = if ac {
        if text(cs, "switch", "switch") == Some("off") {
            Some("off")
        } else {
            text(cs, "airConditionerMode", "airConditionerMode").and_then(thermostat_mode)
        }
    } else {
        text(cs, "thermostatMode", "thermostatMode").and_then(thermostat_mode)
    };
    let setpoint_cap = if cool && (mode == Some("cool") || !heat || ac) {
        "thermostatCoolingSetpoint"
    } else {
        "thermostatHeatingSetpoint"
    };
    let a = if setpoint_cap == "thermostatCoolingSetpoint" {
        "coolingSetpoint"
    } else {
        "heatingSetpoint"
    };
    let setpoint = num(cs, setpoint_cap, a).map(|v| celsius(v, unit(cs, setpoint_cap, a)));
    let action = text(cs, "thermostatOperatingState", "thermostatOperatingState").map(|s| match s {
        "heating" | "pending heat" | "heat" => "heating",
        "cooling" | "pending cool" | "cool" => "cooling",
        "fan only" | "vent economizer" => "fan",
        _ => "idle",
    });
    Some(Thermo {
        setpoint,
        mode,
        action,
        setpoint_cap,
        ac,
    })
}

/// The values of a device by part: (part, capability, value, data).
pub fn readings(k: &Known, st: &Status) -> Vec<(String, &'static str, &'static str, Data)> {
    let empty = Caps::new();
    let mut out = Vec::new();
    for c in &k.components {
        let cs = st.get(&c.id).unwrap_or(&empty);
        let part = part_id(&c.id);
        for (cap, v, d) in component_values(c, cs) {
            out.push((part.clone(), cap, v, d));
        }
    }
    out
}

/// The parts of a device, and its kind; `None` when this module can show
/// nothing of it.
pub fn plan(k: &Known, st: &Status) -> Option<(Option<&'static str>, Vec<Part>)> {
    let empty = Caps::new();
    let mut parts = Vec::new();
    for c in &k.components {
        let cs = st.get(&c.id).unwrap_or(&empty);
        let caps = part_capabilities(c, cs);
        if caps.is_empty() {
            continue;
        }
        let id = part_id(&c.id);
        let label = if c.id == "main" { None } else { c.label.clone() };
        parts.push(Part::new(id, caps).label(label));
    }
    if parts.is_empty() {
        return None;
    }
    let category = k
        .components
        .iter()
        .find(|c| c.id == "main")
        .and_then(|c| c.category.as_deref());
    Some((category.and_then(kind), parts))
}

fn part_capabilities(c: &Component, cs: &Caps) -> Vec<PartCapability> {
    let has = |cap: &str| c.capabilities.iter().any(|x| x == cap);
    let values = component_values(c, cs);
    let present = |cap: &str| values.iter().any(|(x, _, _)| *x == cap);
    let optional = |cap: &str, opt: &[&'static str]| -> Vec<&'static str> {
        opt.iter()
            .copied()
            .filter(|v| values.iter().any(|(x, y, _)| *x == cap && y == v))
            .collect()
    };
    let mut out = Vec::new();
    let simple = [
        ("switch", "onoff"),
        ("colorTemperature", "color_temperature"),
        ("colorControl", "color"),
        ("temperatureMeasurement", "temperature_measurement"),
        ("relativeHumidityMeasurement", "humidity_measurement"),
        ("illuminanceMeasurement", "illuminance_measurement"),
        ("contactSensor", "contact"),
        ("motionSensor", "occupancy"),
        ("presenceSensor", "presence"),
        ("waterSensor", "water_leak"),
        ("smokeDetector", "smoke"),
        ("carbonMonoxideDetector", "carbon_monoxide"),
        ("battery", "battery"),
        ("lock", "lock"),
        ("valve", "valve"),
        ("alarm", "siren"),
        ("airQualitySensor", "air_quality"),
        ("carbonDioxideMeasurement", "co2_measurement"),
        ("tvocMeasurement", "tvoc_measurement"),
        ("atmosphericPressureMeasurement", "pressure_measurement"),
    ];
    for (st, cap) in simple {
        if has(st) {
            out.push(PartCapability::new(cap));
        }
    }
    if has("switchLevel") && !has("windowShade") {
        out.push(PartCapability::new("level"));
    }
    if has("powerMeter") {
        out.push(
            PartCapability::new("power_measurement")
                .with_values(&optional("power_measurement", &["voltage"])),
        );
    }
    if has("energyMeter") || (has("powerConsumptionReport") && present("energy_meter")) {
        out.push(PartCapability::new("energy_meter"));
    }
    if has("windowShade") {
        let mut pc = PartCapability::new("window_covering").with_values(&["moving"]);
        if has("windowShadeLevel") || has("switchLevel") {
            pc = pc.with_features(&["position"]);
        }
        out.push(pc);
    } else if has("doorControl") || has("garageDoorControl") {
        out.push(PartCapability::new("window_covering").with_values(&["moving"]));
    }
    if let Some(t) = thermostat(c, cs) {
        let options = if t.ac {
            modes(&list(cs, "airConditionerMode", "supportedAcModes"), has("switch"))
        } else {
            modes(&list(cs, "thermostatMode", "supportedThermostatModes"), false)
        };
        let mut pc = PartCapability::new("thermostat");
        if has("thermostatOperatingState") {
            pc = pc.with_values(&["action"]);
        }
        if !options.is_empty() {
            pc = pc.with_limit("mode", Limits::new().options(options));
        }
        out.push(pc);
    }
    if has("fanSpeed") || has("fanSpeedPercent") || has("airConditionerFanMode") {
        let mut pc = PartCapability::new("fan");
        if has("airConditionerFanMode") {
            pc = pc.with_values(&["mode"]);
            let options = list(cs, "airConditionerFanMode", "supportedAcFanModes");
            if !options.is_empty() {
                pc = pc.with_limit("mode", Limits::new().options(options));
            }
        }
        out.push(pc);
    }
    if has("mediaPlayback") {
        out.push(
            PartCapability::new("media_playback")
                .with_values(&optional("media_playback", &["title", "artist", "album"])),
        );
    }
    if has("audioVolume") {
        out.push(PartCapability::new("volume").with_values(&optional("volume", &["muted"])));
    }
    if let Some((cap, _)) = operating(c) {
        let mut v = vec!["phase", "ends_at"];
        if has_progress(cap) {
            v.push("progress");
        }
        if has("remoteControlStatus") {
            v.push("remote_start");
        }
        let features: &[&str] = if cap == "ovenOperatingState" {
            &["remote_start", "stop"]
        } else {
            &["remote_start", "pause", "stop"]
        };
        out.push(
            PartCapability::new("operational_state")
                .with_values(&v)
                .with_features(features),
        );
    }
    if has("robotCleanerMovement") {
        let mut pc = PartCapability::new("vacuum");
        if has("robotCleanerTurboMode") {
            pc = pc
                .with_values(&["fan_speed"])
                .with_features(&["fan_speed"])
                .with_limit(
                    "fan_speed",
                    Limits::new().options(TURBO.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()),
                );
        }
        out.push(pc);
    }
    if has("dustSensor") || has("fineDustSensor") {
        out.push(PartCapability::new("pm25_measurement"));
    }
    if has("dustSensor") {
        out.push(PartCapability::new("pm10_measurement"));
    }
    if has("button") {
        let supported = list(cs, "button", "supportedButtonValues");
        let mut f = Vec::new();
        if supported
            .iter()
            .any(|v| v.starts_with("double") || v.starts_with("pushed_"))
        {
            f.push("multi_press");
        }
        if supported.iter().any(|v| v == "held" || v.contains("hold")) {
            f.push("long_press");
        }
        out.push(PartCapability::new("button").with_features(&f));
    }
    out
}

/// A button's press, from a device event of capability `button`.
pub fn button_event(value: &str) -> Option<(&'static str, Option<u32>)> {
    Some(match value {
        "pushed" | "down" | "up" => ("pressed", None),
        "held" | "down_hold" | "up_hold" => ("long_pressed", None),
        "double" => ("multi_pressed", Some(2)),
        v => {
            let n = v
                .strip_prefix("pushed_")
                .or_else(|| v.strip_prefix("down_"))
                .or_else(|| v.strip_prefix("up_"))?
                .strip_suffix('x')?
                .parse::<u32>()
                .ok()?;
            if n < 2 {
                ("pressed", None)
            } else {
                ("multi_pressed", Some(n.min(10)))
            }
        }
    })
}

// ------------------------------------------------------------ commands

/// A command for SmartThings, and what confirms it.
#[derive(Debug, Clone, PartialEq)]
pub struct Cmd {
    /// `{"component", "capability", "command", "arguments"}` each.
    pub commands: Vec<Json>,
    /// (component, capability, attribute, value) that the device must
    /// report; none for a command without a state (next track).
    pub expect: Vec<Expect>,
    /// Refused before it is sent: the appliance's own reason.
    pub refused: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expect {
    pub component: String,
    pub capability: String,
    pub attribute: String,
    pub value: Json,
    /// How far a number may be from it.
    pub within: f64,
}

/// Whether the status holds every value expected.
pub fn holds(st: &Status, e: &[Expect]) -> bool {
    e.iter().all(|x| {
        st.get(&x.component)
            .and_then(|c| c.get(&x.capability))
            .and_then(|c| c.get(&x.attribute))
            .is_some_and(|a| match (a.value.as_f64(), x.value.as_f64()) {
                (Some(g), Some(w)) => (g - w).abs() <= x.within + 1e-9,
                _ => a.value == x.value,
            })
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

struct B {
    component: String,
    commands: Vec<Json>,
    expect: Vec<Expect>,
}

impl B {
    fn send(&mut self, cap: &str, cmd: &str, args: Option<Vec<Json>>) {
        let mut c = json!({"component": self.component, "capability": cap, "command": cmd});
        if let Some(a) = args {
            c["arguments"] = Json::Array(a);
        }
        self.commands.push(c);
    }
    fn expect(&mut self, cap: &str, attr: &str, value: Json, within: f64) {
        self.expect.push(Expect {
            component: self.component.clone(),
            capability: cap.into(),
            attribute: attr.into(),
            value,
            within,
        });
    }
}

/// Translates one of the catalogue's commands for a part of the device.
pub fn command(
    k: &Known,
    st: &Status,
    part: &str,
    cap: &str,
    cmd: &str,
    args: &BTreeMap<String, Data>,
) -> Result<Cmd, RpcError> {
    let c = k
        .components
        .iter()
        .find(|c| part_id(&c.id) == part)
        .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("the device has no part {part}")))?;
    let empty = Caps::new();
    let cs = st.get(&c.id).unwrap_or(&empty);
    if !part_capabilities(c, cs).iter().any(|p| p.capability == cap) {
        return Err(unsupported(cap, cmd));
    }
    let has = |x: &str| c.capabilities.iter().any(|y| y == x);
    let mut b = B {
        component: c.id.clone(),
        commands: Vec::new(),
        expect: Vec::new(),
    };
    let mut refused = None;
    match (cap, cmd) {
        ("onoff", "turn_on" | "turn_off" | "toggle") => {
            only(args, &[])?;
            let on = match cmd {
                "turn_on" => true,
                "turn_off" => false,
                _ => text(cs, "switch", "switch") != Some("on"),
            };
            let s = if on { "on" } else { "off" };
            b.send("switch", s, None);
            b.expect("switch", "switch", json!(s), 0.0);
        }
        ("level", "set_level") => {
            only(args, &["level", "transition"])?;
            let l = arg_num(args, "level", 0.0, 100.0)?.round();
            b.send("switchLevel", "setLevel", Some(vec![json!(l as i64)]));
            b.expect("switchLevel", "level", json!(l), 1.0);
        }
        ("color_temperature", "set_color_temperature") => {
            only(args, &["kelvin", "transition"])?;
            let kv = arg_num(args, "kelvin", 1000.0, 10000.0)?.round();
            b.send(
                "colorTemperature",
                "setColorTemperature",
                Some(vec![json!(kv as i64)]),
            );
            b.expect("colorTemperature", "colorTemperature", json!(kv), 100.0);
        }
        ("color", "set_color") => {
            only(args, &["color", "transition"])?;
            let (h, s) = match args.get("color") {
                Some(Data::Color(col)) => col.to_hs().ok_or_else(|| bad("the colour cannot be read"))?,
                _ => return Err(bad("color is needed, as a colour")),
            };
            let hue = round1(h / 3.6);
            let sat = round1(s);
            b.send(
                "colorControl",
                "setColor",
                Some(vec![json!({"hue": hue, "saturation": sat})]),
            );
            b.expect("colorControl", "hue", json!(hue), 2.0);
            b.expect("colorControl", "saturation", json!(sat), 2.0);
        }
        ("lock", "lock" | "unlock") => {
            only(args, &[])?;
            b.send("lock", cmd, None);
            b.expect(
                "lock",
                "lock",
                json!(if cmd == "lock" { "locked" } else { "unlocked" }),
                0.0,
            );
        }
        ("window_covering", _) if has("windowShade") => match cmd {
            "open" | "close" => {
                only(args, &[])?;
                b.send("windowShade", cmd, None);
                b.expect(
                    "windowShade",
                    "windowShade",
                    json!(if cmd == "open" { "open" } else { "closed" }),
                    0.0,
                );
            }
            "stop" => {
                only(args, &[])?;
                b.send("windowShade", "pause", None);
            }
            "set_position" => {
                only(args, &["position"])?;
                let p = arg_num(args, "position", 0.0, 100.0)?.round();
                if has("windowShadeLevel") {
                    b.send("windowShadeLevel", "setShadeLevel", Some(vec![json!(p as i64)]));
                    b.expect("windowShadeLevel", "shadeLevel", json!(p), 1.0);
                } else if has("switchLevel") {
                    b.send("switchLevel", "setLevel", Some(vec![json!(p as i64)]));
                    b.expect("switchLevel", "level", json!(p), 1.0);
                } else {
                    return Err(unsupported(cap, cmd));
                }
            }
            _ => return Err(unsupported(cap, cmd)),
        },
        ("window_covering", "open" | "close") => {
            only(args, &[])?;
            let dc = if has("garageDoorControl") {
                "garageDoorControl"
            } else {
                "doorControl"
            };
            b.send(dc, cmd, None);
            b.expect(
                dc,
                "door",
                json!(if cmd == "open" { "open" } else { "closed" }),
                0.0,
            );
        }
        ("thermostat", "set_setpoint") => {
            only(args, &["setpoint"])?;
            let t = thermostat(c, cs).ok_or_else(|| unsupported(cap, cmd))?;
            let v = arg_num(args, "setpoint", 4.0, 35.0)?;
            let a = if t.setpoint_cap == "thermostatCoolingSetpoint" {
                "coolingSetpoint"
            } else {
                "heatingSetpoint"
            };
            let f = unit(cs, t.setpoint_cap, a) == Some("F")
                || (unit(cs, t.setpoint_cap, a).is_none()
                    && unit(cs, "temperatureMeasurement", "temperature") == Some("F"));
            let (sent, within) = if f {
                ((v * 9.0 / 5.0 + 32.0).round(), 1.0)
            } else {
                ((v * 2.0).round() / 2.0, 0.3)
            };
            let name = if a == "coolingSetpoint" {
                "setCoolingSetpoint"
            } else {
                "setHeatingSetpoint"
            };
            b.send(t.setpoint_cap, name, Some(vec![json!(sent)]));
            b.expect(t.setpoint_cap, a, json!(sent), within);
        }
        ("thermostat", "set_mode") => {
            only(args, &["mode"])?;
            let t = thermostat(c, cs).ok_or_else(|| unsupported(cap, cmd))?;
            let want = arg_text(args, "mode")?;
            if t.ac {
                if want == "off" {
                    if !has("switch") {
                        return Err(bad("this air conditioner cannot be turned off here"));
                    }
                    b.send("switch", "off", None);
                    b.expect("switch", "switch", json!("off"), 0.0);
                } else {
                    let m = list(cs, "airConditionerMode", "supportedAcModes")
                        .into_iter()
                        .find(|m| thermostat_mode(m) == Some(want))
                        .ok_or_else(|| bad(format!("the air conditioner has no mode {want}")))?;
                    if has("switch") && text(cs, "switch", "switch") != Some("on") {
                        b.send("switch", "on", None);
                        b.expect("switch", "switch", json!("on"), 0.0);
                    }
                    b.send(
                        "airConditionerMode",
                        "setAirConditionerMode",
                        Some(vec![json!(m)]),
                    );
                    b.expect("airConditionerMode", "airConditionerMode", json!(m), 0.0);
                }
            } else {
                let m = list(cs, "thermostatMode", "supportedThermostatModes")
                    .into_iter()
                    .find(|m| thermostat_mode(m) == Some(want))
                    .ok_or_else(|| bad(format!("the thermostat has no mode {want}")))?;
                b.send("thermostatMode", "setThermostatMode", Some(vec![json!(m)]));
                b.expect("thermostatMode", "thermostatMode", json!(m), 0.0);
            }
        }
        ("fan", "set_speed") => {
            only(args, &["speed"])?;
            let s = arg_num(args, "speed", 0.0, 100.0)?;
            if has("fanSpeedPercent") {
                let p = s.round();
                b.send("fanSpeedPercent", "setPercent", Some(vec![json!(p as i64)]));
                b.expect("fanSpeedPercent", "percent", json!(p), 1.0);
            } else if has("fanSpeed") {
                let l = (s / 25.0).round();
                b.send("fanSpeed", "setFanSpeed", Some(vec![json!(l as i64)]));
                b.expect("fanSpeed", "fanSpeed", json!(l), 0.0);
            } else {
                let steps: Vec<String> = list(cs, "airConditionerFanMode", "supportedAcFanModes")
                    .into_iter()
                    .filter(|m| m != "auto")
                    .collect();
                if steps.is_empty() {
                    return Err(unsupported(cap, cmd));
                }
                let i = ((s / 100.0 * steps.len() as f64).ceil() as usize).clamp(1, steps.len()) - 1;
                let m = steps[i].clone();
                b.send("airConditionerFanMode", "setFanMode", Some(vec![json!(m)]));
                b.expect("airConditionerFanMode", "fanMode", json!(m), 0.0);
            }
        }
        ("fan", "set_mode") => {
            only(args, &["mode"])?;
            let m = arg_text(args, "mode")?;
            if !has("airConditionerFanMode") {
                return Err(unsupported(cap, cmd));
            }
            let supported = list(cs, "airConditionerFanMode", "supportedAcFanModes");
            if !supported.is_empty() && !supported.iter().any(|x| x == m) {
                return Err(bad(format!("the fan has no mode {m}")));
            }
            b.send("airConditionerFanMode", "setFanMode", Some(vec![json!(m)]));
            b.expect("airConditionerFanMode", "fanMode", json!(m), 0.0);
        }
        ("media_playback", "play" | "pause" | "stop") => {
            only(args, &[])?;
            b.send("mediaPlayback", cmd, None);
            let want = match cmd {
                "play" => "playing",
                "pause" => "paused",
                _ => "stopped",
            };
            b.expect("mediaPlayback", "playbackStatus", json!(want), 0.0);
        }
        ("media_playback", "next" | "previous") => {
            only(args, &[])?;
            if !has("mediaTrackControl") {
                return Err(unsupported(cap, cmd));
            }
            b.send(
                "mediaTrackControl",
                if cmd == "next" {
                    "nextTrack"
                } else {
                    "previousTrack"
                },
                None,
            );
        }
        ("volume", "set_volume") => {
            only(args, &["volume"])?;
            let v = arg_num(args, "volume", 0.0, 100.0)?.round();
            b.send("audioVolume", "setVolume", Some(vec![json!(v as i64)]));
            b.expect("audioVolume", "volume", json!(v), 1.0);
        }
        ("volume", "mute") => {
            only(args, &["muted"])?;
            if !has("audioMute") {
                return Err(unsupported(cap, cmd));
            }
            let m = args
                .get("muted")
                .and_then(Data::as_bool)
                .ok_or_else(|| bad("muted is needed, as true or false"))?;
            b.send("audioMute", if m { "mute" } else { "unmute" }, None);
            b.expect(
                "audioMute",
                "mute",
                json!(if m { "muted" } else { "unmuted" }),
                0.0,
            );
        }
        ("operational_state", "start" | "pause" | "resume" | "stop") => {
            let (oc, _) = operating(c).ok_or_else(|| unsupported(cap, cmd))?;
            if cmd == "start" {
                only(args, &["program"])?;
                if args.contains_key("program") {
                    return Err(bad("this appliance's programs are chosen on the appliance"));
                }
            } else {
                only(args, &[])?;
            }
            if oc == "ovenOperatingState" && matches!(cmd, "pause" | "resume") {
                return Err(unsupported(cap, cmd));
            }
            let allowed = attr(cs, "remoteControlStatus", "remoteControlEnabled").map(|a| {
                a.value
                    .as_bool()
                    .unwrap_or_else(|| a.value.as_str() == Some("true"))
            });
            if matches!(cmd, "start" | "resume") && allowed == Some(false) {
                refused = Some(
                    "The appliance does not allow a start from afar now: turn on its remote start on the appliance first."
                        .to_owned(),
                );
            }
            let (state, want) = match cmd {
                "start" | "resume" => ("run", "run"),
                "pause" => ("pause", "pause"),
                _ => ("stop", "stop"),
            };
            b.send(oc, "setMachineState", Some(vec![json!(state)]));
            b.expect(oc, "machineState", json!(want), 0.0);
        }
        ("vacuum", "start" | "pause" | "return_to_dock") => {
            only(args, &[])?;
            let m = match cmd {
                "start" => "cleaning",
                "pause" => "pause",
                _ => "homing",
            };
            b.send(
                "robotCleanerMovement",
                "setRobotCleanerMovement",
                Some(vec![json!(m)]),
            );
            b.expect("robotCleanerMovement", "robotCleanerMovement", json!(m), 0.0);
        }
        ("vacuum", "set_fan_speed") => {
            only(args, &["fan_speed"])?;
            if !has("robotCleanerTurboMode") {
                return Err(unsupported(cap, cmd));
            }
            let m = arg_text(args, "fan_speed")?;
            if !TURBO.contains(&m) {
                return Err(bad(format!("the robot has no suction {m}")));
            }
            b.send(
                "robotCleanerTurboMode",
                "setRobotCleanerTurboMode",
                Some(vec![json!(m)]),
            );
            b.expect("robotCleanerTurboMode", "robotCleanerTurboMode", json!(m), 0.0);
        }
        ("valve", "open" | "close") => {
            only(args, &[])?;
            b.send("valve", cmd, None);
            b.expect(
                "valve",
                "valve",
                json!(if cmd == "open" { "open" } else { "closed" }),
                0.0,
            );
        }
        ("siren", "start" | "stop") => {
            only(args, &["duration", "tone"])?;
            let m = if cmd == "start" { "both" } else { "off" };
            b.send("alarm", m, None);
            b.expect("alarm", "alarm", json!(m), 0.0);
        }
        _ => return Err(unsupported(cap, cmd)),
    }
    Ok(Cmd {
        commands: b.commands,
        expect: b.expect,
        refused,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    fn comp(id: &str, caps: &[&str], cat: Option<&str>) -> Component {
        Component {
            id: id.into(),
            label: None,
            capabilities: caps.iter().map(|s| (*s).to_owned()).collect(),
            category: cat.map(str::to_owned),
        }
    }
    fn dev(components: Vec<Component>) -> Known {
        Known {
            id: "d".into(),
            maker: None,
            model: None,
            model_id: None,
            integration: None,
            components,
        }
    }
    fn status(v: Json) -> Status {
        parse_status(&json!({ "components": v }))
    }
    fn find<'a>(
        r: &'a [(String, &'static str, &'static str, Data)],
        part: &str,
        cap: &str,
        v: &str,
    ) -> &'a Data {
        &r.iter()
            .find(|x| x.0 == part && x.1 == cap && x.2 == v)
            .unwrap_or_else(|| panic!("no {part}.{cap}.{v} in {r:?}"))
            .3
    }
    fn args(v: Json) -> BTreeMap<String, Data> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn part_ids_from_components() {
        assert_eq!(part_id("main"), "main");
        assert_eq!(part_id("switch1"), "switch1");
        assert_eq!(part_id("onedoorFreezer"), "onedoor_freezer");
        assert_eq!(part_id("2nd"), "c_2nd");
        assert_eq!(part_id("--"), "component");
    }

    #[test]
    fn a_colour_light() {
        let k = dev(vec![comp(
            "main",
            &[
                "switch",
                "switchLevel",
                "colorTemperature",
                "colorControl",
                "healthCheck",
            ],
            Some("Light"),
        )]);
        let st = status(json!({"main": {
            "switch": {"switch": {"value": "on"}},
            "switchLevel": {"level": {"value": 40, "unit": "%"}},
            "colorTemperature": {"colorTemperature": {"value": 2700, "unit": "K"}},
            "colorControl": {"hue": {"value": 50}, "saturation": {"value": 80}}
        }}));
        let (kind, parts) = plan(&k, &st).unwrap();
        assert_eq!(kind, Some("light"));
        let caps: Vec<&str> = parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, ["onoff", "color_temperature", "color", "level"]);
        let r = readings(&k, &st);
        assert_eq!(find(&r, "main", "onoff", "on"), &Data::Bool(true));
        assert_eq!(find(&r, "main", "level", "level"), &Data::Number(40.0));
        let Data::Color(c) = find(&r, "main", "color", "color") else {
            panic!()
        };
        assert_eq!(c.hs, Some([180.0, 80.0]));
        let c = command(
            &k,
            &st,
            "main",
            "level",
            "set_level",
            &args(json!({"level": 55.4})),
        )
        .unwrap();
        assert_eq!(
            c.commands,
            vec![
                json!({"component": "main", "capability": "switchLevel", "command": "setLevel", "arguments": [55]})
            ]
        );
        let c = command(&k, &st, "main", "onoff", "toggle", &BTreeMap::new()).unwrap();
        assert_eq!(c.commands[0]["command"], "off");
        let mut st2 = st.clone();
        apply(&mut st2, "main", "switch", "switch", &json!("off"), None);
        assert!(holds(&st2, &c.expect));
        assert!(!holds(&st, &c.expect));
        assert_eq!(
            command(
                &k,
                &st,
                "main",
                "level",
                "set_level",
                &args(json!({"level": 120}))
            )
            .unwrap_err()
            .code,
            code::INVALID_ARGUMENTS
        );
        assert_eq!(
            command(&k, &st, "main", "lock", "lock", &BTreeMap::new())
                .unwrap_err()
                .code,
            code::UNSUPPORTED_COMMAND
        );
        let c = command(
            &k,
            &st,
            "main",
            "color",
            "set_color",
            &args(json!({"color": {"hs": [90.0, 50.0]}})),
        )
        .unwrap();
        assert_eq!(
            c.commands[0]["arguments"][0],
            json!({"hue": 25.0, "saturation": 50.0})
        );
    }

    #[test]
    fn sensors_in_fahrenheit_and_kwh() {
        let k = dev(vec![comp(
            "main",
            &[
                "temperatureMeasurement",
                "relativeHumidityMeasurement",
                "contactSensor",
                "motionSensor",
                "waterSensor",
                "battery",
                "powerMeter",
                "energyMeter",
                "voltageMeasurement",
            ],
            Some("MultiFunctionalSensor"),
        )]);
        let st = status(json!({"main": {
            "temperatureMeasurement": {"temperature": {"value": 68, "unit": "F"}},
            "relativeHumidityMeasurement": {"humidity": {"value": 41}},
            "contactSensor": {"contact": {"value": "open"}},
            "motionSensor": {"motion": {"value": "inactive"}},
            "waterSensor": {"water": {"value": "wet"}},
            "battery": {"battery": {"value": 87}},
            "powerMeter": {"power": {"value": 12.5, "unit": "W"}},
            "energyMeter": {"energy": {"value": 1.234, "unit": "kWh"}},
            "voltageMeasurement": {"voltage": {"value": 230.1}}
        }}));
        let (kind, parts) = plan(&k, &st).unwrap();
        assert_eq!(kind, None, "no kind of its own: the core asks");
        assert!(
            parts[0]
                .capabilities
                .iter()
                .any(|c| c.capability == "power_measurement" && c.values == ["voltage"])
        );
        let r = readings(&k, &st);
        assert_eq!(
            find(&r, "main", "temperature_measurement", "temperature"),
            &Data::Number(20.0)
        );
        assert_eq!(find(&r, "main", "contact", "open"), &Data::Bool(true));
        assert_eq!(find(&r, "main", "occupancy", "occupied"), &Data::Bool(false));
        assert_eq!(find(&r, "main", "water_leak", "leak"), &Data::Bool(true));
        assert_eq!(
            find(&r, "main", "energy_meter", "imported"),
            &Data::Number(1234.0)
        );
        assert_eq!(
            find(&r, "main", "power_measurement", "voltage"),
            &Data::Number(230.1)
        );
    }

    #[test]
    fn a_washer_runs_its_program() {
        let k = dev(vec![comp(
            "main",
            &[
                "switch",
                "washerOperatingState",
                "remoteControlStatus",
                "powerConsumptionReport",
            ],
            Some("Washer"),
        )]);
        let mut st = status(json!({"main": {
            "switch": {"switch": {"value": "on"}},
            "washerOperatingState": {
                "machineState": {"value": "run"},
                "washerJobState": {"value": "rinse"},
                "completionTime": {"value": "2026-11-10T14:35:00Z"}
            },
            "remoteControlStatus": {"remoteControlEnabled": {"value": "true"}},
            "powerConsumptionReport": {"powerConsumption": {"value": {"energy": 51234, "power": 0}}}
        }}));
        let (kind, parts) = plan(&k, &st).unwrap();
        assert_eq!(kind, Some("washer"));
        let op = parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "operational_state")
            .unwrap();
        assert_eq!(op.features, ["remote_start", "pause", "stop"]);
        let r = readings(&k, &st);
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
            &Data::Text("2026-11-10T14:35:00.000Z".into())
        );
        assert_eq!(
            find(&r, "main", "operational_state", "remote_start"),
            &Data::Bool(true)
        );
        assert_eq!(
            find(&r, "main", "energy_meter", "imported"),
            &Data::Number(51234.0)
        );
        let c = command(&k, &st, "main", "operational_state", "pause", &BTreeMap::new()).unwrap();
        assert_eq!(c.commands[0]["arguments"], json!(["pause"]));
        apply(
            &mut st,
            "main",
            "washerOperatingState",
            "machineState",
            &json!("stop"),
            None,
        );
        apply(
            &mut st,
            "main",
            "washerOperatingState",
            "washerJobState",
            &json!("finish"),
            None,
        );
        let r = readings(&k, &st);
        assert_eq!(
            find(&r, "main", "operational_state", "state"),
            &Data::Text("finished".into())
        );
        assert_eq!(find(&r, "main", "operational_state", "ends_at"), &Data::Null);
        apply(
            &mut st,
            "main",
            "remoteControlStatus",
            "remoteControlEnabled",
            &json!("false"),
            None,
        );
        let c = command(&k, &st, "main", "operational_state", "start", &BTreeMap::new()).unwrap();
        assert!(c.refused.unwrap().contains("remote start"));
        assert_eq!(
            command(
                &k,
                &st,
                "main",
                "operational_state",
                "start",
                &args(json!({"program": "Cotton"}))
            )
            .unwrap_err()
            .code,
            code::INVALID_ARGUMENTS
        );
    }

    #[test]
    fn an_air_conditioner() {
        let k = dev(vec![comp(
            "main",
            &[
                "switch",
                "airConditionerMode",
                "airConditionerFanMode",
                "thermostatCoolingSetpoint",
                "temperatureMeasurement",
            ],
            Some("AirConditioner"),
        )]);
        let st = status(json!({"main": {
            "switch": {"switch": {"value": "off"}},
            "airConditionerMode": {"airConditionerMode": {"value": "cool"}, "supportedAcModes": {"value": ["cool", "dry", "wind", "auto", "heat"]}},
            "airConditionerFanMode": {"fanMode": {"value": "medium"}, "supportedAcFanModes": {"value": ["auto", "low", "medium", "high"]}},
            "thermostatCoolingSetpoint": {"coolingSetpoint": {"value": 24, "unit": "C"}},
            "temperatureMeasurement": {"temperature": {"value": 26, "unit": "C"}}
        }}));
        let (kind, parts) = plan(&k, &st).unwrap();
        assert_eq!(kind, Some("air_conditioner"));
        let th = parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "thermostat")
            .unwrap();
        assert_eq!(
            th.limits["mode"].options.clone().unwrap(),
            ["off", "cool", "dry", "fan_only", "auto", "heat"]
        );
        let r = readings(&k, &st);
        assert_eq!(find(&r, "main", "thermostat", "mode"), &Data::Text("off".into()));
        assert_eq!(find(&r, "main", "thermostat", "setpoint"), &Data::Number(24.0));
        assert_eq!(find(&r, "main", "fan", "speed"), &Data::Number(67.0));
        let c = command(
            &k,
            &st,
            "main",
            "thermostat",
            "set_mode",
            &args(json!({"mode": "fan_only"})),
        )
        .unwrap();
        assert_eq!(c.commands.len(), 2, "turned on first: {:?}", c.commands);
        assert_eq!(c.commands[1]["arguments"], json!(["wind"]));
        let c = command(&k, &st, "main", "fan", "set_speed", &args(json!({"speed": 100}))).unwrap();
        assert_eq!(c.commands[0]["arguments"], json!(["high"]));
        let c = command(
            &k,
            &st,
            "main",
            "thermostat",
            "set_setpoint",
            &args(json!({"setpoint": 21.3})),
        )
        .unwrap();
        assert_eq!(c.commands[0]["command"], "setCoolingSetpoint");
        assert_eq!(c.commands[0]["arguments"], json!([21.5]));
    }

    #[test]
    fn a_fridge_s_compartments_are_parts() {
        let mut freezer = comp("freezer", &["temperatureMeasurement", "contactSensor"], None);
        freezer.label = Some("Freezer".into());
        let k = dev(vec![
            comp("main", &["contactSensor"], Some("Refrigerator")),
            freezer,
        ]);
        let st = status(json!({
            "main": {"contactSensor": {"contact": {"value": "closed"}}},
            "freezer": {"temperatureMeasurement": {"temperature": {"value": -18, "unit": "C"}}, "contactSensor": {"contact": {"value": "closed"}}}
        }));
        let (kind, parts) = plan(&k, &st).unwrap();
        assert_eq!(kind, Some("fridge"));
        assert_eq!(parts[1].part, "freezer");
        assert_eq!(parts[1].label.as_deref(), Some("Freezer"));
        let r = readings(&k, &st);
        assert_eq!(
            find(&r, "freezer", "temperature_measurement", "temperature"),
            &Data::Number(-18.0)
        );
    }

    #[test]
    fn buttons_media_vacuums_and_nothing_to_show() {
        assert_eq!(button_event("pushed"), Some(("pressed", None)));
        assert_eq!(button_event("held"), Some(("long_pressed", None)));
        assert_eq!(button_event("double"), Some(("multi_pressed", Some(2))));
        assert_eq!(button_event("pushed_3x"), Some(("multi_pressed", Some(3))));
        assert_eq!(button_event("wiggled"), None);
        let k = dev(vec![comp(
            "main",
            &["mediaPlayback", "audioVolume", "audioMute", "audioTrackData"],
            Some("Speaker"),
        )]);
        let st = status(json!({"main": {
            "mediaPlayback": {"playbackStatus": {"value": "buffering"}},
            "audioVolume": {"volume": {"value": 30}},
            "audioMute": {"mute": {"value": "unmuted"}},
            "audioTrackData": {"audioTrackData": {"value": {"title": "Song", "artist": "Band", "album": ""}}}
        }}));
        let r = readings(&k, &st);
        assert_eq!(
            find(&r, "main", "media_playback", "state"),
            &Data::Text("playing".into())
        );
        assert_eq!(
            find(&r, "main", "media_playback", "title"),
            &Data::Text("Song".into())
        );
        let (_, parts) = plan(&k, &st).unwrap();
        assert_eq!(parts[0].capabilities[0].values, ["title", "artist"]);
        assert_eq!(
            command(&k, &st, "main", "media_playback", "next", &BTreeMap::new())
                .unwrap_err()
                .code,
            code::UNSUPPORTED_COMMAND
        );
        let k = dev(vec![comp(
            "main",
            &["robotCleanerMovement", "robotCleanerTurboMode", "battery"],
            Some("RobotCleaner"),
        )]);
        let st = status(
            json!({"main": {"robotCleanerMovement": {"robotCleanerMovement": {"value": "charging"}}}}),
        );
        let r = readings(&k, &st);
        assert_eq!(find(&r, "main", "vacuum", "state"), &Data::Text("docked".into()));
        let c = command(&k, &st, "main", "vacuum", "return_to_dock", &BTreeMap::new()).unwrap();
        assert_eq!(c.commands[0]["arguments"], json!(["homing"]));
        let k = dev(vec![comp("main", &["healthCheck", "refresh"], Some("Hub"))]);
        assert!(plan(&k, &Status::new()).is_none());
    }

    #[test]
    fn devices_from_the_list() {
        let v = json!({
            "deviceId": "6f3a", "name": "c2c-rgbw-color-bulb", "label": "Lamp in the hall",
            "manufacturerName": "SmartThingsCommunity", "presentationId": "ST_123",
            "deviceManufacturerCode": "Signify", "type": "VIPER",
            "viper": {"manufacturerName": "Signify Netherlands B.V.", "modelName": "LCA001"},
            "components": [
                {"id": "main", "label": "main",
                 "capabilities": [{"id": "switch", "version": 1}, {"id": "switchLevel", "version": 1}],
                 "categories": [{"name": "Light", "categoryType": "manufacturer"}]}
            ]
        });
        let k = known(&v).unwrap();
        assert_eq!(k.maker.as_deref(), Some("Signify Netherlands B.V."));
        assert_eq!(k.model.as_deref(), Some("LCA001"));
        assert_eq!(k.components[0].category.as_deref(), Some("Light"));
        assert_eq!(k.components[0].capabilities, ["switch", "switchLevel"]);
        let s = format!("{k:?}");
        assert!(!s.contains("hall"), "the person's name for it is not kept: {s}");
    }
}
