//! A source's things as devices: one device each, of the kind that suggests
//! its role (a grid meter `grid_meter`, a meter whose place the source does
//! not tell `power_meter`, an inverter `solar_inverter`, a home battery
//! `home_battery`), with one part `main`; a hybrid inverter one device of
//! kind `solar_inverter` with a part per stream, each of its own kind
//! (`solar`, `battery`, `grid`) and its AC output a reading (`ac`); an
//! inverter's strings as parts `pv1`, `pv2`… with a reading of their power,
//! never a meter of their own; described from what each gave
//! so far ([`Seen`], kept in the store, so that a device is described the
//! same while its source cannot be read), and the readings each read gives
//! ([`Sender`]).

use std::collections::HashMap;

use homesm_base::Data;
use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability, Reading, Versions};
use serde::{Deserialize, Serialize};

use crate::model::{BATTERY, GRID, Kind, MAIN, SOLAR, Thing, storage_state};

/// Strings of one inverter, at most.
pub const MAX_STRINGS: usize = 16;
/// A hybrid's AC output: a part with a reading of what it gave out in all.
pub const AC: &str = "ac";
/// An hour in ms: the core's statistics hours start at whole hours since
/// 1970, and a total's reading on the hour closes the hour before.
const HOUR_MS: i64 = 3_600_000;

fn not(b: &bool) -> bool {
    !*b
}

/// What one part gave so far.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartSeen {
    pub part: String,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "not")]
    pub power: bool,
    #[serde(default, skip_serializing_if = "not")]
    pub imported: bool,
    #[serde(default, skip_serializing_if = "not")]
    pub exported: bool,
    #[serde(default, skip_serializing_if = "not")]
    pub capacity: bool,
    #[serde(default, skip_serializing_if = "not")]
    pub reserve: bool,
    #[serde(default, skip_serializing_if = "not")]
    pub mode: bool,
}

/// What a thing gave so far: its description.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub maker: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub serial: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    /// Its parts that count energy, in the order they were first given:
    /// `main`, or a hybrid's streams.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PartSeen>,
    /// The strings' labels, one each ("" where the source names none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strings: Vec<String>,
    /// A hybrid's AC output.
    #[serde(default, skip_serializing_if = "not")]
    pub ac: bool,
}

impl Seen {
    pub fn new(kind: Kind) -> Seen {
        Seen {
            kind,
            ..Default::default()
        }
    }

    /// A device of several streams: a hybrid's.
    pub fn streams(&self) -> bool {
        self.parts.iter().any(|p| p.part != MAIN)
    }

    /// Its parts: those given so far, else `main` of its own kind.
    pub fn parts(&self) -> Vec<PartSeen> {
        if self.parts.is_empty() {
            vec![PartSeen {
                part: MAIN.into(),
                kind: self.kind,
                ..Default::default()
            }]
        } else {
            self.parts.clone()
        }
    }

    /// Takes in what a thing gave: what it gives once stays described. A
    /// thing that turned from one stream to several (a battery found beside
    /// an inverter), or back, is described by its parts now. Whether
    /// anything changed.
    pub fn take(&mut self, t: &Thing) -> bool {
        let before = self.clone();
        self.kind = t.kind;
        for (have, got) in [
            (&mut self.maker, &t.ident.maker),
            (&mut self.model, &t.ident.model),
            (&mut self.serial, &t.ident.serial),
            (&mut self.version, &t.ident.version),
        ] {
            if !got.is_empty() && have != got {
                have.clone_from(got);
            }
        }
        let parts = t.parts();
        let several = parts.iter().any(|(p, _, _)| *p != MAIN);
        if !self.parts.is_empty() && several != self.streams() {
            self.parts.clear();
        }
        for (part, kind, v) in parts {
            let i = match self.parts.iter().position(|p| p.part == part) {
                Some(i) => i,
                None => {
                    self.parts.push(PartSeen {
                        part: part.into(),
                        kind,
                        ..Default::default()
                    });
                    self.parts.len() - 1
                }
            };
            let p = &mut self.parts[i];
            p.kind = kind;
            p.power |= v.power.is_some();
            p.imported |= v.imported.is_some();
            p.exported |= v.exported.is_some();
            p.capacity |= v.capacity.is_some();
            p.reserve |= v.reserve.is_some();
            p.mode |= v.mode.is_some();
        }
        if t.strings.len() > self.strings.len() {
            self.strings
                .resize(t.strings.len().min(MAX_STRINGS), String::new());
        }
        for (have, (label, _)) in self.strings.iter_mut().zip(&t.strings) {
            if !label.is_empty() && have != label {
                have.clone_from(label);
            }
        }
        self.ac |= t.ac.is_some();
        *self != before
    }
}

/// A device's id: `solar_<source>_<key>`.
pub fn device_id(source: &str, key: &str) -> String {
    format!("solar_{source}_{key}")
}

/// A string's part: `pv1`, `pv2`…
pub fn string_part(i: usize) -> String {
    format!("pv{}", i + 1)
}

/// A hybrid's part's label.
fn label(part: &str, kind: Kind) -> String {
    match part {
        SOLAR => "Solar".into(),
        BATTERY => "Battery".into(),
        GRID => "Grid".into(),
        _ => kind.name().into(),
    }
}

/// A part's capabilities, by its kind and what it gave.
fn capabilities(p: &PartSeen) -> Vec<PartCapability> {
    let mut caps = Vec::new();
    if p.kind == Kind::Battery {
        let mut values = Vec::new();
        for (has, v) in [(p.capacity, "capacity"), (p.reserve, "reserve"), (p.mode, "mode")] {
            if has {
                values.push(v);
            }
        }
        caps.push(PartCapability::new("energy_storage").with_values(&values));
    }
    if p.power || p.kind != Kind::Battery {
        caps.push(PartCapability::new("power_measurement"));
    }
    if p.imported || p.exported {
        let values: &[&str] = if p.exported { &["exported"] } else { &[] };
        caps.push(PartCapability::new("energy_meter").with_values(values));
    }
    caps
}

/// The device as the protocol describes it: a hybrid's parts each with
/// their kind and a label, its AC output a reading.
pub fn describe(source: &str, key: &str, s: &Seen, availability: Availability) -> Device {
    let several = s.streams();
    let mut parts: Vec<Part> = s
        .parts()
        .iter()
        .map(|p| {
            let part = Part::new(p.part.clone(), capabilities(p));
            if several {
                part.kind(p.kind.kind().to_owned()).label(label(&p.part, p.kind))
            } else {
                part
            }
        })
        .collect();
    if s.ac {
        parts.push(
            Part::new(
                AC,
                vec![PartCapability::new("reading").with_values(&["energy_total"])],
            )
            .label("AC output".to_owned()),
        );
    }
    for (i, label) in s.strings.iter().enumerate() {
        let label = if label.is_empty() {
            format!("String {}", i + 1)
        } else {
            label.clone()
        };
        // A string is a reading: the inverter's part holds what its
        // strings produced together.
        parts.push(
            Part::new(
                string_part(i),
                vec![PartCapability::new("reading").with_values(&["power"])],
            )
            .label(label),
        );
    }
    let id = device_id(source, key);
    let identifier = if s.serial.is_empty() {
        Identifier::new("vendor", format!("solar:{source}:{key}"))
    } else {
        Identifier::new("serial", s.serial.clone())
    };
    let nonempty = |x: &str| (!x.is_empty()).then(|| x.to_owned());
    let name = match (several, key) {
        (true, crate::tesla::KEY) => "Powerwall",
        (true, _) => "Hybrid inverter",
        _ => s.kind.name(),
    };
    Device::new(id, vec![identifier], availability, parts)
        .maker(nonempty(&s.maker))
        .model(nonempty(&s.model))
        .versions(nonempty(&s.version).map(|v| Versions::new().software(v)))
        .kind(s.kind.kind().to_owned())
        .suggested_name(name.to_owned())
        .local(true)
}

/// What was sent of each value, with the clock hour a total was sent in.
#[derive(Debug, Default)]
pub struct Sender {
    sent: HashMap<(String, String, &'static str), (Data, i64)>,
}

impl Sender {
    /// Everything goes out again with the next read: after a source could
    /// not be read.
    pub fn forget(&mut self, device: &str) {
        self.sent.retain(|(d, _, _), _| d != device);
    }

    /// A read's readings of one thing, `now` ms since 1970: each part's
    /// power, a battery's charge and the strings' power (a reading, in
    /// whole watts) with every read; a
    /// battery's state, capacity, reserve and mode as they change; the
    /// totals and a hybrid's AC output with a read of the totals (`totals`),
    /// as they change and again in each clock hour, so that the core's
    /// statistics hear them in every hour.
    pub fn readings(&mut self, device: &str, t: &Thing, totals: bool, now: i64) -> Vec<Reading> {
        let hour = (now - 1) - (now - 1).rem_euclid(HOUR_MS);
        let mut out = Vec::new();
        let mut push = |part: &str, cap: &str, value: &'static str, data: Data, every: Option<i64>| {
            let key = (device.to_owned(), part.to_owned(), value);
            if let Some(at) = every {
                if self.sent.get(&key) == Some(&(data.clone(), at)) {
                    return;
                }
                self.sent.insert(key, (data.clone(), at));
            }
            out.push(Reading::new(device, part, cap, value, data).at(now));
        };
        for (part, kind, v) in t.parts() {
            if let Some(p) = v.power {
                push(part, "power_measurement", "power", Data::Number(p), None);
            }
            if kind == Kind::Battery {
                if let Some(l) = v.level {
                    push(part, "energy_storage", "level", Data::Number(l.round()), None);
                }
                let state = v.state.or_else(|| v.power.map(|p| storage_state(p, v.level)));
                if let Some(s) = state {
                    push(part, "energy_storage", "state", Data::Text(s.into()), Some(0));
                }
                if let Some(c) = v.capacity {
                    push(
                        part,
                        "energy_storage",
                        "capacity",
                        Data::Number(c.round()),
                        Some(0),
                    );
                }
                if let Some(r) = v.reserve {
                    push(
                        part,
                        "energy_storage",
                        "reserve",
                        Data::Number(r.round()),
                        Some(0),
                    );
                }
                if let Some(m) = &v.mode {
                    push(part, "energy_storage", "mode", Data::Text(m.clone()), Some(0));
                }
            }
            if totals {
                if let Some(e) = v.imported {
                    push(part, "energy_meter", "imported", Data::Number(e), Some(hour));
                }
                if let Some(e) = v.exported {
                    push(part, "energy_meter", "exported", Data::Number(e), Some(hour));
                }
            }
        }
        if totals && let Some(e) = t.ac {
            push(AC, "reading", "energy_total", Data::Number(e), Some(hour));
        }
        for (i, (_, p)) in t.strings.iter().enumerate().take(MAX_STRINGS) {
            if let Some(p) = p {
                push(
                    &string_part(i),
                    "reading",
                    "power",
                    Data::Number(p.round() + 0.0),
                    None,
                );
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::model::Values;

    fn battery() -> Thing {
        let mut t = Thing::new("battery", Kind::Battery);
        t.values = Values {
            power: Some(1500.0),
            imported: Some(2_000.0),
            exported: Some(1_000.0),
            level: Some(54.4),
            capacity: Some(13_500.0),
            mode: Some("self_consumption".into()),
            ..Default::default()
        };
        t
    }

    #[test]
    fn a_battery_is_described_by_what_it_gave() {
        let mut s = Seen::new(Kind::Battery);
        assert!(s.take(&battery()));
        assert!(!s.take(&battery()));
        let d = describe("ab12", "battery", &s, Availability::Online);
        assert_eq!(d.device, "solar_ab12_battery");
        assert_eq!(d.kind.as_deref(), Some("home_battery"));
        let caps: Vec<(&str, Vec<String>)> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| (c.capability.as_str(), c.values.clone()))
            .collect();
        assert_eq!(
            caps,
            [
                ("energy_storage", vec!["capacity".to_owned(), "mode".to_owned()]),
                ("power_measurement", vec![]),
                ("energy_meter", vec!["exported".to_owned()])
            ]
        );
        // A thing of one stream: its part `main`, of the device's kind.
        assert_eq!(d.parts[0].part, "main");
        assert_eq!(d.parts[0].kind, None);
        assert_eq!(d.identifiers[0].scheme, "vendor");
        // A thing without power, without totals: its store alone.
        let mut bare = Seen::new(Kind::Battery);
        let mut t = Thing::new("battery", Kind::Battery);
        t.values.level = Some(40.0);
        bare.take(&t);
        let d = describe("ab12", "battery", &bare, Availability::Online);
        assert_eq!(d.parts[0].capabilities.len(), 1);
    }

    #[test]
    fn an_inverters_strings_are_parts_of_their_own() {
        let mut t = Thing::new("inverter", Kind::Inverter);
        t.values.power = Some(-3000.0);
        t.strings = vec![("".into(), Some(1600.4)), ("East".into(), Some(1400.0))];
        t.ident.serial = "12345678".into();
        let mut s = Seen::new(Kind::Inverter);
        s.take(&t);
        let d = describe("ab12", "inverter", &s, Availability::Online);
        let parts: Vec<(&str, Option<&str>)> = d
            .parts
            .iter()
            .map(|p| (p.part.as_str(), p.label.as_deref()))
            .collect();
        assert_eq!(
            parts,
            [("main", None), ("pv1", Some("String 1")), ("pv2", Some("East"))]
        );
        assert_eq!(d.identifiers[0].scheme, "serial");
        // An inverter without a total has power alone.
        assert_eq!(d.parts[0].capabilities.len(), 1);
        // A string is a reading of its power, never a power measurement or
        // a meter of its own.
        for p in &d.parts[1..] {
            let caps: Vec<(&str, Vec<String>)> = p
                .capabilities
                .iter()
                .map(|c| (c.capability.as_str(), c.values.clone()))
                .collect();
            assert_eq!(caps, [("reading", vec!["power".to_owned()])], "{}", p.part);
        }
        let r = Sender::default().readings("x", &t, true, 0);
        assert_eq!(r.len(), 3);
        assert_eq!((r[1].part.as_str(), r[1].capability.as_str()), ("pv1", "reading"));
        // What it gives, in whole watts, above zero while it produces.
        assert_eq!(r[1].data, Data::Number(1600.0));
        assert_eq!(r[2].part, "pv2");
        assert_eq!(r[2].data, Data::Number(1400.0));
    }

    /// A hybrid inverter: one device of kind `solar_inverter`, a part per
    /// stream with its own kind (its panels, its battery, its meter at the
    /// grid point), and its AC output a reading, never a meter.
    #[test]
    fn a_hybrid_is_one_device_with_a_part_per_stream() {
        let solar = Values {
            power: Some(-5000.0),
            exported: Some(9_000_000.0),
            ..Default::default()
        };
        let bat = battery().values;
        let grid = Values {
            power: Some(-2000.0),
            imported: Some(8_000_000.0),
            exported: Some(5_000_000.0),
            ..Default::default()
        };
        let mut t = Thing::hybrid("inverter")
            .with(SOLAR, Kind::Inverter, solar)
            .with(BATTERY, Kind::Battery, bat)
            .with(GRID, Kind::Grid, grid);
        t.ac = Some(12_000_000.0);
        assert_eq!(t.stream(GRID).unwrap().imported, Some(8_000_000.0));
        assert!(t.stream(MAIN).is_none());
        let mut s = Seen::new(Kind::Inverter);
        s.take(&t);
        let d = describe("ab12", "inverter", &s, Availability::Online);
        assert_eq!(d.kind.as_deref(), Some("solar_inverter"));
        assert_eq!(d.suggested_name.as_deref(), Some("Hybrid inverter"));
        let parts: Vec<(&str, Option<&str>)> = d
            .parts
            .iter()
            .map(|p| (p.part.as_str(), p.kind.as_deref()))
            .collect();
        assert_eq!(
            parts,
            [
                ("solar", Some("solar_inverter")),
                ("battery", Some("home_battery")),
                ("grid", Some("grid_meter")),
                ("ac", None)
            ]
        );
        assert_eq!(d.parts[3].capabilities[0].capability, "reading");
        assert_eq!(d.parts[3].capabilities[0].values, ["energy_total"]);
        assert!(
            d.parts[3]
                .capabilities
                .iter()
                .all(|c| c.capability != "energy_meter")
        );
        assert_eq!(d.parts[1].capabilities[0].capability, "energy_storage");
        let r = Sender::default().readings("h", &t, true, 0);
        let got: Vec<(&str, &str)> = r.iter().map(|r| (r.part.as_str(), r.value.as_str())).collect();
        assert!(got.contains(&("solar", "exported")));
        assert!(got.contains(&("battery", "level")));
        assert!(got.contains(&("grid", "imported")));
        assert!(got.contains(&("ac", "energy_total")));
        // Without a read of the totals, no AC output either.
        let r = Sender::default().readings("h", &t, false, 0);
        assert!(r.iter().all(|r| r.part != "ac"));
        // An inverter that turns into a hybrid (its battery found) is
        // described by its streams, `main` gone.
        let mut one = Seen::new(Kind::Inverter);
        let mut inv = Thing::new("inverter", Kind::Inverter);
        inv.values.power = Some(-100.0);
        one.take(&inv);
        assert!(one.take(&t));
        assert!(one.parts.iter().all(|p| p.part != "main"));
    }

    /// No part is a meter's phase: a part that measures power and counts no
    /// energy has a kind of its own declared, or its device has no part
    /// that counts energy (a string is a reading, never a power).
    #[test]
    fn no_part_is_read_as_a_meters_phase() {
        let mut inv = Thing::new("inverter", Kind::Inverter);
        inv.values.power = Some(-3000.0);
        inv.values.exported = Some(9_000_000.0);
        inv.strings = vec![("PV1".into(), Some(1600.0)), ("PV2".into(), Some(1400.0))];
        let solar_only = Values {
            power: Some(-200.0),
            ..Default::default()
        };
        let hybrid = Thing::hybrid("inverter")
            .with(SOLAR, Kind::Inverter, solar_only.clone())
            .with(BATTERY, Kind::Battery, battery().values)
            .with(GRID, Kind::Grid, solar_only);
        let mut alone = Thing::new("meter", Kind::Grid);
        alone.values.power = Some(400.0);
        for t in [inv, hybrid, alone] {
            let mut s = Seen::new(t.kind);
            s.take(&t);
            let d = describe("ab12", &t.key, &s, Availability::Online);
            let has = |p: &Part, c: &str| p.capabilities.iter().any(|x| x.capability == c);
            let counts = d.parts.iter().any(|p| has(p, "energy_meter"));
            for p in &d.parts {
                if has(p, "power_measurement") && !has(p, "energy_meter") {
                    assert!(p.kind.is_some() || !counts, "{} {}", t.key, p.part);
                }
            }
        }
    }

    /// Power and charge with every read; the state and the rest as they
    /// change; totals only with a read of the totals, as they change and
    /// again in each clock hour.
    #[test]
    fn readings_go_out_as_often_as_they_are_needed() {
        let mut sender = Sender::default();
        let t = battery();
        let names = |r: &[Reading]| r.iter().map(|r| r.value.clone()).collect::<Vec<_>>();
        // 15 January 2026, 10:00:05 UTC.
        let now = 1_768_471_205_000;
        let first = sender.readings("b", &t, true, now);
        assert_eq!(
            names(&first),
            [
                "power", "level", "state", "capacity", "mode", "imported", "exported"
            ]
        );
        assert_eq!(first[2].data, Data::Text("charging".into()));
        assert_eq!(first[1].data, Data::Number(54.0));
        assert_eq!(
            names(&sender.readings("b", &t, false, now + 5_000)),
            ["power", "level"]
        );
        assert_eq!(
            names(&sender.readings("b", &t, true, now + 60_000)),
            ["power", "level"]
        );
        // The next clock hour: the totals again, standing still.
        let next = sender.readings("b", &t, true, now + 3_600_000);
        assert_eq!(names(&next), ["power", "level", "imported", "exported"]);
        let mut t2 = t.clone();
        t2.values.power = Some(-800.0);
        t2.values.exported = Some(1_005.0);
        let r = sender.readings("b", &t2, true, now + 3_660_000);
        assert_eq!(names(&r), ["power", "level", "state", "exported"]);
        // A source the module could not read sends everything again.
        sender.forget("b");
        assert_eq!(sender.readings("b", &t2, true, now + 3_700_000).len(), 7);
    }
}
