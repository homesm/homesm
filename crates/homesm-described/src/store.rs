//! What the module keeps in its data folder: `devices.json`, the devices a
//! person added (their description and settings, never a name or a room)
//! and the MQTT broker. Written whole, through a temporary file, at every
//! change.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const FILE: &str = "devices.json";

/// The MQTT broker every MQTT device is reached through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Broker {
    /// HomeSM's own broker (mqttsm) on this machine, reached on its socket
    /// with no password; `host` and `port` are then unused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub home: bool,
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
}

/// A device a person added: its stable id, its description and what was
/// entered for the description's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configured {
    pub id: String,
    pub description: String,
    pub settings: BTreeMap<String, Value>,
    /// Over HTTPS to an address the person entered: the SHA-256 of the
    /// certificate the device showed when it was added, or when the person
    /// last accepted a new one (64 lower-case hexadecimal digits). Only
    /// that certificate is accepted from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_sha256: Option<String>,
    /// Added from a device found on the network: the name it announced
    /// there (mDNS), by which Reconnect looks for it when it does not
    /// answer. Nothing else of what was found is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mdns_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broker: Option<Broker>,
    #[serde(default)]
    pub devices: Vec<Configured>,
}

impl Store {
    /// Reads the file; a missing file is an empty store. A file that cannot
    /// be read is kept as `devices.json.broken` and the store starts empty,
    /// with the reason.
    pub fn load(dir: &Path) -> (Store, Option<String>) {
        let path = dir.join(FILE);
        let empty = Store {
            format: 1,
            ..Default::default()
        };
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (empty, None),
            Err(e) => return (empty, Some(format!("{FILE} could not be read: {e}"))),
        };
        match serde_json::from_slice::<Store>(&bytes) {
            Ok(s) if s.format == 1 => (s, None),
            Ok(s) => (empty, Some(format!("{FILE} is format {}, not 1", s.format))),
            Err(e) => {
                let _ = std::fs::rename(&path, dir.join(format!("{FILE}.broken")));
                (
                    empty,
                    Some(format!(
                        "{FILE} could not be read ({e}); it was kept as {FILE}.broken"
                    )),
                )
            }
        }
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let mut text = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        text.push(b'\n');
        // It may hold a broker password and device passwords.
        homesm_modkit::files::write_private(dir, FILE, &text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads() {
        let dir = std::env::temp_dir().join(format!("described-store-{}", homesm_base::ids::random(8)));
        let (empty, problem) = Store::load(&dir);
        assert!(empty.devices.is_empty() && problem.is_none());
        let mut s = empty;
        s.broker = Some(Broker {
            home: false,
            host: "10.0.0.2".into(),
            port: 1883,
            user: String::new(),
            password: String::new(),
        });
        s.devices.push(Configured {
            id: "dev_x".into(),
            description: "tasmota.plug_with_energy_http".into(),
            settings: [("host".to_string(), Value::from("plug.local"))].into(),
            tls_sha256: Some("ab".repeat(32)),
            mdns_name: Some("plug-kitchen".into()),
        });
        s.save(&dir).unwrap();
        assert_eq!(Store::load(&dir).0, s);
        std::fs::write(dir.join(FILE), "{not json").unwrap();
        let (again, problem) = Store::load(&dir);
        assert!(again.devices.is_empty());
        assert!(problem.unwrap().contains("broken"));
        assert!(dir.join("devices.json.broken").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
