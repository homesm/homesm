//! Shelly's RPC as HomeSM sees it: what `Shelly.GetDeviceInfo`,
//! `Shelly.GetConfig` and `Shelly.GetStatus` say, turned into a device with
//! parts and capabilities; status changes turned into readings; input
//! events into button events; commands into RPC calls, with the state that
//! confirms each.

use std::collections::{BTreeMap, BTreeSet};

use homesm_base::{Color, Data};
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Limits, Part, PartCapability, RpcError, Versions, code,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Components kept per device, at most (a Pro 4PM has nine of interest).
pub const MAX_COMPONENTS: usize = 64;
/// Names and labels are cut to this many characters.
const MAX_LABEL: usize = 60;
/// How far a reported state may be from a command's target and still
/// confirm it: brightness in percent, colour temperature in kelvin, colour
/// per channel.
const LEVEL_SLACK: f64 = 1.0;
const KELVIN_SLACK: f64 = 25.0;
const RGB_SLACK: i16 = 1;
/// Shelly's shortest transition, seconds.
const MIN_TRANSITION_S: f64 = 0.5;
/// The catalogue's colour temperature range, kelvin.
const KELVIN_MIN: f64 = 1000.0;
const KELVIN_MAX: f64 = 10_000.0;

fn cut(s: &str) -> String {
    s.chars().take(MAX_LABEL).collect()
}

/// Text that says something: trimmed, not empty, cut to length.
fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(cut)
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

/// `44:17:93:d6:97:18` from `441793d69718`.
pub fn mac_colons(mac: &str) -> String {
    mac.as_bytes()
        .chunks(2)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

/// The device id of a Shelly: stable, from its MAC address.
pub fn device_id(mac: &str) -> String {
    format!("shelly_{mac}")
}

/// A readable model name from Shelly's application name: `Plus 1PM` from
/// `Plus1PM`, `Plus Plug S` from `PlusPlugS`.
pub fn model_name(app: &str, model: &str) -> String {
    if app.is_empty() {
        return if model.is_empty() {
            "Shelly".into()
        } else {
            model.into()
        };
    }
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for c in app.chars() {
        if let Some(p) = prev
            && p.is_ascii_lowercase()
            && (c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            out.push(' ');
        }
        out.push(c);
        prev = Some(c);
    }
    out
}

/// What `Shelly.GetDeviceInfo` says about a device.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    /// Shelly's own id, such as `shellyplus1pm-441793d69718`.
    pub id: String,
    /// Twelve hexadecimal digits, lower case.
    pub mac: String,
    /// The model code, such as `SNSW-001P16EU`.
    pub model: String,
    /// The application, such as `Plus1PM`.
    pub app: String,
    pub ver: String,
    pub generation: u64,
    /// The device's own name, as set in the Shelly app.
    pub name: Option<String>,
    pub auth_en: bool,
    pub auth_domain: Option<String>,
}

impl Info {
    /// A device of the second generation or later; `None` for anything else.
    pub fn parse(v: &Value) -> Option<Info> {
        let generation = v["gen"].as_u64()?;
        if generation < 2 {
            return None;
        }
        let mac = hex12(v["mac"].as_str()?)?;
        Some(Info {
            id: text(&v["id"]).unwrap_or_else(|| format!("shelly-{mac}")),
            mac,
            model: text(&v["model"]).unwrap_or_default(),
            app: text(&v["app"]).unwrap_or_default(),
            ver: text(&v["ver"]).unwrap_or_default(),
            generation,
            name: text(&v["name"]),
            auth_en: v["auth_en"].as_bool().unwrap_or(false),
            auth_domain: text(&v["auth_domain"]),
        })
    }

    /// The realm a password is checked in: the device's own id.
    pub fn realm(&self) -> String {
        self.auth_domain.clone().unwrap_or_else(|| self.id.clone())
    }

    /// What a person calls it: its own name, or its model.
    pub fn title(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| model_name(&self.app, &self.model))
    }
}

/// The kinds of Shelly components this module maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompKind {
    Switch,
    Light,
    Rgb,
    Rgbw,
    Cct,
    /// A shutter or blind motor (a Plus 2PM or Pro 2PM in cover mode).
    Cover,
    Pm1,
    /// A three-phase energy meter (a Pro 3EM in its three-phase profile):
    /// the whole and each phase.
    Em,
    /// The energy totals of an `em`, by the same number.
    EmData,
    /// One channel of an energy meter (a Pro EM, a Pro 3EM in its
    /// one-phase profile).
    Em1,
    /// The energy totals of an `em1`, by the same number.
    Em1Data,
    /// An input set to `button`.
    Button,
    Temperature,
    Humidity,
    Illuminance,
    Smoke,
    Flood,
    /// A door or window sensor (first generation: Door/Window).
    Contact,
    DevicePower,
}

impl CompKind {
    /// The component type in Shelly's keys (`switch` in `switch:0`).
    pub fn type_name(self) -> &'static str {
        match self {
            CompKind::Switch => "switch",
            CompKind::Light => "light",
            CompKind::Rgb => "rgb",
            CompKind::Rgbw => "rgbw",
            CompKind::Cct => "cct",
            CompKind::Cover => "cover",
            CompKind::Pm1 => "pm1",
            CompKind::Em => "em",
            CompKind::EmData => "emdata",
            CompKind::Em1 => "em1",
            CompKind::Em1Data => "em1data",
            CompKind::Button => "input",
            CompKind::Temperature => "temperature",
            CompKind::Humidity => "humidity",
            CompKind::Illuminance => "illuminance",
            CompKind::Smoke => "smoke",
            CompKind::Flood => "flood",
            CompKind::Contact => "contact",
            CompKind::DevicePower => "devicepower",
        }
    }

    /// The prefix of its RPC methods, for those that take commands.
    fn method_prefix(self) -> Option<&'static str> {
        Some(match self {
            CompKind::Switch => "Switch",
            CompKind::Light => "Light",
            CompKind::Rgb => "RGB",
            CompKind::Rgbw => "RGBW",
            CompKind::Cct => "CCT",
            _ => return None,
        })
    }

    /// Switches something on and off.
    pub fn is_output(self) -> bool {
        self.method_prefix().is_some()
    }

    fn is_dimmable(self) -> bool {
        matches!(
            self,
            CompKind::Light | CompKind::Rgb | CompKind::Rgbw | CompKind::Cct
        )
    }

    fn is_metered(self) -> bool {
        self.is_output() || matches!(self, CompKind::Pm1 | CompKind::Cover)
    }

    /// Has a state that commands move it to: the outputs and covers.
    pub fn has_state(self) -> bool {
        self.is_output() || self == CompKind::Cover
    }

    /// Holds an energy meter's totals, which belong to the meter's parts.
    pub fn is_meter_data(self) -> bool {
        matches!(self, CompKind::EmData | CompKind::Em1Data)
    }
}

/// The phases of a three-phase meter, as Shelly's fields begin.
const PHASES: [&str; 3] = ["a", "b", "c"];

/// A field the device has: a number, or `null` while it cannot measure it.
fn present(st: &Value, field: &str) -> bool {
    st.get(field).is_some_and(|v| v.is_number() || v.is_null())
}

/// `("switch", 0)` from `switch:0`; a component without a number is 0.
pub fn split_key(key: &str) -> Option<(&str, u32)> {
    match key.split_once(':') {
        Some((ty, id)) => Some((ty, id.parse().ok()?)),
        None => Some((key, 0)),
    }
}

/// One component of a device, as kept between connections.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Comp {
    pub kind: CompKind,
    pub id: u32,
    /// Its own name, as set in the Shelly app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// What it reports beside its main state: `power`, `voltage`,
    /// `current`, `energy`, `returned` (the energy it returned); for a
    /// cover `position` (it is calibrated) and `tilt` (it has slats); for
    /// the battery `level` and `voltage`; for a three-phase meter and its
    /// totals also each phase's, as `a_power`, `b_voltage`, `c_energy`,
    /// `a_returned`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    /// The colour temperature range of a CCT light, kelvin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ct_range: Option<[f64; 2]>,
}

impl Comp {
    /// Shelly's key: `switch:0`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.type_name(), self.id)
    }

    /// The part it becomes: `switch_0`; the battery belongs to `device`,
    /// a meter's totals to the meter's part (`em_0`, `em1_0`).
    pub fn part(&self) -> String {
        match self.kind {
            CompKind::DevicePower => DEVICE_PART.into(),
            CompKind::EmData => format!("em_{}", self.id),
            CompKind::Em1Data => format!("em1_{}", self.id),
            k => format!("{}_{}", k.type_name(), self.id),
        }
    }

    fn has(&self, value: &str) -> bool {
        self.values.iter().any(|v| v == value)
    }
}

/// The part for what belongs to the whole device: its Wi-Fi signal and
/// its battery.
pub const DEVICE_PART: &str = "device";

/// What a device is and can do, kept so that it is described the same while
/// it cannot be reached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Shelly's own id (`shellyplus1pm-441793d69718`).
    #[serde(default)]
    pub shelly_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub ver: String,
    /// The device's own name, as set in the Shelly app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub components: Vec<Comp>,
    /// It reports its Wi-Fi signal.
    #[serde(default)]
    pub signal: bool,
}

impl Profile {
    /// From what the device says about itself, its configuration and its
    /// status.
    pub fn build(info: &Info, config: &Value, status: &Value) -> Profile {
        let mut comps = Vec::new();
        if let Some(obj) = status.as_object() {
            for (key, st) in obj {
                if comps.len() >= MAX_COMPONENTS {
                    break;
                }
                let Some((ty, id)) = split_key(key) else {
                    continue;
                };
                let cfg = &config[key.as_str()];
                let kind = match ty {
                    "switch" => CompKind::Switch,
                    "light" => CompKind::Light,
                    "rgb" => CompKind::Rgb,
                    "rgbw" => CompKind::Rgbw,
                    "cct" => CompKind::Cct,
                    "cover" => CompKind::Cover,
                    "pm1" => CompKind::Pm1,
                    "em" => CompKind::Em,
                    "emdata" => CompKind::EmData,
                    "em1" => CompKind::Em1,
                    "em1data" => CompKind::Em1Data,
                    "input" => {
                        if cfg["type"].as_str() == Some("button") && cfg["enable"].as_bool() != Some(false) {
                            CompKind::Button
                        } else {
                            continue;
                        }
                    }
                    "temperature" => CompKind::Temperature,
                    "humidity" => CompKind::Humidity,
                    "illuminance" => CompKind::Illuminance,
                    "smoke" => CompKind::Smoke,
                    "flood" => CompKind::Flood,
                    "devicepower" if id == 0 => CompKind::DevicePower,
                    _ => continue,
                };
                let mut values = Vec::new();
                if kind.is_metered() {
                    for (field, value) in [
                        ("apower", "power"),
                        ("voltage", "voltage"),
                        ("current", "current"),
                    ] {
                        if st[field].is_number() {
                            values.push(value.to_owned());
                        }
                    }
                    if st["aenergy"]["total"].is_number() {
                        values.push("energy".to_owned());
                    }
                    if st["ret_aenergy"]["total"].is_number() {
                        values.push("returned".to_owned());
                    }
                }
                // An energy meter's fields, and its totals': the energy
                // drawn and the energy returned.
                let fields: &[(&str, &str)] = match kind {
                    CompKind::Em => &[("total_act_power", "power")],
                    CompKind::EmData => &[("total_act", "energy"), ("total_act_ret", "returned")],
                    CompKind::Em1 => &[
                        ("act_power", "power"),
                        ("voltage", "voltage"),
                        ("current", "current"),
                    ],
                    CompKind::Em1Data => &[
                        ("total_act_energy", "energy"),
                        ("total_act_ret_energy", "returned"),
                    ],
                    _ => &[],
                };
                for (field, value) in fields {
                    if present(st, field) {
                        values.push((*value).to_owned());
                    }
                }
                let phase_fields: &[(&str, &str)] = match kind {
                    CompKind::Em => &[
                        ("act_power", "power"),
                        ("voltage", "voltage"),
                        ("current", "current"),
                    ],
                    CompKind::EmData => &[
                        ("total_act_energy", "energy"),
                        ("total_act_ret_energy", "returned"),
                    ],
                    _ => &[],
                };
                for ph in PHASES {
                    for (field, value) in phase_fields {
                        if present(st, &format!("{ph}_{field}")) {
                            values.push(format!("{ph}_{value}"));
                        }
                    }
                }
                if kind == CompKind::Cover {
                    // A cover knows its position once it is calibrated.
                    if st["pos_control"].as_bool() == Some(true) || st["current_pos"].is_number() {
                        values.push("position".to_owned());
                    }
                    if cfg["slat"]["enable"].as_bool() == Some(true) || st["slat_pos"].is_number() {
                        values.push("tilt".to_owned());
                    }
                }
                if kind == CompKind::DevicePower {
                    if st["battery"].get("percent").is_some() {
                        values.push("level".to_owned());
                    }
                    if st["battery"].get("V").is_some() {
                        values.push("voltage".to_owned());
                    }
                }
                let ct_range = match (kind, cfg["ct_range"].as_array()) {
                    (CompKind::Cct, Some(r)) if r.len() == 2 => match (r[0].as_f64(), r[1].as_f64()) {
                        (Some(lo), Some(hi)) if lo < hi => {
                            Some([lo.clamp(KELVIN_MIN, KELVIN_MAX), hi.clamp(KELVIN_MIN, KELVIN_MAX)])
                        }
                        _ => None,
                    },
                    _ => None,
                };
                comps.push(Comp {
                    kind,
                    id,
                    label: text(&cfg["name"]),
                    values,
                    ct_range,
                });
            }
        }
        // A meter's totals without the meter have no part to go to.
        let meters: Vec<(CompKind, u32)> = comps.iter().map(|c| (c.kind, c.id)).collect();
        comps.retain(|c| match c.kind {
            CompKind::EmData => meters.contains(&(CompKind::Em, c.id)),
            CompKind::Em1Data => meters.contains(&(CompKind::Em1, c.id)),
            _ => true,
        });
        comps.sort_by_key(|c| (c.kind, c.id));
        Profile {
            shelly_id: info.id.clone(),
            model: info.model.clone(),
            app: info.app.clone(),
            ver: info.ver.clone(),
            name: info
                .name
                .clone()
                .or_else(|| text(&config["sys"]["device"]["name"])),
            components: comps,
            signal: status["wifi"]["rssi"].is_number(),
        }
    }

    /// The component of a Shelly key (`switch:0`).
    pub fn comp(&self, key: &str) -> Option<&Comp> {
        let (ty, id) = split_key(key)?;
        self.components
            .iter()
            .find(|c| c.id == id && c.kind.type_name() == ty)
    }

    /// The component behind a part.
    pub fn comp_of_part(&self, part: &str) -> Option<&Comp> {
        self.components
            .iter()
            .find(|c| c.kind != CompKind::DevicePower && !c.kind.is_meter_data() && c.part() == part)
    }

    /// The totals of an energy meter: `emdata:N` of `em:N`, `em1data:N` of
    /// `em1:N`.
    pub fn data_of(&self, meter: &Comp) -> Option<&Comp> {
        let kind = match meter.kind {
            CompKind::Em => CompKind::EmData,
            CompKind::Em1 => CompKind::Em1Data,
            _ => return None,
        };
        self.components
            .iter()
            .find(|c| c.kind == kind && c.id == meter.id)
    }

    /// A plug, by its model: Plus Plug S, Plug S Gen3, Outdoor Plug and
    /// the others.
    pub fn is_plug(&self) -> bool {
        let model = self.model.to_ascii_uppercase();
        self.app.to_ascii_lowercase().contains("plug")
            || ["SNPL-", "S3PL-", "S4PL-"].iter().any(|p| model.starts_with(p))
    }

    /// A temperature and humidity sensor, by its model: Plus H&T, H&T Gen3,
    /// the first generation's H&T.
    pub fn is_ht(&self) -> bool {
        let app = self.app.to_ascii_lowercase();
        app == "plusht" || app.starts_with("htg") || self.model == "SHHT-1"
    }

    pub fn model_name(&self) -> String {
        model_name(&self.app, &self.model)
    }
}

fn metering(c: &Comp, caps: &mut Vec<PartCapability>) {
    if c.has("power") {
        let optional: Vec<&str> = ["voltage", "current"].into_iter().filter(|v| c.has(v)).collect();
        caps.push(PartCapability::new("power_measurement").with_values(&optional));
    }
    if c.has("energy") || c.has("returned") {
        caps.push(meter(c.has("returned")));
    }
}

/// An energy meter, with `exported` where the energy returned is read.
fn meter(returned: bool) -> PartCapability {
    let values: &[&str] = if returned { &["exported"] } else { &[] };
    PartCapability::new("energy_meter").with_values(values)
}

/// The device as the protocol describes it.
pub fn describe(id: &str, mac: &str, p: &Profile, availability: Availability) -> Device {
    let plug = p.is_plug();
    let mut parts = Vec::new();
    let mut device_caps = Vec::new();
    for c in &p.components {
        if c.kind.is_meter_data() {
            continue;
        }
        let mut caps = Vec::new();
        let mut phases = Vec::new();
        let kind = match c.kind {
            CompKind::Switch => Some(if plug { "plug" } else { "switch" }),
            CompKind::Light | CompKind::Rgb | CompKind::Rgbw | CompKind::Cct => Some("light"),
            // A cover with slats is a blind; Shelly says nothing more of
            // what it moves.
            CompKind::Cover => Some(if c.has("tilt") { "blind" } else { "shutter" }),
            CompKind::Pm1 | CompKind::Em | CompKind::Em1 => Some("power_meter"),
            CompKind::Smoke => Some("smoke_sensor"),
            CompKind::Flood => Some("leak_sensor"),
            CompKind::Contact => Some("contact_sensor"),
            _ => None,
        };
        if c.kind.is_output() {
            caps.push(PartCapability::new("onoff"));
        }
        if c.kind.is_dimmable() {
            caps.push(PartCapability::new("level").with_features(&["transition"]));
        }
        match c.kind {
            CompKind::Rgb | CompKind::Rgbw => caps.push(PartCapability::new("color")),
            CompKind::Cct => {
                let mut cap = PartCapability::new("color_temperature");
                if let Some([lo, hi]) = c.ct_range {
                    cap = cap.with_limit("kelvin", Limits::range(lo, hi));
                }
                caps.push(cap);
            }
            CompKind::Button => {
                caps.push(PartCapability::new("button").with_features(&["multi_press", "long_press"]))
            }
            CompKind::Temperature => caps.push(PartCapability::new("temperature_measurement")),
            CompKind::Humidity => caps.push(PartCapability::new("humidity_measurement")),
            CompKind::Illuminance => caps.push(PartCapability::new("illuminance_measurement")),
            CompKind::Cover => {
                let values: Vec<&str> = ["position", "tilt"]
                    .into_iter()
                    .filter(|v| c.has(v))
                    .chain(["moving"])
                    .collect();
                let features: Vec<&str> = ["position", "tilt"].into_iter().filter(|v| c.has(v)).collect();
                caps.push(
                    PartCapability::new("window_covering")
                        .with_values(&values)
                        .with_features(&features),
                );
            }
            CompKind::Smoke => caps.push(PartCapability::new("smoke")),
            CompKind::Flood => caps.push(PartCapability::new("water_leak")),
            CompKind::Contact => caps.push(PartCapability::new("contact")),
            CompKind::DevicePower => {
                let optional: Vec<&str> = ["level", "voltage"].into_iter().filter(|v| c.has(v)).collect();
                device_caps.push(PartCapability::new("battery").with_values(&optional));
                continue;
            }
            CompKind::Em | CompKind::Em1 => {
                let data = p.data_of(c);
                let counts = |v: &str| data.is_some_and(|d| d.has(v));
                metering(c, &mut caps);
                if counts("energy") || counts("returned") {
                    caps.push(meter(counts("returned")));
                }
                // Each phase its own part: its power, and its energy as a
                // reading, so that the whole is counted once; its energy
                // returned a reading of its own beside it.
                for ph in PHASES.into_iter().filter(|_| c.kind == CompKind::Em) {
                    let mut pc = Vec::new();
                    if c.has(&format!("{ph}_power")) {
                        let optional: Vec<&str> = ["voltage", "current"]
                            .into_iter()
                            .filter(|v| c.has(&format!("{ph}_{v}")))
                            .collect();
                        pc.push(PartCapability::new("power_measurement").with_values(&optional));
                    }
                    if counts(&format!("{ph}_energy")) {
                        pc.push(PartCapability::new("reading").with_values(&["energy_total"]));
                    }
                    let label = format!("Phase {}", ph.to_ascii_uppercase());
                    if !pc.is_empty() {
                        phases.push(Part::new(format!("{}_{ph}", c.part()), pc).label(label.clone()));
                    }
                    if counts(&format!("{ph}_returned")) {
                        phases.push(
                            Part::new(
                                format!("{}_{ph}_returned", c.part()),
                                vec![PartCapability::new("reading").with_values(&["energy_total"])],
                            )
                            .label(format!("{label} returned")),
                        );
                    }
                }
            }
            _ => {}
        }
        if c.kind.is_metered() {
            metering(c, &mut caps);
        }
        // A meter that reports neither power nor energy of the whole has no
        // part of its own, only its phases.
        if !(caps.is_empty() && matches!(c.kind, CompKind::Em | CompKind::Em1)) {
            parts.push(
                Part::new(c.part(), caps)
                    .kind(kind.map(str::to_owned))
                    .label(c.label.clone()),
            );
        }
        parts.extend(phases);
    }
    // The device's own name labels its one main part when no part has a
    // name of its own: a Plus 1PM called "Kitchen" is the kitchen's switch.
    let outputs = p.components.iter().filter(|c| c.kind.has_state()).count();
    let buttons = p.components.iter().any(|c| c.kind == CompKind::Button);
    if let Some(name) = &p.name
        && p.components.iter().all(|x| x.label.is_none())
        && (outputs == 1 || (outputs == 0 && !buttons))
        && let Some(first) = parts.first_mut()
    {
        first.label = Some(name.clone());
    }
    if p.signal {
        device_caps.push(PartCapability::new("signal").with_values(&["strength"]));
    }
    if !device_caps.is_empty() {
        parts.push(Part::new(DEVICE_PART, device_caps));
    }
    let kind = if plug {
        Some("plug".to_owned())
    } else if p.is_ht() {
        Some("climate_sensor".to_owned())
    } else {
        let kinds: BTreeSet<&str> = parts.iter().filter_map(|x| x.kind.as_deref()).collect();
        match (kinds.len(), kinds.first()) {
            (1, Some(k)) => Some((*k).to_owned()),
            _ => None,
        }
    };
    Device::new(
        id,
        vec![Identifier::new("mac", mac_colons(mac))],
        availability,
        parts,
    )
    .maker("Shelly")
    .model(p.model_name())
    .model_id((!p.model.is_empty()).then(|| p.model.clone()))
    .versions(Versions::new().software((!p.ver.is_empty()).then(|| p.ver.clone())))
    .kind(kind)
}

/// A reading found in a status: part, capability, value, data.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    pub part: String,
    pub capability: &'static str,
    pub value: &'static str,
    pub data: Data,
}

/// A number, or `Null` when the device says it has none; `None` when the
/// field is not there.
fn number(v: &Value, k: &str) -> Option<Data> {
    match v.get(k)? {
        Value::Number(n) => n.as_f64().map(Data::Number),
        Value::Null => Some(Data::Null),
        _ => None,
    }
}

fn rgb_of(v: &Value) -> Option<[u8; 3]> {
    let a = v.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let ch = |i: usize| a[i].as_f64().map(|f| f.round().clamp(0.0, 255.0) as u8);
    Some([ch(0)?, ch(1)?, ch(2)?])
}

/// What a component's readings need of its reports before, by its key:
/// the energy returned it last reported (`ret_aenergy`), which the device
/// also counts in its energy, and that energy (`aenergy`).
#[derive(Debug, Default)]
pub struct Held {
    returned: BTreeMap<String, f64>,
    energy: BTreeMap<String, f64>,
}

/// The readings in the reported part of a component's status, in the
/// catalogue's units, with nothing held from its reports before.
#[cfg(test)]
pub fn readings(c: &Comp, delta: &Value) -> Vec<Read> {
    readings_held(c, delta, &mut Held::default())
}

/// A switch's, a PM's, a cover's or a light's energy drawn: `aenergy`,
/// which counts what the device returned too, less `ret_aenergy`, the
/// energy it returned (this report's, else the last one `held`), sent when
/// either comes; `aenergy` as it is where the device reports no energy
/// returned, and where it is below the energy returned (its `aenergy`
/// started again alone, which the core takes as a reset) until
/// `ret_aenergy` starts again too, so it is never below zero. Watt-hours
/// to three decimals, as the device counts them.
fn drawn_of(c: &Comp, delta: &Value, held: &mut Held) -> Option<Data> {
    let key = c.key();
    let fresh = match number(&delta["ret_aenergy"], "total") {
        Some(Data::Number(r)) => {
            held.returned.insert(key.clone(), r);
            true
        }
        _ => false,
    };
    let a = match number(&delta["aenergy"], "total") {
        Some(Data::Number(a)) => {
            held.energy.insert(key.clone(), a);
            a
        }
        Some(d) => return Some(d),
        // The energy returned alone: the energy drawn again, from the
        // `aenergy` held.
        None if fresh && c.has("returned") => held.energy.get(&key).copied()?,
        None => return None,
    };
    Some(Data::Number(match held.returned.get(&key) {
        Some(r) if c.has("returned") && a >= *r => ((a - r) * 1000.0).round() / 1000.0,
        _ => a,
    }))
}

/// The readings in the reported part of a component's status, in the
/// catalogue's units. Only what the device reported is read; `held` keeps
/// what a reading needs of the reports before ([`Held`]).
pub fn readings_held(c: &Comp, delta: &Value, held: &mut Held) -> Vec<Read> {
    let mut out = Vec::new();
    let part = c.part();
    // A three-phase meter's readings of each phase, on the phase's part.
    let mut phased = Vec::new();
    let mut of_phase = |ph: &str, capability: &'static str, value: &'static str, data: Data| {
        phased.push(Read {
            part: format!("{part}_{ph}"),
            capability,
            value,
            data,
        });
    };
    let mut push = |capability: &'static str, value: &'static str, data: Data| {
        out.push(Read {
            part: part.clone(),
            capability,
            value,
            data,
        });
    };
    if c.kind.is_output()
        && let Some(on) = delta["output"].as_bool()
    {
        push("onoff", "on", Data::Bool(on));
    }
    if c.kind.is_dimmable()
        && let Some(b) = delta["brightness"].as_f64()
    {
        push("level", "level", Data::Number(b.clamp(0.0, 100.0)));
    }
    if matches!(c.kind, CompKind::Rgb | CompKind::Rgbw)
        && let Some([r, g, b]) = rgb_of(&delta["rgb"])
    {
        push("color", "color", Data::Color(Color::rgb(r, g, b)));
    }
    if c.kind == CompKind::Cct
        && let Some(k) = delta["ct"].as_f64()
    {
        push("color_temperature", "kelvin", Data::Number(k.round()));
    }
    if c.kind.is_metered() {
        if c.has("power")
            && let Some(d) = number(delta, "apower")
        {
            push("power_measurement", "power", d);
        }
        if c.has("voltage")
            && let Some(d) = number(delta, "voltage")
        {
            push("power_measurement", "voltage", d);
        }
        if c.has("current")
            && let Some(d) = number(delta, "current")
        {
            push("power_measurement", "current", d);
        }
        if c.has("returned")
            && let Some(d) =
                number(&delta["ret_aenergy"], "total").or_else(|| number(delta, "total_returned"))
        {
            push("energy_meter", "exported", d);
        }
        if c.has("energy")
            && let Some(d) = drawn_of(c, delta, held)
        {
            push("energy_meter", "imported", d);
        }
    }
    match c.kind {
        CompKind::Temperature => {
            if let Some(d) = number(delta, "tC") {
                push("temperature_measurement", "temperature", d);
            }
        }
        CompKind::Humidity => {
            if let Some(d) = number(delta, "rh") {
                push("humidity_measurement", "humidity", d);
            }
        }
        CompKind::Illuminance => {
            if let Some(d) = number(delta, "lux") {
                push("illuminance_measurement", "illuminance", d);
            }
        }
        CompKind::Cover => {
            if c.has("position")
                && let Some(d) = number(delta, "current_pos")
            {
                push("window_covering", "position", clamp_percent(d));
            }
            if c.has("tilt")
                && let Some(d) = number(delta, "slat_pos")
            {
                push("window_covering", "tilt", clamp_percent(d));
            }
            if let Some(m) = delta["state"].as_str().and_then(moving) {
                push("window_covering", "moving", Data::Text(m.into()));
            }
        }
        CompKind::Smoke => {
            if let Some(a) = delta["alarm"].as_bool() {
                push("smoke", "detected", Data::Bool(a));
            }
        }
        CompKind::Flood => {
            let unplugged = delta["errors"]
                .as_array()
                .is_some_and(|e| e.iter().any(|x| x == "cable_unplugged"));
            if unplugged {
                push("water_leak", "leak", Data::Null);
            } else if let Some(a) = delta["alarm"].as_bool() {
                push("water_leak", "leak", Data::Bool(a));
            }
        }
        CompKind::Contact => match delta.get("open") {
            Some(Value::Bool(o)) => push("contact", "open", Data::Bool(*o)),
            Some(Value::Null) => push("contact", "open", Data::Null),
            _ => {}
        },
        CompKind::DevicePower => {
            let battery = &delta["battery"];
            if c.has("level")
                && let Some(d) = number(battery, "percent")
            {
                push("battery", "level", d);
            }
            if c.has("voltage")
                && let Some(d) = number(battery, "V")
            {
                push("battery", "voltage", d);
            }
        }
        CompKind::Em => {
            if c.has("power")
                && let Some(d) = number(delta, "total_act_power")
            {
                push("power_measurement", "power", d);
            }
            for ph in PHASES {
                for (field, value) in [
                    ("act_power", "power"),
                    ("voltage", "voltage"),
                    ("current", "current"),
                ] {
                    if c.has(&format!("{ph}_{value}"))
                        && let Some(d) = number(delta, &format!("{ph}_{field}"))
                    {
                        of_phase(ph, "power_measurement", value, d);
                    }
                }
            }
        }
        CompKind::EmData => {
            if c.has("energy")
                && let Some(d) = number(delta, "total_act")
            {
                push("energy_meter", "imported", d);
            }
            if c.has("returned")
                && let Some(d) = number(delta, "total_act_ret")
            {
                push("energy_meter", "exported", d);
            }
            for ph in PHASES {
                if c.has(&format!("{ph}_energy"))
                    && let Some(d) = number(delta, &format!("{ph}_total_act_energy"))
                {
                    of_phase(ph, "reading", "energy_total", d);
                }
                if c.has(&format!("{ph}_returned"))
                    && let Some(d) = number(delta, &format!("{ph}_total_act_ret_energy"))
                {
                    of_phase(&format!("{ph}_returned"), "reading", "energy_total", d);
                }
            }
        }
        CompKind::Em1 => {
            for (field, value) in [
                ("act_power", "power"),
                ("voltage", "voltage"),
                ("current", "current"),
            ] {
                if c.has(value)
                    && let Some(d) = number(delta, field)
                {
                    push("power_measurement", value, d);
                }
            }
        }
        CompKind::Em1Data => {
            if c.has("energy")
                && let Some(d) = number(delta, "total_act_energy")
            {
                push("energy_meter", "imported", d);
            }
            if c.has("returned")
                && let Some(d) = number(delta, "total_act_ret_energy")
            {
                push("energy_meter", "exported", d);
            }
        }
        _ => {}
    }
    out.extend(phased);
    out
}

fn clamp_percent(d: Data) -> Data {
    match d {
        Data::Number(n) => Data::Number(n.clamp(0.0, 100.0)),
        other => other,
    }
}

/// A cover's `state` as the catalogue's `moving`; none while it calibrates.
fn moving(state: &str) -> Option<&'static str> {
    match state {
        "opening" => Some("opening"),
        "closing" => Some("closing"),
        "open" | "closed" | "stopped" => Some("stopped"),
        _ => None,
    }
}

/// The Wi-Fi signal in the reported part of the `wifi` status.
pub fn signal(delta: &Value) -> Option<Data> {
    delta["rssi"].as_f64().map(|r| Data::Number(r.round()))
}

/// What an output component or a cover is known to show, and where a light
/// is fading to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutState {
    pub output: Option<bool>,
    pub brightness: Option<f64>,
    pub rgb: Option<[u8; 3]>,
    pub ct: Option<f64>,
    pub target: Option<Box<OutState>>,
    /// A cover's `state`: open, closed, opening, closing, stopped.
    pub cover: Option<String>,
    /// A cover's `current_pos`, `target_pos` and `slat_pos`, percent.
    pub pos: Option<f64>,
    pub target_pos: Option<f64>,
    pub slat: Option<f64>,
}

impl OutState {
    /// Takes what a status reports.
    pub fn apply(&mut self, delta: &Value) {
        if let Some(b) = delta["output"].as_bool() {
            self.output = Some(b);
        }
        if let Some(b) = delta["brightness"].as_f64() {
            self.brightness = Some(b);
        }
        if let Some(rgb) = rgb_of(&delta["rgb"]) {
            self.rgb = Some(rgb);
        }
        if let Some(k) = delta["ct"].as_f64() {
            self.ct = Some(k);
        }
        if let Some(s) = delta["state"].as_str() {
            self.cover = Some(s.chars().take(16).collect());
        }
        // A position that goes `null` is no longer known.
        if let Some(v) = delta.get("current_pos") {
            self.pos = v.as_f64();
        }
        if let Some(v) = delta.get("target_pos") {
            self.target_pos = v.as_f64();
        }
        if let Some(v) = delta.get("slat_pos") {
            self.slat = v.as_f64();
        }
        match delta.get("transition") {
            Some(Value::Null) => self.target = None,
            Some(t) if t.is_object() => {
                let mut to = OutState::default();
                to.apply(&t["target"]);
                self.target = Some(Box::new(to));
            }
            _ => {}
        }
    }

    /// Where a transition ends, with what it does not change.
    fn fading_to(&self) -> Option<OutState> {
        let t = self.target.as_deref()?;
        Some(OutState {
            output: t.output.or(self.output),
            brightness: t.brightness.or(self.brightness),
            rgb: t.rgb.or(self.rgb),
            ct: t.ct.or(self.ct),
            target: None,
            cover: self.cover.clone(),
            pos: self.pos,
            target_pos: self.target_pos,
            slat: self.slat,
        })
    }

    fn cover_moving(&self) -> bool {
        matches!(self.cover.as_deref(), Some("opening" | "closing"))
    }
}

/// Where a command sends a cover.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CoverGoal {
    Open,
    Close,
    Stop,
    Position(f64),
    Tilt(f64),
}

impl CoverGoal {
    /// The cover is there, and has stopped.
    fn reached(self, s: &OutState) -> bool {
        let moving = s.cover_moving();
        let near = |v: Option<f64>, to: f64| v.is_some_and(|x| (x - to).abs() <= LEVEL_SLACK);
        match self {
            CoverGoal::Open => s.cover.as_deref() == Some("open") || (!moving && near(s.pos, 100.0)),
            CoverGoal::Close => s.cover.as_deref() == Some("closed") || (!moving && near(s.pos, 0.0)),
            CoverGoal::Stop => s.cover.is_some() && !moving && s.cover.as_deref() != Some("calibrating"),
            CoverGoal::Position(p) => !moving && near(s.pos, p),
            CoverGoal::Tilt(t) => !moving && near(s.slat, t),
        }
    }

    /// The cover is on its way there.
    fn approaching(self, s: &OutState) -> bool {
        match self {
            CoverGoal::Open => s.cover.as_deref() == Some("opening"),
            CoverGoal::Close => s.cover.as_deref() == Some("closing"),
            CoverGoal::Position(p) => {
                s.cover_moving() && s.target_pos.is_some_and(|x| (x - p).abs() <= LEVEL_SLACK)
            }
            CoverGoal::Tilt(_) => s.cover_moving(),
            CoverGoal::Stop => false,
        }
    }

    fn words(self) -> String {
        match self {
            CoverGoal::Open => "open".into(),
            CoverGoal::Close => "closed".into(),
            CoverGoal::Stop => "stopped".into(),
            CoverGoal::Position(p) => format!("position {p} %"),
            CoverGoal::Tilt(t) => format!("slats at {t} %"),
        }
    }

    fn on_the_way(self) -> String {
        match self {
            CoverGoal::Open => "opening".into(),
            CoverGoal::Close => "closing".into(),
            CoverGoal::Stop => "stopping".into(),
            CoverGoal::Position(p) => format!("moving to {p} %"),
            CoverGoal::Tilt(t) => format!("tilting its slats to {t} %"),
        }
    }
}

/// The state that confirms a command.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Expect {
    pub output: Option<bool>,
    pub brightness: Option<f64>,
    pub rgb: Option<[u8; 3]>,
    pub ct: Option<f64>,
    pub cover: Option<CoverGoal>,
}

impl Expect {
    pub fn is_empty(&self) -> bool {
        self == &Expect::default()
    }

    /// What the device says it is doing on the way to the target, when it
    /// is on its way (a cover moving): "moving to 30 %".
    pub fn on_the_way(&self, s: &OutState) -> Option<String> {
        let g = self.cover?;
        g.approaching(s).then(|| g.on_the_way())
    }

    fn matches(&self, s: &OutState) -> bool {
        self.cover.is_none_or(|g| g.reached(s))
            && self.output.is_none_or(|o| s.output == Some(o))
            && self
                .brightness
                .is_none_or(|b| s.brightness.is_some_and(|x| (x - b).abs() <= LEVEL_SLACK))
            && self.rgb.is_none_or(|[r, g, b]| {
                s.rgb.is_some_and(|[x, y, z]| {
                    (x as i16 - r as i16).abs() <= RGB_SLACK
                        && (y as i16 - g as i16).abs() <= RGB_SLACK
                        && (z as i16 - b as i16).abs() <= RGB_SLACK
                })
            })
            && self
                .ct
                .is_none_or(|k| s.ct.is_some_and(|x| (x - k).abs() <= KELVIN_SLACK))
    }

    /// `Some(false)` when the state shows the target, `Some(true)` when the
    /// device is fading to it, `None` otherwise.
    pub fn met(&self, s: &OutState) -> Option<bool> {
        if self.matches(s) {
            Some(false)
        } else if s.fading_to().is_some_and(|t| self.matches(&t)) {
            Some(true)
        } else {
            None
        }
    }

    /// Plain words for the target: "on, level 25 %".
    pub fn words(&self) -> String {
        let mut out = Vec::new();
        match self.output {
            Some(true) => out.push("on".to_owned()),
            Some(false) => out.push("off".to_owned()),
            None => {}
        }
        if let Some(b) = self.brightness {
            out.push(format!("level {b} %"));
        }
        if let Some([r, g, b]) = self.rgb {
            out.push(format!("colour #{r:02x}{g:02x}{b:02x}"));
        }
        if let Some(k) = self.ct {
            out.push(format!("{k} K"));
        }
        if let Some(g) = self.cover {
            out.push(g.words());
        }
        out.join(", ")
    }
}

/// A cover's command: `Cover.Open`, `Cover.Close`, `Cover.Stop`, and
/// `Cover.GoToPosition` with `pos` or `slat_pos`.
fn plan_cover(c: &Comp, p: &CommandParams) -> Result<Plan, RpcError> {
    let percent = |k: &str| {
        p.args
            .get(k)
            .and_then(Data::as_f64)
            .map(|v| v.clamp(0.0, 100.0).round())
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, format!("{} needs {k}", p.command)))
    };
    let (method, params, goal) = match (p.capability.as_str(), p.command.as_str()) {
        ("window_covering", "open") => ("Cover.Open", json!({"id": c.id}), CoverGoal::Open),
        ("window_covering", "close") => ("Cover.Close", json!({"id": c.id}), CoverGoal::Close),
        ("window_covering", "stop") => ("Cover.Stop", json!({"id": c.id}), CoverGoal::Stop),
        ("window_covering", "set_position") => {
            if !c.has("position") {
                return Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the cover is not calibrated, so it knows no positions",
                ));
            }
            let pos = percent("position")?;
            (
                "Cover.GoToPosition",
                json!({"id": c.id, "pos": pos as u64}),
                CoverGoal::Position(pos),
            )
        }
        ("window_covering", "set_tilt") => {
            if !c.has("tilt") {
                return Err(RpcError::new(code::UNSUPPORTED_COMMAND, "the cover has no slats"));
            }
            let tilt = percent("tilt")?;
            (
                "Cover.GoToPosition",
                json!({"id": c.id, "slat_pos": tilt as u64}),
                CoverGoal::Tilt(tilt),
            )
        }
        (cap, cmd) => {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("{} has no {cap}.{cmd}", c.part()),
            ));
        }
    };
    Ok(Plan {
        method: method.into(),
        params,
        expect: Expect {
            cover: Some(goal),
            ..Default::default()
        },
        toggle: false,
    })
}

/// A checked command as Shelly takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub method: String,
    pub params: Value,
    pub expect: Expect,
    /// A toggle: what confirms it depends on the state when it is sent.
    pub toggle: bool,
}

/// The RPC call for a command that passed the catalogue's checks.
pub fn plan(c: &Comp, p: &CommandParams) -> Result<Plan, RpcError> {
    let unsupported = || {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("{} has no {}.{}", c.part(), p.capability, p.command),
        )
    };
    if c.kind == CompKind::Cover {
        return plan_cover(c, p);
    }
    let prefix = c.kind.method_prefix().ok_or_else(unsupported)?;
    let num = |k: &str| p.args.get(k).and_then(Data::as_f64);
    let transition = p
        .args
        .get("transition")
        .and_then(Data::as_str)
        .and_then(homesm_base::time::parse_duration)
        .filter(|ms| *ms > 0)
        .map(|ms| (ms as f64 / 1000.0).max(MIN_TRANSITION_S));
    let set = format!("{prefix}.Set");
    let mut expect = Expect::default();
    let mut toggle = false;
    let (method, mut params) = match (p.capability.as_str(), p.command.as_str()) {
        ("onoff", "turn_on") => {
            expect.output = Some(true);
            (set, json!({"id": c.id, "on": true}))
        }
        ("onoff", "turn_off") => {
            expect.output = Some(false);
            (set, json!({"id": c.id, "on": false}))
        }
        ("onoff", "toggle") => {
            toggle = true;
            (format!("{prefix}.Toggle"), json!({"id": c.id}))
        }
        ("level", "set_level") if c.kind.is_dimmable() => {
            let level = num("level")
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set_level needs a level"))?
                .clamp(0.0, 100.0)
                .round();
            expect.output = Some(true);
            expect.brightness = Some(level);
            (set, json!({"id": c.id, "on": true, "brightness": level as u64}))
        }
        ("color", "set_color") if matches!(c.kind, CompKind::Rgb | CompKind::Rgbw) => {
            let (r, g, b) = match p.args.get("color") {
                Some(Data::Color(col)) => col.to_rgb(),
                _ => None,
            }
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "color is a colour"))?;
            expect.rgb = Some([r, g, b]);
            (set, json!({"id": c.id, "rgb": [r, g, b]}))
        }
        ("color_temperature", "set_color_temperature") if c.kind == CompKind::Cct => {
            let [lo, hi] = c.ct_range.unwrap_or([KELVIN_MIN, KELVIN_MAX]);
            let k = num("kelvin")
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set_color_temperature needs kelvin"))?
                .clamp(lo, hi)
                .round();
            expect.ct = Some(k);
            (set, json!({"id": c.id, "ct": k as u64}))
        }
        _ => return Err(unsupported()),
    };
    if let Some(t) = transition
        && !toggle
        && c.kind.is_dimmable()
        && let Some(o) = params.as_object_mut()
    {
        o.insert("transition_duration".into(), json!(t));
    }
    Ok(Plan {
        method,
        params,
        expect,
        toggle,
    })
}

/// An input event as a button event: the event and, for several presses,
/// their count. `held` is whether the button is being held down (a long
/// push came after the last press began).
pub fn button_event(event: &str, held: &mut bool) -> Option<(&'static str, Option<u32>)> {
    match event {
        "btn_down" => {
            *held = false;
            None
        }
        "single_push" => Some(("pressed", None)),
        "double_push" => Some(("multi_pressed", Some(2))),
        "triple_push" => Some(("multi_pressed", Some(3))),
        "long_push" => {
            *held = true;
            Some(("long_pressed", None))
        }
        "btn_up" if *held => {
            *held = false;
            Some(("released", None))
        }
        _ => None,
    }
}

/// The data of a button event.
pub fn event_data(count: Option<u32>) -> Option<BTreeMap<String, Data>> {
    count.map(|n| BTreeMap::from([("count".to_owned(), Data::Number(n as f64))]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::catalogue::Catalogue;

    const PLUS1PM: &str = include_str!("../tests/fixtures/plus1pm.json");
    const PLUGS: &str = include_str!("../tests/fixtures/plusplugs.json");
    const I4: &str = include_str!("../tests/fixtures/plusi4.json");
    const HT: &str = include_str!("../tests/fixtures/plusht.json");
    const DIMMER: &str = include_str!("../tests/fixtures/dimmerg3.json");
    const RGBW: &str = include_str!("../tests/fixtures/plusrgbwpm.json");
    const CCT: &str = include_str!("../tests/fixtures/cct.json");
    const PM1: &str = include_str!("../tests/fixtures/pmminig3.json");
    const COVER: &str = include_str!("../tests/fixtures/plus2pm_cover.json");
    const SMOKE: &str = include_str!("../tests/fixtures/plussmoke.json");
    const FLOOD: &str = include_str!("../tests/fixtures/floodg4.json");
    const PRO3EM: &str = include_str!("../tests/fixtures/pro3em_triphase.json");
    const PRO3EM_ONE: &str = include_str!("../tests/fixtures/pro3em_monophase.json");
    const PROEM: &str = include_str!("../tests/fixtures/proem.json");

    /// A fixture: `{"info": GetDeviceInfo, "config": GetConfig, "status": GetStatus}`.
    fn load(text: &str) -> (Info, Profile, Value) {
        let v: Value = serde_json::from_str(text).unwrap();
        let info = Info::parse(&v["info"]).unwrap();
        let p = Profile::build(&info, &v["config"], &v["status"]);
        (info, p, v["status"].clone())
    }

    fn all_readings(p: &Profile, status: &Value) -> Vec<Read> {
        let mut out = Vec::new();
        for (k, d) in status.as_object().unwrap() {
            if let Some(c) = p.comp(k) {
                out.extend(readings(c, d));
            }
        }
        out
    }

    fn get(r: &[Read], part: &str, cap: &str, value: &str) -> Option<Data> {
        r.iter()
            .find(|x| x.part == part && x.capability == cap && x.value == value)
            .map(|x| x.data.clone())
    }

    /// Every part capability is in the catalogue; optional values and
    /// limits are the catalogue's own.
    fn check_catalogue(d: &Device) {
        let cat = Catalogue::get();
        for part in &d.parts {
            assert!(
                part.part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                    && part.part.len() <= 32
            );
            if let Some(k) = &part.kind {
                assert!(cat.kind(k).is_some(), "{k}");
            }
            for pc in &part.capabilities {
                let cap = cat.capability(&pc.capability).unwrap();
                for v in &pc.values {
                    assert!(cap.value(v).unwrap().optional, "{}.{v}", pc.capability);
                }
                for f in &pc.features {
                    assert!(cap.features.iter().any(|x| &x.id == f), "{f}");
                }
                for (k, l) in &pc.limits {
                    let def = cap.value(k).unwrap();
                    if let (Some(lo), Some(min)) = (l.min, def.min) {
                        assert!(lo >= min);
                    }
                    if let (Some(hi), Some(max)) = (l.max, def.max) {
                        assert!(hi <= max);
                    }
                }
            }
        }
        if let Some(k) = &d.kind {
            assert!(cat.kind(k).is_some(), "{k}");
        }
    }

    #[test]
    fn device_info_reads() {
        let (info, _, _) = load(PLUS1PM);
        assert_eq!(info.mac, "441793d69718");
        assert_eq!(info.id, "shellyplus1pm-441793d69718");
        assert_eq!(info.generation, 2);
        assert_eq!(info.realm(), "shellyplus1pm-441793d69718");
        assert_eq!(mac_colons(&info.mac), "44:17:93:d6:97:18");
        assert_eq!(device_id(&info.mac), "shelly_441793d69718");
        // The first generation has no `gen`; other answers are no Shelly.
        assert!(Info::parse(&json!({"type": "SHSW-1", "mac": "A4CF12F45678"})).is_none());
        assert!(Info::parse(&json!({"gen": 1, "mac": "A4CF12F45678"})).is_none());
        assert!(Info::parse(&json!({"gen": 2, "mac": "nope"})).is_none());
    }

    #[test]
    fn model_names_read_well() {
        assert_eq!(model_name("Plus1PM", "SNSW-001P16EU"), "Plus 1PM");
        assert_eq!(model_name("PlusPlugS", ""), "Plus Plug S");
        assert_eq!(model_name("Pro4PM", ""), "Pro 4PM");
        assert_eq!(model_name("PlusI4", ""), "Plus I4");
        assert_eq!(model_name("DimmerG3", ""), "Dimmer G3");
        assert_eq!(model_name("", "SNSW-001P16EU"), "SNSW-001P16EU");
        assert_eq!(model_name("", ""), "Shelly");
    }

    #[test]
    fn a_relay_with_a_meter_and_a_button() {
        let (info, p, status) = load(PLUS1PM);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("switch"));
        assert_eq!(d.model.as_deref(), Some("Plus 1PM"));
        assert_eq!(d.model_id.as_deref(), Some("SNSW-001P16EU"));
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(parts, vec!["switch_0", "input_0", "device"]);
        let sw = &d.parts[0];
        assert_eq!(sw.kind.as_deref(), Some("switch"));
        assert_eq!(sw.label.as_deref(), Some("Kitchen"), "the device's own name");
        let caps: Vec<&str> = sw.capabilities.iter().map(|c| c.capability.as_str()).collect();
        assert_eq!(caps, vec!["onoff", "power_measurement", "energy_meter"]);
        assert_eq!(sw.capabilities[1].values, vec!["voltage", "current"]);
        assert_eq!(d.parts[1].capabilities[0].capability, "button");
        assert_eq!(d.parts[2].capabilities[0].capability, "signal");
        let r = all_readings(&p, &status);
        assert_eq!(get(&r, "switch_0", "onoff", "on"), Some(Data::Bool(false)));
        assert_eq!(
            get(&r, "switch_0", "power_measurement", "voltage"),
            Some(Data::Number(231.4))
        );
        assert_eq!(
            get(&r, "switch_0", "energy_meter", "imported"),
            Some(Data::Number(1234.567))
        );
        assert_eq!(signal(&status["wifi"]), Some(Data::Number(-58.0)));
        // A button has no readings, only events.
        assert!(r.iter().all(|x| x.part != "input_0"));
    }

    #[test]
    fn a_plug_is_a_plug() {
        let (info, p, _) = load(PLUGS);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("plug"));
        assert_eq!(d.parts[0].kind.as_deref(), Some("plug"));
    }

    #[test]
    fn four_inputs_and_only_buttons_count() {
        let (info, p, _) = load(I4);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        // input:3 is a switch input: it is left out.
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(parts, vec!["input_0", "input_1", "input_2", "device"]);
        assert_eq!(d.parts[1].label.as_deref(), Some("Hall left"));
        assert_eq!(d.kind, None, "inputs say nothing about what the device is");
    }

    #[test]
    fn a_climate_sensor_with_a_battery() {
        let (info, p, status) = load(HT);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("climate_sensor"));
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(parts, vec!["temperature_0", "humidity_0", "device"]);
        let dev = &d.parts[2];
        assert_eq!(dev.capabilities[0].capability, "battery");
        assert_eq!(dev.capabilities[0].values, vec!["level", "voltage"]);
        let r = all_readings(&p, &status);
        assert_eq!(
            get(&r, "temperature_0", "temperature_measurement", "temperature"),
            Some(Data::Number(22.8))
        );
        assert_eq!(
            get(&r, "humidity_0", "humidity_measurement", "humidity"),
            Some(Data::Number(48.2))
        );
        assert_eq!(get(&r, "device", "battery", "level"), Some(Data::Number(84.0)));
        assert_eq!(get(&r, "device", "battery", "voltage"), Some(Data::Number(5.68)));
        // A sensor that cannot be read says null.
        let c = p.comp("temperature:0").unwrap();
        assert_eq!(
            readings(c, &json!({"id": 0, "tC": null, "tF": null, "errors": ["read"]})),
            vec![Read {
                part: "temperature_0".into(),
                capability: "temperature_measurement",
                value: "temperature",
                data: Data::Null
            }]
        );
    }

    #[test]
    fn lights_of_each_kind() {
        let (info, p, status) = load(DIMMER);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("light"));
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, vec!["onoff", "level", "power_measurement", "energy_meter"]);
        let r = all_readings(&p, &status);
        assert_eq!(get(&r, "light_0", "level", "level"), Some(Data::Number(40.0)));

        let (info, p, status) = load(RGBW);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert!(d.parts[0].capabilities.iter().any(|c| c.capability == "color"));
        let r = all_readings(&p, &status);
        assert_eq!(
            get(&r, "rgbw_0", "color", "color"),
            Some(Data::Color(Color::rgb(255, 128, 0)))
        );

        let (info, p, status) = load(CCT);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        let ct = d.parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "color_temperature")
            .unwrap();
        assert_eq!(ct.limits["kelvin"].min, Some(2700.0));
        assert_eq!(ct.limits["kelvin"].max, Some(6500.0));
        let r = all_readings(&p, &status);
        assert_eq!(
            get(&r, "cct_0", "color_temperature", "kelvin"),
            Some(Data::Number(4600.0))
        );
    }

    #[test]
    fn a_power_meter() {
        let (info, p, status) = load(PM1);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("power_meter"));
        let r = all_readings(&p, &status);
        assert_eq!(
            get(&r, "pm1_0", "power_measurement", "power"),
            Some(Data::Number(31.2))
        );
    }

    /// What the core's `/energy` counts of a device: each part with an
    /// `energy_meter`, and what its `imported` reads.
    fn counted(d: &Device, r: &[Read]) -> Vec<(String, f64)> {
        d.parts
            .iter()
            .filter(|x| x.capabilities.iter().any(|c| c.capability == "energy_meter"))
            .filter_map(|x| match get(r, &x.part, "energy_meter", "imported") {
                Some(Data::Number(wh)) => Some((x.part.clone(), wh)),
                _ => None,
            })
            .collect()
    }

    fn caps_of(d: &Device, part: &str) -> Vec<String> {
        let x = d.parts.iter().find(|x| x.part == part).unwrap();
        x.capabilities.iter().map(|c| c.capability.clone()).collect()
    }

    /// Each energy meter's `exported`, by part.
    fn exported(d: &Device, r: &[Read]) -> Vec<(String, f64)> {
        d.parts
            .iter()
            .filter_map(|x| match get(r, &x.part, "energy_meter", "exported") {
                Some(Data::Number(wh)) => {
                    let meter = x.capabilities.iter().find(|c| c.capability == "energy_meter");
                    assert!(
                        meter.is_some_and(|c| c.values == ["exported"]),
                        "{} lists its exported",
                        x.part
                    );
                    Some((x.part.clone(), wh))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_pro_3em_in_three_phases_counts_the_whole_once() {
        let (info, p, status) = load(PRO3EM);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("power_meter"));
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(
            parts,
            [
                "em_0",
                "em_0_a",
                "em_0_a_returned",
                "em_0_b",
                "em_0_b_returned",
                "em_0_c",
                "em_0_c_returned"
            ]
        );
        let meter = &d.parts[0];
        assert_eq!(meter.label.as_deref(), Some("Mains"));
        assert_eq!(meter.kind.as_deref(), Some("power_meter"));
        assert_eq!(caps_of(&d, "em_0"), ["power_measurement", "energy_meter"]);
        assert!(meter.capabilities[0].values.is_empty(), "no voltage of the whole");
        for (part, label) in [
            ("em_0_a", "Phase A"),
            ("em_0_b", "Phase B"),
            ("em_0_c", "Phase C"),
        ] {
            let x = d.parts.iter().find(|x| x.part == part).unwrap();
            assert_eq!(x.label.as_deref(), Some(label));
            assert_eq!(x.kind, None);
            assert_eq!(caps_of(&d, part), ["power_measurement", "reading"], "{part}");
            assert_eq!(x.capabilities[0].values, ["voltage", "current"]);
            assert_eq!(x.capabilities[1].values, ["energy_total"]);
        }
        let r = all_readings(&p, &status);
        // The whole's energy drawn, once; the phases' are readings.
        assert_eq!(counted(&d, &r), [("em_0".to_owned(), 7462.86)]);
        assert_eq!(
            get(&r, "em_0", "power_measurement", "power"),
            Some(Data::Number(715.501))
        );
        assert_eq!(
            get(&r, "em_0_b", "power_measurement", "power"),
            Some(Data::Number(-951.1)),
            "a phase that returns energy"
        );
        assert_eq!(
            get(&r, "em_0_a", "power_measurement", "voltage"),
            Some(Data::Number(236.1))
        );
        assert_eq!(
            get(&r, "em_0_c", "power_measurement", "current"),
            Some(Data::Number(3.03))
        );
        assert_eq!(
            get(&r, "em_0_c", "reading", "energy_total"),
            Some(Data::Number(2011.0))
        );
        // The whole's energy returned is its `exported`; each phase's a
        // reading of its own beside the phase's drawn reading.
        assert_eq!(exported(&d, &r), [("em_0".to_owned(), 3121.0)]);
        for (part, label, wh) in [
            ("em_0_a_returned", "Phase A returned", 0.25),
            ("em_0_b_returned", "Phase B returned", 3120.75),
            ("em_0_c_returned", "Phase C returned", 0.0),
        ] {
            let x = d.parts.iter().find(|x| x.part == part).unwrap();
            assert_eq!(x.label.as_deref(), Some(label));
            assert_eq!(caps_of(&d, part), ["reading"], "{part}");
            assert_eq!(x.capabilities[0].values, ["energy_total"]);
            assert_eq!(get(&r, part, "reading", "energy_total"), Some(Data::Number(wh)));
        }
        // A change of the totals alone, as the device reports it.
        let data = p.comp("emdata:0").unwrap();
        assert_eq!(
            readings(data, &json!({"total_act": 7470.0})),
            [Read {
                part: "em_0".into(),
                capability: "energy_meter",
                value: "imported",
                data: Data::Number(7470.0),
            }]
        );
        // The meter takes no commands; its totals are no part of their own.
        assert_eq!(p.comp_of_part("em_0").map(|c| c.kind), Some(CompKind::Em));
        assert!(
            plan(
                p.comp_of_part("em_0").unwrap(),
                &cmd("onoff", "turn_on", json!({}))
            )
            .is_err()
        );
    }

    #[test]
    fn totals_without_their_meter_are_left_out() {
        let v: Value = serde_json::from_str(PRO3EM).unwrap();
        let info = Info::parse(&v["info"]).unwrap();
        let mut status = v["status"].clone();
        status.as_object_mut().unwrap().remove("em:0");
        let p = Profile::build(&info, &v["config"], &status);
        assert!(p.components.is_empty(), "{:?}", p.components);
    }

    #[test]
    fn a_pro_3em_in_one_phase_and_a_pro_em_count_each_channel() {
        let (info, p, status) = load(PRO3EM_ONE);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("power_meter"));
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(parts, ["em1_0", "em1_1", "em1_2", "device"]);
        assert_eq!(d.parts[0].label.as_deref(), Some("Oven"));
        assert_eq!(d.parts[2].label, None, "named parts beside it: no device name");
        assert_eq!(caps_of(&d, "em1_1"), ["power_measurement", "energy_meter"]);
        assert_eq!(d.parts[1].capabilities[0].values, ["voltage", "current"]);
        let r = all_readings(&p, &status);
        assert_eq!(
            counted(&d, &r),
            [
                ("em1_0".to_owned(), 15234.5),
                ("em1_1".to_owned(), 88012.25),
                ("em1_2".to_owned(), 12.0)
            ]
        );
        assert_eq!(
            get(&r, "em1_0", "power_measurement", "power"),
            Some(Data::Number(2001.3))
        );
        assert_eq!(
            get(&r, "em1_1", "power_measurement", "current"),
            Some(Data::Number(4.12))
        );
        // Each channel's energy returned is its `exported`.
        assert_eq!(
            exported(&d, &r),
            [
                ("em1_0".to_owned(), 0.0),
                ("em1_1".to_owned(), 0.0),
                ("em1_2".to_owned(), 1.5)
            ]
        );

        // A Pro EM: two channels and a relay that measures nothing.
        let (info, p, status) = load(PROEM);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind, None, "a switch and meters");
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(parts, ["switch_0", "em1_0", "em1_1", "device"]);
        assert_eq!(caps_of(&d, "switch_0"), ["onoff"]);
        assert_eq!(d.parts[2].label.as_deref(), Some("Solar"));
        let r = all_readings(&p, &status);
        assert_eq!(
            counted(&d, &r),
            [("em1_0".to_owned(), 30411.08), ("em1_1".to_owned(), 41.2)]
        );
        assert_eq!(
            get(&r, "em1_1", "power_measurement", "power"),
            Some(Data::Number(-1180.4))
        );
        assert_eq!(
            exported(&d, &r),
            [("em1_0".to_owned(), 9120.5), ("em1_1".to_owned(), 51870.0)]
        );
        // A change of the totals alone, as the device reports it.
        let data = p.comp("em1data:1").unwrap();
        assert_eq!(
            readings(data, &json!({"total_act_ret_energy": 51900.5})),
            [Read {
                part: "em1_1".into(),
                capability: "energy_meter",
                value: "exported",
                data: Data::Number(51900.5),
            }]
        );
    }

    /// A switch's `aenergy` counts the energy it returned too: its energy
    /// drawn is what it counts less what it returned, read with the
    /// returned energy of the same report or of the last one.
    #[test]
    fn a_switch_that_returns_energy() {
        let (info, mut p, _) = load(PLUS1PM);
        let sw = p.comp("switch:0").unwrap().clone();
        assert_eq!(sw.values, ["power", "voltage", "current", "energy", "returned"]);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        let meter = d.parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "energy_meter")
            .unwrap();
        assert_eq!(meter.values, ["exported"]);
        let mut held = Held::default();
        let r = readings_held(
            &sw,
            &json!({"aenergy": {"total": 1500.25}, "ret_aenergy": {"total": 300.125}}),
            &mut held,
        );
        assert_eq!(
            get(&r, "switch_0", "energy_meter", "imported"),
            Some(Data::Number(1200.125))
        );
        assert_eq!(
            get(&r, "switch_0", "energy_meter", "exported"),
            Some(Data::Number(300.125))
        );
        // A report of its energy alone takes the energy returned held.
        let r = readings_held(&sw, &json!({"aenergy": {"total": 1510.25}}), &mut held);
        assert_eq!(
            r,
            [Read {
                part: "switch_0".into(),
                capability: "energy_meter",
                value: "imported",
                data: Data::Number(1210.125),
            }]
        );
        // The power as the device signs it.
        let r = readings_held(&sw, &json!({"apower": -480.5}), &mut held);
        assert_eq!(
            get(&r, "switch_0", "power_measurement", "power"),
            Some(Data::Number(-480.5))
        );
        // A device that reports no energy returned: its energy as it is.
        p.components[0].values.retain(|v| v != "returned");
        let sw = p.comp("switch:0").unwrap();
        let r = readings_held(
            sw,
            &json!({"aenergy": {"total": 1500.25}, "ret_aenergy": {"total": 300.125}}),
            &mut Held::default(),
        );
        assert_eq!(
            r,
            [Read {
                part: "switch_0".into(),
                capability: "energy_meter",
                value: "imported",
                data: Data::Number(1500.25),
            }]
        );
    }

    #[test]
    fn a_cover_is_a_shutter_or_with_slats_a_blind() {
        let (info, p, status) = load(COVER);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("shutter"));
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(parts, vec!["cover_0", "device"], "switch inputs are left out");
        let cover = &d.parts[0];
        assert_eq!(cover.label.as_deref(), Some("Living room"));
        let wc = &cover.capabilities[0];
        assert_eq!(wc.capability, "window_covering");
        assert_eq!(wc.values, vec!["position", "moving"]);
        assert_eq!(wc.features, vec!["position"]);
        let caps: Vec<&str> = cover.capabilities.iter().map(|c| c.capability.as_str()).collect();
        assert_eq!(caps, vec!["window_covering", "power_measurement", "energy_meter"]);
        let r = all_readings(&p, &status);
        assert_eq!(
            get(&r, "cover_0", "window_covering", "position"),
            Some(Data::Number(100.0))
        );
        assert_eq!(
            get(&r, "cover_0", "window_covering", "moving"),
            Some(Data::Text("stopped".into()))
        );
        assert_eq!(
            get(&r, "cover_0", "energy_meter", "imported"),
            Some(Data::Number(48.996))
        );
        let c = p.comp("cover:0").unwrap();
        // Moving, then a position lost after a power cut.
        let r = readings(c, &json!({"id": 0, "state": "closing", "target_pos": 30}));
        assert_eq!(r[0].data, Data::Text("closing".into()));
        let r = readings(c, &json!({"id": 0, "current_pos": null}));
        assert_eq!(r[0].data, Data::Null);
        assert!(readings(c, &json!({"id": 0, "state": "calibrating"})).is_empty());

        // With slats enabled it is a blind that tilts.
        let mut v: Value = serde_json::from_str(COVER).unwrap();
        v["config"]["cover:0"]["slat"]["enable"] = json!(true);
        v["status"]["cover:0"]["slat_pos"] = json!(40);
        let p = Profile::build(&info, &v["config"], &v["status"]);
        let d = describe("d", &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("blind"));
        assert_eq!(
            d.parts[0].capabilities[0].values,
            vec!["position", "tilt", "moving"]
        );
        assert_eq!(d.parts[0].capabilities[0].features, vec!["position", "tilt"]);
        let r = readings(p.comp("cover:0").unwrap(), &v["status"]["cover:0"]);
        assert_eq!(
            get(&r, "cover_0", "window_covering", "tilt"),
            Some(Data::Number(40.0))
        );

        // Not calibrated: no position.
        let mut v: Value = serde_json::from_str(COVER).unwrap();
        v["status"]["cover:0"]["pos_control"] = json!(false);
        v["status"]["cover:0"]
            .as_object_mut()
            .unwrap()
            .remove("current_pos");
        let p = Profile::build(&info, &v["config"], &v["status"]);
        let d = describe("d", &info.mac, &p, Availability::Online);
        assert_eq!(d.parts[0].capabilities[0].values, vec!["moving"]);
        assert!(d.parts[0].capabilities[0].features.is_empty());
    }

    #[test]
    fn cover_commands_and_what_confirms_them() {
        let (_, p, _) = load(COVER);
        let c = p.comp("cover:0").unwrap();
        let pl = plan(
            c,
            &cmd("window_covering", "set_position", json!({"position": 30})),
        )
        .unwrap();
        assert_eq!(pl.method, "Cover.GoToPosition");
        assert_eq!(pl.params, json!({"id": 0, "pos": 30}));
        for (command, method) in [
            ("open", "Cover.Open"),
            ("close", "Cover.Close"),
            ("stop", "Cover.Stop"),
        ] {
            let pl = plan(c, &cmd("window_covering", command, json!({}))).unwrap();
            assert_eq!((pl.method.as_str(), &pl.params), (method, &json!({"id": 0})));
        }
        assert_eq!(
            plan(c, &cmd("window_covering", "set_tilt", json!({"tilt": 10})))
                .unwrap_err()
                .code,
            code::UNSUPPORTED_COMMAND,
            "no slats"
        );

        // The position confirms only when it arrives and the cover stopped.
        let e = plan(
            c,
            &cmd("window_covering", "set_position", json!({"position": 30})),
        )
        .unwrap()
        .expect;
        let mut s = OutState::default();
        s.apply(&json!({"state": "open", "current_pos": 100}));
        assert_eq!(e.met(&s), None);
        s.apply(&json!({"state": "closing", "target_pos": 30}));
        assert_eq!(e.met(&s), None);
        assert_eq!(e.on_the_way(&s).as_deref(), Some("moving to 30 %"));
        s.apply(&json!({"current_pos": 30}));
        assert_eq!(e.met(&s), None, "still moving");
        s.apply(&json!({"state": "stopped", "target_pos": null}));
        assert_eq!(e.met(&s), Some(false));
        assert_eq!(e.words(), "position 30 %");
        // Open is confirmed by the end position.
        let open = plan(c, &cmd("window_covering", "open", json!({})))
            .unwrap()
            .expect;
        assert_eq!(open.met(&s), None);
        s.apply(&json!({"state": "opening"}));
        assert_eq!(open.on_the_way(&s).as_deref(), Some("opening"));
        s.apply(&json!({"state": "open", "current_pos": 100}));
        assert_eq!(open.met(&s), Some(false));
        let stop = plan(c, &cmd("window_covering", "stop", json!({})))
            .unwrap()
            .expect;
        assert_eq!(stop.met(&s), Some(false), "a cover at rest is stopped");
    }

    #[test]
    fn smoke_and_flood_alarms() {
        let (info, p, status) = load(SMOKE);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("smoke_sensor"));
        assert_eq!(d.parts[0].part, "smoke_0");
        assert_eq!(d.parts[0].label.as_deref(), Some("Hallway"));
        let r = all_readings(&p, &status);
        assert_eq!(get(&r, "smoke_0", "smoke", "detected"), Some(Data::Bool(false)));
        assert_eq!(get(&r, "device", "battery", "level"), Some(Data::Number(96.0)));

        let (info, p, status) = load(FLOOD);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        assert_eq!(d.kind.as_deref(), Some("leak_sensor"));
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(parts, vec!["temperature_0", "flood_0", "device"]);
        let r = all_readings(&p, &status);
        assert_eq!(get(&r, "flood_0", "water_leak", "leak"), Some(Data::Bool(false)));
        let c = p.comp("flood:0").unwrap();
        assert_eq!(
            readings(c, &json!({"id": 0, "alarm": true}))[0].data,
            Data::Bool(true)
        );
        assert_eq!(
            readings(
                c,
                &json!({"id": 0, "alarm": false, "errors": ["cable_unplugged"]})
            )[0]
            .data,
            Data::Null,
            "with its cable unplugged it cannot tell"
        );
    }

    #[test]
    fn a_profile_round_trips_through_its_file_form() {
        for f in [
            PLUS1PM, PLUGS, I4, HT, DIMMER, RGBW, CCT, PM1, COVER, SMOKE, FLOOD, PRO3EM, PRO3EM_ONE, PROEM,
        ] {
            let (_, p, _) = load(f);
            let text = serde_json::to_string(&p).unwrap();
            assert_eq!(serde_json::from_str::<Profile>(&text).unwrap(), p);
        }
    }

    fn cmd(cap: &str, command: &str, args: Value) -> CommandParams {
        CommandParams::new("op", "d", "x", cap, command)
            .args(serde_json::from_value(args).unwrap())
            .deadline_ms(1000)
    }

    #[test]
    fn commands_become_rpc_calls() {
        let (_, p, _) = load(PLUS1PM);
        let sw = p.comp("switch:0").unwrap();
        let pl = plan(sw, &cmd("onoff", "turn_on", json!({}))).unwrap();
        assert_eq!(pl.method, "Switch.Set");
        assert_eq!(pl.params, json!({"id": 0, "on": true}));
        assert_eq!(pl.expect.output, Some(true));
        let pl = plan(sw, &cmd("onoff", "toggle", json!({}))).unwrap();
        assert_eq!((pl.method.as_str(), pl.toggle), ("Switch.Toggle", true));
        assert_eq!(
            plan(sw, &cmd("level", "set_level", json!({"level": 5})))
                .unwrap_err()
                .code,
            code::UNSUPPORTED_COMMAND
        );

        let (_, p, _) = load(DIMMER);
        let l = p.comp("light:0").unwrap();
        let pl = plan(
            l,
            &cmd("level", "set_level", json!({"level": 25.4, "transition": "PT2S"})),
        )
        .unwrap();
        assert_eq!(pl.method, "Light.Set");
        assert_eq!(
            pl.params,
            json!({"id": 0, "on": true, "brightness": 25, "transition_duration": 2.0})
        );
        let pl = plan(
            l,
            &cmd("level", "set_level", json!({"level": 25, "transition": "PT0.1S"})),
        )
        .unwrap();
        assert_eq!(pl.params["transition_duration"], json!(0.5));

        let (_, p, _) = load(RGBW);
        let c = p.comp("rgbw:0").unwrap();
        let pl = plan(
            c,
            &cmd("color", "set_color", json!({"color": {"hs": [120, 100]}})),
        )
        .unwrap();
        assert_eq!(pl.method, "RGBW.Set");
        assert_eq!(pl.params, json!({"id": 0, "rgb": [0, 255, 0]}));

        let (_, p, _) = load(CCT);
        let c = p.comp("cct:0").unwrap();
        let pl = plan(
            c,
            &cmd(
                "color_temperature",
                "set_color_temperature",
                json!({"kelvin": 3000}),
            ),
        )
        .unwrap();
        assert_eq!(pl.params, json!({"id": 0, "ct": 3000}));
        assert_eq!(pl.expect.words(), "3000 K");
    }

    #[test]
    fn a_state_confirms_a_command_or_its_fade() {
        let mut s = OutState::default();
        s.apply(&json!({"output": false, "brightness": 40}));
        let e = Expect {
            output: Some(true),
            brightness: Some(75.0),
            ..Default::default()
        };
        assert_eq!(e.met(&s), None);
        s.apply(&json!({"output": true, "transition": {"target": {"output": true, "brightness": 75}, "duration": 2}}));
        assert_eq!(e.met(&s), Some(true));
        s.apply(&json!({"brightness": 75, "transition": null}));
        assert_eq!(s.target, None);
        assert_eq!(e.met(&s), Some(false));
        assert_eq!(e.words(), "on, level 75 %");
        let c = Expect {
            rgb: Some([255, 0, 16]),
            ..Default::default()
        };
        s.apply(&json!({"rgb": [254, 1, 16]}));
        assert_eq!(c.met(&s), Some(false));
    }

    #[test]
    fn input_events_become_button_events() {
        let mut held = false;
        assert_eq!(button_event("btn_down", &mut held), None);
        assert_eq!(
            button_event("btn_up", &mut held),
            None,
            "a short press is no release"
        );
        assert_eq!(button_event("single_push", &mut held), Some(("pressed", None)));
        assert_eq!(
            button_event("double_push", &mut held),
            Some(("multi_pressed", Some(2)))
        );
        assert_eq!(
            button_event("triple_push", &mut held),
            Some(("multi_pressed", Some(3)))
        );
        assert_eq!(button_event("btn_down", &mut held), None);
        assert_eq!(button_event("long_push", &mut held), Some(("long_pressed", None)));
        assert_eq!(button_event("btn_up", &mut held), Some(("released", None)));
        assert!(!held);
        assert_eq!(button_event("config_changed", &mut held), None);
        assert_eq!(event_data(Some(2)).unwrap()["count"], Data::Number(2.0));
    }

    /// A switch's energy drawn never goes below zero: its `aenergy` started
    /// again alone is sent as it is until its `ret_aenergy` starts again
    /// too; and a report of its returned energy alone sends its energy
    /// drawn again, from the `aenergy` held.
    #[test]
    fn a_switch_s_energy_drawn_follows_both_counters() {
        let (_, p, _) = load(PLUS1PM);
        let sw = p.comp("switch:0").unwrap();
        let mut held = Held::default();
        let at = |r: &[Read], value: &str| get(r, "switch_0", "energy_meter", value);
        let r = readings_held(
            sw,
            &json!({"aenergy": {"total": 1500.25}, "ret_aenergy": {"total": 300.125}}),
            &mut held,
        );
        assert_eq!(at(&r, "imported"), Some(Data::Number(1200.125)));
        // The returned energy alone: the energy drawn again, from the held
        // `aenergy`.
        let r = readings_held(sw, &json!({"ret_aenergy": {"total": 310.125}}), &mut held);
        assert_eq!(at(&r, "exported"), Some(Data::Number(310.125)));
        assert_eq!(at(&r, "imported"), Some(Data::Number(1190.125)));
        // `aenergy` started again alone: as it is, never below zero.
        let r = readings_held(sw, &json!({"aenergy": {"total": 10.5}}), &mut held);
        assert_eq!(at(&r, "imported"), Some(Data::Number(10.5)));
        // Both started again: drawn less returned once more.
        let r = readings_held(
            sw,
            &json!({"aenergy": {"total": 12.5}, "ret_aenergy": {"total": 2.0}}),
            &mut held,
        );
        assert_eq!(at(&r, "imported"), Some(Data::Number(10.5)));
    }

    /// A Plus 1PM between a balcony inverter and the home's wiring counts
    /// both ways: what the inverter gives is its `exported`, its power
    /// below zero while it does.
    #[test]
    fn a_relay_that_feeds_a_balcony_inverter_s_energy_in() {
        let v: Value = serde_json::from_str(PLUS1PM).unwrap();
        let info = Info::parse(&v["info"]).unwrap();
        let mut status = v["status"].clone();
        status["switch:0"]["apower"] = json!(-412.5);
        status["switch:0"]["aenergy"]["total"] = json!(9_250.5);
        status["switch:0"]["ret_aenergy"] =
            json!({"total": 9_120.25, "by_minute": [6875.0, 6870.0, 6880.0], "minute_ts": 1731012000});
        let p = Profile::build(&info, &v["config"], &status);
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        check_catalogue(&d);
        let r = all_readings(&p, &status);
        assert_eq!(exported(&d, &r), [("switch_0".to_owned(), 9_120.25)]);
        assert_eq!(counted(&d, &r), [("switch_0".to_owned(), 130.25)]);
        assert_eq!(
            get(&r, "switch_0", "power_measurement", "power"),
            Some(Data::Number(-412.5))
        );
    }
}
