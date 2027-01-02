//! One smart meter as a device: its parts from what it sent so far
//! ([`Seen`], kept in the store so that it is described the same while it
//! cannot be read), and the readings each telegram gives ([`Meter::update`]).
//!
//! - `grid`: `energy_meter` (`imported` the registers drawn, `exported`
//!   those returned), `power_measurement` (drawn minus returned, positive
//!   into the home) and the tariff in force as a `reading` (`number`).
//! - `l1`, `l2`, `l3`, those the meter sends: each phase's power (signed),
//!   voltage and current.
//! - `gas`, `water`, `warm_water`: an M-Bus meter's volume in litres;
//!   `heat` its heat in Wh, `electricity` a sub-meter's energy drawn in Wh,
//!   `cooling` a reading of its own in Wh; each at the time that meter read
//!   it (`gas_2`, `heat_2` for a second one), each meter known by its own
//!   id ([`channel_parts`]).
//! - Belgium's e-MUCS: `demand`, the average power of the running quarter
//!   hour, and `peak`, the month's highest quarter hour, each a `reading`.
//!
//! Power values go out with every telegram; the tariff, the peak and the
//! M-Bus meters only when they change; the energy registers when they
//! change and again in each clock hour they do not, so that the core's
//! statistics hear the meter in every hour it is read (a sunny day draws
//! nothing for hours, a night returns nothing) and never take those hours
//! for a gap to spread the next energy over.

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability, Reading};
use serde::{Deserialize, Serialize};

use crate::measure::{Channel, Measurement, Medium};

/// The part an M-Bus meter is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeenChannel {
    pub channel: u8,
    pub medium: Medium,
    pub part: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
}

/// What a meter sent so far: its description.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub maker: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// `DSMR 5.0`, `e-MUCS 50217`, `DSMR` (2.2 or 3).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub protocol: String,
    /// The equipment id (`0-0:96.1.1`) it says now.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub equipment: String,
    /// The energy registers it sends, drawn and returned ([`crate::measure::Registers::mask`]).
    #[serde(default)]
    pub import: u8,
    #[serde(default)]
    pub export: u8,
    #[serde(default)]
    pub power: bool,
    #[serde(default)]
    pub tariff: bool,
    /// The phases with their power, voltage and current: a bit each, L1 first.
    #[serde(default)]
    pub phases: u8,
    #[serde(default)]
    pub voltage: u8,
    #[serde(default)]
    pub current: u8,
    #[serde(default)]
    pub demand: bool,
    #[serde(default)]
    pub peak: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<SeenChannel>,
}

/// What was last sent of the values that go out only when they change.
#[derive(Debug, Clone, Default)]
struct Sent {
    /// The energy registers, each with the clock hour it was last sent in.
    imported: Option<(f64, i64)>,
    exported: Option<(f64, i64)>,
    tariff: Option<f64>,
    peak: Option<f64>,
    /// Each M-Bus meter's, by its part.
    channels: BTreeMap<String, (f64, i64)>,
}

/// What one telegram changed.
#[derive(Debug, Default)]
pub struct Update {
    pub readings: Vec<Reading>,
    /// The device's description, when it changed.
    pub described: Option<Device>,
    /// What is kept of it changed: the store is written.
    pub seen_changed: bool,
    /// The meter said another equipment id than before: (before, now).
    pub new_equipment: Option<(String, String)>,
}

pub struct Meter {
    pub id: String,
    pub seen: Seen,
    /// How it is reached, for an identifier when it tells no equipment id.
    reached: String,
    sent: Sent,
    /// A new equipment id heard in telegrams without a CRC, and in how many
    /// in a row: it is taken at the third.
    candidate: Option<(String, u8)>,
}

/// Telegrams in a row without a CRC that must say a new equipment id
/// before it is taken: one garbled id is no new meter.
const NEW_ID_AFTER: u8 = 3;

const PHASES: [&str; 3] = ["l1", "l2", "l3"];
/// An hour in ms: the core's statistics hours start at whole hours since
/// 1970, and a total's reading on the hour closes the hour before.
const HOUR_MS: i64 = 3_600_000;

impl Meter {
    pub fn new(id: impl Into<String>, seen: Seen, reached: impl Into<String>) -> Meter {
        Meter {
            id: id.into(),
            seen,
            reached: reached.into(),
            sent: Sent::default(),
            candidate: None,
        }
    }

    /// The device as the protocol describes it.
    pub fn describe(&self, availability: Availability) -> Device {
        let s = &self.seen;
        let mut parts = Vec::new();
        let mut grid = Vec::new();
        if s.import != 0 || s.export != 0 {
            let values: &[&str] = if s.export != 0 { &["exported"] } else { &[] };
            grid.push(PartCapability::new("energy_meter").with_values(values));
        }
        if s.power {
            grid.push(PartCapability::new("power_measurement"));
        }
        if s.tariff {
            grid.push(PartCapability::new("reading").with_values(&["number"]));
        }
        // The meter at the home's connection to the grid.
        if !grid.is_empty() {
            parts.push(Part::new("grid", grid).kind("grid_meter"));
        }
        for (i, p) in PHASES.iter().enumerate() {
            let bit = 1 << i;
            if s.phases & bit == 0 {
                continue;
            }
            let mut values = Vec::new();
            if s.voltage & bit != 0 {
                values.push("voltage");
            }
            if s.current & bit != 0 {
                values.push("current");
            }
            parts.push(Part::new(
                *p,
                vec![PartCapability::new("power_measurement").with_values(&values)],
            ));
        }
        for c in &s.channels {
            let cap = match c.medium.value() {
                ("reading", value) => PartCapability::new("reading").with_values(&[value]),
                (cap, _) => PartCapability::new(cap),
            };
            parts.push(
                Part::new(c.part.clone(), vec![cap])
                    .kind(c.medium.kind())
                    .label(c.medium.label()),
            );
        }
        if s.demand {
            parts.push(
                Part::new(
                    "demand",
                    vec![PartCapability::new("reading").with_values(&["power"])],
                )
                .label("Average power this quarter hour"),
            );
        }
        if s.peak {
            parts.push(
                Part::new(
                    "peak",
                    vec![PartCapability::new("reading").with_values(&["power"])],
                )
                .label("Highest quarter hour this month"),
            );
        }
        if parts.is_empty() {
            // Nothing read yet: the meter's power, which every meter sends.
            parts.push(Part::new("grid", vec![PartCapability::new("power_measurement")]).kind("grid_meter"));
        }
        let identifier = if s.equipment.is_empty() {
            Identifier::new(
                "vendor",
                format!("p1:{}", self.reached)
                    .chars()
                    .take(128)
                    .collect::<String>(),
            )
        } else {
            Identifier::new("serial", s.equipment.clone())
        };
        Device::new(&self.id, vec![identifier], availability, parts)
            .maker(Some(s.maker.clone()).filter(|m| !m.is_empty()))
            .model(Some(s.model.clone()).filter(|m| !m.is_empty()))
            .kind(self.kind())
            .suggested_name("Smart meter".to_owned())
            .local(true)
    }

    /// The device's kind: a smart meter of the grid's electricity, a grid
    /// meter (as is a meter nothing was read of yet); a meter that sends no electricity of
    /// its own and only meters of one kind on its M-Bus (a heat meter's
    /// reader) is that kind's, and one with meters of several kinds, or of
    /// none the catalogue has, has no kind.
    fn kind(&self) -> Option<&'static str> {
        let s = &self.seen;
        let electricity = s.import != 0 || s.export != 0 || s.power || s.phases != 0;
        if electricity || s.channels.is_empty() {
            return Some("grid_meter");
        }
        let first = s.channels[0].medium.kind();
        first.filter(|k| s.channels.iter().all(|c| c.medium.kind() == Some(k)))
    }

    /// The device could not be read: what is sent only when it changes goes
    /// out again with its next telegram.
    pub fn offline(&mut self) {
        self.sent = Sent::default();
    }

    /// Takes what a meter sent in, `now` ms since 1970.
    pub fn update(&mut self, m: &Measurement, now: i64) -> Update {
        let mut u = Update::default();
        let before = self.seen.clone();
        let s = &mut self.seen;
        // Without a CRC, a new id is taken once it came in three telegrams in
        // a row; a first id of a meter nothing was read of yet, at once.
        let new_id = match &m.equipment {
            Some(e) if *e != s.equipment => {
                let first = s.equipment.is_empty() && s.import == 0 && s.export == 0;
                let n = match &self.candidate {
                    Some((c, n)) if c == e => n + 1,
                    _ => 1,
                };
                if m.checked || first || n >= NEW_ID_AFTER {
                    self.candidate = None;
                    Some(e)
                } else {
                    self.candidate = Some((e.clone(), n));
                    None
                }
            }
            _ => {
                self.candidate = None;
                None
            }
        };
        if let Some(e) = new_id {
            let replaced = !s.equipment.is_empty();
            if replaced {
                u.new_equipment = Some((s.equipment.clone(), e.clone()));
            }
            // Another meter on this connection (an id other than the one it
            // said, or a first id after its registers were read): its
            // registers are those it sends, not the old meter's, and go out
            // at once.
            if replaced || s.import != 0 || s.export != 0 {
                s.import = 0;
                s.export = 0;
                self.sent.imported = None;
                self.sent.exported = None;
            }
            s.equipment = e.clone();
        }
        // While a new id without a CRC waits for its third telegram, the
        // telegram gives its power alone: nothing the new meter counts goes
        // out under the old one's serial.
        let waiting = self.candidate.is_some();
        for (have, got) in [(&mut s.maker, &m.maker), (&mut s.model, &m.model)] {
            if let Some(g) = got
                && have != g
            {
                *have = g.clone();
            }
        }
        let protocol = match (m.source, &m.version) {
            (crate::measure::Source::Emucs, Some(v)) => format!("e-MUCS {v}"),
            (crate::measure::Source::Emucs, None) => "e-MUCS".to_owned(),
            (_, Some(v)) => format!("DSMR {v}"),
            (_, None) => "DSMR".to_owned(),
        };
        if s.protocol != protocol {
            s.protocol = protocol;
        }
        if !waiting {
            s.import |= m.imported.mask();
            s.export |= m.exported.mask();
            s.tariff |= m.tariff.is_some();
            s.demand |= m.demand.is_some();
            s.peak |= m.peak.is_some();
        }
        s.power |= m.power.is_some();
        for (i, p) in m.phases.iter().enumerate() {
            let bit = 1 << i;
            if p.power.is_some() {
                s.phases |= bit;
                if p.voltage.is_some() {
                    s.voltage |= bit;
                }
                if p.current.is_some() {
                    s.current |= bit;
                }
            }
        }
        let channel_parts = if waiting {
            Vec::new()
        } else {
            channel_parts(&mut s.channels, &m.channels)
        };
        if self.seen != before {
            u.seen_changed = true;
            // What the description is made of: not the protocol, nor an M-Bus
            // meter's channel or id, which name no part.
            let shape = |x: &Seen| {
                let mut y = x.clone();
                y.protocol.clear();
                for c in &mut y.channels {
                    c.channel = 0;
                    c.id.clear();
                }
                y
            };
            if shape(&self.seen) != shape(&before) {
                u.described = Some(self.describe(Availability::Online));
            }
        }

        let id = self.id.clone();
        let mut push = |part: &str, cap: &str, value: &str, n: f64, at: i64| {
            u.readings
                .push(Reading::new(id.clone(), part, cap, value, Data::Number(n)).at(at));
        };
        let s = &self.seen;
        if let Some(p) = m.power {
            push("grid", "power_measurement", "power", p, now);
        }
        // A register when it changes, and with the first telegram of each
        // clock hour as the core's statistics count a total's: a reading on
        // the hour is the level the hour before ends on, so the first after
        // it opens the hour.
        let hour = (now - 1) - (now - 1).rem_euclid(HOUR_MS);
        if !waiting
            && let Some(e) = m.imported.energy(s.import)
            && self.sent.imported != Some((e, hour))
        {
            push("grid", "energy_meter", "imported", e, now);
            self.sent.imported = Some((e, hour));
        }
        if !waiting
            && s.export != 0
            && let Some(e) = m.exported.energy(s.export)
            && self.sent.exported != Some((e, hour))
        {
            push("grid", "energy_meter", "exported", e, now);
            self.sent.exported = Some((e, hour));
        }
        if !waiting
            && let Some(t) = m.tariff
            && self.sent.tariff != Some(t)
        {
            push("grid", "reading", "number", t, now);
            self.sent.tariff = Some(t);
        }
        for (i, p) in m.phases.iter().enumerate() {
            let Some(w) = p.power else {
                continue;
            };
            push(PHASES[i], "power_measurement", "power", w, now);
            if let Some(v) = p.voltage {
                push(PHASES[i], "power_measurement", "voltage", v, now);
            }
            if let Some(a) = p.current {
                push(PHASES[i], "power_measurement", "current", a, now);
            }
        }
        if !waiting && let Some(d) = m.demand {
            push("demand", "reading", "power", d, now);
        }
        if !waiting
            && let Some(p) = m.peak
            && self.sent.peak != Some(p)
        {
            push("peak", "reading", "power", p, now);
            self.sent.peak = Some(p);
        }
        for (c, part) in m.channels.iter().zip(channel_parts) {
            let (Some(medium), Some(value), Some(part)) = (c.medium(), c.value(), part) else {
                continue;
            };
            // Sent when its reading or its own time moves on, at the time that
            // meter read it, never later than now (a meter's clock ahead).
            let own = c.at.unwrap_or(-1);
            if self.sent.channels.get(&part) == Some(&(value, own)) {
                continue;
            }
            let at = c.at.map_or(now, |t| t.min(now));
            let (cap, name) = medium.value();
            push(&part, cap, name, value, at);
            self.sent.channels.insert(part, (value, own));
        }
        u
    }
}

/// The part each M-Bus meter of a telegram is (none for a channel without a
/// medium read or a reading in its unit), the meters seen so far in `seen`, a new one
/// added. A meter is known by its own id first, so that one whose channel
/// number changes (HomeWizard numbers its meters by their place in its
/// list) keeps its part. One whose id is new, or that has none, takes the
/// part of a meter of its medium that is in none of the telegram's other
/// channels, on its own channel first: a meter without an id, or one
/// replaced (its id is taken). Otherwise it is a part of its own, `gas`,
/// then `gas_2` and on. Parts are kept, so a meter left out of one answer
/// has its part when it is back.
fn channel_parts(seen: &mut Vec<SeenChannel>, channels: &[Channel]) -> Vec<Option<String>> {
    let ids: Vec<&str> = channels
        .iter()
        .filter_map(|c| c.id.as_deref())
        .filter(|i| !i.is_empty())
        .collect();
    let mut claimed = vec![false; seen.len()];
    let mut out: Vec<Option<String>> = vec![None; channels.len()];
    for (i, c) in channels.iter().enumerate() {
        let (Some(medium), Some(_), Some(id)) = (c.medium(), c.value(), c.id.as_deref()) else {
            continue;
        };
        if let Some(j) = (0..seen.len())
            .find(|&j| !claimed[j] && !id.is_empty() && seen[j].medium == medium && seen[j].id == id)
        {
            claimed[j] = true;
            out[i] = Some(seen[j].part.clone());
        }
    }
    for (i, c) in channels.iter().enumerate() {
        let (Some(medium), Some(_)) = (c.medium(), c.value()) else {
            continue;
        };
        if out[i].is_some() {
            continue;
        }
        let free = (0..seen.len())
            .filter(|&j| {
                !claimed[j]
                    && seen[j].medium == medium
                    && (seen[j].id.is_empty() || !ids.contains(&seen[j].id.as_str()))
            })
            .min_by_key(|&j| seen[j].channel != c.number);
        let id = c.id.clone().unwrap_or_default();
        let j = match free {
            Some(j) => {
                if !id.is_empty() && seen[j].id != id {
                    seen[j].id = id;
                }
                j
            }
            None => {
                let n = seen.iter().filter(|k| k.medium == medium).count();
                let mut part = medium.word().to_owned();
                if n > 0 || seen.iter().any(|k| k.part == part) {
                    let mut k = n + 1;
                    while seen.iter().any(|x| x.part == format!("{}_{k}", medium.word())) {
                        k += 1;
                    }
                    part = format!("{}_{k}", medium.word());
                }
                seen.push(SeenChannel {
                    channel: c.number,
                    medium,
                    part,
                    id,
                });
                claimed.push(false);
                seen.len() - 1
            }
        };
        claimed[j] = true;
        out[i] = Some(seen[j].part.clone());
    }
    seen.sort_by_key(|k| k.channel);
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::dsmr;
    use crate::dsmr::tests::{DSMR5, DSMR22, EMUCS, bytes, edited};

    fn telegram(b: &[u8]) -> Measurement {
        let mut f = dsmr::Framer::default();
        dsmr::check(&f.push(b)[0]).unwrap()
    }

    fn values(u: &Update) -> Vec<(String, String, String, f64)> {
        u.readings
            .iter()
            .map(|r| {
                let Data::Number(n) = r.data else { panic!("{r:?}") };
                (r.part.clone(), r.capability.clone(), r.value.clone(), n)
            })
            .collect()
    }

    type Caps = Vec<(String, Vec<String>)>;

    fn parts(d: &Device) -> Vec<(String, Caps)> {
        d.parts
            .iter()
            .map(|p| {
                (
                    p.part.clone(),
                    p.capabilities
                        .iter()
                        .map(|c| (c.capability.clone(), c.values.clone()))
                        .collect(),
                )
            })
            .collect()
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    /// The meter sits at the home's connection to the grid: its `grid`
    /// part and the device are grid meters, its phases kindless parts of
    /// power alone, and no other part counts energy.
    #[test]
    fn the_grid_part_is_a_grid_meter() {
        let mut meter = Meter::new("p1_g", Seen::default(), "/dev/ttyUSB0");
        let d = meter
            .update(&telegram(&bytes(DSMR5)), 1_700_000_000_000)
            .described
            .unwrap();
        assert_eq!(d.kind.as_deref(), Some("grid_meter"));
        let grid = d.parts.iter().find(|p| p.part == "grid").unwrap();
        assert_eq!(grid.kind.as_deref(), Some("grid_meter"));
        for p in &d.parts {
            let caps: Vec<&str> = p.capabilities.iter().map(|c| c.capability.as_str()).collect();
            if PHASES.contains(&p.part.as_str()) {
                assert_eq!(
                    (p.kind.as_deref(), caps),
                    (None, vec!["power_measurement"]),
                    "{}",
                    p.part
                );
            } else if p.part != "grid" {
                assert!(!caps.contains(&"energy_meter"), "{}", p.part);
            }
        }
        // Nothing read yet: a grid meter too.
        let fresh = Meter::new("p1_h", Seen::default(), "/dev/ttyUSB0").describe(Availability::Unknown);
        assert_eq!(fresh.kind.as_deref(), Some("grid_meter"));
        assert_eq!(fresh.parts[0].kind.as_deref(), Some("grid_meter"));
    }

    #[test]
    fn a_dsmr_5_meter_with_three_phases_and_gas() {
        let mut meter = Meter::new("p1_a", Seen::default(), "/dev/ttyUSB0");
        let now = 1_700_000_000_000;
        let u = meter.update(&telegram(&bytes(DSMR5)), now);
        let d = u.described.clone().unwrap();
        assert_eq!(d.kind.as_deref(), Some("grid_meter"));
        assert_eq!(d.maker.as_deref(), Some("Iskra"));
        assert_eq!(d.identifiers[0].value, "K8EG004046395507");
        assert_eq!(
            parts(&d),
            vec![
                (
                    "grid".to_owned(),
                    vec![
                        ("energy_meter".to_owned(), s(&["exported"])),
                        ("power_measurement".to_owned(), vec![]),
                        ("reading".to_owned(), s(&["number"])),
                    ]
                ),
                (
                    "l1".to_owned(),
                    vec![("power_measurement".to_owned(), s(&["voltage", "current"]))]
                ),
                (
                    "l2".to_owned(),
                    vec![("power_measurement".to_owned(), s(&["voltage", "current"]))]
                ),
                (
                    "l3".to_owned(),
                    vec![("power_measurement".to_owned(), s(&["voltage", "current"]))]
                ),
                ("gas".to_owned(), vec![("gas_meter".to_owned(), vec![])]),
            ]
        );
        assert_eq!(d.parts[4].kind.as_deref(), Some("gas_meter"));
        assert!(u.seen_changed);
        assert_eq!(meter.seen.protocol, "DSMR 5.0");
        let v = values(&u);
        let has = |p: &str, c: &str, val: &str, n: f64| {
            v.iter().any(|x| x.0 == p && x.1 == c && x.2 == val && x.3 == n)
        };
        assert!(has("grid", "power_measurement", "power", 244.0));
        assert!(has("grid", "energy_meter", "imported", 6825.0));
        assert!(has("grid", "energy_meter", "exported", 2444.0));
        assert!(has("grid", "reading", "number", 2.0));
        assert!(has("l3", "power_measurement", "current", 0.86));
        assert!(has("gas", "gas_meter", "volume", 107.0));
        let gas = u.readings.iter().find(|r| r.part == "gas").unwrap();
        assert_eq!(
            Some(gas.at),
            homesm_base::time::parse_rfc3339("2017-01-02T15:10:05Z")
        );
        assert_eq!(u.readings.len(), 14);

        // The same telegram a second later: power again, nothing that counts.
        let u = meter.update(&telegram(&bytes(DSMR5)), now + 1000);
        assert!(u.described.is_none() && !u.seen_changed);
        let v = values(&u);
        assert_eq!(v.len(), 10, "{v:?}");
        assert!(v.iter().all(|x| x.1 == "power_measurement"));

        // A register moves on: it alone goes out with the power.
        let next = edited(DSMR5, "1-0:1.8.2(000002.399*kWh)", "1-0:1.8.2(000002.400*kWh)");
        let v = values(&meter.update(&telegram(&next), now + 2000));
        assert_eq!(
            v.iter()
                .filter(|x| x.1 != "power_measurement")
                .collect::<Vec<_>>(),
            [&(
                "grid".to_owned(),
                "energy_meter".to_owned(),
                "imported".to_owned(),
                6826.0
            )]
        );

        // Back after a time it could not be read: what counts goes out again.
        meter.offline();
        let v = values(&meter.update(&telegram(&next), now + 9000));
        assert_eq!(v.len(), 14);
    }

    /// A sunny day: nothing drawn from 10:00 to 16:00, the register drawn
    /// standing still, then 1 Wh at 16:05. It goes out with the first
    /// telegram of each clock hour, so no hour without a reading lies
    /// between two of its readings, which the core would take for a gap and
    /// spread the 1 Wh over. A telegram every 10 s from 09:59:55.
    #[test]
    fn a_register_that_stands_still_goes_out_each_clock_hour() {
        let sunny = telegram(&bytes(DSMR5));
        let after = telegram(&edited(
            DSMR5,
            "1-0:1.8.2(000002.399*kWh)",
            "1-0:1.8.2(000002.400*kWh)",
        ));
        // 15 January 2026, 09:59:55 UTC; the register moves on at 16:05:05.
        let start = 1_768_471_195_000;
        let moved = start + 10_000 + (6 * 60 + 5) * 60_000;
        let end = moved + 60_000;
        let mut meter = Meter::new("p1_a", Seen::default(), "/dev/ttyUSB0");
        let mut sent = Vec::new();
        let mut power = 0;
        for t in (start..=end).step_by(10_000) {
            let m = if t < moved { &sunny } else { &after };
            let u = meter.update(m, t);
            for r in &u.readings {
                match (r.part.as_str(), r.value.as_str()) {
                    ("grid", "imported") => sent.push((r.at, r.data.clone())),
                    ("grid", "power") => power += 1,
                    _ => {}
                }
            }
        }
        let hour = |t: i64| t.div_euclid(HOUR_MS);
        let times: Vec<i64> = sent.iter().map(|x| x.0).collect();
        // 09:59:55, then each hour's first telegram 10:00:05 to 16:00:05,
        // then 16:05:05 as the register moves on.
        assert_eq!(times.len(), 9, "{times:?}");
        assert_eq!(times[0], start);
        for (i, t) in times[1..8].iter().enumerate() {
            assert_eq!(*t, start + 10_000 + i as i64 * HOUR_MS);
        }
        assert_eq!(times[8], moved);
        assert!(
            times.windows(2).all(|w| hour(w[1]) - hour(w[0]) <= 1),
            "{times:?}"
        );
        assert_eq!(sent[7].1, Data::Number(6825.0));
        assert_eq!(sent[8].1, Data::Number(6826.0));
        // The power, with every telegram.
        assert_eq!(power, (end - start) / 10_000 + 1);
    }

    /// A telegram on the hour gives the level the hour before ends on, as
    /// the core counts a total, and the register goes out again with the
    /// first telegram after it: the hour from 10:00 has a reading of the
    /// register standing still though the telegram that opens the next hour
    /// comes 0.4 s after 11:00.
    #[test]
    fn a_register_on_the_hour_goes_out_again_with_the_telegram_after_it() {
        let sunny = telegram(&bytes(DSMR5));
        let parse = |s: &str| homesm_base::time::parse_rfc3339(s).unwrap();
        let mut meter = Meter::new("p1_a", Seen::default(), "/dev/ttyUSB0");
        let mut sent = Vec::new();
        for t in [
            "09:59:50",
            "10:00:00",
            "10:00:10",
            "10:59:50",
            "11:00:00.400",
            "11:00:10",
        ] {
            let t = parse(&format!("2026-01-15T{t}Z"));
            for r in meter.update(&sunny, t).readings {
                if (r.part.as_str(), r.value.as_str()) == ("grid", "imported") {
                    sent.push(r.at);
                }
            }
        }
        let at = |s: &str| parse(&format!("2026-01-15T{s}Z"));
        assert_eq!(sent, [at("09:59:50"), at("10:00:10"), at("11:00:00.400")]);
        // Each hour the core counts from 09:00 to 11:00 has one.
        let closes = |t: i64| (t - 1).div_euclid(HOUR_MS);
        let hours: Vec<i64> = sent.iter().map(|t| closes(*t) - closes(sent[0])).collect();
        assert_eq!(hours, [0, 1, 2]);
    }

    /// A DSMR 4 meter's gas reading is stamped on the clock hour, its own
    /// time (`0-1:24.2.1`), and comes with the telegrams minutes after it
    /// (the M-Bus meter is read once an hour): it goes out once, at the
    /// time it is stamped, 18:00 UTC, though it came at 18:04:06 after the
    /// grid's registers went out at the hour, and nothing of the gas meter
    /// goes out in between. The core counts it in the hour it closes, from
    /// 17:00 (`homesm-core`,
    /// `a_dsmr_4_gas_reading_late_on_the_wire_counts_in_the_hour_it_closes`).
    #[test]
    fn a_dsmr_4_gas_reading_goes_out_at_the_hour_it_is_stamped() {
        use crate::dsmr::tests::DSMR40;
        let parse = |s: &str| homesm_base::time::parse_rfc3339(s).unwrap();
        let before = telegram(&bytes(DSMR40));
        let after = telegram(&edited(
            DSMR40,
            "0-1:24.2.1(150117180000W)(00473.789*m3)",
            "0-1:24.2.1(150117190000W)(00474.100*m3)",
        ));
        // A telegram every 10 s from 17:59:16 UTC (18:59:16 winter time);
        // the new gas reading comes from 18:04:00 on.
        let start = parse("2015-01-17T17:59:16Z");
        let came = parse("2015-01-17T18:04:00Z");
        let mut meter = Meter::new("p1_a", Seen::default(), "/dev/ttyUSB0");
        let (mut gas, mut grid) = (Vec::new(), Vec::new());
        for t in (start..=came + 60_000).step_by(10_000) {
            let m = if t < came { &before } else { &after };
            for r in meter.update(m, t).readings {
                match (r.part.as_str(), r.value.as_str()) {
                    ("gas", _) => gas.push((r.at, r.data.clone(), t)),
                    ("grid", "imported") => grid.push(r.at),
                    _ => {}
                }
            }
        }
        let first_after = start + (came - start + 9_999) / 10_000 * 10_000;
        assert_eq!(
            gas,
            [
                (parse("2015-01-17T17:00:00Z"), Data::Number(473_789.0), start),
                (
                    parse("2015-01-17T18:00:00Z"),
                    Data::Number(474_100.0),
                    first_after
                )
            ]
        );
        assert_eq!(first_after, parse("2015-01-17T18:04:06Z"));
        // The grid's register went out at the hour, before the gas reading
        // of 18:00 came.
        assert_eq!(grid, [start, parse("2015-01-17T18:00:06Z")]);
    }

    #[test]
    fn a_new_equipment_id_keeps_the_device() {
        let mut meter = Meter::new("p1_a", Seen::default(), "/dev/ttyUSB0");
        meter.update(&telegram(&bytes(DSMR5)), 0);
        let other = edited(
            DSMR5,
            "0-0:96.1.1(4B384547303034303436333935353037)",
            "0-0:96.1.1(4B384547303034303436333935353038)",
        );
        let u = meter.update(&telegram(&other), 1000);
        assert_eq!(
            u.new_equipment,
            Some(("K8EG004046395507".to_owned(), "K8EG004046395508".to_owned()))
        );
        let d = u.described.clone().unwrap();
        assert_eq!(d.device, "p1_a");
        assert_eq!(d.identifiers.len(), 1);
        assert_eq!(d.identifiers[0].scheme, "serial");
        assert_eq!(d.identifiers[0].value, "K8EG004046395508");
        // The same id again describes nothing anew.
        assert!(meter.update(&telegram(&other), 2000).described.is_none());

        // HomeWizard's P1 meter on a new meter: its unique id, the new
        // meter's equipment id, is the new serial.
        let mut meter = Meter::new("p1_h", Seen::default(), "homewizard:3c39e7aabbcc");
        let mut v = serde_json::json!({"smr_version": 50, "unique_id": "4530303331303032333435363738393231",
            "total_power_import_t1_kwh": 1.0, "total_power_import_t2_kwh": 2.0, "active_power_w": 10});
        meter.update(&crate::homewizard::measurement(&v), 0);
        v["unique_id"] = "4530303331303032333435363738393232".into();
        let u = meter.update(&crate::homewizard::measurement(&v), 1000);
        let d = u.described.unwrap();
        assert_eq!(
            (
                d.device.as_str(),
                d.identifiers[0].scheme.as_str(),
                d.identifiers[0].value.as_str()
            ),
            ("p1_h", "serial", "E0031002345678922")
        );
        assert_eq!(u.new_equipment.map(|e| e.0), Some("E0031002345678921".to_owned()));
    }

    #[test]
    fn a_replaced_meter_counts_from_its_own_registers() {
        let imported = |u: &Update| {
            values(u)
                .into_iter()
                .filter(|x| x.2 == "imported")
                .map(|x| x.3)
                .collect::<Vec<_>>()
        };
        let new_id = |t: &str| {
            t.replacen(
                "4B384547303034303436333935353037",
                "4B384547303034303436333935353038",
                1,
            )
        };
        // The new meter sends the register of all tariffs alone.
        let mut meter = Meter::new("p1_a", Seen::default(), "/dev/ttyUSB0");
        meter.update(&telegram(&bytes(DSMR5)), 0);
        let total = new_id(DSMR5).replacen("1-0:1.8.1(000004.426*kWh)\n", "", 1);
        let total = edited(&total, "1-0:1.8.2(000002.399*kWh)", "1-0:1.8.0(000000.010*kWh)");
        let u = meter.update(&telegram(&total), 1000);
        assert!(u.new_equipment.is_some());
        assert_eq!(imported(&u), [10.0]);
        assert_eq!(meter.seen.import, 0b1);
        let next = String::from_utf8(total.clone()).unwrap().replace("\r\n", "\n");
        let next = edited(&next, "1-0:1.8.0(000000.010*kWh)", "1-0:1.8.0(000000.011*kWh)");
        assert_eq!(imported(&meter.update(&telegram(&next), 2000)), [11.0]);

        // The new meter sends one tariff's register of the two.
        let mut meter = Meter::new("p1_a", Seen::default(), "/dev/ttyUSB0");
        meter.update(&telegram(&bytes(DSMR5)), 0);
        let one = new_id(DSMR5).replacen("1-0:1.8.2(000002.399*kWh)\n", "", 1);
        let one = edited(&one, "1-0:1.8.1(000004.426*kWh)", "1-0:1.8.1(000000.020*kWh)");
        let u = meter.update(&telegram(&one), 1000);
        assert_eq!(imported(&u), [20.0]);
        // Its returned registers are its own too, and still described.
        assert!(values(&u).iter().any(|x| x.2 == "exported" && x.3 == 2444.0));
        assert_eq!(
            parts(&meter.describe(Availability::Online))[0].1[0].1,
            s(&["exported"])
        );
        // The same meter: a register cut from a telegram still gives nothing.
        let cut = new_id(DSMR5).replacen("1-0:1.8.2(000002.399*kWh)\n", "", 1);
        let cut = edited(&cut, "1-0:1.8.1(000004.426*kWh)", "1-0:1.8.1(000000.021*kWh)");
        let cut = String::from_utf8(cut).unwrap().replace("\r\n", "\n");
        let cut = edited(&cut, "1-0:2.8.1(000002.444*kWh)\n", "");
        let u = meter.update(&telegram(&cut), 2000);
        assert_eq!(imported(&u), [21.0]);
        assert!(!values(&u).iter().any(|x| x.2 == "exported"), "{:?}", values(&u));
    }

    #[test]
    fn e_mucs_has_its_peaks_gas_and_water() {
        let mut meter = Meter::new("p1_b", Seen::default(), "192.168.1.40:8088");
        let u = meter.update(&telegram(&bytes(EMUCS)), 1_600_000_000_000);
        let d = u.described.clone().unwrap();
        let names: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(
            names,
            ["grid", "l1", "l2", "l3", "gas", "water", "demand", "peak"]
        );
        assert_eq!(d.parts[5].kind.as_deref(), Some("water_meter"));
        assert_eq!(meter.seen.protocol, "e-MUCS 50217");
        let v = values(&u);
        assert!(v.contains(&("demand".into(), "reading".into(), "power".into(), 2351.0)));
        assert!(v.contains(&("peak".into(), "reading".into(), "power".into(), 2589.0)));
        assert!(v.contains(&("water".into(), "water_meter".into(), "volume".into(), 872_234.0)));
        assert!(v.contains(&("gas".into(), "gas_meter".into(), "volume".into(), 112_384.0)));
        // The demand goes out with every telegram, the peak when it changes.
        let v = values(&meter.update(&telegram(&bytes(EMUCS)), 1_600_000_001_000));
        assert!(v.iter().any(|x| x.0 == "demand"));
        assert!(!v.iter().any(|x| x.0 == "peak" || x.0 == "gas" || x.0 == "water"));
    }

    #[test]
    fn a_meter_without_an_id_is_known_by_its_connection() {
        let mut meter = Meter::new("p1_c", Seen::default(), "/dev/ttyUSB1");
        let d = meter.update(&telegram(&bytes(DSMR22)), 0).described.unwrap();
        assert_eq!(d.identifiers[0].scheme, "vendor");
        assert_eq!(d.identifiers[0].value, "p1:/dev/ttyUSB1");
        assert_eq!(meter.seen.protocol, "DSMR");
        // A gas time later than this machine's clock is sent as now, and
        // the same reading is not sent again.
        let mut meter = Meter::new("p1_c", Seen::default(), "/dev/ttyUSB1");
        let first = meter.update(&telegram(&bytes(DSMR22)), 5);
        assert_eq!(
            first.readings.iter().find(|r| r.part == "gas").map(|r| r.at),
            Some(5)
        );
        let again = meter.update(&telegram(&bytes(DSMR22)), 1005);
        assert!(again.readings.iter().all(|r| r.part != "gas"));
    }

    #[test]
    fn a_cut_register_never_reads_as_energy_going_back() {
        let mut meter = Meter::new("p1_d", Seen::default(), "x");
        meter.update(&telegram(&bytes(DSMR22)), 0);
        let mut f = dsmr::Framer::default();
        let cut = String::from_utf8(bytes(DSMR22))
            .unwrap()
            .replace("1-0:1.8.2(00001.001*kWh)\r\n", "");
        let m = dsmr::check(&f.push(cut.as_bytes())[0]).unwrap();
        let u = meter.update(&m, 1000);
        assert!(
            u.readings.iter().all(|r| r.value != "imported"),
            "{:?}",
            u.readings
        );
    }

    /// A DSMR 5 meter with, on its M-Bus beside the gas meter, a heat meter
    /// in GJ, a warm water meter and an electricity sub-meter: each a part
    /// of its own with its catalogue's value, in litres or Wh.
    #[test]
    fn heat_warm_water_and_an_electricity_sub_meter_on_the_m_bus() {
        use crate::dsmr::tests::dsmr5_with;
        let t = dsmr5_with(concat!(
            "0-2:24.1.0(004)
0-2:96.1.0(3434343434343434343434343434343434)
",
            "0-2:24.2.1(170102160000W)(00012.345*GJ)
",
            "0-3:24.1.0(006)
0-3:96.1.0(3535353535353535353535353535353535)
",
            "0-3:24.2.1(170102160500W)(00003.210*m3)
",
            "0-4:24.1.0(002)
0-4:96.1.0(3636363636363636363636363636363636)
",
            "0-4:24.2.1(170102161000W)(000456.789*kWh)"
        ));
        let mut meter = Meter::new("p1_m", Seen::default(), "/dev/ttyUSB0");
        let u = meter.update(&telegram(&t), 1_700_000_000_000);
        let d = u.described.clone().unwrap();
        assert_eq!(d.kind.as_deref(), Some("grid_meter"));
        let names: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(
            names,
            [
                "grid",
                "l1",
                "l2",
                "l3",
                "gas",
                "heat",
                "warm_water",
                "electricity"
            ]
        );
        let at = |id: &str| d.parts.iter().find(|p| p.part == id).unwrap();
        assert_eq!(parts(&d)[5].1, vec![("heat_meter".to_owned(), vec![])]);
        assert_eq!(
            (at("heat").kind.as_deref(), at("heat").label.as_deref()),
            (Some("heat_meter"), None)
        );
        assert_eq!(
            (
                at("warm_water").kind.as_deref(),
                at("warm_water").label.as_deref()
            ),
            (Some("water_meter"), Some("Warm water"))
        );
        assert_eq!(parts(&d)[6].1, vec![("water_meter".to_owned(), vec![])]);
        // The sub-meter's energy is a reading of its own, never a second
        // energy meter of the device, and its part has no kind.
        assert_eq!(parts(&d)[7].1, vec![("reading".to_owned(), s(&["energy_total"]))]);
        assert_eq!(
            d.parts
                .iter()
                .filter(|p| p.capabilities.iter().any(|c| c.capability == "energy_meter"))
                .count(),
            1
        );
        assert_eq!(
            (
                at("electricity").kind.as_deref(),
                at("electricity").label.as_deref()
            ),
            (None, Some("Electricity sub-meter"))
        );
        let v = values(&u);
        let has = |p: &str, c: &str, val: &str, n: f64| {
            v.iter().any(|x| x.0 == p && x.1 == c && x.2 == val && x.3 == n)
        };
        assert!(has("heat", "heat_meter", "energy", 3_429_166.667), "{v:?}");
        assert!(has("warm_water", "water_meter", "volume", 3210.0), "{v:?}");
        assert!(has("electricity", "reading", "energy_total", 456_789.0), "{v:?}");
        let heat = u.readings.iter().find(|r| r.part == "heat").unwrap();
        assert_eq!(
            Some(heat.at),
            homesm_base::time::parse_rfc3339("2017-01-02T15:00:00Z")
        );
        // Each goes out when its reading moves on, as gas does.
        let again = meter.update(&telegram(&t), 1_700_000_001_000);
        assert!(again.readings.iter().all(|r| r.capability == "power_measurement"));
    }

    /// A district heating meter's reader, with no electricity of its own:
    /// a heat meter's device, from a recorded telegram.
    #[test]
    fn a_heat_meter_alone_is_a_heat_meter() {
        use crate::dsmr::tests::WARMTELINK;
        let mut meter = Meter::new("p1_w", Seen::default(), "192.168.1.41:8088");
        let u = meter.update(&telegram(&bytes(WARMTELINK)), 1_667_753_000_000);
        let d = u.described.clone().unwrap();
        assert_eq!(d.kind.as_deref(), Some("heat_meter"));
        assert_eq!(d.identifiers[0].value, "ADD3100000197602");
        assert_eq!(
            parts(&d),
            [("heat".to_owned(), vec![("heat_meter".to_owned(), vec![])])]
        );
        assert_eq!(
            values(&u),
            [(
                "heat".to_owned(),
                "heat_meter".to_owned(),
                "energy".to_owned(),
                1_385_000.0
            )]
        );
    }

    /// A reader with no electricity of its own and M-Bus meters of two
    /// kinds (heat, warm water) has no kind; one of one kind alone keeps it.
    #[test]
    fn a_reader_with_no_electricity_and_mixed_meters_has_no_kind() {
        use crate::dsmr::tests::{WARMTELINK, edited};
        let both = edited(
            WARMTELINK,
            "0-1:24.2.1(221106174315W)(4.986*GJ)",
            "0-1:24.2.1(221106174315W)(4.986*GJ)\n0-2:24.1.0(006)\n0-2:24.2.1(221106174315W)(00003.210*m3)",
        );
        let mut meter = Meter::new("p1_w", Seen::default(), "192.168.1.41:8088");
        let d = meter
            .update(&telegram(&both), 1_667_753_000_000)
            .described
            .unwrap();
        assert_eq!(d.kind, None);
        let names: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(names, ["heat", "warm_water"]);
        // Water and warm water are both water meters.
        let water = edited(
            WARMTELINK,
            "0-1:24.1.0(004)\n0-1:96.1.0(724251192D2C340C)\n0-1:24.2.1(221106174315W)(4.986*GJ)",
            "0-1:24.1.0(007)\n0-1:24.2.1(221106174315W)(00001.000*m3)\n0-2:24.1.0(006)\n0-2:24.2.1(221106174315W)(00003.210*m3)",
        );
        let mut meter = Meter::new("p1_x", Seen::default(), "192.168.1.42:8088");
        let d = meter
            .update(&telegram(&water), 1_667_753_000_000)
            .described
            .unwrap();
        assert_eq!(d.kind.as_deref(), Some("water_meter"));
    }

    /// Without a CRC (DSMR 2.2 and 3) an equipment id garbled in one
    /// telegram is no new meter: a new id is taken once it came in three
    /// telegrams in a row.
    #[test]
    fn a_new_id_without_a_crc_is_taken_after_three_telegrams() {
        use crate::dsmr::tests::DSMR3;
        let mut meter = Meter::new("p1_g", Seen::default(), "/dev/ttyUSB0");
        let u = meter.update(&telegram(&bytes(DSMR3)), 0);
        assert_eq!(u.described.unwrap().identifiers[0].value, "K8EG004046395507");
        let other = String::from_utf8(bytes(DSMR3)).unwrap().replace(
            "4B384547303034303436333935353037",
            "4B384547303034303436333935353039",
        );
        // Garbled once: nothing new.
        let u = meter.update(&telegram(other.as_bytes()), 1000);
        assert!(u.new_equipment.is_none() && u.described.is_none());
        assert_eq!(meter.seen.equipment, "K8EG004046395507");
        meter.update(&telegram(&bytes(DSMR3)), 2000);
        // A new meter: its id in three telegrams in a row.
        for t in [3000, 4000] {
            let u = meter.update(&telegram(other.as_bytes()), t);
            assert!(u.new_equipment.is_none(), "{t}");
        }
        let u = meter.update(&telegram(other.as_bytes()), 5000);
        assert_eq!(
            u.new_equipment,
            Some(("K8EG004046395507".to_owned(), "K8EG004046395509".to_owned()))
        );
        assert_eq!(u.described.unwrap().identifiers[0].value, "K8EG004046395509");
    }

    /// While a new id without a CRC waits for its third telegram, its
    /// telegrams send their power alone: no register or M-Bus reading of
    /// the new meter goes out under the old meter's serial.
    #[test]
    fn a_new_id_waiting_sends_its_power_alone() {
        use crate::dsmr::tests::DSMR3;
        let mut meter = Meter::new("p1_p", Seen::default(), "/dev/ttyUSB0");
        meter.update(&telegram(&bytes(DSMR3)), 0);
        let other = String::from_utf8(bytes(DSMR3))
            .unwrap()
            .replace(
                "4B384547303034303436333935353037",
                "4B384547303034303436333935353039",
            )
            .replacen("1-0:1.8.1(12345.678*kWh)", "1-0:1.8.1(00000.010*kWh)", 1)
            .replace("(00001.001)", "(00000.005)");
        for t in [1000, 2000] {
            let u = meter.update(&telegram(other.as_bytes()), t);
            assert!(
                u.readings.iter().all(|r| r.capability == "power_measurement"),
                "{t}: {:?}",
                u.readings
            );
        }
        let u = meter.update(&telegram(other.as_bytes()), 3000);
        assert!(u.new_equipment.is_some());
        assert!(
            u.readings.iter().any(|r| r.value == "imported"),
            "{:?}",
            u.readings
        );
        assert!(u.readings.iter().any(|r| r.part == "gas"), "{:?}", u.readings);
    }

    /// Cooling is a reading of its own, never heat; a second heat meter a
    /// part of its own.
    #[test]
    fn cooling_is_a_reading_and_a_second_heat_meter_a_part() {
        use crate::dsmr::tests::dsmr5_with;
        let t = dsmr5_with(concat!(
            "0-2:24.1.0(010)
0-2:96.1.0(3434343434343434343434343434343434)
",
            "0-2:24.2.1(170102160000W)(00001.000*GJ)
",
            "0-3:24.1.0(004)
0-3:96.1.0(3535353535353535353535353535353535)
",
            "0-3:24.2.1(170102160000W)(00002.000*GJ)
",
            "0-4:24.1.0(012)
0-4:96.1.0(3636363636363636363636363636363636)
",
            "0-4:24.2.1(170102160000W)(00003.000*GJ)"
        ));
        let mut meter = Meter::new("p1_c", Seen::default(), "/dev/ttyUSB0");
        let u = meter.update(&telegram(&t), 1_700_000_000_000);
        let d = u.described.clone().unwrap();
        let names: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(
            names,
            ["grid", "l1", "l2", "l3", "gas", "cooling", "heat", "heat_2"]
        );
        let cooling = d.parts.iter().find(|p| p.part == "cooling").unwrap();
        assert_eq!(
            (cooling.kind.as_deref(), cooling.label.as_deref()),
            (None, Some("Cooling"))
        );
        assert_eq!(parts(&d)[5].1, vec![("reading".to_owned(), s(&["energy_total"]))]);
        let v = values(&u);
        assert!(v.contains(&(
            "cooling".into(),
            "reading".into(),
            "energy_total".into(),
            277_777.778
        )));
        assert!(v.contains(&("heat".into(), "heat_meter".into(), "energy".into(), 555_555.556)));
        assert!(v.contains(&("heat_2".into(), "heat_meter".into(), "energy".into(), 833_333.333)));
        assert!(!v.iter().any(|x| x.0 == "cooling" && x.1 != "reading"));
    }
}
