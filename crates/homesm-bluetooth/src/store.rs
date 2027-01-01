//! `bluetooth.json` in the module's data folder: the devices a person added,
//! with their keys. Written whole and renamed into place, readable by the
//! module's user only.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::decode::Family;

pub const FILE: &str = "bluetooth.json";
const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    pub devices: Vec<Saved>,
    /// The ESPHome Bluetooth proxies a person added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proxies: Vec<SavedProxy>,
    /// The SMHUB's own proxy, when the person changed how it is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_proxy: Option<HubProxy>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            devices: Vec::new(),
            proxies: Vec::new(),
            hub_proxy: None,
        }
    }
}

/// One added device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    pub id: String,
    pub family: Family,
    /// The address it is heard from (`a4:c1:38:12:34:56`); none for an
    /// iBeacon tag, which is known by its identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// An iBeacon's `<uuid>:<major>:<minor>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beacon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The key of an encrypted device, 32 hexadecimal characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// It reports only when something happens.
    #[serde(default)]
    pub on_event: bool,
    /// What it was heard to report: part, capability, values.
    #[serde(default)]
    pub reports: Vec<(String, String, String)>,
}

/// An ESPHome Bluetooth proxy a person added.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedProxy {
    /// `px_` and its MAC address as 12 hexadecimal digits.
    pub id: String,
    /// `host:port`.
    pub address: String,
    /// Its API encryption key, as ESPHome writes it (44 characters of
    /// base64); none for a proxy without encryption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Its node name, as it gave it when added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// How the SMHUB's own proxy is used, once the person changed it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubProxy {
    /// The person turned listening through it off.
    #[serde(default)]
    pub off: bool,
    /// The key set on the hub's ESPHome page, when it is not the factory key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

pub fn load(dir: &Path) -> Result<Store, String> {
    let path = dir.join(FILE);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let s: Store =
                serde_json::from_slice(&bytes).map_err(|e| format!("{FILE} cannot be read: {e}"))?;
            if s.format != FORMAT {
                return Err(format!(
                    "{FILE} has format {}, this module reads {FORMAT}",
                    s.format
                ));
            }
            Ok(s)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(format!("{FILE} cannot be read: {e}")),
    }
}

pub fn save(dir: &Path, store: &Store) -> std::io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = std::env::temp_dir().join(format!("homesm-bt-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: 1,
            devices: vec![Saved {
                id: "bt_a4c138123456".into(),
                family: Family::Xiaomi,
                address: Some("a4:c1:38:12:34:56".into()),
                beacon: None,
                model: Some("LYWSD03MMC".into()),
                key: Some("b2d46f0b4ed6c1b7ad38ec8bf5ac07f4".into()),
                on_event: false,
                reports: vec![(
                    "main".into(),
                    "temperature_measurement".into(),
                    "temperature".into(),
                )],
            }],
            proxies: vec![SavedProxy {
                id: "px_aabbcc000001".into(),
                address: "192.168.1.40:6053".into(),
                key: Some("AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=".into()),
                name: Some("hall-proxy".into()),
            }],
            hub_proxy: Some(HubProxy { off: true, key: None }),
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        std::fs::write(dir.join(FILE), b"{\"format\": 9, \"devices\": []}").unwrap();
        assert!(load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
