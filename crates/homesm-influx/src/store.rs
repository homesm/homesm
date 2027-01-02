//! What this module keeps in its data folder: `exports.json` (format 1),
//! each export a person set up: the database's address, version and where
//! the data goes, its secret, the HomeSM token it reads the home with, and
//! what it sends; `state.json`, how far each export has written, so
//! that after a restart or an outage it catches up from the built-in
//! history; and `names.json`, the names and rooms each export wrote its
//! hours with. Names and rooms are the core's.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::line::Target;

pub const FILE: &str = "exports.json";
pub const STATE: &str = "state.json";
pub const NAMES: &str = "names.json";
pub const FORMAT: u32 = 1;

/// A secret: an InfluxDB password or token, or a HomeSM token. Kept in
/// this module's data folder only, never shown or logged.
#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Export {
    /// The device's id in this module, `ex_` and six letters or digits.
    pub id: String,
    /// The database's address, such as `http://192.168.1.20:8086`.
    pub url: String,
    #[serde(flatten)]
    pub target: Target,
    /// The password (version 1, with a user) or the token (2 and 3).
    #[serde(default)]
    pub secret: Secret,
    /// The HomeSM token it reads the home with: what that person may see
    /// is what it sends.
    pub token: Secret,
    /// Only these capabilities; every one when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// Only these devices; every one when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Also each hour's statistics, into `homesm_hourly`.
    #[serde(default)]
    pub statistics: bool,
}

impl Export {
    /// Whether a value of this device's capability is sent.
    pub fn sends(&self, device: &str, capability: &str) -> bool {
        (self.devices.is_empty() || self.devices.iter().any(|d| d == device))
            && (self.capabilities.is_empty() || self.capabilities.iter().any(|c| c == capability))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub exports: Vec<Export>,
}

impl Default for Store {
    fn default() -> Store {
        Store {
            format: FORMAT,
            exports: Vec::new(),
        }
    }
}

/// How far an export has written: every reading up to `written_to` is in
/// the database, and every hour's statistics before `hourly_to`
/// (milliseconds since 1970).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Kept {
    #[serde(default)]
    pub written_to: i64,
    #[serde(default)]
    pub hourly_to: i64,
}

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

/// How far each export has written; nothing when the file is missing or
/// cannot be read (the export then catches up from what history keeps).
pub fn load_state(dir: &Path) -> BTreeMap<String, Kept> {
    std::fs::read_to_string(dir.join(STATE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write(dir: &Path, name: &str, bytes: Vec<u8>) -> io::Result<()> {
    homesm_modkit::files::write(dir, name, &bytes)
}

/// Writes the file whole, through a temporary file and a rename.
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    write(
        dir,
        FILE,
        serde_json::to_vec_pretty(store).map_err(io::Error::other)?,
    )
}

pub fn save_state(dir: &Path, state: &BTreeMap<String, Kept>) -> io::Result<()> {
    write(dir, STATE, serde_json::to_vec(state).map_err(io::Error::other)?)
}

/// A device's name and its room's from an hour on (`from`, milliseconds
/// since 1970), as an export wrote its hours' statistics with them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub from: i64,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
}

/// Per device, the names and rooms an export's hours were written with,
/// oldest first, back to the oldest hour it may write again.
pub type Written = BTreeMap<String, Vec<Named>>;

/// The names each export wrote its hours with; nothing when the file is
/// missing or cannot be read (an export's hours then take the names of
/// now).
pub fn load_names(dir: &Path) -> BTreeMap<String, Written> {
    std::fs::read_to_string(dir.join(NAMES))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Written only when a name or a room changes.
pub fn save_names(dir: &Path, names: &BTreeMap<String, Written>) -> io::Result<()> {
    write(dir, NAMES, serde_json::to_vec(names).map_err(io::Error::other)?)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn an_export_reads_back_and_hides_its_secrets() {
        let e = Export {
            id: "ex_abc123".into(),
            url: "http://influx:8086".into(),
            target: Target::V2 {
                org: "home".into(),
                bucket: "homesm".into(),
            },
            secret: Secret("INFLUXTOKEN".into()),
            token: Secret("t_HOMESM".into()),
            capabilities: vec!["temperature_measurement".into()],
            devices: Vec::new(),
            statistics: true,
        };
        let text = serde_json::to_string(&e).unwrap();
        assert!(text.contains("\"version\":\"v2\""), "{text}");
        assert_eq!(serde_json::from_str::<Export>(&text).unwrap(), e);
        assert!(!format!("{e:?}").contains("INFLUXTOKEN"));
        assert!(e.sends("d_any", "temperature_measurement"));
        assert!(!e.sends("d_any", "onoff"));
    }

    #[test]
    fn the_names_hours_were_written_with_read_back() {
        let dir = std::env::temp_dir().join(format!("homesm-influx-names-{}", std::process::id()));
        let named = |from, name: &str, room: Option<&str>| Named {
            from,
            name: name.into(),
            room: room.map(str::to_owned),
        };
        let all = BTreeMap::from([(
            "ex_abc123".to_owned(),
            Written::from([(
                "d_meter".to_owned(),
                vec![
                    named(i64::MIN, "Mains", None),
                    named(1_794_301_200_000, "Main meter", Some("Hall")),
                ],
            )]),
        )]);
        assert!(load_names(&dir).is_empty());
        save_names(&dir, &all).unwrap();
        assert_eq!(load_names(&dir), all);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
