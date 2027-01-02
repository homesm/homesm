//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `secrets.json` (mode 0600): the sign-in's tokens.
//! - `appliances.json`: for each appliance what Home Connect said it is (its
//!   type, brand, model codes), its programs, the commands and settings it
//!   has, and the status keys it reports. No names, no rooms.

use std::path::Path;

use homesm_oauth::files;
use homesm_oauth::oauth::Tokens;
use serde::{Deserialize, Serialize};

pub const FILE: &str = "appliances.json";
pub const SECRETS: &str = files::SECRETS;
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
    /// When the tokens were given, for the renewal's timer.
    #[serde(default)]
    pub issued_at: i64,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            tokens: None,
            issued_at: 0,
        }
    }
}

/// A program of an appliance: Home Connect's key and its name in English.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub key: String,
    pub name: String,
}

/// What Home Connect said an appliance is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Known {
    /// Home Connect's `haId`.
    pub id: String,
    /// Its type, as Home Connect says it (`Dishwasher`, `Oven`).
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub brand: String,
    /// The model's code (`vib`) and its E-Nr (`enumber`).
    #[serde(default)]
    pub vib: String,
    #[serde(default)]
    pub enumber: String,
    #[serde(default)]
    pub programs: Vec<Program>,
    /// The commands it takes (`BSH.Common.Command.PauseProgram`).
    #[serde(default)]
    pub commands: Vec<String>,
    /// The settings it has (`BSH.Common.Setting.PowerState`).
    #[serde(default)]
    pub settings: Vec<String>,
    /// The status keys it reported.
    #[serde(default)]
    pub status: Vec<String>,
    /// The power state that turns it off: `Off` or `Standby`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_off: Option<String>,
    /// When it was last read in full, in milliseconds since 1970.
    #[serde(default)]
    pub read_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub appliances: Vec<Known>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            appliances: Vec::new(),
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
    let s: Option<Store> = files::load_json(dir, FILE)?;
    let s = s.unwrap_or_default();
    check(s.format, FILE)?;
    Ok(s)
}

pub fn load_secrets(dir: &Path) -> Result<Secrets, String> {
    let s: Option<Secrets> = files::load_json(dir, SECRETS)?;
    let s = s.unwrap_or_default();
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
    use homesm_oauth::Secret;

    #[test]
    fn files_round_trip() {
        let dir = std::env::temp_dir().join(format!("homesm-hc-store-{}", homesm_base::ids::random(8)));
        let s = Store {
            format: FORMAT,
            appliances: vec![Known {
                id: "BOSCH-SMV68TX06E-68A40E5B2F1D".into(),
                kind: "Dishwasher".into(),
                brand: "Bosch".into(),
                vib: "SMV68TX06E".into(),
                enumber: "SMV68TX06E/74".into(),
                programs: vec![Program {
                    key: "Dishcare.Dishwasher.Program.Eco50".into(),
                    name: "Eco 50°".into(),
                }],
                commands: vec![],
                settings: vec!["BSH.Common.Setting.PowerState".into()],
                status: vec![],
                power_off: Some("Off".into()),
                read_at: 1,
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        let sec = Secrets {
            format: FORMAT,
            tokens: Some(Tokens {
                access: Secret::new("a"),
                refresh: Some(Secret::new("r")),
                expires_at: 5,
                scope: None,
            }),
            issued_at: 1,
        };
        save_secrets(&dir, &sec).unwrap();
        assert_eq!(load_secrets(&dir).unwrap(), sec);
        std::fs::write(dir.join(FILE), br#"{"format": 2}"#).unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
