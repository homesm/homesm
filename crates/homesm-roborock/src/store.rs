//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `secrets.json` (mode 0600): the sign-in (the account's e-mail address,
//!   its region's server, the token and the keys of Roborock's IoT service)
//!   and each robot's local key.
//! - `robots.json`: for each robot its product, firmware, the rooms of its
//!   map, its address at home, and the levels it offers. No names.

use std::collections::BTreeMap;
use std::path::Path;

use homesm_oauth::{Secret, files};
use serde::{Deserialize, Serialize};

pub const FILE: &str = "robots.json";
pub const SECRETS: &str = files::SECRETS;
pub const FORMAT: u32 = 1;

/// The keys of Roborock's IoT service for the account (`rriot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rriot {
    pub u: String,
    pub s: Secret,
    pub h: Secret,
    pub k: Secret,
    /// The region (`r.r`), the API's address (`r.a`), the broker's (`r.m`).
    pub region: String,
    pub api: String,
    pub mqtt: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub email: String,
    /// The region's server the account is on.
    pub base_url: String,
    /// The random id this installation gives itself in `header_clientid`.
    pub client_id: String,
    pub token: Secret,
    pub rriot: Rriot,
    #[serde(default)]
    pub home_id: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<Account>,
    /// Local keys by robot.
    #[serde(default)]
    pub keys: BTreeMap<String, Secret>,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            account: None,
            keys: BTreeMap::new(),
        }
    }
}

/// A room of a robot's map: its segment and the name the app gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Room {
    pub segment: u32,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Robot {
    pub duid: String,
    /// The product's name ("Roborock S8") and model ("roborock.vacuum.a51").
    #[serde(default)]
    pub product: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub firmware: String,
    /// Its protocol version (`pv`): this module speaks `1.0`.
    #[serde(default)]
    pub pv: String,
    #[serde(default)]
    pub rooms: Vec<Room>,
    /// Its address at home, as it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    /// The suction, mop water and mopping levels it offers, by code.
    #[serde(default)]
    pub fan: Vec<u32>,
    #[serde(default)]
    pub water: Vec<u32>,
    #[serde(default)]
    pub mop: Vec<u32>,
    /// When its rooms were read.
    #[serde(default)]
    pub rooms_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub robots: Vec<Robot>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            robots: Vec::new(),
        }
    }
}

fn check(format: u32, name: &str) -> Result<(), String> {
    if format == FORMAT {
        Ok(())
    } else {
        Err(format!(
            "{name} has format {format}, which this version does not read"
        ))
    }
}

pub fn load(dir: &Path) -> Result<Store, String> {
    let s: Store = files::load_json(dir, FILE)?.unwrap_or_default();
    check(s.format, FILE)?;
    Ok(s)
}

pub fn load_secrets(dir: &Path) -> Result<Secrets, String> {
    let s: Secrets = files::load_json(dir, SECRETS)?.unwrap_or_default();
    check(s.format, SECRETS)?;
    Ok(s)
}

pub fn save(dir: &Path, s: &Store) -> std::io::Result<()> {
    files::save_json(dir, FILE, s, false)
}

pub fn save_secrets(dir: &Path, s: &Secrets) -> std::io::Result<()> {
    files::save_json(dir, SECRETS, s, true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn files_round_trip() {
        let dir = std::env::temp_dir().join(format!("homesm-rr-store-{}", homesm_base::ids::random(8)));
        let s = Store {
            format: FORMAT,
            robots: vec![Robot {
                duid: "1a2B3c".into(),
                product: "Roborock S8".into(),
                model: "roborock.vacuum.a51".into(),
                firmware: "02.16.12".into(),
                pv: "1.0".into(),
                rooms: vec![Room {
                    segment: 16,
                    name: "Kitchen".into(),
                }],
                ip: Some("192.168.1.20".into()),
                fan: vec![101, 102],
                water: vec![],
                mop: vec![],
                rooms_at: 1,
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        let mut sec = Secrets::default();
        sec.keys.insert("1a2B3c".into(), Secret::new("k"));
        save_secrets(&dir, &sec).unwrap();
        assert_eq!(load_secrets(&dir).unwrap(), sec);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
