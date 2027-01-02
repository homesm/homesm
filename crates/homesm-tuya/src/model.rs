//! Tuya's devices as HomeSM sees them: a device's category and its data
//! points (Tuya's standard codes: `switch_1`, `bright_value_v2`,
//! `va_temperature`) become parts with capabilities from the catalogue
//! (`docs/modules/tuya.md`, "The devices"). A [`Plan`] is worked out from
//! what Tuya says about the device; it turns the device's values into
//! readings and the catalogue's commands into data point values.

use std::collections::BTreeMap;

use homesm_base::{Color, Data};
use homesm_protocol::{Device, Identifier, Limits, Part, PartCapability, RpcError, code};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What a data point holds, from Tuya's specification of the device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Kind {
    Bool,
    Int {
        min: f64,
        max: f64,
        /// The value is the number times ten to this.
        scale: u32,
        step: f64,
        unit: String,
    },
    Enum {
        range: Vec<String>,
    },
    /// Text holding JSON (a colour).
    Json {
        #[serde(default)]
        values: Value,
    },
    Other,
}

/// One data point: its code, what it holds, and whether it can be set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub kind: Kind,
    pub write: bool,
}

impl Spec {
    /// From Tuya's `type` and `values` (a JSON text).
    pub fn parse(ty: &str, values: &str, write: bool) -> Spec {
        let v: Value = serde_json::from_str(values).unwrap_or(Value::Null);
        let num = |k: &str, d: f64| {
            v[k].as_f64()
                .or_else(|| v[k].as_str().and_then(|s| s.parse().ok()))
                .unwrap_or(d)
        };
        let kind = match ty.to_ascii_lowercase().as_str() {
            "boolean" | "bool" => Kind::Bool,
            "integer" | "value" => Kind::Int {
                min: num("min", 0.0),
                max: num("max", 100.0),
                scale: num("scale", 0.0).clamp(0.0, 6.0) as u32,
                step: num("step", 1.0),
                unit: v["unit"].as_str().unwrap_or_default().to_owned(),
            },
            "enum" => Kind::Enum {
                range: v["range"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .take(64)
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "json" => Kind::Json { values: v },
            _ => Kind::Other,
        };
        Spec { kind, write }
    }
    fn int(&self) -> Option<(f64, f64, u32, f64, &str)> {
        match &self.kind {
            Kind::Int {
                min,
                max,
                scale,
                step,
                unit,
            } => Some((*min, *max, *scale, *step, unit.as_str())),
            _ => None,
        }
    }
    fn range(&self) -> &[String] {
        match &self.kind {
            Kind::Enum { range } => range,
            _ => &[],
        }
    }
}

/// The data points of a device, by code.
pub type Specs = BTreeMap<String, Spec>;

/// How a part's values come from the data points and its commands go to
/// them.
#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    OnOff {
        code: String,
    },
    Level {
        code: String,
        colour: Option<String>,
        mode: Option<String>,
    },
    ColourTemp {
        code: String,
        mode: Option<String>,
    },
    Colour {
        code: String,
        mode: Option<String>,
    },
    Power {
        code: String,
    },
    Voltage {
        code: String,
    },
    Current {
        code: String,
    },
    Energy {
        code: String,
        sum: bool,
    },
    Cover {
        control: Option<String>,
        set: Option<String>,
        state: Option<String>,
        work: Option<String>,
    },
    Thermostat {
        power: Option<String>,
        set: Option<String>,
        mode: Option<String>,
        work: Option<String>,
        air: bool,
    },
    Temperature {
        code: String,
    },
    Humidity {
        code: String,
    },
    Fan {
        speed: Option<String>,
        mode: Option<String>,
    },
    Contact {
        code: String,
    },
    Motion {
        code: String,
    },
    Smoke {
        code: String,
    },
    Leak {
        code: String,
    },
    BatteryLevel {
        code: String,
    },
    BatteryState {
        code: String,
    },
}

/// What a device is in HomeSM: its parts, and how each part's capabilities
/// are bound to data points.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub kind: Option<&'static str>,
    pub parts: Vec<(String, Vec<(PartCapability, Bind)>)>,
}

/// The warm and cold ends of Tuya's white light, in kelvin: Tuya's lights
/// give a temperature from 0 (warm) to the highest value (cold) and no
/// kelvin, and these are the ends Tuya's own app shows.
pub const WARM_K: f64 = 2700.0;
pub const COLD_K: f64 = 6500.0;

/// The kind a Tuya category declares.
pub fn kind(category: &str) -> Option<&'static str> {
    Some(match category {
        "kg" | "tdq" | "dlq" => "switch",
        "cz" | "pc" => "plug",
        "dj" | "dd" | "xdd" | "fwd" | "dc" | "gyd" | "tgq" | "tgkg" => "light",
        "fsd" => "fan",
        "cl" | "clkg" => "curtain",
        "wk" => "thermostat",
        "wkf" => "radiator_valve",
        "kt" => "air_conditioner",
        "fs" | "fskg" => "fan",
        "kj" => "air_purifier",
        "wsdcg" => "climate_sensor",
        "mcs" => "contact_sensor",
        "pir" => "motion_sensor",
        "ywbj" => "smoke_sensor",
        "sj" => "leak_sensor",
        "zndb" => "power_meter",
        _ => return None,
    })
}

fn first(specs: &Specs, codes: &[&str]) -> Option<String> {
    codes
        .iter()
        .find(|c| specs.contains_key(**c))
        .map(|c| (*c).to_owned())
}

fn has(specs: &Specs, c: &str) -> bool {
    specs.contains_key(c)
}

fn int_cap(cap: &str, value: &str, s: &Spec, to: impl Fn(f64) -> f64) -> PartCapability {
    let mut pc = PartCapability::new(cap);
    if let Some((min, max, scale, step, _)) = s.int() {
        let f = 10f64.powi(scale as i32);
        let (a, b) = (to(min / f), to(max / f));
        pc = pc.with_limit(
            value,
            Limits::new()
                .min(a.min(b))
                .max(a.max(b))
                .step(Some(to(step / f).abs().max(f64::MIN_POSITIVE)).filter(|x| x.is_finite())),
        );
    }
    pc
}

/// The thermostat modes a Tuya mode value is.
fn thermo_mode(air: bool, v: &str) -> Option<&'static str> {
    if air {
        match v {
            "cold" | "cool" => Some("cool"),
            "hot" | "heat" => Some("heat"),
            "wind" | "fan" => Some("fan_only"),
            "wet" | "dehumidification" | "dry" => Some("dry"),
            "auto" => Some("auto"),
            _ => None,
        }
    } else {
        match v {
            "auto" | "program" | "smart" => Some("auto"),
            "manual" | "hot" | "heat" | "comfortable" | "comfort" => Some("heat"),
            _ => None,
        }
    }
}

/// The Tuya mode value for a thermostat mode, of those the device has.
fn tuya_mode(air: bool, range: &[String], m: &str) -> Option<String> {
    range.iter().find(|v| thermo_mode(air, v) == Some(m)).cloned()
}

impl Plan {
    /// Works out a device's parts from its category and data points.
    pub fn new(category: &str, specs: &Specs, sum_codes: &[String]) -> Plan {
        let mut parts: Vec<(String, Vec<(PartCapability, Bind)>)> = Vec::new();

        let light = matches!(
            category,
            "dj" | "dd" | "xdd" | "fwd" | "dc" | "gyd" | "tgq" | "tgkg" | "fsd"
        );
        let fan = matches!(category, "fs" | "fsd" | "fskg" | "kj");
        let climate = matches!(category, "wk" | "wkf" | "kt" | "qn");
        let cover = matches!(category, "cl" | "clkg");

        // Lights: one part per channel (switch_led, or switch_led_1 and on).
        if light {
            let mode = first(specs, &["work_mode"]);
            let mut channels: Vec<(String, String)> = Vec::new(); // (part, suffix)
            if first(specs, &["switch_led", "light", "bright_value", "bright_value_v2"]).is_some() {
                channels.push(("main".into(), String::new()));
            }
            for i in 1..=4 {
                if has(specs, &format!("switch_led_{i}")) || has(specs, &format!("bright_value_{i}")) {
                    let part = if channels.is_empty() {
                        "main".to_owned()
                    } else {
                        format!("light_{i}")
                    };
                    channels.push((part, format!("_{i}")));
                }
            }
            for (part, sfx) in &channels {
                let on = if sfx.is_empty() {
                    first(specs, &["switch_led", "light"])
                } else {
                    first(specs, &[&format!("switch_led{sfx}")])
                };
                if let Some(c) = on {
                    add(
                        &mut parts,
                        part,
                        PartCapability::new("onoff"),
                        Bind::OnOff { code: c },
                    );
                }
                let main = sfx.is_empty();
                let colour = main
                    .then(|| first(specs, &["colour_data_v2", "colour_data"]))
                    .flatten();
                let bright = if main {
                    first(specs, &["bright_value_v2", "bright_value"])
                } else {
                    first(specs, &[&format!("bright_value{sfx}")])
                };
                if let Some(c) = bright {
                    add(
                        &mut parts,
                        part,
                        PartCapability::new("level"),
                        Bind::Level {
                            code: c,
                            colour: colour.clone(),
                            mode: mode.clone(),
                        },
                    );
                }
                if main {
                    if let Some(c) = first(specs, &["temp_value_v2", "temp_value"]) {
                        let pc = PartCapability::new("color_temperature")
                            .with_limit("kelvin", Limits::new().min(WARM_K).max(COLD_K).step(1.0));
                        add(
                            &mut parts,
                            part,
                            pc,
                            Bind::ColourTemp {
                                code: c,
                                mode: mode.clone(),
                            },
                        );
                    }
                    if let Some(c) = colour {
                        add(
                            &mut parts,
                            part,
                            PartCapability::new("color"),
                            Bind::Colour {
                                code: c,
                                mode: mode.clone(),
                            },
                        );
                    }
                }
            }
        }

        // Fans: on and off, speed, mode; a ceiling fan's light is above.
        if fan {
            let part = if parts.is_empty() { "main" } else { "fan" };
            if let Some(c) = first(specs, &["switch_fan", "fan_switch", "switch"]) {
                add(
                    &mut parts,
                    part,
                    PartCapability::new("onoff"),
                    Bind::OnOff { code: c },
                );
            }
            let speed = first(specs, &["fan_speed_percent", "fan_speed", "fan_speed_enum"]);
            let mode = first(specs, &["mode", "fan_mode"]).filter(|m| !specs[m].range().is_empty());
            if speed.is_some() || mode.is_some() {
                let mut pc = PartCapability::new("fan");
                if let Some(m) = &mode {
                    pc = pc
                        .with_values(&["mode"])
                        .with_limit("mode", Limits::new().options(specs[m].range().to_vec()));
                }
                add(&mut parts, part, pc, Bind::Fan { speed, mode });
            }
        }

        // Thermostats, radiator valves, air conditioners, heaters.
        if climate {
            let air = category == "kt";
            let power = first(specs, &["switch"]);
            let set = first(specs, &["temp_set", "set_temp"]);
            let mode = first(specs, &["mode"]).filter(|m| !specs[m].range().is_empty());
            let work = first(specs, &["work_state", "work_status"]);
            if set.is_some() || mode.is_some() {
                let mut options: Vec<String> = Vec::new();
                if power.is_some() {
                    options.push("off".into());
                }
                if let Some(m) = &mode {
                    for v in specs[m].range() {
                        if let Some(t) = thermo_mode(air, v)
                            && !options.iter().any(|o| o == t)
                        {
                            options.push(t.to_owned());
                        }
                    }
                } else if power.is_some() {
                    options.push(if air { "cool" } else { "heat" }.to_owned());
                }
                let mut pc = match set.as_ref().map(|c| &specs[c]) {
                    Some(s) => int_cap("thermostat", "setpoint", s, |x| x),
                    None => PartCapability::new("thermostat"),
                };
                pc = pc.with_limit("mode", Limits::new().options(options));
                if work.is_some() {
                    pc = pc.with_values(&["action"]);
                }
                add(
                    &mut parts,
                    "main",
                    pc,
                    Bind::Thermostat {
                        power,
                        set,
                        mode,
                        work,
                        air,
                    },
                );
            }
        }

        // Covers.
        if cover {
            let control = first(specs, &["control", "mach_operate"]);
            let set = first(specs, &["percent_control", "position"]);
            let state = first(specs, &["percent_state", "position"]).or_else(|| set.clone());
            let work = first(specs, &["work_state"]);
            if control.is_some() || set.is_some() {
                let mut pc = PartCapability::new("window_covering");
                let mut values = Vec::new();
                if set.is_some() {
                    pc = pc.with_features(&["position"]);
                    values.push("position");
                }
                if work.is_some() {
                    values.push("moving");
                }
                pc = pc.with_values(&values);
                add(
                    &mut parts,
                    "main",
                    pc,
                    Bind::Cover {
                        control,
                        set,
                        state,
                        work,
                    },
                );
            }
        }

        // Switches and outlets: switch, switch_1 to switch_8, USB outlets.
        if !light && !fan && !climate && !cover {
            let mut outs: Vec<String> = Vec::new();
            for c in [
                "switch", "switch_1", "switch_2", "switch_3", "switch_4", "switch_5", "switch_6", "switch_7",
                "switch_8",
            ] {
                if specs.get(c).is_some_and(|s| s.kind == Kind::Bool) {
                    outs.push(c.to_owned());
                }
            }
            let single = outs.len() == 1;
            for c in &outs {
                let part = if single || c == "switch" {
                    "main".to_owned()
                } else {
                    format!("outlet_{}", c.trim_start_matches("switch_"))
                };
                add(
                    &mut parts,
                    &part,
                    PartCapability::new("onoff"),
                    Bind::OnOff { code: c.clone() },
                );
            }
            for i in 1..=6 {
                let c = format!("switch_usb{i}");
                if specs.get(&c).is_some_and(|s| s.kind == Kind::Bool) {
                    add(
                        &mut parts,
                        &format!("usb_{i}"),
                        PartCapability::new("onoff"),
                        Bind::OnOff { code: c },
                    );
                }
            }
        }

        // Energy: on the main part, or a part of its own.
        let meter = if parts.iter().any(|(p, _)| p == "main") {
            "main"
        } else {
            "meter"
        };
        let power = first(specs, &["cur_power", "power"]).filter(|c| specs[c].int().is_some());
        let voltage = first(specs, &["cur_voltage"]).filter(|c| specs[c].int().is_some());
        let current = first(specs, &["cur_current"]).filter(|c| specs[c].int().is_some());
        if let Some(c) = &power {
            let mut values = Vec::new();
            if voltage.is_some() {
                values.push("voltage");
            }
            if current.is_some() {
                values.push("current");
            }
            add(
                &mut parts,
                meter,
                PartCapability::new("power_measurement").with_values(&values),
                Bind::Power { code: c.clone() },
            );
            if let Some(v) = voltage {
                add(
                    &mut parts,
                    meter,
                    PartCapability::new("power_measurement"),
                    Bind::Voltage { code: v },
                );
            }
            if let Some(a) = current {
                add(
                    &mut parts,
                    meter,
                    PartCapability::new("power_measurement"),
                    Bind::Current { code: a },
                );
            }
        }
        if let Some(c) =
            first(specs, &["add_ele", "total_forward_energy"]).filter(|c| specs[c].int().is_some())
        {
            let sum = c == "add_ele" && (sum_codes.is_empty() || sum_codes.contains(&c));
            add(
                &mut parts,
                meter,
                PartCapability::new("energy_meter"),
                Bind::Energy { code: c, sum },
            );
        }

        // Sensors.
        let sensor = if parts.iter().any(|(p, _)| p == "main") && !climate {
            "sensor"
        } else {
            "main"
        };
        if let Some(c) = first(specs, &["va_temperature", "temp_current", "temp_indoor"])
            .filter(|c| specs[c].int().is_some())
        {
            let part = if climate { "main" } else { sensor };
            add(
                &mut parts,
                part,
                int_cap("temperature_measurement", "temperature", &specs[&c], |x| x),
                Bind::Temperature { code: c },
            );
        }
        if let Some(c) = first(
            specs,
            &[
                "va_humidity",
                "humidity_value",
                "humidity_current",
                "humidity_indoor",
            ],
        )
        .filter(|c| specs[c].int().is_some())
        {
            add(
                &mut parts,
                sensor,
                PartCapability::new("humidity_measurement"),
                Bind::Humidity { code: c },
            );
        }
        if let Some(c) = first(specs, &["doorcontact_state"]) {
            add(
                &mut parts,
                sensor,
                PartCapability::new("contact"),
                Bind::Contact { code: c },
            );
        }
        if let Some(c) = first(specs, &["pir", "presence_state"]) {
            add(
                &mut parts,
                sensor,
                PartCapability::new("occupancy"),
                Bind::Motion { code: c },
            );
        }
        if let Some(c) = first(specs, &["smoke_sensor_status", "smoke_sensor_state"]) {
            add(
                &mut parts,
                sensor,
                PartCapability::new("smoke"),
                Bind::Smoke { code: c },
            );
        }
        if let Some(c) = first(specs, &["watersensor_state"]) {
            add(
                &mut parts,
                sensor,
                PartCapability::new("water_leak"),
                Bind::Leak { code: c },
            );
        }
        let level = first(
            specs,
            &["battery_percentage", "va_battery", "residual_electricity"],
        )
        .filter(|c| specs[c].int().is_some());
        let state = first(specs, &["battery_state"]).filter(|c| !specs[c].range().is_empty());
        if level.is_some() || state.is_some() {
            let part = if parts.iter().any(|(p, _)| p == sensor) {
                sensor
            } else {
                "main"
            };
            let mut values = Vec::new();
            if level.is_some() {
                values.push("level");
            }
            if state.is_some() {
                values.push("low");
            }
            let pc = PartCapability::new("battery").with_values(&values);
            if let Some(c) = level {
                add(&mut parts, part, pc.clone(), Bind::BatteryLevel { code: c });
            }
            if let Some(c) = state {
                add(&mut parts, part, pc, Bind::BatteryState { code: c });
            }
        }
        Plan {
            kind: kind(category),
            parts,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// The protocol's parts: each capability once per part.
    pub fn protocol_parts(&self) -> Vec<Part> {
        self.parts
            .iter()
            .map(|(id, caps)| {
                let mut list: Vec<PartCapability> = Vec::new();
                for (pc, _) in caps {
                    match list.iter_mut().find(|x| x.capability == pc.capability) {
                        Some(x) => {
                            for v in &pc.values {
                                if !x.values.contains(v) {
                                    x.values.push(v.clone());
                                }
                            }
                            for f in &pc.features {
                                if !x.features.contains(f) {
                                    x.features.push(f.clone());
                                }
                            }
                            for (k, l) in &pc.limits {
                                x.limits.entry(k.clone()).or_insert_with(|| l.clone());
                            }
                        }
                        None => list.push(pc.clone()),
                    }
                }
                Part::new(id.clone(), list)
            })
            .collect()
    }

    /// The readings of every part, from the device's values by code. A
    /// code without a value gives nothing.
    pub fn readings(
        &self,
        status: &BTreeMap<String, Value>,
        specs: &Specs,
        only: Option<&[String]>,
    ) -> Vec<Out> {
        let mut out = Vec::new();
        for (part, caps) in &self.parts {
            for (_, b) in caps {
                if let Some(changed) = only
                    && !b.codes().iter().any(|c| changed.iter().any(|x| x == c))
                {
                    continue;
                }
                b.read(part, status, specs, &mut out);
            }
        }
        out
    }

    fn bind(&self, part: &str, cap: &str) -> Option<&Bind> {
        let (_, caps) = self.parts.iter().find(|(p, _)| p == part)?;
        caps.iter()
            .filter(|(pc, _)| pc.capability == cap)
            .map(|(_, b)| b)
            .find(|b| b.commands())
    }

    /// The data point values a command becomes: code and value, in Tuya's
    /// units. Refused at once when the part or the arguments are wrong.
    pub fn command(
        &self,
        part: &str,
        cap: &str,
        command: &str,
        args: &BTreeMap<String, Data>,
        status: &BTreeMap<String, Value>,
        specs: &Specs,
    ) -> Result<Vec<(String, Value)>, RpcError> {
        let b = self.bind(part, cap).ok_or_else(|| {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("{part} has no {cap} that takes commands"),
            )
        })?;
        b.command(command, args, status, specs)
    }
}

/// One reading: part, capability, value, data.
pub type Out = (String, &'static str, &'static str, Data);

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn boolean(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        Value::Number(n) => n.as_f64().map(|x| x != 0.0),
        _ => None,
    }
}

/// A scaled integer in its unit's catalogue unit.
fn scaled(v: &Value, s: Option<&Spec>) -> Option<f64> {
    let raw = num(v)?;
    let scale = s.and_then(Spec::int).map_or(0, |i| i.2);
    Some(raw / 10f64.powi(scale as i32))
}

fn unit(s: Option<&Spec>) -> String {
    s.and_then(Spec::int)
        .map(|i| i.4.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Degrees Celsius from a value in a spec's unit.
fn celsius(x: f64, s: Option<&Spec>) -> f64 {
    let u = unit(s);
    if u.contains('f') && !u.contains('c') {
        (x - 32.0) * 5.0 / 9.0
    } else {
        x
    }
}

type Parts = Vec<(String, Vec<(PartCapability, Bind)>)>;

fn add(parts: &mut Parts, part: &str, pc: PartCapability, b: Bind) {
    if let Some(p) = parts.iter_mut().find(|(id, _)| id == part) {
        p.1.push((pc, b));
    } else {
        parts.push((part.to_owned(), vec![(pc, b)]));
    }
}

/// The span of an integer data point, for percentages.
fn span(s: Option<&Spec>, default: (f64, f64)) -> (f64, f64) {
    match s.and_then(Spec::int) {
        Some((min, max, _, _, _)) if max > min => (min, max),
        _ => default,
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// A colour data point: JSON `{"h":…,"s":…,"v":…}`, or the older twelve or
/// fourteen hexadecimal digits (`rrggbb0hhhssvv`).
pub fn parse_hsv(v: &Value) -> Option<(f64, f64, f64)> {
    let s = v.as_str()?;
    if s.trim_start().starts_with('{') {
        let j: Value = serde_json::from_str(s).ok()?;
        return Some((num(&j["h"])?, num(&j["s"])?, num(&j["v"])?));
    }
    if s.len() == 14 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        let h = u32::from_str_radix(&s[6..10], 16).ok()? as f64;
        let sat = u32::from_str_radix(&s[10..12], 16).ok()? as f64;
        let val = u32::from_str_radix(&s[12..14], 16).ok()? as f64;
        return Some((h, sat, val));
    }
    None
}

/// The largest saturation and value of a colour data point: 1000 for
/// `colour_data_v2`, 255 for the older `colour_data`.
fn hsv_max(code: &str, s: Option<&Spec>) -> f64 {
    if let Some(Spec {
        kind: Kind::Json { values },
        ..
    }) = s
        && let Some(m) = num(&values["s"]["max"])
        && m > 0.0
    {
        return m;
    }
    if code.ends_with("_v2") { 1000.0 } else { 255.0 }
}

fn in_colour(mode: &Option<String>, status: &BTreeMap<String, Value>) -> bool {
    mode.as_ref()
        .and_then(|m| status.get(m))
        .and_then(Value::as_str)
        .is_some_and(|m| m == "colour")
}

fn arg_num(args: &BTreeMap<String, Data>, k: &str) -> Result<f64, RpcError> {
    args.get(k)
        .and_then(Data::as_f64)
        .filter(|x| x.is_finite())
        .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, format!("{k} must be a number")))
}

fn bad(text: impl Into<String>) -> RpcError {
    RpcError::new(code::INVALID_ARGUMENTS, text)
}

fn unsupported(c: &str) -> RpcError {
    RpcError::new(code::UNSUPPORTED_COMMAND, format!("this part does not take {c}"))
}

/// An integer data point's raw value for a value in its unit, on its step
/// and inside its range.
fn raw_int(x: f64, s: Option<&Spec>) -> Value {
    let (min, max, scale, step, _) = s.and_then(Spec::int).unwrap_or((f64::MIN, f64::MAX, 0, 1.0, ""));
    let mut r = x * 10f64.powi(scale as i32);
    let step = if step > 0.0 { step } else { 1.0 };
    r = (r / step).round() * step;
    // A range the wrong way round, or that is no number, is none.
    if min <= max {
        r = r.clamp(min, max).round();
    }
    json!(r as i64)
}

impl Bind {
    fn codes(&self) -> Vec<&str> {
        fn o(c: &Option<String>) -> Option<&str> {
            c.as_deref()
        }
        match self {
            Bind::OnOff { code }
            | Bind::Power { code }
            | Bind::Voltage { code }
            | Bind::Current { code }
            | Bind::Energy { code, .. }
            | Bind::Temperature { code }
            | Bind::Humidity { code }
            | Bind::Contact { code }
            | Bind::Motion { code }
            | Bind::Smoke { code }
            | Bind::Leak { code }
            | Bind::BatteryLevel { code }
            | Bind::BatteryState { code } => vec![code.as_str()],
            Bind::Level { code, colour, mode } => [Some(code.as_str()), o(colour), o(mode)]
                .into_iter()
                .flatten()
                .collect(),
            Bind::ColourTemp { code, mode } | Bind::Colour { code, mode } => {
                [Some(code.as_str()), o(mode)].into_iter().flatten().collect()
            }
            Bind::Cover {
                control,
                set,
                state,
                work,
            } => [o(control), o(set), o(state), o(work)]
                .into_iter()
                .flatten()
                .collect(),
            Bind::Thermostat {
                power,
                set,
                mode,
                work,
                ..
            } => [o(power), o(set), o(mode), o(work)]
                .into_iter()
                .flatten()
                .collect(),
            Bind::Fan { speed, mode } => [o(speed), o(mode)].into_iter().flatten().collect(),
        }
    }

    /// Whether this binding is the one a capability's commands go to.
    fn commands(&self) -> bool {
        matches!(
            self,
            Bind::OnOff { .. }
                | Bind::Level { .. }
                | Bind::ColourTemp { .. }
                | Bind::Colour { .. }
                | Bind::Cover { .. }
                | Bind::Thermostat { .. }
                | Bind::Fan { .. }
        )
    }

    fn read(&self, part: &str, st: &BTreeMap<String, Value>, specs: &Specs, out: &mut Vec<Out>) {
        let mut push =
            |cap: &'static str, value: &'static str, d: Data| out.push((part.to_owned(), cap, value, d));
        let get = |c: &str| st.get(c);
        match self {
            Bind::OnOff { code } => {
                if let Some(b) = get(code).and_then(boolean) {
                    push("onoff", "on", Data::Bool(b));
                }
            }
            Bind::Level { code, colour, mode } => {
                if in_colour(mode, st)
                    && let Some(c) = colour
                    && let Some((_, _, v)) = get(c).and_then(parse_hsv)
                {
                    let max = hsv_max(c, specs.get(c));
                    push(
                        "level",
                        "level",
                        Data::Number((v / max * 100.0).clamp(0.0, 100.0).round()),
                    );
                } else if let Some(v) = get(code).and_then(num) {
                    let (min, max) = span(specs.get(code), (10.0, 1000.0));
                    push(
                        "level",
                        "level",
                        Data::Number(((v - min) / (max - min) * 100.0).clamp(0.0, 100.0).round()),
                    );
                }
            }
            Bind::ColourTemp { code, .. } => {
                if let Some(v) = get(code).and_then(num) {
                    let (min, max) = span(specs.get(code), (0.0, 1000.0));
                    let f = ((v - min) / (max - min)).clamp(0.0, 1.0);
                    push(
                        "color_temperature",
                        "kelvin",
                        Data::Number((WARM_K + f * (COLD_K - WARM_K)).round()),
                    );
                }
            }
            Bind::Colour { code, .. } => {
                if let Some((h, s, _)) = get(code).and_then(parse_hsv) {
                    let max = hsv_max(code, specs.get(code));
                    push(
                        "color",
                        "color",
                        Data::Color(Color {
                            xy: None,
                            hs: Some([h.clamp(0.0, 360.0), round1((s / max * 100.0).clamp(0.0, 100.0))]),
                            rgb: None,
                        }),
                    );
                }
            }
            Bind::Power { code } => {
                if let Some(x) = get(code).and_then(|v| scaled(v, specs.get(code))) {
                    let w = if unit(specs.get(code)).starts_with("kw") {
                        x * 1000.0
                    } else {
                        x
                    };
                    push("power_measurement", "power", Data::Number(round1(w)));
                }
            }
            Bind::Voltage { code } => {
                if let Some(x) = get(code).and_then(|v| scaled(v, specs.get(code))) {
                    push("power_measurement", "voltage", Data::Number(round1(x)));
                }
            }
            Bind::Current { code } => {
                if let Some(x) = get(code).and_then(|v| scaled(v, specs.get(code))) {
                    let u = unit(specs.get(code));
                    // Tuya's plugs count milliamperes.
                    let a = if u == "a" { x } else { x / 1000.0 };
                    push(
                        "power_measurement",
                        "current",
                        Data::Number((a * 1000.0).round() / 1000.0),
                    );
                }
            }
            Bind::Energy { .. } => {
                // The total is kept by the module (`Totals`).
            }
            Bind::Temperature { code } => {
                if let Some(x) = get(code).and_then(|v| scaled(v, specs.get(code))) {
                    push(
                        "temperature_measurement",
                        "temperature",
                        Data::Number(round1(celsius(x, specs.get(code)))),
                    );
                }
            }
            Bind::Humidity { code } => {
                if let Some(x) = get(code).and_then(|v| scaled(v, specs.get(code))) {
                    push(
                        "humidity_measurement",
                        "humidity",
                        Data::Number(round1(x.clamp(0.0, 100.0))),
                    );
                }
            }
            Bind::Contact { code } => {
                if let Some(b) = get(code).and_then(boolean) {
                    push("contact", "open", Data::Bool(b));
                }
            }
            Bind::Motion { code } => match get(code) {
                Some(Value::String(s)) => push(
                    "occupancy",
                    "occupied",
                    Data::Bool(matches!(s.as_str(), "pir" | "presence" | "1")),
                ),
                Some(v) => {
                    if let Some(b) = boolean(v) {
                        push("occupancy", "occupied", Data::Bool(b));
                    }
                }
                None => {}
            },
            Bind::Smoke { code } => {
                if let Some(v) = get(code) {
                    let alarm = match v {
                        Value::String(s) => matches!(s.as_str(), "alarm" | "1"),
                        other => boolean(other).unwrap_or(false),
                    };
                    push("smoke", "detected", Data::Bool(alarm));
                }
            }
            Bind::Leak { code } => {
                if let Some(v) = get(code) {
                    let alarm = match v {
                        Value::String(s) => matches!(s.as_str(), "alarm" | "1"),
                        other => boolean(other).unwrap_or(false),
                    };
                    push("water_leak", "leak", Data::Bool(alarm));
                }
            }
            Bind::BatteryLevel { code } => {
                if let Some(x) = get(code).and_then(num) {
                    push("battery", "level", Data::Number(x.clamp(0.0, 100.0).round()));
                }
            }
            Bind::BatteryState { code } => {
                if let Some(s) = get(code).and_then(Value::as_str) {
                    push("battery", "low", Data::Bool(s == "low"));
                }
            }
            Bind::Cover { set, state, work, .. } => {
                if let Some(c) = state.as_ref().or(set.as_ref())
                    && let Some(x) = get(c).and_then(num)
                {
                    push(
                        "window_covering",
                        "position",
                        Data::Number(x.clamp(0.0, 100.0).round()),
                    );
                }
                if let Some(w) = work
                    && let Some(s) = get(w).and_then(Value::as_str)
                {
                    let m = match s {
                        "opening" => "opening",
                        "closing" => "closing",
                        _ => "stopped",
                    };
                    push("window_covering", "moving", Data::Text(m.into()));
                }
            }
            Bind::Thermostat {
                power,
                set,
                mode,
                work,
                air,
            } => {
                if let Some(c) = set
                    && let Some(x) = get(c).and_then(|v| scaled(v, specs.get(c)))
                {
                    push(
                        "thermostat",
                        "setpoint",
                        Data::Number(round1(celsius(x, specs.get(c)))),
                    );
                }
                let on = power.as_ref().and_then(|p| get(p)).and_then(boolean);
                let m = mode.as_ref().and_then(|m| get(m)).and_then(Value::as_str);
                let shown = match (on, m) {
                    (Some(false), _) => Some("off"),
                    (_, Some(m)) => Some(thermo_mode(*air, m).unwrap_or(if *air { "auto" } else { "heat" })),
                    (Some(true), None) => Some(if *air { "cool" } else { "heat" }),
                    (None, None) => None,
                };
                if let Some(s) = shown {
                    push("thermostat", "mode", Data::Text(s.into()));
                }
                if let Some(w) = work
                    && let Some(s) = get(w).and_then(Value::as_str)
                {
                    let a = match s {
                        "heating" | "warming" | "heat" => "heating",
                        "cooling" | "cold" => "cooling",
                        "fan" | "wind" => "fan",
                        "defrost" | "defrosting" => "defrosting",
                        "wet" | "dry" | "drying" | "dehumidification" => "drying",
                        "preheat" | "preheating" => "preheating",
                        _ => "idle",
                    };
                    let a = if on == Some(false) { "idle" } else { a };
                    push("thermostat", "action", Data::Text(a.into()));
                }
            }
            Bind::Fan { speed, mode } => {
                if let Some(c) = speed
                    && let Some(v) = get(c)
                {
                    let s = specs.get(c);
                    let pct = match s.map(|s| &s.kind) {
                        Some(Kind::Enum { range }) if !range.is_empty() => v
                            .as_str()
                            .and_then(|x| range.iter().position(|r| r == x))
                            .map(|i| (i + 1) as f64 / range.len() as f64 * 100.0),
                        _ => num(v).map(|x| {
                            let (_, max) = span(s, (1.0, 100.0));
                            x / max * 100.0
                        }),
                    };
                    if let Some(p) = pct {
                        push("fan", "speed", Data::Number(p.clamp(0.0, 100.0).round()));
                    }
                }
                if let Some(m) = mode
                    && let Some(s) = get(m).and_then(Value::as_str)
                {
                    push("fan", "mode", Data::Text(s.into()));
                }
            }
        }
    }

    fn command(
        &self,
        command: &str,
        args: &BTreeMap<String, Data>,
        st: &BTreeMap<String, Value>,
        specs: &Specs,
    ) -> Result<Vec<(String, Value)>, RpcError> {
        let writable = |c: &str| specs.get(c).is_some_and(|s| s.write);
        let need = |c: &Option<String>| -> Result<String, RpcError> {
            c.clone()
                .filter(|c| writable(c))
                .ok_or_else(|| RpcError::new(code::UNSUPPORTED_COMMAND, "the device cannot be told this"))
        };
        match (self, command) {
            (Bind::OnOff { code }, "turn_on" | "turn_off" | "toggle") => {
                let on = match command {
                    "turn_on" => true,
                    "turn_off" => false,
                    _ => !st.get(code).and_then(boolean).unwrap_or(false),
                };
                Ok(vec![(need(&Some(code.clone()))?, json!(on))])
            }
            (Bind::Level { code, colour, mode }, "set_level") => {
                let l = arg_num(args, "level")?;
                if !(0.0..=100.0).contains(&l) {
                    return Err(bad("level must be from 0 to 100"));
                }
                if in_colour(mode, st)
                    && let Some(c) = colour
                    && let Some((h, s, _)) = st.get(c).and_then(parse_hsv)
                {
                    let max = hsv_max(c, specs.get(c));
                    let v = (l / 100.0 * max)
                        .round()
                        .max(if max > 255.0 { 10.0 } else { 1.0 });
                    return Ok(vec![(need(&Some(c.clone()))?, json!(hsv_text(h, s, v)))]);
                }
                let (min, max) = span(specs.get(code), (10.0, 1000.0));
                Ok(vec![(
                    need(&Some(code.clone()))?,
                    raw_int(min + l / 100.0 * (max - min), specs.get(code)),
                )])
            }
            (Bind::ColourTemp { code, mode }, "set_color_temperature") => {
                let k = arg_num(args, "kelvin")?;
                if !(1000.0..=10000.0).contains(&k) {
                    return Err(bad("kelvin must be from 1000 to 10000"));
                }
                let f = ((k - WARM_K) / (COLD_K - WARM_K)).clamp(0.0, 1.0);
                let (min, max) = span(specs.get(code), (0.0, 1000.0));
                let mut out = Vec::new();
                if let Some(m) = mode
                    .as_ref()
                    .filter(|m| writable(m) && specs[*m].range().iter().any(|r| r == "white"))
                {
                    out.push((m.clone(), json!("white")));
                }
                out.push((
                    need(&Some(code.clone()))?,
                    raw_int(min + f * (max - min), specs.get(code)),
                ));
                Ok(out)
            }
            (Bind::Colour { code, mode }, "set_color") => {
                let c = match args.get("color") {
                    Some(Data::Color(c)) if c.is_valid() => c,
                    _ => return Err(bad("color must be a colour")),
                };
                let (h, s) = c.to_hs().ok_or_else(|| bad("color must be a colour"))?;
                let max = hsv_max(code, specs.get(code));
                let v = st
                    .get(code)
                    .and_then(parse_hsv)
                    .map(|x| x.2)
                    .filter(|v| *v > 0.0)
                    .unwrap_or(max);
                let mut out = Vec::new();
                if let Some(m) = mode
                    .as_ref()
                    .filter(|m| writable(m) && specs[*m].range().iter().any(|r| r == "colour"))
                {
                    out.push((m.clone(), json!("colour")));
                }
                out.push((
                    need(&Some(code.clone()))?,
                    json!(hsv_text(h.round(), (s / 100.0 * max).round(), v)),
                ));
                Ok(out)
            }
            (Bind::Cover { control, set, .. }, "open" | "close" | "stop") => {
                if let Some(c) = control.as_ref().filter(|c| writable(c)) {
                    let want = match command {
                        "open" => ["open"].as_slice(),
                        "close" => ["close"].as_slice(),
                        _ => ["stop", "pause"].as_slice(),
                    };
                    let range = specs[c].range();
                    if let Some(v) = range.iter().find(|r| want.contains(&r.as_str())) {
                        return Ok(vec![(c.clone(), json!(v))]);
                    }
                }
                match (command, set) {
                    ("open", Some(s)) if writable(s) => Ok(vec![(s.clone(), json!(100))]),
                    ("close", Some(s)) if writable(s) => Ok(vec![(s.clone(), json!(0))]),
                    _ => Err(unsupported(command)),
                }
            }
            (Bind::Cover { set, .. }, "set_position") => {
                let p = arg_num(args, "position")?;
                if !(0.0..=100.0).contains(&p) {
                    return Err(bad("position must be from 0 to 100"));
                }
                Ok(vec![(need(set)?, json!(p.round() as i64))])
            }
            (Bind::Thermostat { set, .. }, "set_setpoint") => {
                let t = arg_num(args, "setpoint")?;
                let c = need(set)?;
                let s = specs.get(&c);
                let u = unit(s);
                let x = if u.contains('f') && !u.contains('c') {
                    t * 9.0 / 5.0 + 32.0
                } else {
                    t
                };
                if let Some((min, max, scale, _, _)) = s.and_then(Spec::int) {
                    let f = 10f64.powi(scale as i32);
                    if x * f < min - 1e-9 || x * f > max + 1e-9 {
                        return Err(bad(format!(
                            "the setpoint must be from {} to {}",
                            min / f,
                            max / f
                        )));
                    }
                }
                Ok(vec![(c, raw_int(x, s))])
            }
            (Bind::Thermostat { power, mode, air, .. }, "set_mode") => {
                let m = args
                    .get("mode")
                    .and_then(Data::as_str)
                    .ok_or_else(|| bad("mode must be one of the thermostat's modes"))?;
                if m == "off" {
                    return Ok(vec![(need(power)?, json!(false))]);
                }
                let mut out = Vec::new();
                if let Some(p) = power.as_ref().filter(|p| writable(p)) {
                    out.push((p.clone(), json!(true)));
                }
                match mode.as_ref().filter(|c| writable(c)) {
                    Some(c) => {
                        let v = tuya_mode(*air, specs[c].range(), m)
                            .ok_or_else(|| bad(format!("this thermostat has no mode {m}")))?;
                        out.push((c.clone(), json!(v)));
                    }
                    None if !out.is_empty() && m == if *air { "cool" } else { "heat" } => {}
                    None => return Err(bad(format!("this thermostat has no mode {m}"))),
                }
                Ok(out)
            }
            (Bind::Fan { speed, .. }, "set_speed") => {
                let p = arg_num(args, "speed")?;
                if !(0.0..=100.0).contains(&p) {
                    return Err(bad("speed must be from 0 to 100"));
                }
                let c = need(speed)?;
                let s = specs.get(&c);
                match s.map(|s| &s.kind) {
                    Some(Kind::Enum { range }) if !range.is_empty() => {
                        let n = range.len() as f64;
                        let i = ((p / 100.0 * n).ceil() as usize).clamp(1, range.len()) - 1;
                        Ok(vec![(c, json!(range[i]))])
                    }
                    _ => {
                        let (_, max) = span(s, (1.0, 100.0));
                        Ok(vec![(c, raw_int(p / 100.0 * max, s))])
                    }
                }
            }
            (Bind::Fan { mode, .. }, "set_mode") => {
                let c = need(mode)?;
                let m = args
                    .get("mode")
                    .and_then(Data::as_str)
                    .ok_or_else(|| bad("mode must be text"))?;
                if !specs[&c].range().iter().any(|r| r == m) {
                    return Err(bad(format!("this fan has no mode {m}")));
                }
                Ok(vec![(c, json!(m))])
            }
            _ => Err(unsupported(command)),
        }
    }
}

fn hsv_text(h: f64, s: f64, v: f64) -> String {
    format!(
        "{{\"h\":{},\"s\":{},\"v\":{}}}",
        h.clamp(0.0, 360.0) as i64,
        s.max(0.0) as i64,
        v.max(0.0) as i64
    )
}

/// The protocol's description of a device.
pub fn device(
    id: &str,
    category: &str,
    product: &str,
    plan: &Plan,
    online: bool,
    name: Option<&str>,
) -> Device {
    Device::new(
        id.to_owned(),
        vec![Identifier::new("vendor", format!("tuya:{id}"))],
        if online {
            homesm_protocol::Availability::Online
        } else {
            homesm_protocol::Availability::Offline
        },
        plan.protocol_parts(),
    )
    .maker("Tuya")
    .model((!product.is_empty()).then(|| product.chars().take(100).collect::<String>()))
    .model_id(category.chars().take(100).collect::<String>())
    .kind(plan.kind)
    .suggested_name(name.map(|n| n.chars().take(60).collect::<String>()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    fn specs(list: &[(&str, &str, &str, bool)]) -> Specs {
        list.iter()
            .map(|(c, t, v, w)| ((*c).to_owned(), Spec::parse(t, v, *w)))
            .collect()
    }

    fn st(list: &[(&str, Value)]) -> BTreeMap<String, Value> {
        list.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
    }

    fn find<'a>(out: &'a [Out], part: &str, value: &str) -> &'a Data {
        &out.iter()
            .find(|o| o.0 == part && o.2 == value)
            .unwrap_or_else(|| panic!("no {part}.{value} in {out:?}"))
            .3
    }

    fn args(list: &[(&str, Data)]) -> BTreeMap<String, Data> {
        list.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
    }

    #[test]
    fn a_plug_with_energy() {
        let s = specs(&[
            ("switch_1", "Boolean", "{}", true),
            (
                "countdown_1",
                "Integer",
                r#"{"unit":"s","min":0,"max":86400,"scale":0,"step":1}"#,
                true,
            ),
            (
                "add_ele",
                "Integer",
                r#"{"unit":"kW·h","min":0,"max":50000,"scale":3,"step":100}"#,
                false,
            ),
            (
                "cur_current",
                "Integer",
                r#"{"unit":"mA","min":0,"max":30000,"scale":0,"step":1}"#,
                false,
            ),
            (
                "cur_power",
                "Integer",
                r#"{"unit":"W","min":0,"max":80000,"scale":1,"step":1}"#,
                false,
            ),
            (
                "cur_voltage",
                "Integer",
                r#"{"unit":"V","min":0,"max":5000,"scale":1,"step":1}"#,
                false,
            ),
        ]);
        let p = Plan::new("cz", &s, &[]);
        assert_eq!(p.kind, Some("plug"));
        let parts = p.protocol_parts();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].part, "main");
        let caps: Vec<&str> = parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, ["onoff", "power_measurement", "energy_meter"]);
        assert_eq!(parts[0].capabilities[1].values, ["voltage", "current"]);
        let out = p.readings(
            &st(&[
                ("switch_1", json!(true)),
                ("cur_power", json!(1234)),
                ("cur_voltage", json!(2301)),
                ("cur_current", json!(560)),
            ]),
            &s,
            None,
        );
        assert_eq!(find(&out, "main", "on"), &Data::Bool(true));
        assert_eq!(find(&out, "main", "power"), &Data::Number(123.4));
        assert_eq!(find(&out, "main", "voltage"), &Data::Number(230.1));
        assert_eq!(find(&out, "main", "current"), &Data::Number(0.56));
        assert!(
            p.parts[0]
                .1
                .iter()
                .any(|(_, b)| matches!(b, Bind::Energy { sum: true, .. }))
        );
        let c = p
            .command(
                "main",
                "onoff",
                "toggle",
                &BTreeMap::new(),
                &st(&[("switch_1", json!(true))]),
                &s,
            )
            .unwrap();
        assert_eq!(c, vec![("switch_1".to_owned(), json!(false))]);
        assert_eq!(
            p.command(
                "main",
                "level",
                "set_level",
                &BTreeMap::new(),
                &BTreeMap::new(),
                &s
            )
            .unwrap_err()
            .code,
            code::UNSUPPORTED_COMMAND
        );
    }

    #[test]
    fn a_power_strip_has_an_outlet_each() {
        let s = specs(&[
            ("switch_1", "Boolean", "{}", true),
            ("switch_2", "Boolean", "{}", true),
            ("switch_3", "Boolean", "{}", true),
            ("switch_usb1", "Boolean", "{}", true),
            (
                "cur_power",
                "Integer",
                r#"{"unit":"W","min":0,"max":80000,"scale":1,"step":1}"#,
                false,
            ),
        ]);
        let p = Plan::new("pc", &s, &[]);
        let ids: Vec<String> = p.protocol_parts().into_iter().map(|x| x.part).collect();
        assert_eq!(ids, ["outlet_1", "outlet_2", "outlet_3", "usb_1", "meter"]);
    }

    #[test]
    fn a_colour_light() {
        let s = specs(&[
            ("switch_led", "Boolean", "{}", true),
            (
                "work_mode",
                "Enum",
                r#"{"range":["white","colour","scene","music"]}"#,
                true,
            ),
            (
                "bright_value_v2",
                "Integer",
                r#"{"min":10,"max":1000,"scale":0,"step":1}"#,
                true,
            ),
            (
                "temp_value_v2",
                "Integer",
                r#"{"min":0,"max":1000,"scale":0,"step":1}"#,
                true,
            ),
            (
                "colour_data_v2",
                "Json",
                r#"{"h":{"min":0,"scale":0,"unit":"","max":360,"step":1},"s":{"min":0,"scale":0,"unit":"","max":1000,"step":1},"v":{"min":0,"scale":0,"unit":"","max":1000,"step":1}}"#,
                true,
            ),
        ]);
        let p = Plan::new("dj", &s, &[]);
        assert_eq!(p.kind, Some("light"));
        let parts = p.protocol_parts();
        let caps: Vec<&str> = parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, ["onoff", "level", "color_temperature", "color"]);
        assert_eq!(parts[0].capabilities[2].limits["kelvin"].min, Some(2700.0));
        let white = st(&[
            ("switch_led", json!(true)),
            ("work_mode", json!("white")),
            ("bright_value_v2", json!(505)),
            ("temp_value_v2", json!(500)),
            ("colour_data_v2", json!(r#"{"h":120,"s":500,"v":250}"#)),
        ]);
        let out = p.readings(&white, &s, None);
        assert_eq!(find(&out, "main", "level"), &Data::Number(50.0));
        assert_eq!(find(&out, "main", "kelvin"), &Data::Number(4600.0));
        match find(&out, "main", "color") {
            Data::Color(c) => assert_eq!(c.hs, Some([120.0, 50.0])),
            other => panic!("{other:?}"),
        }
        let mut colour = white.clone();
        colour.insert("work_mode".into(), json!("colour"));
        assert_eq!(
            find(&p.readings(&colour, &s, None), "main", "level"),
            &Data::Number(25.0)
        );
        // Commands.
        let c = p
            .command(
                "main",
                "level",
                "set_level",
                &args(&[("level", Data::Number(100.0))]),
                &white,
                &s,
            )
            .unwrap();
        assert_eq!(c, vec![("bright_value_v2".to_owned(), json!(1000))]);
        let c = p
            .command(
                "main",
                "level",
                "set_level",
                &args(&[("level", Data::Number(50.0))]),
                &colour,
                &s,
            )
            .unwrap();
        assert_eq!(
            c,
            vec![("colour_data_v2".to_owned(), json!(r#"{"h":120,"s":500,"v":500}"#))]
        );
        let c = p
            .command(
                "main",
                "color_temperature",
                "set_color_temperature",
                &args(&[("kelvin", Data::Number(6500.0))]),
                &colour,
                &s,
            )
            .unwrap();
        assert_eq!(
            c,
            vec![
                ("work_mode".to_owned(), json!("white")),
                ("temp_value_v2".to_owned(), json!(1000))
            ]
        );
        let c = p
            .command(
                "main",
                "color",
                "set_color",
                &args(&[("color", Data::Color(Color::rgb(0, 0, 255)))]),
                &white,
                &s,
            )
            .unwrap();
        assert_eq!(
            c,
            vec![
                ("work_mode".to_owned(), json!("colour")),
                (
                    "colour_data_v2".to_owned(),
                    json!(r#"{"h":240,"s":1000,"v":250}"#)
                )
            ]
        );
        assert_eq!(
            p.command(
                "main",
                "level",
                "set_level",
                &args(&[("level", Data::Number(120.0))]),
                &white,
                &s
            )
            .unwrap_err()
            .code,
            code::INVALID_ARGUMENTS
        );
        // The older colour code: hexadecimal, saturation and value to 255.
        assert_eq!(parse_hsv(&json!("ff00000000ffff")), Some((0.0, 255.0, 255.0)));
    }

    #[test]
    fn a_curtain() {
        let s = specs(&[
            (
                "control",
                "Enum",
                r#"{"range":["open","stop","close","continue"]}"#,
                true,
            ),
            (
                "percent_control",
                "Integer",
                r#"{"unit":"%","min":0,"max":100,"scale":0,"step":1}"#,
                true,
            ),
            (
                "percent_state",
                "Integer",
                r#"{"unit":"%","min":0,"max":100,"scale":0,"step":1}"#,
                false,
            ),
            ("work_state", "Enum", r#"{"range":["opening","closing"]}"#, false),
        ]);
        let p = Plan::new("cl", &s, &[]);
        assert_eq!(p.kind, Some("curtain"));
        let parts = p.protocol_parts();
        assert_eq!(parts[0].capabilities[0].features, ["position"]);
        let out = p.readings(
            &st(&[("percent_state", json!(40)), ("work_state", json!("closing"))]),
            &s,
            None,
        );
        assert_eq!(find(&out, "main", "position"), &Data::Number(40.0));
        assert_eq!(find(&out, "main", "moving"), &Data::Text("closing".into()));
        assert_eq!(
            p.command(
                "main",
                "window_covering",
                "stop",
                &BTreeMap::new(),
                &BTreeMap::new(),
                &s
            )
            .unwrap(),
            vec![("control".to_owned(), json!("stop"))]
        );
        assert_eq!(
            p.command(
                "main",
                "window_covering",
                "set_position",
                &args(&[("position", Data::Number(70.0))]),
                &BTreeMap::new(),
                &s
            )
            .unwrap(),
            vec![("percent_control".to_owned(), json!(70))]
        );
    }

    #[test]
    fn a_thermostat_and_an_air_conditioner() {
        let s = specs(&[
            ("switch", "Boolean", "{}", true),
            ("mode", "Enum", r#"{"range":["auto","manual","holiday"]}"#, true),
            (
                "temp_set",
                "Integer",
                r#"{"unit":"℃","min":50,"max":350,"scale":1,"step":5}"#,
                true,
            ),
            (
                "temp_current",
                "Integer",
                r#"{"unit":"℃","min":-300,"max":1000,"scale":1,"step":1}"#,
                false,
            ),
            ("work_state", "Enum", r#"{"range":["heating","idle"]}"#, false),
        ]);
        let p = Plan::new("wk", &s, &[]);
        assert_eq!(p.kind, Some("thermostat"));
        let parts = p.protocol_parts();
        let t = &parts[0].capabilities[0];
        assert_eq!(t.capability, "thermostat");
        assert_eq!(t.limits["setpoint"].min, Some(5.0));
        assert_eq!(t.limits["setpoint"].max, Some(35.0));
        assert_eq!(t.limits["setpoint"].step, Some(0.5));
        assert_eq!(
            t.limits["mode"].options.as_deref(),
            Some(["off".to_owned(), "auto".into(), "heat".into()].as_slice())
        );
        let out = p.readings(
            &st(&[
                ("switch", json!(true)),
                ("mode", json!("manual")),
                ("temp_set", json!(215)),
                ("temp_current", json!(198)),
                ("work_state", json!("heating")),
            ]),
            &s,
            None,
        );
        assert_eq!(find(&out, "main", "setpoint"), &Data::Number(21.5));
        assert_eq!(find(&out, "main", "temperature"), &Data::Number(19.8));
        assert_eq!(find(&out, "main", "mode"), &Data::Text("heat".into()));
        assert_eq!(find(&out, "main", "action"), &Data::Text("heating".into()));
        let c = p
            .command(
                "main",
                "thermostat",
                "set_setpoint",
                &args(&[("setpoint", Data::Number(22.3))]),
                &BTreeMap::new(),
                &s,
            )
            .unwrap();
        assert_eq!(c, vec![("temp_set".to_owned(), json!(225))]);
        assert!(
            p.command(
                "main",
                "thermostat",
                "set_setpoint",
                &args(&[("setpoint", Data::Number(40.0))]),
                &BTreeMap::new(),
                &s
            )
            .is_err()
        );
        let c = p
            .command(
                "main",
                "thermostat",
                "set_mode",
                &args(&[("mode", Data::Text("auto".into()))]),
                &BTreeMap::new(),
                &s,
            )
            .unwrap();
        assert_eq!(
            c,
            vec![
                ("switch".to_owned(), json!(true)),
                ("mode".to_owned(), json!("auto"))
            ]
        );
        let c = p
            .command(
                "main",
                "thermostat",
                "set_mode",
                &args(&[("mode", Data::Text("off".into()))]),
                &BTreeMap::new(),
                &s,
            )
            .unwrap();
        assert_eq!(c, vec![("switch".to_owned(), json!(false))]);
        assert!(
            p.command(
                "main",
                "thermostat",
                "set_mode",
                &args(&[("mode", Data::Text("cool".into()))]),
                &BTreeMap::new(),
                &s
            )
            .is_err()
        );

        let ac = specs(&[
            ("switch", "Boolean", "{}", true),
            (
                "mode",
                "Enum",
                r#"{"range":["cold","hot","wind","wet","auto"]}"#,
                true,
            ),
            (
                "temp_set",
                "Integer",
                r#"{"unit":"℃","min":16,"max":31,"scale":0,"step":1}"#,
                true,
            ),
        ]);
        let p = Plan::new("kt", &ac, &[]);
        assert_eq!(p.kind, Some("air_conditioner"));
        let opts = p.protocol_parts()[0].capabilities[0].limits["mode"]
            .options
            .clone()
            .unwrap();
        assert_eq!(opts, ["off", "cool", "heat", "fan_only", "dry", "auto"]);
        let c = p
            .command(
                "main",
                "thermostat",
                "set_mode",
                &args(&[("mode", Data::Text("cool".into()))]),
                &BTreeMap::new(),
                &ac,
            )
            .unwrap();
        assert_eq!(c[1], ("mode".to_owned(), json!("cold")));
    }

    #[test]
    fn a_fan() {
        let s = specs(&[
            ("switch", "Boolean", "{}", true),
            ("fan_speed", "Enum", r#"{"range":["1","2","3","4"]}"#, true),
            ("mode", "Enum", r#"{"range":["nature","sleep"]}"#, true),
        ]);
        let p = Plan::new("fs", &s, &[]);
        let out = p.readings(
            &st(&[
                ("switch", json!(true)),
                ("fan_speed", json!("2")),
                ("mode", json!("sleep")),
            ]),
            &s,
            None,
        );
        assert_eq!(find(&out, "main", "speed"), &Data::Number(50.0));
        assert_eq!(find(&out, "main", "mode"), &Data::Text("sleep".into()));
        assert_eq!(
            p.command(
                "main",
                "fan",
                "set_speed",
                &args(&[("speed", Data::Number(80.0))]),
                &BTreeMap::new(),
                &s
            )
            .unwrap(),
            vec![("fan_speed".to_owned(), json!("4"))]
        );
        assert!(
            p.command(
                "main",
                "fan",
                "set_mode",
                &args(&[("mode", Data::Text("turbo".into()))]),
                &BTreeMap::new(),
                &s
            )
            .is_err()
        );
        let pct = specs(&[
            ("switch", "Boolean", "{}", true),
            (
                "fan_speed_percent",
                "Integer",
                r#"{"min":1,"max":100,"scale":0,"step":1}"#,
                true,
            ),
        ]);
        let p = Plan::new("fs", &pct, &[]);
        assert_eq!(
            p.command(
                "main",
                "fan",
                "set_speed",
                &args(&[("speed", Data::Number(35.0))]),
                &BTreeMap::new(),
                &pct
            )
            .unwrap(),
            vec![("fan_speed_percent".to_owned(), json!(35))]
        );
    }

    #[test]
    fn sensors() {
        let th = specs(&[
            (
                "va_temperature",
                "Integer",
                r#"{"unit":"℃","min":-200,"max":600,"scale":1,"step":1}"#,
                false,
            ),
            (
                "va_humidity",
                "Integer",
                r#"{"unit":"%","min":0,"max":100,"scale":0,"step":1}"#,
                false,
            ),
            (
                "battery_state",
                "Enum",
                r#"{"range":["low","middle","high"]}"#,
                false,
            ),
        ]);
        let p = Plan::new("wsdcg", &th, &[]);
        assert_eq!(p.kind, Some("climate_sensor"));
        let out = p.readings(
            &st(&[
                ("va_temperature", json!(215)),
                ("va_humidity", json!(48)),
                ("battery_state", json!("low")),
            ]),
            &th,
            None,
        );
        assert_eq!(find(&out, "main", "temperature"), &Data::Number(21.5));
        assert_eq!(find(&out, "main", "humidity"), &Data::Number(48.0));
        assert_eq!(find(&out, "main", "low"), &Data::Bool(true));
        // Only the codes that changed.
        assert_eq!(
            p.readings(
                &st(&[("va_temperature", json!(215)), ("va_humidity", json!(48))]),
                &th,
                Some(&["va_humidity".into()])
            )
            .len(),
            1
        );

        let door = specs(&[
            ("doorcontact_state", "Boolean", "{}", false),
            (
                "battery_percentage",
                "Integer",
                r#"{"unit":"%","min":0,"max":100,"scale":0,"step":1}"#,
                false,
            ),
        ]);
        let p = Plan::new("mcs", &door, &[]);
        let out = p.readings(
            &st(&[
                ("doorcontact_state", json!(true)),
                ("battery_percentage", json!(90)),
            ]),
            &door,
            None,
        );
        assert_eq!(find(&out, "main", "open"), &Data::Bool(true));
        assert_eq!(find(&out, "main", "level"), &Data::Number(90.0));

        let pir = specs(&[("pir", "Enum", r#"{"range":["pir","none"]}"#, false)]);
        let p = Plan::new("pir", &pir, &[]);
        assert_eq!(p.kind, Some("motion_sensor"));
        assert_eq!(
            find(
                &p.readings(&st(&[("pir", json!("pir"))]), &pir, None),
                "main",
                "occupied"
            ),
            &Data::Bool(true)
        );
        assert_eq!(
            find(
                &p.readings(&st(&[("pir", json!("none"))]), &pir, None),
                "main",
                "occupied"
            ),
            &Data::Bool(false)
        );

        let smoke = specs(&[(
            "smoke_sensor_status",
            "Enum",
            r#"{"range":["alarm","normal"]}"#,
            false,
        )]);
        let p = Plan::new("ywbj", &smoke, &[]);
        assert_eq!(
            find(
                &p.readings(&st(&[("smoke_sensor_status", json!("alarm"))]), &smoke, None),
                "main",
                "detected"
            ),
            &Data::Bool(true)
        );
        let smoke2 = specs(&[("smoke_sensor_state", "Enum", r#"{"range":["1","2"]}"#, false)]);
        let p = Plan::new("ywbj", &smoke2, &[]);
        assert_eq!(
            find(
                &p.readings(&st(&[("smoke_sensor_state", json!("2"))]), &smoke2, None),
                "main",
                "detected"
            ),
            &Data::Bool(false)
        );

        let leak = specs(&[(
            "watersensor_state",
            "Enum",
            r#"{"range":["alarm","normal"]}"#,
            false,
        )]);
        let p = Plan::new("sj", &leak, &[]);
        assert_eq!(p.kind, Some("leak_sensor"));
        assert_eq!(
            find(
                &p.readings(&st(&[("watersensor_state", json!("alarm"))]), &leak, None),
                "main",
                "leak"
            ),
            &Data::Bool(true)
        );

        // A category this module does not know, with nothing it can show.
        assert!(Plan::new("xyz", &specs(&[("foo", "Raw", "{}", true)]), &[]).is_empty());
        // A switch whose category is not known still gets its outputs.
        let p = Plan::new("xyz", &specs(&[("switch_1", "Boolean", "{}", true)]), &[]);
        assert_eq!((p.kind, p.parts.len()), (None, 1));
    }
}
