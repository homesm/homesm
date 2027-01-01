//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `accounts.json`: each account's maker, what is kept of it that is not
//!   secret (the region's address, a container's id), and its cars: VIN,
//!   the maker's id, maker and model, the features and values the car's
//!   part has. No names, no rooms.
//! - `secrets.json` (mode 0600): each account's tokens, keys and the
//!   person's own registration. Never logged.

use std::collections::BTreeMap;
use std::path::Path;

use homesm_oauth::Secret;
use homesm_oauth::files;
use homesm_oauth::oauth::Tokens;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

pub const FILE: &str = "accounts.json";
pub const SECRETS: &str = files::SECRETS;
pub const FORMAT: u32 = 1;

/// A car of an account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Car {
    /// Its id in HomeSM (`car_` and the start of the VIN's SHA-256).
    pub id: String,
    pub vin: String,
    /// The maker's own id of it, where it has one besides the VIN.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub maker_id: String,
    pub maker: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The vehicle features its part offers (`lock`, `charging` …).
    #[serde(default)]
    pub features: Vec<String>,
    /// The vehicle values its part has: those its maker gave.
    #[serde(default)]
    pub values: Vec<String>,
    /// What the maker's code keeps of the car.
    #[serde(default, skip_serializing_if = "Json::is_null")]
    pub extra: Json,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    /// `a_` and a random id.
    pub id: String,
    /// The maker (`tesla`).
    pub brand: String,
    #[serde(default, skip_serializing_if = "Json::is_null")]
    pub state: Json,
    #[serde(default)]
    pub cars: Vec<Car>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub accounts: Vec<Account>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            accounts: Vec::new(),
        }
    }
}

/// An account's secrets.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
    /// When the tokens were given, for the renewal's timer.
    #[serde(default)]
    pub issued_at: i64,
    /// The person's own registration, when HomeSM has none built in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<Secret>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<Secret>,
    /// Keys by VIN, and the like.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, Secret>,
}

impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Kept(…)")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    #[serde(default)]
    pub accounts: BTreeMap<String, Kept>,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            accounts: BTreeMap::new(),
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
    use serde_json::json;

    #[test]
    fn files_round_trip() {
        let dir = std::env::temp_dir().join(format!("homesm-cars-store-{}", homesm_base::ids::random(8)));
        let s = Store {
            format: FORMAT,
            accounts: vec![Account {
                id: "a_1".into(),
                brand: "tesla".into(),
                state: json!({"base": "https://fleet-api.prd.eu.vn.cloud.tesla.com"}),
                cars: vec![Car {
                    id: "car_1".into(),
                    vin: "5YJ3E1EA7KF317000".into(),
                    maker_id: "100021".into(),
                    maker: "Tesla".into(),
                    model: Some("Model 3".into()),
                    features: vec!["lock".into()],
                    values: vec!["charge_level".into()],
                    extra: json!({"signed": true}),
                }],
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        let mut sec = Secrets::default();
        sec.accounts.insert(
            "a_1".into(),
            Kept {
                tokens: Some(Tokens {
                    access: Secret::new("a"),
                    refresh: Some(Secret::new("r")),
                    expires_at: 5,
                    scope: None,
                }),
                issued_at: 1,
                client_id: Some("cid".into()),
                ..Kept::default()
            },
        );
        save_secrets(&dir, &sec).unwrap();
        assert_eq!(load_secrets(&dir).unwrap(), sec);
        assert_eq!(format!("{:?}", sec.accounts["a_1"]), "Kept(…)");
        std::fs::write(dir.join(FILE), br#"{"format": 2}"#).unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
