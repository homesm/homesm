//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename (`homesm_oauth::files`):
//!
//! - `secrets.json` (readable and writable by this module's user only,
//!   mode 0600): the sign-in's tokens, the installed app SmartThings made
//!   for it, and the location (the SmartThings home) chosen.
//! - `devices.json`: for each device what SmartThings said it is (its maker,
//!   model, category and components with their capabilities), and the event
//!   subscription in use. No names, no rooms.

use std::path::Path;

use homesm_oauth::files::{self, SECRETS};
use homesm_oauth::oauth::Tokens;
use serde::{Deserialize, Serialize};

pub const FILE: &str = "devices.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
    /// When the access token was given, for when to renew it.
    #[serde(default)]
    pub issued_at: i64,
    /// The installed app SmartThings made for this sign-in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub installed_app: String,
    /// The SmartThings location (home) chosen.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub location: String,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            tokens: None,
            issued_at: 0,
            installed_app: String::new(),
            location: String::new(),
        }
    }
}

/// One component of a device: SmartThings' unit of a device's
/// capabilities (`main`, `switch1`, a fridge's `freezer`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub id: String,
    /// The label the device itself gives the component, where it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub capabilities: Vec<String>,
    /// The maker's category of the component (`Light`, `Washer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

/// What SmartThings said a device is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Known {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// SmartThings' kind of integration (`ZIGBEE`, `OCF`, `VIPER`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integration: Option<String>,
    pub components: Vec<Component>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub devices: Vec<Known>,
    /// The event subscription made last, deleted before a new one is made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<String>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            devices: Vec::new(),
            subscription: None,
        }
    }
}

fn check(format: u32, name: &str) -> Result<(), String> {
    if format == FORMAT {
        Ok(())
    } else {
        Err(format!(
            "{name} has format {format}, which this module does not read"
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
        let dir = std::env::temp_dir().join(format!("homesm-st-store-{}", homesm_base::ids::random(8)));
        let mut s = Store::default();
        s.devices.push(Known {
            id: "d1".into(),
            maker: Some("Samsung".into()),
            model: None,
            model_id: None,
            integration: Some("ZIGBEE".into()),
            components: vec![Component {
                id: "main".into(),
                label: None,
                capabilities: vec!["switch".into()],
                category: Some("Light".into()),
            }],
        });
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        let sec = Secrets {
            tokens: Some(Tokens {
                access: Secret::new("a"),
                refresh: Some(Secret::new("r")),
                expires_at: 5,
                scope: None,
            }),
            installed_app: "ia".into(),
            location: "loc".into(),
            ..Secrets::default()
        };
        save_secrets(&dir, &sec).unwrap();
        assert_eq!(load_secrets(&dir).unwrap(), sec);
        std::fs::write(dir.join(FILE), br#"{"format": 9}"#).unwrap();
        assert!(load(&dir).unwrap_err().contains("format 9"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
