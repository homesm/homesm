//! A Kasa or Tapo device as HomeSM sees it, whichever protocol reaches it:
//! what it is (a profile, kept so that it is described the same while it
//! cannot be reached), turned into a device with parts and capabilities;
//! what a read shows, turned into readings; and the state that confirms a
//! command.

use std::collections::BTreeMap;

use homesm_base::{Color, Data};
use homesm_protocol::{Availability, Device, Identifier, Limits, Part, PartCapability, Versions};
use serde::{Deserialize, Serialize};

/// Names and labels are cut to this many characters.
pub const MAX_LABEL: usize = 60;
/// Outlets of a power strip, at most.
pub const MAX_OUTLETS: usize = 16;
/// How far a reported state may be from a command's target and still
/// confirm it: level in percent, hue in degrees, saturation in percent,
/// colour temperature in kelvin.
const LEVEL_SLACK: f64 = 1.0;
const HUE_SLACK: f64 = 2.0;
const SAT_SLACK: f64 = 2.0;
const KELVIN_SLACK: f64 = 100.0;

pub const MAIN: &str = "main";
pub const DEVICE: &str = "device";

pub fn cut(s: &str) -> String {
    s.trim().chars().take(MAX_LABEL).collect()
}

/// The part of an outlet, numbered from 1.
pub fn outlet_part(n: u8) -> String {
    format!("outlet_{n}")
}

/// The outlet behind a part.
pub fn outlet_of(part: &str) -> Option<u8> {
    part.strip_prefix("outlet_")?.parse().ok()
}

/// Twelve lower-case hexadecimal digits from a MAC address in any form
/// (`50:C7:BF:00:00:01`, `50C7BF000001`, `AA-BB-CC-DD-EE-FF`).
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
    format!("tplink_{mac}")
}

/// Which JSON a device speaks: Kasa's (`{"system":{"get_sysinfo":{}}}`)
/// or Tapo's (`{"method":"get_device_info"}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    #[default]
    Kasa,
    Tapo,
}

impl Family {
    pub fn brand(self) -> &'static str {
        match self {
            Family::Kasa => "Kasa",
            Family::Tapo => "Tapo",
        }
    }
}

/// What the device is, from its model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Plug,
    Switch,
    Light,
    /// A power strip: each outlet a part.
    Strip,
}

impl Kind {
    pub fn kind(self) -> &'static str {
        match self {
            Kind::Plug | Kind::Strip => "plug",
            Kind::Switch => "switch",
            Kind::Light => "light",
        }
    }
}

/// What an energy meter reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meter {
    #[serde(default)]
    pub power: bool,
    #[serde(default)]
    pub voltage: bool,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub energy: bool,
}

impl Meter {
    pub fn any(&self) -> bool {
        self.power || self.energy
    }

    fn capabilities(&self, caps: &mut Vec<PartCapability>) {
        if self.power {
            let optional: Vec<&str> = [("voltage", self.voltage), ("current", self.current)]
                .into_iter()
                .filter_map(|(v, has)| has.then_some(v))
                .collect();
            caps.push(PartCapability::new("power_measurement").with_values(&optional));
        }
        if self.energy {
            caps.push(PartCapability::new("energy_meter"));
        }
    }
}

/// A light: whether it shows colours, the range of its white, whether it
/// fades, and whether it is a Kasa light strip (commanded through
/// `smartlife.iot.lightStrip`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Light {
    #[serde(default)]
    pub color: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kelvin: Option<[u16; 2]>,
    #[serde(default)]
    pub transition: bool,
    #[serde(default)]
    pub strip: bool,
}

/// One outlet of a power strip.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outlet {
    /// From 1.
    pub index: u8,
    /// The device's own id for it (Kasa's child id, Tapo's `device_id`).
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub meter: Meter,
}

/// What a device is and can do, kept so that it is described the same while
/// it cannot be reached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// The JSON it speaks.
    pub family: Family,
    /// The product line it is sold as, `Kasa` or `Tapo`: a Kasa device may
    /// speak Tapo's JSON.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brand: String,
    pub kind: Kind,
    /// The maker's code with its region: `HS110(EU)`, `P110`.
    #[serde(default)]
    pub model: String,
    /// The name set in the Kasa or Tapo app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub hardware: String,
    #[serde(default)]
    pub software: String,
    /// TP-Link's own id of the device (Kasa's outlets' ids start with it).
    #[serde(default)]
    pub tp_id: String,
    /// Its main part has a level (a dimmer, a light).
    #[serde(default)]
    pub dimmable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
    /// The main part's meter.
    #[serde(default)]
    pub meter: Meter,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outlets: Vec<Outlet>,
    #[serde(default)]
    pub signal: bool,
}

impl Profile {
    /// The product as people know it: "Kasa HS110", "Tapo P110".
    pub fn product(&self) -> String {
        let code = self.model.split('(').next().unwrap_or(&self.model).trim();
        let brand = if self.brand.is_empty() {
            self.family.brand()
        } else {
            &self.brand
        };
        format!("{brand} {code}")
    }

    /// What a person calls it: its own name, else its product.
    pub fn title(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.product())
    }

    pub fn outlet(&self, part: &str) -> Option<&Outlet> {
        let n = outlet_of(part)?;
        self.outlets.iter().find(|o| o.index == n)
    }
}

/// The device as the protocol describes it.
pub fn describe(id: &str, mac: &str, p: &Profile, availability: Availability) -> Device {
    let mut parts = Vec::new();
    if p.kind == Kind::Strip {
        for o in &p.outlets {
            let mut caps = vec![PartCapability::new("onoff")];
            o.meter.capabilities(&mut caps);
            parts.push(
                Part::new(outlet_part(o.index), caps)
                    .kind("plug")
                    .label(o.label.clone()),
            );
        }
    } else {
        let mut caps = vec![PartCapability::new("onoff")];
        if p.dimmable {
            let level = PartCapability::new("level");
            caps.push(if p.light.is_some_and(|l| l.transition) {
                level.with_features(&["transition"])
            } else {
                level
            });
        }
        if let Some(l) = p.light {
            if l.color {
                caps.push(PartCapability::new("color"));
            }
            if let Some([lo, hi]) = l.kelvin {
                caps.push(
                    PartCapability::new("color_temperature")
                        .with_limit("kelvin", Limits::range(f64::from(lo), f64::from(hi))),
                );
            }
        }
        p.meter.capabilities(&mut caps);
        parts.push(Part::new(MAIN, caps).kind(p.kind.kind()).label(p.name.clone()));
    }
    if p.signal {
        parts.push(Part::new(
            DEVICE,
            vec![PartCapability::new("signal").with_values(&["strength"])],
        ));
    }
    Device::new(
        id,
        vec![Identifier::new("mac", mac_colons(mac))],
        availability,
        parts,
    )
    .maker("TP-Link")
    .model(p.product())
    .model_id((!p.model.is_empty()).then(|| p.model.clone()))
    .versions(
        Versions::new()
            .software((!p.software.is_empty()).then(|| p.software.clone()))
            .hardware((!p.hardware.is_empty()).then(|| p.hardware.clone())),
    )
    .kind(p.kind.kind())
    // A power strip's own name names no part: the core takes it when the
    // device first appears.
    .suggested_name(if p.kind == Kind::Strip {
        p.name.clone()
    } else {
        None
    })
}

/// What one read shows of a part.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shown {
    pub on: Option<bool>,
    pub level: Option<f64>,
    /// Hue and saturation, while it shows a colour.
    pub hs: Option<[f64; 2]>,
    /// While it shows white.
    pub kelvin: Option<f64>,
    pub power: Option<f64>,
    pub voltage: Option<f64>,
    pub current: Option<f64>,
    /// Watt-hours.
    pub energy: Option<f64>,
}

/// What one read shows of the device.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// Its MAC address, twelve hexadecimal digits.
    pub mac: String,
    pub main: Shown,
    pub outlets: BTreeMap<u8, Shown>,
    pub rssi: Option<f64>,
}

impl Snapshot {
    pub fn part(&self, part: &str) -> Option<&Shown> {
        if part == MAIN {
            Some(&self.main)
        } else {
            self.outlets.get(&outlet_of(part)?)
        }
    }
}

/// A reading: part, capability, value, data.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    pub part: String,
    pub capability: &'static str,
    pub value: &'static str,
    pub data: Data,
}

fn shown_reads(out: &mut Vec<Read>, part: &str, s: &Shown, level: bool, light: Option<Light>, meter: Meter) {
    let mut push = |capability: &'static str, value: &'static str, data: Data| {
        out.push(Read {
            part: part.to_owned(),
            capability,
            value,
            data,
        })
    };
    if let Some(on) = s.on {
        push("onoff", "on", Data::Bool(on));
    }
    if level && let Some(l) = s.level {
        push("level", "level", Data::Number(l.clamp(0.0, 100.0)));
    }
    if let Some(l) = light {
        if l.color
            && let Some([h, sat]) = s.hs
        {
            push(
                "color",
                "color",
                Data::Color(Color {
                    xy: None,
                    hs: Some([h.clamp(0.0, 360.0), sat.clamp(0.0, 100.0)]),
                    rgb: None,
                }),
            );
        }
        if let (Some([lo, hi]), Some(k)) = (l.kelvin, s.kelvin) {
            push(
                "color_temperature",
                "kelvin",
                Data::Number(k.clamp(f64::from(lo), f64::from(hi))),
            );
        }
    }
    if meter.power
        && let Some(w) = s.power
    {
        push("power_measurement", "power", Data::Number(w));
        if meter.voltage
            && let Some(v) = s.voltage
        {
            push("power_measurement", "voltage", Data::Number(v));
        }
        if meter.current
            && let Some(a) = s.current
        {
            push("power_measurement", "current", Data::Number(a));
        }
    }
    if meter.energy
        && let Some(wh) = s.energy
    {
        push("energy_meter", "imported", Data::Number(wh.max(0.0)));
    }
}

/// The readings of one read: only what it shows.
pub fn readings(p: &Profile, s: &Snapshot) -> Vec<Read> {
    let mut out = Vec::new();
    if p.kind == Kind::Strip {
        for o in &p.outlets {
            if let Some(x) = s.outlets.get(&o.index) {
                shown_reads(&mut out, &outlet_part(o.index), x, false, None, o.meter);
            }
        }
    } else {
        shown_reads(&mut out, MAIN, &s.main, p.dimmable, p.light, p.meter);
    }
    if p.signal
        && let Some(r) = s.rssi
    {
        out.push(Read {
            part: DEVICE.into(),
            capability: "signal",
            value: "strength",
            data: Data::Number(r.round()),
        });
    }
    out
}

/// The state that confirms a command.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Expect {
    pub part: String,
    pub on: Option<bool>,
    pub level: Option<f64>,
    pub hs: Option<[f64; 2]>,
    pub kelvin: Option<f64>,
}

impl Expect {
    pub fn new(part: &str) -> Expect {
        Expect {
            part: part.to_owned(),
            ..Expect::default()
        }
    }

    /// The read shows the target.
    pub fn met(&self, s: &Snapshot) -> bool {
        let Some(x) = s.part(&self.part) else {
            return false;
        };
        self.on.is_none_or(|on| x.on == Some(on))
            && self
                .level
                .is_none_or(|l| x.level.is_some_and(|y| (y - l).abs() <= LEVEL_SLACK))
            && self.hs.is_none_or(|[h, sat]| {
                x.hs.is_some_and(|[y, z]| {
                    let dh = (y - h).abs() % 360.0;
                    dh.min(360.0 - dh) <= HUE_SLACK && (z - sat).abs() <= SAT_SLACK
                })
            })
            && self
                .kelvin
                .is_none_or(|k| x.kelvin.is_some_and(|y| (y - k).abs() <= KELVIN_SLACK))
    }

    /// Plain words for the target: "on, level 25 %".
    pub fn words(&self) -> String {
        let mut out = Vec::new();
        match self.on {
            Some(true) => out.push("on".to_owned()),
            Some(false) => out.push("off".to_owned()),
            None => {}
        }
        if let Some(l) = self.level {
            out.push(format!("level {l} %"));
        }
        if let Some([h, s]) = self.hs {
            out.push(format!("hue {h}°, saturation {s} %"));
        }
        if let Some(k) = self.kelvin {
            out.push(format!("{k} K"));
        }
        out.join(", ")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use homesm_base::catalogue::Catalogue;

    /// Every part, kind, capability and limit is the catalogue's.
    pub(crate) fn check(d: &Device) {
        let cat = Catalogue::get();
        assert!(d.kind.as_deref().is_some_and(|k| cat.kind(k).is_some()));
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
                for f in &pc.features {
                    assert!(cap.features.iter().any(|x| &x.id == f), "{}.{f}", pc.capability);
                }
                for (k, l) in &pc.limits {
                    let def = cap.value(k).unwrap();
                    assert!(l.min >= def.min && l.max <= def.max, "{k}");
                }
            }
        }
    }

    #[test]
    fn a_strip_has_an_outlet_part_each() {
        let p = Profile {
            kind: Kind::Strip,
            model: "HS300(US)".into(),
            outlets: (1..=3)
                .map(|i| Outlet {
                    index: i,
                    id: format!("8006AB{i:02}"),
                    label: Some(format!("Outlet {i}")),
                    meter: Meter {
                        power: true,
                        voltage: true,
                        current: true,
                        energy: true,
                    },
                })
                .collect(),
            signal: true,
            ..Profile::default()
        };
        let d = describe("tplink_x", "b0a7b9000001", &p, Availability::Online);
        check(&d);
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(parts, vec!["outlet_1", "outlet_2", "outlet_3", "device"]);
        assert_eq!(d.model.as_deref(), Some("Kasa HS300"));
        assert_eq!(d.model_id.as_deref(), Some("HS300(US)"));
        assert_eq!(d.kind.as_deref(), Some("plug"));
        assert_eq!(d.identifiers[0].value, "b0:a7:b9:00:00:01");
        let mut s = Snapshot::default();
        s.outlets.insert(
            2,
            Shown {
                on: Some(true),
                power: Some(12.5),
                ..Shown::default()
            },
        );
        let r = readings(&p, &s);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].part, "outlet_2");
        let e = Expect {
            on: Some(true),
            ..Expect::new("outlet_2")
        };
        assert!(e.met(&s));
        assert!(
            !Expect {
                on: Some(true),
                ..Expect::new("outlet_1")
            }
            .met(&s)
        );
    }

    #[test]
    fn a_colour_light_with_white() {
        let p = Profile {
            family: Family::Tapo,
            kind: Kind::Light,
            model: "L530".into(),
            dimmable: true,
            light: Some(Light {
                color: true,
                kelvin: Some([2500, 6500]),
                transition: false,
                strip: false,
            }),
            ..Profile::default()
        };
        let d = describe("tplink_x", "aabbccddeeff", &p, Availability::Online);
        check(&d);
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, vec!["onoff", "level", "color", "color_temperature"]);
        let s = Snapshot {
            main: Shown {
                on: Some(true),
                level: Some(40.0),
                hs: Some([120.0, 80.0]),
                ..Shown::default()
            },
            ..Snapshot::default()
        };
        assert_eq!(readings(&p, &s).len(), 3);
        let e = Expect {
            hs: Some([359.0, 79.0]),
            ..Expect::new(MAIN)
        };
        assert!(!e.met(&s));
        let e = Expect {
            hs: Some([121.0, 79.0]),
            level: Some(40.4),
            ..Expect::new(MAIN)
        };
        assert!(e.met(&s));
        assert_eq!(hex12("AA-BB-CC-DD-EE-FF").as_deref(), Some("aabbccddeeff"));
        assert_eq!(hex12("50C7BF000001").as_deref(), Some("50c7bf000001"));
    }
}
