//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `charging.json`: the OCPP port; each charge point added (its id, what
//!   it said it is at its last boot, its connectors, the current limit
//!   last set on each, its open sessions) and the number of the next
//!   session; each evcc added (its address, its loadpoints, vehicles and
//!   the site's meters and batteries as last read, the devices removed from
//!   it).
//! - `passwords.json` (readable by this module's user only): each charge
//!   point's password, made by HomeSM. They are never logged.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FILE: &str = "charging.json";
pub const PASSWORDS: &str = "passwords.json";
pub const FORMAT: u32 = 1;
/// The port charge points connect to unless set otherwise.
pub const DEFAULT_PORT: u16 = 8887;

/// A session a charge point started, until it ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub connector: u32,
    pub id: i64,
    /// The meter's register when it started, Wh.
    pub meter_start: i64,
    /// Milliseconds since 1970.
    pub started_at: i64,
}

/// A charge point added.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Charger {
    /// Its charge point id, the last part of the address it connects to.
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vendor: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<String>,
    /// How many connectors it has reported (at least 1).
    #[serde(default = "one")]
    pub connectors: u32,
    /// The current limit last set, A, by connector.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub limits: BTreeMap<u32, f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<Session>,
}

fn one() -> u32 {
    1
}

/// A loadpoint of an evcc, as last read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loadpoint {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
}

/// A vehicle evcc knows, as last read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vehicle {
    /// evcc's own name for it.
    pub name: String,
    /// The device's id in HomeSM, made when it was first seen.
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
}

/// A part of an evcc's site (a meter, a battery, the home's use), as last
/// read: what it gives, so that it is described the same while evcc cannot
/// be reached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SitePart {
    /// Its key, its part of the site's device: `grid`, `pv1`, `pv_roof`,
    /// `battery1`, `home`, from evcc's name for it, or its place in an older
    /// list.
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// A total one way (the grid's drawn, solar's produced) or both ways
    /// (a battery's).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub energy: bool,
    /// The grid's total returned.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub returned: bool,
    /// A battery's capacity.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub capacity: bool,
    /// evcc's mode for its batteries.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mode: bool,
}

/// An evcc's site: its grid meter, solar meters, home batteries and the
/// home's use.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<SitePart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pv: Vec<SitePart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub battery: Vec<SitePart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<SitePart>,
}

impl SiteProfile {
    pub fn is_empty(&self) -> bool {
        self.grid.is_none() && self.pv.is_empty() && self.battery.is_empty() && self.home.is_none()
    }
}

/// An evcc added.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evcc {
    /// Made by HomeSM: `e` and a few letters, part of its devices' ids.
    pub id: String,
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default)]
    pub loadpoints: Vec<Loadpoint>,
    #[serde(default)]
    pub vehicles: Vec<Vehicle>,
    #[serde(default, skip_serializing_if = "SiteProfile::is_empty")]
    pub site: SiteProfile,
    /// Devices removed from HomeSM, by id: not reported again until the
    /// evcc is added again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default = "default_port")]
    pub ocpp_port: u16,
    #[serde(default)]
    pub chargers: Vec<Charger>,
    /// The number of the next session a charge point starts.
    #[serde(default = "first_session")]
    pub next_session: i64,
    #[serde(default)]
    pub evcc: Vec<Evcc>,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn first_session() -> i64 {
    1
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            ocpp_port: DEFAULT_PORT,
            chargers: Vec::new(),
            next_session: 1,
            evcc: Vec::new(),
        }
    }
}

/// The charge points' passwords, by charge point id.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Passwords {
    pub format: u32,
    #[serde(default)]
    pub chargers: BTreeMap<String, String>,
}

impl Default for Passwords {
    fn default() -> Self {
        Passwords {
            format: FORMAT,
            chargers: BTreeMap::new(),
        }
    }
}

impl std::fmt::Debug for Passwords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Passwords")
            .field("chargers", &self.chargers.keys().collect::<Vec<_>>())
            .finish()
    }
}

fn read<T: Default + for<'de> Deserialize<'de>>(dir: &Path, file: &str) -> Result<T, String> {
    match std::fs::read_to_string(dir.join(file)) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{file}: {e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{file}: {e}")),
    }
}

/// Reads both files; empty ones when there are none yet.
pub fn load(dir: &Path) -> Result<(Store, Passwords), String> {
    let store: Store = read(dir, FILE)?;
    let passwords: Passwords = read(dir, PASSWORDS)?;
    for (f, n) in [(FILE, store.format), (PASSWORDS, passwords.format)] {
        if n != FORMAT {
            return Err(format!("{f} has format {n}; this module reads {FORMAT}"));
        }
    }
    Ok((store, passwords))
}

pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, false)
}

/// Writes the passwords whole, readable and writable by this module's user
/// only (mode 0600 on Unix), created with that mode so that they are never
/// readable by others, not even for a moment.
pub fn save_passwords(dir: &Path, passwords: &Passwords) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, PASSWORDS, passwords, true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_files_round_trip_and_the_passwords_stay_private() {
        let dir = std::env::temp_dir().join(format!("homesm-charging-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), (Store::default(), Passwords::default()));
        let s = Store {
            format: FORMAT,
            ocpp_port: 9000,
            chargers: vec![Charger {
                id: "CP-1".into(),
                vendor: "Alfen BV".into(),
                model: "NG910".into(),
                serial: Some("ACE0123".into()),
                firmware: None,
                connectors: 1,
                limits: BTreeMap::from([(1, 16.0)]),
                sessions: vec![Session {
                    connector: 1,
                    id: 4,
                    meter_start: 1200,
                    started_at: 1,
                }],
            }],
            next_session: 5,
            evcc: vec![Evcc {
                id: "eab12".into(),
                host: "192.168.1.9".into(),
                port: 7070,
                loadpoints: vec![Loadpoint {
                    title: "Garage".into(),
                }],
                site: SiteProfile {
                    grid: Some(SitePart {
                        key: "grid".into(),
                        energy: true,
                        returned: true,
                        ..Default::default()
                    }),
                    pv: vec![SitePart {
                        key: "pv1".into(),
                        title: "Roof".into(),
                        energy: true,
                        ..Default::default()
                    }],
                    battery: vec![SitePart {
                        key: "battery1".into(),
                        capacity: true,
                        mode: true,
                        ..Default::default()
                    }],
                    home: Some(SitePart {
                        key: "home".into(),
                        ..Default::default()
                    }),
                },
                ..Default::default()
            }],
        };
        let p = Passwords {
            format: FORMAT,
            chargers: BTreeMap::from([("CP-1".to_owned(), "a secret".to_owned())]),
        };
        save(&dir, &s).unwrap();
        save_passwords(&dir, &p).unwrap();
        assert_eq!(load(&dir).unwrap(), (s, p.clone()));
        assert!(!format!("{p:?}").contains("a secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(PASSWORDS))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join(FILE), "{\"format\": 2}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
