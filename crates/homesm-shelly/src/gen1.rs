//! Shelly's first generation as HomeSM sees it: what `/shelly`,
//! `/settings`, `/status` and the CoIoT description (`/cit/d`) say, turned
//! into the same components as the later generations' (`api`), so that one
//! description, one set of readings and one way of confirming commands
//! serve both. The first generation's answers and CoIoT reports become the
//! status deltas of the later generations (`{"output": true}` for
//! `switch:0`); commands planned as RPC calls become the first generation's
//! HTTP requests (`/relay/0?turn=on`).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::api::{Comp, CompKind, Plan, Profile, hex12};

/// The longest name kept.
const MAX_LABEL: usize = 60;
/// Sensors read from one CoIoT description, at most.
pub const MAX_SENSORS: usize = 128;
/// How often a device that sleeps wakes up when its settings do not say:
/// the H&T's and the Flood's default.
const SLEEP_DEFAULT_S: u32 = 12 * 3600;
/// How often a device on mains power reports by CoIoT when its settings do
/// not say: the firmware's default.
const UPDATE_DEFAULT_S: u32 = 15;
/// The colour temperature ranges of the white lights, kelvin.
const DUO_RANGE: [f64; 2] = [2700.0, 6500.0];
const BULB_RANGE: [f64; 2] = [3000.0, 6500.0];

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(MAX_LABEL).collect())
}

/// A readable model name from a first-generation device's type.
pub fn model_name(kind: &str) -> String {
    let name = match kind {
        "SHSW-1" => "1",
        "SHSW-PM" => "1PM",
        "SHSW-L" => "1L",
        "SHSW-21" => "2",
        "SHSW-25" => "2.5",
        "SHSW-44" => "4Pro",
        "SHPLG-1" => "Plug",
        "SHPLG-S" => "Plug S",
        "SHPLG-U1" => "Plug US",
        "SHPLG2-1" => "Plug",
        "SHDM-1" => "Dimmer",
        "SHDM-2" => "Dimmer 2",
        "SHRGBW2" => "RGBW2",
        "SHBLB-1" => "Bulb",
        "SHCB-1" => "Color Bulb",
        "SHBDUO-1" => "Duo",
        "SHVIN-1" => "Vintage",
        "SHHT-1" => "H&T",
        "SHDW-1" => "Door/Window",
        "SHDW-2" => "Door/Window 2",
        "SHWT-1" => "Flood",
        "SHEM" => "EM",
        "SHEM-3" => "3EM",
        "SHIX3-1" => "i3",
        "SHBTN-1" | "SHBTN-2" => "Button1",
        "SHUNI-1" => "UNI",
        "SHGS-1" => "Gas",
        "SHSM-01" => "Smoke",
        "SHMOS-01" => "Motion",
        "SHMOS-02" => "Motion 2",
        other => return other.to_owned(),
    };
    name.to_owned()
}

/// What `/shelly` says about a first-generation device; it answers it
/// without a password.
#[derive(Debug, Clone, PartialEq)]
pub struct Info1 {
    /// The type, such as `SHSW-PM`.
    pub kind: String,
    /// Twelve hexadecimal digits, lower case.
    pub mac: String,
    /// It asks for a user name and password (its restricted login).
    pub auth: bool,
    /// The firmware, such as `20230913-112003/v1.14.0-gcb84623`.
    pub fw: String,
    /// It runs on batteries and sleeps between reports.
    pub sleeps: bool,
}

impl Info1 {
    /// A first-generation answer; `None` for anything else.
    pub fn parse(v: &Value) -> Option<Info1> {
        if v.get("gen").is_some_and(|g| g.as_u64() != Some(1)) {
            return None;
        }
        let kind = text(&v["type"]).filter(|t| t.starts_with("SH"))?;
        Some(Info1 {
            kind,
            mac: hex12(v["mac"].as_str()?)?,
            auth: v["auth"].as_bool().unwrap_or(false),
            fw: text(&v["fw"]).unwrap_or_default(),
            sleeps: v["sleep_mode"].as_bool().unwrap_or(false),
        })
    }

    /// The firmware's version: `1.14.0` from `20230913-112003/v1.14.0-gcb84623`.
    pub fn version(&self) -> String {
        let after = self.fw.rsplit_once('/').map_or(self.fw.as_str(), |(_, v)| v);
        let v = after.trim_start_matches('v');
        v.split(['-', '@']).next().unwrap_or(v).to_owned()
    }

    pub fn model_name(&self) -> String {
        model_name(&self.kind)
    }
}

/// A first-generation device's restricted login, sent with every request
/// as HTTP basic authentication.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Basic {
    pub user: String,
    pub password: String,
}

impl Basic {
    /// The `Authorization` header.
    pub fn header(&self) -> String {
        use base64::prelude::{BASE64_STANDARD, Engine};
        let both = format!("{}:{}", self.user, self.password);
        format!("Basic {}", BASE64_STANDARD.encode(both))
    }
}

/// What a value read from a CoIoT report is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Output,
    Power,
    /// Energy in watt-minutes, as the relays count it.
    EnergyWmin,
    /// Energy in watt-hours, as the energy meters count it.
    EnergyWh,
    /// Energy returned, in watt-minutes or in watt-hours, as the device's
    /// description gives its unit.
    ReturnedWmin,
    ReturnedWh,
    Voltage,
    Current,
    Brightness,
    Red,
    Green,
    Blue,
    Kelvin,
    RollerState,
    RollerPos,
    Temperature,
    Humidity,
    Lux,
    Open,
    Flood,
    Battery,
    InputEvent,
    InputCount,
    /// The count of changes to the device's settings.
    Config,
}

/// One value of the device's CoIoT reports: its id, and where it goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sensor {
    pub id: u32,
    /// The component's key, `switch:0`; empty for the whole device.
    pub key: String,
    pub field: Field,
    /// The value the device sends when it has none (`999` for a
    /// temperature, `-1` for a power).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid: Option<f64>,
}

/// What only the first generation needs, kept with the device.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gen1 {
    /// The type, such as `SHSW-PM`.
    pub kind: String,
    /// It sleeps between reports.
    #[serde(default)]
    pub sleeps: bool,
    /// How often it says it reports, in seconds: its CoIoT period on mains
    /// power, how often it wakes on batteries.
    pub period_s: u32,
    /// The RGBW2 or a bulb in colour mode (`color`) or white mode (`white`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// The values of its CoIoT reports this module reads.
    #[serde(default)]
    pub sensors: Vec<Sensor>,
}

impl Sensor {
    fn new(id: u32, key: &str, field: Field) -> Sensor {
        Sensor {
            id,
            key: key.to_owned(),
            field,
            invalid: None,
        }
    }
}

impl Gen1 {
    pub fn sensor(&self, id: u32) -> Option<&Sensor> {
        self.sensors.iter().find(|s| s.id == id)
    }
}

/// `(kind, index)` of a CoIoT block name: `("relay", 0)` from `relay_0`.
fn block(name: &str) -> (&str, u32) {
    match name.rsplit_once('_') {
        Some((k, n)) => match n.parse() {
            Ok(n) => (k, n),
            Err(_) => (name, 0),
        },
        None => (name, 0),
    }
}

fn comp_key(p: &Profile, kinds: &[CompKind], id: u32) -> Option<String> {
    p.components
        .iter()
        .find(|c| c.id == id && kinds.contains(&c.kind))
        .map(Comp::key)
}

const LIGHTS: &[CompKind] = &[CompKind::Light, CompKind::Rgb, CompKind::Rgbw, CompKind::Cct];

/// The values of a CoIoT description (`{"blk": [...], "sen": [...]}`) this
/// module reads for the device's components. A value of a component the
/// device does not have (a relay's own temperature) is left out.
pub fn sensors(desc: &Value, p: &Profile) -> Vec<Sensor> {
    let mut blocks = BTreeMap::new();
    for b in desc["blk"].as_array().into_iter().flatten() {
        if let (Some(i), Some(d)) = (b["I"].as_u64(), b["D"].as_str()) {
            blocks.insert(i, d.to_owned());
        }
    }
    let has = |kind: CompKind| p.components.iter().any(|c| c.kind == kind);
    let mut out = Vec::new();
    for s in desc["sen"].as_array().into_iter().flatten() {
        if out.len() >= MAX_SENSORS {
            break;
        }
        let (Some(id), Some(name)) = (s["I"].as_u64(), s["D"].as_str()) else {
            continue;
        };
        let Ok(id) = u32::try_from(id) else {
            continue;
        };
        let link = match &s["L"] {
            Value::Array(a) => a.first().and_then(Value::as_u64),
            v => v.as_u64(),
        };
        let bname = link.and_then(|l| blocks.get(&l)).map_or("device", String::as_str);
        let (bkind, n) = block(bname);
        let unit = s["U"].as_str().unwrap_or_default();
        let celsius = unit.is_empty() || unit == "C";
        let with = |key: Option<String>, field: Field| key.map(|key| Sensor::new(id, &key, field));
        let comp = |kinds: &[CompKind]| comp_key(p, kinds, n);
        let sensor = match (bkind, name) {
            // Inputs are numbered in the id itself: 2102 is the first
            // input's event, 2202 the second's.
            (_, "inputEvent" | "inputEventCnt") => {
                let input = (id / 100 % 10).saturating_sub(1);
                let field = if name == "inputEvent" {
                    Field::InputEvent
                } else {
                    Field::InputCount
                };
                with(comp_key(p, &[CompKind::Button], input), field)
            }
            (_, "cfgChanged") => Some(Sensor::new(id, "", Field::Config)),
            ("relay", "output") => with(comp(&[CompKind::Switch]), Field::Output),
            ("relay", "power") => with(metered(p, comp(&[CompKind::Switch]), "power"), Field::Power),
            ("relay", "energy") => with(metered(p, comp(&[CompKind::Switch]), "energy"), energy_unit(unit)),
            ("roller", "roller") => with(comp(&[CompKind::Cover]), Field::RollerState),
            ("roller", "rollerPos") => {
                with(metered(p, comp(&[CompKind::Cover]), "position"), Field::RollerPos)
            }
            ("roller", "rollerPower") => with(metered(p, comp(&[CompKind::Cover]), "power"), Field::Power),
            ("light", "output") => with(comp(LIGHTS), Field::Output),
            // A light in colour mode is as bright as its gain; in white
            // mode, as its brightness.
            ("light", "gain") => with(comp(&[CompKind::Rgb, CompKind::Rgbw]), Field::Brightness),
            ("light", "brightness") => with(comp(&[CompKind::Light, CompKind::Cct]), Field::Brightness),
            ("light", "red") => with(comp(&[CompKind::Rgb, CompKind::Rgbw]), Field::Red),
            ("light", "green") => with(comp(&[CompKind::Rgb, CompKind::Rgbw]), Field::Green),
            ("light", "blue") => with(comp(&[CompKind::Rgb, CompKind::Rgbw]), Field::Blue),
            ("light", "colorTemp") => with(comp(&[CompKind::Cct]), Field::Kelvin),
            ("light", "power") => with(metered(p, comp(LIGHTS), "power"), Field::Power),
            ("light", "energy") => with(metered(p, comp(LIGHTS), "energy"), energy_unit(unit)),
            ("emeter", "power") => with(metered(p, comp(&[CompKind::Pm1]), "power"), Field::Power),
            ("emeter", "voltage") => with(metered(p, comp(&[CompKind::Pm1]), "voltage"), Field::Voltage),
            ("emeter", "current") => with(metered(p, comp(&[CompKind::Pm1]), "current"), Field::Current),
            ("emeter", "energy") => with(metered(p, comp(&[CompKind::Pm1]), "energy"), energy_unit(unit)),
            ("emeter", "energyReturned") => with(
                metered(p, comp(&[CompKind::Pm1]), "returned"),
                if energy_unit(unit) == Field::EnergyWh {
                    Field::ReturnedWh
                } else {
                    Field::ReturnedWmin
                },
            ),
            ("sensor" | "device", "extTemp" | "temp") if celsius && has(CompKind::Temperature) => {
                Some(Sensor::new(id, "temperature:0", Field::Temperature))
            }
            ("sensor" | "device", "humidity") if has(CompKind::Humidity) => {
                Some(Sensor::new(id, "humidity:0", Field::Humidity))
            }
            ("sensor" | "device", "luminosity") if has(CompKind::Illuminance) => {
                Some(Sensor::new(id, "illuminance:0", Field::Lux))
            }
            ("sensor" | "device", "dwIsOpened") if has(CompKind::Contact) => {
                Some(Sensor::new(id, "contact:0", Field::Open))
            }
            ("sensor" | "device", "flood") if has(CompKind::Flood) => {
                Some(Sensor::new(id, "flood:0", Field::Flood))
            }
            ("sensor" | "device", "battery") if has(CompKind::DevicePower) => {
                Some(Sensor::new(id, "devicepower:0", Field::Battery))
            }
            _ => None,
        };
        // The second entry of `R` is the value that means "none".
        let invalid = s["R"][1].as_str().and_then(|v| v.parse::<f64>().ok());
        out.extend(sensor.map(|x| Sensor { invalid, ..x }));
    }
    out
}

fn energy_unit(unit: &str) -> Field {
    if unit.eq_ignore_ascii_case("Wh") {
        Field::EnergyWh
    } else {
        Field::EnergyWmin
    }
}

/// The key, when the component reports this value.
fn metered(p: &Profile, key: Option<String>, value: &str) -> Option<String> {
    let key = key?;
    let c = p.comp(&key)?;
    c.values.iter().any(|v| v == value).then_some(key)
}

/// The device's components from its settings and status: what the later
/// generations call them, so that one description serves both.
pub fn build(info: &Info1, settings: &Value, status: &Value, desc: &Value) -> (Profile, Gen1) {
    let mode = text(&settings["mode"]);
    let kind = info.kind.as_str();
    let mut comps = Vec::new();
    let name_of = |list: &str, i: usize| text(&settings[list][i]["name"]);
    let meter = |i: usize, values: &mut Vec<String>| {
        // The Shelly 1 and the Bulb report a power the person set, not one
        // they measure.
        if matches!(kind, "SHSW-1" | "SHBLB-1") {
            return;
        }
        let m = &status["meters"][i];
        if m["power"].is_number() {
            values.push("power".into());
        }
        if m["total"].is_number() {
            values.push("energy".into());
        }
    };
    let rollers = mode.as_deref() == Some("roller");
    if !rollers {
        for (i, _) in status["relays"].as_array().into_iter().flatten().enumerate() {
            let mut values = Vec::new();
            meter(i, &mut values);
            comps.push(Comp {
                kind: CompKind::Switch,
                id: i as u32,
                label: name_of("relays", i),
                values,
                ct_range: None,
            });
        }
    } else {
        for (i, r) in status["rollers"].as_array().into_iter().flatten().enumerate() {
            let mut values = Vec::new();
            if r["positioning"].as_bool() == Some(true) {
                values.push("position".into());
            }
            if r["power"].is_number() {
                values.push("power".into());
            }
            comps.push(Comp {
                kind: CompKind::Cover,
                id: i as u32,
                label: name_of("rollers", i),
                values,
                ct_range: None,
            });
        }
    }
    for (i, l) in status["lights"].as_array().into_iter().flatten().enumerate() {
        let colour = l.get("red").is_some() && mode.as_deref() != Some("white");
        let (ck, ct_range) = if colour {
            (CompKind::Rgb, None)
        } else if l.get("temp").is_some() {
            let range = if kind == "SHBDUO-1" { DUO_RANGE } else { BULB_RANGE };
            (CompKind::Cct, Some(range))
        } else {
            (CompKind::Light, None)
        };
        let mut values = Vec::new();
        meter(i, &mut values);
        comps.push(Comp {
            kind: ck,
            id: i as u32,
            label: name_of("lights", i),
            values,
            ct_range,
        });
    }
    for (i, e) in status["emeters"].as_array().into_iter().flatten().enumerate() {
        let mut values = Vec::new();
        for (field, value) in [("power", "power"), ("voltage", "voltage"), ("current", "current")] {
            if e[field].is_number() {
                values.push(value.to_owned());
            }
        }
        if e["total"].is_number() {
            values.push("energy".into());
        }
        if e["total_returned"].is_number() {
            values.push("returned".into());
        }
        comps.push(Comp {
            kind: CompKind::Pm1,
            id: i as u32,
            label: name_of("emeters", i),
            values,
            ct_range: None,
        });
    }
    // Inputs that are buttons: all of an i3's and a Button1's, and a
    // relay's when its switch is a push button.
    let all_buttons = matches!(kind, "SHIX3-1" | "SHBTN-1" | "SHBTN-2");
    for (i, _) in status["inputs"].as_array().into_iter().flatten().enumerate() {
        let push = settings["relays"][i]["btn_type"]
            .as_str()
            .is_some_and(|t| t.starts_with("momentary"));
        if all_buttons || push {
            comps.push(Comp {
                kind: CompKind::Button,
                id: i as u32,
                label: name_of("inputs", i),
                values: Vec::new(),
                ct_range: None,
            });
        }
    }
    // The measurements of the H&T, the Flood and the Door/Window; the
    // temperature of a relay or a dimmer is its own, and left out.
    let sensor_device = matches!(kind, "SHHT-1" | "SHWT-1" | "SHDW-1" | "SHDW-2");
    let sensor = |key: &str, ck: CompKind, comps: &mut Vec<Comp>| {
        if status.get(key).is_some() {
            comps.push(Comp {
                kind: ck,
                id: 0,
                label: None,
                values: Vec::new(),
                ct_range: None,
            });
        }
    };
    if sensor_device {
        sensor("tmp", CompKind::Temperature, &mut comps);
        sensor("hum", CompKind::Humidity, &mut comps);
        sensor("lux", CompKind::Illuminance, &mut comps);
        sensor("sensor", CompKind::Contact, &mut comps);
        sensor("flood", CompKind::Flood, &mut comps);
    }
    if let Some(bat) = status.get("bat") {
        let mut values = Vec::new();
        if bat["value"].is_number() {
            values.push("level".into());
        }
        if bat["voltage"].is_number() {
            values.push("voltage".into());
        }
        comps.push(Comp {
            kind: CompKind::DevicePower,
            id: 0,
            label: None,
            values,
            ct_range: None,
        });
    }
    comps.truncate(crate::api::MAX_COMPONENTS);
    comps.sort_by_key(|c| (c.kind, c.id));
    let profile = Profile {
        shelly_id: text(&settings["device"]["hostname"]).unwrap_or_default(),
        model: info.kind.clone(),
        app: info.model_name(),
        ver: info.version(),
        name: text(&settings["name"]),
        components: comps,
        signal: false,
    };
    let sleeps = info.sleeps || settings["sleep_mode"].is_object();
    let period_s = if sleeps {
        sleep_period(&settings["sleep_mode"]).unwrap_or(SLEEP_DEFAULT_S)
    } else {
        settings["coiot"]["update_period"]
            .as_u64()
            .and_then(|s| u32::try_from(s).ok())
            .filter(|s| *s > 0)
            .unwrap_or(UPDATE_DEFAULT_S)
    };
    let mut gen1 = Gen1 {
        kind: info.kind.clone(),
        sleeps,
        period_s,
        mode: mode.filter(|m| m == "color" || m == "white"),
        sensors: Vec::new(),
    };
    gen1.sensors = sensors(desc, &profile);
    (profile, gen1)
}

/// `{"period": 6, "unit": "h"}` in seconds.
fn sleep_period(v: &Value) -> Option<u32> {
    let n = u32::try_from(v["period"].as_u64()?).ok()?;
    let unit = match v["unit"].as_str()? {
        "h" => 3600,
        "m" => 60,
        _ => return None,
    };
    n.checked_mul(unit).filter(|s| *s > 0)
}

/// How the device's settings let it send its changes: `Ok` when they
/// reach this machine (CoIoT on, sent to everyone or to `local`), or why
/// not, in plain words.
pub fn check_coiot(title: &str, settings: &Value, local: Option<&str>) -> Result<(), String> {
    let coiot = &settings["coiot"];
    let place = "in its web page under Internet & Security, Advanced - Developer Settings";
    if coiot["enabled"].as_bool() == Some(false) {
        return Err(format!(
            "{title} does not send its changes: switch on CoIoT {place}, then add it again."
        ));
    }
    let peer = coiot["peer"].as_str().map(str::trim).unwrap_or_default();
    if peer.is_empty() || peer.eq_ignore_ascii_case("mcast") {
        return Ok(());
    }
    let peer_ip = peer.split(':').next().unwrap_or(peer);
    match local {
        Some(l) if l == peer_ip => Ok(()),
        _ => {
            let here = local.map_or_else(|| "this machine's address".to_owned(), |l| format!("{l}:5683"));
            Err(format!(
                "{title} sends its changes only to {peer}. Set its CoIoT peer to {here}, or leave \
                 it empty, {place}, then add it again."
            ))
        }
    }
}

fn put(deltas: &mut BTreeMap<String, Map<String, Value>>, key: &str, field: &str, v: Value) {
    deltas
        .entry(key.to_owned())
        .or_default()
        .insert(field.to_owned(), v);
}

/// A first-generation roller state as the later generations' cover state.
fn cover_state(s: &str) -> Option<&'static str> {
    match s {
        "open" => Some("opening"),
        "close" => Some("closing"),
        "stop" => Some("stopped"),
        _ => None,
    }
}

fn number_or_null(v: &Value) -> Option<Value> {
    match v {
        Value::Number(_) => Some(v.clone()),
        Value::Null => Some(Value::Null),
        _ => None,
    }
}

/// An input's event and count.
#[derive(Debug, Clone, PartialEq)]
pub struct Press {
    /// The button's key, `input:0`.
    pub key: String,
    /// `S`, `SS`, `SSS`, `L`, `SL`, `LS`, or empty.
    pub event: String,
    pub count: u64,
}

/// What one report says, as status deltas of the later generations.
#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub deltas: BTreeMap<String, Map<String, Value>>,
    pub presses: Vec<Press>,
    /// The count of changes to its settings.
    pub config: Option<u64>,
}

/// A CoIoT status (`{"G": [[channel, id, value], …]}`) as status deltas.
pub fn coiot_report(g: &Gen1, payload: &Value) -> Report {
    let mut r = Report::default();
    let mut rgb: BTreeMap<String, [Option<f64>; 3]> = BTreeMap::new();
    let mut presses: BTreeMap<String, (Option<String>, Option<u64>)> = BTreeMap::new();
    for t in payload["G"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_SENSORS * 2)
    {
        let (Some(id), Some(v)) = (t[1].as_u64(), t.get(2)) else {
            continue;
        };
        let Some(s) = u32::try_from(id).ok().and_then(|id| g.sensor(id)) else {
            continue;
        };
        // A value the device marks as none is no value.
        let none = v.as_f64().is_some_and(|x| s.invalid == Some(x));
        let n = if none { None } else { v.as_f64() };
        let key = s.key.as_str();
        // A number, no value where the device has none, nothing otherwise.
        let num = |ok: fn(f64) -> bool| match n {
            Some(x) if ok(x) => Some(json!(x)),
            Some(_) => Some(Value::Null),
            None if none => Some(Value::Null),
            None => None,
        };
        let any = |_: f64| true;
        let positive = |x: f64| x >= 0.0;
        match s.field {
            Field::Output => {
                if let Some(n) = n {
                    put(&mut r.deltas, key, "output", json!(n != 0.0));
                }
            }
            Field::Power | Field::Voltage | Field::Current | Field::Brightness | Field::Kelvin => {
                let name = match s.field {
                    Field::Power => "apower",
                    Field::Voltage => "voltage",
                    Field::Current => "current",
                    Field::Brightness => "brightness",
                    _ => "ct",
                };
                if let Some(x) = num(any) {
                    put(&mut r.deltas, key, name, x);
                }
            }
            Field::EnergyWmin | Field::EnergyWh => {
                if let Some(n) = n {
                    let wh = if s.field == Field::EnergyWmin { n / 60.0 } else { n };
                    put(&mut r.deltas, key, "aenergy", json!({"total": wh}));
                }
            }
            // The energy returned, counted apart from the energy drawn.
            Field::ReturnedWmin | Field::ReturnedWh => {
                if let Some(n) = n {
                    let wh = if s.field == Field::ReturnedWmin {
                        n / 60.0
                    } else {
                        n
                    };
                    put(&mut r.deltas, key, "total_returned", json!(wh));
                }
            }
            Field::Red | Field::Green | Field::Blue => {
                let i = match s.field {
                    Field::Red => 0,
                    Field::Green => 1,
                    _ => 2,
                };
                rgb.entry(key.to_owned()).or_default()[i] = n;
            }
            Field::RollerState => {
                if let Some(st) = v.as_str().and_then(cover_state) {
                    put(&mut r.deltas, key, "state", json!(st));
                }
            }
            Field::RollerPos => {
                if let Some(x) = num(positive) {
                    put(&mut r.deltas, key, "current_pos", x);
                }
            }
            Field::Temperature => {
                // 999 is the firmware's "cannot be read".
                if let Some(x) = num(|t| t.abs() < 900.0) {
                    put(&mut r.deltas, key, "tC", x);
                }
            }
            Field::Humidity => {
                if let Some(x) = num(positive) {
                    put(&mut r.deltas, key, "rh", x);
                }
            }
            Field::Lux => {
                if let Some(x) = num(positive) {
                    put(&mut r.deltas, key, "lux", x);
                }
            }
            Field::Open => {
                if let Some(x) = num(positive) {
                    let open = x.as_f64().map_or(Value::Null, |o| json!(o != 0.0));
                    put(&mut r.deltas, key, "open", open);
                }
            }
            Field::Flood => {
                if let Some(n) = n {
                    put(&mut r.deltas, key, "alarm", json!(n != 0.0));
                }
            }
            Field::Battery => {
                if let Some(x) = num(positive) {
                    put(&mut r.deltas, key, "battery", json!({"percent": x}));
                }
            }
            Field::InputEvent => {
                presses.entry(key.to_owned()).or_default().0 =
                    Some(v.as_str().unwrap_or_default().to_owned());
            }
            Field::InputCount => {
                presses.entry(key.to_owned()).or_default().1 = v.as_u64();
            }
            Field::Config => r.config = v.as_u64(),
        }
    }
    for (key, [red, green, blue]) in rgb {
        if let (Some(red), Some(green), Some(blue)) = (red, green, blue) {
            put(&mut r.deltas, &key, "rgb", json!([red, green, blue]));
        }
    }
    for (key, (event, count)) in presses {
        if let Some(count) = count {
            r.presses.push(Press {
                key,
                event: event.unwrap_or_default(),
                count,
            });
        }
    }
    r
}

/// The answer of a light (`/light/0`, `/color/0`, `/white/0`, and a light's
/// entry in `/status`) as a status delta.
fn light_delta(kind: CompKind, l: &Value) -> Map<String, Value> {
    let mut d = Map::new();
    if let Some(on) = l["ison"].as_bool() {
        d.insert("output".into(), json!(on));
    }
    let level = if matches!(kind, CompKind::Rgb | CompKind::Rgbw) {
        &l["gain"]
    } else {
        &l["brightness"]
    };
    if let Some(b) = level.as_f64() {
        d.insert("brightness".into(), json!(b));
    }
    if matches!(kind, CompKind::Rgb | CompKind::Rgbw)
        && let (Some(r), Some(g), Some(b)) = (l["red"].as_f64(), l["green"].as_f64(), l["blue"].as_f64())
    {
        d.insert("rgb".into(), json!([r, g, b]));
    }
    if kind == CompKind::Cct
        && let Some(k) = l["temp"].as_f64()
    {
        d.insert("ct".into(), json!(k));
    }
    d
}

/// The answer of a roller (`/roller/0`, and its entry in `/status`).
fn roller_delta(c: &Comp, r: &Value) -> Map<String, Value> {
    let mut d = Map::new();
    if let Some(s) = r["state"].as_str().and_then(cover_state) {
        d.insert("state".into(), json!(s));
    }
    if c.values.iter().any(|v| v == "position")
        && let Some(p) = r.get("current_pos").and_then(number_or_null)
    {
        let p = p.as_f64().filter(|p| *p >= 0.0).map_or(Value::Null, |p| json!(p));
        d.insert("current_pos".into(), p);
    }
    if let Some(p) = r.get("power").and_then(number_or_null) {
        d.insert("apower".into(), p);
    }
    d
}

/// A command's answer as a status delta of its component.
pub fn answer_delta(c: &Comp, answer: &Value) -> Map<String, Value> {
    match c.kind {
        CompKind::Switch => {
            let mut d = Map::new();
            if let Some(on) = answer["ison"].as_bool() {
                d.insert("output".into(), json!(on));
            }
            d
        }
        CompKind::Cover => roller_delta(c, answer),
        k => light_delta(k, answer),
    }
}

/// A whole `/status` as status deltas, with the inputs' counts.
pub fn status_report(p: &Profile, status: &Value) -> Report {
    let mut r = Report::default();
    let meter = |i: u32, d: &mut Map<String, Value>, c: &Comp| {
        let m = &status["meters"][i as usize];
        if c.values.iter().any(|v| v == "power")
            && let Some(v) = m.get("power").and_then(number_or_null)
        {
            d.insert("apower".into(), v);
        }
        if c.values.iter().any(|v| v == "energy")
            && let Some(t) = m["total"].as_f64()
        {
            d.insert("aenergy".into(), json!({"total": t / 60.0}));
        }
    };
    for c in &p.components {
        let i = c.id as usize;
        let mut d = Map::new();
        match c.kind {
            CompKind::Switch => {
                d = answer_delta(c, &status["relays"][i]);
                meter(c.id, &mut d, c);
            }
            CompKind::Cover => d = roller_delta(c, &status["rollers"][i]),
            CompKind::Light | CompKind::Rgb | CompKind::Rgbw | CompKind::Cct => {
                d = light_delta(c.kind, &status["lights"][i]);
                meter(c.id, &mut d, c);
            }
            CompKind::Pm1 => {
                let e = &status["emeters"][i];
                for f in ["power", "voltage", "current"] {
                    if let Some(v) = e.get(f).and_then(number_or_null) {
                        d.insert(if f == "power" { "apower".into() } else { f.into() }, v);
                    }
                }
                if let Some(t) = e["total"].as_f64() {
                    d.insert("aenergy".into(), json!({"total": t}));
                }
                if c.values.iter().any(|v| v == "returned")
                    && let Some(t) = e["total_returned"].as_f64()
                {
                    d.insert("total_returned".into(), json!(t));
                }
            }
            CompKind::Button => {
                let input = &status["inputs"][i];
                if let Some(count) = input["event_cnt"].as_u64() {
                    r.presses.push(Press {
                        key: c.key(),
                        event: input["event"].as_str().unwrap_or_default().to_owned(),
                        count,
                    });
                }
            }
            CompKind::Temperature => {
                let t = &status["tmp"];
                let v = if t["is_valid"].as_bool() == Some(false) {
                    Value::Null
                } else {
                    t.get("tC").and_then(number_or_null).unwrap_or(Value::Null)
                };
                d.insert("tC".into(), v);
            }
            CompKind::Humidity => {
                let h = &status["hum"];
                let v = if h["is_valid"].as_bool() == Some(false) {
                    Value::Null
                } else {
                    h.get("value").and_then(number_or_null).unwrap_or(Value::Null)
                };
                d.insert("rh".into(), v);
            }
            CompKind::Illuminance => {
                if let Some(v) = status["lux"].get("value").and_then(number_or_null) {
                    d.insert("lux".into(), v);
                }
            }
            CompKind::Contact => {
                let s = &status["sensor"];
                let v = match (s["is_valid"].as_bool(), s["state"].as_str()) {
                    (Some(false), _) => Value::Null,
                    (_, Some("open")) => json!(true),
                    (_, Some("close")) => json!(false),
                    _ => Value::Null,
                };
                d.insert("open".into(), v);
            }
            CompKind::Flood => {
                if let Some(f) = status["flood"].as_bool() {
                    d.insert("alarm".into(), json!(f));
                }
            }
            CompKind::DevicePower => {
                let b = &status["bat"];
                let mut bat = Map::new();
                if let Some(v) = b.get("value").and_then(number_or_null) {
                    bat.insert("percent".into(), v);
                }
                if let Some(v) = b.get("voltage").and_then(number_or_null) {
                    bat.insert("V".into(), v);
                }
                d.insert("battery".into(), Value::Object(bat));
            }
            // The first generation has no `em` components: its meters are
            // `pm1` above.
            CompKind::Smoke | CompKind::Em | CompKind::EmData | CompKind::Em1 | CompKind::Em1Data => {}
        }
        if !d.is_empty() {
            r.deltas.insert(c.key(), d);
        }
    }
    r
}

/// The first generation's HTTP request for a command planned as an RPC
/// call of the later generations; `None` for what it cannot do (slats).
pub fn request(g: &Gen1, c: &Comp, plan: &Plan) -> Option<String> {
    let p = &plan.params;
    let rgbw2 = g.kind == "SHRGBW2";
    let base = match c.kind {
        CompKind::Switch => format!("/relay/{}", c.id),
        CompKind::Cover => format!("/roller/{}", c.id),
        CompKind::Rgb | CompKind::Rgbw if rgbw2 => format!("/color/{}", c.id),
        CompKind::Light if rgbw2 => format!("/white/{}", c.id),
        CompKind::Light | CompKind::Rgb | CompKind::Rgbw | CompKind::Cct => format!("/light/{}", c.id),
        _ => return None,
    };
    let mut q = String::new();
    let mut arg = |k: &str, v: String| {
        let _ = write!(q, "{}{k}={v}", if q.is_empty() { '?' } else { '&' });
    };
    match plan.method.rsplit_once('.').map(|(_, m)| m) {
        Some("Toggle") => arg("turn", "toggle".into()),
        Some("Set") => {
            if let Some(on) = p["on"].as_bool() {
                arg("turn", if on { "on" } else { "off" }.into());
            }
            if let Some(b) = p["brightness"].as_u64() {
                let k = if matches!(c.kind, CompKind::Rgb | CompKind::Rgbw) {
                    "gain"
                } else {
                    "brightness"
                };
                arg(k, b.to_string());
            }
            if let Some(rgb) = p["rgb"].as_array() {
                for (k, v) in ["red", "green", "blue"].iter().zip(rgb) {
                    arg(k, v.as_u64()?.to_string());
                }
            }
            if let Some(k) = p["ct"].as_u64() {
                arg("temp", k.to_string());
            }
            if let Some(t) = p["transition_duration"].as_f64() {
                arg("transition", ((t * 1000.0).round() as u64).to_string());
            }
        }
        Some("Open") => arg("go", "open".into()),
        Some("Close") => arg("go", "close".into()),
        Some("Stop") => arg("go", "stop".into()),
        Some("GoToPosition") => {
            let pos = p["pos"].as_u64()?;
            arg("go", "to_pos".into());
            arg("roller_pos", pos.to_string());
        }
        _ => return None,
    }
    if q.is_empty() {
        return None;
    }
    Some(base + &q)
}

/// What to do with an input event: the button event and, for several
/// presses, their count. A short press followed by a long one, and the
/// other way round, have no event of the catalogue.
pub fn press_event(event: &str) -> Option<(&'static str, Option<u32>)> {
    match event {
        "S" => Some(("pressed", None)),
        "SS" => Some(("multi_pressed", Some(2))),
        "SSS" => Some(("multi_pressed", Some(3))),
        "L" => Some(("long_pressed", None)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{self, Expect, OutState, describe, readings};
    use homesm_base::{Data, catalogue::Catalogue};
    use homesm_protocol::{Availability, CommandParams};

    const PM: &str = include_str!("../tests/fixtures/gen1_1pm.json");
    const ROLLER: &str = include_str!("../tests/fixtures/gen1_25_roller.json");
    const RGBW2: &str = include_str!("../tests/fixtures/gen1_rgbw2.json");
    const DUO: &str = include_str!("../tests/fixtures/gen1_duo.json");
    const HT: &str = include_str!("../tests/fixtures/gen1_ht.json");
    const DW2: &str = include_str!("../tests/fixtures/gen1_dw2.json");
    const FLOOD: &str = include_str!("../tests/fixtures/gen1_flood.json");
    const EM3: &str = include_str!("../tests/fixtures/gen1_3em.json");
    const I3: &str = include_str!("../tests/fixtures/gen1_i3.json");

    /// A fixture: `{"shelly": …, "settings": …, "status": …, "cit_d": …, "cit_s": …}`.
    fn load(text: &str) -> (Info1, Profile, Gen1, Value) {
        let v: Value = serde_json::from_str(text).unwrap();
        let info = Info1::parse(&v["shelly"]).unwrap();
        let (p, g) = build(&info, &v["settings"], &v["status"], &v["cit_d"]);
        (info, p, g, v)
    }

    fn check_catalogue(p: &Profile) -> homesm_protocol::Device {
        let d = describe("shelly_x", "a4cf12f45678", p, Availability::Online);
        let cat = Catalogue::get();
        for part in &d.parts {
            if let Some(k) = &part.kind {
                assert!(cat.kind(k).is_some(), "{k}");
            }
            for pc in &part.capabilities {
                let cap = cat.capability(&pc.capability).unwrap();
                for v in &pc.values {
                    assert!(cap.value(v).unwrap().optional, "{}.{v}", pc.capability);
                }
            }
        }
        if let Some(k) = &d.kind {
            assert!(cat.kind(k).is_some(), "{k}");
        }
        d
    }

    fn all(p: &Profile, r: &Report) -> Vec<api::Read> {
        let mut out = Vec::new();
        for (k, d) in &r.deltas {
            if let Some(c) = p.comp(k) {
                out.extend(readings(c, &Value::Object(d.clone())));
            }
        }
        out
    }

    fn get(r: &[api::Read], part: &str, cap: &str, value: &str) -> Option<Data> {
        r.iter()
            .find(|x| x.part == part && x.capability == cap && x.value == value)
            .map(|x| x.data.clone())
    }

    #[test]
    fn shelly_answers_are_read() {
        let v = json!({"type": "SHSW-PM", "mac": "A4CF12F45678", "auth": true,
            "fw": "20230913-112003/v1.14.0-gcb84623", "longid": 1, "num_outputs": 1});
        let i = Info1::parse(&v).unwrap();
        assert_eq!(i.mac, "a4cf12f45678");
        assert!(i.auth);
        assert_eq!(i.version(), "1.14.0");
        assert_eq!(i.model_name(), "1PM");
        assert!(Info1::parse(&json!({"gen": 2, "type": "SHSW-1", "mac": "A4CF12F45678"})).is_none());
        assert!(Info1::parse(&json!({"type": "Plus1PM", "mac": "A4CF12F45678"})).is_none());
        assert!(
            Info1::parse(&json!({"type": "SHHT-1", "mac": "A4CF12F45678", "sleep_mode": true}))
                .unwrap()
                .sleeps
        );
    }

    #[test]
    fn a_relay_with_a_meter_and_a_push_button() {
        let (_, p, g, v) = load(PM);
        let d = check_catalogue(&p);
        assert_eq!(d.model.as_deref(), Some("1PM"));
        assert_eq!(d.model_id.as_deref(), Some("SHSW-PM"));
        assert_eq!(d.kind.as_deref(), Some("switch"));
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(parts, vec!["switch_0", "input_0"]);
        assert_eq!(d.parts[0].label.as_deref(), Some("Kitchen"));
        assert!(!g.sleeps);
        assert_eq!(g.period_s, 15);
        // The relay's own temperature and the power limit are not read.
        let fields: Vec<Field> = g.sensors.iter().map(|s| s.field).collect();
        assert_eq!(
            fields,
            vec![
                Field::Config,
                Field::Output,
                Field::InputEvent,
                Field::InputCount,
                Field::Power,
                Field::EnergyWmin
            ]
        );
        let r = all(&p, &status_report(&p, &v["status"]));
        assert_eq!(get(&r, "switch_0", "onoff", "on"), Some(Data::Bool(false)));
        assert_eq!(
            get(&r, "switch_0", "power_measurement", "power"),
            Some(Data::Number(0.0))
        );
        // 74,074 watt-minutes are 1,234.57 watt-hours.
        let Some(Data::Number(wh)) = get(&r, "switch_0", "energy_meter", "imported") else {
            panic!()
        };
        assert!((wh - 1234.566).abs() < 0.01, "{wh}");
        let rep = coiot_report(&g, &v["cit_s"]);
        let r = all(&p, &rep);
        assert_eq!(get(&r, "switch_0", "onoff", "on"), Some(Data::Bool(true)));
        assert_eq!(
            get(&r, "switch_0", "power_measurement", "power"),
            Some(Data::Number(41.2))
        );
        assert_eq!(rep.config, Some(2));
        assert_eq!(
            rep.presses,
            vec![Press {
                key: "input:0".into(),
                event: "S".into(),
                count: 5
            }]
        );
    }

    fn cmd(cap: &str, command: &str, args: Value) -> CommandParams {
        serde_json::from_value(json!({
            "op": "op_1", "device": "shelly_x", "part": "x", "capability": cap, "command": command,
            "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}
        }))
        .unwrap()
    }

    fn path(g: &Gen1, p: &Profile, key: &str, cap: &str, command: &str, args: Value) -> Option<String> {
        let c = p.comp(key).unwrap();
        let plan = api::plan(c, &cmd(cap, command, args)).unwrap();
        request(g, c, &plan)
    }

    #[test]
    fn commands_become_http_requests() {
        let (_, p, g, _) = load(PM);
        assert_eq!(
            path(&g, &p, "switch:0", "onoff", "turn_on", json!({})).as_deref(),
            Some("/relay/0?turn=on")
        );
        assert_eq!(
            path(&g, &p, "switch:0", "onoff", "toggle", json!({})).as_deref(),
            Some("/relay/0?turn=toggle")
        );
        let (_, p, g, _) = load(RGBW2);
        assert_eq!(
            path(
                &g,
                &p,
                "rgb:0",
                "color",
                "set_color",
                json!({"color": {"rgb": "#ff8000"}})
            )
            .as_deref(),
            Some("/color/0?red=255&green=128&blue=0")
        );
        assert_eq!(
            path(
                &g,
                &p,
                "rgb:0",
                "level",
                "set_level",
                json!({"level": 40, "transition": "PT2S"})
            )
            .as_deref(),
            Some("/color/0?turn=on&gain=40&transition=2000")
        );
        let (_, p, g, _) = load(DUO);
        assert_eq!(
            path(
                &g,
                &p,
                "cct:0",
                "color_temperature",
                "set_color_temperature",
                json!({"kelvin": 3000})
            )
            .as_deref(),
            Some("/light/0?temp=3000")
        );
        let (_, p, g, _) = load(ROLLER);
        assert_eq!(
            path(
                &g,
                &p,
                "cover:0",
                "window_covering",
                "set_position",
                json!({"position": 30})
            )
            .as_deref(),
            Some("/roller/0?go=to_pos&roller_pos=30")
        );
        assert_eq!(
            path(&g, &p, "cover:0", "window_covering", "close", json!({})).as_deref(),
            Some("/roller/0?go=close")
        );
    }

    #[test]
    fn an_answer_confirms_a_command() {
        let (_, p, _, _) = load(PM);
        let c = p.comp("switch:0").unwrap();
        let plan = api::plan(c, &cmd("onoff", "turn_on", json!({}))).unwrap();
        let mut s = OutState::default();
        s.apply(&Value::Object(answer_delta(
            c,
            &json!({"ison": true, "has_timer": false}),
        )));
        assert_eq!(plan.expect.met(&s), Some(false));
        let (_, p, _, _) = load(ROLLER);
        let c = p.comp("cover:0").unwrap();
        let goal = Expect {
            cover: Some(api::CoverGoal::Position(30.0)),
            ..Default::default()
        };
        let mut s = OutState::default();
        s.apply(&Value::Object(answer_delta(
            c,
            &json!({"state": "close", "current_pos": 80}),
        )));
        assert_eq!(goal.met(&s), None, "still moving");
        s.apply(&Value::Object(answer_delta(
            c,
            &json!({"state": "stop", "current_pos": 30}),
        )));
        assert_eq!(goal.met(&s), Some(false));
    }

    #[test]
    fn a_shutter_in_roller_mode() {
        let (_, p, g, v) = load(ROLLER);
        let d = check_catalogue(&p);
        assert_eq!(d.kind.as_deref(), Some("shutter"));
        assert_eq!(d.parts[0].part, "cover_0");
        let r = all(&p, &status_report(&p, &v["status"]));
        assert_eq!(
            get(&r, "cover_0", "window_covering", "position"),
            Some(Data::Number(100.0))
        );
        assert_eq!(
            get(&r, "cover_0", "window_covering", "moving"),
            Some(Data::Text("stopped".into()))
        );
        let r = all(&p, &coiot_report(&g, &v["cit_s"]));
        assert_eq!(
            get(&r, "cover_0", "window_covering", "moving"),
            Some(Data::Text("closing".into()))
        );
        assert_eq!(
            get(&r, "cover_0", "window_covering", "position"),
            Some(Data::Number(64.0))
        );
    }

    #[test]
    fn lights_of_each_kind() {
        let (_, p, g, v) = load(RGBW2);
        let d = check_catalogue(&p);
        assert_eq!(d.kind.as_deref(), Some("light"));
        assert_eq!(g.mode.as_deref(), Some("color"));
        let r = all(&p, &coiot_report(&g, &v["cit_s"]));
        assert_eq!(
            get(&r, "rgb_0", "color", "color"),
            Some(Data::Color(homesm_base::Color::rgb(255, 0, 64)))
        );
        assert_eq!(get(&r, "rgb_0", "level", "level"), Some(Data::Number(80.0)));
        let (_, p, g, v) = load(DUO);
        let d = check_catalogue(&p);
        let ct = d.parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "color_temperature")
            .unwrap();
        assert_eq!(ct.limits["kelvin"].min, Some(2700.0));
        let r = all(&p, &coiot_report(&g, &v["cit_s"]));
        assert_eq!(
            get(&r, "cct_0", "color_temperature", "kelvin"),
            Some(Data::Number(4000.0))
        );
        assert_eq!(get(&r, "cct_0", "level", "level"), Some(Data::Number(55.0)));
    }

    #[test]
    fn sensors_that_sleep() {
        let (_, p, g, v) = load(HT);
        let d = check_catalogue(&p);
        assert_eq!(d.kind.as_deref(), Some("climate_sensor"));
        assert!(g.sleeps);
        assert_eq!(g.period_s, 6 * 3600);
        let r = all(&p, &coiot_report(&g, &v["cit_s"]));
        assert_eq!(
            get(&r, "temperature_0", "temperature_measurement", "temperature"),
            Some(Data::Number(21.75))
        );
        assert_eq!(
            get(&r, "humidity_0", "humidity_measurement", "humidity"),
            Some(Data::Number(48.5))
        );
        assert_eq!(get(&r, "device", "battery", "level"), Some(Data::Number(87.0)));
        let (_, p, g, v) = load(DW2);
        let d = check_catalogue(&p);
        assert_eq!(d.kind.as_deref(), Some("contact_sensor"));
        assert!(
            d.parts
                .iter()
                .any(|x| x.kind.as_deref() == Some("contact_sensor"))
        );
        let r = all(&p, &coiot_report(&g, &v["cit_s"]));
        assert_eq!(get(&r, "contact_0", "contact", "open"), Some(Data::Bool(true)));
        assert_eq!(
            get(&r, "illuminance_0", "illuminance_measurement", "illuminance"),
            Some(Data::Number(310.0))
        );
        let r = all(&p, &status_report(&p, &v["status"]));
        assert_eq!(get(&r, "contact_0", "contact", "open"), Some(Data::Bool(false)));
        let (_, p, g, v) = load(FLOOD);
        let d = check_catalogue(&p);
        assert_eq!(d.kind.as_deref(), Some("leak_sensor"));
        let r = all(&p, &coiot_report(&g, &v["cit_s"]));
        assert_eq!(get(&r, "flood_0", "water_leak", "leak"), Some(Data::Bool(true)));
        // 999 is "cannot be read".
        assert_eq!(
            get(&r, "temperature_0", "temperature_measurement", "temperature"),
            Some(Data::Null)
        );
    }

    /// A first-generation EM: two meters, each with its energy drawn and
    /// its energy returned in watt-hours (`total`, `total_returned`), and a
    /// power signed as the device gives it.
    #[test]
    fn an_em_s_energy_returned_is_exported() {
        let mut v: Value = serde_json::from_str(EM3).unwrap();
        v["shelly"]["type"] = json!("SHEM");
        v["shelly"]["num_emeters"] = json!(2);
        v["status"]["emeters"] = json!([
            {"power": -820.5, "reactive": 12.0, "voltage": 231.2, "is_valid": true,
                "total": 5120.5, "total_returned": 9876.25},
            {"power": 0.0, "reactive": 0.0, "voltage": 231.2, "is_valid": true,
                "total": 15.0, "total_returned": 0.0}
        ]);
        let info = Info1::parse(&v["shelly"]).unwrap();
        let (p, _) = build(&info, &v["settings"], &v["status"], &json!({}));
        let d = check_catalogue(&p);
        let r = all(&p, &status_report(&p, &v["status"]));
        for (part, drawn, returned) in [("pm1_0", 5120.5, 9876.25), ("pm1_1", 15.0, 0.0)] {
            assert_eq!(
                get(&r, part, "energy_meter", "imported"),
                Some(Data::Number(drawn))
            );
            assert_eq!(
                get(&r, part, "energy_meter", "exported"),
                Some(Data::Number(returned))
            );
            let x = d.parts.iter().find(|x| x.part == part).unwrap();
            let meter = x
                .capabilities
                .iter()
                .find(|c| c.capability == "energy_meter")
                .unwrap();
            assert_eq!(meter.values, ["exported"]);
        }
        assert_eq!(
            get(&r, "pm1_0", "power_measurement", "power"),
            Some(Data::Number(-820.5))
        );
    }

    #[test]
    fn energy_meters_and_buttons() {
        let (_, p, g, v) = load(EM3);
        let d = check_catalogue(&p);
        let meters = d
            .parts
            .iter()
            .filter(|x| x.kind.as_deref() == Some("power_meter"))
            .count();
        assert_eq!(meters, 3);
        let r = all(&p, &coiot_report(&g, &v["cit_s"]));
        assert_eq!(
            get(&r, "pm1_2", "power_measurement", "power"),
            Some(Data::Number(512.3))
        );
        assert_eq!(
            get(&r, "pm1_0", "energy_meter", "imported"),
            Some(Data::Number(10_500.5))
        );
        // Each meter's energy returned, in the unit its description gives.
        for part in ["pm1_0", "pm1_1", "pm1_2"] {
            assert_eq!(
                get(&r, part, "energy_meter", "exported"),
                Some(Data::Number(0.0)),
                "{part}"
            );
            let x = d.parts.iter().find(|x| x.part == part).unwrap();
            let meter = x
                .capabilities
                .iter()
                .find(|c| c.capability == "energy_meter")
                .unwrap();
            assert_eq!(meter.values, ["exported"]);
        }
        let returned = g.sensors.iter().find(|s| s.id == 4207).unwrap();
        assert_eq!(returned.field, Field::ReturnedWh);
        let rep = coiot_report(&g, &json!({"G": [[0, 4106, 10_600.0], [0, 4107, 250.5]]}));
        let later = all(&p, &rep);
        assert_eq!(
            get(&later, "pm1_0", "energy_meter", "imported"),
            Some(Data::Number(10_600.0))
        );
        assert_eq!(
            get(&later, "pm1_0", "energy_meter", "exported"),
            Some(Data::Number(250.5))
        );
        // A whole status, as it is read at the start: its total and its
        // total returned, both in watt-hours.
        let mut status = v["status"].clone();
        status["emeters"][1]["total_returned"] = json!(1234.5);
        let whole = all(&p, &status_report(&p, &status));
        assert_eq!(
            get(&whole, "pm1_1", "energy_meter", "imported"),
            Some(Data::Number(8200.0))
        );
        assert_eq!(
            get(&whole, "pm1_1", "energy_meter", "exported"),
            Some(Data::Number(1234.5))
        );
        assert_eq!(
            get(&r, "pm1_1", "power_measurement", "current"),
            Some(Data::Number(0.42))
        );
        let (_, p, g, v) = load(I3);
        let d = check_catalogue(&p);
        assert_eq!(d.parts.len(), 3);
        assert!(d.parts.iter().all(|x| x.capabilities[0].capability == "button"));
        let rep = coiot_report(&g, &v["cit_s"]);
        assert_eq!(rep.presses.len(), 3);
        assert_eq!(rep.presses[1].event, "SS");
        assert_eq!(press_event("SS"), Some(("multi_pressed", Some(2))));
        assert_eq!(press_event("SL"), None);
    }

    #[test]
    fn the_coiot_settings_are_checked() {
        let on = json!({"coiot": {"enabled": true, "update_period": 15, "peer": ""}});
        assert!(check_coiot("Kitchen", &on, Some("192.168.1.5")).is_ok());
        let off = json!({"coiot": {"enabled": false}});
        assert!(
            check_coiot("Kitchen", &off, None)
                .unwrap_err()
                .contains("switch on CoIoT")
        );
        let here = json!({"coiot": {"enabled": true, "peer": "192.168.1.5:5683"}});
        assert!(check_coiot("Kitchen", &here, Some("192.168.1.5")).is_ok());
        let elsewhere = json!({"coiot": {"enabled": true, "peer": "192.168.1.9"}});
        let e = check_coiot("Kitchen", &elsewhere, Some("192.168.1.5")).unwrap_err();
        assert!(
            e.contains("only to 192.168.1.9") && e.contains("192.168.1.5:5683"),
            "{e}"
        );
    }

    #[test]
    fn a_gen1_profile_round_trips_through_its_file_form() {
        let (_, _, g, _) = load(PM);
        let text = serde_json::to_string(&g).unwrap();
        let back: Gen1 = serde_json::from_str(&text).unwrap();
        assert_eq!(back, g);
    }
}
