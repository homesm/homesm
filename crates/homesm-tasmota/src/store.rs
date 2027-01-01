//! What this module keeps in its data folder: `devices.json` (format 1),
//! readable by this module's user only, as it holds passwords: the MQTT
//! broker when one is set (address, port, user name, password), and each
//! device's id, MAC address, address, web password and what it could do
//! when it was last seen.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::api::Profile;

pub const FILE: &str = "devices.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Broker {
    /// HomeSM's own broker (mqttsm) on this machine, reached on its socket
    /// with no password; devices use it when their MQTT host is this
    /// machine's address. `host` and `port` are then unused.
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
    /// Twelve hexadecimal digits.
    pub mac: String,
    /// A host name or IP address, with `:port` when not 80.
    pub host: String,
    /// The device's web password, sent with each request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default)]
    pub profile: Profile,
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
        let dir = std::env::temp_dir().join(format!("homesm-tasmota-store-{}", homesm_base::ids::random(8)));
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
                id: "tasmota_cc50e31bba5c".into(),
                mac: "cc50e31bba5c".into(),
                host: "192.168.1.40".into(),
                password: Some("web-secret".into()),
                profile: Profile::default(),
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
