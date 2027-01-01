//! Zigbee2MQTT's own format (`docs/modules/mqtt.md#zigbee2mqtt-bridges`): a
//! bridge's retained `bridge/devices`, each device's `exposes` made into
//! parts and capabilities, its state messages into readings and events, and
//! commands into the JSON its `/set` topic takes.
//!
//! Every value is converted to the catalogue's stored unit as it is read and
//! back to the device's own scale for a command: brightness 0–254 to
//! percent, colour temperature in mireds to kelvin, a contact's `true`
//! (closed) to `open: false`, energy in kWh to watt-hours.

use std::collections::BTreeMap;

use homesm_base::{Color, Data};
use homesm_modkit::energy;
use homesm_protocol::{Limits, Part, PartCapability};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Parts a device has, at most; buttons of a remote, at most.
pub const MAX_PARTS: usize = 32;
const MAX_BUTTONS: usize = 16;

/// A device as `bridge/devices` lists it; only what this module uses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Z2mDevice {
    pub ieee_address: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    pub friendly_name: String,
    #[serde(default)]
    pub supported: Option<bool>,
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(default)]
    pub interview_completed: Option<bool>,
    #[serde(default)]
    pub definition: Option<Definition>,
    #[serde(default)]
    pub power_source: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub manufacturer: Option<String>,
    #[serde(default)]
    pub software_build_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Definition {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub exposes: Vec<Expose>,
}

/// One of a device's exposes: a generic one (binary, numeric, enum, text)
/// or a specific one (light, switch, cover, lock, climate, fan) with
/// features.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Expose {
    #[serde(rename = "type", default)]
    pub ty: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    /// Bits: 1 published in the state, 2 settable, 4 can be asked with `/get`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_on: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_off: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_toggle: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<Expose>>,
    /// `config` or `diagnostic` (Zigbee2MQTT 1.36 and later).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

impl Expose {
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }
    fn prop(&self) -> String {
        self.property.clone().unwrap_or_else(|| self.name().to_owned())
    }
    fn published(&self) -> bool {
        self.access.is_none_or(|a| a & 1 != 0)
    }
    fn settable(&self) -> bool {
        self.access.is_some_and(|a| a & 2 != 0)
    }
    fn gettable(&self) -> bool {
        self.access.is_some_and(|a| a & 4 != 0)
    }
    fn feature(&self, name: &str) -> Option<&Expose> {
        self.features.as_ref()?.iter().find(|f| f.name() == name)
    }
    fn options(&self) -> Vec<String> {
        self.values
            .as_ref()
            .map(|v| v.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    }
    fn title(&self) -> String {
        self.label.clone().unwrap_or_else(|| {
            let n = self.name().replace('_', " ");
            let mut c = n.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        })
    }
}

/// How a state property becomes a value, and a value a command's property.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum Conv {
    /// `value_on` is true; a contact's `true` (closed) is `open: false`.
    Binary {
        on: Value,
        off: Value,
        invert: bool,
    },
    /// A device range (brightness 0–254) to percent.
    Percent {
        min: f64,
        max: f64,
    },
    /// Mireds to kelvin.
    Mired,
    /// The colour, `{x, y}` or `{hue, saturation}`.
    Color,
    /// Into the stored unit: stored = raw × factor + offset.
    Scale {
        factor: f64,
        offset: f64,
    },
    /// The link quality, 0–255, as a percentage.
    Lqi,
    /// The device's words to the catalogue's, in order.
    Words {
        map: Vec<(String, String)>,
    },
    Text,
    /// `action`: each word an event of a button part.
    Action {
        map: Vec<(String, String, String, Option<u8>)>,
    },
}

/// One value of a part, from one state property.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bind {
    pub part: String,
    pub capability: String,
    pub value: String,
    pub property: String,
    pub conv: Conv,
    #[serde(default)]
    pub settable: bool,
    #[serde(default)]
    pub gettable: bool,
}

/// A device as this module serves it: its parts and how each value is read
/// and set. Kept with the device, so that it goes on working while its
/// bridge's list is missing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Plan {
    pub kind: Option<String>,
    pub parts: Vec<Part>,
    pub binds: Vec<Bind>,
    /// What could not be placed, by its name: told when the device is added.
    #[serde(default)]
    pub left_out: Vec<String>,
}

/// The catalogue's quantity value for a unit Zigbee2MQTT writes, and the
/// conversion to its stored unit: `(value, factor, offset)`.
pub fn unit_of(unit: &str) -> Option<(&'static str, f64, f64)> {
    Some(match unit {
        "" => ("number", 1.0, 0.0),
        "°C" | "C" => ("temperature", 1.0, 0.0),
        "°F" | "F" => ("temperature", 5.0 / 9.0, -160.0 / 9.0),
        "%" => ("ratio", 1.0, 0.0),
        "W" => ("power", 1.0, 0.0),
        "kW" => ("power", 1000.0, 0.0),
        "Wh" => ("energy_total", 1.0, 0.0),
        "kWh" => ("energy_total", 1000.0, 0.0),
        "V" => ("voltage", 1.0, 0.0),
        "mV" => ("voltage", 0.001, 0.0),
        "A" => ("current", 1.0, 0.0),
        "mA" => ("current", 0.001, 0.0),
        "Hz" => ("frequency", 1.0, 0.0),
        "lx" => ("illuminance", 1.0, 0.0),
        "ppm" => ("concentration", 1.0, 0.0),
        "ppb" => ("concentration", 0.001, 0.0),
        "µg/m³" | "μg/m³" | "ug/m3" => ("mass_concentration", 1.0, 0.0),
        "hPa" | "mbar" => ("pressure", 1.0, 0.0),
        "kPa" => ("pressure", 10.0, 0.0),
        "Pa" => ("pressure", 0.01, 0.0),
        "bar" => ("pressure", 1000.0, 0.0),
        "s" | "sec" => ("time", 1.0, 0.0),
        "ms" => ("time", 0.001, 0.0),
        "min" => ("time", 60.0, 0.0),
        "h" => ("time", 3600.0, 0.0),
        "mm" => ("length", 0.001, 0.0),
        "cm" => ("length", 0.01, 0.0),
        "m" => ("length", 1.0, 0.0),
        "km" => ("length", 1000.0, 0.0),
        "L" | "l" => ("volume", 1.0, 0.0),
        "m³" | "m3" => ("volume_total", 1000.0, 0.0),
        "L/min" => ("volume_flow", 1.0, 0.0),
        "L/h" | "l/h" => ("volume_flow", 1.0 / 60.0, 0.0),
        "m³/h" => ("volume_flow", 1000.0 / 60.0, 0.0),
        "kg" => ("mass", 1.0, 0.0),
        "g" => ("mass", 0.001, 0.0),
        "dB" | "dBA" => ("sound_level", 1.0, 0.0),
        "dBm" => ("signal", 1.0, 0.0),
        "W/m²" => ("irradiance", 1.0, 0.0),
        "°" => ("angle", 1.0, 0.0),
        _ => return None,
    })
}

/// A device's id within this module: `zigbee_` and its IEEE address in 16
/// lower-case hexadecimal digits.
pub fn device_id(ieee: &str) -> Option<String> {
    let hex = ieee.trim_start_matches("0x").to_ascii_lowercase();
    (hex.len() == 16 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("zigbee_{hex}"))
}

/// The IEEE address as HomeSM's `zigbee_ieee` identifier: `00:15:8d:…`.
pub fn ieee_identifier(ieee: &str) -> String {
    let hex = ieee.trim_start_matches("0x").to_ascii_lowercase();
    let pairs: Vec<&str> = (0..hex.len() / 2)
        .filter_map(|i| hex.get(2 * i..2 * i + 2))
        .collect();
    pairs.join(":")
}

/// A device that can be offered: not the coordinator, supported, enabled
/// and interviewed.
pub fn offerable(d: &Z2mDevice) -> bool {
    d.kind != "Coordinator"
        && d.supported != Some(false)
        && d.disabled != Some(true)
        && d.interview_completed != Some(false)
        && d.definition.is_some()
        && device_id(&d.ieee_address).is_some()
}

struct Builder {
    parts: BTreeMap<String, (Part, Vec<PartCapability>)>,
    order: Vec<String>,
    binds: Vec<Bind>,
    left_out: Vec<String>,
    kinds: Vec<&'static str>,
    /// The endpoints (none: empty) with a total of the energy produced of
    /// the whole, of which a phase's, a channel's or a tariff's is a share.
    produced: Vec<String>,
    /// Its meters' values of gas and water, by property ([`meters_of`]).
    meters: BTreeMap<String, MeterValue>,
}

/// A value of a meter of gas or water: its part, capability and value,
/// and the factor into the value's unit (litres, litres a minute).
#[derive(Debug, Clone)]
struct MeterValue {
    part: String,
    capability: &'static str,
    value: &'static str,
    factor: f64,
}

/// The meters of gas and water a device's exposes name, by the names
/// Zigbee2MQTT's published device pages give them, each a part of its own
/// (`gas`, `water`, `gas_2`… for a second of one kind): `gas` (a gas
/// counter's, a meter interface's) and `water_consumed` (a water meter's,
/// a valve's with a meter), numbers in a unit of volume, are the meter's
/// volume in litres; `flow` and `flow_rate` the flow of the device's one
/// meter, in litres a minute. A watering valve's `water_consumed` beside
/// GiEX's marks of its last watering (`irrigation_start_time`,
/// `last_irrigation_duration`) is that watering's, and a heat meter's,
/// beside its heat (`cumulative_heat`), the water through it: neither is a
/// water meter's, and they stay readings. A valve's total beside settings
/// of irrigation (FrankEver's FK-BV05) is a water meter's.
fn meters_of(def: &Definition) -> BTreeMap<String, MeterValue> {
    let numeric = |e: &&Expose| e.ty == "numeric" && e.published() && !e.settable();
    let unit = |e: &Expose| e.unit.clone().unwrap_or_default();
    let watering = def
        .exposes
        .iter()
        .any(|e| matches!(e.name(), "irrigation_start_time" | "last_irrigation_duration"));
    let heat = def
        .exposes
        .iter()
        .filter(numeric)
        .any(|e| e.name().contains("heat") && unit_of(&unit(e)).is_some_and(|u| u.0 == "energy_total"));
    let mut out = BTreeMap::new();
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for e in def.exposes.iter().filter(numeric) {
        let (base, capability) = match e.name() {
            "gas" => ("gas", "gas_meter"),
            "water_consumed" if !watering && !heat => ("water", "water_meter"),
            _ => continue,
        };
        let Some(factor) = energy::litres(&unit(e)) else {
            continue;
        };
        let n = count.entry(base).or_default();
        *n += 1;
        let part = if *n == 1 {
            base.to_owned()
        } else {
            format!("{base}_{n}")
        };
        out.insert(
            e.prop(),
            MeterValue {
                part,
                capability,
                value: "volume",
                factor,
            },
        );
    }
    // A flow is the one meter's.
    let one: Vec<&MeterValue> = out.values().collect();
    if let [m] = one[..] {
        let m = m.clone();
        for e in def.exposes.iter().filter(numeric) {
            if !matches!(e.name(), "flow" | "flow_rate") {
                continue;
            }
            if let Some(factor) = energy::litres_a_minute(&unit(e)) {
                out.insert(
                    e.prop(),
                    MeterValue {
                        value: "flow",
                        factor,
                        ..m.clone()
                    },
                );
            }
        }
    }
    out
}

/// Whether an expose is Zigbee2MQTT's energy out: `Some(true)` for the
/// whole's (`produced_energy`, `energy_produced`), `Some(false)` for a
/// phase's, a channel's or a tariff's (`energy_produced_a`,
/// `reverse_energy_b`, `produced_energy_tier_1`).
fn produced(name: &str) -> Option<bool> {
    match name {
        "produced_energy" | "energy_produced" => Some(true),
        n if ["produced_energy_", "energy_produced_", "reverse_energy_"]
            .iter()
            .any(|p| n.starts_with(p)) =>
        {
            Some(false)
        }
        _ => None,
    }
}

impl Builder {
    fn part_id(endpoint: Option<&str>, fallback: &str) -> String {
        match endpoint {
            Some(e) if e.starts_with(|c: char| c.is_ascii_digit()) => {
                homesm_base::ids::slug(&format!("output_{e}"), 24)
            }
            Some(e) if !e.is_empty() => homesm_base::ids::slug(e, 24),
            _ => fallback.to_owned(),
        }
    }

    fn cap(&mut self, part: &str, label: Option<String>, capability: &str) -> &mut PartCapability {
        if !self.parts.contains_key(part) {
            if self.parts.len() >= MAX_PARTS {
                // Past the limit everything goes on the first part.
                let first = self.order.first().cloned().unwrap_or_else(|| "main".into());
                return self.cap_on(&first, capability);
            }
            let p = Part::new(part.to_owned(), Vec::new()).label(label);
            self.parts.insert(part.to_owned(), (p, Vec::new()));
            self.order.push(part.to_owned());
        }
        self.cap_on(part, capability)
    }

    fn cap_on(&mut self, part: &str, capability: &str) -> &mut PartCapability {
        let entry = self
            .parts
            .entry(part.to_owned())
            .or_insert_with(|| (Part::new(part.to_owned(), Vec::new()), Vec::new()));
        let caps = &mut entry.1;
        let at = match caps.iter().position(|c| c.capability == capability) {
            Some(i) => i,
            None => {
                caps.push(PartCapability::new(capability));
                caps.len() - 1
            }
        };
        &mut caps[at]
    }

    #[allow(clippy::too_many_arguments)]
    fn bind(
        &mut self,
        part: &str,
        label: Option<String>,
        capability: &str,
        value: &str,
        optional: bool,
        e: &Expose,
        conv: Conv,
    ) {
        let c = self.cap(part, label, capability);
        if optional && !c.values.iter().any(|v| v == value) {
            c.values.push(value.to_owned());
        }
        self.binds.push(Bind {
            part: part.to_owned(),
            capability: capability.to_owned(),
            value: value.to_owned(),
            property: e.prop(),
            conv,
            settable: e.settable(),
            gettable: e.gettable(),
        });
    }

    fn limit(&mut self, part: &str, capability: &str, value: &str, l: Limits) {
        let c = self.cap_on(part, capability);
        c.limits.insert(value.to_owned(), l);
    }

    fn feature(&mut self, part: &str, capability: &str, feature: &str) {
        let c = self.cap_on(part, capability);
        if !c.features.iter().any(|f| f == feature) {
            c.features.push(feature.to_owned());
        }
    }
}

fn binary(e: &Expose, invert: bool) -> Conv {
    Conv::Binary {
        on: e.value_on.clone().unwrap_or(Value::Bool(true)),
        off: e.value_off.clone().unwrap_or(Value::Bool(false)),
        invert,
    }
}

fn words(pairs: &[(&str, &str)], device: &[String]) -> (Conv, Vec<String>) {
    let mut map = Vec::new();
    let mut options = Vec::new();
    for d in device {
        if let Some((_, ours)) = pairs.iter().find(|(z, _)| z == d) {
            map.push((d.clone(), (*ours).to_owned()));
            if !options.iter().any(|o| o == ours) {
                options.push((*ours).to_owned());
            }
        }
    }
    (Conv::Words { map }, options)
}

const SYSTEM_MODES: &[(&str, &str)] = &[
    ("off", "off"),
    ("heat", "heat"),
    ("cool", "cool"),
    ("auto", "auto"),
    ("heat_cool", "auto"),
    ("fan_only", "fan_only"),
    ("dry", "dry"),
];
const RUNNING_STATES: &[(&str, &str)] = &[
    ("idle", "idle"),
    ("heat", "heating"),
    ("cool", "cooling"),
    ("fan_only", "fan"),
];

/// The words a button's action ends with, and the event each is.
fn press(word: &str) -> Option<(&'static str, Option<u8>)> {
    Some(match word {
        "single" | "press" | "click" | "short" => ("pressed", None),
        "double" => ("multi_pressed", Some(2)),
        "triple" => ("multi_pressed", Some(3)),
        "quadruple" => ("multi_pressed", Some(4)),
        "hold" | "long" | "long_press" => ("long_pressed", None),
        "release" | "long_release" => ("released", None),
        _ => return None,
    })
}

/// An `action`'s words as buttons: `single`, `button_1_double`, `left_hold`;
/// a word that is no press (`on`, `brightness_move_up`) is a button of its
/// own, pressed when the word comes.
fn action(b: &mut Builder, e: &Expose) {
    let mut map = Vec::new();
    for w in e.options() {
        // `single`; `button_1_single`, `left_hold`; `single_left`; or a word
        // that is no press.
        let tail = w.rsplit_once('_').and_then(|(h, t)| press(t).map(|p| (h, p)));
        let head = w.split_once('_').and_then(|(h, t)| press(h).map(|p| (t, p)));
        let (button, (event, count)) = match (press(&w), tail, head) {
            (Some(p), _, _) => ("button".to_owned(), p),
            (None, Some((h, p)), _) => (h.trim_start_matches("button_").to_owned(), p),
            (None, None, Some((t, p))) => (t.to_owned(), p),
            (None, None, None) => (w.clone(), ("pressed", None)),
        };
        let part = if button == "button" {
            "button".to_owned()
        } else {
            homesm_base::ids::slug(&format!("button_{button}"), 32)
        };
        if !b.parts.contains_key(&part) && b.parts.len() > MAX_BUTTONS {
            b.left_out.push(format!("action {w}"));
            continue;
        }
        let label = (part != "button").then(|| button.replace('_', " "));
        b.cap(&part, label, "button");
        if count.is_some() {
            b.feature(&part, "button", "multi_press");
        }
        if event == "long_pressed" {
            b.feature(&part, "button", "long_press");
        }
        map.push((w.clone(), part, event.to_owned(), count));
    }
    if !map.is_empty() {
        b.binds.push(Bind {
            part: String::new(),
            capability: "button".into(),
            value: String::new(),
            property: e.prop(),
            conv: Conv::Action { map },
            settable: false,
            gettable: false,
        });
        b.kinds.push("remote");
    }
}

fn light_or_switch(b: &mut Builder, e: &Expose, light: bool) {
    let part = Builder::part_id(e.endpoint.as_deref(), "main");
    let label = e.endpoint.clone();
    let Some(state) = e.feature("state") else {
        b.left_out.push(e.ty.clone());
        return;
    };
    b.bind(
        &part,
        label.clone(),
        "onoff",
        "on",
        false,
        state,
        binary(state, false),
    );
    if let Some(bri) = e.feature("brightness") {
        let (min, max) = (bri.value_min.unwrap_or(0.0), bri.value_max.unwrap_or(254.0));
        b.bind(
            &part,
            label.clone(),
            "level",
            "level",
            false,
            bri,
            Conv::Percent { min, max },
        );
        b.feature(&part, "level", "transition");
    }
    if let Some(ct) = e.feature("color_temp") {
        b.bind(
            &part,
            label.clone(),
            "color_temperature",
            "kelvin",
            false,
            ct,
            Conv::Mired,
        );
        let mut l = Limits::new();
        if let (Some(lo), Some(hi)) = (ct.value_min, ct.value_max)
            && lo > 0.0
            && hi > lo
        {
            l.min = Some((1e6 / hi).round());
            l.max = Some((1e6 / lo).round());
            b.limit(&part, "color_temperature", "kelvin", l);
        }
    }
    if let Some(c) = e.feature("color_xy").or_else(|| e.feature("color_hs")) {
        b.bind(&part, label, "color", "color", false, c, Conv::Color);
    }
    b.kinds.push(if light { "light" } else { "switch" });
}

fn cover(b: &mut Builder, e: &Expose) {
    let part = Builder::part_id(e.endpoint.as_deref(), "main");
    let label = e.endpoint.clone();
    b.cap(&part, label.clone(), "window_covering");
    if let Some(state) = e.feature("state") {
        // The state property takes OPEN, CLOSE and STOP.
        b.binds.push(Bind {
            part: part.clone(),
            capability: "window_covering".into(),
            value: String::new(),
            property: state.prop(),
            conv: Conv::Text,
            settable: true,
            gettable: state.gettable(),
        });
    }
    if let Some(p) = e.feature("position") {
        b.bind(
            &part,
            label.clone(),
            "window_covering",
            "position",
            false,
            p,
            Conv::Scale {
                factor: 1.0,
                offset: 0.0,
            },
        );
        b.feature(&part, "window_covering", "position");
    }
    if let Some(t) = e.feature("tilt") {
        b.bind(
            &part,
            label,
            "window_covering",
            "tilt",
            true,
            t,
            Conv::Scale {
                factor: 1.0,
                offset: 0.0,
            },
        );
        b.feature(&part, "window_covering", "tilt");
    }
    b.kinds.push("blind");
}

fn lock(b: &mut Builder, e: &Expose) {
    let part = Builder::part_id(e.endpoint.as_deref(), "main");
    if let Some(state) = e.feature("state") {
        let on = state.value_on.clone().unwrap_or_else(|| json!("LOCK"));
        let off = state.value_off.clone().unwrap_or_else(|| json!("UNLOCK"));
        let map = vec![
            (on.as_str().unwrap_or("LOCK").to_owned(), "locked".to_owned()),
            (off.as_str().unwrap_or("UNLOCK").to_owned(), "unlocked".to_owned()),
        ];
        b.bind(
            &part,
            e.endpoint.clone(),
            "lock",
            "state",
            false,
            state,
            Conv::Words { map },
        );
        b.kinds.push("lock");
    }
}

fn climate(b: &mut Builder, e: &Expose) {
    let part = Builder::part_id(e.endpoint.as_deref(), "main");
    let label = e.endpoint.clone();
    let setpoint = e
        .feature("occupied_heating_setpoint")
        .or_else(|| e.feature("current_heating_setpoint"))
        .or_else(|| e.feature("occupied_cooling_setpoint"));
    if let Some(sp) = setpoint {
        b.bind(
            &part,
            label.clone(),
            "thermostat",
            "setpoint",
            false,
            sp,
            Conv::Scale {
                factor: 1.0,
                offset: 0.0,
            },
        );
        let mut l = Limits::new();
        l.min = sp.value_min;
        l.max = sp.value_max;
        b.limit(&part, "thermostat", "setpoint", l);
    }
    if let Some(m) = e.feature("system_mode") {
        let (conv, options) = words(SYSTEM_MODES, &m.options());
        if !options.is_empty() {
            b.bind(&part, label.clone(), "thermostat", "mode", false, m, conv);
            let mut l = Limits::new();
            l.options = Some(options);
            b.limit(&part, "thermostat", "mode", l);
        }
    }
    if let Some(r) = e.feature("running_state") {
        let (conv, _) = words(RUNNING_STATES, &r.options());
        b.bind(&part, label.clone(), "thermostat", "action", true, r, conv);
    }
    if let Some(t) = e.feature("local_temperature") {
        b.bind(
            &part,
            label,
            "temperature_measurement",
            "temperature",
            false,
            t,
            Conv::Scale {
                factor: 1.0,
                offset: 0.0,
            },
        );
    }
    let trv = e.feature("pi_heating_demand").is_some() || e.feature("position").is_some();
    b.kinds.push(if trv { "radiator_valve" } else { "thermostat" });
}

fn fan(b: &mut Builder, e: &Expose) {
    let part = Builder::part_id(e.endpoint.as_deref(), "main");
    if let Some(state) = e.feature("state") {
        b.bind(
            &part,
            e.endpoint.clone(),
            "onoff",
            "on",
            false,
            state,
            binary(state, false),
        );
    }
    if let Some(m) = e.feature("mode") {
        let options = m.options();
        let map = options.iter().map(|o| (o.clone(), o.clone())).collect();
        b.bind(
            &part,
            e.endpoint.clone(),
            "fan",
            "mode",
            false,
            m,
            Conv::Words { map },
        );
        let mut l = Limits::new();
        l.options = Some(options);
        b.limit(&part, "fan", "mode", l);
    }
    b.kinds.push("fan");
}

/// A generic expose with a name the catalogue has a capability for.
fn known(b: &mut Builder, e: &Expose) -> bool {
    if e.ty == "numeric"
        && let Some(m) = b.meters.get(&e.prop()).cloned()
    {
        b.bind(
            &m.part,
            Some(e.title()),
            m.capability,
            m.value,
            m.value == "flow",
            e,
            Conv::Scale {
                factor: m.factor,
                offset: 0.0,
            },
        );
        if let Some((p, _)) = b.parts.get_mut(&m.part) {
            p.kind = Some(m.capability.to_owned());
        }
        return true;
    }
    let part = Builder::part_id(e.endpoint.as_deref(), "main");
    let label = e.endpoint.clone();
    let same = || Conv::Scale {
        factor: 1.0,
        offset: 0.0,
    };
    match (e.ty.as_str(), e.name()) {
        ("binary", "contact") => {
            // Zigbee2MQTT says which value is open (`value_on`: false, as
            // `contact` is true while closed); without it, true is closed.
            let invert = e.value_on.is_none();
            b.bind(&part, label, "contact", "open", false, e, binary(e, invert));
            b.kinds.push("contact_sensor");
        }
        ("binary", "occupancy" | "presence") => {
            b.bind(&part, label, "occupancy", "occupied", false, e, binary(e, false));
            b.kinds.push("motion_sensor");
        }
        ("binary", "water_leak") => {
            b.bind(&part, label, "water_leak", "leak", false, e, binary(e, false));
            b.kinds.push("leak_sensor");
        }
        ("binary", "smoke") => {
            b.bind(&part, label, "smoke", "detected", false, e, binary(e, false));
            b.kinds.push("smoke_sensor");
        }
        ("binary", "carbon_monoxide") => {
            b.bind(
                &part,
                label,
                "carbon_monoxide",
                "detected",
                false,
                e,
                binary(e, false),
            );
        }
        ("binary", "battery_low") => b.bind(&part, label, "battery", "low", true, e, binary(e, false)),
        ("numeric", "temperature") => {
            let conv = match e.unit.as_deref() {
                Some("°F") => Conv::Scale {
                    factor: 5.0 / 9.0,
                    offset: -160.0 / 9.0,
                },
                _ => same(),
            };
            b.bind(
                &part,
                label,
                "temperature_measurement",
                "temperature",
                false,
                e,
                conv,
            );
            b.kinds.push("climate_sensor");
        }
        ("numeric", "humidity") => {
            b.bind(&part, label, "humidity_measurement", "humidity", false, e, same());
            b.kinds.push("climate_sensor");
        }
        ("numeric", "pressure") => b.bind(
            &part,
            label,
            "pressure_measurement",
            "pressure",
            false,
            e,
            unit_conv(e),
        ),
        ("numeric", "illuminance" | "illuminance_lux") if e.unit.as_deref().is_none_or(|u| u == "lx") => {
            b.bind(
                &part,
                label,
                "illuminance_measurement",
                "illuminance",
                false,
                e,
                same(),
            );
            b.kinds.push("light_sensor");
        }
        ("numeric", "co2") => b.bind(&part, label, "co2_measurement", "co2", false, e, same()),
        ("numeric", "pm25") => b.bind(&part, label, "pm25_measurement", "pm25", false, e, same()),
        ("numeric", "pm10") => b.bind(&part, label, "pm10_measurement", "pm10", false, e, same()),
        ("numeric", "power") => {
            b.bind(&part, label, "power_measurement", "power", false, e, unit_conv(e));
            b.kinds.push("plug");
        }
        ("numeric", "voltage") if e.unit.as_deref() == Some("V") => {
            b.bind(&part, label, "power_measurement", "voltage", true, e, same())
        }
        ("numeric", "voltage") => b.bind(&part, label, "battery", "voltage", true, e, unit_conv(e)),
        ("numeric", "current") => b.bind(
            &part,
            label,
            "power_measurement",
            "current",
            true,
            e,
            unit_conv(e),
        ),
        ("numeric", "energy") => b.bind(&part, label, "energy_meter", "imported", false, e, unit_conv(e)),
        // Energy out: the whole's on the part of the energy drawn (of its
        // endpoint); a share's, beside no whole, on a part of its own.
        ("numeric", n) if produced(n) == Some(true) => {
            b.bind(&part, label, "energy_meter", "exported", true, e, unit_conv(e))
        }
        ("numeric", n)
            if produced(n) == Some(false)
                && !b.produced.contains(&e.endpoint.clone().unwrap_or_default()) =>
        {
            let own = match e.endpoint.as_deref() {
                Some(ep) if !ep.is_empty() => homesm_base::ids::slug(&format!("{n}_{ep}"), 32),
                _ => homesm_base::ids::slug(n, 32),
            };
            if b.parts.len() >= MAX_PARTS {
                b.left_out.push(n.to_owned());
            } else {
                b.bind(
                    &own,
                    Some(e.title()),
                    "energy_meter",
                    "exported",
                    true,
                    e,
                    unit_conv(e),
                );
            }
        }
        ("numeric", "battery") => b.bind(&part, label, "battery", "level", false, e, same()),
        ("numeric", "linkquality") => b.bind(&part, label, "signal", "quality", true, e, Conv::Lqi),
        ("enum", "action") => action(b, e),
        _ => return false,
    }
    true
}

/// Into the stored unit of the expose's own unit (kWh to Wh, mV to V).
fn unit_conv(e: &Expose) -> Conv {
    let (_, factor, offset) = unit_of(e.unit.as_deref().unwrap_or_default()).unwrap_or(("number", 1.0, 0.0));
    Conv::Scale { factor, offset }
}

/// A generic expose with no capability of its own, reported only: a reading
/// part of its own, labelled with the expose's label.
fn reading(b: &mut Builder, e: &Expose) {
    if !e.published() || e.settable() || e.category.as_deref() == Some("config") {
        b.left_out.push(e.name().to_owned());
        return;
    }
    let (value, conv) = match e.ty.as_str() {
        "numeric" => match unit_of(e.unit.as_deref().unwrap_or_default()) {
            Some((v, factor, offset)) => {
                let v = if e.name().contains("total") {
                    match v {
                        "volume" => "volume_total",
                        "length" => "length_total",
                        "time" => "time_total",
                        "number" => "count_total",
                        v => v,
                    }
                } else {
                    v
                };
                (v, Conv::Scale { factor, offset })
            }
            None => {
                b.left_out.push(e.name().to_owned());
                return;
            }
        },
        "enum" | "text" => ("text", Conv::Text),
        _ => {
            b.left_out.push(e.name().to_owned());
            return;
        }
    };
    let part = match e.endpoint.as_deref() {
        Some(ep) if !ep.is_empty() => homesm_base::ids::slug(&format!("{}_{ep}", e.name()), 32),
        _ => homesm_base::ids::slug(e.name(), 32),
    };
    if b.parts.len() >= MAX_PARTS {
        b.left_out.push(e.name().to_owned());
        return;
    }
    b.bind(&part, Some(e.title()), "reading", value, true, e, conv);
}

/// Makes a device's exposes into its parts and binds.
pub fn plan(def: &Definition) -> Plan {
    let mut b = Builder {
        parts: BTreeMap::new(),
        order: Vec::new(),
        binds: Vec::new(),
        left_out: Vec::new(),
        kinds: Vec::new(),
        produced: def
            .exposes
            .iter()
            .filter(|e| e.ty == "numeric" && produced(e.name()) == Some(true))
            .map(|e| e.endpoint.clone().unwrap_or_default())
            .collect(),
        meters: meters_of(def),
    };
    for e in &def.exposes {
        match e.ty.as_str() {
            "light" => light_or_switch(&mut b, e, true),
            "switch" => light_or_switch(&mut b, e, false),
            "cover" => cover(&mut b, e),
            "lock" => lock(&mut b, e),
            "climate" => climate(&mut b, e),
            "fan" => fan(&mut b, e),
            "binary" | "numeric" | "enum" | "text" => {
                if !known(&mut b, e) {
                    reading(&mut b, e);
                }
            }
            _ => b.left_out.push(e.name.clone().unwrap_or_else(|| e.ty.clone())),
        }
    }
    let described = def.description.to_ascii_lowercase();
    // A device whose totals are all of one meter other than electricity's,
    // and that controls nothing, is that meter.
    let other = b.binds.iter().any(|x| x.capability == "energy_meter")
        || b.kinds.iter().any(|k| energy::control_kind(k));
    let mut meters: Vec<&str> = b.meters.values().map(|m| m.capability).collect();
    meters.sort_unstable();
    meters.dedup();
    let kind = if let [m] = meters[..]
        && !other
    {
        Some(m)
    } else if described.contains("plug") || described.contains("socket") {
        b.kinds
            .iter()
            .any(|k| *k == "switch" || *k == "plug")
            .then_some("plug")
    } else {
        None
    }
    .or_else(|| b.kinds.first().copied())
    .map(str::to_owned);
    let parts = b
        .order
        .iter()
        .filter_map(|id| b.parts.remove(id))
        .map(|(mut p, caps)| {
            p.capabilities = caps;
            p
        })
        .filter(|p| !p.capabilities.is_empty())
        .collect();
    Plan {
        kind,
        parts,
        binds: b.binds,
        left_out: b.left_out,
    }
}

/// A value as the device sent it, made into the catalogue's.
pub fn read(conv: &Conv, v: &Value) -> Option<Data> {
    Some(match conv {
        Conv::Binary { on, off, invert } => {
            let is = if v == on {
                true
            } else if v == off {
                false
            } else {
                return None;
            };
            Data::Bool(is != *invert)
        }
        Conv::Percent { min, max } => {
            let n = v.as_f64()?;
            if max <= min {
                return None;
            }
            Data::Number((((n - min) / (max - min)) * 100.0).clamp(0.0, 100.0))
        }
        Conv::Mired => {
            let m = v.as_f64()?;
            if m <= 0.0 {
                return None;
            }
            Data::Number((1e6 / m).round())
        }
        Conv::Color => {
            let x = v.get("x").and_then(Value::as_f64);
            let y = v.get("y").and_then(Value::as_f64);
            let h = v.get("hue").and_then(Value::as_f64);
            let s = v.get("saturation").and_then(Value::as_f64);
            let c = match (x, y, h, s) {
                (Some(x), Some(y), _, _) => Color {
                    xy: Some([x, y]),
                    hs: None,
                    rgb: None,
                },
                (_, _, Some(h), Some(s)) => Color {
                    xy: None,
                    hs: Some([h, s]),
                    rgb: None,
                },
                _ => return None,
            };
            Data::Color(c)
        }
        Conv::Scale { factor, offset } => Data::Number(v.as_f64()? * factor + offset),
        Conv::Lqi => Data::Number((v.as_f64()? / 255.0 * 100.0).clamp(0.0, 100.0).round()),
        Conv::Words { map } => {
            let s = v.as_str()?;
            Data::Text(map.iter().find(|(z, _)| z == s)?.1.clone())
        }
        Conv::Text => match v {
            Value::String(s) => Data::Text(s.chars().take(255).collect()),
            Value::Number(n) => Data::Text(n.to_string()),
            Value::Bool(b) => Data::Text(b.to_string()),
            _ => return None,
        },
        Conv::Action { .. } => return None,
    })
}

/// What a value of ours is on the device's side, for a command.
pub fn write(conv: &Conv, d: &Data) -> Option<Value> {
    Some(match conv {
        Conv::Binary { on, off, invert } => {
            let b = d.as_bool()? != *invert;
            if b { on.clone() } else { off.clone() }
        }
        Conv::Percent { min, max } => {
            json!((min + d.as_f64()?.clamp(0.0, 100.0) / 100.0 * (max - min)).round())
        }
        Conv::Mired => {
            let k = d.as_f64()?;
            if k <= 0.0 {
                return None;
            }
            json!((1e6 / k).round())
        }
        Conv::Color => match d {
            Data::Color(c) => {
                if let Some([x, y]) = c.xy {
                    json!({"x": x, "y": y})
                } else if let Some((r, g, b)) = c.rgb.as_ref().and_then(|_| c.to_rgb()) {
                    json!({"r": r, "g": g, "b": b})
                } else {
                    let (h, s) = c.to_hs()?;
                    json!({"hue": h, "saturation": s})
                }
            }
            _ => return None,
        },
        Conv::Scale { factor, offset } => {
            if *factor == 0.0 {
                return None;
            }
            json!((d.as_f64()? - offset) / factor)
        }
        Conv::Words { map } => {
            let s = d.as_str()?;
            Value::String(map.iter().find(|(_, ours)| ours == s)?.0.clone())
        }
        Conv::Text => Value::String(d.as_str()?.to_owned()),
        Conv::Lqi | Conv::Action { .. } => return None,
    })
}

/// A device's state message, or one property of it, read with its binds:
/// the readings and the events.
#[derive(Debug, PartialEq, Default)]
pub struct Seen {
    pub readings: Vec<(String, String, String, Data)>,
    pub events: Vec<(String, String, Option<u8>)>,
}

pub fn seen(binds: &[Bind], state: &Map<String, Value>) -> Seen {
    let mut out = Seen::default();
    for b in binds {
        let Some(v) = state.get(&b.property) else { continue };
        match &b.conv {
            Conv::Action { map } => {
                if let Some(s) = v.as_str()
                    && let Some((_, part, ev, n)) = map.iter().find(|(w, ..)| w == s)
                {
                    out.events.push((part.clone(), ev.clone(), *n));
                }
            }
            _ if b.value.is_empty() => {}
            conv => {
                if let Some(d) = read(conv, v) {
                    out.readings
                        .push((b.part.clone(), b.capability.clone(), b.value.clone(), d));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(json: &str) -> Definition {
        serde_json::from_str(json).unwrap()
    }

    const AQARA_TH: &str = r#"{"model":"WSDCGQ11LM","vendor":"Aqara","description":"Temperature and humidity sensor","exposes":[
        {"type":"numeric","name":"battery","property":"battery","access":1,"unit":"%","value_min":0,"value_max":100,"category":"diagnostic"},
        {"type":"numeric","name":"temperature","property":"temperature","access":1,"unit":"°C"},
        {"type":"numeric","name":"humidity","property":"humidity","access":1,"unit":"%"},
        {"type":"numeric","name":"pressure","property":"pressure","access":1,"unit":"hPa"},
        {"type":"numeric","name":"voltage","property":"voltage","access":1,"unit":"mV","category":"diagnostic"},
        {"type":"numeric","name":"linkquality","property":"linkquality","access":1,"unit":"lqi","value_min":0,"value_max":255}]}"#;

    const HUE_BULB: &str = r#"{"model":"9290012573A","vendor":"Philips","description":"Hue white and color ambiance E26/E27","exposes":[
        {"type":"light","features":[
          {"type":"binary","name":"state","property":"state","access":7,"value_on":"ON","value_off":"OFF","value_toggle":"TOGGLE"},
          {"type":"numeric","name":"brightness","property":"brightness","access":7,"value_min":0,"value_max":254},
          {"type":"numeric","name":"color_temp","property":"color_temp","access":7,"unit":"mired","value_min":150,"value_max":500},
          {"type":"composite","name":"color_xy","property":"color","access":7,"features":[
            {"type":"numeric","name":"x","property":"x","access":7},{"type":"numeric","name":"y","property":"y","access":7}]}]},
        {"type":"enum","name":"effect","property":"effect","access":2,"values":["blink","breathe"]},
        {"type":"numeric","name":"linkquality","property":"linkquality","access":1,"unit":"lqi"}]}"#;

    #[test]
    fn a_climate_sensor_becomes_its_measurements() {
        let p = plan(&def(AQARA_TH));
        assert_eq!(p.kind.as_deref(), Some("climate_sensor"));
        assert_eq!(p.parts.len(), 1);
        let caps: Vec<&str> = p.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(
            caps,
            [
                "battery",
                "temperature_measurement",
                "humidity_measurement",
                "pressure_measurement",
                "signal"
            ]
        );
        let state: Map<String, Value> =
            serde_json::from_str(r#"{"battery":91,"temperature":21.37,"humidity":48.1,"pressure":1012.4,"voltage":2985,"linkquality":102}"#).unwrap();
        let s = seen(&p.binds, &state);
        let get = |cap: &str, v: &str| {
            s.readings
                .iter()
                .find(|r| r.1 == cap && r.2 == v)
                .map(|r| r.3.clone())
        };
        assert_eq!(
            get("temperature_measurement", "temperature"),
            Some(Data::Number(21.37))
        );
        assert_eq!(
            get("battery", "voltage")
                .and_then(|d| d.as_f64())
                .map(|v| (v * 1000.0).round()),
            Some(2985.0)
        );
        assert_eq!(get("signal", "quality"), Some(Data::Number(40.0)));
    }

    #[test]
    fn a_colour_bulb_converts_both_ways() {
        let p = plan(&def(HUE_BULB));
        assert_eq!(p.kind.as_deref(), Some("light"));
        assert_eq!(p.left_out, ["effect"]);
        let ct = p.parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "color_temperature")
            .unwrap();
        assert_eq!(
            (ct.limits["kelvin"].min, ct.limits["kelvin"].max),
            (Some(2000.0), Some(6667.0))
        );
        let level = p.binds.iter().find(|b| b.capability == "level").unwrap();
        assert_eq!(
            read(&level.conv, &json!(127)),
            Some(Data::Number(127.0 / 254.0 * 100.0))
        );
        assert_eq!(write(&level.conv, &Data::Number(50.0)), Some(json!(127.0)));
        let mired = p
            .binds
            .iter()
            .find(|b| b.capability == "color_temperature")
            .unwrap();
        assert_eq!(read(&mired.conv, &json!(370)), Some(Data::Number(2703.0)));
        assert_eq!(write(&mired.conv, &Data::Number(2700.0)), Some(json!(370.0)));
        let on = p.binds.iter().find(|b| b.capability == "onoff").unwrap();
        assert_eq!(write(&on.conv, &Data::Bool(true)), Some(json!("ON")));
        let c = p.binds.iter().find(|b| b.capability == "color").unwrap();
        assert_eq!(c.property, "color");
        let Some(Data::Color(col)) = read(&c.conv, &json!({"x": 0.31, "y": 0.32})) else {
            panic!()
        };
        assert_eq!(col.xy, Some([0.31, 0.32]));
    }

    #[test]
    fn a_contact_is_open_when_not_in_contact() {
        let p = plan(&def(
            r#"{"model":"MCCGQ11LM","vendor":"Aqara","description":"Door and window sensor","exposes":[
            {"type":"binary","name":"contact","property":"contact","access":1,"value_on":false,"value_off":true}]}"#,
        ));
        assert_eq!(p.kind.as_deref(), Some("contact_sensor"));
        let b = &p.binds[0];
        // Zigbee2MQTT's contact: true while closed. Its expose says value_on false (open).
        assert_eq!(read(&b.conv, &json!(true)), Some(Data::Bool(false)));
        assert_eq!(read(&b.conv, &json!(false)), Some(Data::Bool(true)));
    }

    #[test]
    fn a_remote_is_buttons_with_their_presses() {
        let p = plan(&def(
            r#"{"model":"WXKG02LM","vendor":"Aqara","description":"Wireless remote switch (double rocker)","exposes":[
            {"type":"enum","name":"action","property":"action","access":1,"values":["single_left","double_left","hold_left","single_right","single_both"]},
            {"type":"enum","name":"action","property":"action","access":1,"values":["button_1_single","button_1_double","button_2_hold","on","brightness_move_up"]}]}"#,
        ));
        assert_eq!(p.kind.as_deref(), Some("remote"));
        let ids: Vec<&str> = p.parts.iter().map(|x| x.part.as_str()).collect();
        for id in [
            "button_left",
            "button_right",
            "button_both",
            "button_1",
            "button_2",
            "button_on",
        ] {
            assert!(ids.contains(&id), "{id} in {ids:?}");
        }
        let state: Map<String, Value> = serde_json::from_str(r#"{"action":"hold_left"}"#).unwrap();
        assert!(
            seen(&p.binds, &state)
                .events
                .contains(&("button_left".into(), "long_pressed".into(), None))
        );
        let state: Map<String, Value> = serde_json::from_str(r#"{"action":"button_1_double"}"#).unwrap();
        let s = seen(&p.binds, &state);
        assert!(
            s.events
                .contains(&("button_1".into(), "multi_pressed".into(), Some(2))),
            "{s:?}"
        );
        let state: Map<String, Value> = serde_json::from_str(r#"{"action":"brightness_move_up"}"#).unwrap();
        assert!(!seen(&p.binds, &state).events.is_empty());
    }

    #[test]
    fn a_radiator_valve_and_a_reading_without_a_capability() {
        let p = plan(&def(
            r#"{"model":"TS0601_thermostat","vendor":"Tuya","description":"Radiator valve with thermostat","exposes":[
            {"type":"climate","features":[
              {"type":"numeric","name":"current_heating_setpoint","property":"current_heating_setpoint","access":7,"unit":"°C","value_min":5,"value_max":30},
              {"type":"numeric","name":"local_temperature","property":"local_temperature","access":5,"unit":"°C"},
              {"type":"enum","name":"system_mode","property":"system_mode","access":7,"values":["heat","auto","off","sleep"]},
              {"type":"enum","name":"running_state","property":"running_state","access":5,"values":["idle","heat"]},
              {"type":"numeric","name":"position","property":"position","access":5,"unit":"%"}]},
            {"type":"numeric","name":"flow_temperature","property":"flow_temperature","access":1,"unit":"°C"},
            {"type":"numeric","name":"water_total","property":"water_total","access":1,"unit":"m³"},
            {"type":"numeric","name":"boost_time","property":"boost_time","access":7,"unit":"s"}]}"#,
        ));
        assert_eq!(p.kind.as_deref(), Some("radiator_valve"));
        let main = &p.parts[0];
        let th = main
            .capabilities
            .iter()
            .find(|c| c.capability == "thermostat")
            .unwrap();
        assert_eq!(
            th.limits["mode"].options.as_deref(),
            Some(&["heat".to_owned(), "auto".into(), "off".into()][..])
        );
        assert_eq!(th.limits["setpoint"].min, Some(5.0));
        let flow = p.parts.iter().find(|x| x.part == "flow_temperature").unwrap();
        assert_eq!(flow.label.as_deref(), Some("Flow temperature"));
        assert_eq!(flow.capabilities[0].values, ["temperature"]);
        let water = p.binds.iter().find(|b| b.property == "water_total").unwrap();
        assert_eq!(water.value, "volume_total");
        assert_eq!(read(&water.conv, &json!(1.5)), Some(Data::Number(1500.0)));
        assert!(
            p.left_out.contains(&"boost_time".to_owned()),
            "settable: a setting, left out"
        );
        let mode = p.binds.iter().find(|b| b.value == "mode").unwrap();
        assert_eq!(write(&mode.conv, &Data::Text("heat".into())), Some(json!("heat")));
    }

    #[test]
    fn energy_produced_is_exported_beside_the_energy_drawn() {
        // A meter with a bidirectional clamp, as Zigbee2MQTT lists it.
        let p = plan(&def(
            r#"{"model":"TS0601_bidirectional_energy_meter","vendor":"Tuya","description":"Bidirectional energy meter with 150A current clamp","exposes":[
            {"type":"numeric","name":"power","property":"power","access":1,"unit":"W"},
            {"type":"numeric","name":"energy","property":"energy","access":1,"unit":"kWh"},
            {"type":"numeric","name":"produced_energy","property":"produced_energy","access":1,"unit":"kWh"}]}"#,
        ));
        let state: Map<String, Value> =
            serde_json::from_str(r#"{"power":-420,"energy":12.5,"produced_energy":3.25}"#).unwrap();
        let s = seen(&p.binds, &state);
        let of = |value: &str| -> Vec<(&str, f64)> {
            s.readings
                .iter()
                .filter(|r| r.1 == "energy_meter" && r.2 == value)
                .map(|r| (r.0.as_str(), r.3.as_f64().unwrap()))
                .collect()
        };
        // What the core's `/energy` counts: the energy drawn, once; what
        // went out is the same part's other way.
        assert_eq!(of("imported"), [("main", 12_500.0)]);
        assert_eq!(of("exported"), [("main", 3250.0)]);
        let main = p.parts.iter().find(|x| x.part == "main").unwrap();
        let meter = main
            .capabilities
            .iter()
            .find(|c| c.capability == "energy_meter")
            .unwrap();
        assert_eq!(meter.values, ["exported"]);
        // The power as the device signs it.
        assert!(
            s.readings
                .iter()
                .any(|r| r.1 == "power_measurement" && r.3 == Data::Number(-420.0))
        );
        // Another maker's name for it: the same.
        let p = plan(&def(
            r#"{"model":"PC311-Z-TY","vendor":"Tuya","description":"Bidirectional energy meter","exposes":[
            {"type":"numeric","name":"energy","property":"energy","access":1,"unit":"kWh"},
            {"type":"numeric","name":"energy_produced","property":"energy_produced","access":1,"unit":"kWh"},
            {"type":"numeric","name":"energy_a","property":"energy_a","access":1,"unit":"kWh"},
            {"type":"numeric","name":"energy_produced_a","property":"energy_produced_a","access":1,"unit":"kWh"}]}"#,
        ));
        let out = p.binds.iter().find(|b| b.property == "energy_produced").unwrap();
        assert_eq!(
            (out.part.as_str(), out.capability.as_str(), out.value.as_str()),
            ("main", "energy_meter", "exported")
        );
        // A channel's share beside the whole's: a reading, as its energy
        // drawn is.
        for prop in ["energy_a", "energy_produced_a"] {
            let b = p.binds.iter().find(|b| b.property == prop).unwrap();
            assert_eq!(
                (b.capability.as_str(), b.value.as_str()),
                ("reading", "energy_total"),
                "{prop}"
            );
        }
    }

    #[test]
    fn energy_out_of_each_channel_with_no_whole_is_a_part_of_its_own() {
        // Two clamps, A and B, each with its energy produced and no total
        // of the whole.
        let p = plan(&def(
            r#"{"model":"PJ-1203A","vendor":"Tuya","description":"Bidirectional energy meter with 80A current clamp","exposes":[
            {"type":"numeric","name":"power_a","property":"power_a","access":1,"unit":"W"},
            {"type":"numeric","name":"energy_a","property":"energy_a","access":1,"unit":"kWh"},
            {"type":"numeric","name":"energy_b","property":"energy_b","access":1,"unit":"kWh"},
            {"type":"numeric","name":"energy_produced_a","property":"energy_produced_a","access":1,"unit":"kWh"},
            {"type":"numeric","name":"energy_produced_b","property":"energy_produced_b","access":1,"unit":"kWh"}]}"#,
        ));
        for (prop, part) in [
            ("energy_produced_a", "energy_produced_a"),
            ("energy_produced_b", "energy_produced_b"),
        ] {
            let b = p.binds.iter().find(|b| b.property == prop).unwrap();
            assert_eq!(
                (b.part.as_str(), b.capability.as_str(), b.value.as_str()),
                (part, "energy_meter", "exported"),
                "{prop}"
            );
            let x = p.parts.iter().find(|x| x.part == part).unwrap();
            assert_eq!(x.capabilities.len(), 1);
            assert_eq!(x.capabilities[0].values, ["exported"], "no imported is reported");
        }
        // Nothing of it is counted as the home's use.
        let state: Map<String, Value> = serde_json::from_str(
            r#"{"energy_a":1.0,"energy_b":2.0,"energy_produced_a":3.0,"energy_produced_b":4.0}"#,
        )
        .unwrap();
        assert!(
            seen(&p.binds, &state)
                .readings
                .iter()
                .all(|r| !(r.1 == "energy_meter" && r.2 == "imported"))
        );
        // A meter's tariffs of energy produced beside its total, and a
        // three-channel meter's reverse energy beside its total: readings.
        let p = plan(&def(
            r#"{"model":"EMIZB-151","vendor":"Frient","description":"Electricity meter interface","exposes":[
            {"type":"numeric","name":"energy","property":"energy","access":1,"unit":"kWh"},
            {"type":"numeric","name":"produced_energy","property":"produced_energy","access":1,"unit":"kWh"},
            {"type":"numeric","name":"produced_energy_tier_1","property":"produced_energy_tier_1","access":1,"unit":"kWh"},
            {"type":"numeric","name":"reverse_energy_a","property":"reverse_energy_a","access":1,"unit":"kWh"}]}"#,
        ));
        for prop in ["produced_energy_tier_1", "reverse_energy_a"] {
            let b = p.binds.iter().find(|b| b.property == prop).unwrap();
            assert_eq!(
                (b.capability.as_str(), b.value.as_str()),
                ("reading", "energy_total"),
                "{prop}"
            );
        }
    }

    #[test]
    fn ids_and_what_is_offered() {
        assert_eq!(
            device_id("0x00158D0001A2B3C4").as_deref(),
            Some("zigbee_00158d0001a2b3c4")
        );
        assert_eq!(device_id("0x0015"), None);
        assert_eq!(ieee_identifier("0x00158d0001a2b3c4"), "00:15:8d:00:01:a2:b3:c4");
        let d: Z2mDevice = serde_json::from_str(
            r#"{"ieee_address":"0x00124b0012345678","type":"Coordinator","friendly_name":"Coordinator"}"#,
        )
        .unwrap();
        assert!(!offerable(&d));
        assert_eq!(unit_of("°F").map(|u| (u.1 * 212.0 + u.2).round()), Some(100.0));
    }

    /// What each property of a state reaches: its part, capability, value
    /// and number.
    fn reached(p: &Plan, state: &str) -> Vec<(String, String, String, f64)> {
        let state: Map<String, Value> = serde_json::from_str(state).unwrap();
        seen(&p.binds, &state)
            .readings
            .into_iter()
            .map(|(part, cap, value, d)| (part, cap, value, (d.as_f64().unwrap() * 1e4).round() / 1e4))
            .collect()
    }

    fn at(part: &str, cap: &str, value: &str, n: f64) -> (String, String, String, f64) {
        (part.to_owned(), cap.to_owned(), value.to_owned(), n)
    }

    fn no_energy_meter(p: &Plan) {
        assert!(p.binds.iter().all(|b| b.capability != "energy_meter"));
    }

    /// A DIY gas counter as Zigbee2MQTT's page lists it: its `gas` in m³ is
    /// a gas meter's volume in litres on a part `gas`, the device a gas
    /// meter.
    #[test]
    fn a_gas_counter_is_a_gas_meter() {
        let p = plan(&def(
            r#"{"model":"MiCASAGasCounter","vendor":"Custom devices (DiY)","description":"Gas counter","exposes":[
            {"type":"numeric","name":"gas","property":"gas","access":5,"unit":"m³"},
            {"type":"numeric","name":"battery","property":"battery","access":5,"unit":"%","value_min":0,"value_max":100},
            {"type":"numeric","name":"voltage","property":"voltage","access":5,"unit":"mV"},
            {"type":"binary","name":"battery_low","property":"battery_low","access":1,"value_on":true,"value_off":false},
            {"type":"numeric","name":"gas_counter_set","property":"gas_counter_set","access":2,"value_min":0,"value_max":281474976710655}]}"#,
        ));
        assert_eq!(p.kind.as_deref(), Some("gas_meter"));
        let gas = p.parts.iter().find(|x| x.part == "gas").unwrap();
        assert_eq!(gas.kind.as_deref(), Some("gas_meter"));
        assert_eq!(gas.capabilities[0].capability, "gas_meter");
        assert_eq!(
            reached(&p, r#"{"gas":1234.567}"#),
            [at("gas", "gas_meter", "volume", 1_234_567.0)]
        );
        no_energy_meter(&p);
    }

    /// A water meter and a water valve with a meter, as Zigbee2MQTT's pages
    /// list them: `water_consumed` (m³ or L) the water meter's volume,
    /// `flow_rate` (m³/h or L/h) its flow; the month's, the day's and the
    /// water that ran back stay readings.
    #[test]
    fn a_water_meter_and_a_valve_with_a_meter() {
        let p = plan(&def(
            r#"{"model":"TS0601_water_meter","vendor":"Tuya","description":"Ultrasonic water meter","exposes":[
            {"type":"numeric","name":"water_consumed","property":"water_consumed","access":1,"unit":"m³"},
            {"type":"numeric","name":"month_consumption","property":"month_consumption","access":1,"unit":"m³"},
            {"type":"numeric","name":"daily_consumption","property":"daily_consumption","access":1,"unit":"m³"},
            {"type":"numeric","name":"flow_rate","property":"flow_rate","access":1,"unit":"m³/h"},
            {"type":"numeric","name":"reverse_water_consumed","property":"reverse_water_consumed","access":1,"unit":"m³"},
            {"type":"enum","name":"report_period","property":"report_period","access":2,"values":["1h","2h","24h"]},
            {"type":"text","name":"meter_id","property":"meter_id","access":1},
            {"type":"numeric","name":"temperature","property":"temperature","access":1,"unit":"°C"},
            {"type":"numeric","name":"voltage","property":"voltage","access":1,"unit":"mV"}]}"#,
        ));
        assert_eq!(p.kind.as_deref(), Some("water_meter"));
        let water = p.parts.iter().find(|x| x.part == "water").unwrap();
        assert_eq!(water.kind.as_deref(), Some("water_meter"));
        assert_eq!(water.capabilities[0].values, ["flow"]);
        assert_eq!(
            reached(&p, r#"{"water_consumed":12.345,"flow_rate":0.6}"#),
            [
                at("water", "water_meter", "volume", 12_345.0),
                at("water", "water_meter", "flow", 10.0)
            ]
        );
        for prop in ["month_consumption", "daily_consumption", "reverse_water_consumed"] {
            let b = p.binds.iter().find(|b| b.property == prop).unwrap();
            assert_eq!(b.capability, "reading", "{prop}");
        }
        no_energy_meter(&p);
        let p = plan(&def(
            r#"{"model":"TS0601_water_valve","vendor":"Tuya","description":"Water valve","exposes":[
            {"type":"switch","features":[{"type":"binary","name":"state","property":"state","access":2,"value_on":"ON","value_off":"OFF"}]},
            {"type":"numeric","name":"water_consumed","property":"water_consumed","access":1,"unit":"L"},
            {"type":"numeric","name":"flow_rate","property":"flow_rate","access":1,"unit":"L/h"},
            {"type":"numeric","name":"temperature","property":"temperature","access":1,"unit":"°C"}]}"#,
        ));
        // A valve with a meter is what it controls.
        assert_eq!(p.kind.as_deref(), Some("switch"));
        assert_eq!(
            reached(&p, r#"{"water_consumed":250.5,"flow_rate":90}"#),
            [
                at("water", "water_meter", "volume", 250.5),
                at("water", "water_meter", "flow", 1.5)
            ]
        );
    }

    /// The water of a watering valve's last watering and a heat meter's
    /// water are no water meter's: readings as before.
    #[test]
    fn a_watering_s_water_and_a_heat_meter_s_stay_readings() {
        for json in [
            r#"{"model":"GX02","vendor":"GIEX","description":"Water valve","exposes":[
            {"type":"binary","name":"state","property":"state","access":3,"value_on":"ON","value_off":"OFF"},
            {"type":"enum","name":"mode","property":"mode","access":3,"values":["duration","capacity"]},
            {"type":"text","name":"irrigation_start_time","property":"irrigation_start_time","access":1},
            {"type":"numeric","name":"water_consumed","property":"water_consumed","access":1,"unit":"L"},
            {"type":"numeric","name":"irrigation_target","property":"irrigation_target","access":3}]}"#,
            r#"{"model":"TS0601_heat_meter","vendor":"Tuya","description":"Heat meter","exposes":[
            {"type":"numeric","name":"water_consumed","property":"water_consumed","access":1,"unit":"m³"},
            {"type":"numeric","name":"cumulative_heat","property":"cumulative_heat","access":1,"unit":"kWh"},
            {"type":"numeric","name":"instantaneous_flow_rate","property":"instantaneous_flow_rate","access":1,"unit":"m³/h"},
            {"type":"numeric","name":"inlet_water_temperature","property":"inlet_water_temperature","access":1,"unit":"°C"}]}"#,
        ] {
            let p = plan(&def(json));
            let b = p.binds.iter().find(|b| b.property == "water_consumed").unwrap();
            assert_eq!(b.capability, "reading", "{json}");
            assert!(p.parts.iter().all(|x| x.part != "water"));
            no_energy_meter(&p);
        }
    }

    /// A meter interface with energy, gas and water: each a meter of its
    /// own, the energy on `main`, and the flow, which may be the gas's or
    /// the water's, a reading.
    #[test]
    fn energy_gas_and_water_of_one_interface() {
        let p = plan(&def(
            r#"{"model":"ZHEMI101","vendor":"Develco","description":"Energy meter interface","exposes":[
            {"type":"numeric","name":"energy","property":"energy","access":1,"unit":"kWh"},
            {"type":"numeric","name":"produced_energy","property":"produced_energy","access":1,"unit":"kWh"},
            {"type":"numeric","name":"power","property":"power","access":1,"unit":"W"},
            {"type":"numeric","name":"gas","property":"gas","access":1,"unit":"m³"},
            {"type":"numeric","name":"water_consumed","property":"water_consumed","access":1,"unit":"m³"},
            {"type":"numeric","name":"flow","property":"flow","access":1,"unit":"m³/h"}]}"#,
        ));
        assert_eq!(
            reached(&p, r#"{"energy":1.5,"gas":2.5,"water_consumed":3.5,"flow":1.2}"#),
            [
                at("main", "energy_meter", "imported", 1500.0),
                at("gas", "gas_meter", "volume", 2500.0),
                at("water", "water_meter", "volume", 3500.0),
                at("flow", "reading", "volume_flow", 20.0)
            ]
        );
        assert_ne!(p.kind.as_deref(), Some("gas_meter"));
        assert_ne!(p.kind.as_deref(), Some("water_meter"));
    }

    /// A watering valve with a flow meter (FrankEver's FK-BV05, as its page
    /// lists it): its `water_consumed` is its total, a water meter's, beside
    /// its settings of irrigation; GiEX's marks of its last watering alone
    /// make it a watering's.
    #[test]
    fn a_valve_s_total_water_is_a_meter_beside_settings_of_irrigation() {
        let p = plan(&def(
            r#"{"model":"FK-BV05","vendor":"FrankEver","description":"Zigbee smart water valve with flow meter and temperature sensor","exposes":[
            {"type":"switch","features":[{"type":"binary","name":"state","property":"state","access":2,"value_on":"ON","value_off":"OFF"}]},
            {"type":"numeric","name":"countdown","property":"countdown","access":3,"unit":"s"},
            {"type":"numeric","name":"water_temperature","property":"water_temperature","access":1,"unit":"°C"},
            {"type":"numeric","name":"water_consumed_last","property":"water_consumed_last","access":1,"unit":"L"},
            {"type":"numeric","name":"water_consumed","property":"water_consumed","access":1,"unit":"L"},
            {"type":"binary","name":"single_irrigation_switch","property":"single_irrigation_switch","access":3,"value_on":"ON","value_off":"OFF"},
            {"type":"numeric","name":"single_irrigation_set","property":"single_irrigation_set","access":3,"unit":"L"},
            {"type":"numeric","name":"day_irrigation_set","property":"day_irrigation_set","access":3,"unit":"L"}]}"#,
        ));
        assert_eq!(
            reached(&p, r#"{"water_consumed":512.5,"water_consumed_last":12}"#),
            [
                at("water_consumed_last", "reading", "volume", 12.0),
                at("water", "water_meter", "volume", 512.5)
            ]
        );
        assert_eq!(p.kind.as_deref(), Some("switch"));
        let gx02 = plan(&def(
            r#"{"model":"GX02","vendor":"GIEX","description":"Water valve","exposes":[
            {"type":"text","name":"irrigation_start_time","property":"irrigation_start_time","access":1},
            {"type":"text","name":"last_irrigation_duration","property":"last_irrigation_duration","access":1},
            {"type":"numeric","name":"water_consumed","property":"water_consumed","access":1,"unit":"L"}]}"#,
        ));
        let b = gx02
            .binds
            .iter()
            .find(|b| b.property == "water_consumed")
            .unwrap();
        assert_eq!(b.capability, "reading");
    }
}
