//! What this module keeps in its data folder: `devices.json` (format 1),
//! readable by this module's user only, as it may hold a broker's password:
//! the MQTT broker when one is set, and each device added, with where it
//! is (its bridge's base topic, its IEEE address and its name there, or the
//! key of a device announced in Home Assistant's format) and its plan (its
//! parts and how each value is read and set), so that it goes on working
//! while its bridge's list or its configs are missing.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::z2m::Plan;

pub const FILE: &str = "devices.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Broker {
    /// HomeSM's own broker (mqttsm) on this machine, reached on its socket
    /// with no password; `host` and `port` are then unused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub home: bool,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub id: String,
    /// The bridge's base topic, `zigbee2mqtt` unless set otherwise there.
    pub base: String,
    /// `0x` and 16 hexadecimal digits.
    pub ieee: String,
    /// Its name at the bridge, which its topics are made of; followed when
    /// it is renamed there.
    pub name: String,
    #[serde(default)]
    pub maker: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub plan: Plan,
    /// A device announced in Home Assistant's format: its device's key
    /// (the first of its identifiers) and its plan. `base` is then the
    /// discovery prefix and `ieee` empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ha: Option<crate::ha::HaPlan>,
}

impl Stored {
    pub fn state_topic(&self) -> String {
        format!("{}/{}", self.base, self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broker: Option<Broker>,
    #[serde(default)]
    pub devices: Vec<Stored>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            broker: None,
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

/// Writes the file whole, through a temporary file, readable and writable
/// by this module's user only (mode 0600 on Unix).
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_round_trips_for_this_user_only() {
        let dir = std::env::temp_dir().join(format!("homesm-mqttdev-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            broker: Some(Broker {
                home: false,
                host: "192.168.1.10".into(),
                port: 1883,
                user: "homesm".into(),
                password: "broker-secret".into(),
            }),
            devices: vec![Stored {
                id: "zigbee_00158d0001a2b3c4".into(),
                base: "zigbee2mqtt".into(),
                ieee: "0x00158d0001a2b3c4".into(),
                name: "Hall sensor".into(),
                maker: "Aqara".into(),
                model: "Temperature and humidity sensor".into(),
                model_id: "WSDCGQ11LM".into(),
                plan: Plan::default(),
                key: String::new(),
                ha: None,
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join(FILE), "{\"format\": 2}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
