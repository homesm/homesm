//! ESPHome's entities as HomeSM sees them: parts with catalogue
//! capabilities, readings from state messages, and commands turned into
//! the requests ESPHome accepts (`docs/modules/esphome.md`, "Mapping").

use std::collections::{BTreeMap, BTreeSet, HashSet};

use homesm_base::{Color, Data};
use homesm_modkit::energy;
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Limits, Part, PartCapability, RpcError, Versions, code,
};
use serde::{Deserialize, Serialize};

use crate::controls;
use crate::proto::{
    self, CATEGORY_NONE, Entity, EntityKind, LightCommand, StateValue, color, id, state_class,
};

/// The catalogue's range of colour temperatures.
pub const KELVIN_MIN: f64 = 1000.0;
pub const KELVIN_MAX: f64 = 10_000.0;
/// The longest part id the protocol allows, and a label.
const MAX_PART_ID: usize = 32;
const MAX_LABEL: usize = 60;
/// An LD2450's field of view and range, from its maker's datasheet: 60° to
/// each side, 6 m out.
pub const LD2450_FIELD: f64 = 120.0;
pub const LD2450_RANGE: f64 = 6.0;
/// People one device's parts follow, at most: an LD2450 follows three, two
/// of them on one ESP32 six.
const MAX_TARGETS: usize = 6;

/// What a device said about itself, kept so that it is described the same
/// while it cannot be reached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// The node name (`esphome: name:`), and its friendly name.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub friendly_name: String,
    /// The board (`esp32dev`), and the chip's maker.
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub manufacturer: String,
    #[serde(default)]
    pub esphome_version: String,
    /// `vendor.product` and its version, for devices built as a project.
    #[serde(default)]
    pub project_name: String,
    #[serde(default)]
    pub project_version: String,
    #[serde(default)]
    pub suggested_area: String,
    #[serde(default)]
    pub entities: Vec<Entity>,
    /// The energy sensors its meters read when it was last laid out, by
    /// key and sub-device: kept so that a meter goes on reading the same
    /// sensor when the device lists other totals beside it ([`relayout`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub meters: Vec<(u32, u32)>,
    /// The totals of gas, water and heat when it was last laid out, by key
    /// and sub-device, each with what it was (its meter's capability, or
    /// `reading`) and its part: kept so that a meter goes on reading the
    /// same sensor on the same part, and a reading on its own part, when
    /// the device lists others beside them ([`relayout`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<(u32, u32, String, String)>,
}

impl Profile {
    pub fn from_session(info: &proto::DeviceInfo, entities: Vec<Entity>) -> Profile {
        Profile {
            name: info.name.clone(),
            friendly_name: info.friendly_name.clone(),
            model: info.model.clone(),
            manufacturer: info.manufacturer.clone(),
            esphome_version: info.esphome_version.clone(),
            project_name: info.project_name.clone(),
            project_version: info.project_version.clone(),
            suggested_area: info.suggested_area.clone(),
            entities,
            meters: Vec::new(),
            media: Vec::new(),
        }
    }

    /// The name a person knows the device by.
    pub fn display_name(&self) -> &str {
        if !self.friendly_name.is_empty() {
            &self.friendly_name
        } else if !self.name.is_empty() {
            &self.name
        } else {
            "The device"
        }
    }
}

/// Twelve lower-case hexadecimal digits from `AA:BB:CC:DD:EE:FF`.
pub fn normalize_mac(mac: &str) -> Option<String> {
    let m: String = mac
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_ascii_lowercase();
    (m.len() == 12).then_some(m)
}

/// `aa:bb:cc:dd:ee:ff` from `aabbccddeeff`.
pub fn mac_colons(mac: &str) -> String {
    mac.as_bytes()
        .chunks(2)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

/// The device id: stable, from the MAC address.
pub fn device_id(mac: &str) -> String {
    format!("esphome_{mac}")
}

/// How an entity's state becomes readings, and what it accepts.
#[derive(Debug, Clone, PartialEq)]
pub enum Role {
    Switch,
    Light {
        brightness: bool,
        rgb: bool,
        ct: bool,
        effects: bool,
    },
    Binary {
        capability: &'static str,
        value: &'static str,
    },
    /// A measurement in the catalogue's unit: `stored = value * factor + offset`.
    Sensor {
        capability: &'static str,
        value: &'static str,
        factor: f64,
        offset: f64,
    },
    Identify,
    /// An event entity: its event types and the button events they are.
    Button {
        events: Vec<(String, &'static str, Option<u32>)>,
    },
    Cover {
        position: bool,
        tilt: bool,
        stop: bool,
    },
    Climate(Box<ClimateRole>),
    Lock,
    /// A fan: its number of speeds (0 for none) and its preset modes.
    Fan {
        speeds: u32,
        presets: Vec<String>,
    },
    Valve {
        position: bool,
    },
    Siren {
        duration: bool,
    },
    /// An alarm panel: ESPHome's feature bits, and when it wants a code.
    Alarm {
        features: u32,
        code_to_arm: bool,
        code_to_disarm: bool,
    },
    Media {
        pause: bool,
    },
    /// One of an LD2450's sensors of a person it follows.
    Target {
        axis: Axis,
    },
    /// A value summed from sensors' states: a part's power drawn less its
    /// power returned, a home battery's charge power less its discharge
    /// power. Each term is a sensor (its key and sub-device) and the factor
    /// its state is taken by (its unit's, turned for what goes out). It is
    /// sent when any of them changes, once each has been heard; with
    /// `state`, a home battery's state too, by its sign. A `whole` (a P1
    /// reader's register of all tariffs) is sent in its place while not
    /// every term has been heard, so one of the two counts, never both.
    Sum {
        capability: &'static str,
        value: &'static str,
        terms: Vec<(u32, u32, f64)>,
        state: bool,
        whole: Option<(u32, u32, f64)>,
    },
}

/// What an LD2450 target's sensor measures, in millimetres or millimetres
/// a second: across the sensor (x), straight out from it (y), or how fast
/// the person moves away from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Speed,
}

/// What a climate entity has.
#[derive(Debug, Clone, PartialEq)]
pub struct ClimateRole {
    pub current: bool,
    pub humidity: bool,
    pub two_point: bool,
    pub action: bool,
    /// ESPHome's mode and fan-mode numbers, and the device's own fan modes.
    pub modes: Vec<u32>,
    pub fan_modes: Vec<u32>,
    pub custom_fan_modes: Vec<String>,
    /// The fan modes that are speeds, slowest first (two or more, or none).
    pub levels: Vec<u32>,
}

/// An entity that has a place on a part.
#[derive(Debug, Clone, PartialEq)]
pub struct Mapped {
    pub key: u32,
    pub device_id: u32,
    pub part: String,
    pub role: Role,
}

/// The parts of a device and where each entity went.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout {
    pub parts: Vec<Part>,
    pub mapped: Vec<Mapped>,
    pub kind: Option<String>,
    /// Values the parts have from what the device is, not from its states,
    /// sent each time it connects: an LD2450's field of view and range.
    pub fixed: Vec<(String, &'static str, &'static str, Data)>,
    /// The energy sensors its meters read, by key and sub-device.
    pub meters: Vec<(u32, u32)>,
    /// Its totals of gas, water and heat, by key and sub-device, with what
    /// each is (its meter's capability, or `reading`) and its part.
    pub media: Vec<(u32, u32, String, String)>,
}

impl Layout {
    pub fn entity(&self, key: u32, device_id: u32) -> Option<&Mapped> {
        self.mapped
            .iter()
            .find(|m| m.key == key && m.device_id == device_id)
    }

    /// The entity that takes a command of `capability` on `part`.
    pub fn target(&self, part: &str, capability: &str) -> Option<&Mapped> {
        self.mapped.iter().find(|m| {
            m.part == part
                && match (&m.role, capability) {
                    (Role::Switch, "onoff")
                    | (Role::Identify, "identify")
                    | (Role::Cover { .. }, "window_covering")
                    | (Role::Climate(_), "thermostat" | "fan")
                    | (Role::Lock, "lock")
                    | (Role::Fan { .. }, "onoff" | "fan")
                    | (Role::Valve { .. }, "valve")
                    | (Role::Siren { .. }, "siren")
                    | (Role::Alarm { .. }, "alarm_panel")
                    | (Role::Media { .. }, "media_playback" | "volume") => true,
                    (Role::Light { .. }, c) => {
                        matches!(
                            c,
                            "onoff" | "level" | "color" | "color_temperature" | "light_effect"
                        )
                    }
                    _ => false,
                }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Climate,
    Energy,
    Battery,
    /// A home battery: its level, charge, discharge and power.
    Store,
    Alone,
}

fn is_battery(e: &Entity) -> bool {
    let t = format!("{} {}", e.object_id, e.name).to_ascii_lowercase();
    t.contains("batt")
}

/// Where a sensor goes: capability, value, conversion and group.
fn classify(e: &Entity) -> Option<(&'static str, &'static str, f64, f64, Group)> {
    let unit = e.unit.trim();
    Some(match (e.device_class.as_str(), unit) {
        ("temperature", "°C" | "C" | "℃") => {
            ("temperature_measurement", "temperature", 1.0, 0.0, Group::Climate)
        }
        ("temperature", "°F" | "F" | "℉") => (
            "temperature_measurement",
            "temperature",
            5.0 / 9.0,
            -160.0 / 9.0,
            Group::Climate,
        ),
        ("temperature", "K") => (
            "temperature_measurement",
            "temperature",
            1.0,
            -273.15,
            Group::Climate,
        ),
        ("humidity", "%") => ("humidity_measurement", "humidity", 1.0, 0.0, Group::Climate),
        ("illuminance", "lx" | "lux") => ("illuminance_measurement", "illuminance", 1.0, 0.0, Group::Alone),
        ("power", "W") => ("power_measurement", "power", 1.0, 0.0, Group::Energy),
        ("power", "kW") => ("power_measurement", "power", 1000.0, 0.0, Group::Energy),
        ("voltage", "V") if is_battery(e) => ("battery", "voltage", 1.0, 0.0, Group::Battery),
        ("voltage", "mV") if is_battery(e) => ("battery", "voltage", 0.001, 0.0, Group::Battery),
        ("voltage", "V") => ("power_measurement", "voltage", 1.0, 0.0, Group::Energy),
        ("voltage", "mV") => ("power_measurement", "voltage", 0.001, 0.0, Group::Energy),
        ("current", "A") => ("power_measurement", "current", 1.0, 0.0, Group::Energy),
        ("current", "mA") => ("power_measurement", "current", 0.001, 0.0, Group::Energy),
        ("energy", "Wh") => ("energy_meter", "imported", 1.0, 0.0, Group::Energy),
        ("energy", "kWh") => ("energy_meter", "imported", 1000.0, 0.0, Group::Energy),
        ("energy", "MWh") => ("energy_meter", "imported", 1_000_000.0, 0.0, Group::Energy),
        // Heat or gas, which is never energy drawn ([`other_meters`]).
        ("energy", "MJ") => (
            "energy_meter",
            "imported",
            1_000_000.0 / 3600.0,
            0.0,
            Group::Energy,
        ),
        ("energy", "GJ") => (
            "energy_meter",
            "imported",
            1_000_000_000.0 / 3600.0,
            0.0,
            Group::Energy,
        ),
        ("battery", "%") => ("battery", "level", 1.0, 0.0, Group::Battery),
        ("signal_strength", "dBm") => ("signal", "strength", 1.0, 0.0, Group::Alone),
        ("signal_strength", "%") => ("signal", "quality", 1.0, 0.0, Group::Alone),
        // The air: with temperature and humidity, as one sensor often
        // measures them all.
        ("carbon_dioxide", "ppm") => ("co2_measurement", "co2", 1.0, 0.0, Group::Climate),
        ("pm25", "µg/m³" | "μg/m³" | "ug/m3") => ("pm25_measurement", "pm25", 1.0, 0.0, Group::Climate),
        ("pm10", "µg/m³" | "μg/m³" | "ug/m3") => ("pm10_measurement", "pm10", 1.0, 0.0, Group::Climate),
        ("volatile_organic_compounds_parts", "ppm") => ("tvoc_measurement", "tvoc", 1.0, 0.0, Group::Climate),
        ("volatile_organic_compounds_parts", "ppb") => {
            ("tvoc_measurement", "tvoc", 0.001, 0.0, Group::Climate)
        }
        ("atmospheric_pressure" | "pressure", "hPa" | "mbar") => {
            ("pressure_measurement", "pressure", 1.0, 0.0, Group::Climate)
        }
        ("atmospheric_pressure" | "pressure", "kPa") => {
            ("pressure_measurement", "pressure", 10.0, 0.0, Group::Climate)
        }
        ("atmospheric_pressure" | "pressure", "Pa") => {
            ("pressure_measurement", "pressure", 0.01, 0.0, Group::Climate)
        }
        ("atmospheric_pressure" | "pressure", "inHg") => {
            ("pressure_measurement", "pressure", 33.86389, 0.0, Group::Climate)
        }
        _ => return None,
    })
}

/// Whether a sensor is one of an LD2450's for a person it follows, and
/// which: ESPHome gives them their icons (the names are the person's own),
/// or the names say it ("Target-1 X").
fn target_axis(e: &Entity) -> Option<Axis> {
    if e.kind != EntityKind::Sensor {
        return None;
    }
    let id = e.object_id.to_ascii_lowercase();
    let named = |end: &str| id.contains("target") && id.ends_with(end);
    match (e.unit.trim(), e.icon.as_str()) {
        ("mm", "mdi:alpha-x-box-outline") => Some(Axis::X),
        ("mm", "mdi:alpha-y-box-outline") => Some(Axis::Y),
        ("mm/s", "mdi:speedometer-slow") => Some(Axis::Speed),
        ("mm", _) if named("_x") => Some(Axis::X),
        ("mm", _) if named("_y") => Some(Axis::Y),
        ("mm/s", _) if named("_speed") => Some(Axis::Speed),
        _ => None,
    }
}

/// The values of a capability that the catalogue marks optional: a part
/// lists those it has.
fn optional(capability: &str, value: &str) -> bool {
    matches!(
        (capability, value),
        ("power_measurement", "voltage" | "current")
            | ("energy_meter", "exported" | "net")
            | ("energy_storage", "capacity" | "reserve" | "mode")
            | ("gas_meter", "energy" | "flow")
            | ("water_meter", "flow" | "temperature")
            | (
                "heat_meter",
                "power" | "volume" | "supply_temperature" | "return_temperature" | "flow"
            )
            | ("battery", "level" | "low" | "voltage")
            | ("signal", "strength" | "quality")
            | ("reading", _)
    )
}

/// Where an energy sensor goes: a meter of energy drawn (`imported`), a
/// meter of energy returned (`exported`, on the part of the drawn meter it
/// pairs with, or on a part of its own), a home battery's charge
/// (`imported`) or discharge (`exported`), a register that counts both
/// ways in one (`net`), or a `reading` total; a phase's reading of energy
/// drawn stays with that phase's power.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnergyRole {
    Meter,
    Out,
    Net,
    Charge,
    Discharge,
    Reading,
    PhaseReading,
}

fn is_energy_meter(e: &Entity) -> bool {
    e.kind == EntityKind::Sensor
        && target_axis(e).is_none()
        && classify(e).is_some_and(|(cap, ..)| cap == "energy_meter")
}

fn is_power(e: &Entity) -> bool {
    e.kind == EntityKind::Sensor
        && target_axis(e).is_none()
        && classify(e).is_some_and(|(cap, value, ..)| (cap, value) == ("power_measurement", "power"))
}

/// A battery's percentage (device class `battery`, in %).
fn is_level(e: &Entity) -> bool {
    e.kind == EntityKind::Sensor
        && classify(e).is_some_and(|(cap, value, ..)| (cap, value) == ("battery", "level"))
}

/// The phase a power, voltage, current or energy sensor is of, by its id
/// and name (`L1`, "Phase A").
fn phase_of(e: &Entity) -> Option<u8> {
    energy::phase(&[&e.object_id, &e.name])
}

/// The words a sensor is weighed by among its device's: its name, or its
/// id when it has none.
fn name_of(e: &Entity) -> &str {
    if e.name.trim().is_empty() {
        e.object_id.as_str()
    } else {
        e.name.as_str()
    }
}

/// The sensors of a sub-device with a role, by index into `ents`.
fn with_role<R: PartialEq + Copy>(ents: &[&Entity], roles: &[Option<R>], sub: u32, role: R) -> Vec<usize> {
    (0..ents.len())
        .filter(|i| ents[*i].device_id == sub && roles[*i] == Some(role))
        .collect()
}

/// For each of `out` (indexes into `ents`), the one of `drawn` it pairs
/// with by their names ([`energy::pair_up`]), as an index into `ents`.
fn pairs_of(ents: &[&Entity], drawn: &[usize], out: &[usize]) -> Vec<(usize, Option<usize>)> {
    let names =
        |of: &[usize]| -> Vec<[String; 1]> { of.iter().map(|i| [name_of(ents[*i]).to_owned()]).collect() };
    let (dn, on) = (names(drawn), names(out));
    let dn: Vec<[&str; 1]> = dn.iter().map(|[n]| [n.as_str()]).collect();
    let on: Vec<[&str; 1]> = on.iter().map(|[n]| [n.as_str()]).collect();
    let dn: Vec<&[&str]> = dn.iter().map(|n| n.as_slice()).collect();
    let on: Vec<&[&str]> = on.iter().map(|n| n.as_slice()).collect();
    out.iter()
        .copied()
        .zip(energy::pair_up(&dn, &on).into_iter().map(|d| d.map(|d| drawn[d])))
        .collect()
}

/// The energy sensors' roles (by index into `ents`), with each meter of
/// energy returned's pair and each sub-device's home battery.
struct Energy {
    roles: Vec<Option<EnergyRole>>,
    /// For a meter of energy returned, the meter of energy drawn it pairs
    /// with ([`energy::pair_up`]).
    pair: Vec<Option<usize>>,
    /// The sub-devices that are a home battery, each with its battery's
    /// percentage, which is the battery's `energy_storage.level`.
    stores: BTreeMap<u32, usize>,
}

/// The energy sensors' roles (by index into `ents`): each energy once, and
/// energy that went out never as energy drawn. A total that may go down
/// (state class `total`), one that starts again (a last reset, or a name of
/// a day, week, month or year) and heat or gas are readings. Energy drawn
/// is a meter (`imported`); energy that went out (returned, produced,
/// exported…) is a meter of its own direction (`exported`), on the part of
/// the meter of energy drawn it pairs with ([`energy::pair_up`]) or on a
/// part of its own. A battery's charge and discharge are a home battery's
/// `imported` and `exported` where the same sub-device gives the battery's
/// percentage, and readings where it does not. Within each direction, a
/// phase's or a tariff's share beside a total of the whole and a second
/// total of the same energy ([`energy::among`]) are readings, each
/// sub-device's totals weighed among themselves, and so is a sub-device's
/// total of the same energy as a total of the whole on the main device
/// ([`energy::whole_of`]). A sensor in `meters` (the device's meters when
/// it was last laid out) stays a meter when others come beside it
/// ([`energy::among_after`]).
fn energy_roles(ents: &[&Entity], meters: &[(u32, u32)]) -> Energy {
    let level = |sub: u32| (0..ents.len()).find(|i| ents[*i].device_id == sub && is_level(ents[*i]));
    let mut roles: Vec<Option<EnergyRole>> = ents
        .iter()
        .map(|e| {
            if !is_energy_meter(e) {
                return None;
            }
            if e.last_reset == state_class::LAST_RESET_AUTO {
                return Some(EnergyRole::Reading);
            }
            let texts = [e.object_id.as_str(), e.name.as_str()];
            // A total that can go down counts both ways in one register:
            // its part's `net`, never paired nor summed. A day's count, a
            // battery's and heat or gas stay readings.
            if e.state_class == state_class::TOTAL {
                // A battery's total is a reading, whatever the device's
                // level: never a net register on a part with no
                // `energy_storage`, where its discharge would be use.
                if energy::names_a_battery(&texts) || energy::discharges(&texts, &e.unit).is_some() {
                    return Some(EnergyRole::Reading);
                }
                return Some(match energy::counts(&texts, &e.unit) {
                    energy::Counts::Drawn | energy::Counts::Returned if !energy::period(&texts) => {
                        EnergyRole::Net
                    }
                    _ => EnergyRole::Reading,
                });
            }
            Some(match energy::counts(&texts, &e.unit) {
                energy::Counts::Drawn => EnergyRole::Meter,
                // On a home battery, a battery's energy out is its
                // discharge ("Battery Energy Out").
                energy::Counts::Returned
                    if !energy::period(&texts)
                        && energy::names_a_battery(&texts)
                        && level(e.device_id).is_some() =>
                {
                    EnergyRole::Discharge
                }
                energy::Counts::Returned if !energy::period(&texts) => EnergyRole::Out,
                energy::Counts::Stored if !energy::period(&texts) && level(e.device_id).is_some() => {
                    if energy::discharges(&texts, &e.unit) == Some(true) {
                        EnergyRole::Discharge
                    } else {
                        EnergyRole::Charge
                    }
                }
                _ => EnergyRole::Reading,
            })
        })
        .collect();
    let was = |i: usize| meters.contains(&(ents[i].key, ents[i].device_id));
    // Each sub-device is a device of its own (a circuit, another meter):
    // its totals are weighed among themselves, so two sub-devices' totals
    // of the same name are each counted.
    let mut subs: Vec<u32> = ents.iter().map(|e| e.device_id).collect();
    subs.sort_unstable();
    subs.dedup();
    for &sub in &subs {
        for dir in [
            EnergyRole::Meter,
            EnergyRole::Out,
            EnergyRole::Net,
            EnergyRole::Charge,
            EnergyRole::Discharge,
        ] {
            let of = with_role(ents, &roles, sub, dir);
            let names: Vec<[&str; 1]> = of.iter().map(|i| [name_of(ents[*i])]).collect();
            let names: Vec<&[&str]> = names.iter().map(|n| n.as_slice()).collect();
            let then: Vec<bool> = of.iter().map(|i| was(*i)).collect();
            for (i, among) in of.into_iter().zip(energy::among_after(&names, &then)) {
                roles[i] = Some(match among {
                    energy::Among::Meter => dir,
                    // A phase's share of energy drawn stays with that
                    // phase's power.
                    energy::Among::Share if dir == EnergyRole::Meter && phase_of(ents[i]).is_some() => {
                        EnergyRole::PhaseReading
                    }
                    energy::Among::Share | energy::Among::Same => EnergyRole::Reading,
                });
            }
        }
        // A home battery's part has one charge and one discharge: the first
        // of each.
        for dir in [EnergyRole::Charge, EnergyRole::Discharge] {
            for i in with_role(ents, &roles, sub, dir).into_iter().skip(1) {
                roles[i] = Some(EnergyRole::Reading);
            }
        }
    }
    // Then across the device: a total of the whole on the main device
    // ("Total Energy") takes the sub-devices' meters of the same energy
    // and direction (each "Energy": its phases, or the circuits it sums)
    // as its shares. Without one, each sub-device's meter stays a meter. A
    // meter stays one: sub-devices counted before a whole came go on, and
    // the whole is a reading.
    for dir in [EnergyRole::Meter, EnergyRole::Out, EnergyRole::Net] {
        for w in with_role(ents, &roles, 0, dir) {
            let shares: Vec<usize> = (0..ents.len())
                .filter(|j| {
                    ents[*j].device_id != 0
                        && roles[*j] == Some(dir)
                        && energy::whole_of(&[name_of(ents[w])], &[name_of(ents[*j])])
                })
                .collect();
            if shares.is_empty() {
                continue;
            }
            if !was(w) && shares.iter().any(|j| was(*j)) {
                roles[w] = Some(EnergyRole::Reading);
                continue;
            }
            for j in shares {
                roles[j] = Some(if dir == EnergyRole::Meter && phase_of(ents[j]).is_some() {
                    EnergyRole::PhaseReading
                } else {
                    EnergyRole::Reading
                });
            }
        }
    }
    // Each meter of energy returned beside the meter of energy drawn of its
    // sub-device whose words differ from its own only by words of
    // direction.
    let mut pair = vec![None; ents.len()];
    let mut stores = BTreeMap::new();
    for &sub in &subs {
        let drawn = with_role(ents, &roles, sub, EnergyRole::Meter);
        let out = with_role(ents, &roles, sub, EnergyRole::Out);
        for (o, d) in pairs_of(ents, &drawn, &out) {
            pair[o] = d;
        }
        let battery = [EnergyRole::Charge, EnergyRole::Discharge]
            .iter()
            .any(|r| !with_role(ents, &roles, sub, *r).is_empty());
        if battery && let Some(l) = level(sub) {
            stores.insert(sub, l);
        }
    }
    Energy { roles, pair, stores }
}

/// Where a power sensor goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PowerRole {
    /// Power drawn, or a power signed as the device gives it.
    Drawn,
    /// A power whose words say energy out (power produced, returned, fed
    /// in): the power returned of the power drawn it pairs with, else its
    /// part's power with its sign turned.
    Out,
    /// A home battery's power: as the device signs it (`None`), its charge
    /// power (`Some(false)`) or its discharge power (`Some(true)`).
    Battery(Option<bool>),
}

/// The power sensors' roles (by index into `ents`), with each pair.
struct Powers {
    roles: Vec<Option<PowerRole>>,
    /// For a power returned, the power drawn it pairs with; for a home
    /// battery's discharge power beside its charge power, the charge power.
    pair: Vec<Option<usize>>,
}

/// The power sensors' roles: on a sub-device that is a home battery, a
/// power whose words name the battery is the battery's (its charge and its
/// discharge power, the first of each, else the first power signed as the
/// device gives it); a power whose words say energy out pairs with a power
/// drawn of its sub-device by the words the totals pair by
/// ([`energy::pair_up`]); every other power is a power drawn, signed as the
/// device gives it.
fn power_roles(ents: &[&Entity], stores: &BTreeMap<u32, usize>) -> Powers {
    let mut roles: Vec<Option<PowerRole>> = ents
        .iter()
        .map(|e| {
            if !is_power(e) {
                return None;
            }
            let texts = [e.object_id.as_str(), e.name.as_str()];
            let out = energy::counts(&texts, &e.unit) == energy::Counts::Returned;
            // A battery's power out ("Battery Power Out") is its discharge
            // power.
            let battery = || energy::discharges(&texts, &e.unit).or(out.then_some(true));
            Some(
                if stores.contains_key(&e.device_id) && energy::names_a_battery(&texts) {
                    PowerRole::Battery(battery())
                } else if out {
                    PowerRole::Out
                } else {
                    PowerRole::Drawn
                },
            )
        })
        .collect();
    let mut pair = vec![None; ents.len()];
    let mut subs: Vec<u32> = ents.iter().map(|e| e.device_id).collect();
    subs.sort_unstable();
    subs.dedup();
    for sub in subs {
        // A battery's charge and discharge power, the first of each; else
        // its first signed power. The others are powers drawn.
        let charge = with_role(ents, &roles, sub, PowerRole::Battery(Some(false)));
        let discharge = with_role(ents, &roles, sub, PowerRole::Battery(Some(true)));
        let signed = with_role(ents, &roles, sub, PowerRole::Battery(None));
        let keep: Vec<usize> = if charge.is_empty() && discharge.is_empty() {
            signed.first().copied().into_iter().collect()
        } else {
            charge
                .first()
                .into_iter()
                .chain(discharge.first())
                .copied()
                .collect()
        };
        for i in charge.iter().chain(&discharge).chain(&signed) {
            if !keep.contains(i) {
                roles[*i] = Some(PowerRole::Drawn);
            }
        }
        if let [a, b] = keep[..] {
            pair[b] = Some(a);
        }
        let drawn = with_role(ents, &roles, sub, PowerRole::Drawn);
        let out = direction_first(ents, &drawn, with_role(ents, &roles, sub, PowerRole::Out));
        for (o, d) in pairs_of(ents, &drawn, &out) {
            pair[o] = d;
        }
    }
    Powers { roles, pair }
}

/// Whether an energy total is a tariff's share ("Tariff 1", "Afname dag"),
/// by the word rules: [`energy::among`] takes a total and the same total
/// with a word of the whole as one energy, its meter the whole, unless it
/// is a share, and a share that names a phase is a phase's.
fn tariff_share(e: &Entity) -> bool {
    let name = name_of(e);
    phase_of(e).is_none()
        && energy::among(&[&[name], &[name, "total"]]) == [energy::Among::Meter, energy::Among::Meter]
}

/// A name's words as the word rules split them: lower case, at every
/// character that is no letter or digit and where letters meet digits.
fn name_words(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut w = String::new();
    let mut digit = false;
    for c in name.chars().flat_map(char::to_lowercase) {
        if !c.is_alphanumeric() || (!w.is_empty() && c.is_ascii_digit() != digit) {
            if !w.is_empty() {
                out.push(std::mem::take(&mut w));
            }
            if !c.is_alphanumeric() {
                continue;
            }
        }
        digit = c.is_ascii_digit();
        w.push(c);
    }
    if !w.is_empty() {
        out.push(w);
    }
    out
}

/// The words a tariff's share is marked by, as the word rules read them: a
/// word that makes a total a share by itself ("Tariff", "dag", "night"),
/// and one that does so with the word beside it, which alone tells an
/// energy apart (the "1" after "Tariff", `T` and `1` in `T1`, "laag" before
/// "tarief"). Never another number: the "1" of "CT1", an OBIS code's.
fn tariff_marks(name: &str) -> Vec<String> {
    let w = name_words(name);
    let share =
        |x: &str| energy::among(&[&[x], &[x, "total"]]) == [energy::Among::Meter, energy::Among::Meter];
    // Its words tell no energy apart: a mark, a whole, a plain word.
    let nothing = |t: &str| energy::whole_of(&["total"], &[t]);
    let mut marks = BTreeSet::new();
    for (i, x) in w.iter().enumerate() {
        if share(x) {
            marks.insert(x.clone());
        }
        if let Some(y) = w.get(i + 1)
            && nothing(&format!("{x} {y}"))
        {
            for z in [x, y] {
                if !nothing(z) {
                    marks.insert(z.clone());
                }
            }
        }
    }
    marks.into_iter().collect()
}

/// Whether two tariff shares of one way are shares by tariff marks that
/// differ ([`tariff_marks`]): tariff 1 and 2, `T1` and `T2`, "laag" and
/// "hoog tarief", a day and a night; not two counts of the same mark (a
/// day's energy bought and a load's, two circuits' days).
fn marks_differ(a: &Entity, b: &Entity) -> bool {
    let (ma, mb) = (tariff_marks(name_of(a)), tariff_marks(name_of(b)));
    !ma.is_empty() && !mb.is_empty() && ma != mb
}

/// A name's words with its numbers and a country's name (a meter of
/// Luxembourg's, the `dsmr` component's `lux`) left out, and `drop`.
const COUNTRIES: &[&str] = &["luxembourg", "luxemburg", "lux"];

fn own_words(name: &str, drop: &[String]) -> BTreeSet<String> {
    name_words(name)
        .into_iter()
        .filter(|w| {
            !w.bytes().all(|c| c.is_ascii_digit()) && !COUNTRIES.contains(&w.as_str()) && !drop.contains(w)
        })
        .collect()
}

/// Whether a meter of a P1 reader is the total of its tariff shares' own
/// energy, their sum's whole: named by the register of all tariffs
/// (`1.8.0`, `2.8.0`), or its words, numbers and a country's name aside,
/// those of each share without its tariff marks ("Energy Consumed
/// Luxembourg" beside "Energy Consumed Tariff 1"). Any other meter ("Solar
/// Energy", "Heat Pump Energy") is a meter of its own.
fn whole_of_shares(whole: &Entity, shares: &[&Entity]) -> bool {
    let name = name_of(whole);
    if name.contains("1.8.0") || name.contains("2.8.0") {
        return true;
    }
    let words = own_words(name, &[]);
    !shares.is_empty()
        && shares
            .iter()
            .all(|e| own_words(name_of(e), &tariff_marks(name_of(e))) == words)
}

/// The sub-devices that are a P1 reader, as ESPHome's `dsmr` component
/// reads a smart meter: energy drawn and energy returned, each by tariff:
/// each way has two meters, by [`energy::among`] (no whole beside them),
/// that are tariff shares whose marks differ ([`marks_differ`]). A day's
/// counts beside their totals (a hybrid inverter's "Day Energy Bought" and
/// "Day Energy Sold") are readings, so no P1 reader.
fn p1_readers(ents: &[&Entity], energy: &Energy) -> BTreeSet<u32> {
    let mut subs: Vec<u32> = ents.iter().map(|e| e.device_id).collect();
    subs.sort_unstable();
    subs.dedup();
    let by_tariff = |sub: u32, role: EnergyRole| {
        let shares: Vec<usize> = with_role(ents, &energy.roles, sub, role)
            .into_iter()
            .filter(|i| tariff_share(ents[*i]))
            .collect();
        shares
            .iter()
            .enumerate()
            .any(|(n, a)| shares[n + 1..].iter().any(|b| marks_differ(ents[*a], ents[*b])))
    };
    subs.into_iter()
        .filter(|sub| by_tariff(*sub, EnergyRole::Meter) && by_tariff(*sub, EnergyRole::Out))
        .collect()
}

/// A P1 reader's tariff shares of one direction, with no whole of the same
/// words beside them (each still a meter), summed: for each, the value it
/// fills (`imported`, `exported`), the sum it is a term of, and the share
/// whose part it joins (none for the first drawn one, whose part both sums
/// are on). Another meter of that way on the reader, which is no share
/// (Luxembourg's register of all tariffs, `1-0:1.8.0`), is the sum's whole:
/// sent in its place while not every share has been heard, on the same
/// part, so the meter's energy counts once.
type Summed = Vec<Option<(&'static str, Role, Option<usize>)>>;

fn tariff_sums(ents: &[&Entity], energy: &Energy, p1: &BTreeSet<u32>) -> Summed {
    let mut out: Summed = vec![None; ents.len()];
    for &sub in p1 {
        let shares = |role| -> Vec<usize> {
            with_role(ents, &energy.roles, sub, role)
                .into_iter()
                .filter(|i| tariff_share(ents[*i]))
                .collect()
        };
        let (drawn, back) = (shares(EnergyRole::Meter), shares(EnergyRole::Out));
        let Some(&first) = drawn.first().or(back.first()) else {
            continue;
        };
        let whole_of = |role, shares: &[usize]| {
            let of: Vec<&Entity> = shares.iter().map(|i| ents[*i]).collect();
            with_role(ents, &energy.roles, sub, role).into_iter().find(|i| {
                !tariff_share(ents[*i]) && phase_of(ents[*i]).is_none() && whole_of_shares(ents[*i], &of)
            })
        };
        let term = |i: usize| (ents[i].key, sub, classify(ents[i]).map_or(1.0, |c| c.2));
        for (list, value, whole) in [
            (&drawn, "imported", whole_of(EnergyRole::Meter, &drawn)),
            (&back, "exported", whole_of(EnergyRole::Out, &back)),
        ] {
            if list.is_empty() {
                continue;
            }
            let terms: Vec<(u32, u32, f64)> = list.iter().map(|i| term(*i)).collect();
            for &i in list.iter().chain(whole.iter()) {
                let role = Role::Sum {
                    capability: "energy_meter",
                    value,
                    terms: terms.clone(),
                    state: false,
                    whole: whole.map(term),
                };
                out[i] = Some((value, role, (i != first).then_some(first)));
            }
        }
    }
    out
}

/// On a P1 reader, a power returned that its words pair with none pairs
/// with the first power drawn of its phase not paired yet, the whole's with
/// the whole's, when their words pair by the totals' rule
/// ([`energy::pairs`]) once the numbers in them are set aside: the `dsmr`
/// component's names differ by their registers too ("Power Consumed. OBIS:
/// 1-0:1.7.0", "Power Produced. OBIS: 1-0:2.7.0"). A power of a source
/// alone ("PV Power", "Solar power") beside a power drawn named by no word
/// of use ("Grid power") never pairs: it is a power of its own.
/// Powers out in the order they pair in: first those named as a power
/// drawn is with its word of use put in the place of a word of direction
/// ("Power Produced" beside "Power Consumed", numbers aside), then the
/// others, a source's alone ("PV Power") among them, each kind in the
/// device's order.
fn direction_first(ents: &[&Entity], drawn: &[usize], mut out: Vec<usize>) -> Vec<usize> {
    let words = |e: &Entity| -> Vec<String> {
        name_words(name_of(e))
            .into_iter()
            .filter(|w| !w.bytes().all(|c| c.is_ascii_digit()))
            .collect()
    };
    let alike = |o: usize| {
        let wo = words(ents[o]);
        drawn.iter().any(|d| {
            let wd = words(ents[*d]);
            wd.len() == wo.len() && wd.iter().zip(&wo).filter(|(a, b)| a != b).count() == 1
        })
    };
    out.sort_by_key(|o| !alike(*o));
    out
}

fn pair_by_phase(ents: &[&Entity], p1: &BTreeSet<u32>, powers: &mut Powers) {
    let words = |e: &Entity| -> String {
        name_of(e)
            .chars()
            .map(|c| if c.is_ascii_digit() { ' ' } else { c })
            .collect()
    };
    for &sub in p1 {
        let drawn = with_role(ents, &powers.roles, sub, PowerRole::Drawn);
        let out = direction_first(ents, &drawn, with_role(ents, &powers.roles, sub, PowerRole::Out));
        for o in out {
            if powers.pair[o].is_some() {
                continue;
            }
            let free = drawn.iter().copied().find(|d| {
                phase_of(ents[*d]) == phase_of(ents[o])
                    && !powers.pair.contains(&Some(*d))
                    && energy::pairs(&[&words(ents[*d])], &[&words(ents[o])])
            });
            powers.pair[o] = free;
        }
    }
}

/// A P1 reader's gas or water meter: device class `gas` or `water`, in m³
/// or litres, a total that only rises; its capability, which is its part's
/// kind too, and the factor to litres.
fn medium_of(e: &Entity) -> Option<(&'static str, f64)> {
    if e.kind != EntityKind::Sensor
        || e.state_class == state_class::TOTAL
        || e.last_reset == state_class::LAST_RESET_AUTO
        || energy::period(&[&e.object_id, &e.name])
    {
        return None;
    }
    let cap = match e.device_class.as_str() {
        "gas" => "gas_meter",
        "water" => "water_meter",
        _ => return None,
    };
    let factor = match e.unit.trim() {
        "m³" | "m3" | "m^3" => 1000.0,
        "L" | "l" => 1.0,
        _ => return None,
    };
    Some((cap, factor))
}

/// A meter's capability and the kind of its part.
fn meter_capability(m: energy::Meter) -> &'static str {
    match m {
        energy::Meter::Gas => "gas_meter",
        energy::Meter::Water => "water_meter",
        energy::Meter::Heat => "heat_meter",
    }
}

/// A meter of gas, water or heat on one device or sub-device, which is a
/// part of its own: its sensors (by index into the entities) and the
/// value each fills, with its factor and offset into the value's unit,
/// and the part it had when the device was last laid out.
struct MeterOf {
    device: u32,
    meter: energy::Meter,
    members: Vec<(usize, &'static str, f64, f64)>,
    part: Option<String>,
}

impl MeterOf {
    fn has(&self, value: &str) -> bool {
        self.members.iter().any(|m| m.1 == value)
    }
}

/// A device's meters of gas, water and heat, and the totals of theirs that
/// are readings (by index into the entities: the reading's value and the
/// factor into its unit).
struct Others {
    meters: Vec<MeterOf>,
    readings: Vec<(usize, &'static str, f64)>,
}

/// Whether a sensor's total only rises and never starts again: not the
/// state class `total`, not the old last reset, no word of a period.
fn rising(e: &Entity) -> bool {
    e.state_class != state_class::TOTAL
        && e.last_reset != state_class::LAST_RESET_AUTO
        && !energy::period(&[&e.object_id, &e.name])
}

/// Whether a meter's value is one its meter cannot be without, so that a
/// total of it may open a meter: a gas meter's volume or energy, a water
/// meter's volume, a heat meter's energy.
fn opens(meter: energy::Meter, value: &str) -> bool {
    match meter {
        energy::Meter::Gas => matches!(value, "volume" | "energy"),
        energy::Meter::Water => value == "volume",
        energy::Meter::Heat => value == "energy",
    }
}

/// The meters of gas, water and heat of a device's sensors
/// (`docs/development/modules.md`, "Energy totals"), each device and
/// sub-device's of its own. Its totals: energy that is heat or gas
/// ([`energy::Counts::HeatOrGas`]) is the gas meter's when its words name
/// gas ([`energy::names_gas`]), else the heat meter's; energy of the device
/// class `gas` the gas meter's; a volume of the class `gas` the gas
/// meter's; a volume of the class `water` or `volume` the heat meter's on
/// a device with a heat meter's energy unless its words name water and no
/// heat ([`energy::meters_named`]), and otherwise one of the class `water`
/// the water meter's. The totals of one value of one meter are weighed by
/// their names ([`energy::among_after`], the totals in `kept` the meters
/// they were): a share or a second total of the same is a reading. A total
/// joins the first meter of its kind that lacks its value; one that its
/// meter cannot be without ([`opens`]) else opens a meter, any other is a
/// reading. Then, on the device's meters: a flow (`volume_flow_rate`) is
/// the meter's its words name, when exactly one of those is there, or,
/// with words that name none, the device's one meter's; a power whose
/// words say heat power ([`energy::heat_power`]) and a temperature whose
/// words name a circuit's side ([`energy::side`]) the heat meter's; a
/// temperature whose words name water and no heat the water meter's. A
/// measurement only joins a meter that lacks its value. A P1 reader's gas
/// and water in litres are its own ([`medium_of`]).
fn other_meters(ents: &[&Entity], p1: &BTreeSet<u32>, kept: &[(u32, u32, String, String)]) -> Others {
    use energy::Meter::{Gas, Heat, Water};
    let sensor = |e: &Entity| {
        e.kind == EntityKind::Sensor
            && target_axis(e).is_none()
            && !(!p1.is_empty() && medium_of(e).is_some())
    };
    let texts = |e: &Entity| [e.object_id.clone(), e.name.clone()];
    let mut totals: Vec<Option<(energy::Meter, &'static str, f64)>> = vec![None; ents.len()];
    for (i, e) in ents.iter().enumerate() {
        if !sensor(e) || !rising(e) {
            continue;
        }
        let [id, name] = texts(e);
        let t = [id.as_str(), name.as_str()];
        totals[i] = match e.device_class.as_str() {
            "energy" if energy::counts(&t, &e.unit) == energy::Counts::HeatOrGas => {
                energy::watt_hours(&e.unit)
                    .map(|f| (if energy::names_gas(&t) { Gas } else { Heat }, "energy", f))
            }
            "gas" => energy::litres(&e.unit)
                .map(|f| (Gas, "volume", f))
                .or_else(|| energy::watt_hours(&e.unit).map(|f| (Gas, "energy", f))),
            _ => None,
        };
    }
    // A volume of water or of no medium, once the heat totals are known.
    let heat_on = |sub: u32| {
        (0..ents.len())
            .any(|i| ents[i].device_id == sub && totals[i].is_some_and(|t| (t.0, t.1) == (Heat, "energy")))
    };
    let heat: Vec<bool> = ents.iter().map(|e| heat_on(e.device_id)).collect();
    for (i, e) in ents.iter().enumerate() {
        if !sensor(e) || !rising(e) || totals[i].is_some() {
            continue;
        }
        let [id, name] = texts(e);
        let water = energy::meters_named(&[&id, &name]) == [Water];
        totals[i] = match e.device_class.as_str() {
            "water" | "volume" if heat[i] && !water => energy::litres(&e.unit).map(|f| (Heat, "volume", f)),
            "water" => energy::litres(&e.unit).map(|f| (Water, "volume", f)),
            _ => None,
        };
    }
    // The totals of one value of one meter on one device, weighed by their
    // names: a share of a whole and a second total of the same are
    // readings.
    let mut readings = Vec::new();
    let mut groups: Vec<(u32, energy::Meter, &'static str)> = Vec::new();
    for (i, t) in totals.iter().enumerate() {
        if let Some((m, v, _)) = *t
            && !groups.contains(&(ents[i].device_id, m, v))
        {
            groups.push((ents[i].device_id, m, v));
        }
    }
    // Where a total was its meter's before: its part.
    let was = |i: usize, m: energy::Meter| {
        kept.iter()
            .find(|k| (k.0, k.1, k.2.as_str()) == (ents[i].key, ents[i].device_id, meter_capability(m)))
            .map(|k| k.3.clone())
    };
    let reading_of = |value: &str| {
        if value == "energy" {
            "energy_total"
        } else {
            "volume_total"
        }
    };
    for (sub, m, v) in groups {
        let of: Vec<usize> = (0..ents.len())
            .filter(|i| ents[*i].device_id == sub && totals[*i].is_some_and(|t| (t.0, t.1) == (m, v)))
            .collect();
        let names: Vec<[&str; 1]> = of.iter().map(|i| [name_of(ents[*i])]).collect();
        let names: Vec<&[&str]> = names.iter().map(|n| n.as_slice()).collect();
        let then: Vec<bool> = of.iter().map(|i| was(*i, m).is_some()).collect();
        for (i, among) in of.into_iter().zip(energy::among_after(&names, &then)) {
            if among != energy::Among::Meter
                && let Some((_, v, f)) = totals[i].take()
            {
                readings.push((i, reading_of(v), f));
            }
        }
    }
    // The meters: first the totals a meter cannot be without, which open
    // one where none of their kind lacks them, then the others, which join
    // one or are readings.
    let mut out: Vec<MeterOf> = Vec::new();
    for first in [true, false] {
        for (i, t) in totals.iter().enumerate() {
            let Some((meter, value, factor)) = *t else {
                continue;
            };
            if opens(meter, value) != first {
                continue;
            }
            let sub = ents[i].device_id;
            match out
                .iter()
                .position(|m| m.device == sub && m.meter == meter && !m.has(value))
            {
                Some(m) => out[m].members.push((i, value, factor, 0.0)),
                None if first => out.push(MeterOf {
                    device: sub,
                    meter,
                    members: vec![(i, value, factor, 0.0)],
                    part: None,
                }),
                None => readings.push((i, reading_of(value), factor)),
            }
        }
    }
    readings.sort_by_key(|r| r.0);
    // The measurements, on a meter of their device.
    for (i, e) in ents.iter().enumerate() {
        if !sensor(e) || totals[i].is_some() || readings.iter().any(|r| r.0 == i) {
            continue;
        }
        let [id, name] = texts(e);
        let t = [id.as_str(), name.as_str()];
        let sub = e.device_id;
        let found = |m: energy::Meter| out.iter().any(|o| o.device == sub && o.meter == m);
        let measured: Option<(energy::Meter, &'static str, f64, f64)> = match e.device_class.as_str() {
            "volume_flow_rate" => energy::litres_a_minute(&e.unit).and_then(|f| {
                let named = energy::meters_named(&t);
                let here: Vec<energy::Meter> = if named.is_empty() {
                    [Gas, Water, Heat].into_iter().filter(|m| found(*m)).collect()
                } else {
                    named.into_iter().filter(|m| found(*m)).collect()
                };
                match here[..] {
                    [m] => Some((m, "flow", f, 0.0)),
                    _ => None,
                }
            }),
            _ if is_power(e) && found(Heat) && energy::heat_power(&t) => {
                classify(e).map(|c| (Heat, "power", c.2, c.3))
            }
            "temperature" => classify(e).and_then(|c| {
                let named = energy::meters_named(&t);
                match energy::side(&t) {
                    Some(energy::Side::Supply) if found(Heat) => Some((Heat, "supply_temperature", c.2, c.3)),
                    Some(energy::Side::Return) if found(Heat) => Some((Heat, "return_temperature", c.2, c.3)),
                    _ if found(Water) && named == [Water] => Some((Water, "temperature", c.2, c.3)),
                    _ => None,
                }
            }),
            _ => None,
        };
        let Some((meter, value, factor, offset)) = measured else {
            continue;
        };
        if let Some(m) = out
            .iter()
            .position(|m| m.device == sub && m.meter == meter && !m.has(value))
        {
            out[m].members.push((i, value, factor, offset));
        }
    }
    // Each meter keeps the part one of its totals had as a meter of its
    // kind, where no meter before it took that part.
    for m in 0..out.len() {
        let had = out[m].members.iter().find_map(|x| was(x.0, out[m].meter));
        if let Some(id) = had
            && !out[..m].iter().any(|o| o.part.as_deref() == Some(id.as_str()))
        {
            out[m].part = Some(id);
        }
    }
    Others {
        meters: out,
        readings,
    }
}

// The button event an ESPHome event type is, with a press count.
pub fn button_event(event_type: &str) -> Option<(&'static str, Option<u32>)> {
    let t = event_type.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    Some(match t.as_str() {
        "press" | "pressed" | "single" | "single_press" | "single_click" | "click" | "short_press"
        | "short_click" | "tap" | "single_tap" | "ring" => ("pressed", None),
        "double" | "double_press" | "double_click" | "double_tap" => ("multi_pressed", Some(2)),
        "triple" | "triple_press" | "triple_click" | "triple_tap" => ("multi_pressed", Some(3)),
        "long" | "long_press" | "long_click" | "hold" | "held" => ("long_pressed", None),
        "release" | "released" | "long_release" | "long_press_release" | "hold_release" => ("released", None),
        _ => return None,
    })
}

/// A part id from an object id: `[a-z0-9_]`, at most 32 characters, not
/// used yet on this device.
fn part_id(object_id: &str, used: &mut HashSet<String>) -> String {
    let mut base: String = object_id
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(MAX_PART_ID)
        .collect();
    if base.is_empty() {
        base = "entity".into();
    }
    let mut id = base.clone();
    let mut n = 2;
    while used.contains(&id) {
        let suffix = format!("_{n}");
        let keep = MAX_PART_ID - suffix.len();
        id = format!("{}{suffix}", &base[..base.len().min(keep)]);
        n += 1;
    }
    used.insert(id.clone());
    id
}

fn label(name: &str, fallback: &str) -> Option<String> {
    let l = if name.trim().is_empty() {
        fallback
    } else {
        name.trim()
    };
    (!l.is_empty()).then(|| l.chars().take(MAX_LABEL).collect())
}

/// The words the names start with in common: "BME280 Temperature" and
/// "BME280 Humidity" give "BME280".
fn common_words(names: &[&str]) -> Option<String> {
    let first: Vec<&str> = names.first()?.split_whitespace().collect();
    let mut n = first.len();
    for other in &names[1..] {
        let w: Vec<&str> = other.split_whitespace().collect();
        n = n.min(first.iter().zip(w.iter()).take_while(|(a, b)| a == b).count());
    }
    (n > 0).then(|| first[..n].join(" "))
}

/// Whether the device says it is a plug.
fn says_plug(p: &Profile) -> bool {
    [&p.name, &p.friendly_name, &p.model, &p.project_name]
        .iter()
        .any(|s| s.to_ascii_lowercase().contains("plug"))
}

/// A light's abilities from its colour modes.
fn light_role(e: &Entity) -> Role {
    let bits = e.color_modes.iter().fold(0, |a, m| a | m);
    let mireds = e.min_mireds > 0.0 && e.max_mireds > e.min_mireds;
    Role::Light {
        brightness: bits & color::BRIGHTNESS != 0,
        rgb: bits & color::RGB != 0,
        ct: bits & (color::COLOR_TEMPERATURE | color::COLD_WARM_WHITE) != 0 && mireds,
        effects: e.effects.iter().any(|x| x != "None"),
    }
}

fn light_part(e: &Entity, role: &Role) -> Vec<PartCapability> {
    let Role::Light {
        brightness,
        rgb,
        ct,
        effects,
    } = role
    else {
        return Vec::new();
    };
    let mut caps = vec![PartCapability::new("onoff")];
    if *brightness {
        caps.push(PartCapability::new("level").with_features(&["transition"]));
    }
    if *rgb {
        caps.push(PartCapability::new("color"));
    }
    if *ct {
        let min = (1e6 / f64::from(e.max_mireds))
            .round()
            .clamp(KELVIN_MIN, KELVIN_MAX);
        let max = (1e6 / f64::from(e.min_mireds))
            .round()
            .clamp(KELVIN_MIN, KELVIN_MAX);
        caps.push(PartCapability::new("color_temperature").with_limit("kelvin", Limits::range(min, max)));
    }
    if *effects {
        let options: Vec<String> = e.effects.iter().filter(|x| *x != "None").cloned().collect();
        caps.push(PartCapability::new("light_effect").with_limit("effect", Limits::new().options(options)));
    }
    caps
}

/// Capabilities for a group of sensors, each capability once, with the
/// optional values it has.
fn sensor_caps(members: &[(&'static str, &'static str)]) -> Vec<PartCapability> {
    let mut caps: Vec<PartCapability> = Vec::new();
    for (cap, value) in members {
        let i = match caps.iter().position(|c| c.capability == *cap) {
            Some(i) => i,
            None => {
                caps.push(PartCapability::new(cap));
                caps.len() - 1
            }
        };
        if optional(cap, value) && !caps[i].values.iter().any(|v| v == value) {
            caps[i].values.push((*value).to_owned());
        }
    }
    caps
}

/// A sensor in a group: its index into the entities, the capability and
/// value it fills, and how its state becomes that value.
struct Member {
    entity: usize,
    capability: &'static str,
    value: &'static str,
    role: Role,
}

/// Which group a sensor joins.
#[derive(Clone, Copy)]
enum Join {
    /// The first that does not have its value yet.
    Free,
    /// The first with no energy meter and no power of the other way: a
    /// meter of energy drawn (`false`) never beside a power returned, one
    /// of energy returned (`true`) never beside a power drawn.
    NoMeter(bool),
    /// The first without its value and without a meter of energy returned
    /// alone: a power drawn never on a part that only gives energy out.
    Drawn,
}

struct SensorGroup {
    group: Group,
    /// The sub-device its sensors are of (0, the main device): a group
    /// never takes another device's sensors.
    device: u32,
    /// The phase of a group of power readings, when their names say one.
    phase: Option<u8>,
    members: Vec<Member>,
}

impl SensorGroup {
    fn has(&self, cap: &str, value: &str) -> bool {
        self.members
            .iter()
            .any(|m| m.capability == cap && m.value == value)
    }

    /// Whether it has a power of energy drawn (or signed as the device
    /// gives it), and whether a power returned, its sign turned.
    fn powers(&self) -> (bool, bool) {
        let (mut drawn, mut out) = (false, false);
        for m in &self.members {
            match &m.role {
                Role::Sensor {
                    capability: "power_measurement",
                    value: "power",
                    factor,
                    ..
                } if *factor < 0.0 => out = true,
                Role::Sensor {
                    capability: "power_measurement",
                    value: "power",
                    ..
                }
                | Role::Sum {
                    capability: "power_measurement",
                    ..
                } => drawn = true,
                _ => {}
            }
        }
        (drawn, out)
    }
}

/// Lays out a device's parts from its entities.
pub fn layout(p: &Profile) -> Layout {
    let fallback = p.display_name().to_owned();
    let ents: Vec<&Entity> = p.entities.iter().filter(|e| !e.disabled).collect();
    // The parts of the meters of gas, water and heat laid out before stay
    // theirs.
    let mut used: HashSet<String> = p.media.iter().map(|m| m.3.clone()).collect();
    let mut parts: Vec<Part> = Vec::new();
    let mut mapped: Vec<Mapped> = Vec::new();
    let add = |e: &Entity, part: &str, role: Role, mapped: &mut Vec<Mapped>| {
        mapped.push(Mapped {
            key: e.key,
            device_id: e.device_id,
            part: part.to_owned(),
            role,
        });
    };
    // Lights and switches that a person uses; settings of the device
    // itself (entity category `config` or `diagnostic`) are left out.
    for e in ents
        .iter()
        .filter(|e| e.kind == EntityKind::Light && e.category == CATEGORY_NONE)
    {
        let role = light_role(e);
        let id = part_id(&e.object_id, &mut used);
        parts.push(
            Part::new(id.clone(), light_part(e, &role))
                .kind("light")
                .label(label(&e.name, &fallback)),
        );
        add(e, &id, role, &mut mapped);
    }
    let lights = parts.len();
    let switches: Vec<&&Entity> = ents
        .iter()
        .filter(|e| e.kind == EntityKind::Switch && e.category == CATEGORY_NONE)
        .collect();
    let mut switch_parts = Vec::new();
    for e in &switches {
        let kind = match e.device_class.as_str() {
            "outlet" => Some("plug"),
            "switch" => Some("switch"),
            _ if says_plug(p) => Some("plug"),
            _ => None,
        };
        let id = part_id(&e.object_id, &mut used);
        switch_parts.push(parts.len());
        parts.push(
            Part::new(id.clone(), vec![PartCapability::new("onoff")])
                .kind(kind)
                .label(label(&e.name, &fallback)),
        );
        add(e, &id, Role::Switch, &mut mapped);
    }
    // Covers, fans, climates, locks, valves, sirens, alarm panels and
    // media players.
    for e in ents.iter().filter(|e| e.category == CATEGORY_NONE) {
        let Some((role, capabilities, kind)) = controls::part(e) else {
            continue;
        };
        let id = part_id(&e.object_id, &mut used);
        parts.push(
            Part::new(id.clone(), capabilities)
                .kind(kind)
                .label(label(&e.name, &fallback)),
        );
        add(e, &id, role, &mut mapped);
    }
    for e in ents.iter().filter(|e| e.kind == EntityKind::BinarySensor) {
        let (capability, value, kind) = match e.device_class.as_str() {
            "motion" | "occupancy" | "presence" => ("occupancy", "occupied", "motion_sensor"),
            "door" | "window" | "opening" | "garage_door" => ("contact", "open", "contact_sensor"),
            "moisture" => ("water_leak", "leak", "leak_sensor"),
            "smoke" => ("smoke", "detected", "smoke_sensor"),
            "carbon_monoxide" => ("carbon_monoxide", "detected", "smoke_sensor"),
            _ => continue,
        };
        let id = part_id(&e.object_id, &mut used);
        parts.push(
            Part::new(id.clone(), vec![PartCapability::new(capability)])
                .kind(kind)
                .label(label(&e.name, &fallback)),
        );
        add(e, &id, Role::Binary { capability, value }, &mut mapped);
    }
    // Sensors, in groups of each sub-device (and of the main device): the
    // first temperature with the first humidity, the first power with the
    // first voltage, current and energy, and so on in the order the device
    // lists them; power readings named as a phase (L1, "Phase A") with
    // that phase's. A meter of energy drawn never joins a group with
    // another meter; a meter of energy returned and a power returned join
    // the group of what they pair with, and a meter of energy returned that
    // pairs with none a group with no meter. A home battery's level,
    // charge, discharge and power are one group.
    let mut energy = energy_roles(&ents, &p.meters);
    let mut powers = power_roles(&ents, &energy.stores);
    // A P1 reader (ESPHome's `dsmr` component) is read as the P1 module
    // reads a meter: its tariffs summed, its powers by phase, its gas and
    // water meters parts of their own.
    let p1 = p1_readers(&ents, &energy);
    // A net register beside a pair of meters drawn and returned of its own
    // words is their energy, and on a P1 reader every net register is one
    // of its registers: readings, never a second meter.
    let nets: Vec<usize> = (0..ents.len())
        .filter(|i| energy.roles[*i] == Some(EnergyRole::Net))
        .filter(|i| {
            let n = ents[*i];
            p1.contains(&n.device_id)
                || (0..ents.len()).any(|o| {
                    energy.roles[o] == Some(EnergyRole::Out)
                        && ents[o].device_id == n.device_id
                        && energy.pair[o].is_some_and(|d| {
                            energy::net_of(&[name_of(n)], &[name_of(ents[d])], &[name_of(ents[o])])
                        })
                })
        })
        .collect();
    for i in nets {
        energy.roles[i] = Some(EnergyRole::Reading);
    }
    pair_by_phase(&ents, &p1, &mut powers);
    let summed = tariff_sums(&ents, &energy, &p1);
    let mut media: Vec<(usize, &'static str, f64)> = Vec::new();
    let mut groups: Vec<SensorGroup> = Vec::new();
    // Gas, water and heat meters: parts of their own, never beside
    // electricity, and no power of theirs pairs with another.
    let others = other_meters(&ents, &p1, &p.media);
    let mut taken = vec![false; ents.len()];
    for m in &others.meters {
        for x in &m.members {
            taken[x.0] = true;
        }
    }
    for r in &others.readings {
        taken[r.0] = true;
    }
    for (o, x) in powers.pair.iter_mut().enumerate() {
        if taken[o] || x.is_some_and(|j| taken[j]) {
            *x = None;
        }
    }
    // Members placed once the others are, in the group of the sensor they
    // pair with (by index into the entities).
    let mut beside: Vec<(usize, Member)> = Vec::new();
    // Powers out that pair with none, placed after the others.
    let mut alone: Vec<Member> = Vec::new();
    for (i, e) in ents.iter().enumerate() {
        if e.kind != EntityKind::Sensor || target_axis(e).is_some() {
            continue;
        }
        if !p1.is_empty()
            && let Some((cap, factor)) = medium_of(e)
        {
            media.push((i, cap, factor));
            continue;
        }
        if taken[i] {
            continue;
        }
        let Some((cap, value, factor, offset, group)) = classify(e) else {
            continue;
        };
        let sensor = |capability: &'static str, value: &'static str, factor: f64| Role::Sensor {
            capability,
            value,
            factor,
            offset,
        };
        let member = |capability: &'static str, value: &'static str, role: Role| Member {
            entity: i,
            capability,
            value,
            role,
        };
        // A power summed from this sensor's and another's (`other`), each by
        // its factor; the battery's state too where `state`.
        let sum = |other: usize, own: f64, theirs: f64, state: bool| {
            let o = ents[other];
            let f = classify(o).map_or(1.0, |c| c.2);
            Role::Sum {
                capability: "power_measurement",
                value: "power",
                terms: vec![
                    (e.key, e.device_id, own * factor),
                    (o.key, o.device_id, theirs * f),
                ],
                state,
                whole: None,
            }
        };
        // A P1 reader's tariff share: a term of its direction's sum, on the
        // part of its first share drawn.
        let (m, group, join) = if let Some((value, role, first)) = summed[i].clone() {
            let m = member(cap, value, role);
            match first {
                Some(j) => {
                    beside.push((j, m));
                    continue;
                }
                None => (m, group, Join::NoMeter(value == "exported")),
            }
        } else {
            match (energy.roles[i], powers.roles[i]) {
                (Some(EnergyRole::Reading), _) => (
                    member(
                        "reading",
                        "energy_total",
                        sensor("reading", "energy_total", factor),
                    ),
                    Group::Alone,
                    Join::Free,
                ),
                (Some(EnergyRole::PhaseReading), _) => (
                    member(
                        "reading",
                        "energy_total",
                        sensor("reading", "energy_total", factor),
                    ),
                    group,
                    Join::Free,
                ),
                (Some(EnergyRole::Meter), _) => (
                    member(cap, "imported", sensor(cap, "imported", factor)),
                    group,
                    Join::NoMeter(false),
                ),
                (Some(EnergyRole::Net), _) => {
                    // A register the words give as energy out rises with
                    // what went out: turned, a rise is energy returned.
                    let out = energy::counts(&[&e.object_id, &e.name], &e.unit) == energy::Counts::Returned;
                    let f = if out { -factor } else { factor };
                    (
                        member(cap, "net", sensor(cap, "net", f)),
                        group,
                        Join::NoMeter(false),
                    )
                }
                (Some(EnergyRole::Out), _) => {
                    let m = member(cap, "exported", sensor(cap, "exported", factor));
                    if let Some(j) = energy.pair[i] {
                        beside.push((j, m));
                        continue;
                    }
                    (m, group, Join::NoMeter(true))
                }
                (Some(EnergyRole::Charge), _) => (
                    member(cap, "imported", sensor(cap, "imported", factor)),
                    Group::Store,
                    Join::Free,
                ),
                (Some(EnergyRole::Discharge), _) => (
                    member(cap, "exported", sensor(cap, "exported", factor)),
                    Group::Store,
                    Join::Free,
                ),
                (_, Some(PowerRole::Drawn)) => {
                    // A power drawn that a power returned pairs with: their
                    // difference.
                    let role = match (0..ents.len()).find(|o| powers.pair[*o] == Some(i)) {
                        Some(o) => sum(o, 1.0, -1.0, false),
                        None => sensor(cap, value, factor),
                    };
                    (member(cap, value, role), group, Join::Drawn)
                }
                (_, Some(PowerRole::Out)) => match powers.pair[i] {
                    Some(j) => {
                        beside.push((j, member(cap, value, sum(j, -1.0, 1.0, false))));
                        continue;
                    }
                    None => {
                        alone.push(member(cap, value, sensor(cap, value, -factor)));
                        continue;
                    }
                },
                (_, Some(PowerRole::Battery(way))) => {
                    let sign = if way == Some(true) { -1.0 } else { 1.0 };
                    let other = (0..ents.len()).find(|o| powers.pair[*o] == Some(i));
                    let role = match (way, other) {
                        (None, _) => sensor(cap, value, factor),
                        (Some(_), Some(o)) => sum(o, sign, -sign, true),
                        (Some(_), None) => Role::Sum {
                            capability: cap,
                            value,
                            terms: vec![(e.key, e.device_id, sign * factor)],
                            state: true,
                            whole: None,
                        },
                    };
                    let m = member(cap, value, role);
                    match powers.pair[i] {
                        Some(j) => {
                            beside.push((
                                j,
                                Member {
                                    role: sum(j, sign, -sign, true),
                                    ..m
                                },
                            ));
                            continue;
                        }
                        None => (m, Group::Store, Join::Free),
                    }
                }
                _ if energy.stores.get(&e.device_id) == Some(&i) => (
                    member(
                        "energy_storage",
                        "level",
                        sensor("energy_storage", "level", factor),
                    ),
                    Group::Store,
                    Join::Free,
                ),
                _ => (member(cap, value, sensor(cap, value, factor)), group, Join::Free),
            }
        };
        let phase = (group == Group::Energy).then(|| phase_of(e)).flatten();
        let fits = |g: &SensorGroup| g.group == group && g.device == e.device_id && g.phase == phase;
        let at = (group != Group::Alone)
            .then(|| {
                let free = groups
                    .iter()
                    .position(|g| fits(g) && !g.has(m.capability, m.value));
                match join {
                    Join::Free => free,
                    Join::Drawn => groups.iter().position(|g| {
                        fits(g)
                            && !g.has(m.capability, m.value)
                            && !(g.has("energy_meter", "exported") && !g.has("energy_meter", "imported"))
                    }),
                    Join::NoMeter(out) => groups.iter().position(|g| {
                        let (drawn, turned) = g.powers();
                        fits(g)
                            && !g.members.iter().any(|x| x.capability == "energy_meter")
                            && !(if out { drawn } else { turned })
                    }),
                }
            })
            .flatten();
        match at {
            Some(g) => groups[g].members.push(m),
            None => groups.push(SensorGroup {
                group,
                device: e.device_id,
                phase,
                members: vec![m],
            }),
        }
    }
    for (j, m) in beside {
        match groups
            .iter()
            .position(|g| g.members.iter().any(|x| x.entity == j))
        {
            Some(g) => groups[g].members.push(m),
            None => {
                let e = ents[m.entity];
                groups.push(SensorGroup {
                    group: Group::Energy,
                    device: e.device_id,
                    phase: phase_of(e),
                    members: vec![m],
                });
            }
        }
    }
    // A power out that pairs with none: on the part of a meter of energy
    // out with no power, else on one with no energy drawn, no net register
    // and no power, else on a part of its own; never on a part of a meter
    // of energy drawn or of a net register.
    for m in alone {
        let e = ents[m.entity];
        let phase = phase_of(e);
        let fits = |g: &SensorGroup| {
            g.group == Group::Energy
                && g.device == e.device_id
                && g.phase == phase
                && !g.has("energy_meter", "imported")
                && !g.has("energy_meter", "net")
                && !g.has("power_measurement", "power")
        };
        // A part of energy out alone only where its total shares the
        // power's words (the first such in the device's order), never one
        // of other words; else a part with no energy meter and no power.
        let words_of = |g: &SensorGroup| {
            g.members.iter().any(|x| {
                x.capability == "energy_meter"
                    && energy::shares_words(&[name_of(e)], &[name_of(ents[x.entity])])
            })
        };
        let at = groups
            .iter()
            .position(|g| fits(g) && g.has("energy_meter", "exported") && words_of(g))
            .or_else(|| {
                groups
                    .iter()
                    .position(|g| fits(g) && !g.has("energy_meter", "exported"))
            });
        match at {
            Some(g) => groups[g].members.push(m),
            None => groups.push(SensorGroup {
                group: Group::Energy,
                device: e.device_id,
                phase,
                members: vec![m],
            }),
        }
    }
    // Voltage and current belong to a power reading; without one they are
    // left out.
    for g in groups.iter_mut().filter(|g| g.group == Group::Energy) {
        if !g.has("power_measurement", "power") {
            g.members.retain(|m| m.capability != "power_measurement");
        }
    }
    groups.retain(|g| !g.members.is_empty());
    // A device with one switch, no light and one set of energy readings is
    // a plug or a relay that measures what it switches: one part.
    let energy_groups: Vec<usize> = (0..groups.len())
        .filter(|g| groups[*g].group == Group::Energy)
        .collect();
    let merge_into = (lights == 0 && switch_parts.len() == 1 && energy_groups.len() == 1)
        .then(|| (switch_parts[0], energy_groups[0]));
    for (gi, g) in groups.iter().enumerate() {
        let members: Vec<(&'static str, &'static str)> =
            g.members.iter().map(|m| (m.capability, m.value)).collect();
        let caps = sensor_caps(&members);
        let id = match merge_into {
            Some((pi, mg)) if mg == gi => {
                parts[pi].capabilities.extend(caps);
                parts[pi].part.clone()
            }
            _ => {
                let first = ents[g.members[0].entity];
                let id = part_id(&first.object_id, &mut used);
                let names: Vec<&str> = g.members.iter().map(|m| ents[m.entity].name.as_str()).collect();
                let text = if names.len() == 1 {
                    label(names[0], &fallback)
                } else {
                    common_words(&names)
                        .or_else(|| g.phase.map(|n| format!("L{}", n + 1)))
                        .or_else(|| label("", &fallback))
                };
                let air = [
                    "co2_measurement",
                    "pm25_measurement",
                    "pm10_measurement",
                    "tvoc_measurement",
                ]
                .iter()
                .any(|c| g.members.iter().any(|m| m.capability == *c));
                let climate = g.has("temperature_measurement", "temperature")
                    && g.has("humidity_measurement", "humidity");
                let kind = if air {
                    Some("air_quality_sensor")
                } else if climate {
                    Some("climate_sensor")
                } else {
                    None
                };
                parts.push(Part::new(id.clone(), caps).kind(kind).label(text));
                id
            }
        };
        for m in &g.members {
            add(ents[m.entity], &id, m.role.clone(), &mut mapped);
        }
    }
    // A P1 reader's gas and water meters, each its volume in litres.
    for (i, cap, factor) in media {
        let e = ents[i];
        let id = part_id(cap.trim_end_matches("_meter"), &mut used);
        parts.push(
            Part::new(id.clone(), vec![PartCapability::new(cap)])
                .kind(cap)
                .label(label(&e.name, &fallback)),
        );
        let role = Role::Sensor {
            capability: cap,
            value: "volume",
            factor,
            offset: 0.0,
        };
        add(e, &id, role, &mut mapped);
    }
    // Each meter of gas, water or heat: the part it had, else `gas`,
    // `water`, `heat` (`gas_2`… for a second), labelled with the words its
    // sensors' names start with, else its first total's name; then the
    // totals of theirs that are readings, each a part of its own.
    let mut own = Vec::new();
    let mut media = Vec::new();
    for m in &others.meters {
        let cap = meter_capability(m.meter);
        let id = match &m.part {
            Some(id) => id.clone(),
            None => part_id(cap.trim_end_matches("_meter"), &mut used),
        };
        let names: Vec<&str> = m.members.iter().map(|x| ents[x.0].name.as_str()).collect();
        let text = if names.len() == 1 {
            label(names[0], &fallback)
        } else {
            common_words(&names).or_else(|| label(names[0], &fallback))
        };
        let values: Vec<(&'static str, &'static str)> = m.members.iter().map(|x| (cap, x.1)).collect();
        parts.push(Part::new(id.clone(), sensor_caps(&values)).kind(cap).label(text));
        for &(i, value, factor, offset) in &m.members {
            let role = Role::Sensor {
                capability: cap,
                value,
                factor,
                offset,
            };
            add(ents[i], &id, role, &mut mapped);
            if matches!(value, "volume" | "energy") {
                media.push((ents[i].key, ents[i].device_id, cap.to_owned(), id.clone()));
            }
        }
        own.push(id);
    }
    for &(i, value, factor) in &others.readings {
        let e = ents[i];
        // A reading keeps the part it had.
        let had = p
            .media
            .iter()
            .find(|k| (k.0, k.1, k.2.as_str()) == (e.key, e.device_id, "reading"))
            .map(|k| k.3.clone());
        let id = match had {
            Some(id) if !own.contains(&id) => id,
            _ => part_id(&e.object_id, &mut used),
        };
        media.push((e.key, e.device_id, "reading".to_owned(), id.clone()));
        parts
            .push(Part::new(id.clone(), sensor_caps(&[("reading", value)])).label(label(&e.name, &fallback)));
        let role = Role::Sensor {
            capability: "reading",
            value,
            factor,
            offset: 0.0,
        };
        add(e, &id, role, &mut mapped);
    }
    // An LD2450's people: the n-th X, Y and speed sensor in the device's
    // order follow the n-th person.
    let axis = |a: Axis| -> Vec<&Entity> {
        ents.iter()
            .copied()
            .filter(|e| target_axis(e) == Some(a))
            .collect()
    };
    let (xs, ys, speeds) = (axis(Axis::X), axis(Axis::Y), axis(Axis::Speed));
    let mut fixed = Vec::new();
    for n in 0..xs.len().min(ys.len()).min(MAX_TARGETS) {
        let id = part_id(&format!("target_{}", n + 1), &mut used);
        let speed = speeds.get(n).copied();
        let mut values = Vec::new();
        if speed.is_some() {
            values.push("speed");
        }
        values.extend(["field", "range"]);
        let text = common_words(&[xs[n].name.as_str(), ys[n].name.as_str()])
            .unwrap_or_else(|| format!("Target {}", n + 1))
            .chars()
            .take(MAX_LABEL)
            .collect::<String>();
        parts.push(
            Part::new(
                id.clone(),
                vec![PartCapability::new("target_position").with_values(&values)],
            )
            .label(text),
        );
        add(xs[n], &id, Role::Target { axis: Axis::X }, &mut mapped);
        add(ys[n], &id, Role::Target { axis: Axis::Y }, &mut mapped);
        if let Some(e) = speed {
            add(e, &id, Role::Target { axis: Axis::Speed }, &mut mapped);
        }
        fixed.push((id.clone(), "target_position", "field", Data::Number(LD2450_FIELD)));
        fixed.push((id, "target_position", "range", Data::Number(LD2450_RANGE)));
    }
    // Event entities whose events are button presses.
    for e in ents.iter().filter(|e| e.kind == EntityKind::Event) {
        if !matches!(e.device_class.as_str(), "" | "button" | "doorbell") {
            continue;
        }
        let events: Vec<(String, &'static str, Option<u32>)> = e
            .event_types
            .iter()
            .filter_map(|t| button_event(t).map(|(ev, n)| (t.clone(), ev, n)))
            .collect();
        if events.is_empty() {
            continue;
        }
        let mut features = Vec::new();
        if events.iter().any(|x| x.1 == "multi_pressed") {
            features.push("multi_press");
        }
        if events.iter().any(|x| x.1 == "long_pressed" || x.1 == "released") {
            features.push("long_press");
        }
        let id = part_id(&e.object_id, &mut used);
        parts.push(
            Part::new(
                id.clone(),
                vec![PartCapability::new("button").with_features(&features)],
            )
            .label(label(&e.name, &fallback)),
        );
        add(e, &id, Role::Button { events }, &mut mapped);
    }
    // A button that makes the device show itself.
    for e in ents
        .iter()
        .filter(|e| e.kind == EntityKind::Button && e.device_class == "identify")
    {
        let id = part_id(&e.object_id, &mut used);
        parts.push(
            Part::new(id.clone(), vec![PartCapability::new("identify")]).label(label(&e.name, &fallback)),
        );
        add(e, &id, Role::Identify, &mut mapped);
    }
    // A P1 reader's part of its energy is the meter at the grid point. Its
    // phases are kindless parts of power alone; beside another part of the
    // device that counts electricity they can be no phases of it, so their
    // power, voltage and current are readings, never a consumer's power.
    if !p1.is_empty() {
        let grid: Vec<String> = (0..ents.len())
            .filter(|i| summed[*i].as_ref().is_some_and(|s| s.2.is_none()))
            .filter_map(|i| {
                ents.get(i).and_then(|e| {
                    mapped
                        .iter()
                        .find(|m| m.key == e.key && m.device_id == e.device_id)
                })
            })
            .map(|m| m.part.clone())
            .collect();
        for x in parts
            .iter_mut()
            .filter(|x| grid.contains(&x.part) && x.kind.is_none())
        {
            x.kind = Some("grid_meter".to_owned());
        }
        let others = parts.iter().any(|x| {
            !grid.contains(&x.part) && x.capabilities.iter().any(|c| c.capability == "energy_meter")
        });
        let phases: Vec<String> = parts
            .iter()
            .filter(|x| {
                others
                    && x.kind.is_none()
                    && !grid.contains(&x.part)
                    && x.capabilities.len() == 1
                    && x.capabilities[0].capability == "power_measurement"
                    && mapped
                        .iter()
                        .any(|m| m.part == x.part && p1.contains(&m.device_id))
            })
            .map(|x| x.part.clone())
            .collect();
        for x in parts.iter_mut().filter(|x| phases.contains(&x.part)) {
            let mut values = vec!["power".to_owned()];
            values.extend(x.capabilities[0].values.iter().cloned());
            let values: Vec<&str> = values.iter().map(String::as_str).collect();
            x.capabilities = vec![PartCapability::new("reading").with_values(&values)];
        }
        for m in mapped.iter_mut().filter(|m| phases.contains(&m.part)) {
            if let Role::Sensor { capability, .. } | Role::Sum { capability, .. } = &mut m.role
                && *capability == "power_measurement"
            {
                *capability = "reading";
            }
        }
    }
    let kinds: HashSet<&str> = parts
        .iter()
        .filter(|p| !own.contains(&p.part))
        .filter_map(|p| p.kind.as_deref())
        .collect();
    let kind = if p1.is_empty() {
        (kinds.len() == 1)
            .then(|| kinds.iter().next().map(|k| (*k).to_owned()))
            .flatten()
    } else {
        Some("grid_meter".to_owned())
    };
    let meters = ents
        .iter()
        .zip(&energy.roles)
        .filter(|(_, r)| {
            matches!(
                r,
                Some(
                    EnergyRole::Meter
                        | EnergyRole::Out
                        | EnergyRole::Net
                        | EnergyRole::Charge
                        | EnergyRole::Discharge
                )
            )
        })
        .map(|(e, _)| (e.key, e.device_id))
        .collect::<Vec<_>>();
    // A device whose totals are all of one meter other than electricity's,
    // and that controls nothing, is that meter.
    let controls = parts
        .iter()
        .any(|x| x.kind.as_deref().is_some_and(energy::control_kind));
    let kind = match others.meters.first() {
        Some(m)
            if meters.is_empty()
                && p1.is_empty()
                && !controls
                && others.meters.iter().all(|o| o.meter == m.meter) =>
        {
            Some(meter_capability(m.meter).to_owned())
        }
        _ => kind,
    };
    Layout {
        parts,
        mapped,
        kind,
        fixed,
        meters,
        media,
    }
}

/// The layout of a device seen again with the profile it gives now, laid
/// out as `before` before: each energy meter goes on reading the sensor it
/// read when the device lists other totals beside it, and each meter of
/// gas, water or heat on its part too. The profile comes back with its
/// meters, to be kept.
pub fn relayout(mut profile: Profile, before: &Layout) -> (Profile, Layout) {
    profile.meters = before.meters.clone();
    profile.media = before.media.clone();
    let l = layout(&profile);
    profile.meters = l.meters.clone();
    profile.media = l.media.clone();
    (profile, l)
}

/// The device as the protocol describes it.
pub fn describe(id: &str, mac: &str, p: &Profile, l: &Layout, availability: Availability) -> Device {
    let some = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    let (vendor, product) = match p.project_name.split_once('.') {
        Some((v, prod)) if !v.is_empty() && !prod.is_empty() => (Some(v.to_owned()), Some(prod.to_owned())),
        _ => (None, None),
    };
    let software = match (p.project_version.is_empty(), p.esphome_version.is_empty()) {
        (false, false) => Some(format!("{} (ESPHome {})", p.project_version, p.esphome_version)),
        (true, false) => Some(format!("ESPHome {}", p.esphome_version)),
        (false, true) => Some(p.project_version.clone()),
        (true, true) => None,
    };
    Device::new(
        id.to_owned(),
        vec![Identifier::new("mac", mac_colons(mac))],
        availability,
        l.parts.clone(),
    )
    .maker(vendor.or_else(|| some(&p.manufacturer)))
    .model(product.or_else(|| some(&p.model)))
    .versions(Versions::new().hardware(some(&p.model)).software(software))
    .kind(l.kind.clone())
    .suggested_room(some(&p.suggested_area))
}

/// A float as the device meant it: `22.3`, not `22.299999237060547`.
pub fn wide(v: f32) -> f64 {
    format!("{v}").parse().unwrap_or(f64::from(v))
}

pub fn tidy(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

/// A light's RGB at full brightness, as ESPHome keeps it (the largest
/// channel at 1).
fn rgb_of(r: f32, g: f32, b: f32) -> Option<Color> {
    let max = r.max(g).max(b);
    if max <= 0.0 || !max.is_finite() {
        return None;
    }
    let c = |x: f32| ((x / max).clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(Color::rgb(c(r), c(g), c(b)))
}

fn kelvin_of(mireds: f32) -> Option<f64> {
    (mireds > 0.0 && mireds.is_finite())
        .then(|| (1e6 / f64::from(mireds)).round().clamp(KELVIN_MIN, KELVIN_MAX))
}

pub type Values = Vec<(&'static str, &'static str, Data)>;

/// The readings of one state message.
pub fn readings(m: &Mapped, v: &StateValue) -> Values {
    match (&m.role, v) {
        (Role::Switch, StateValue::Bool(b)) => vec![("onoff", "on", Data::Bool(*b))],
        (Role::Binary { capability, value }, StateValue::Bool(b)) => {
            vec![(*capability, *value, Data::Bool(*b))]
        }
        (
            Role::Sensor {
                capability,
                value,
                factor,
                offset,
            },
            StateValue::Number(n),
        ) => vec![(
            *capability,
            *value,
            Data::Number(tidy(wide(*n) * factor + offset)),
        )],
        (
            Role::Light {
                brightness,
                rgb,
                ct,
                effects,
            },
            StateValue::Light(l),
        ) => {
            let mut out: Values = vec![("onoff", "on", Data::Bool(l.on))];
            if *brightness {
                out.push((
                    "level",
                    "level",
                    Data::Number((wide(l.brightness) * 100.0).round()),
                ));
            }
            if *rgb && let Some(c) = rgb_of(l.red, l.green, l.blue) {
                out.push(("color", "color", Data::Color(c)));
            }
            if *ct && let Some(k) = kelvin_of(l.color_temperature) {
                out.push(("color_temperature", "kelvin", Data::Number(k)));
            }
            if *effects {
                let e = match l.effect.as_str() {
                    "" | "None" => Data::Null,
                    other => Data::Text(other.to_owned()),
                };
                out.push(("light_effect", "effect", e));
            }
            out
        }
        (Role::Target { axis }, v) => target_readings(*axis, v),
        (Role::Sum { .. }, StateValue::Number(_)) => readings_with(m, v, &|_, _| None),
        (Role::Sum { .. }, _) => Vec::new(),
        (role, v) => controls::readings(role, v),
    }
}

/// The readings of one state message, the other sensors' last states
/// (`last`, by key and sub-device) giving the terms of a [`Role::Sum`]:
/// nothing until each term has been heard. A home battery's state is
/// `charging` while its power is above zero, `discharging` below it, and
/// `idle` at zero.
pub fn readings_with(m: &Mapped, v: &StateValue, last: &dyn Fn(u32, u32) -> Option<f32>) -> Values {
    let (
        Role::Sum {
            capability,
            value,
            terms,
            state,
            whole,
        },
        StateValue::Number(n),
    ) = (&m.role, v)
    else {
        // A sum's sensor with no number (no state yet) sends nothing.
        return if matches!(m.role, Role::Sum { .. }) {
            Vec::new()
        } else {
            readings(m, v)
        };
    };
    let state_of = |key: u32, sub: u32| {
        if (key, sub) == (m.key, m.device_id) {
            Some(*n)
        } else {
            last(key, sub)
        }
        .filter(|x| x.is_finite())
    };
    let mut total = 0.0;
    for (key, sub, factor) in terms {
        match state_of(*key, *sub) {
            Some(x) => total += wide(x) * factor,
            // Not every term heard: the whole, where there is one.
            None => match whole.and_then(|(k, s, f)| state_of(k, s).map(|x| wide(x) * f)) {
                Some(w) => {
                    total = w;
                    break;
                }
                None => return Vec::new(),
            },
        }
    }
    let total = tidy(total);
    let mut out: Values = vec![(*capability, *value, Data::Number(total))];
    if *state && let Some(s) = battery_state(total, terms.iter().map(|t| t.2)) {
        out.push(("energy_storage", "state", Data::Text(s.into())));
    }
    out
}

/// A home battery's state from its power, positive while it charges, and
/// the factors of the powers it is summed from: with a charge and a
/// discharge power, `charging` above zero, `discharging` below it, `idle`
/// at zero; with a charge power alone (a factor above zero) `charging`
/// above zero, with a discharge power alone `discharging` below it, and
/// no state otherwise.
fn battery_state(total: f64, factors: impl Iterator<Item = f64>) -> Option<&'static str> {
    let factors: Vec<f64> = factors.collect();
    match factors[..] {
        [f] if f > 0.0 => (total > 0.0).then_some("charging"),
        [_] => (total < 0.0).then_some("discharging"),
        _ if total > 0.0 => Some("charging"),
        _ if total < 0.0 => Some("discharging"),
        _ => Some("idle"),
    }
}

/// An LD2450 target's state: where the person is, in metres to the
/// centimetre, or no one (ESPHome's unknown, which it reports for a target
/// that follows no one).
fn target_readings(axis: Axis, v: &StateValue) -> Values {
    let n = match v {
        StateValue::Number(n) if n.is_finite() => Some(*n),
        _ => None,
    };
    let metres = |n: f32| Data::Number((wide(n) / 10.0).round() / 100.0);
    let cap = "target_position";
    match (axis, n) {
        (Axis::X, Some(n)) => vec![(cap, "present", Data::Bool(true)), (cap, "x", metres(n))],
        (Axis::Y, Some(n)) => vec![(cap, "present", Data::Bool(true)), (cap, "y", metres(n))],
        (Axis::X, None) => vec![(cap, "present", Data::Bool(false)), (cap, "x", Data::Null)],
        (Axis::Y, None) => vec![(cap, "present", Data::Bool(false)), (cap, "y", Data::Null)],
        (Axis::Speed, Some(n)) => vec![(cap, "speed", metres(n))],
        (Axis::Speed, None) => vec![(cap, "speed", Data::Null)],
    }
}

/// Whether a reported value shows what a command asked for: a level, a
/// position, a speed or a volume within 1 %, a colour temperature within
/// 1 %, a set temperature within 0.3 °C, a colour within 3 of 255 per
/// channel.
pub fn shows(capability: &str, want: &Data, got: &Data) -> bool {
    match (want, got) {
        (Data::Number(w), Data::Number(g)) => {
            let tolerance = match capability {
                "level" | "window_covering" | "valve" | "fan" | "volume" => 1.0,
                "color_temperature" => (w * 0.01).max(5.0),
                "thermostat" => 0.3,
                _ => 0.0,
            };
            (w - g).abs() <= tolerance
        }
        (Data::Color(w), Data::Color(g)) => match (w.to_rgb(), g.to_rgb()) {
            (Some(a), Some(b)) => {
                let d = |x: u8, y: u8| (i16::from(x) - i16::from(y)).abs() <= 3;
                d(a.0, b.0) && d(a.1, b.1) && d(a.2, b.2)
            }
            _ => false,
        },
        (w, g) => w == g,
    }
}

/// Whether every expected value is among `values`.
pub fn all_shown(expect: &Values, values: &Values) -> bool {
    expect.iter().all(|(cap, value, want)| {
        values
            .iter()
            .any(|(c, v, got)| c == cap && v == value && shows(cap, want, got))
    })
}

/// Words for an outcome's evidence: "on, level 25 %".
pub fn words(values: &Values) -> String {
    let mut out = Vec::new();
    for (cap, value, data) in values {
        out.push(match (*cap, data) {
            ("onoff", Data::Bool(true)) => "on".to_owned(),
            ("onoff", Data::Bool(false)) => "off".to_owned(),
            ("level", Data::Number(n)) => format!("level {n} %"),
            ("color", Data::Color(c)) => format!("colour {}", c.rgb.clone().unwrap_or_default()),
            ("color_temperature", Data::Number(n)) => format!("{n} K"),
            ("light_effect", Data::Text(t)) => format!("effect {t}"),
            ("light_effect", Data::Null) => "no effect".to_owned(),
            ("window_covering", Data::Number(n)) => format!("open {n} %"),
            ("valve", Data::Number(n)) => format!("opened to {n} %"),
            ("thermostat", Data::Number(n)) => format!("set to {n} °C"),
            ("thermostat" | "fan", Data::Text(t)) if *value == "mode" => {
                format!("mode {}", t.replace('_', " "))
            }
            ("fan", Data::Number(n)) => format!("speed {n} %"),
            ("volume", Data::Number(n)) => format!("volume {n} %"),
            ("volume", Data::Bool(true)) => "muted".to_owned(),
            ("volume", Data::Bool(false)) => "not muted".to_owned(),
            ("siren", Data::Bool(true)) => "sounding".to_owned(),
            ("siren", Data::Bool(false)) => "silent".to_owned(),
            (_, Data::Text(t)) => t.replace('_', " "),
            _ => continue,
        });
    }
    out.join(", ")
}

/// A request for the device, and the sets of values that will show it
/// worked: any one of them (a cover that reports opening, or open); none
/// for a button, which ESPHome does not confirm.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub msg_type: u32,
    pub body: Vec<u8>,
    pub expect: Vec<Values>,
}

/// What a command may need besides its arguments.
#[derive(Debug, Clone, Copy, Default)]
pub struct Context<'a> {
    /// What the device last reported for the part's on/off, for `toggle`.
    pub on: Option<bool>,
    /// The entity's last state.
    pub state: Option<&'a StateValue>,
    /// The alarm panel's code, given at set-up.
    pub code: Option<&'a str>,
}

pub fn arg_err(arg: &str, message: &str) -> RpcError {
    RpcError::new(code::INVALID_ARGUMENTS, message).with_data(serde_json::json!({ "argument": arg }))
}

fn transition(p: &CommandParams) -> Result<Option<u32>, RpcError> {
    match p.args.get("transition") {
        None | Some(Data::Null) => Ok(None),
        Some(d) => {
            let ms = d
                .as_str()
                .and_then(homesm_base::time::parse_duration)
                .ok_or_else(|| arg_err("transition", "transition is a duration such as PT2S"))?;
            Ok(Some(ms.clamp(0, 600_000) as u32))
        }
    }
}

pub fn number(p: &CommandParams, arg: &str) -> Result<f64, RpcError> {
    p.args
        .get(arg)
        .and_then(Data::as_f64)
        .ok_or_else(|| arg_err(arg, &format!("{arg} is needed")))
}

/// Turns a checked command into the request for the device.
pub fn plan(m: &Mapped, p: &CommandParams, ctx: &Context) -> Result<Plan, RpcError> {
    let on = ctx.on;
    let unsupported = || {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("{} {} is not supported here", p.capability, p.command),
        )
    };
    let target_on = |cmd: &str| match cmd {
        "turn_on" => Some(true),
        "turn_off" => Some(false),
        "toggle" => Some(!on.unwrap_or(false)),
        _ => None,
    };
    match &m.role {
        Role::Switch => {
            let state = target_on(&p.command).ok_or_else(unsupported)?;
            Ok(Plan {
                msg_type: id::SWITCH_COMMAND,
                body: proto::switch_command(m.key, m.device_id, state),
                expect: vec![vec![("onoff", "on", Data::Bool(state))]],
            })
        }
        Role::Identify => match p.command.as_str() {
            "identify" => Ok(Plan {
                msg_type: id::BUTTON_COMMAND,
                body: proto::button_command(m.key, m.device_id),
                expect: Vec::new(),
            }),
            _ => Err(unsupported()),
        },
        Role::Light { .. } => {
            let mut c = LightCommand {
                key: m.key,
                device_id: m.device_id,
                transition_ms: transition(p)?,
                ..Default::default()
            };
            let mut expect: Values = Vec::new();
            match (p.capability.as_str(), p.command.as_str()) {
                ("onoff", cmd) => {
                    let state = target_on(cmd).ok_or_else(unsupported)?;
                    c.state = Some(state);
                    expect.push(("onoff", "on", Data::Bool(state)));
                }
                ("level", "set_level") => {
                    let level = number(p, "level")?.clamp(0.0, 100.0);
                    // 0 % is the lowest the light shows, not off: ESPHome
                    // turns a light off at brightness 0.
                    c.state = Some(true);
                    c.brightness = Some((level.max(1.0) / 100.0) as f32);
                    expect.push(("onoff", "on", Data::Bool(true)));
                    expect.push(("level", "level", Data::Number(level.round())));
                }
                ("color", "set_color") => {
                    let (r, g, b) = match p.args.get("color") {
                        Some(Data::Color(col)) => col.to_rgb(),
                        _ => None,
                    }
                    .ok_or_else(|| arg_err("color", "color is a colour"))?;
                    let max = r.max(g).max(b);
                    if max == 0 {
                        return Err(arg_err(
                            "color",
                            "black is not a colour a light shows; turn it off",
                        ));
                    }
                    let f = |x: u8| f32::from(x) / f32::from(max);
                    c.state = Some(true);
                    c.rgb = Some((f(r), f(g), f(b)));
                    c.color_brightness = Some(1.0);
                    expect.push(("onoff", "on", Data::Bool(true)));
                    if let Some(col) = rgb_of(f(r), f(g), f(b)) {
                        expect.push(("color", "color", Data::Color(col)));
                    }
                }
                ("color_temperature", "set_color_temperature") => {
                    let kelvin = number(p, "kelvin")?.clamp(KELVIN_MIN, KELVIN_MAX);
                    c.state = Some(true);
                    c.color_temperature = Some((1e6 / kelvin) as f32);
                    expect.push(("onoff", "on", Data::Bool(true)));
                    expect.push(("color_temperature", "kelvin", Data::Number(kelvin.round())));
                }
                ("light_effect", "set_effect") => {
                    let effect = p
                        .args
                        .get("effect")
                        .and_then(Data::as_str)
                        .ok_or_else(|| arg_err("effect", "effect is needed"))?;
                    c.state = Some(true);
                    c.effect = Some(effect.to_owned());
                    expect.push(("onoff", "on", Data::Bool(true)));
                    expect.push(("light_effect", "effect", Data::Text(effect.to_owned())));
                }
                ("light_effect", "stop_effect") => {
                    c.effect = Some("None".into());
                    expect.push(("light_effect", "effect", Data::Null));
                }
                _ => return Err(unsupported()),
            }
            Ok(Plan {
                msg_type: id::LIGHT_COMMAND,
                body: c.encode(),
                expect: vec![expect],
            })
        }
        Role::Sensor { .. } | Role::Sum { .. } | Role::Binary { .. } | Role::Button { .. } => {
            Err(unsupported())
        }
        _ => controls::plan(m, p, ctx),
    }
}

#[cfg(test)]
pub mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::fake;
    use crate::proto::LightState;

    pub fn fake_profile() -> Profile {
        let entities = fake::Setup::plain()
            .entities
            .iter()
            .filter_map(|(t, b)| Entity::decode(*t, b).unwrap())
            .collect();
        Profile {
            name: "test-node".into(),
            friendly_name: "Test node".into(),
            model: "esp32dev".into(),
            manufacturer: "Espressif".into(),
            esphome_version: "2025.10.3".into(),
            suggested_area: "Kitchen".into(),
            entities,
            ..Default::default()
        }
    }

    fn sensor(obj: &str, key: u32, class: &str, unit: &str) -> Entity {
        Entity {
            key,
            object_id: obj.into(),
            name: obj.replace('_', " "),
            device_class: class.into(),
            unit: unit.into(),
            ..Entity::empty(EntityKind::Sensor)
        }
    }

    fn caps(part: &Part) -> Vec<&str> {
        part.capabilities.iter().map(|c| c.capability.as_str()).collect()
    }

    #[test]
    fn the_fake_is_laid_out() {
        let p = fake_profile();
        let l = layout(&p);
        let ids: Vec<&str> = l.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(
            ids,
            [
                "lamp",
                "relay",
                "blind",
                "heat_pump",
                "front_lock",
                "ceiling_fan",
                "water_valve",
                "siren",
                "alarm",
                "speaker",
                "motion",
                "front_door",
                "smoke",
                "co",
                "temperature",
                "power",
                "wifi_signal",
                "button",
                "identify"
            ]
        );
        // A lock that wants a code, a gas sensor, an AQI and a VOC mass
        // are left out.
        for k in [
            fake::key::SAFE,
            fake::key::GAS,
            fake::key::AQI,
            fake::key::VOC_MASS,
        ] {
            assert!(l.entity(k, 0).is_none(), "{k}");
        }
        let part = |id: &str| l.parts.iter().find(|p| p.part == id).unwrap();
        assert_eq!(
            caps(part("lamp")),
            ["onoff", "level", "color", "color_temperature", "light_effect"]
        );
        let ct = &part("lamp").capabilities[3].limits["kelvin"];
        assert_eq!((ct.min, ct.max), (Some(2000.0), Some(6536.0)));
        assert_eq!(
            part("lamp").capabilities[4].limits["effect"].options,
            Some(vec!["Rainbow".to_string(), "Candle".to_string()])
        );
        assert_eq!(part("relay").kind.as_deref(), Some("plug"), "device class outlet");
        assert_eq!(caps(part("relay")), ["onoff"], "a light is there: no merge");
        assert_eq!(part("motion").kind.as_deref(), Some("motion_sensor"));
        assert_eq!(caps(part("front_door")), ["contact"]);
        assert_eq!(
            caps(part("temperature")),
            [
                "temperature_measurement",
                "humidity_measurement",
                "co2_measurement",
                "pm25_measurement",
                "tvoc_measurement",
                "pressure_measurement"
            ]
        );
        assert_eq!(part("temperature").kind.as_deref(), Some("air_quality_sensor"));
        assert_eq!(caps(part("smoke")), ["smoke"]);
        assert_eq!(part("co").kind.as_deref(), Some("smoke_sensor"));
        assert_eq!(part("temperature").label.as_deref(), Some("Test node"));
        assert_eq!(caps(part("power")), ["power_measurement", "energy_meter"]);
        assert_eq!(part("power").capabilities[0].values, ["voltage"]);
        assert_eq!(caps(part("wifi_signal")), ["signal"]);
        assert_eq!(
            part("button").capabilities[0].features,
            ["multi_press", "long_press"]
        );
        assert_eq!(caps(part("identify")), ["identify"]);
        // The status LED switch and the restart button are settings: out.
        assert!(l.entity(fake::key::STATUS_LED, 0).is_none());
        assert!(l.entity(fake::key::RESTART, 0).is_none());
        assert_eq!(l.kind, None, "several kinds");
        let d = describe(
            "esphome_aabbcc000001",
            "aabbcc000001",
            &p,
            &l,
            Availability::Online,
        );
        assert_eq!(d.identifiers[0].value, "aa:bb:cc:00:00:01");
        assert_eq!(d.maker.as_deref(), Some("Espressif"));
        assert_eq!(d.model.as_deref(), Some("esp32dev"));
        assert_eq!(d.suggested_room.as_deref(), Some("Kitchen"));
        assert_eq!(d.versions.unwrap().software.as_deref(), Some("ESPHome 2025.10.3"));
    }

    #[test]
    fn a_plug_is_one_part() {
        let mut relay = sensor("relay", 1, "", "");
        relay.kind = EntityKind::Switch;
        relay.name = String::new();
        let p = Profile {
            name: "athom-plug".into(),
            friendly_name: "Desk plug".into(),
            project_name: "athom.smart-plug-v2".into(),
            project_version: "1.2".into(),
            esphome_version: "2025.10.3".into(),
            entities: vec![
                relay,
                sensor("power", 2, "power", "W"),
                sensor("voltage", 3, "voltage", "V"),
                sensor("current", 4, "current", "mA"),
                sensor("energy", 5, "energy", "kWh"),
                sensor("wifi_signal", 6, "signal_strength", "dBm"),
            ],
            ..Default::default()
        };
        let l = layout(&p);
        assert_eq!(l.parts.len(), 2);
        assert_eq!(l.parts[0].part, "relay");
        assert_eq!(
            l.parts[0].label.as_deref(),
            Some("Desk plug"),
            "an unnamed entity"
        );
        assert_eq!(l.parts[0].kind.as_deref(), Some("plug"), "the project says plug");
        assert_eq!(caps(&l.parts[0]), ["onoff", "power_measurement", "energy_meter"]);
        assert_eq!(l.parts[0].capabilities[1].values, ["voltage", "current"]);
        assert_eq!(l.kind.as_deref(), Some("plug"));
        let m = l.entity(4, 0).unwrap();
        let r = readings(m, &StateValue::Number(250.0));
        assert_eq!(r, [("power_measurement", "current", Data::Number(0.25))]);
        let r = readings(l.entity(5, 0).unwrap(), &StateValue::Number(1.234));
        assert_eq!(r, [("energy_meter", "imported", Data::Number(1234.0))]);
        let d = describe("esphome_x", "aabbccddeeff", &p, &l, Availability::Unknown);
        assert_eq!(d.maker.as_deref(), Some("athom"));
        assert_eq!(d.model.as_deref(), Some("smart-plug-v2"));
        assert_eq!(
            d.versions.unwrap().software.as_deref(),
            Some("1.2 (ESPHome 2025.10.3)")
        );
    }

    #[test]
    fn sensors_group_in_order_and_without_power_voltage_is_left_out() {
        let p = Profile {
            entities: vec![
                sensor("bme_temperature", 1, "temperature", "°C"),
                sensor("bme_humidity", 2, "humidity", "%"),
                sensor("outdoor_temperature", 3, "temperature", "°C"),
                sensor("mains_voltage", 4, "voltage", "V"),
                sensor("battery_voltage", 5, "voltage", "V"),
                sensor("battery_level", 6, "battery", "%"),
                sensor("lux", 7, "illuminance", "lx"),
                sensor("odd", 8, "temperature", "°R"),
                sensor("mains_frequency", 9, "frequency", "Hz"),
            ],
            ..Default::default()
        };
        let l = layout(&p);
        let ids: Vec<&str> = l.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(
            ids,
            ["bme_temperature", "outdoor_temperature", "battery_voltage", "lux"]
        );
        assert_eq!(l.parts[0].label.as_deref(), Some("bme"), "the words in common");
        assert_eq!(l.parts[1].kind, None, "a temperature alone is no climate sensor");
        assert_eq!(caps(&l.parts[2]), ["battery"]);
        assert_eq!(l.parts[2].capabilities[0].values, ["voltage", "level"]);
        assert!(l.entity(4, 0).is_none(), "mains voltage without power");
    }

    #[test]
    fn part_ids_are_valid_and_unique() {
        let mut used = HashSet::new();
        let long = "a_very_long_object_id_that_goes_on_and_on_and_on";
        let a = part_id(long, &mut used);
        let b = part_id(long, &mut used);
        assert_eq!(a.len(), 32);
        assert!(b.len() <= 32 && b.ends_with("_2"), "{b}");
        assert_eq!(part_id("Küche-Licht", &mut used), "k_che_licht");
        assert_eq!(part_id("", &mut used), "entity");
    }

    #[test]
    fn readings_convert_units() {
        let p = fake_profile();
        let l = layout(&p);
        let t = l.entity(fake::key::TEMPERATURE, 0).unwrap();
        assert_eq!(
            readings(t, &StateValue::Number(71.6)),
            [("temperature_measurement", "temperature", Data::Number(22.0))]
        );
        assert_eq!(readings(t, &StateValue::Missing), Vec::new());
        let h = l.entity(fake::key::HUMIDITY, 0).unwrap();
        assert_eq!(
            readings(h, &StateValue::Number(45.3)),
            [("humidity_measurement", "humidity", Data::Number(45.3))]
        );
        let door = l.entity(fake::key::DOOR, 0).unwrap();
        assert_eq!(
            readings(door, &StateValue::Bool(true)),
            [("contact", "open", Data::Bool(true))]
        );
        let lamp = l.entity(fake::key::LAMP, 0).unwrap();
        let st = LightState {
            on: true,
            brightness: 0.25,
            color_brightness: 1.0,
            red: 1.0,
            green: 0.5,
            blue: 0.0,
            color_temperature: 370.0,
            effect: "None".into(),
        };
        let r = readings(lamp, &StateValue::Light(Box::new(st)));
        assert_eq!(r[0], ("onoff", "on", Data::Bool(true)));
        assert_eq!(r[1], ("level", "level", Data::Number(25.0)));
        assert_eq!(r[2], ("color", "color", Data::Color(Color::rgb(255, 128, 0))));
        assert_eq!(r[3], ("color_temperature", "kelvin", Data::Number(2703.0)));
        assert_eq!(r[4], ("light_effect", "effect", Data::Null));
        assert_eq!(words(&r), "on, level 25 %, colour #ff8000, 2703 K, no effect");
    }

    #[test]
    fn events_map_to_button_events() {
        assert_eq!(button_event("single"), Some(("pressed", None)));
        assert_eq!(button_event("Double Click"), Some(("multi_pressed", Some(2))));
        assert_eq!(button_event("triple"), Some(("multi_pressed", Some(3))));
        assert_eq!(button_event("long_press"), Some(("long_pressed", None)));
        assert_eq!(button_event("release"), Some(("released", None)));
        assert_eq!(button_event("motion_detected"), None);
    }

    pub fn cmd(part: &str, capability: &str, command: &str, args: serde_json::Value) -> CommandParams {
        CommandParams::new("op", "d", part, capability, command).args(serde_json::from_value(args).unwrap())
    }

    #[test]
    fn commands_are_planned() {
        let l = layout(&fake_profile());
        let relay = l.target("relay", "onoff").unwrap();
        let p = plan(
            relay,
            &cmd("relay", "onoff", "toggle", serde_json::json!({})),
            &Context {
                on: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(p.msg_type, id::SWITCH_COMMAND);
        assert_eq!(p.body, proto::switch_command(fake::key::RELAY, 0, false));
        assert_eq!(p.expect, [vec![("onoff", "on", Data::Bool(false))]]);
        let lamp = l.target("lamp", "level").unwrap();
        let p = plan(
            lamp,
            &cmd(
                "lamp",
                "level",
                "set_level",
                serde_json::json!({"level": 0, "transition": "PT1.5S"}),
            ),
            &Context::default(),
        )
        .unwrap();
        let want = LightCommand {
            key: fake::key::LAMP,
            state: Some(true),
            brightness: Some(0.01),
            transition_ms: Some(1500),
            ..Default::default()
        };
        assert_eq!(p.body, want.encode());
        assert!(all_shown(
            &p.expect[0],
            &vec![
                ("onoff", "on", Data::Bool(true)),
                ("level", "level", Data::Number(1.0))
            ]
        ));
        let p = plan(
            lamp,
            &cmd(
                "lamp",
                "color",
                "set_color",
                serde_json::json!({"color": {"rgb": "#800000"}}),
            ),
            &Context::default(),
        )
        .unwrap();
        let want = LightCommand {
            key: fake::key::LAMP,
            state: Some(true),
            rgb: Some((1.0, 0.0, 0.0)),
            color_brightness: Some(1.0),
            ..Default::default()
        };
        assert_eq!(p.body, want.encode());
        assert!(
            plan(
                lamp,
                &cmd(
                    "lamp",
                    "color",
                    "set_color",
                    serde_json::json!({"color": {"rgb": "#000000"}})
                ),
                &Context::default()
            )
            .is_err()
        );
        let p = plan(
            lamp,
            &cmd(
                "lamp",
                "color_temperature",
                "set_color_temperature",
                serde_json::json!({"kelvin": 2500}),
            ),
            &Context::default(),
        )
        .unwrap();
        assert_eq!(
            p.expect[0][1],
            ("color_temperature", "kelvin", Data::Number(2500.0))
        );
        let p = plan(
            lamp,
            &cmd("lamp", "light_effect", "stop_effect", serde_json::json!({})),
            &Context::default(),
        )
        .unwrap();
        assert_eq!(p.expect, [vec![("light_effect", "effect", Data::Null)]]);
        let identify = l.target("identify", "identify").unwrap();
        let p = plan(
            identify,
            &cmd("identify", "identify", "identify", serde_json::json!({})),
            &Context::default(),
        )
        .unwrap();
        assert_eq!(p.msg_type, id::BUTTON_COMMAND);
        assert!(p.expect.is_empty());
        assert!(l.target("temperature", "onoff").is_none());
    }

    #[test]
    fn shown_values_have_tolerances() {
        assert!(shows("level", &Data::Number(25.0), &Data::Number(26.0)));
        assert!(!shows("level", &Data::Number(25.0), &Data::Number(27.0)));
        assert!(shows(
            "color_temperature",
            &Data::Number(2700.0),
            &Data::Number(2720.0)
        ));
        assert!(shows(
            "color",
            &Data::Color(Color::rgb(255, 0, 0)),
            &Data::Color(Color::rgb(253, 2, 0))
        ));
        assert!(!shows("onoff", &Data::Bool(true), &Data::Bool(false)));
        assert!(shows("light_effect", &Data::Null, &Data::Null));
    }

    /// An ESP32 with an LD2450 as ESPHome's `ld2450` lists it: its
    /// presence, its count of people and, for each of three people, X, Y,
    /// speed, angle, distance and resolution, named as the person chose.
    fn ld2450() -> Profile {
        let mut entities = vec![Entity {
            key: 1,
            object_id: "presence".into(),
            name: "Presence".into(),
            device_class: "occupancy".into(),
            ..Entity::empty(EntityKind::BinarySensor)
        }];
        entities.push(Entity {
            icon: "mdi:account-group".into(),
            ..sensor("target_count", 2, "", "")
        });
        for n in 1..=3u32 {
            let k = 10 * n;
            let named = |what: &str, key: u32, class: &str, unit: &str, icon: &str| Entity {
                name: format!("Target-{n} {what}"),
                icon: icon.into(),
                ..sensor(&format!("target-{n}_{}", what.to_lowercase()), key, class, unit)
            };
            entities.push(named("X", k, "distance", "mm", "mdi:alpha-x-box-outline"));
            entities.push(named("Y", k + 1, "distance", "mm", "mdi:alpha-y-box-outline"));
            entities.push(named("Speed", k + 2, "speed", "mm/s", "mdi:speedometer-slow"));
            entities.push(named(
                "Angle",
                k + 3,
                "",
                "°",
                "mdi:format-text-rotation-angle-up",
            ));
            entities.push(named(
                "Distance",
                k + 4,
                "distance",
                "mm",
                "mdi:map-marker-distance",
            ));
            entities.push(named(
                "Resolution",
                k + 5,
                "distance",
                "mm",
                "mdi:relation-zero-or-one-to-zero-or-one",
            ));
        }
        Profile {
            name: "living-radar".into(),
            friendly_name: "Living room radar".into(),
            model: "esp32dev".into(),
            manufacturer: "Espressif".into(),
            entities,
            ..Default::default()
        }
    }

    #[test]
    fn an_ld2450_follows_three_people() {
        let l = layout(&ld2450());
        let ids: Vec<&str> = l.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(ids, ["presence", "target_1", "target_2", "target_3"]);
        assert_eq!(l.kind.as_deref(), Some("motion_sensor"));
        let t1 = &l.parts[1];
        assert_eq!(t1.label.as_deref(), Some("Target-1"));
        assert_eq!(caps(t1), ["target_position"]);
        assert_eq!(t1.capabilities[0].values, ["speed", "field", "range"]);
        // X, Y and speed are mapped; angle, distance and resolution, which
        // come from X and Y, are not.
        assert_eq!(
            l.entity(10, 0).map(|m| &m.role),
            Some(&Role::Target { axis: Axis::X })
        );
        assert_eq!(l.entity(21, 0).map(|m| m.part.as_str()), Some("target_2"));
        assert_eq!(
            l.entity(32, 0).map(|m| &m.role),
            Some(&Role::Target { axis: Axis::Speed })
        );
        for k in [2, 13, 14, 15] {
            assert!(l.entity(k, 0).is_none(), "{k}");
        }
        // The field of view and range are the LD2450's own, for each person.
        assert_eq!(l.fixed.len(), 6);
        assert_eq!(
            l.fixed[0],
            (
                "target_1".to_owned(),
                "target_position",
                "field",
                Data::Number(120.0)
            )
        );
        assert_eq!(
            l.fixed[5],
            (
                "target_3".to_owned(),
                "target_position",
                "range",
                Data::Number(6.0)
            )
        );
    }

    #[test]
    fn a_target_is_where_the_person_is_in_metres_or_no_one() {
        let l = layout(&ld2450());
        let x = l.entity(10, 0).unwrap();
        let y = l.entity(11, 0).unwrap();
        let speed = l.entity(12, 0).unwrap();
        assert_eq!(
            readings(x, &StateValue::Number(-423.0)),
            vec![
                ("target_position", "present", Data::Bool(true)),
                ("target_position", "x", Data::Number(-0.42))
            ]
        );
        assert_eq!(
            readings(y, &StateValue::Number(2156.0)),
            vec![
                ("target_position", "present", Data::Bool(true)),
                ("target_position", "y", Data::Number(2.16))
            ]
        );
        assert_eq!(
            readings(speed, &StateValue::Number(-600.0)),
            vec![("target_position", "speed", Data::Number(-0.6))]
        );
        // No one: ESPHome's unknown.
        assert_eq!(
            readings(x, &StateValue::Missing),
            vec![
                ("target_position", "present", Data::Bool(false)),
                ("target_position", "x", Data::Null)
            ]
        );
        assert_eq!(
            readings(speed, &StateValue::Missing),
            vec![("target_position", "speed", Data::Null)]
        );
    }

    #[test]
    fn targets_are_found_by_their_names_too() {
        // Icons the person changed: the names still say which is which.
        let mut p = ld2450();
        for e in &mut p.entities {
            e.icon.clear();
        }
        let l = layout(&p);
        assert_eq!(l.parts.len(), 4);
        // An X without its Y follows no one.
        p.entities.retain(|e| e.key != 31);
        let l = layout(&p);
        let ids: Vec<&str> = l.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(ids, ["presence", "target_1", "target_2"]);
    }

    #[test]
    fn macs() {
        assert_eq!(
            normalize_mac("AA:BB:CC:DD:EE:FF").as_deref(),
            Some("aabbccddeeff")
        );
        assert_eq!(normalize_mac("aabbcc"), None);
        assert_eq!(device_id("aabbccddeeff"), "esphome_aabbccddeeff");
    }

    /// An energy sensor with its state class.
    fn total(obj: &str, key: u32, name: &str, class: u32) -> Entity {
        Entity {
            name: name.into(),
            state_class: class,
            ..sensor(obj, key, "energy", "kWh")
        }
    }

    /// What the core's `/energy` counts of a device: each part with an
    /// `energy_meter` and no `energy_storage` (a home battery's charge is
    /// no use), and the watt-hours its `imported` reads from the states
    /// given (an entity's key, its value in its own unit).
    fn counted(l: &Layout, states: &[(u32, f32)]) -> Vec<(String, f64)> {
        let mut out = Vec::new();
        for p in &l.parts {
            if !p.capabilities.iter().any(|c| c.capability == "energy_meter")
                || p.capabilities.iter().any(|c| c.capability == "energy_storage")
            {
                continue;
            }
            for (k, v) in states {
                let Some(m) = l.entity(*k, 0).filter(|m| m.part == p.part) else {
                    continue;
                };
                for (cap, value, d) in readings(m, &StateValue::Number(*v)) {
                    if (cap, value) == ("energy_meter", "imported") {
                        out.push((p.part.clone(), d.as_f64().unwrap()));
                    }
                }
            }
        }
        out
    }

    fn part<'a>(l: &'a Layout, id: &str) -> &'a Part {
        l.parts.iter().find(|p| p.part == id).unwrap()
    }

    /// Each energy meter's values that the states given reach: the part,
    /// `imported` or `exported`, and the watt-hours (an entity's key, its
    /// value in its own unit).
    fn flows(l: &Layout, states: &[(u32, f32)]) -> Vec<(String, &'static str, f64)> {
        let mut out = Vec::new();
        for (k, v) in states {
            let Some(m) = l.entity(*k, 0) else { continue };
            for (cap, value, d) in readings(m, &StateValue::Number(*v)) {
                if cap == "energy_meter" {
                    assert!(part(l, &m.part).capabilities.iter().any(|c| c.capability == cap));
                    out.push((m.part.clone(), value, d.as_f64().unwrap()));
                }
            }
        }
        out
    }

    /// A part's energy meter's optional values.
    fn meter_values<'a>(l: &'a Layout, id: &str) -> &'a [String] {
        &part(l, id)
            .capabilities
            .iter()
            .find(|c| c.capability == "energy_meter")
            .unwrap()
            .values
    }

    #[test]
    fn energy_drawn_is_imported_and_energy_out_exported() {
        use proto::state_class::{LAST_RESET_AUTO, TOTAL, TOTAL_INCREASING};
        let p = Profile {
            name: "grid-monitor".into(),
            entities: vec![
                sensor("power", 1, "power", "W"),
                total("energy_import", 2, "Energy import", TOTAL_INCREASING),
                total("energy_export", 3, "Energy export", TOTAL_INCREASING),
                total("total_daily_energy", 4, "Total Daily Energy", TOTAL_INCREASING),
                total(
                    "energy_returned_tariff_1",
                    5,
                    "Energy Returned Tariff 1",
                    TOTAL_INCREASING,
                ),
                total("einspeisung", 6, "Einspeisung", TOTAL_INCREASING),
                total("net_energy", 7, "Net energy", TOTAL),
                Entity {
                    last_reset: LAST_RESET_AUTO,
                    ..total("consumed", 8, "Consumed", 0)
                },
                total("energie_heute", 9, "Energie heute", TOTAL_INCREASING),
            ],
            ..Default::default()
        };
        let l = layout(&p);
        let states: Vec<(u32, f32)> = (1..=9).map(|k| (k, 10.0 * k as f32)).collect();
        assert_eq!(counted(&l, &states), [("power".to_owned(), 20_000.0)]);
        assert_eq!(caps(part(&l, "power")), ["power_measurement", "energy_meter"]);
        // The export is the import's other way; energy returned that pairs
        // with no energy drawn is a part of its own, with no `imported`.
        assert_eq!(
            flows(&l, &states),
            [
                ("power".to_owned(), "imported", 20_000.0),
                ("power".to_owned(), "exported", 30_000.0),
                ("energy_returned_tariff_1".to_owned(), "exported", 50_000.0),
                ("einspeisung".to_owned(), "exported", 60_000.0),
            ]
        );
        assert_eq!(meter_values(&l, "power"), ["exported"]);
        for (id, label) in [
            ("energy_returned_tariff_1", "Energy Returned Tariff 1"),
            ("einspeisung", "Einspeisung"),
        ] {
            assert_eq!(caps(part(&l, id)), ["energy_meter"], "{id}");
            assert_eq!(meter_values(&l, id), ["exported"], "{id}");
            assert_eq!(part(&l, id).label.as_deref(), Some(label));
        }
        // Each of the others is a reading of its own, labelled with its name.
        for (k, id, label) in [
            (4, "total_daily_energy", "Total Daily Energy"),
            // A net register of the import's and the export's words is
            // their energy.
            (7, "net_energy", "Net energy"),
            (8, "consumed", "Consumed"),
            (9, "energie_heute", "Energie heute"),
        ] {
            let x = part(&l, id);
            assert_eq!(caps(x), ["reading"], "{id}");
            assert_eq!(x.capabilities[0].values, ["energy_total"], "{id}");
            assert_eq!(x.label.as_deref(), Some(label));
            let m = l.entity(k, 0).unwrap();
            assert_eq!(m.part, id);
            assert_eq!(
                readings(m, &StateValue::Number(1.5)),
                [("reading", "energy_total", Data::Number(1500.0))]
            );
        }
        // A total with no state class (firmware from before 2021.8) is a
        // meter while nothing else says otherwise.
        let p = Profile {
            entities: vec![total("energy", 1, "Energy", 0)],
            ..Default::default()
        };
        assert_eq!(counted(&layout(&p), &[(1, 2.0)]), [("energy".to_owned(), 2000.0)]);
    }

    /// A three-phase meter: voltage, current, power and energy of each
    /// phase, then the power and energy of the whole.
    fn three_phase(names: [&str; 3], whole: bool) -> Profile {
        let mut entities = Vec::new();
        for (n, ph) in names.iter().enumerate() {
            let k = 10 * (n as u32 + 1);
            let named = |what: &str, key: u32, class: &str, unit: &str| {
                let obj = format!("{}_{}", what.to_lowercase(), ph.to_lowercase().replace(' ', "_"));
                Entity {
                    name: format!("{what} {ph}"),
                    state_class: if class == "energy" { 2 } else { 1 },
                    ..sensor(&obj, key, class, unit)
                }
            };
            entities.push(named("Voltage", k, "voltage", "V"));
            entities.push(named("Current", k + 1, "current", "A"));
            entities.push(named("Power", k + 2, "power", "W"));
            entities.push(named("Energy", k + 3, "energy", "kWh"));
        }
        if whole {
            entities.push(Entity {
                name: "Total Power".into(),
                ..sensor("total_power", 1, "power", "W")
            });
            entities.push(total("total_energy", 2, "Total Energy", 2));
        }
        Profile {
            name: "mains".into(),
            friendly_name: "Mains".into(),
            entities,
            ..Default::default()
        }
    }

    #[test]
    fn a_three_phase_meter_counts_its_total_once() {
        let l = layout(&three_phase(["L1", "L2", "L3"], true));
        let ids: Vec<&str> = l.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(ids, ["voltage_l1", "voltage_l2", "voltage_l3", "total_power"]);
        // The phases' energy are readings beside their power; the total is
        // the meter.
        let states = [(13, 1.0), (23, 2.0), (33, 3.0), (2, 6.0)];
        assert_eq!(counted(&l, &states), [("total_power".to_owned(), 6000.0)]);
        let l1 = part(&l, "voltage_l1");
        assert_eq!(caps(l1), ["power_measurement", "reading"]);
        assert_eq!(l1.capabilities[0].values, ["voltage", "current"]);
        assert_eq!(l1.capabilities[1].values, ["energy_total"]);
        assert_eq!(l1.label.as_deref(), Some("L1"));
        assert_eq!(
            readings(l.entity(23, 0).unwrap(), &StateValue::Number(2.0)),
            [("reading", "energy_total", Data::Number(2000.0))]
        );
        assert_eq!(l.entity(22, 0).unwrap().part, "voltage_l2", "L2's power with L2");
        let whole = part(&l, "total_power");
        assert_eq!(caps(whole), ["power_measurement", "energy_meter"]);
        assert_eq!(whole.label.as_deref(), Some("Total"));
        // Named "Phase A" and on: the same.
        let l = layout(&three_phase(["Phase A", "Phase B", "Phase C"], true));
        assert_eq!(counted(&l, &states), [("total_power".to_owned(), 6000.0)]);
        assert_eq!(part(&l, "voltage_phase_a").label.as_deref(), Some("L1"));
        // Phases without a total of the whole: each is a meter, and
        // together they are the whole.
        let l = layout(&three_phase(["L1", "L2", "L3"], false));
        assert_eq!(
            counted(&l, &states),
            [
                ("voltage_l1".to_owned(), 1000.0),
                ("voltage_l2".to_owned(), 2000.0),
                ("voltage_l3".to_owned(), 3000.0)
            ]
        );
    }

    #[test]
    fn a_total_listed_later_never_moves_a_meter() {
        // A plug's energy, then its total kept across restarts: the plug's
        // meter goes on reading its energy.
        let plug = |more: bool| {
            let mut entities = vec![
                named("power", 1, "Power", "power", "W"),
                total("energy", 2, "Energy", 2),
            ];
            if more {
                entities.push(total("total_energy", 3, "Total Energy", 2));
            }
            Profile {
                entities,
                ..Default::default()
            }
        };
        let before = layout(&plug(false));
        let (_, after) = relayout(plug(true), &before);
        let states = [(2, 1.5), (3, 900.0)];
        assert_eq!(counted(&before, &states), owned(&[("power", 1500.0)]));
        assert_eq!(counted(&after, &states), owned(&[("power", 1500.0)]));
        // A three-phase meter laid out with its phases alone, whose firmware
        // then lists a total of the whole beside them.
        let before = layout(&three_phase(["L1", "L2", "L3"], false));
        let states = [(13, 1.0), (23, 2.0), (33, 3.0), (2, 6.0)];
        let counted_before = counted(&before, &states);
        assert_eq!(counted_before.len(), 3, "{counted_before:?}");
        let (stored, after) = relayout(three_phase(["L1", "L2", "L3"], true), &before);
        assert_eq!(counted(&after, &states), counted_before);
        let whole = part(&after, "total_energy");
        assert_eq!(caps(whole), ["reading"]);
        assert_eq!(whole.capabilities[0].values, ["energy_total"]);
        // The profile kept says so after a restart, and again when the
        // device is seen again.
        assert_eq!(layout(&stored), after);
        assert_eq!(relayout(stored.clone(), &after), (stored, after));
        // Added afresh, the total is the meter.
        assert_eq!(
            counted(&layout(&three_phase(["L1", "L2", "L3"], true)), &states),
            owned(&[("total_power", 6000.0)])
        );
    }

    #[test]
    fn a_total_named_by_its_phases_is_the_whole() {
        for (power, energy) in [
            ("Power L1-L3", "Energy L1-L3"),
            ("Power L1+L2+L3", "Total energy L1+L2+L3"),
        ] {
            let mut p = three_phase(["L1", "L2", "L3"], false);
            p.entities.push(named("power_all", 1, power, "power", "W"));
            p.entities.push(total("energy_all", 2, energy, 2));
            let l = layout(&p);
            let states = [(13, 1.0), (23, 2.0), (33, 3.0), (2, 6.0)];
            assert_eq!(counted(&l, &states), owned(&[("power_all", 6000.0)]), "{energy}");
            assert_eq!(l.entity(22, 0).unwrap().part, "voltage_l2", "L2's power with L2");
        }
    }

    #[test]
    fn channels_that_are_no_phases_are_each_counted() {
        // A monitor with clamps on separate circuits: each its own meter.
        let p = Profile {
            name: "ct-monitor".into(),
            entities: vec![
                sensor("ct1_power", 1, "power", "W"),
                total("ct1_energy", 2, "Kitchen energy", 2),
                sensor("ct2_power", 3, "power", "W"),
                total("ct2_energy", 4, "Heat pump energy", 2),
            ],
            ..Default::default()
        };
        let l = layout(&p);
        assert_eq!(
            counted(&l, &[(2, 1.0), (4, 2.5)]),
            [("ct1_power".to_owned(), 1000.0), ("ct2_power".to_owned(), 2500.0)]
        );
    }

    /// A sensor with a name of its own.
    fn named(obj: &str, key: u32, name: &str, class: &str, unit: &str) -> Entity {
        Entity {
            name: name.into(),
            ..sensor(obj, key, class, unit)
        }
    }

    fn owned(v: &[(&str, f64)]) -> Vec<(String, f64)> {
        v.iter().map(|(p, wh)| ((*p).to_owned(), *wh)).collect()
    }

    #[test]
    fn phases_beside_another_circuit_are_each_counted() {
        // A clamp monitor: the mains' three phases and a heat pump's
        // circuit, with no total of the whole. The phases are the mains.
        let circuit = [
            named("heat_pump_power", 40, "Heat pump power", "power", "W"),
            total("heat_pump_energy", 41, "Heat pump energy", 2),
        ];
        let mut p = three_phase(["L1", "L2", "L3"], false);
        p.entities.extend(circuit.clone());
        let states = [(13, 1.0), (23, 2.0), (33, 3.0), (41, 0.5), (2, 6.0)];
        assert_eq!(
            counted(&layout(&p), &states),
            owned(&[
                ("voltage_l1", 1000.0),
                ("voltage_l2", 2000.0),
                ("voltage_l3", 3000.0),
                ("heat_pump_power", 500.0)
            ])
        );
        // With a total of the whole too: the whole and the circuit.
        let mut p = three_phase(["L1", "L2", "L3"], true);
        p.entities.extend(circuit);
        assert_eq!(
            counted(&layout(&p), &states),
            owned(&[("total_power", 6000.0), ("heat_pump_power", 500.0)])
        );
    }

    #[test]
    fn day_and_night_tariffs_are_each_counted() {
        // A Belgian P1 meter with its tariffs named as people name them,
        // one tariff returned: no P1 reader by its shape, each tariff
        // counted.
        let mut entities = vec![
            named("power_delivered", 1, "Power delivered", "power", "W"),
            total("afname_dag", 2, "Afname dag", 2),
            total("afname_nacht", 3, "Afname nacht", 2),
            total("injectie_dag", 4, "Injectie dag", 2),
        ];
        let states = [(2, 1000.0), (3, 800.0), (4, 50.0), (5, 1800.0), (6, 20.0)];
        let p = Profile {
            name: "p1".into(),
            entities: entities.clone(),
            ..Default::default()
        };
        let l = layout(&p);
        assert_eq!(l.kind, None);
        assert_eq!(
            counted(&l, &states),
            owned(&[("power_delivered", 1_000_000.0), ("afname_nacht", 800_000.0)])
        );
        // Both its tariffs returned too: a P1 reader, each way's tariffs
        // summed on one part.
        let mut both = entities.clone();
        both.push(total("injectie_nacht", 6, "Injectie nacht", 2));
        let l = layout(&Profile {
            name: "p1".into(),
            entities: both,
            ..Default::default()
        });
        assert_eq!(l.kind.as_deref(), Some("grid_meter"));
        assert_eq!(
            counted_with(&l, &states),
            owned(&[("power_delivered", 1_800_000.0)])
        );
        for k in [4, 6] {
            assert_eq!(l.entity(k, 0).unwrap().part, "power_delivered", "{k}");
        }
        assert_eq!(
            readings_with(l.entity(6, 0).unwrap(), &StateValue::Number(20.0), &held(&states)),
            [("energy_meter", "exported", Data::Number(70_000.0))]
        );
        // A UK Economy 7 meter's, and a German one's, with no energy returned:
        // each tariff counted.
        for (day, night) in [("Day energy", "Night energy"), ("Strom Tag", "Strom Nacht")] {
            let p = Profile {
                entities: vec![total("t1", 2, day, 2), total("t2", 3, night, 2)],
                ..Default::default()
            };
            assert_eq!(
                counted(&layout(&p), &states),
                owned(&[("t1", 1_000_000.0), ("t2", 800_000.0)]),
                "{day}"
            );
        }
        // Beside a total of both: the total alone, the tariffs readings.
        entities.push(total("afname_totaal", 5, "Afname totaal", 2));
        let p = Profile {
            entities,
            ..Default::default()
        };
        let l = layout(&p);
        assert_eq!(counted(&l, &states), owned(&[("power_delivered", 1_800_000.0)]));
        assert_eq!(caps(part(&l, "afname_dag")), ["reading"]);
        assert_eq!(caps(part(&l, "afname_nacht")), ["reading"]);
    }

    /// What the core's `/energy` counts of a device as [`counted`] does,
    /// each sensor's state read with the others' as the device holds them.
    fn counted_with(l: &Layout, states: &[(u32, f32)]) -> Vec<(String, f64)> {
        let mut out: Vec<(String, f64)> = Vec::new();
        for p in &l.parts {
            if !p.capabilities.iter().any(|c| c.capability == "energy_meter")
                || p.capabilities.iter().any(|c| c.capability == "energy_storage")
            {
                continue;
            }
            // A sum sends the same total for each of its terms: once.
            let mut last = None;
            for (k, v) in states {
                let Some(m) = l.entity(*k, 0).filter(|m| m.part == p.part) else {
                    continue;
                };
                for (cap, value, d) in readings_with(m, &StateValue::Number(*v), &held(states)) {
                    if (cap, value) == ("energy_meter", "imported") {
                        last = Some(d.as_f64().unwrap());
                        if !matches!(m.role, Role::Sum { .. }) {
                            out.push((p.part.clone(), last.take().unwrap()));
                        }
                    }
                }
            }
            if let Some(wh) = last {
                out.push((p.part.clone(), wh));
            }
        }
        out
    }

    /// An object id as ESPHome makes it from a name.
    fn object_id(name: &str) -> String {
        name.to_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    /// An ESPHome device built with the `dsmr` component, its sensors as
    /// the component's page lists them and names them in its example (the
    /// names with their OBIS codes, `obis`, or without): two tariffs each
    /// way, the power both ways, each phase's voltage, current and power
    /// both ways, a gas and a water meter, keyed 1, 2, 3… in that order, or
    /// with the powers and phases first.
    fn dsmr(obis: bool, powers_first: bool) -> (Profile, Vec<(&'static str, u32)>) {
        let list: [(&str, &str, &str, &str, &str); 21] = [
            (
                "energy_delivered_tariff1",
                "Energy Consumed Tariff 1",
                "1-0:1.8.1",
                "energy",
                "kWh",
            ),
            (
                "energy_delivered_tariff2",
                "Energy Consumed Tariff 2",
                "1-0:1.8.2",
                "energy",
                "kWh",
            ),
            (
                "energy_returned_tariff1",
                "Energy Produced Tariff 1",
                "1-0:2.8.1",
                "energy",
                "kWh",
            ),
            (
                "energy_returned_tariff2",
                "Energy Produced Tariff 2",
                "1-0:2.8.2",
                "energy",
                "kWh",
            ),
            ("power_delivered", "Power Consumed", "1-0:1.7.0", "power", "kW"),
            ("power_returned", "Power Produced", "1-0:2.7.0", "power", "kW"),
            (
                "electricity_failures",
                "Electricity Failures",
                "0-0:96.7.21",
                "",
                "",
            ),
            ("voltage_l1", "Voltage Phase 1", "1-0:32.7.0", "voltage", "V"),
            ("voltage_l2", "Voltage Phase 2", "1-0:52.7.0", "voltage", "V"),
            ("voltage_l3", "Voltage Phase 3", "1-0:72.7.0", "voltage", "V"),
            ("current_l1", "Current Phase 1", "1-0:31.7.0", "current", "A"),
            ("current_l2", "Current Phase 2", "1-0:51.7.0", "current", "A"),
            ("current_l3", "Current Phase 3", "1-0:71.7.0", "current", "A"),
            (
                "power_delivered_l1",
                "Power Consumed Phase 1",
                "1-0:21.7.0",
                "power",
                "kW",
            ),
            (
                "power_delivered_l2",
                "Power Consumed Phase 2",
                "1-0:41.7.0",
                "power",
                "kW",
            ),
            (
                "power_delivered_l3",
                "Power Consumed Phase 3",
                "1-0:61.7.0",
                "power",
                "kW",
            ),
            (
                "power_returned_l1",
                "Power Produced Phase 1",
                "1-0:22.7.0",
                "power",
                "kW",
            ),
            (
                "power_returned_l2",
                "Power Produced Phase 2",
                "1-0:42.7.0",
                "power",
                "kW",
            ),
            (
                "power_returned_l3",
                "Power Produced Phase 3",
                "1-0:62.7.0",
                "power",
                "kW",
            ),
            (
                "gas_delivered",
                "Gas Consumed",
                "0-gas_mbus_id:24.2.1",
                "gas",
                "m³",
            ),
            (
                "water_delivered",
                "Water Consumed",
                "0-water_mbus_id:24.2.1",
                "water",
                "m³",
            ),
        ];
        let mut order: Vec<usize> = (0..list.len()).collect();
        if powers_first {
            order.rotate_left(4);
        }
        let mut keys = Vec::new();
        let entities = order
            .iter()
            .enumerate()
            .map(|(n, &i)| {
                let (key, name, code, class, unit) = list[i];
                let name = if obis {
                    format!("{name}. OBIS: {code}")
                } else {
                    name.to_owned()
                };
                keys.push((key, n as u32 + 1));
                Entity {
                    state_class: match class {
                        "energy" | "gas" | "water" => 2,
                        "" => 0,
                        _ => 1,
                    },
                    ..named(&object_id(&name), n as u32 + 1, &name, class, unit)
                }
            })
            .collect();
        let p = Profile {
            name: "p1-reader".into(),
            friendly_name: "P1 reader".into(),
            entities,
            ..Default::default()
        };
        (p, keys)
    }

    /// An ESPHome `dsmr` reader is read as the P1 module reads a meter: its
    /// tariffs of each way summed on one part, each sum sent once every
    /// share has been heard; its power drawn less returned, each phase's on
    /// its phase's part; its gas and water in litres on parts of their own;
    /// the device a power meter. Its names with their OBIS codes or without,
    /// its sensors in either order.
    #[test]
    fn an_esphome_dsmr_reader_is_read_as_a_p1_meter() {
        for (obis, first) in [(false, false), (true, false), (false, true), (true, true)] {
            let (p, keys) = dsmr(obis, first);
            let l = layout(&p);
            let case = format!("OBIS {obis}, powers first {first}");
            let k = |name: &str| keys.iter().find(|x| x.0 == name).unwrap().1;
            let m = |name: &str| l.entity(k(name), 0).unwrap_or_else(|| panic!("{name}: {case}"));
            assert_eq!(l.kind.as_deref(), Some("grid_meter"), "{case}");
            // One part holds the energy both ways and the power.
            let grid = m("energy_delivered_tariff1").part.clone();
            for s in [
                "energy_delivered_tariff2",
                "energy_returned_tariff1",
                "energy_returned_tariff2",
                "power_delivered",
                "power_returned",
            ] {
                assert_eq!(m(s).part, grid, "{s}: {case}");
            }
            let mut have = caps(part(&l, &grid));
            have.sort_unstable();
            assert_eq!(have, ["energy_meter", "power_measurement"], "{case}");
            assert_eq!(meter_values(&l, &grid), ["exported"], "{case}");
            // The registers of the DSMR 5.0 telegram the P1 module's tests read.
            let states = [
                (k("energy_delivered_tariff1"), 4.426),
                (k("energy_delivered_tariff2"), 2.399),
                (k("energy_returned_tariff1"), 2.444),
                (k("energy_returned_tariff2"), 0.0),
            ];
            let sum = |name: &str, v: f32, others: &[(u32, f32)]| {
                readings_with(m(name), &StateValue::Number(v), &held(others))
            };
            // Nothing until every share has been heard.
            assert!(sum("energy_delivered_tariff1", 4.426, &[]).is_empty(), "{case}");
            assert_eq!(
                sum("energy_delivered_tariff1", 4.426, &states),
                [("energy_meter", "imported", Data::Number(6825.0))],
                "{case}"
            );
            // Then whenever one moves.
            assert_eq!(
                sum("energy_delivered_tariff2", 2.4, &states),
                [("energy_meter", "imported", Data::Number(6826.0))],
                "{case}"
            );
            assert_eq!(
                sum("energy_returned_tariff2", 0.001, &states),
                [("energy_meter", "exported", Data::Number(2445.0))],
                "{case}"
            );
            assert_eq!(
                counted_with(&l, &states),
                owned(&[(grid.as_str(), 6825.0)]),
                "{case}"
            );
            // The power drawn less returned, both positive.
            let power = |name: &str, v: f32, other: &str, w: f32| {
                sum(name, v, &[(k(other), w)])
                    .into_iter()
                    .map(|x| (x.0, x.1, x.2))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                power("power_delivered", 0.244, "power_returned", 0.0),
                [("power_measurement", "power", Data::Number(244.0))],
                "{case}"
            );
            assert_eq!(
                power("power_returned", 1.5, "power_delivered", 0.4),
                [("power_measurement", "power", Data::Number(-1100.0))],
                "{case}"
            );
            // Each phase: its power both ways, its voltage and current.
            for n in 1..=3 {
                let at = m(&format!("voltage_l{n}")).part.clone();
                assert_ne!(at, grid, "{case}");
                for s in ["current", "power_delivered", "power_returned"] {
                    assert_eq!(m(&format!("{s}_l{n}")).part, at, "{s} L{n}: {case}");
                }
                let x = part(&l, &at);
                assert_eq!(caps(x), ["power_measurement"], "{case}");
                assert_eq!(x.capabilities[0].values, ["voltage", "current"], "{case}");
                assert_eq!(x.label.as_deref(), Some(format!("L{n}").as_str()), "{case}");
            }
            assert_eq!(
                power("power_returned_l2", 0.5, "power_delivered_l2", 0.032),
                [("power_measurement", "power", Data::Number(-468.0))],
                "{case}"
            );
            // Gas and water in litres, each a part of its own.
            for (s, id, cap) in [
                ("gas_delivered", "gas", "gas_meter"),
                ("water_delivered", "water", "water_meter"),
            ] {
                let x = m(s);
                assert_eq!(x.part, id, "{case}");
                assert_eq!(caps(part(&l, id)), [cap], "{case}");
                assert_eq!(part(&l, id).kind.as_deref(), Some(cap), "{case}");
                assert_eq!(
                    readings(x, &StateValue::Number(0.107)),
                    [(cap, "volume", Data::Number(107.0))],
                    "{case}"
                );
            }
            // What the device has no capability for is left out.
            assert!(l.entity(k("electricity_failures"), 0).is_none(), "{case}");
        }
    }

    /// A hybrid inverter's day counts both ways beside their totals ("Day
    /// Energy Bought", "Day Energy Sold") are readings, so no P1 reader: no
    /// power meter, and its PV power is never folded into the grid's power.
    #[test]
    fn a_hybrid_inverter_s_day_counts_are_no_p1_reader() {
        let p = Profile {
            name: "deye".into(),
            entities: vec![
                named("grid_power", 1, "Grid power", "power", "W"),
                total("total_energy_bought", 2, "Total Energy Bought", 2),
                total("day_energy_bought", 3, "Day Energy Bought", 2),
                total("total_energy_sold", 4, "Total Energy Sold", 2),
                total("day_energy_sold", 5, "Day Energy Sold", 2),
                named("pv_power", 6, "PV Power", "power", "W"),
                total("total_pv_generation", 7, "Total PV Generation", 2),
            ],
            ..Default::default()
        };
        let l = layout(&p);
        assert_ne!(l.kind.as_deref(), Some("grid_meter"));
        let (grid, pv) = (l.entity(1, 0).unwrap(), l.entity(6, 0).unwrap());
        assert_ne!(grid.part, pv.part);
        assert_eq!(
            readings(grid, &StateValue::Number(-300.0)),
            [("power_measurement", "power", Data::Number(-300.0))]
        );
        assert_eq!(
            readings(pv, &StateValue::Number(1200.0)),
            [("power_measurement", "power", Data::Number(-1200.0))]
        );
    }

    /// Beside Luxembourg's registers of all tariffs (`1-0:1.8.0`, `2.8.0`),
    /// a P1 reader's tariff sums take them as their wholes: the tariffs'
    /// sum while every tariff is heard, else the whole, on one part, so the
    /// meter's energy counts once, the tariffs or the whole stated.
    #[test]
    fn a_p1_reader_s_whole_register_stands_in_for_its_tariffs() {
        let (mut p, keys) = dsmr(true, false);
        let n = p.entities.len() as u32;
        for (k, obj, name) in [
            (
                n + 1,
                "energy_consumed_luxembourg",
                "Energy Consumed Luxembourg. OBIS: 1-0:1.8.0",
            ),
            (
                n + 2,
                "energy_produced_luxembourg",
                "Energy Produced Luxembourg. OBIS: 1-0:2.8.0",
            ),
        ] {
            p.entities.push(Entity {
                state_class: 2,
                ..named(obj, k, name, "energy", "kWh")
            });
        }
        let l = layout(&p);
        let k = |name: &str| keys.iter().find(|x| x.0 == name).unwrap().1;
        let grid = l.entity(k("energy_delivered_tariff1"), 0).unwrap().part.clone();
        for key in [n + 1, n + 2] {
            assert_eq!(l.entity(key, 0).unwrap().part, grid, "{key}");
        }
        // The tariffs stated, the wholes never (a Dutch meter): their sums.
        let nl = [
            (k("energy_delivered_tariff1"), 4.426),
            (k("energy_delivered_tariff2"), 2.399),
            (k("energy_returned_tariff1"), 2.444),
            (k("energy_returned_tariff2"), 0.0),
        ];
        assert_eq!(counted_with(&l, &nl), owned(&[(grid.as_str(), 6825.0)]));
        // The wholes stated, the tariffs never (a meter of Luxembourg).
        let lu = [(n + 1, 12.5), (n + 2, 3.25)];
        assert_eq!(counted_with(&l, &lu), owned(&[(grid.as_str(), 12_500.0)]));
        assert_eq!(
            readings_with(l.entity(n + 2, 0).unwrap(), &StateValue::Number(3.25), &held(&lu)),
            [("energy_meter", "exported", Data::Number(3250.0))]
        );
        // Both stated: the tariffs' sum, never the whole beside it.
        let both: Vec<(u32, f32)> = nl.iter().chain(&lu).copied().collect();
        assert_eq!(counted_with(&l, &both), owned(&[(grid.as_str(), 6825.0)]));
        assert_eq!(
            readings_with(
                l.entity(n + 1, 0).unwrap(),
                &StateValue::Number(12.5),
                &held(&both)
            ),
            [("energy_meter", "imported", Data::Number(6825.0))]
        );
    }

    /// A P1 reader's tariffs are known by a tariff's word: `T1` and `T2`,
    /// "laag tarief" and "hoog tarief"; names with none ("dal", "piek") are
    /// four meters of their own.
    #[test]
    fn a_p1_reader_s_tariffs_are_known_by_a_tariff_word() {
        for names in [
            [
                "Energy Import T1",
                "Energy Import T2",
                "Energy Export T1",
                "Energy Export T2",
            ],
            [
                "Verbruik laag tarief",
                "Verbruik hoog tarief",
                "Teruglevering laag tarief",
                "Teruglevering hoog tarief",
            ],
        ] {
            let l = layout(&of(&[
                ("a", names[0], "energy", "kWh"),
                ("b", names[1], "energy", "kWh"),
                ("c", names[2], "energy", "kWh"),
                ("d", names[3], "energy", "kWh"),
            ]));
            assert_eq!(l.kind.as_deref(), Some("grid_meter"), "{names:?}");
            let parts: Vec<&str> = (1..=4).map(|k| l.entity(k, 0).unwrap().part.as_str()).collect();
            assert!(parts.iter().all(|p| *p == parts[0]), "{names:?}: {parts:?}");
        }
        let l = layout(&of(&[
            ("a", "Verbruik dal", "energy", "kWh"),
            ("b", "Verbruik piek", "energy", "kWh"),
            ("c", "Teruglevering dal", "energy", "kWh"),
            ("d", "Teruglevering piek", "energy", "kWh"),
        ]));
        assert_eq!(l.kind, None);
        assert_eq!(
            counted(&l, &[(1, 1.0), (2, 2.0)]),
            owned(&[("a", 1000.0), ("b", 2000.0)])
        );
    }

    /// An S0 meter of the sun and one of a heat pump beside a P1 reader's
    /// sensors are no whole of its tariffs: each is a meter of its own,
    /// counted itself, the tariffs' sums without a whole.
    #[test]
    fn other_meters_beside_a_p1_reader_are_their_own() {
        let (mut p, keys) = dsmr(true, false);
        p.entities.push(Entity {
            state_class: 2,
            ..named("solar_energy", 100, "Solar Energy", "energy", "kWh")
        });
        p.entities.push(Entity {
            state_class: 2,
            ..named("heat_pump_energy", 101, "Heat Pump Energy", "energy", "kWh")
        });
        let l = layout(&p);
        assert_eq!(l.kind.as_deref(), Some("grid_meter"));
        let k = |name: &str| keys.iter().find(|x| x.0 == name).unwrap().1;
        let grid = l.entity(k("energy_delivered_tariff1"), 0).unwrap().part.clone();
        let (solar, heat) = (l.entity(100, 0).unwrap(), l.entity(101, 0).unwrap());
        assert_ne!(solar.part, grid);
        assert_ne!(heat.part, grid);
        assert_ne!(solar.part, heat.part);
        assert_eq!(
            readings(solar, &StateValue::Number(5.0)),
            [("energy_meter", "exported", Data::Number(5000.0))]
        );
        assert_eq!(
            readings(heat, &StateValue::Number(2.0)),
            [("energy_meter", "imported", Data::Number(2000.0))]
        );
        // The tariffs not all heard: their sum sends nothing, never another
        // meter's energy in its place.
        let t1 = l.entity(k("energy_delivered_tariff1"), 0).unwrap();
        assert!(readings_with(t1, &StateValue::Number(4.426), &held(&[(101, 2.0), (100, 5.0)])).is_empty());
    }

    /// Two circuits' day counts both ways ("CT1 Import Day", "CT2 Import
    /// Day") differ by a number that is no tariff's: no P1 reader, each its
    /// own meter.
    #[test]
    fn two_circuits_day_counts_are_no_p1_reader() {
        let l = layout(&of(&[
            ("ct1_import_day", "CT1 Import Day", "energy", "kWh"),
            ("ct2_import_day", "CT2 Import Day", "energy", "kWh"),
            ("ct1_export_day", "CT1 Export Day", "energy", "kWh"),
            ("ct2_export_day", "CT2 Export Day", "energy", "kWh"),
        ]));
        assert_ne!(l.kind.as_deref(), Some("grid_meter"));
        assert_ne!(l.entity(1, 0).unwrap().part, l.entity(2, 0).unwrap().part);
    }

    /// A power of a source alone listed before a P1 reader's power returned
    /// ("PV Power", then "Power Produced") pairs after it: the power
    /// returned is the power drawn's other way, the source's a power of its
    /// own; its names with their OBIS codes or without.
    #[test]
    fn a_power_named_by_a_direction_pairs_before_a_source_s() {
        for obis in [false, true] {
            let (mut p, keys) = dsmr(obis, false);
            let at = p
                .entities
                .iter()
                .position(|e| e.name.starts_with("Power Produced"))
                .unwrap();
            p.entities
                .insert(at, named("pv_power", 100, "PV Power", "power", "W"));
            let l = layout(&p);
            let k = |name: &str| keys.iter().find(|x| x.0 == name).unwrap().1;
            let drawn = l.entity(k("power_delivered"), 0).unwrap();
            let back = l.entity(k("power_returned"), 0).unwrap();
            let pv = l.entity(100, 0).unwrap();
            assert_eq!(back.part, drawn.part, "OBIS {obis}");
            assert_ne!(pv.part, drawn.part, "OBIS {obis}");
            assert_eq!(
                readings_with(
                    back,
                    &StateValue::Number(1.5),
                    &held(&[(k("power_delivered"), 0.4)])
                ),
                [("power_measurement", "power", Data::Number(-1100.0))],
                "OBIS {obis}"
            );
        }
    }

    /// A device with energy drawn by tariff and none returned is no P1
    /// reader by its shape: each tariff a meter, its gas a gas meter as on
    /// any device, its kind its own.
    #[test]
    fn tariffs_drawn_alone_are_no_p1_reader() {
        let l = layout(&of(&[
            ("t1", "Energy Consumed Tariff 1", "energy", "kWh"),
            ("t2", "Energy Consumed Tariff 2", "energy", "kWh"),
            ("gas", "Gas Consumed", "gas", "m³"),
        ]));
        assert_eq!(l.kind, None);
        assert_eq!(
            counted(&l, &[(1, 1.0), (2, 2.0)]),
            owned(&[("t1", 1000.0), ("t2", 2000.0)])
        );
        assert_eq!(l.entity(3, 0).unwrap().part, "gas");
    }

    /// What `/energy` counts of a device with a power reading and one
    /// energy total of the name given (3 kWh).
    fn counted_of(name: &str) -> Vec<(String, f64)> {
        let p = Profile {
            entities: vec![sensor("power", 1, "power", "W"), total("energy_x", 2, name, 2)],
            ..Default::default()
        };
        counted(&layout(&p), &[(2, 3.0)])
    }

    #[test]
    fn names_of_rooms_and_units_are_no_periods() {
        for name in [
            "Energia soggiorno",
            "Energia pokój dzienny",
            "Energi dagligstue",
            "Wochenendhaus",
            "Energie maandag",
            "Energy grid aggregate",
            "Watt hour meter",
        ] {
            assert_eq!(counted_of(name), owned(&[("power", 3000.0)]), "{name}");
        }
    }

    #[test]
    fn a_fridge_whose_name_holds_a_word_of_energy_made_is_counted() {
        for name in [
            "Refrigerador",
            "Energía refrigerador",
            "Refrigeração",
            "Cámara refrigerada",
        ] {
            assert_eq!(counted_of(name), owned(&[("power", 3000.0)]), "{name}");
        }
    }

    #[test]
    fn energy_made_or_counted_for_a_day_in_any_language_is_no_use() {
        for name in [
            "Energia gerada total",
            "Energía generada",
            "Geração solar",
            "Énergie générée",
            "Energia generata",
            "Reverse active energy",
            "Energia hoje",
            "Consumo diário",
            "Consommation quotidienne",
        ] {
            assert_eq!(counted_of(name), [], "{name}");
        }
    }

    #[test]
    fn heat_and_gas_are_no_use() {
        for name in ["Heat energy", "Wärmemenge", "Heat Meter Energy", "Gas energy"] {
            assert_eq!(counted_of(name), [], "{name}");
        }
        assert_eq!(counted_of("Heat pump energy"), owned(&[("power", 3000.0)]));
        // Electricity is the default: heat or gas beside an appliance or a
        // word of electricity used draws, and so do energy received from
        // the grid and a strip's or a relay's output.
        for name in [
            "Baseboard heat energy",
            "Electric heat energy",
            "Heat Energy Consumption",
            "Gas dryer energy",
            "Garage heat",
            "Energy received from the grid",
            "Socket out energy",
            "Energy Out1",
        ] {
            assert_eq!(counted_of(name), owned(&[("power", 3000.0)]), "{name}");
        }
        for name in ["Heat pump heat energy", "Energy out", "Summation received"] {
            assert_eq!(counted_of(name), [], "{name}");
        }
    }

    #[test]
    fn sub_devices_with_totals_of_the_same_name_are_each_counted() {
        // A node with two circuits as sub-devices, each its power and its
        // energy, named alike (ESPHome 2025.8 and later allow it).
        let of_sub = |e: Entity, sub: u32| Entity { device_id: sub, ..e };
        let p = Profile {
            name: "two-circuits".into(),
            entities: vec![
                of_sub(named("kitchen_power", 1, "Power", "power", "W"), 1),
                of_sub(total("kitchen_energy", 2, "Energy", 2), 1),
                of_sub(named("heat_pump_power", 3, "Power", "power", "W"), 2),
                of_sub(total("heat_pump_energy", 4, "Energy", 2), 2),
            ],
            ..Default::default()
        };
        let l = layout(&p);
        let mut counted = Vec::new();
        for (key, sub, kwh) in [(2, 1, 1.0), (4, 2, 2.0)] {
            let m = l.entity(key, sub).unwrap();
            for (cap, value, d) in readings(m, &StateValue::Number(kwh)) {
                if (cap, value) == ("energy_meter", "imported") {
                    assert!(
                        part(&l, &m.part)
                            .capabilities
                            .iter()
                            .any(|c| c.capability == "energy_meter")
                    );
                    counted.push((m.part.clone(), d.as_f64().unwrap()));
                }
            }
        }
        assert_eq!(
            counted,
            owned(&[("kitchen_power", 1000.0), ("heat_pump_power", 2000.0)])
        );
        // Within one sub-device, the same energy twice is still counted once.
        let p = Profile {
            entities: vec![
                of_sub(total("energy", 2, "Energy", 2), 1),
                of_sub(total("total_energy", 3, "Total Energy", 2), 1),
            ],
            ..Default::default()
        };
        let l = layout(&p);
        assert_eq!(l.meters, [(3, 1)]);
    }

    /// What the core's `/energy` counts of a device with sub-devices: each
    /// part with an `energy_meter`, and the watt-hours its `imported` reads
    /// from the states given (an entity's key, its sub-device, its value in
    /// its own unit).
    fn counted_on(l: &Layout, states: &[(u32, u32, f32)]) -> Vec<(String, f64)> {
        let mut out = Vec::new();
        for (key, sub, v) in states {
            let m = l.entity(*key, *sub).unwrap();
            for (cap, value, d) in readings(m, &StateValue::Number(*v)) {
                if (cap, value) == ("energy_meter", "imported") {
                    assert!(
                        part(l, &m.part)
                            .capabilities
                            .iter()
                            .any(|c| c.capability == "energy_meter")
                    );
                    out.push((m.part.clone(), d.as_f64().unwrap()));
                }
            }
        }
        out
    }

    /// A node whose main device has `main` (its power and its energy, by
    /// id and name) and whose sub-devices each have a power and an energy
    /// named "Power" and "Energy" (ESPHome 2025.8 and later), by id.
    fn with_subs(main: Option<(&str, &str)>, subs: &[&str]) -> Profile {
        let of_sub = |e: Entity, sub: u32| Entity { device_id: sub, ..e };
        let mut entities = Vec::new();
        if let Some((id, name)) = main {
            entities.push(named(&format!("{id}_power"), 1, "Power", "power", "W"));
            entities.push(total(&format!("{id}_energy"), 2, name, 2));
        }
        for (i, id) in subs.iter().enumerate() {
            let sub = i as u32 + 1;
            let key = 10 * sub;
            entities.push(of_sub(
                named(&format!("{id}_power"), key, "Power", "power", "W"),
                sub,
            ));
            entities.push(of_sub(total(&format!("{id}_energy"), key + 1, "Energy", 2), sub));
        }
        Profile {
            name: "sub-devices".into(),
            entities,
            ..Default::default()
        }
    }

    #[test]
    fn a_main_device_s_whole_takes_its_sub_devices_totals_as_shares() {
        // Three phases as sub-devices beside the main device's "Total
        // Energy": counted once, the whole's 6 kWh.
        let l = layout(&with_subs(
            Some(("total", "Total Energy")),
            &["phase_a", "phase_b", "phase_c"],
        ));
        let states = [(2, 0, 6.0), (11, 1, 1.0), (21, 2, 2.0), (31, 3, 3.0)];
        assert_eq!(counted_on(&l, &states), owned(&[("total_power", 6000.0)]));
        assert_eq!(l.meters, [(2, 0)]);
        // A phase's share stays with that phase's power.
        let a = l.entity(11, 1).unwrap();
        assert_eq!(a.part, l.entity(10, 1).unwrap().part);
        // Two circuits as sub-devices beside a total of the whole: the
        // whole counted, the two readings.
        let l = layout(&with_subs(
            Some(("total", "Total Energy")),
            &["kitchen", "heat_pump"],
        ));
        let states = [(2, 0, 3.0), (11, 1, 1.0), (21, 2, 2.0)];
        assert_eq!(counted_on(&l, &states), owned(&[("total_power", 3000.0)]));
        for (key, sub) in [(11, 1), (21, 2)] {
            let m = l.entity(key, sub).unwrap();
            assert!(
                part(&l, &m.part)
                    .capabilities
                    .iter()
                    .all(|c| c.capability != "energy_meter"),
                "{key}"
            );
        }
    }

    #[test]
    fn without_a_whole_on_the_main_device_each_sub_device_is_counted() {
        // Two circuits as sub-devices, no total on the main device: two
        // meters.
        let l = layout(&with_subs(None, &["kitchen", "heat_pump"]));
        let states = [(11, 1, 1.0), (21, 2, 2.0)];
        assert_eq!(
            counted_on(&l, &states),
            owned(&[("kitchen_power", 1000.0), ("heat_pump_power", 2000.0)])
        );
        // A main device's energy with no word of the whole is no whole of
        // them: each is counted.
        let l = layout(&with_subs(Some(("node", "Energy")), &["kitchen", "heat_pump"]));
        let states = [(2, 0, 3.0), (11, 1, 1.0), (21, 2, 2.0)];
        assert_eq!(counted_on(&l, &states).len(), 3, "{:?}", l.meters);
        // A main device's whole of another energy leaves them counted.
        let l = layout(&with_subs(
            Some(("solar", "Total solar heater energy")),
            &["kitchen", "heat_pump"],
        ));
        let states = [(2, 0, 3.0), (11, 1, 1.0), (21, 2, 2.0)];
        assert_eq!(counted_on(&l, &states).len(), 3, "{:?}", l.meters);
    }

    /// Each sub-device's sensors are grouped among themselves: its energy
    /// beside its own power, never another device's, whatever the order
    /// the node lists them in.
    #[test]
    fn a_sub_device_s_energy_is_on_its_own_power_s_part() {
        let of_sub = |e: Entity, sub: u32| Entity { device_id: sub, ..e };
        // The main device has only its "Total Power"; the Kitchen and the
        // Heat pump each a power and an energy.
        let mut p = with_subs(None, &["kitchen", "heat_pump"]);
        p.entities
            .insert(0, named("total_power", 1, "Total Power", "power", "W"));
        let l = layout(&p);
        let part_of = |key: u32, sub: u32| l.entity(key, sub).unwrap().part.clone();
        assert_eq!(part_of(11, 1), part_of(10, 1), "{:?}", l.parts);
        assert_eq!(part_of(21, 2), part_of(20, 2), "{:?}", l.parts);
        assert_ne!(part_of(1, 0), part_of(10, 1));
        assert_ne!(part_of(10, 1), part_of(20, 2));
        let states = [(11, 1, 1.0), (21, 2, 2.0)];
        assert_eq!(
            counted_on(&l, &states),
            owned(&[("kitchen_power", 1000.0), ("heat_pump_power", 2000.0)])
        );
        // A sub-device with only an energy, before one with both: each
        // energy on a part of its own device.
        let p = Profile {
            name: "sub-devices".into(),
            entities: vec![
                of_sub(total("fridge_energy", 10, "Energy", 2), 1),
                of_sub(named("oven_power", 20, "Power", "power", "W"), 2),
                of_sub(total("oven_energy", 21, "Energy", 2), 2),
            ],
            ..Default::default()
        };
        let l = layout(&p);
        let part_of = |key: u32, sub: u32| l.entity(key, sub).unwrap().part.clone();
        assert_ne!(part_of(10, 1), part_of(20, 2), "{:?}", l.parts);
        assert_eq!(part_of(21, 2), part_of(20, 2), "{:?}", l.parts);
    }

    #[test]
    fn sub_devices_counted_before_a_whole_came_stay_counted() {
        // Laid out with the two circuits counted; new firmware adds the
        // main device's "Total Energy": the circuits go on, and the whole
        // is a reading.
        let mut p = with_subs(Some(("total", "Total Energy")), &["kitchen", "heat_pump"]);
        p.meters = vec![(11, 1), (21, 2)];
        let l = layout(&p);
        assert_eq!(l.meters, [(11, 1), (21, 2)]);
        // Laid out with the whole counted: it stays the meter.
        p.meters = vec![(2, 0)];
        assert_eq!(layout(&p).meters, [(2, 0)]);
    }

    #[test]
    fn one_energy_with_two_totals_is_counted_once() {
        // Athom's Smart Plug V2 as it comes: the energy since the start
        // and a total kept across restarts, of the same energy.
        let mut relay = sensor("relay", 1, "", "");
        relay.kind = EntityKind::Switch;
        let p = Profile {
            name: "athom-plug".into(),
            project_name: "athom.smart-plug-v2".into(),
            entities: vec![
                relay,
                named("power", 2, "Power", "power", "W"),
                named("voltage", 3, "Voltage", "voltage", "V"),
                named("current", 4, "Current", "current", "A"),
                total("energy", 5, "Energy", 2),
                total("total_energy", 6, "Total Energy", 2),
                total("total_daily_energy", 7, "Total Daily Energy", 2),
            ],
            ..Default::default()
        };
        let l = layout(&p);
        assert_eq!(
            counted(&l, &[(5, 0.2), (6, 12.0), (7, 0.2)]),
            owned(&[("relay", 12_000.0)])
        );
        assert_eq!(
            caps(part(&l, "relay")),
            ["onoff", "power_measurement", "energy_meter"]
        );
        assert_eq!(caps(part(&l, "energy")), ["reading"]);
        // A hybrid inverter: the grid's energy bought, its day's count, a
        // battery's charge and discharge, energy sold and made.
        let p = Profile {
            name: "deye".into(),
            entities: vec![
                named("grid_power", 1, "Grid power", "power", "W"),
                total("total_energy_bought", 2, "Total Energy Bought", 2),
                total("day_energy_bought", 3, "Day Energy Bought", 2),
                total("total_battery_charge", 4, "Total Battery Charge", 2),
                total("total_battery_discharge", 5, "Total Battery Discharge", 2),
                total("day_battery_charge", 6, "Day Battery Charge", 2),
                total("total_energy_sold", 7, "Total Energy Sold", 2),
                total("total_pv_generation", 8, "Total PV Generation", 2),
            ],
            ..Default::default()
        };
        let states: Vec<(u32, f32)> = (2..=8).map(|k| (k, 100.0 * k as f32)).collect();
        assert_eq!(counted(&layout(&p), &states), owned(&[("grid_power", 200_000.0)]));
    }

    #[test]
    fn the_state_class_and_last_reset_are_read_and_kept() {
        let body = proto::Writer::new()
            .string(1, "energy")
            .fixed32(2, 7)
            .string(3, "Energy")
            .string(6, "kWh")
            .string(9, "energy")
            .uint(10, 3)
            .uint(11, 2)
            .finish();
        let e = Entity::decode(id::LIST_SENSOR, &body).unwrap().unwrap();
        assert_eq!((e.state_class, e.last_reset), (3, 2));
        let kept = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<Entity>(&kept).unwrap(), e);
        // A file written before has neither.
        let old: Entity = serde_json::from_str(r#"{"kind":"sensor","key":7,"object_id":"energy"}"#).unwrap();
        assert_eq!((old.state_class, old.last_reset), (0, 0));
    }

    /// A device of sensors in order: each `(id, name, device class, unit)`,
    /// energy a total that only increases, keyed 1, 2, 3… in that order.
    fn of(list: &[(&str, &str, &str, &str)]) -> Profile {
        let entities = list
            .iter()
            .enumerate()
            .map(|(i, (obj, name, class, unit))| Entity {
                state_class: if *class == "energy" { 2 } else { 1 },
                ..named(obj, i as u32 + 1, name, class, unit)
            })
            .collect();
        Profile {
            name: "meter".into(),
            entities,
            ..Default::default()
        }
    }

    #[test]
    fn an_import_an_export_and_a_daily_counter() {
        let l = layout(&of(&[
            ("power", "Power", "power", "W"),
            ("energy_import", "Energy import", "energy", "kWh"),
            ("energy_export", "Energy export", "energy", "kWh"),
            ("energy_export_today", "Energy export today", "energy", "kWh"),
        ]));
        let states = [(2, 12.5), (3, 4.0), (4, 0.5)];
        // `/energy`'s use holds the energy drawn alone, once.
        assert_eq!(counted(&l, &states), owned(&[("power", 12_500.0)]));
        assert_eq!(
            flows(&l, &states),
            [
                ("power".to_owned(), "imported", 12_500.0),
                ("power".to_owned(), "exported", 4000.0)
            ]
        );
        // The day's count starts again: a reading.
        let today = l.entity(4, 0).unwrap();
        assert_eq!(caps(part(&l, &today.part)), ["reading"]);
    }

    #[test]
    fn totals_whose_names_differ_by_direction_are_one_part() {
        for (drawn, returned) in [
            ("Energy Consumed", "Energy Produced"),
            ("Grid import", "Grid export"),
            ("Energie Bezug", "Energie Einspeisung"),
            ("Total energy", "Total energy returned"),
        ] {
            let l = layout(&of(&[
                ("power", "Power", "power", "W"),
                ("drawn", drawn, "energy", "kWh"),
                ("returned", returned, "energy", "kWh"),
            ]));
            assert_eq!(
                flows(&l, &[(2, 1.0), (3, 2.0)]),
                [
                    ("power".to_owned(), "imported", 1000.0),
                    ("power".to_owned(), "exported", 2000.0)
                ],
                "{drawn} / {returned}"
            );
        }
        // A grid's import and a solar yield are two parts; the yield's has
        // no `imported`.
        let l = layout(&of(&[
            ("power", "Power", "power", "W"),
            ("grid_import", "Grid import", "energy", "kWh"),
            ("solar_yield", "Solar yield", "energy", "kWh"),
        ]));
        assert_eq!(
            flows(&l, &[(2, 1.0), (3, 2.0)]),
            [
                ("power".to_owned(), "imported", 1000.0),
                ("solar_yield".to_owned(), "exported", 2000.0)
            ]
        );
        assert_eq!(meter_values(&l, "solar_yield"), ["exported"]);
    }

    #[test]
    fn a_grid_pair_and_a_solar_total_beside_it() {
        let l = layout(&of(&[
            ("grid_power", "Grid power", "power", "W"),
            ("grid_import", "Grid import", "energy", "kWh"),
            ("grid_export", "Grid export", "energy", "kWh"),
            ("solar_power", "Solar power", "power", "W"),
            ("solar_yield", "Solar yield", "energy", "kWh"),
        ]));
        let states = [(2, 300.0), (3, 120.0), (5, 900.0)];
        assert_eq!(counted(&l, &states), owned(&[("grid_power", 300_000.0)]));
        assert_eq!(
            flows(&l, &states),
            [
                ("grid_power".to_owned(), "imported", 300_000.0),
                ("grid_power".to_owned(), "exported", 120_000.0),
                ("solar_yield".to_owned(), "exported", 900_000.0)
            ]
        );
        // The grid's power as the device signs it; the sun's below zero
        // while it produces.
        let power = |k: u32, w: f32| readings(l.entity(k, 0).unwrap(), &StateValue::Number(w));
        assert_eq!(
            power(1, -450.0),
            [("power_measurement", "power", Data::Number(-450.0))]
        );
        assert_eq!(
            power(4, 1200.0),
            [("power_measurement", "power", Data::Number(-1200.0))]
        );
        assert_eq!(l.entity(4, 0).unwrap().part, "solar_yield");
        // The solar yield listed first: the grid's power still beside the
        // grid's energy.
        let l = layout(&of(&[
            ("solar_yield", "Solar yield", "energy", "kWh"),
            ("grid_power", "Grid power", "power", "W"),
            ("grid_import", "Grid import", "energy", "kWh"),
            ("grid_export", "Grid export", "energy", "kWh"),
            ("solar_power", "Solar power", "power", "W"),
        ]));
        let at = |k: u32| l.entity(k, 0).unwrap().part.clone();
        assert_eq!(at(2), at(3));
        assert_eq!(at(4), at(3));
        assert_eq!(at(5), at(1));
        assert_ne!(at(1), at(3));
    }

    /// The states a device has sent, as the device keeps them.
    fn held(states: &[(u32, f32)]) -> impl Fn(u32, u32) -> Option<f32> + '_ {
        move |key, sub| {
            states
                .iter()
                .find(|(k, _)| sub == 0 && *k == key)
                .map(|(_, v)| *v)
        }
    }

    #[test]
    fn a_power_drawn_and_a_power_returned_are_one_part_s_power() {
        // A P1 reader's: both powers positive, the energy per tariff.
        let l = layout(&of(&[
            (
                "energy_consumed_tariff_1",
                "Energy Consumed Tariff 1",
                "energy",
                "kWh",
            ),
            (
                "energy_consumed_tariff_2",
                "Energy Consumed Tariff 2",
                "energy",
                "kWh",
            ),
            (
                "energy_produced_tariff_1",
                "Energy Produced Tariff 1",
                "energy",
                "kWh",
            ),
            (
                "energy_produced_tariff_2",
                "Energy Produced Tariff 2",
                "energy",
                "kWh",
            ),
            ("power_consumed", "Power Consumed", "power", "kW"),
            ("power_produced", "Power Produced", "power", "kW"),
        ]));
        let states = [(1, 1000.0), (2, 800.0), (3, 50.0), (4, 20.0)];
        // Its tariffs summed each way on one part.
        assert_eq!(
            counted_with(&l, &states),
            owned(&[("energy_consumed_tariff_1", 1_800_000.0)])
        );
        assert_eq!(
            readings_with(l.entity(4, 0).unwrap(), &StateValue::Number(20.0), &held(&states)),
            [("energy_meter", "exported", Data::Number(70_000.0))]
        );
        for k in 2..=4 {
            assert_eq!(l.entity(k, 0).unwrap().part, "energy_consumed_tariff_1", "{k}");
        }
        let consumed = l.entity(5, 0).unwrap();
        let produced = l.entity(6, 0).unwrap();
        assert_eq!(consumed.part, "energy_consumed_tariff_1");
        assert_eq!(produced.part, consumed.part);
        // Nothing until both have been heard; then drawn less returned,
        // whichever came.
        assert!(readings_with(consumed, &StateValue::Number(0.4), &held(&[])).is_empty());
        let power = |d: Values| d.into_iter().map(|(_, _, d)| d).collect::<Vec<_>>();
        assert_eq!(
            power(readings_with(
                consumed,
                &StateValue::Number(0.4),
                &held(&[(6, 1.5)])
            )),
            [Data::Number(-1100.0)]
        );
        assert_eq!(
            power(readings_with(
                produced,
                &StateValue::Number(0.0),
                &held(&[(5, 0.4)])
            )),
            [Data::Number(400.0)]
        );
        // A power returned that pairs with none: its sign turned.
        let l = layout(&of(&[
            ("energy", "Energy", "energy", "kWh"),
            ("power_fed_in", "Power fed in", "power", "W"),
        ]));
        assert_eq!(
            readings(l.entity(2, 0).unwrap(), &StateValue::Number(600.0)),
            [("power_measurement", "power", Data::Number(-600.0))]
        );
    }

    #[test]
    fn a_battery_with_its_level_is_a_home_battery() {
        let entities = [
            ("battery_soc", "Battery SOC", "battery", "%"),
            ("battery_power", "Battery power", "power", "W"),
            ("total_battery_charge", "Total Battery Charge", "energy", "kWh"),
            (
                "total_battery_discharge",
                "Total Battery Discharge",
                "energy",
                "kWh",
            ),
            ("battery_charge_today", "Battery charge today", "energy", "kWh"),
            ("grid_power", "Grid power", "power", "W"),
            ("grid_import", "Grid import", "energy", "kWh"),
        ];
        let l = layout(&of(&entities));
        let battery = l.entity(1, 0).unwrap().part.clone();
        assert_eq!(
            caps(part(&l, &battery)),
            ["energy_storage", "power_measurement", "energy_meter"]
        );
        assert_eq!(meter_values(&l, &battery), ["exported"]);
        for k in [2, 3, 4] {
            assert_eq!(l.entity(k, 0).unwrap().part, battery, "{k}");
        }
        assert_eq!(
            readings(l.entity(1, 0).unwrap(), &StateValue::Number(64.0)),
            [("energy_storage", "level", Data::Number(64.0))]
        );
        let states = [(3, 40.0), (4, 35.0), (5, 2.0), (7, 900.0)];
        assert_eq!(
            flows(&l, &states),
            [
                (battery.clone(), "imported", 40_000.0),
                (battery.clone(), "exported", 35_000.0),
                ("grid_power".to_owned(), "imported", 900_000.0)
            ]
        );
        // The battery's charge is no use: only the grid's import counts.
        assert_eq!(counted(&l, &states), owned(&[("grid_power", 900_000.0)]));
        // A signed power as the device gives it, and no state from it.
        assert_eq!(
            readings(l.entity(2, 0).unwrap(), &StateValue::Number(-800.0)),
            [("power_measurement", "power", Data::Number(-800.0))]
        );
        // A charge and a discharge power: the battery's power, and its
        // state by the sign.
        let l = layout(&of(&[
            ("battery_level", "Battery level", "battery", "%"),
            ("battery_charge_power", "Battery charge power", "power", "W"),
            ("battery_discharge_power", "Battery discharge power", "power", "W"),
            ("battery_charge", "Battery charge", "energy", "kWh"),
            ("battery_discharge", "Battery discharge", "energy", "kWh"),
        ]));
        let charge = l.entity(2, 0).unwrap();
        let discharge = l.entity(3, 0).unwrap();
        assert_eq!(charge.part, discharge.part);
        assert_eq!(
            readings_with(discharge, &StateValue::Number(700.0), &held(&[(2, 0.0)])),
            [
                ("power_measurement", "power", Data::Number(-700.0)),
                ("energy_storage", "state", Data::Text("discharging".into()))
            ]
        );
        assert_eq!(
            readings_with(charge, &StateValue::Number(1500.0), &held(&[(3, 0.0)])),
            [
                ("power_measurement", "power", Data::Number(1500.0)),
                ("energy_storage", "state", Data::Text("charging".into()))
            ]
        );
        assert_eq!(
            readings_with(charge, &StateValue::Number(0.0), &held(&[(3, 0.0)]))[1],
            ("energy_storage", "state", Data::Text("idle".into()))
        );
        // Without the battery's level, its totals stay readings.
        let l = layout(&of(&entities[1..]));
        for k in [2, 3] {
            assert_eq!(caps(part(&l, &l.entity(k, 0).unwrap().part)), ["reading"], "{k}");
        }
        assert!(
            l.parts
                .iter()
                .all(|p| p.capabilities.iter().all(|c| c.capability != "energy_storage"))
        );
    }

    #[test]
    fn a_three_phase_meter_with_its_totals_returned() {
        let mut p = three_phase(["L1", "L2", "L3"], true);
        for (n, ph) in ["L1", "L2", "L3"].iter().enumerate() {
            p.entities.push(total(
                &format!("energy_returned_{}", ph.to_lowercase()),
                50 + n as u32,
                &format!("Energy Returned {ph}"),
                2,
            ));
        }
        p.entities
            .push(total("total_energy_returned", 3, "Total Energy Returned", 2));
        let l = layout(&p);
        let states = [
            (13, 1.0),
            (23, 2.0),
            (33, 3.0),
            (2, 6.0),
            (50, 0.1),
            (51, 0.2),
            (52, 0.3),
            (3, 0.6),
        ];
        assert_eq!(counted(&l, &states), owned(&[("total_power", 6000.0)]));
        assert_eq!(
            flows(&l, &states),
            [
                ("total_power".to_owned(), "imported", 6000.0),
                ("total_power".to_owned(), "exported", 600.0)
            ]
        );
        // Each phase's energy returned is a reading of its own.
        for k in [50, 51, 52] {
            let m = l.entity(k, 0).unwrap();
            assert_eq!(caps(part(&l, &m.part)), ["reading"], "{k}");
        }
    }

    /// A sum's sensor with no state yet sends nothing for it: a paired
    /// power's, a battery's charge power's.
    #[test]
    fn a_sum_with_no_number_sends_nothing() {
        let l = layout(&of(&[
            ("energy_consumed", "Energy Consumed", "energy", "kWh"),
            ("energy_produced", "Energy Produced", "energy", "kWh"),
            ("power_consumed", "Power Consumed", "power", "W"),
            ("power_produced", "Power Produced", "power", "W"),
        ]));
        for k in [3, 4] {
            let m = l.entity(k, 0).unwrap();
            assert!(matches!(m.role, Role::Sum { .. }), "{k}");
            assert!(readings(m, &StateValue::Missing).is_empty(), "{k}");
            assert!(readings_with(m, &StateValue::Missing, &held(&[(3, 1.0), (4, 1.0)])).is_empty());
        }
        let l = layout(&of(&[
            ("battery_level", "Battery level", "battery", "%"),
            ("battery_charge_power", "Battery charge power", "power", "W"),
            ("battery_charge", "Battery charge", "energy", "kWh"),
        ]));
        let m = l.entity(2, 0).unwrap();
        assert!(matches!(m.role, Role::Sum { .. }));
        assert!(readings(m, &StateValue::Missing).is_empty());
        assert!(readings_with(m, &StateValue::Missing, &held(&[])).is_empty());
    }

    /// A source's words are no direction: a monitor's two channels stay two
    /// parts; words of use and of export still pair.
    #[test]
    fn a_source_beside_energy_drawn_is_a_part_of_its_own() {
        for (drawn, returned) in [
            ("Energy", "Solar Energy"),
            ("Total Power", "Solar Power"),
            ("Energy", "Solar yield"),
            ("Energy", "PV"),
            ("Energy", "Generation"),
        ] {
            let class = if drawn.contains("Power") {
                "power"
            } else {
                "energy"
            };
            let unit = if class == "power" { "W" } else { "kWh" };
            let l = layout(&of(&[
                ("drawn", drawn, class, unit),
                ("returned", returned, class, unit),
            ]));
            assert_ne!(
                l.entity(1, 0).unwrap().part,
                l.entity(2, 0).unwrap().part,
                "{drawn} / {returned}"
            );
        }
        for (drawn, returned) in [
            ("Energy Consumed", "Energy Produced"),
            ("Grid import", "Grid export"),
        ] {
            let l = layout(&of(&[
                ("drawn", drawn, "energy", "kWh"),
                ("returned", returned, "energy", "kWh"),
            ]));
            assert_eq!(
                flows(&l, &[(1, 1.0), (2, 2.0)]),
                [
                    ("drawn".to_owned(), "imported", 1000.0),
                    ("drawn".to_owned(), "exported", 2000.0)
                ],
                "{drawn} / {returned}"
            );
        }
    }

    /// A power out that pairs with none is never a meter of energy drawn's
    /// power, in whatever order the device lists them.
    #[test]
    fn a_power_out_alone_goes_to_the_energy_out() {
        for list in [
            [
                ("grid_import", "Grid import", "energy", "kWh"),
                ("solar_power", "Solar power", "power", "W"),
                ("solar_yield", "Solar yield", "energy", "kWh"),
                ("grid_power", "Grid power", "power", "W"),
            ],
            [
                ("solar_power", "Solar power", "power", "W"),
                ("grid_import", "Grid import", "energy", "kWh"),
                ("grid_power", "Grid power", "power", "W"),
                ("solar_yield", "Solar yield", "energy", "kWh"),
            ],
        ] {
            let l = layout(&of(&list));
            let at = |obj: &str| {
                let k = list.iter().position(|e| e.0 == obj).unwrap() as u32 + 1;
                l.entity(k, 0).unwrap().part.clone()
            };
            assert_eq!(at("solar_power"), at("solar_yield"), "{list:?}");
            assert_eq!(at("grid_power"), at("grid_import"), "{list:?}");
            assert_ne!(at("solar_power"), at("grid_import"), "{list:?}");
        }
    }

    /// A battery with one power of one way says that way while it flows,
    /// and no state otherwise.
    #[test]
    fn a_battery_s_lone_power_says_only_its_own_way() {
        for (name, w, state) in [
            ("Battery charge power", 500.0, Some("charging")),
            ("Battery charge power", 0.0, None),
            ("Battery discharge power", 500.0, Some("discharging")),
            ("Battery discharge power", 0.0, None),
        ] {
            let l = layout(&of(&[
                ("battery_level", "Battery level", "battery", "%"),
                ("battery_power", name, "power", "W"),
                ("battery_charge", "Battery charge", "energy", "kWh"),
            ]));
            let r = readings(l.entity(2, 0).unwrap(), &StateValue::Number(w));
            let got = r.iter().find(|x| x.1 == "state").map(|x| x.2.clone());
            assert_eq!(got, state.map(|s| Data::Text(s.into())), "{name} {w}");
        }
    }

    /// On a home battery, a battery's energy out and power out are its
    /// discharge.
    #[test]
    fn a_battery_s_energy_out_is_its_discharge() {
        let l = layout(&of(&[
            ("battery_level", "Battery level", "battery", "%"),
            ("battery_energy_in", "Battery Energy In", "energy", "kWh"),
            ("battery_energy_out", "Battery Energy Out", "energy", "kWh"),
            ("battery_power_out", "Battery Power Out", "power", "W"),
        ]));
        let battery = l.entity(1, 0).unwrap().part.clone();
        for k in [2, 3, 4] {
            assert_eq!(l.entity(k, 0).unwrap().part, battery, "{k}");
        }
        assert_eq!(
            flows(&l, &[(2, 4.0), (3, 3.0)]),
            [
                (battery.clone(), "imported", 4000.0),
                (battery.clone(), "exported", 3000.0)
            ]
        );
        assert_eq!(
            readings(l.entity(4, 0).unwrap(), &StateValue::Number(700.0)),
            [
                ("power_measurement", "power", Data::Number(-700.0)),
                ("energy_storage", "state", Data::Text("discharging".into()))
            ]
        );
    }

    /// A device of sensors in order, as [`of`] makes it: each `(id, name,
    /// device class, unit)`, a total of energy, gas or water one that only
    /// increases, keyed 1, 2, 3… in that order.
    fn meters_of(list: &[(&str, &str, &str, &str)]) -> Profile {
        let mut p = of(list);
        for e in &mut p.entities {
            if matches!(e.device_class.as_str(), "gas" | "water" | "volume") {
                e.state_class = proto::state_class::TOTAL_INCREASING;
            }
        }
        p
    }

    /// Where each state given reaches (an entity's key, its value in its
    /// own unit): the part, capability, value and number.
    fn reached(l: &Layout, states: &[(u32, f32)]) -> Vec<(String, &'static str, &'static str, f64)> {
        let mut out = Vec::new();
        for (k, v) in states {
            let Some(m) = l.entity(*k, 0) else { continue };
            for (cap, value, d) in readings(m, &StateValue::Number(*v)) {
                assert!(part(l, &m.part).capabilities.iter().any(|c| c.capability == cap));
                out.push((m.part.clone(), cap, value, d.as_f64().unwrap()));
            }
        }
        out
    }

    fn at(
        part: &str,
        cap: &'static str,
        value: &'static str,
        n: f64,
    ) -> (String, &'static str, &'static str, f64) {
        (part.to_owned(), cap, value, n)
    }

    /// No part of the device has an energy meter.
    fn no_energy_meter(l: &Layout) {
        for p in &l.parts {
            assert!(!caps(p).contains(&"energy_meter"), "{}", p.part);
        }
    }

    /// A gas meter in m³ with its flow in m³/h: a part `gas` of its own,
    /// its volume and flow in litres, the device a gas meter.
    #[test]
    fn a_gas_meter_and_its_flow() {
        let l = layout(&meters_of(&[
            ("gas_total", "Gas total", "gas", "m³"),
            ("gas_flow", "Gas flow", "volume_flow_rate", "m³/h"),
            ("wifi_signal", "WiFi signal", "signal_strength", "dBm"),
        ]));
        assert_eq!(l.kind.as_deref(), Some("gas_meter"));
        let gas = part(&l, "gas");
        assert_eq!(gas.kind.as_deref(), Some("gas_meter"));
        assert_eq!(caps(gas), ["gas_meter"]);
        assert_eq!(gas.capabilities[0].values, ["flow"]);
        assert_eq!(gas.label.as_deref(), Some("Gas"));
        assert_eq!(
            reached(&l, &[(1, 1234.567), (2, 1.2)]),
            [
                at("gas", "gas_meter", "volume", 1_234_567.0),
                at("gas", "gas_meter", "flow", 20.0)
            ]
        );
        no_energy_meter(&l);
        assert!(l.meters.is_empty());
    }

    /// Two water meters, one in litres and one in US gallons, each a part
    /// of its own (`water`, `water_2`); the water's temperature and the
    /// flow on the first.
    #[test]
    fn water_meters_in_litres_and_in_gallons() {
        let l = layout(&meters_of(&[
            ("cold_water", "Cold water", "water", "L"),
            ("garden_water", "Garden water", "water", "gal"),
            ("water_temperature", "Water temperature", "temperature", "°C"),
            ("flow", "Flow", "volume_flow_rate", "L/min"),
        ]));
        assert_eq!(l.kind.as_deref(), Some("water_meter"));
        for (id, label) in [("water", "Cold water"), ("water_2", "Garden water")] {
            let x = part(&l, id);
            assert_eq!(caps(x), ["water_meter"], "{id}");
            assert_eq!(x.kind.as_deref(), Some("water_meter"), "{id}");
            assert_eq!(x.label.as_deref(), Some(label), "{id}");
        }
        assert_eq!(part(&l, "water").capabilities[0].values, ["temperature", "flow"]);
        assert!(part(&l, "water_2").capabilities[0].values.is_empty());
        assert_eq!(
            reached(&l, &[(1, 100.0), (2, 10.0), (3, 8.5), (4, 12.5)]),
            [
                at("water", "water_meter", "volume", 100.0),
                at("water_2", "water_meter", "volume", 37.8541),
                at("water", "water_meter", "temperature", 8.5),
                at("water", "water_meter", "flow", 12.5)
            ]
        );
        no_energy_meter(&l);
    }

    /// A heat meter in GJ with its power, its supply and return
    /// temperatures, the water through it and its flow: one part `heat`.
    #[test]
    fn a_heat_meter_in_gj_with_its_temperatures() {
        let l = layout(&meters_of(&[
            ("heat_energy", "Heat Energy", "energy", "GJ"),
            ("heat_power", "Heat Power", "power", "kW"),
            ("flow_temperature", "Flow Temperature", "temperature", "°C"),
            ("return_temperature", "Return Temperature", "temperature", "°C"),
            ("heat_volume", "Heat Volume", "water", "m³"),
            ("flow", "Flow", "volume_flow_rate", "L/h"),
        ]));
        assert_eq!(l.kind.as_deref(), Some("heat_meter"));
        let heat = part(&l, "heat");
        assert_eq!(caps(heat), ["heat_meter"]);
        assert_eq!(heat.kind.as_deref(), Some("heat_meter"));
        assert_eq!(heat.label.as_deref(), Some("Heat Energy"));
        assert_eq!(
            heat.capabilities[0].values,
            [
                "volume",
                "power",
                "supply_temperature",
                "return_temperature",
                "flow"
            ]
        );
        assert_eq!(l.parts.len(), 1);
        assert_eq!(
            reached(
                &l,
                &[
                    (1, 12.345),
                    (2, 7.5),
                    (3, 70.2),
                    (4, 40.1),
                    (5, 123.456),
                    (6, 360.0)
                ]
            ),
            [
                at("heat", "heat_meter", "energy", 3_429_166.666_7),
                at("heat", "heat_meter", "power", 7500.0),
                at("heat", "heat_meter", "supply_temperature", 70.2),
                at("heat", "heat_meter", "return_temperature", 40.1),
                at("heat", "heat_meter", "volume", 123_456.0),
                at("heat", "heat_meter", "flow", 6.0)
            ]
        );
        no_energy_meter(&l);
    }

    /// Gas counted in kWh, beside an electricity meter: the gas a part of
    /// its own, only the electricity counted, and the device no gas meter.
    #[test]
    fn a_gas_total_in_kwh_beside_electricity() {
        let l = layout(&meters_of(&[
            ("energy", "Energy", "energy", "kWh"),
            ("gas_consumption", "Gas consumption", "energy", "kWh"),
        ]));
        assert_eq!(l.kind, None);
        let gas = part(&l, "gas");
        assert_eq!(caps(gas), ["gas_meter"]);
        assert_eq!(gas.capabilities[0].values, ["energy"]);
        assert_eq!(
            reached(&l, &[(2, 1500.0)]),
            [at("gas", "gas_meter", "energy", 1_500_000.0)]
        );
        assert_eq!(
            counted(&l, &[(1, 2.0), (2, 1500.0)]),
            owned(&[("energy", 2000.0)])
        );
        // A gas total alone is a gas meter.
        let l = layout(&meters_of(&[(
            "gas_consumption",
            "Gas consumption",
            "energy",
            "kWh",
        )]));
        assert_eq!(l.kind.as_deref(), Some("gas_meter"));
        no_energy_meter(&l);
    }

    /// Heat and gas that are no meter stay what they are: a day's count, a
    /// total that may go down, a flow whose meter is not known, and a heat
    /// pump's power, which is electricity, beside its heat.
    #[test]
    fn what_is_no_meter_of_gas_water_or_heat_stays_as_it_is() {
        let mut p = meters_of(&[
            ("gas_today", "Gas today", "gas", "m³"),
            ("heat_today", "Heat energy today", "energy", "kWh"),
            ("gas_net", "Gas meter", "gas", "m³"),
            ("water", "Water", "water", "m³"),
            ("gas", "Gas", "gas", "m³"),
            ("flow", "Flow", "volume_flow_rate", "m³/h"),
        ]);
        p.entities[2].state_class = proto::state_class::TOTAL;
        let l = layout(&p);
        // The day's counts and the total that may go down: no meter.
        assert!(l.entity(1, 0).is_none());
        assert_eq!(caps(part(&l, &l.entity(2, 0).unwrap().part)), ["reading"]);
        assert!(l.entity(3, 0).is_none());
        // A flow beside a gas and a water meter, its words naming neither.
        assert!(l.entity(6, 0).is_none());
        assert_eq!(l.entity(4, 0).unwrap().part, "water");
        assert_eq!(l.entity(5, 0).unwrap().part, "gas");
        assert_eq!(l.kind, None);
        // A heat pump's heat beside its electricity.
        let l = layout(&meters_of(&[
            ("heat_pump_power", "Heat pump power", "power", "W"),
            ("heat_pump_energy", "Heat pump energy", "energy", "kWh"),
            ("heat_pump_heat", "Heat pump heat energy", "energy", "kWh"),
            ("outdoor", "Outdoor temperature", "temperature", "°C"),
        ]));
        let power = l.entity(1, 0).unwrap();
        assert_eq!(power.part, l.entity(2, 0).unwrap().part);
        assert_eq!(
            reached(&l, &[(1, 900.0), (2, 3.0), (3, 9.0), (4, 5.0)])
                .into_iter()
                .map(|x| (x.1, x.2))
                .collect::<Vec<_>>(),
            [
                ("power_measurement", "power"),
                ("energy_meter", "imported"),
                ("heat_meter", "energy"),
                ("temperature_measurement", "temperature")
            ]
        );
        assert_eq!(l.entity(3, 0).unwrap().part, "heat");
        assert_eq!(l.kind, None);
    }

    /// A P1 reader's heat meter, ESPHome's `thermal_delivered` in GJ, is a
    /// part `heat` beside its gas and water; the device stays a power
    /// meter.
    #[test]
    fn a_p1_reader_s_heat_in_gj_is_a_heat_meter() {
        let (mut p, keys) = dsmr(false, false);
        let key = keys.len() as u32 + 1;
        p.entities.push(Entity {
            state_class: proto::state_class::TOTAL_INCREASING,
            ..named("thermal_delivered", key, "Thermal Delivered", "energy", "GJ")
        });
        let l = layout(&p);
        assert_eq!(l.kind.as_deref(), Some("grid_meter"));
        let m = l.entity(key, 0).unwrap();
        assert_eq!(m.part, "heat");
        assert_eq!(part(&l, "heat").kind.as_deref(), Some("heat_meter"));
        assert_eq!(
            readings(m, &StateValue::Number(1.0)),
            [("heat_meter", "energy", Data::Number(277_777.777_8))]
        );
        for id in ["gas", "water"] {
            assert!(l.parts.iter().any(|x| x.part == id), "{id}");
        }
    }

    /// The part each of a layout's sensors reached, by key.
    fn part_of_key(l: &Layout, key: u32) -> Option<&str> {
        l.entity(key, 0).map(|m| m.part.as_str())
    }

    /// Beside a heat total, a volume whose words name no water is the heat
    /// meter's, never the home's water; one named as a water meter's stays
    /// water.
    #[test]
    fn a_volume_beside_heat_is_the_heat_meter_s_unless_named_water() {
        for (name, class) in [("Volume", "water"), ("Total volume", "volume")] {
            let l = layout(&meters_of(&[
                ("heat_energy", "Heat energy", "energy", "kWh"),
                ("volume", name, class, "m³"),
            ]));
            assert_eq!(
                reached(&l, &[(2, 1.5)]),
                [at("heat", "heat_meter", "volume", 1500.0)],
                "{name}"
            );
            assert!(
                l.parts.iter().all(|p| !caps(p).contains(&"water_meter")),
                "{name}"
            );
            assert_eq!(l.kind.as_deref(), Some("heat_meter"), "{name}");
        }
        let l = layout(&meters_of(&[
            ("heat_energy", "Heat energy", "energy", "kWh"),
            ("water_meter", "Water meter", "water", "m³"),
        ]));
        assert_eq!(
            reached(&l, &[(1, 2.0), (2, 1.5)]),
            [
                at("heat", "heat_meter", "energy", 2000.0),
                at("water", "water_meter", "volume", 1500.0)
            ]
        );
    }

    /// A heat pump's electrical draw named with its heat ("Heat Power
    /// Consumption", HeishaMon's, listed first) stays its power; only the
    /// heat it gives is the heat meter's power.
    #[test]
    fn a_heat_pump_s_power_consumption_is_no_heat_power() {
        let l = layout(&meters_of(&[
            ("heat_power_consumption", "Heat_Power_Consumption", "power", "W"),
            ("heat_power_production", "Heat_Power_Production", "power", "W"),
            (
                "heat_energy_consumption",
                "Heat_Energy_Consumption",
                "energy",
                "kWh",
            ),
            (
                "heat_energy_production",
                "Heat_Energy_Production",
                "energy",
                "kWh",
            ),
        ]));
        let got: Vec<(String, &str, &str)> = reached(&l, &[(1, 900.0), (2, 3600.0), (3, 1.0), (4, 4.0)])
            .into_iter()
            .map(|x| (x.0, x.1, x.2))
            .collect();
        let draw = part_of_key(&l, 1).unwrap().to_owned();
        assert_eq!(
            got,
            [
                (draw.clone(), "power_measurement", "power"),
                ("heat".to_owned(), "heat_meter", "power"),
                (draw, "energy_meter", "imported"),
                ("heat".to_owned(), "heat_meter", "energy")
            ]
        );
    }

    /// Two totals of one meter, one with a word of the whole, are one meter
    /// (the whole's) and a reading; two named apart are two meters.
    #[test]
    fn a_second_total_of_one_meter_is_a_reading() {
        let l = layout(&meters_of(&[
            ("water", "Water", "water", "m³"),
            ("water_total", "Water total", "water", "m³"),
            ("heat", "Heat energy", "energy", "kWh"),
            ("heat_total", "Heat energy total", "energy", "kWh"),
        ]));
        assert_eq!(
            reached(&l, &[(1, 1.0), (2, 2.0), (3, 3.0), (4, 4.0)])
                .into_iter()
                .map(|x| (x.1, x.2, x.3))
                .collect::<Vec<_>>(),
            [
                ("reading", "volume_total", 1000.0),
                ("water_meter", "volume", 2000.0),
                ("reading", "energy_total", 3000.0),
                ("heat_meter", "energy", 4000.0)
            ]
        );
        assert_eq!(part_of_key(&l, 2), Some("water"));
        assert_eq!(part_of_key(&l, 4), Some("heat"));
        for cap in ["water_meter", "heat_meter"] {
            assert_eq!(
                l.parts.iter().filter(|p| caps(p).contains(&cap)).count(),
                1,
                "{cap}"
            );
        }
    }

    /// A flow's words come first: a flow named for water on a gas meter is
    /// none of its; a flow that names nothing is the one meter's.
    #[test]
    fn a_flow_named_for_another_medium_stays_as_it_is() {
        let l = layout(&meters_of(&[
            ("gas", "Gas meter", "gas", "m³"),
            ("water_flow", "Water flow", "volume_flow_rate", "L/min"),
            ("flow", "Flow", "volume_flow_rate", "L/min"),
        ]));
        assert!(l.entity(2, 0).is_none());
        assert_eq!(reached(&l, &[(3, 2.0)]), [at("gas", "gas_meter", "flow", 2.0)]);
    }

    /// A meter keeps its part when the device lists another meter of its
    /// kind before it later.
    #[test]
    fn a_meter_keeps_its_part_when_another_comes_before_it() {
        let (_, before) = relayout(
            meters_of(&[("water_main", "Main water", "water", "m³")]),
            &Layout::default(),
        );
        assert_eq!(part_of_key(&before, 1), Some("water"));
        let mut later = meters_of(&[
            ("water_garden", "Garden water", "water", "m³"),
            ("water_main", "Main water", "water", "m³"),
        ]);
        // The new one listed first, with a key of its own.
        later.entities[0].key = 2;
        later.entities[1].key = 1;
        let (_, l) = relayout(later, &before);
        assert_eq!(part_of_key(&l, 1), Some("water"));
        assert_eq!(part_of_key(&l, 2), Some("water_2"));
    }

    /// A device with a control and a meter of water is what it controls.
    #[test]
    fn a_valve_with_a_water_meter_is_a_valve() {
        let mut p = meters_of(&[("water", "Water", "water", "m³")]);
        p.entities.push(Entity {
            key: 9,
            object_id: "valve".into(),
            name: "Valve".into(),
            ..Entity::empty(EntityKind::Valve)
        });
        let l = layout(&p);
        assert_eq!(part_of_key(&l, 1), Some("water"));
        assert_eq!(l.kind.as_deref(), Some("valve"));
    }

    /// A second volume of a heat meter that has one opens no heat meter of
    /// its own, which would have no heat: it is a reading.
    #[test]
    fn a_volume_alone_opens_no_heat_meter() {
        let l = layout(&meters_of(&[
            ("heat_energy", "Heat energy", "energy", "kWh"),
            ("volume_1", "Volume 1", "water", "m³"),
            ("volume_2", "Volume 2", "water", "m³"),
        ]));
        assert_eq!(
            reached(&l, &[(2, 1.0), (3, 2.0)])
                .into_iter()
                .map(|x| (x.1, x.2, x.3))
                .collect::<Vec<_>>(),
            [
                ("heat_meter", "volume", 1000.0),
                ("reading", "volume_total", 2000.0)
            ]
        );
        assert!(l.parts.iter().all(|p| p.part != "heat_2"));
    }

    /// A sensor that a heat total makes the heat meter's takes no part of
    /// the water meter it was: the heat meter has a part of its own.
    #[test]
    fn a_total_that_changes_meter_takes_its_new_meter_s_part() {
        let (_, before) = relayout(
            meters_of(&[("volume", "Volume", "water", "m³")]),
            &Layout::default(),
        );
        assert_eq!(part_of_key(&before, 1), Some("water"));
        let later = meters_of(&[
            ("volume", "Volume", "water", "m³"),
            ("heat_energy", "Heat energy", "energy", "kWh"),
        ]);
        let (_, l) = relayout(later, &before);
        assert_eq!(part_of_key(&l, 1), Some("heat"));
        assert_eq!(part_of_key(&l, 2), Some("heat"));
        assert!(l.parts.iter().all(|p| p.part != "water"));
    }

    /// A total that is a reading keeps its part when a meter of its kind
    /// comes later: the new meter takes the next free part.
    #[test]
    fn a_reading_keeps_its_part_when_a_meter_comes() {
        let (_, before) = relayout(
            meters_of(&[
                ("water", "Water", "water", "m³"),
                ("water_total", "Water total", "water", "m³"),
            ]),
            &Layout::default(),
        );
        assert_eq!(part_of_key(&before, 2), Some("water"));
        assert_eq!(part_of_key(&before, 1), Some("water_2"));
        let later = meters_of(&[
            ("water", "Water", "water", "m³"),
            ("water_total", "Water total", "water", "m³"),
            ("garden_water", "Garden water", "water", "m³"),
        ]);
        let (_, l) = relayout(later, &before);
        assert_eq!(part_of_key(&l, 1), Some("water_2"));
        assert_eq!(part_of_key(&l, 2), Some("water"));
        assert_eq!(part_of_key(&l, 3), Some("water_3"));
    }

    /// A P1 reader sits at the home's connection to the grid: its device and
    /// the part of its energy are grid meters, its phases kindless parts of
    /// power alone, and no other part of it counts energy.
    #[test]
    fn a_p1_reader_s_grid_part_is_a_grid_meter() {
        let (p, keys) = dsmr(false, false);
        let l = layout(&p);
        let k = |name: &str| keys.iter().find(|x| x.0 == name).unwrap().1;
        assert_eq!(l.kind.as_deref(), Some("grid_meter"));
        let grid = l.entity(k("energy_delivered_tariff1"), 0).unwrap().part.clone();
        assert_eq!(part(&l, &grid).kind.as_deref(), Some("grid_meter"));
        for n in 1..=3 {
            let at = &l.entity(k(&format!("voltage_l{n}")), 0).unwrap().part;
            let x = part(&l, at);
            assert_eq!(
                (x.kind.as_deref(), caps(x)),
                (None, vec!["power_measurement"]),
                "L{n}"
            );
        }
        for x in l.parts.iter().filter(|x| x.part != grid) {
            assert!(!caps(x).contains(&"energy_meter"), "{}", x.part);
        }
    }

    /// Beside other meters on its device, a P1 reader's phases can be no
    /// phases of its grid part: their power, voltage and current are
    /// readings, never a consumer's power.
    #[test]
    fn a_p1_reader_s_phases_beside_other_meters_are_readings() {
        let (mut p, keys) = dsmr(false, false);
        p.entities.push(Entity {
            state_class: 2,
            ..named("solar_energy", 100, "Solar Energy", "energy", "kWh")
        });
        let l = layout(&p);
        let k = |name: &str| keys.iter().find(|x| x.0 == name).unwrap().1;
        let grid = l.entity(k("energy_delivered_tariff1"), 0).unwrap().part.clone();
        assert_eq!(part(&l, &grid).kind.as_deref(), Some("grid_meter"));
        assert!(caps(part(&l, &grid)).contains(&"power_measurement"));
        for n in 1..=3 {
            let m = l.entity(k(&format!("power_delivered_l{n}")), 0).unwrap();
            assert_eq!(caps(part(&l, &m.part)), ["reading"], "L{n}");
            assert_eq!(
                readings_with(
                    m,
                    &StateValue::Number(0.5),
                    &held(&[(k(&format!("power_returned_l{n}")), 0.1)])
                ),
                [("reading", "power", Data::Number(400.0))]
            );
            let v = l.entity(k(&format!("voltage_l{n}")), 0).unwrap();
            assert_eq!(
                readings(v, &StateValue::Number(230.0)),
                [("reading", "voltage", Data::Number(230.0))]
            );
        }
    }

    /// A total of the state class `total`, which can go down, counts both
    /// ways in one register: its part's `energy_meter` `net`, with no
    /// `imported` or `exported`; it pairs with no total. A day's count, a
    /// total with the old last reset and heat stay readings.
    #[test]
    fn a_total_that_can_go_down_is_a_net_register() {
        use proto::state_class::{LAST_RESET_AUTO, TOTAL, TOTAL_INCREASING};
        let mut p = of(&[
            ("power", "Power", "power", "W"),
            ("energy", "Energy", "energy", "kWh"),
            ("energy_returned", "Energy returned", "energy", "kWh"),
            ("energy_today", "Energy today", "energy", "kWh"),
            ("legacy", "Legacy energy", "energy", "kWh"),
            ("heat", "Heat energy", "energy", "kWh"),
        ]);
        for (i, class) in [
            (1, TOTAL),
            (2, TOTAL_INCREASING),
            (3, TOTAL),
            (4, TOTAL),
            (5, TOTAL),
        ] {
            p.entities[i].state_class = class;
        }
        p.entities[4].last_reset = LAST_RESET_AUTO;
        let l = layout(&p);
        let net = l.entity(2, 0).unwrap();
        assert_eq!(net.part, l.entity(1, 0).unwrap().part);
        assert_eq!(meter_values(&l, &net.part), ["net"]);
        assert_eq!(
            readings(net, &StateValue::Number(-1.5)),
            [("energy_meter", "net", Data::Number(-1500.0))]
        );
        // Energy out beside it pairs with none: a part of its own.
        let out = l.entity(3, 0).unwrap();
        assert_ne!(out.part, net.part);
        assert_eq!(meter_values(&l, &out.part), ["exported"]);
        for k in [4, 5, 6] {
            let m = l.entity(k, 0).unwrap();
            assert_eq!(caps(part(&l, &m.part)), ["reading"], "{k}");
        }
        assert!(l.meters.contains(&(2, 0)));
    }

    /// A net register the words give as energy out ("Solar yield",
    /// "Energy export") counts out as it rises: it is sent turned, so a
    /// rise is energy returned.
    #[test]
    fn a_net_register_of_energy_out_is_turned() {
        let mut p = of(&[
            ("power", "Power", "power", "W"),
            ("solar_yield", "Solar yield", "energy", "kWh"),
        ]);
        p.entities[1].state_class = proto::state_class::TOTAL;
        let l = layout(&p);
        assert_eq!(
            readings(l.entity(2, 0).unwrap(), &StateValue::Number(1.5)),
            [("energy_meter", "net", Data::Number(-1500.0))]
        );
    }

    /// A battery's total that can go down is a reading, with the
    /// battery's level beside it or not: never a net register on a part
    /// without `energy_storage`.
    #[test]
    fn a_battery_s_total_that_can_go_down_is_a_reading() {
        for with_level in [true, false] {
            let mut list = vec![("battery_energy_out", "Battery Energy Out", "energy", "kWh")];
            if with_level {
                list.push(("battery_soc", "Battery SOC", "battery", "%"));
            }
            let mut p = of(&list);
            p.entities[0].state_class = proto::state_class::TOTAL;
            let l = layout(&p);
            let m = l.entity(1, 0).unwrap();
            assert_eq!(caps(part(&l, &m.part)), ["reading"], "level {with_level}");
            assert!(l.parts.iter().all(|x| !caps(x).contains(&"energy_meter")));
        }
    }

    /// A power out that pairs with none never joins a part that holds a
    /// net register, which counts energy drawn too.
    #[test]
    fn a_lone_power_out_never_joins_a_net_register() {
        let mut p = of(&[
            ("energy", "Energy", "energy", "kWh"),
            ("solar_power", "Solar power", "power", "W"),
        ]);
        p.entities[0].state_class = proto::state_class::TOTAL;
        let l = layout(&p);
        assert_ne!(l.entity(1, 0).unwrap().part, l.entity(2, 0).unwrap().part);
    }

    /// A net register beside a pair of meters drawn and returned of its own
    /// words is the same energy: a reading. On a P1 reader every net total
    /// is a reading, and its phases stay its phases.
    #[test]
    fn a_net_register_beside_its_pair_is_a_reading() {
        let mut p = of(&[
            ("energy_import", "Energy import", "energy", "kWh"),
            ("energy_export", "Energy export", "energy", "kWh"),
            ("net_energy", "Net energy", "energy", "kWh"),
        ]);
        p.entities[2].state_class = proto::state_class::TOTAL;
        let l = layout(&p);
        assert_eq!(caps(part(&l, &l.entity(3, 0).unwrap().part)), ["reading"]);
        let (mut p, keys) = dsmr(false, false);
        let key = keys.len() as u32 + 1;
        p.entities.push(Entity {
            state_class: proto::state_class::TOTAL,
            ..named("energy_net", key, "Energy net", "energy", "kWh")
        });
        let l = layout(&p);
        let k = |name: &str| keys.iter().find(|x| x.0 == name).unwrap().1;
        assert_eq!(caps(part(&l, &l.entity(key, 0).unwrap().part)), ["reading"]);
        let l1 = &l.entity(k("voltage_l1"), 0).unwrap().part;
        assert_eq!(caps(part(&l, l1)), ["power_measurement"]);
    }

    /// Among parts that give energy out alone, a power out that pairs with
    /// none goes to the one whose total shares its words.
    #[test]
    fn a_lone_power_out_goes_to_the_total_of_its_words() {
        let l = layout(&of(&[
            ("grid_buy", "Total Grid Buy", "energy", "kWh"),
            ("grid_sell", "Total Grid Sell", "energy", "kWh"),
            ("pv_generation", "Total PV Generation", "energy", "kWh"),
            ("pv1_power", "PV1 Power", "power", "W"),
            ("pv2_power", "PV2 Power", "power", "W"),
        ]));
        let at = |k: u32| l.entity(k, 0).unwrap().part.clone();
        assert_eq!(at(4), at(3));
        assert_ne!(at(4), at(2));
        // A power out that shares no word with a free part of energy out
        // alone is a part of its own, never the grid's energy out.
        for k in [1, 2, 3] {
            assert_ne!(at(5), at(k), "{k}");
        }
        assert_eq!(caps(part(&l, &at(5))), ["power_measurement"]);
    }
}
