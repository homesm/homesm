//! What this module keeps in its data folder: `commands.json` (format 1),
//! each command, sensor and switch an administrator defined: its programs
//! and arguments, what a sensor measures and how often it is read, its
//! time and output limits. Names, rooms and rights are the core's.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::run::Line;

pub const FILE: &str = "commands.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Command,
    Sensor,
    Switch,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Command => "the command",
            Kind::Sensor => "the sensor",
            Kind::Switch => "the switch",
        }
    }
    pub fn default_name(self) -> &'static str {
        match self {
            Kind::Command => "Command",
            Kind::Sensor => "Sensor",
            Kind::Switch => "Switch",
        }
    }
}

/// What a sensor's program prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Measures {
    Number,
    Temperature,
    Humidity,
    Power,
    Energy,
    Illuminance,
    OnOff,
    Text,
}

const ALL: [(Measures, &str); 8] = [
    (Measures::Number, "number"),
    (Measures::Temperature, "temperature"),
    (Measures::Humidity, "humidity"),
    (Measures::Power, "power"),
    (Measures::Energy, "energy"),
    (Measures::Illuminance, "illuminance"),
    (Measures::OnOff, "on_off"),
    (Measures::Text, "text"),
];

impl Measures {
    pub fn ids() -> Vec<&'static str> {
        ALL.iter().map(|x| x.1).collect()
    }
    pub fn from_id(s: &str) -> Option<Measures> {
        ALL.iter().find(|x| x.1 == s).map(|x| x.0)
    }
    /// The capability and value it is reported as; a text is the command's
    /// own `output`.
    pub fn value(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Measures::Number => ("figure", "value"),
            Measures::Temperature => ("temperature_measurement", "temperature"),
            Measures::Humidity => ("humidity_measurement", "humidity"),
            Measures::Power => ("power_measurement", "power"),
            Measures::Energy => ("energy_meter", "imported"),
            Measures::Illuminance => ("illuminance_measurement", "illuminance"),
            Measures::OnOff => ("flag", "on"),
            Measures::Text => return None,
        })
    }
    /// From what the program prints to the catalogue's unit: kWh to Wh.
    pub fn factor(self) -> f64 {
        match self {
            Measures::Energy => 1000.0,
            _ => 1.0,
        }
    }
    pub fn kind(self) -> &'static str {
        match self {
            Measures::Temperature | Measures::Humidity => "climate_sensor",
            Measures::Power | Measures::Energy => "power_meter",
            Measures::Illuminance => "light_sensor",
            _ => "command",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub id: String,
    pub kind: Kind,
    /// A command's program, or the one a sensor reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<Line>,
    /// A switch's programs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<Line>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<Line>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Line>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measures: Option<Measures>,
    /// The JSON field its output's value is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_s: Option<u64>,
    pub time_s: u64,
    pub output_max: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub devices: Vec<Stored>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            devices: Vec::new(),
        }
    }
}

/// Reads the file; an empty store when there is none yet.
pub fn load(dir: &Path) -> Result<Store, String> {
    let text = match std::fs::read_to_string(dir.join(FILE)) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(e) => return Err(format!("{FILE}: {e}")),
    };
    let s: Store = serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}"))?;
    if s.format != FORMAT {
        return Err(format!(
            "{FILE} has format {}; this module reads {FORMAT}",
            s.format
        ));
    }
    Ok(s)
}

/// Writes the file whole, through a temporary file and a rename.
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, false)
}
