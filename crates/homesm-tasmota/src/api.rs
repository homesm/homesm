//! Tasmota as HomeSM sees it: what `Status 0` says, turned into a device
//! with parts and capabilities; the state (`State`, `tele/…/STATE`, a
//! command's answer) and the sensors (`Status 10`, `tele/…/SENSOR`) turned
//! into readings; commands into Tasmota's commands, with the state that
//! confirms each.

use std::collections::BTreeMap;

use homesm_base::{Color, Data};
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Limits, Part, PartCapability, RpcError, Versions, code,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Outputs a device has, at most (Tasmota numbers them 1 to 8 here).
pub const MAX_OUTPUTS: u8 = 8;
/// Sensors kept per device, at most.
pub const MAX_SENSORS: usize = 16;
/// Names and labels are cut to this many characters.
const MAX_LABEL: usize = 60;
/// A light's colour temperature, as Tasmota's `CT` range 153–500 mireds.
const CT_MIN: f64 = 153.0;
const CT_MAX: f64 = 500.0;
/// How far a reported state may be from a command's target and still
/// confirm it: level in percent, hue in degrees, saturation in percent,
/// colour temperature in kelvin.
const LEVEL_SLACK: f64 = 1.0;
const HUE_SLACK: f64 = 2.0;
const SAT_SLACK: f64 = 2.0;
const KELVIN_SLACK: f64 = 25.0;

fn cut(s: &str) -> String {
    s.chars().take(MAX_LABEL).collect()
}

/// Twelve lower-case hexadecimal digits from a MAC address in any form.
pub fn hex12(mac: &str) -> Option<String> {
    let mac: String = mac
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_ascii_lowercase();
    (mac.len() == 12).then_some(mac)
}

pub fn mac_colons(mac: &str) -> String {
    mac.as_bytes()
        .chunks(2)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

pub fn device_id(mac: &str) -> String {
    format!("tasmota_{mac}")
}

/// A name the person set, or nothing for Tasmota's own default
/// ("Tasmota", "Tasmota2").
fn own_name(v: &Value) -> Option<String> {
    let s = v.as_str()?.trim();
    let default = s
        .strip_prefix("Tasmota")
        .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()));
    (!s.is_empty() && !default).then(|| cut(s))
}

/// What a sensor measures, by the name of its field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quantity {
    Temperature,
    Humidity,
    Pressure,
    Illuminance,
    Co2,
    Pm25,
    Pm10,
}

impl Quantity {
    const ALL: [Quantity; 7] = [
        Quantity::Temperature,
        Quantity::Humidity,
        Quantity::Pressure,
        Quantity::Illuminance,
        Quantity::Co2,
        Quantity::Pm25,
        Quantity::Pm10,
    ];

    /// The field in Tasmota's sensor object.
    fn field(self) -> &'static str {
        match self {
            Quantity::Temperature => "Temperature",
            Quantity::Humidity => "Humidity",
            Quantity::Pressure => "Pressure",
            Quantity::Illuminance => "Illuminance",
            Quantity::Co2 => "CarbonDioxide",
            Quantity::Pm25 => "PM2.5",
            Quantity::Pm10 => "PM10",
        }
    }

    /// The capability and its value.
    fn capability(self) -> (&'static str, &'static str) {
        match self {
            Quantity::Temperature => ("temperature_measurement", "temperature"),
            Quantity::Humidity => ("humidity_measurement", "humidity"),
            Quantity::Pressure => ("pressure_measurement", "pressure"),
            Quantity::Illuminance => ("illuminance_measurement", "illuminance"),
            Quantity::Co2 => ("co2_measurement", "co2"),
            Quantity::Pm25 => ("pm25_measurement", "pm25"),
            Quantity::Pm10 => ("pm10_measurement", "pm10"),
        }
    }
}

/// A sensor of the device: its name in Tasmota's messages and what it
/// measures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sensor {
    /// `AM2301`, `DS18B20-1`, `BME280`.
    pub key: String,
    pub measures: Vec<Quantity>,
}

impl Sensor {
    /// Its part: `am2301`, `ds18b20_1`.
    pub fn part(&self) -> String {
        let mut p: String = self
            .key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        if !p.starts_with(|c: char| c.is_ascii_lowercase()) {
            p.insert_str(0, "sensor_");
        }
        p.chars().take(32).collect()
    }
}

/// A light: the number of its output, and its channels (1 a dimmer, 2 a
/// white light with a colour temperature, 3 colour, 4 colour and white, 5
/// colour and a white with a colour temperature).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Light {
    pub output: u8,
    pub channels: u8,
}

impl Light {
    fn colour(self) -> bool {
        self.channels >= 3
    }
    fn white(self) -> bool {
        self.channels == 2 || self.channels == 5
    }
}

/// What a device is and can do, kept so that it is described the same while
/// it cannot be reached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Its own name (`DeviceName`), unless Tasmota's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The chip, `ESP8266EX`, `ESP32-D0WD-V3`.
    #[serde(default)]
    pub hardware: String,
    /// The firmware's version, `14.2.0`.
    #[serde(default)]
    pub version: String,
    /// Its MQTT topic and the broker it uses.
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub mqtt_host: String,
    /// Its MQTT topics are Tasmota's default (`%prefix%/%topic%/`).
    #[serde(default)]
    pub default_topics: bool,
    /// Its outputs are named `POWER` (one) rather than `POWER1`.
    #[serde(default)]
    pub single: bool,
    /// The relays' numbers, 1 to 8, the light's left out.
    #[serde(default)]
    pub relays: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
    /// Each output's own name (`FriendlyName`), by its number.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<u8, String>,
    /// What its energy meter reports: `power`, `voltage`, `current`,
    /// `energy`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub energy: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sensors: Vec<Sensor>,
    /// It reports its Wi-Fi signal.
    #[serde(default)]
    pub signal: bool,
}

/// The number of an output from its key: 1 from `POWER` and `POWER1`.
fn output_of(key: &str) -> Option<u8> {
    let rest = key.strip_prefix("POWER")?;
    if rest.is_empty() {
        return Some(1);
    }
    rest.parse::<u8>().ok().filter(|n| (1..=MAX_OUTPUTS).contains(n))
}

impl Profile {
    /// From `Status 0` and the answer to `FullTopic`.
    pub fn build(status: &Value, full_topic: Option<&str>) -> Profile {
        let st = &status["Status"];
        let sts = &status["StatusSTS"];
        let sns = &status["StatusSNS"];
        let mut outputs: Vec<u8> = Vec::new();
        let mut single = false;
        if let Some(o) = sts.as_object() {
            for k in o.keys() {
                if let Some(n) = output_of(k) {
                    single |= k == "POWER";
                    if !outputs.contains(&n) {
                        outputs.push(n);
                    }
                }
            }
        }
        outputs.sort_unstable();
        // The light is the last output, when there is one.
        let light = if sts.get("Dimmer").is_some() && !outputs.is_empty() {
            let channels = sts["Channel"].as_array().map_or(1, |c| c.len().clamp(1, 5) as u8);
            outputs.last().map(|&output| Light { output, channels })
        } else {
            None
        };
        let relays = outputs
            .iter()
            .copied()
            .filter(|n| light.is_none_or(|l| l.output != *n))
            .collect();
        let mut labels = BTreeMap::new();
        for (i, n) in st["FriendlyName"].as_array().into_iter().flatten().enumerate() {
            if let (Some(name), Ok(i)) = (own_name(n), u8::try_from(i + 1)) {
                labels.insert(i, name);
            }
        }
        let mut energy = Vec::new();
        let e = &sns["ENERGY"];
        for (field, value) in [("Power", "power"), ("Voltage", "voltage"), ("Current", "current")] {
            if e.get(field).is_some_and(|v| v.is_number() || v.is_array()) {
                energy.push(value.to_owned());
            }
        }
        if e["Total"].is_number() {
            energy.push("energy".to_owned());
        }
        let mut sensors = Vec::new();
        if let Some(o) = sns.as_object() {
            for (key, v) in o {
                if sensors.len() >= MAX_SENSORS || key == "ENERGY" || !v.is_object() {
                    continue;
                }
                let measures: Vec<Quantity> = Quantity::ALL
                    .into_iter()
                    .filter(|q| v[q.field()].is_number())
                    .collect();
                if !measures.is_empty() {
                    sensors.push(Sensor {
                        key: cut(key),
                        measures,
                    });
                }
            }
        }
        let version = status["StatusFWR"]["Version"]
            .as_str()
            .map(|v| v.split('(').next().unwrap_or(v).trim().to_owned())
            .unwrap_or_default();
        Profile {
            name: own_name(&st["DeviceName"]),
            hardware: status["StatusFWR"]["Hardware"]
                .as_str()
                .map(cut)
                .unwrap_or_default(),
            version,
            topic: st["Topic"].as_str().map(cut).unwrap_or_default(),
            mqtt_host: status["StatusMQT"]["MqttHost"]
                .as_str()
                .map(cut)
                .unwrap_or_default(),
            default_topics: full_topic.is_some_and(|f| f.trim() == "%prefix%/%topic%/"),
            single,
            relays,
            light,
            labels,
            energy,
            sensors,
            signal: sts["Wifi"]["Signal"].is_number(),
        }
    }

    fn has_energy(&self, value: &str) -> bool {
        self.energy.iter().any(|v| v == value)
    }

    /// The energy meter belongs to the one relay (a plug) rather than to a
    /// part of its own.
    pub fn meter_on_relay(&self) -> bool {
        !self.energy.is_empty() && self.relays.len() == 1 && self.light.is_none()
    }

    /// The part an output is: `light`, or `relay_N`.
    pub fn output_part(&self, n: u8) -> String {
        match self.light {
            Some(l) if l.output == n => LIGHT.into(),
            _ => format!("relay_{n}"),
        }
    }

    /// The output behind a part.
    pub fn output_of_part(&self, part: &str) -> Option<u8> {
        if part == LIGHT {
            return self.light.map(|l| l.output);
        }
        let n = part.strip_prefix("relay_")?.parse::<u8>().ok()?;
        self.relays.contains(&n).then_some(n)
    }

    /// The device reads sensors or an energy meter.
    pub fn has_sensors(&self) -> bool {
        !self.energy.is_empty() || !self.sensors.is_empty()
    }
}

pub const LIGHT: &str = "light";
pub const ENERGY: &str = "energy";
pub const DEVICE: &str = "device";

fn kelvin_limits() -> Limits {
    Limits::range((1_000_000.0 / CT_MAX).round(), (1_000_000.0 / CT_MIN).round())
}

fn meters(p: &Profile, caps: &mut Vec<PartCapability>) {
    if p.has_energy("power") {
        let optional: Vec<&str> = ["voltage", "current"]
            .into_iter()
            .filter(|v| p.has_energy(v))
            .collect();
        caps.push(PartCapability::new("power_measurement").with_values(&optional));
    }
    if p.has_energy("energy") {
        caps.push(PartCapability::new("energy_meter"));
    }
}

/// The device as the protocol describes it.
pub fn describe(id: &str, mac: &str, p: &Profile, availability: Availability) -> Device {
    let mut parts = Vec::new();
    for &n in &p.relays {
        let mut caps = vec![PartCapability::new("onoff")];
        if p.meter_on_relay() {
            meters(p, &mut caps);
        }
        parts.push(
            Part::new(format!("relay_{n}"), caps)
                .kind("switch")
                .label(p.labels.get(&n).cloned()),
        );
    }
    if let Some(l) = p.light {
        let mut caps = vec![PartCapability::new("onoff"), PartCapability::new("level")];
        if l.colour() {
            caps.push(PartCapability::new("color"));
        }
        if l.white() {
            caps.push(PartCapability::new("color_temperature").with_limit("kelvin", kelvin_limits()));
        }
        parts.push(
            Part::new(LIGHT, caps)
                .kind("light")
                .label(p.labels.get(&l.output).cloned()),
        );
    }
    if !p.energy.is_empty() && !p.meter_on_relay() {
        let mut caps = Vec::new();
        meters(p, &mut caps);
        parts.push(Part::new(ENERGY, caps).kind("power_meter"));
    }
    for s in &p.sensors {
        parts.push(
            Part::new(
                s.part(),
                s.measures
                    .iter()
                    .map(|q| PartCapability::new(q.capability().0))
                    .collect(),
            )
            .label(s.key.clone()),
        );
    }
    // The device's own name labels its one output when that has no name of
    // its own.
    let outputs = p.relays.len() + usize::from(p.light.is_some());
    if let Some(name) = &p.name
        && outputs == 1
        && let Some(first) = parts.first_mut()
        && first.label.is_none()
    {
        first.label = Some(name.clone());
    }
    if p.signal {
        parts.push(Part::new(
            DEVICE,
            vec![PartCapability::new("signal").with_values(&["strength"])],
        ));
    }
    let mut kinds: Vec<&str> = parts.iter().filter_map(|x| x.kind.as_deref()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let kind = match kinds.as_slice() {
        [k] => Some((*k).to_owned()),
        _ => None,
    };
    Device::new(
        id,
        vec![Identifier::new("mac", mac_colons(mac))],
        availability,
        parts,
    )
    .model("Tasmota")
    .model_id((!p.hardware.is_empty()).then(|| p.hardware.clone()))
    .versions(Versions::new().software((!p.version.is_empty()).then(|| p.version.clone())))
    .kind(kind)
}

/// A reading: part, capability, value, data.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    pub part: String,
    pub capability: &'static str,
    pub value: &'static str,
    pub data: Data,
}

fn read(out: &mut Vec<Read>, part: &str, capability: &'static str, value: &'static str, data: Data) {
    out.push(Read {
        part: part.to_owned(),
        capability,
        value,
        data,
    });
}

/// `ON` and `OFF` as true and false.
pub fn on_off(v: &Value) -> Option<bool> {
    match v.as_str()?.trim().to_ascii_uppercase().as_str() {
        "ON" => Some(true),
        "OFF" => Some(false),
        _ => None,
    }
}

/// `"118,100,81"` as hue, saturation and brightness.
fn hsb(v: &Value) -> Option<[f64; 3]> {
    let mut it = v.as_str()?.split(',').map(|x| x.trim().parse::<f64>().ok());
    Some([it.next()??, it.next()??, it.next()??])
}

/// What a light is known to show, for confirming commands.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shown {
    pub on: BTreeMap<u8, bool>,
    pub dimmer: Option<f64>,
    pub hsb: Option<[f64; 3]>,
    pub ct: Option<f64>,
}

impl Shown {
    /// Takes what a state message reports.
    pub fn apply(&mut self, p: &Profile, v: &Value) {
        if let Some(o) = v.as_object() {
            for (k, x) in o {
                if let (Some(n), Some(on)) = (output_of(k), on_off(x)) {
                    self.on.insert(n, on);
                }
            }
        }
        if p.light.is_some() {
            if let Some(d) = v["Dimmer"].as_f64() {
                self.dimmer = Some(d);
            }
            if let Some(h) = hsb(&v["HSBColor"]) {
                self.hsb = Some(h);
            }
            if let Some(ct) = v["CT"].as_f64() {
                self.ct = Some(ct);
            }
        }
    }
}

/// The readings in a state message: `State`, `StatusSTS`, `tele/…/STATE`,
/// `stat/…/RESULT`, or a command's answer. Only what it holds is read.
pub fn state_readings(p: &Profile, v: &Value) -> Vec<Read> {
    let mut out = Vec::new();
    if let Some(o) = v.as_object() {
        for (k, x) in o {
            let Some(n) = output_of(k) else {
                continue;
            };
            let known = p.relays.contains(&n) || p.light.is_some_and(|l| l.output == n);
            if known && let Some(on) = on_off(x) {
                read(&mut out, &p.output_part(n), "onoff", "on", Data::Bool(on));
            }
        }
    }
    if let Some(l) = p.light {
        if let Some(d) = v["Dimmer"].as_f64() {
            read(
                &mut out,
                LIGHT,
                "level",
                "level",
                Data::Number(d.clamp(0.0, 100.0)),
            );
        }
        if l.colour()
            && let Some([h, s, _]) = hsb(&v["HSBColor"])
        {
            let c = Color {
                xy: None,
                hs: Some([h.clamp(0.0, 360.0), s.clamp(0.0, 100.0)]),
                rgb: None,
            };
            read(&mut out, LIGHT, "color", "color", Data::Color(c));
        }
        if l.white()
            && let Some(ct) = v["CT"].as_f64().filter(|m| *m > 0.0)
        {
            read(
                &mut out,
                LIGHT,
                "color_temperature",
                "kelvin",
                Data::Number((1_000_000.0 / ct).round()),
            );
        }
    }
    if p.signal
        && let Some(s) = v["Wifi"]["Signal"].as_f64()
    {
        read(&mut out, DEVICE, "signal", "strength", Data::Number(s.round()));
    }
    out
}

/// A number, or the sum of an array of numbers (one per channel).
fn sum(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Array(a) => a.iter().map(Value::as_f64).sum(),
        _ => None,
    }
}

fn first(v: &Value) -> Option<f64> {
    match v {
        Value::Array(a) => a.first().and_then(Value::as_f64),
        v => v.as_f64(),
    }
}

/// The readings in a sensor message: `StatusSNS`, `tele/…/SENSOR`.
pub fn sensor_readings(p: &Profile, v: &Value) -> Vec<Read> {
    let mut out = Vec::new();
    let e = &v["ENERGY"];
    if !p.energy.is_empty() && e.is_object() {
        let part = if p.meter_on_relay() {
            p.output_part(p.relays[0])
        } else {
            ENERGY.into()
        };
        if p.has_energy("power")
            && let Some(w) = sum(&e["Power"])
        {
            read(&mut out, &part, "power_measurement", "power", Data::Number(w));
        }
        if p.has_energy("voltage")
            && let Some(v) = first(&e["Voltage"])
        {
            read(&mut out, &part, "power_measurement", "voltage", Data::Number(v));
        }
        if p.has_energy("current")
            && let Some(a) = sum(&e["Current"])
        {
            read(&mut out, &part, "power_measurement", "current", Data::Number(a));
        }
        if p.has_energy("energy")
            && let Some(kwh) = e["Total"].as_f64()
        {
            read(
                &mut out,
                &part,
                "energy_meter",
                "imported",
                Data::Number(kwh * 1000.0),
            );
        }
    }
    let fahrenheit = v["TempUnit"].as_str() == Some("F");
    let mmhg = v["PressureUnit"].as_str() == Some("mmHg");
    for s in &p.sensors {
        let o = &v[s.key.as_str()];
        if !o.is_object() {
            continue;
        }
        let part = s.part();
        for q in &s.measures {
            let Some(x) = o[q.field()].as_f64() else {
                continue;
            };
            let x = match q {
                Quantity::Temperature if fahrenheit => (x - 32.0) * 5.0 / 9.0,
                Quantity::Pressure if mmhg => x * 1.333_224,
                _ => x,
            };
            let (cap, value) = q.capability();
            read(&mut out, &part, cap, value, Data::Number(x));
        }
    }
    out
}

/// The state that confirms a command.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Expect {
    pub output: Option<(u8, Option<bool>)>,
    pub dimmer: Option<f64>,
    pub hue_sat: Option<[f64; 2]>,
    pub kelvin: Option<f64>,
}

impl Expect {
    /// The state shows the target. An output toggled while its state was
    /// not known is confirmed by any report of it.
    pub fn met(&self, s: &Shown, reported: &[u8]) -> bool {
        let output = match self.output {
            None => true,
            Some((n, None)) => reported.contains(&n),
            Some((n, Some(on))) => s.on.get(&n) == Some(&on),
        };
        output
            && self
                .dimmer
                .is_none_or(|d| s.dimmer.is_some_and(|x| (x - d).abs() <= LEVEL_SLACK))
            && self.hue_sat.is_none_or(|[h, sat]| {
                s.hsb.is_some_and(|[x, y, _]| {
                    let dh = (x - h).abs() % 360.0;
                    dh.min(360.0 - dh) <= HUE_SLACK && (y - sat).abs() <= SAT_SLACK
                })
            })
            && self.kelvin.is_none_or(|k| {
                s.ct.is_some_and(|m| m > 0.0 && (1_000_000.0 / m - k).abs() <= KELVIN_SLACK)
            })
    }

    /// Plain words for the target: "on, level 25 %".
    pub fn words(&self) -> String {
        let mut out = Vec::new();
        match self.output {
            Some((_, Some(true))) => out.push("on".to_owned()),
            Some((_, Some(false))) => out.push("off".to_owned()),
            _ => {}
        }
        if let Some(d) = self.dimmer {
            out.push(format!("level {d} %"));
        }
        if let Some([h, s]) = self.hue_sat {
            out.push(format!("hue {h}°, saturation {s} %"));
        }
        if let Some(k) = self.kelvin {
            out.push(format!("{k} K"));
        }
        out.join(", ")
    }
}

/// A checked command as Tasmota takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The command line, `Power2 ON`.
    pub command: String,
    pub expect: Expect,
}

/// Tasmota's command for a command that passed the catalogue's checks.
pub fn plan(p: &Profile, s: &Shown, c: &CommandParams) -> Result<Plan, RpcError> {
    let unsupported = || {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("{} has no {}.{}", c.part, c.capability, c.command),
        )
    };
    let n = p.output_of_part(&c.part).ok_or_else(unsupported)?;
    let num = |k: &str| c.args.get(k).and_then(Data::as_f64);
    let mut expect = Expect::default();
    let command = match (c.capability.as_str(), c.command.as_str()) {
        ("onoff", "turn_on") => {
            expect.output = Some((n, Some(true)));
            format!("Power{n} ON")
        }
        ("onoff", "turn_off") => {
            expect.output = Some((n, Some(false)));
            format!("Power{n} OFF")
        }
        ("onoff", "toggle") => {
            expect.output = Some((n, s.on.get(&n).map(|o| !o)));
            format!("Power{n} TOGGLE")
        }
        ("level", "set_level") if c.part == LIGHT => {
            let level = num("level")
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set_level needs a level"))?
                .clamp(0.0, 100.0)
                .round();
            expect.dimmer = Some(level);
            format!("Dimmer {level}")
        }
        ("color", "set_color") if p.light.is_some_and(Light::colour) && c.part == LIGHT => {
            let (h, sat) = match c.args.get("color") {
                Some(Data::Color(col)) => col.to_hs(),
                _ => None,
            }
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "color is a colour"))?;
            let (h, sat) = (h.round(), sat.round());
            // The brightness stays as it is.
            let bri = s.dimmer.or(s.hsb.map(|x| x[2])).unwrap_or(100.0).round();
            expect.hue_sat = Some([h, sat]);
            format!("HSBColor {h},{sat},{bri}")
        }
        ("color_temperature", "set_color_temperature")
            if p.light.is_some_and(Light::white) && c.part == LIGHT =>
        {
            let k = num("kelvin").ok_or_else(|| {
                RpcError::new(code::INVALID_ARGUMENTS, "set_color_temperature needs kelvin")
            })?;
            let mireds = (1_000_000.0 / k).clamp(CT_MIN, CT_MAX).round();
            expect.kelvin = Some((1_000_000.0 / mireds).round());
            format!("CT {mireds}")
        }
        _ => return Err(unsupported()),
    };
    Ok(Plan { command, expect })
}

/// The outputs a state message reports.
pub fn reported_outputs(v: &Value) -> Vec<u8> {
    v.as_object()
        .map(|o| o.keys().filter_map(|k| output_of(k)).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::catalogue::Catalogue;
    use serde_json::json;

    const PLUG: &str = include_str!("../tests/fixtures/plug_pow.json");
    const BOARD: &str = include_str!("../tests/fixtures/two_relays_sensors.json");
    const BULB: &str = include_str!("../tests/fixtures/bulb_rgbcct.json");
    const DIMMER: &str = include_str!("../tests/fixtures/dimmer.json");
    const STRIP: &str = include_str!("../tests/fixtures/strip_rgb_fahrenheit.json");

    fn load(text: &str) -> (Profile, Value) {
        let v: Value = serde_json::from_str(text).unwrap();
        (Profile::build(&v, Some("%prefix%/%topic%/")), v)
    }

    fn check(d: &Device) {
        let cat = Catalogue::get();
        for part in &d.parts {
            assert!(
                part.part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                    && part.part.len() <= 32,
                "{}",
                part.part
            );
            if let Some(k) = &part.kind {
                assert!(cat.kind(k).is_some(), "{k}");
            }
            for pc in &part.capabilities {
                let cap = cat.capability(&pc.capability).unwrap();
                for v in &pc.values {
                    assert!(cap.value(v).unwrap().optional, "{}.{v}", pc.capability);
                }
                for (k, l) in &pc.limits {
                    let def = cap.value(k).unwrap();
                    assert!(l.min >= def.min && l.max <= def.max, "{k}");
                }
            }
        }
    }

    fn get(r: &[Read], part: &str, cap: &str, value: &str) -> Option<Data> {
        r.iter()
            .find(|x| x.part == part && x.capability == cap && x.value == value)
            .map(|x| x.data.clone())
    }

    fn cmd(part: &str, cap: &str, command: &str, args: Value) -> CommandParams {
        serde_json::from_value(json!({
            "op": "op_1", "device": "tasmota_x", "part": part, "capability": cap, "command": command,
            "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}
        }))
        .unwrap()
    }

    #[test]
    fn a_plug_with_an_energy_meter() {
        let (p, v) = load(PLUG);
        assert_eq!(p.relays, vec![1]);
        assert!(p.single && p.default_topics && p.meter_on_relay());
        assert_eq!(p.topic, "tasmota_1BBA5C");
        assert_eq!(p.version, "14.2.0");
        let d = describe("tasmota_cc50e31bba5c", "cc50e31bba5c", &p, Availability::Online);
        check(&d);
        assert_eq!(d.kind.as_deref(), Some("switch"));
        assert_eq!(d.identifiers[0].value, "cc:50:e3:1b:ba:5c");
        assert_eq!(d.parts[0].part, "relay_1");
        assert_eq!(d.parts[0].label.as_deref(), Some("Kettle"));
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, vec!["onoff", "power_measurement", "energy_meter"]);
        let r = state_readings(&p, &v["StatusSTS"]);
        assert_eq!(get(&r, "relay_1", "onoff", "on"), Some(Data::Bool(true)));
        assert_eq!(get(&r, DEVICE, "signal", "strength"), Some(Data::Number(-67.0)));
        let r = sensor_readings(&p, &v["StatusSNS"]);
        assert_eq!(
            get(&r, "relay_1", "power_measurement", "power"),
            Some(Data::Number(1835.0))
        );
        assert_eq!(
            get(&r, "relay_1", "energy_meter", "imported"),
            Some(Data::Number(6294.0))
        );
        assert_eq!(
            get(&r, "relay_1", "power_measurement", "current"),
            Some(Data::Number(8.07))
        );
    }

    #[test]
    fn two_relays_and_sensors() {
        let (p, v) = load(BOARD);
        assert_eq!(p.relays, vec![1, 2]);
        assert!(!p.single);
        let d = describe("tasmota_x", "a4cf12b3c4d5", &p, Availability::Online);
        check(&d);
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(
            parts,
            vec!["relay_1", "relay_2", "am2301", "ds18b20_1", "ds18b20_2", "device"]
        );
        assert_eq!(d.parts[1].label.as_deref(), Some("Pump"));
        assert_eq!(d.parts[0].label, None, "Tasmota's own default name is no name");
        let r = sensor_readings(&p, &v["StatusSNS"]);
        assert_eq!(
            get(&r, "am2301", "humidity_measurement", "humidity"),
            Some(Data::Number(58.2))
        );
        assert_eq!(
            get(&r, "ds18b20_2", "temperature_measurement", "temperature"),
            Some(Data::Number(13.3))
        );
        let r = state_readings(&p, &json!({"POWER2": "OFF"}));
        assert_eq!(r.len(), 1);
        assert_eq!(get(&r, "relay_2", "onoff", "on"), Some(Data::Bool(false)));
        let s = Shown::default();
        assert_eq!(
            plan(&p, &s, &cmd("relay_2", "onoff", "turn_on", json!({})))
                .unwrap()
                .command,
            "Power2 ON"
        );
        assert!(plan(&p, &s, &cmd("relay_3", "onoff", "turn_on", json!({}))).is_err());
    }

    #[test]
    fn a_bulb_with_colour_and_white() {
        let (p, v) = load(BULB);
        assert_eq!(
            p.light,
            Some(Light {
                output: 1,
                channels: 5
            })
        );
        assert!(p.relays.is_empty());
        let d = describe("tasmota_x", "a4cf12b3c4d5", &p, Availability::Online);
        check(&d);
        assert_eq!(d.kind.as_deref(), Some("light"));
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, vec!["onoff", "level", "color", "color_temperature"]);
        let ct = &d.parts[0].capabilities[3].limits["kelvin"];
        assert_eq!((ct.min, ct.max), (Some(2000.0), Some(6536.0)));
        let r = state_readings(&p, &v["StatusSTS"]);
        assert_eq!(get(&r, LIGHT, "level", "level"), Some(Data::Number(100.0)));
        assert_eq!(
            get(&r, LIGHT, "color_temperature", "kelvin"),
            Some(Data::Number(3610.0))
        );
        let mut s = Shown::default();
        s.apply(&p, &v["StatusSTS"]);
        let pl = plan(
            &p,
            &s,
            &cmd(
                LIGHT,
                "color_temperature",
                "set_color_temperature",
                json!({"kelvin": 2700}),
            ),
        )
        .unwrap();
        assert_eq!(pl.command, "CT 370");
        s.apply(&p, &json!({"POWER": "ON", "Dimmer": 100, "CT": 370}));
        assert!(pl.expect.met(&s, &[]));
        let pl = plan(
            &p,
            &s,
            &cmd(LIGHT, "color", "set_color", json!({"color": {"hs": [120, 100]}})),
        )
        .unwrap();
        assert_eq!(pl.command, "HSBColor 120,100,100");
        assert!(!pl.expect.met(&s, &[]));
        s.apply(&p, &json!({"HSBColor": "120,100,100"}));
        assert!(pl.expect.met(&s, &[]));
    }

    #[test]
    fn a_dimmer_and_its_commands() {
        let (p, v) = load(DIMMER);
        assert_eq!(
            p.light,
            Some(Light {
                output: 1,
                channels: 1
            })
        );
        let d = describe("tasmota_x", "a4cf12b3c4d5", &p, Availability::Online);
        check(&d);
        assert_eq!(
            d.parts[0].label.as_deref(),
            Some("Hall"),
            "its own name labels its one output"
        );
        let mut s = Shown::default();
        s.apply(&p, &v["StatusSTS"]);
        let pl = plan(&p, &s, &cmd(LIGHT, "level", "set_level", json!({"level": 42.4}))).unwrap();
        assert_eq!(pl.command, "Dimmer 42");
        assert_eq!(pl.expect.words(), "level 42 %");
        let t = plan(&p, &s, &cmd(LIGHT, "onoff", "toggle", json!({}))).unwrap();
        assert_eq!(t.command, "Power1 TOGGLE");
        assert_eq!(t.expect.output, Some((1, Some(true))), "it was off");
        assert!(
            plan(
                &p,
                &s,
                &cmd(LIGHT, "color", "set_color", json!({"color": {"hs": [1, 1]}}))
            )
            .is_err()
        );
    }

    #[test]
    fn fahrenheit_and_millimetres_of_mercury_are_converted() {
        let (p, v) = load(STRIP);
        assert_eq!(
            p.light,
            Some(Light {
                output: 2,
                channels: 3
            })
        );
        assert_eq!(p.relays, vec![1]);
        assert!(!p.meter_on_relay());
        let d = describe("tasmota_x", "a4cf12b3c4d5", &p, Availability::Online);
        check(&d);
        let r = sensor_readings(&p, &v["StatusSNS"]);
        let Some(Data::Number(t)) = get(&r, "bme280", "temperature_measurement", "temperature") else {
            panic!("{r:?}")
        };
        assert!((t - 21.5).abs() < 0.01, "{t}");
        let Some(Data::Number(hpa)) = get(&r, "bme280", "pressure_measurement", "pressure") else {
            panic!()
        };
        assert!((hpa - 1013.25).abs() < 0.1, "{hpa}");
        assert_eq!(
            get(&r, "bh1750", "illuminance_measurement", "illuminance"),
            Some(Data::Number(79.0))
        );
        assert_eq!(
            get(&r, "mhz19b", "co2_measurement", "co2"),
            Some(Data::Number(612.0))
        );
        // Two meters' channels add up.
        assert_eq!(
            get(&r, ENERGY, "power_measurement", "power"),
            Some(Data::Number(220.0))
        );
        let r = state_readings(&p, &v["StatusSTS"]);
        assert_eq!(get(&r, "light", "onoff", "on"), Some(Data::Bool(true)));
        assert!(
            matches!(get(&r, "light", "color", "color"), Some(Data::Color(c)) if c.hs == Some([118.0, 100.0]))
        );
    }

    #[test]
    fn a_profile_round_trips_through_its_file_form() {
        let (p, _) = load(BOARD);
        let back: Profile = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }
}
