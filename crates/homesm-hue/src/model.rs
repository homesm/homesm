//! A bridge's resources as this module keeps them, and what they become:
//! devices with parts and capabilities, readings, button events, and the
//! requests that carry out commands (`docs/modules/hue.md`).
//!
//! Each resource keeps only the fields this module reads; an update from
//! the event stream is merged into it field by field.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use homesm_base::{Color, Data};
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Limits, Part, PartCapability, RpcError, Versions, code,
};
use serde::Deserialize;
use serde_json::{Value, json};

/// The resource types read at each connection.
pub const TYPES: &[&str] = &[
    "device",
    "light",
    "grouped_light",
    "room",
    "zone",
    "scene",
    "motion",
    "temperature",
    "light_level",
    "contact",
    "button",
    "relative_rotary",
    "device_power",
    "zigbee_connectivity",
    "zgp_connectivity",
];
/// Resources kept per bridge, at most; more are left out.
pub const MAX_RESOURCES: usize = 2000;
/// Scenes offered per room or zone, at most.
pub const MAX_SCENES: usize = 100;
/// The widest colour temperature the catalogue takes, in kelvin.
const KELVIN_MIN: f64 = 1000.0;
const KELVIN_MAX: f64 = 10_000.0;

/// One resource, with the fields this module reads.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Res {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "type", default)]
    pub rtype: String,
    pub owner: Option<Value>,
    pub metadata: Option<Value>,
    pub product_data: Option<Value>,
    pub services: Option<Value>,
    pub children: Option<Value>,
    pub identify: Option<Value>,
    pub on: Option<Value>,
    pub dimming: Option<Value>,
    pub color: Option<Value>,
    pub color_temperature: Option<Value>,
    pub effects: Option<Value>,
    pub motion: Option<Value>,
    pub temperature: Option<Value>,
    pub light: Option<Value>,
    pub contact_report: Option<Value>,
    pub button: Option<Value>,
    pub relative_rotary: Option<Value>,
    pub power_state: Option<Value>,
    pub status: Option<Value>,
    pub mac_address: Option<Value>,
    pub group: Option<Value>,
}

/// Merges `b` into `a`: objects key by key, anything else replaced.
fn deep(a: &mut Value, b: Value) {
    match b {
        Value::Object(bo) if a.is_object() => {
            if let Value::Object(ao) = a {
                for (k, v) in bo {
                    match ao.get_mut(&k) {
                        Some(x) => deep(x, v),
                        None => {
                            ao.insert(k, v);
                        }
                    }
                }
            }
        }
        b => *a = b,
    }
}

fn merge(into: &mut Option<Value>, patch: Option<Value>) {
    if let Some(p) = patch {
        match into {
            Some(v) => deep(v, p),
            None => *into = Some(p),
        }
    }
}

macro_rules! fields {
    ($m:ident) => {
        $m!(owner metadata product_data services children identify on dimming color
            color_temperature effects motion temperature light contact_report button
            relative_rotary power_state status mac_address group)
    };
}

impl Res {
    /// Takes what an update says.
    pub fn merge(&mut self, p: Res) {
        macro_rules! m {
            ($($f:ident)*) => { $( merge(&mut self.$f, p.$f); )* };
        }
        fields!(m);
    }

    /// The fields an update carries.
    pub fn keys(&self) -> BTreeSet<&'static str> {
        let mut out = BTreeSet::new();
        macro_rules! k {
            ($($f:ident)*) => { $( if self.$f.is_some() { out.insert(stringify!($f)); } )* };
        }
        fields!(k);
        out
    }

    /// Whether an update changes what devices look like rather than only
    /// their state: names, services, rooms, scenes, ranges.
    pub fn structural(&self) -> bool {
        let has = |v: &Option<Value>, k: &str| v.as_ref().is_some_and(|v| v.get(k).is_some());
        self.metadata.is_some()
            || self.services.is_some()
            || self.children.is_some()
            || self.product_data.is_some()
            || self.group.is_some()
            || has(&self.color_temperature, "mirek_schema")
            || has(&self.effects, "effect_values")
            || has(&self.button, "event_values")
    }
}

fn at<'a>(v: &'a Option<Value>, ptr: &str) -> Option<&'a Value> {
    v.as_ref()?.pointer(ptr)
}
fn text<'a>(v: &'a Option<Value>, ptr: &str) -> Option<&'a str> {
    at(v, ptr)?.as_str()
}
fn num(v: &Option<Value>, ptr: &str) -> Option<f64> {
    at(v, ptr)?.as_f64().filter(|n| n.is_finite())
}
fn flag(v: &Option<Value>, ptr: &str) -> Option<bool> {
    at(v, ptr)?.as_bool()
}

/// `[{"rid": …, "rtype": …}]`.
fn refs(v: &Option<Value>) -> Vec<(String, String)> {
    v.as_ref()
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|r| Some((r["rid"].as_str()?.to_owned(), r["rtype"].as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn cut(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

/// What a resource feeds.
#[derive(Debug, Clone, PartialEq)]
pub enum Role {
    Light,
    Group,
    /// A scene of the room or zone whose device and part this is.
    Scene,
    Motion,
    Temperature,
    LightLevel,
    Contact,
    Battery,
    Connectivity,
    /// A button; `initial` when its first report of a press is the press
    /// (switches that report nothing on release).
    Button {
        initial: bool,
    },
    /// The Tap dial's ring: parts `turn_right` and `turn_left`.
    Rotary,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bind {
    pub device: String,
    pub part: String,
    pub role: Role,
}

/// Where a part's commands go.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PartRef {
    /// The light or grouped_light, and its type.
    pub light: Option<(String, &'static str)>,
    /// The device resource, for identify.
    pub device: Option<String>,
    /// The scenes offered, by the name shown, with their ids.
    pub scenes: Vec<(String, String)>,
    /// The lowest brightness the light shows, in percent.
    pub min_dim: f64,
    /// The light's range in mireds.
    pub mirek: Option<(f64, f64)>,
}

/// A reading made from a resource.
#[derive(Debug, Clone, PartialEq)]
pub struct Out {
    pub device: String,
    pub part: String,
    pub capability: &'static str,
    pub value: &'static str,
    pub data: Data,
    /// When the device reported it, when the bridge says.
    pub at: Option<i64>,
}

/// A button event made from an update.
#[derive(Debug, Clone, PartialEq)]
pub struct Press {
    pub device: String,
    pub part: String,
    pub event: &'static str,
    pub count: Option<u32>,
}

/// What a command must see to be confirmed.
#[derive(Debug, Clone, PartialEq)]
pub enum Want {
    On(bool),
    Brightness(f64),
    Xy(f64, f64),
    Mirek(f64),
    Effect(String),
    SceneActive,
}

/// A command as a request to the bridge.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub path: String,
    pub body: Value,
    /// The resource whose reports confirm it.
    pub rid: String,
    pub wants: Vec<Want>,
}

#[derive(Debug, Default)]
pub struct Model {
    pub res: HashMap<String, Res>,
    /// Resource id → what it feeds.
    pub binds: HashMap<String, Vec<Bind>>,
    /// The devices as described, by device id.
    pub devices: BTreeMap<String, Device>,
    /// (device, part) → where its commands go.
    pub parts: HashMap<(String, String), PartRef>,
    /// Resources left out because of [`MAX_RESOURCES`].
    pub dropped: usize,
}

/// The device id of a resource.
pub fn device_id(rid: &str) -> String {
    format!("hue_{rid}")
}

/// Buttons named by what they do, for the dimmer switches: (model, control
/// id, part).
const BUTTON_NAMES: &[(&str, u64, &str)] = &[
    ("RWL020", 1, "on"),
    ("RWL020", 2, "up"),
    ("RWL020", 3, "down"),
    ("RWL020", 4, "off"),
    ("RWL021", 1, "on"),
    ("RWL021", 2, "up"),
    ("RWL021", 3, "down"),
    ("RWL021", 4, "off"),
    ("RWL022", 1, "on_off"),
    ("RWL022", 2, "up"),
    ("RWL022", 3, "down"),
    ("RWL022", 4, "hue"),
];
/// Switches that report a press only as it starts (Hue Tap, and switches of
/// other makers that use Zigbee Green Power).
const PRESS_ON_INITIAL: &[&str] = &["ZGPSWITCH", "SWT001", "FOHSWITCH"];

/// sRGB, 0-255 per channel, as CIE 1931 xy.
pub fn rgb_to_xy(r: u8, g: u8, b: u8) -> (f64, f64) {
    let lin = |c: u8| {
        let c = c as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = (lin(r), lin(g), lin(b));
    let x = r * 0.4124 + g * 0.3576 + b * 0.1805;
    let y = r * 0.2126 + g * 0.7152 + b * 0.0722;
    let z = r * 0.0193 + g * 0.1192 + b * 0.9505;
    let sum = x + y + z;
    if sum <= 0.0 {
        // Black has no colour: the white point.
        return (0.3127, 0.3290);
    }
    (round4(x / sum), round4(y / sum))
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

/// A colour as xy.
pub fn to_xy(c: &Color) -> Option<(f64, f64)> {
    if let Some([x, y]) = c.xy {
        return Some((x, y));
    }
    let (r, g, b) = c.to_rgb()?;
    Some(rgb_to_xy(r, g, b))
}

/// lux from the bridge's light level, 10,000 × log10(lux) + 1.
pub fn lux(level: f64) -> f64 {
    if level <= 0.0 {
        return 0.0;
    }
    10f64.powf((level - 1.0) / 10_000.0).round()
}

fn kelvin(mirek: f64) -> f64 {
    (1_000_000.0 / mirek).round()
}

impl Model {
    /// Takes the resources read at a connection.
    pub fn load(&mut self, resources: Vec<Res>) {
        self.res.clear();
        self.dropped = 0;
        for r in resources {
            self.insert(r);
        }
        self.rebuild();
    }

    /// Adds a resource, within [`MAX_RESOURCES`].
    pub fn insert(&mut self, r: Res) -> bool {
        if r.id.is_empty() {
            return false;
        }
        if self.res.len() >= MAX_RESOURCES && !self.res.contains_key(&r.id) {
            self.dropped += 1;
            return false;
        }
        self.res.insert(r.id.clone(), r);
        true
    }

    /// Describes every device anew.
    pub fn rebuild(&mut self) {
        let mut b = Build::default();
        let mut room_of: HashMap<&str, &str> = HashMap::new();
        for r in self.res.values().filter(|r| r.rtype == "room") {
            if let Some(name) = text(&r.metadata, "/name") {
                for (rid, rtype) in refs(&r.children) {
                    if rtype == "device"
                        && let Some(d) = self.res.get(&rid)
                    {
                        room_of.insert(d.id.as_str(), name);
                    }
                }
            }
        }
        let mut ids: Vec<&String> = self
            .res
            .values()
            .filter(|r| r.rtype == "device")
            .map(|r| &r.id)
            .collect();
        ids.sort();
        for id in ids {
            if let Some(d) = self.res.get(id) {
                self.describe_device(d, room_of.get(id.as_str()).copied(), &mut b);
            }
        }
        let mut groups: Vec<&Res> = self
            .res
            .values()
            .filter(|r| r.rtype == "room" || r.rtype == "zone")
            .collect();
        groups.sort_by(|a, b| a.id.cmp(&b.id));
        for g in groups {
            self.describe_group(g, &mut b);
        }
        self.devices = b.devices;
        self.binds = b.binds;
        self.parts = b.parts;
    }

    fn services<'a>(&'a self, d: &Res, rtype: &str) -> Vec<&'a Res> {
        refs(&d.services)
            .into_iter()
            .filter(|(_, t)| t == rtype)
            .filter_map(|(rid, _)| self.res.get(&rid))
            .collect()
    }

    fn light_caps(&self, l: &Res) -> (Vec<PartCapability>, PartRef) {
        let mut caps = vec![PartCapability::new("onoff")];
        let mut pr = PartRef {
            light: Some((l.id.clone(), "light")),
            min_dim: num(&l.dimming, "/min_dim_level").unwrap_or(0.0),
            ..Default::default()
        };
        if l.dimming.is_some() {
            caps.push(PartCapability::new("level").with_features(&["transition"]));
        }
        if l.color.is_some() {
            caps.push(PartCapability::new("color"));
        }
        if l.color_temperature.is_some() {
            let lo = num(&l.color_temperature, "/mirek_schema/mirek_minimum").unwrap_or(153.0);
            let hi = num(&l.color_temperature, "/mirek_schema/mirek_maximum").unwrap_or(500.0);
            if lo > 0.0 && hi >= lo {
                pr.mirek = Some((lo, hi));
                caps.push(PartCapability::new("color_temperature").with_limit(
                    "kelvin",
                    Limits::range(
                        kelvin(hi).clamp(KELVIN_MIN, KELVIN_MAX),
                        kelvin(lo).clamp(KELVIN_MIN, KELVIN_MAX),
                    ),
                ));
            }
        }
        let effects = effect_options(l);
        if !effects.is_empty() {
            caps.push(
                PartCapability::new("light_effect").with_limit("effect", Limits::new().options(effects)),
            );
        }
        (caps, pr)
    }

    fn describe_device(&self, d: &Res, room: Option<&str>, b: &mut Build) {
        let archetype = text(&d.product_data, "/product_archetype").unwrap_or_default();
        if archetype.starts_with("bridge") {
            return;
        }
        let id = device_id(&d.id);
        let model_id = text(&d.product_data, "/model_id").unwrap_or_default();
        let lights = self.services(d, "light");
        let motions = self.services(d, "motion");
        let temps = self.services(d, "temperature");
        let levels = self.services(d, "light_level");
        let contacts = self.services(d, "contact");
        let buttons = self.services(d, "button");
        let rotaries = self.services(d, "relative_rotary");
        let powers = self.services(d, "device_power");
        let mut conns = self.services(d, "zigbee_connectivity");
        conns.extend(self.services(d, "zgp_connectivity"));

        let mut main = Vec::new();
        let mut main_ref = PartRef {
            device: Some(d.id.clone()),
            ..Default::default()
        };
        let mut parts: Vec<Part> = Vec::new();
        let mut bind = |rid: &str, part: &str, role: Role| {
            b.binds.entry(rid.to_owned()).or_default().push(Bind {
                device: id.clone(),
                part: part.to_owned(),
                role,
            });
        };
        for (n, l) in lights.iter().enumerate() {
            let (caps, pr) = self.light_caps(l);
            if n == 0 {
                main.extend(caps);
                main_ref.light = pr.light;
                main_ref.min_dim = pr.min_dim;
                main_ref.mirek = pr.mirek;
                bind(&l.id, "main", Role::Light);
            } else {
                let part = format!("light_{}", n + 1);
                bind(&l.id, &part, Role::Light);
                b.parts.insert((id.clone(), part.clone()), pr);
                parts.push(Part::new(part, caps).label(text(&l.metadata, "/name").map(|n| cut(n, 60))));
            }
        }
        let sensors: [(&str, &Vec<&Res>, &str, Role); 4] = [
            ("motion", &motions, "occupancy", Role::Motion),
            (
                "temperature",
                &temps,
                "temperature_measurement",
                Role::Temperature,
            ),
            (
                "light_level",
                &levels,
                "illuminance_measurement",
                Role::LightLevel,
            ),
            ("contact", &contacts, "contact", Role::Contact),
        ];
        for (name, list, cap, role) in sensors {
            for (n, s) in list.iter().enumerate() {
                if n == 0 {
                    main.push(PartCapability::new(cap));
                    bind(&s.id, "main", role.clone());
                } else {
                    let part = format!("{name}_{}", n + 1);
                    bind(&s.id, &part, role.clone());
                    parts.push(Part::new(part, vec![PartCapability::new(cap)]));
                }
            }
        }
        if let Some(p) = powers.first() {
            main.push(PartCapability::new("battery").with_values(&["level", "low"]));
            bind(&p.id, "main", Role::Battery);
        }
        if d.identify.is_some() && !lights.is_empty() {
            main.push(PartCapability::new("identify"));
        }
        let mut used = BTreeSet::new();
        let press_on_initial = PRESS_ON_INITIAL.contains(&model_id);
        for (n, btn) in buttons.iter().enumerate() {
            let control = at(&btn.metadata, "/control_id").and_then(Value::as_u64);
            let named = control.and_then(|c| {
                BUTTON_NAMES
                    .iter()
                    .find(|(m, id, _)| *m == model_id && *id == c)
                    .map(|(_, _, p)| (*p).to_owned())
            });
            let mut part = named.unwrap_or_else(|| format!("button_{}", control.unwrap_or(n as u64 + 1)));
            if !used.insert(part.clone()) {
                part = format!("button_{}", n + 1);
                used.insert(part.clone());
            }
            let values: Vec<&str> = at(&btn.button, "/event_values")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let initial = press_on_initial || (!values.is_empty() && !values.contains(&"short_release"));
            let mut features = Vec::new();
            if values.contains(&"double_short_release") {
                features.push("multi_press");
            }
            if (values.is_empty() && !press_on_initial) || values.contains(&"long_press") {
                features.push("long_press");
            }
            bind(&btn.id, &part, Role::Button { initial });
            parts.push(Part::new(
                part,
                vec![PartCapability::new("button").with_features(&features)],
            ));
        }
        if let Some(r) = rotaries.first() {
            bind(&r.id, "turn_right", Role::Rotary);
            for part in ["turn_right", "turn_left"] {
                parts.push(Part::new(part, vec![PartCapability::new("button")]));
            }
        }
        let conn = conns.first();
        if let Some(c) = conn {
            bind(&c.id, "", Role::Connectivity);
        }
        if !main.is_empty() {
            parts.insert(
                0,
                Part::new("main", main).label(text(&d.metadata, "/name").map(|n| cut(n, 60))),
            );
            b.parts.insert((id.clone(), "main".into()), main_ref);
        }
        if parts.is_empty() {
            return;
        }
        let kind = if !lights.is_empty() {
            let plug = archetype == "plug"
                || lights
                    .iter()
                    .any(|l| text(&l.metadata, "/archetype") == Some("plug"));
            Some(if plug { "plug" } else { "light" })
        } else if !motions.is_empty() {
            Some("motion_sensor")
        } else if !contacts.is_empty() {
            Some("contact_sensor")
        } else if !buttons.is_empty() || !rotaries.is_empty() {
            Some("remote")
        } else if !temps.is_empty() {
            Some("climate_sensor")
        } else if !levels.is_empty() {
            Some("light_sensor")
        } else {
            None
        };
        let ieee = conn
            .and_then(|c| c.mac_address.as_ref())
            .and_then(Value::as_str)
            .filter(|m| m.len() == 23);
        let identifiers = vec![match ieee {
            Some(m) => Identifier::new("zigbee_ieee", m.to_ascii_lowercase()),
            None => Identifier::new("vendor", format!("hue:{}", d.id)),
        }];
        let availability = match conn.and_then(|c| c.status.as_ref()).and_then(Value::as_str) {
            Some("connected") | None => Availability::Online,
            Some(_) => Availability::Offline,
        };
        let software = text(&d.product_data, "/software_version").map(str::to_owned);
        b.devices.insert(
            id.clone(),
            Device::new(id, identifiers, availability, parts)
                .maker(text(&d.product_data, "/manufacturer_name").map(|s| cut(s, 100)))
                .model(text(&d.product_data, "/product_name").map(|s| cut(s, 100)))
                .model_id((!model_id.is_empty()).then(|| cut(model_id, 100)))
                .versions(software.map(|s| Versions::new().software(s)))
                .kind(kind)
                .suggested_room(room.map(|r| cut(r, 100))),
        );
    }

    fn describe_group(&self, g: &Res, b: &mut Build) {
        let Some(light) = self.services(g, "grouped_light").into_iter().next() else {
            return;
        };
        let room = g.rtype == "room";
        let id = device_id(&g.id);
        let name = text(&g.metadata, "/name").map(|n| cut(n, 60));
        let mut caps = vec![PartCapability::new("onoff")];
        if light.dimming.is_some() {
            caps.push(PartCapability::new("level").with_features(&["transition"]));
        }
        let mut scenes: Vec<(&str, &str)> = self
            .res
            .values()
            .filter(|s| s.rtype == "scene" && text(&s.group, "/rid") == Some(g.id.as_str()))
            .map(|s| (text(&s.metadata, "/name").unwrap_or("Scene"), s.id.as_str()))
            .collect();
        scenes.sort();
        scenes.truncate(MAX_SCENES);
        let names: Vec<String> = scenes.iter().map(|(n, _)| cut(n, 50)).collect();
        let mut offered = Vec::new();
        for (i, (_, rid)) in scenes.iter().enumerate() {
            let same = names[..i].iter().filter(|n| **n == names[i]).count();
            let shown = if same == 0 {
                names[i].clone()
            } else {
                format!("{} ({})", names[i], same + 1)
            };
            offered.push((shown, (*rid).to_owned()));
        }
        if !offered.is_empty() {
            caps.push(
                PartCapability::new("stored_scenes")
                    .with_values(&["current"])
                    .with_limit(
                        "current",
                        Limits::new().options(offered.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>()),
                    ),
            );
        }
        let mut bind = |rid: &str, role: Role| {
            b.binds.entry(rid.to_owned()).or_default().push(Bind {
                device: id.clone(),
                part: "main".into(),
                role,
            });
        };
        bind(&light.id, Role::Group);
        for (_, rid) in &offered {
            bind(rid, Role::Scene);
        }
        b.parts.insert(
            (id.clone(), "main".into()),
            PartRef {
                light: Some((light.id.clone(), "grouped_light")),
                scenes: offered,
                ..Default::default()
            },
        );
        b.devices.insert(
            id.clone(),
            Device::new(
                id,
                vec![Identifier::new("vendor", format!("hue:{}", g.id))],
                Availability::Online,
                vec![Part::new("main", caps).label(name.clone())],
            )
            .maker("Signify")
            .model(if room { "Hue room" } else { "Hue zone" })
            .kind("light")
            .suggested_room(if room { name } else { None }),
        );
    }

    /// The devices a resource belongs to.
    pub fn devices_of(&self, rid: &str) -> BTreeSet<String> {
        self.binds
            .get(rid)
            .map(|b| b.iter().map(|b| b.device.clone()).collect())
            .unwrap_or_default()
    }

    /// A device's availability from its connectivity resource.
    pub fn availability(&self, rid: &str) -> Option<(String, Availability)> {
        let b = self
            .binds
            .get(rid)?
            .iter()
            .find(|b| b.role == Role::Connectivity)?;
        let r = self.res.get(rid)?;
        let a = match r.status.as_ref().and_then(Value::as_str) {
            Some("connected") => Availability::Online,
            _ => Availability::Offline,
        };
        Some((b.device.clone(), a))
    }

    /// The readings a resource gives: all of them, or those of the fields
    /// in `only` (an update).
    pub fn readings(&self, rid: &str, only: Option<&BTreeSet<&'static str>>) -> Vec<Out> {
        let mut out = Vec::new();
        let (Some(binds), Some(r)) = (self.binds.get(rid), self.res.get(rid)) else {
            return out;
        };
        let has = |k: &str| only.is_none_or(|o| o.contains(k));
        for b in binds {
            let mut push = |capability: &'static str, value: &'static str, data: Data, at: Option<i64>| {
                out.push(Out {
                    device: b.device.clone(),
                    part: b.part.clone(),
                    capability,
                    value,
                    data,
                    at,
                });
            };
            match b.role {
                Role::Light | Role::Group => {
                    if has("on")
                        && let Some(on) = flag(&r.on, "/on")
                    {
                        push("onoff", "on", Data::Bool(on), None);
                    }
                    if has("dimming")
                        && let Some(bri) = num(&r.dimming, "/brightness")
                    {
                        push(
                            "level",
                            "level",
                            Data::Number(bri.clamp(0.0, 100.0).round()),
                            None,
                        );
                    }
                    if b.role == Role::Group {
                        continue;
                    }
                    if has("color")
                        && let (Some(x), Some(y)) = (num(&r.color, "/xy/x"), num(&r.color, "/xy/y"))
                    {
                        let c = Color {
                            xy: Some([round4(x.clamp(0.0, 1.0)), round4(y.clamp(0.0, 1.0))]),
                            hs: None,
                            rgb: None,
                        };
                        push("color", "color", Data::Color(c), None);
                    }
                    if has("color_temperature")
                        && flag(&r.color_temperature, "/mirek_valid") != Some(false)
                        && let Some(m) = num(&r.color_temperature, "/mirek").filter(|m| *m > 0.0)
                    {
                        let k = kelvin(m).clamp(KELVIN_MIN, KELVIN_MAX);
                        push("color_temperature", "kelvin", Data::Number(k), None);
                    }
                    if has("effects")
                        && let Some(e) = text(&r.effects, "/status")
                    {
                        let options = effect_options(r);
                        if !options.is_empty() {
                            let data = if options.iter().any(|o| o == e) {
                                Data::Text(e.to_owned())
                            } else {
                                Data::Null
                            };
                            push("light_effect", "effect", data, None);
                        }
                    }
                }
                Role::Scene => {
                    if has("status") || has("metadata") {
                        let current = self
                            .parts
                            .get(&(b.device.clone(), b.part.clone()))
                            .and_then(|p| {
                                p.scenes.iter().find(|(_, sid)| {
                                    self.res
                                        .get(sid)
                                        .and_then(|s| text(&s.status, "/active"))
                                        .is_some_and(|a| a != "inactive")
                                })
                            })
                            .map(|(n, _)| Data::Text(n.clone()))
                            .unwrap_or(Data::Null);
                        push("stored_scenes", "current", current, None);
                    }
                }
                Role::Motion => {
                    if has("motion") {
                        let when = text(&r.motion, "/motion_report/changed")
                            .and_then(homesm_base::time::parse_rfc3339);
                        let v = flag(&r.motion, "/motion_report/motion").or_else(|| {
                            (flag(&r.motion, "/motion_valid") != Some(false))
                                .then(|| flag(&r.motion, "/motion"))
                                .flatten()
                        });
                        if let Some(v) = v {
                            push("occupancy", "occupied", Data::Bool(v), when);
                        }
                    }
                }
                Role::Temperature => {
                    if has("temperature") {
                        let when = text(&r.temperature, "/temperature_report/changed")
                            .and_then(homesm_base::time::parse_rfc3339);
                        let v = num(&r.temperature, "/temperature_report/temperature").or_else(|| {
                            (flag(&r.temperature, "/temperature_valid") != Some(false))
                                .then(|| num(&r.temperature, "/temperature"))
                                .flatten()
                        });
                        if let Some(v) = v {
                            push(
                                "temperature_measurement",
                                "temperature",
                                Data::Number((v * 100.0).round() / 100.0),
                                when,
                            );
                        }
                    }
                }
                Role::LightLevel => {
                    if has("light") {
                        let when = text(&r.light, "/light_level_report/changed")
                            .and_then(homesm_base::time::parse_rfc3339);
                        let v = num(&r.light, "/light_level_report/light_level").or_else(|| {
                            (flag(&r.light, "/light_level_valid") != Some(false))
                                .then(|| num(&r.light, "/light_level"))
                                .flatten()
                        });
                        if let Some(v) = v {
                            push(
                                "illuminance_measurement",
                                "illuminance",
                                Data::Number(lux(v).min(200_000.0)),
                                when,
                            );
                        }
                    }
                }
                Role::Contact => {
                    if has("contact_report")
                        && let Some(s) = text(&r.contact_report, "/state")
                    {
                        let when =
                            text(&r.contact_report, "/changed").and_then(homesm_base::time::parse_rfc3339);
                        push("contact", "open", Data::Bool(s == "no_contact"), when);
                    }
                }
                Role::Battery => {
                    if has("power_state") {
                        if let Some(l) = num(&r.power_state, "/battery_level") {
                            push(
                                "battery",
                                "level",
                                Data::Number(l.clamp(0.0, 100.0).round()),
                                None,
                            );
                        }
                        if let Some(s) = text(&r.power_state, "/battery_state") {
                            push("battery", "low", Data::Bool(s == "low" || s == "critical"), None);
                        }
                    }
                }
                Role::Connectivity | Role::Button { .. } | Role::Rotary => {}
            }
        }
        out
    }

    /// The button events an update carries.
    pub fn presses(&self, patch: &Res) -> Vec<Press> {
        let mut out = Vec::new();
        let Some(binds) = self.binds.get(&patch.id) else {
            return out;
        };
        for b in binds {
            match b.role {
                Role::Button { initial } => {
                    let Some(e) = text(&patch.button, "/button_report/event")
                        .or_else(|| text(&patch.button, "/last_event"))
                    else {
                        continue;
                    };
                    let (event, count) = match e {
                        "short_release" if !initial => ("pressed", None),
                        "initial_press" if initial => ("pressed", None),
                        "double_short_release" => ("multi_pressed", Some(2)),
                        "long_press" => ("long_pressed", None),
                        "long_release" => ("released", None),
                        _ => continue,
                    };
                    out.push(Press {
                        device: b.device.clone(),
                        part: b.part.clone(),
                        event,
                        count,
                    });
                }
                Role::Rotary => {
                    let report = at(&patch.relative_rotary, "/rotary_report")
                        .or_else(|| at(&patch.relative_rotary, "/last_event"));
                    let Some(dir) = report
                        .and_then(|r| r.pointer("/rotation/direction"))
                        .and_then(Value::as_str)
                    else {
                        continue;
                    };
                    let part = if dir == "counter_clock_wise" {
                        "turn_left"
                    } else {
                        "turn_right"
                    };
                    out.push(Press {
                        device: b.device.clone(),
                        part: part.into(),
                        event: "pressed",
                        count: None,
                    });
                }
                _ => {}
            }
        }
        out
    }

    /// A command as a request to the bridge. The command is checked against
    /// the catalogue and the part before.
    pub fn plan(&self, p: &CommandParams) -> Result<Plan, RpcError> {
        let unsupported = || {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("{} {} is not offered by this part", p.capability, p.command),
            )
        };
        let pr = self
            .parts
            .get(&(p.device.clone(), p.part.clone()))
            .ok_or_else(unsupported)?;
        let mut dynamics = None;
        if let Some(ms) = p
            .args
            .get("transition")
            .and_then(Data::as_str)
            .and_then(homesm_base::time::parse_duration)
        {
            dynamics = Some(json!({ "duration": ms.clamp(0, 600_000) }));
        }
        let light = || {
            let (rid, rtype) = pr.light.clone().ok_or_else(unsupported)?;
            Ok::<_, RpcError>((format!("/clip/v2/resource/{rtype}/{rid}"), rid))
        };
        let with_dynamics = |mut body: Value| {
            if let Some(d) = &dynamics {
                body["dynamics"] = d.clone();
            }
            body
        };
        let arg = |name: &str| p.args.get(name);
        let invalid = |name: &str| {
            RpcError::new(code::INVALID_ARGUMENTS, format!("{} needs {name}", p.command))
                .with_data(json!({ "argument": name }))
        };
        match (p.capability.as_str(), p.command.as_str()) {
            ("onoff", cmd @ ("turn_on" | "turn_off" | "toggle")) => {
                let (path, rid) = light()?;
                let on = match cmd {
                    "turn_on" => true,
                    "turn_off" => false,
                    _ => !self
                        .res
                        .get(&rid)
                        .and_then(|r| flag(&r.on, "/on"))
                        .unwrap_or(false),
                };
                Ok(Plan {
                    path,
                    body: with_dynamics(json!({"on": {"on": on}})),
                    rid,
                    wants: vec![Want::On(on)],
                })
            }
            ("level", "set_level") => {
                let (path, rid) = light()?;
                let level = arg("level")
                    .and_then(Data::as_f64)
                    .ok_or_else(|| invalid("level"))?;
                let level = level.clamp(0.0, 100.0);
                Ok(Plan {
                    path,
                    body: with_dynamics(json!({"on": {"on": true}, "dimming": {"brightness": level}})),
                    rid,
                    wants: vec![Want::On(true), Want::Brightness(level.max(pr.min_dim))],
                })
            }
            ("color", "set_color") => {
                let (path, rid) = light()?;
                let (x, y) = match arg("color") {
                    Some(Data::Color(c)) => to_xy(c).ok_or_else(|| invalid("color"))?,
                    _ => return Err(invalid("color")),
                };
                Ok(Plan {
                    path,
                    body: with_dynamics(json!({"color": {"xy": {"x": x, "y": y}}})),
                    rid,
                    wants: vec![Want::Xy(x, y)],
                })
            }
            ("color_temperature", "set_color_temperature") => {
                let (path, rid) = light()?;
                let k = arg("kelvin")
                    .and_then(Data::as_f64)
                    .filter(|k| *k > 0.0)
                    .ok_or_else(|| invalid("kelvin"))?;
                let (lo, hi) = pr.mirek.unwrap_or((153.0, 500.0));
                let mirek = (1_000_000.0 / k).round().clamp(lo, hi);
                Ok(Plan {
                    path,
                    body: with_dynamics(json!({"color_temperature": {"mirek": mirek as u64}})),
                    rid,
                    wants: vec![Want::Mirek(mirek)],
                })
            }
            ("light_effect", "set_effect") => {
                let (path, rid) = light()?;
                let e = arg("effect")
                    .and_then(Data::as_str)
                    .ok_or_else(|| invalid("effect"))?;
                Ok(Plan {
                    path,
                    body: json!({"effects": {"effect": e}}),
                    rid,
                    wants: vec![Want::Effect(e.to_owned())],
                })
            }
            ("light_effect", "stop_effect") => {
                let (path, rid) = light()?;
                Ok(Plan {
                    path,
                    body: json!({"effects": {"effect": "no_effect"}}),
                    rid,
                    wants: vec![Want::Effect("no_effect".into())],
                })
            }
            ("stored_scenes", "recall") => {
                let name = arg("scene")
                    .and_then(Data::as_str)
                    .ok_or_else(|| invalid("scene"))?;
                let rid = pr
                    .scenes
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, rid)| rid.clone())
                    .ok_or_else(|| invalid("scene"))?;
                let mut recall = json!({"action": "active"});
                if let Some(d) = &dynamics {
                    recall["duration"] = d["duration"].clone();
                }
                Ok(Plan {
                    path: format!("/clip/v2/resource/scene/{rid}"),
                    body: json!({ "recall": recall }),
                    rid,
                    wants: vec![Want::SceneActive],
                })
            }
            ("identify", "identify") => {
                let rid = pr.device.clone().ok_or_else(unsupported)?;
                Ok(Plan {
                    path: format!("/clip/v2/resource/device/{rid}"),
                    body: json!({"identify": {"action": "identify"}}),
                    rid,
                    wants: Vec::new(),
                })
            }
            _ => Err(unsupported()),
        }
    }

    /// Whether what a command wants is what the bridge reports now. A
    /// colour counts once the bridge reported any colour after the command
    /// (it moves a colour the lamp cannot show to the nearest it can).
    pub fn met(&self, rid: &str, wants: &[Want], touched: &BTreeSet<&'static str>) -> bool {
        let Some(r) = self.res.get(rid) else {
            return false;
        };
        wants.iter().all(|w| match w {
            Want::On(on) => flag(&r.on, "/on") == Some(*on),
            Want::Brightness(t) => num(&r.dimming, "/brightness").is_some_and(|b| (b - t).abs() <= 1.0),
            Want::Xy(x, y) => {
                touched.contains("color")
                    || (num(&r.color, "/xy/x").is_some_and(|v| (v - x).abs() <= 0.01)
                        && num(&r.color, "/xy/y").is_some_and(|v| (v - y).abs() <= 0.01))
            }
            Want::Mirek(m) => num(&r.color_temperature, "/mirek").is_some_and(|v| (v - m).abs() <= 1.0),
            Want::Effect(e) => text(&r.effects, "/status") == Some(e.as_str()),
            Want::SceneActive => text(&r.status, "/active").is_some_and(|a| a != "inactive"),
        })
    }

    /// What the bridge reports of the wanted state, in words.
    pub fn report(&self, rid: &str, wants: &[Want]) -> String {
        let Some(r) = self.res.get(rid) else {
            return String::new();
        };
        let mut words = Vec::new();
        for w in wants {
            match w {
                Want::On(_) => match flag(&r.on, "/on") {
                    Some(true) => words.push("on".to_owned()),
                    Some(false) => words.push("off".to_owned()),
                    None => {}
                },
                Want::Brightness(_) => {
                    if let Some(b) = num(&r.dimming, "/brightness") {
                        words.push(format!("level {} %", b.round()));
                    }
                }
                Want::Xy(..) => {
                    if let (Some(x), Some(y)) = (num(&r.color, "/xy/x"), num(&r.color, "/xy/y")) {
                        words.push(format!("colour x {x:.3}, y {y:.3}"));
                    }
                }
                Want::Mirek(_) => {
                    if let Some(m) = num(&r.color_temperature, "/mirek").filter(|m| *m > 0.0) {
                        words.push(format!("{} K", kelvin(m)));
                    }
                }
                Want::Effect(_) => {
                    if let Some(e) = text(&r.effects, "/status") {
                        words.push(if e == "no_effect" {
                            "no effect".to_owned()
                        } else {
                            format!("effect {e}")
                        });
                    }
                }
                Want::SceneActive => {
                    let name = text(&r.metadata, "/name").unwrap_or("the scene");
                    words.push(format!("{name} active"));
                }
            }
        }
        words.join(", ")
    }
}

/// The effects a light offers, without "no effect".
fn effect_options(l: &Res) -> Vec<String> {
    let list = at(&l.effects, "/effect_values").or_else(|| at(&l.effects, "/status_values"));
    list.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|e| *e != "no_effect" && *e != "unknown")
                .map(|e| cut(e, 40))
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Default)]
struct Build {
    devices: BTreeMap<String, Device>,
    binds: HashMap<String, Vec<Bind>>,
    parts: HashMap<(String, String), PartRef>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    fn u(n: u64) -> String {
        format!("aaaaaaaa-0000-4000-8000-{n:012}")
    }

    /// The home of `tests/fixtures/bridge.json`, written from the shapes of
    /// the published API.
    fn home() -> Model {
        let v: BTreeMap<String, Vec<Res>> =
            serde_json::from_str(include_str!("../tests/fixtures/bridge.json")).unwrap();
        let mut m = Model::default();
        m.load(v.into_values().flatten().collect());
        m
    }

    fn caps(d: &Device, part: &str) -> Vec<String> {
        d.parts
            .iter()
            .find(|p| p.part == part)
            .unwrap()
            .capabilities
            .iter()
            .map(|c| c.capability.clone())
            .collect()
    }

    fn params(device: &str, cap: &str, cmd: &str, args: Value) -> CommandParams {
        CommandParams::new("op", device, "main", cap, cmd)
            .args(serde_json::from_value(args).unwrap())
            .deadline_ms(1000)
            .cause(homesm_base::Cause::system())
    }

    #[test]
    fn a_home_is_described() {
        let m = home();
        assert_eq!(m.devices.len(), 9, "{:?}", m.devices.keys());
        assert!(
            !m.devices.contains_key(&device_id(&u(1))),
            "the bridge itself is not a device"
        );
        let ceiling = &m.devices[&device_id(&u(2))];
        assert_eq!(ceiling.kind.as_deref(), Some("light"));
        assert_eq!(ceiling.suggested_room.as_deref(), Some("Living room"));
        assert_eq!(ceiling.identifiers[0].value, "00:17:88:01:0b:00:00:02");
        assert_eq!(ceiling.parts[0].label.as_deref(), Some("Living room ceiling"));
        let effect = &ceiling.parts[0].capabilities[4];
        assert_eq!(effect.limits["effect"].options.as_ref().map(Vec::len), Some(6));
        assert_eq!(m.devices[&device_id(&u(4))].kind.as_deref(), Some("plug"));
        assert_eq!(m.devices[&device_id(&u(3))].suggested_room, None);
        let dimmer = &m.devices[&device_id(&u(7))];
        let parts: Vec<&str> = dimmer.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(parts, ["main", "on_off", "up", "down", "hue"]);
        assert_eq!(caps(dimmer, "main"), ["battery"]);
        let tap = &m.devices[&device_id(&u(8))];
        assert_eq!(tap.parts.len(), 7);
        let zone = &m.devices[&device_id(&u(1002))];
        assert_eq!(zone.model.as_deref(), Some("Hue zone"));
        assert_eq!(caps(zone, "main"), ["onoff", "level", "stored_scenes"]);
        // Every description is valid for the catalogue's checks.
        for d in m.devices.values() {
            for p in &d.parts {
                assert!(!p.capabilities.is_empty(), "{} {}", d.device, p.part);
            }
        }
    }

    #[test]
    fn readings_come_from_resources() {
        let m = home();
        let r = m.readings(&u(505), None);
        assert_eq!(r[0].data, Data::Number(63.0));
        assert_eq!(
            r[0].at,
            homesm_base::time::parse_rfc3339("2026-11-07T18:05:00.000Z")
        );
        assert!(
            m.readings(&u(102), None)
                .iter()
                .all(|o| o.capability != "color_temperature"),
            "a lamp showing a colour reports no colour temperature"
        );
        let only = BTreeSet::from(["dimming"]);
        let r = m.readings(&u(102), Some(&only));
        assert_eq!(r.len(), 1);
        assert_eq!(
            (r[0].capability, r[0].data.clone()),
            ("level", Data::Number(39.0))
        );
        let r = m.readings(&u(1203), None);
        assert_eq!(r[0].data, Data::Text("Night".into()));
        assert_eq!(
            m.availability(&u(203)),
            Some((device_id(&u(3)), Availability::Online))
        );
    }

    #[test]
    fn commands_become_requests() {
        let m = home();
        let p = m
            .plan(&params(
                &device_id(&u(2)),
                "level",
                "set_level",
                json!({"level": 0}),
            ))
            .unwrap();
        assert_eq!(p.path, format!("/clip/v2/resource/light/{}", u(102)));
        assert_eq!(p.wants, vec![Want::On(true), Want::Brightness(0.2)]);
        let p = m
            .plan(&params(&device_id(&u(3)), "onoff", "toggle", json!({})))
            .unwrap();
        assert_eq!(p.body, json!({"on": {"on": false}}), "the desk lamp is on");
        let p = m
            .plan(&params(
                &device_id(&u(3)),
                "color_temperature",
                "set_color_temperature",
                json!({"kelvin": 1800}),
            ))
            .unwrap();
        assert_eq!(
            p.body["color_temperature"]["mirek"], 454,
            "within the lamp's range"
        );
        let p = m
            .plan(&params(
                &device_id(&u(1001)),
                "stored_scenes",
                "recall",
                json!({"scene": "Read"}),
            ))
            .unwrap();
        assert_eq!(p.path, format!("/clip/v2/resource/scene/{}", u(1202)));
        let p = m
            .plan(&params(
                &device_id(&u(1001)),
                "level",
                "set_level",
                json!({"level": 30}),
            ))
            .unwrap();
        assert_eq!(p.path, format!("/clip/v2/resource/grouped_light/{}", u(1101)));
        let e = m
            .plan(&params(&device_id(&u(5)), "onoff", "turn_on", json!({})))
            .unwrap_err();
        assert_eq!(e.code, code::UNSUPPORTED_COMMAND);
    }

    #[test]
    fn button_reports_become_presses() {
        let m = home();
        let press = |rid: u64, button: Value| {
            let patch: Res =
                serde_json::from_value(json!({"id": u(rid), "type": "button", "button": button})).unwrap();
            m.presses(&patch)
        };
        let p = press(803, json!({"button_report": {"event": "short_release"}}));
        assert_eq!((p[0].part.as_str(), p[0].event), ("down", "pressed"));
        assert!(press(803, json!({"button_report": {"event": "initial_press"}})).is_empty());
        assert!(press(803, json!({"button_report": {"event": "repeat"}})).is_empty());
        assert_eq!(
            press(803, json!({"last_event": "long_press"}))[0].event,
            "long_pressed"
        );
        assert_eq!(
            press(803, json!({"button_report": {"event": "long_release"}}))[0].event,
            "released"
        );
        let patch: Res = serde_json::from_value(json!({"id": u(908), "type": "relative_rotary",
            "relative_rotary": {"rotary_report": {"action": "start", "rotation": {"direction": "clock_wise", "steps": 30}}}}))
        .unwrap();
        assert_eq!(m.presses(&patch)[0].part, "turn_right");
    }

    #[test]
    fn colours_convert() {
        let near =
            |(x, y): (f64, f64), (ex, ey): (f64, f64)| (x - ex).abs() < 0.001 && (y - ey).abs() < 0.001;
        assert!(
            near(rgb_to_xy(255, 0, 0), (0.64, 0.33)),
            "{:?}",
            rgb_to_xy(255, 0, 0)
        );
        assert!(
            near(rgb_to_xy(0, 0, 255), (0.15, 0.06)),
            "{:?}",
            rgb_to_xy(0, 0, 255)
        );
        assert_eq!(rgb_to_xy(0, 0, 0), (0.3127, 0.3290));
        let (x, y) = rgb_to_xy(255, 255, 255);
        assert!((x - 0.3127).abs() < 0.001 && (y - 0.329).abs() < 0.001);
        assert_eq!(lux(0.0), 0.0);
        assert_eq!(lux(1.0), 1.0);
        assert_eq!(lux(20001.0), 100.0);
        assert_eq!(kelvin(366.0), 2732.0);
    }

    #[test]
    fn updates_merge_field_by_field() {
        let mut r: Res = serde_json::from_value(json!({
            "id": "l1", "type": "light", "on": {"on": false},
            "color": {"xy": {"x": 0.3, "y": 0.3}, "gamut_type": "C"},
            "actions": [1, 2, 3]
        }))
        .unwrap();
        let p: Res = serde_json::from_value(json!({
            "id": "l1", "type": "light", "color": {"xy": {"x": 0.5, "y": 0.4}}
        }))
        .unwrap();
        assert_eq!(p.keys(), BTreeSet::from(["color"]));
        assert!(!p.structural());
        r.merge(p);
        assert_eq!(num(&r.color, "/xy/x"), Some(0.5));
        assert_eq!(text(&r.color, "/gamut_type"), Some("C"), "the rest stays");
        assert_eq!(flag(&r.on, "/on"), Some(false));
    }
}
