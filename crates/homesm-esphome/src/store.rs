//! The devices this module serves, kept in `devices.json` in its data
//! folder (format 1): each device's id, MAC address, address on the
//! network, its encryption key or API password, an alarm panel's code, and
//! what it said about itself when it was last seen, with the energy sensors
//! its meters read. The file holds keys, so on Unix it is readable by the
//! module's own user only (mode 0600).

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::map::Profile;

pub const FILE: &str = "devices.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub devices: Vec<Stored>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            devices: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub id: String,
    /// Twelve hexadecimal digits.
    pub mac: String,
    /// A host name or IP address, with `:port` when not 6053.
    pub host: String,
    /// The device's `api: encryption: key`, base64 as in its YAML.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The API password of an older device that has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// The code an alarm panel on the device asks for, given at set-up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alarm_code: Option<String>,
    #[serde(default)]
    pub profile: Profile,
}

/// Reads the store; an empty one when there is no file yet.
pub fn load(dir: &Path) -> Result<Store, String> {
    let path = dir.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(e) => return Err(format!("{FILE}: {e}")),
    };
    let store: Store = serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}"))?;
    if store.format != FORMAT {
        return Err(format!(
            "{FILE} has format {}; this module reads {FORMAT}",
            store.format
        ));
    }
    Ok(store)
}

/// Mode 0600 on Unix; nothing elsewhere.
pub fn restrict(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn a_store_round_trips_and_stays_private() {
        let dir = std::env::temp_dir().join(format!("homesm-esphome-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            devices: vec![Stored {
                id: "esphome_aabbcc000001".into(),
                mac: "aabbcc000001".into(),
                host: "192.168.1.70".into(),
                key: Some(crate::fake::KEY_BASE64.into()),
                password: None,
                alarm_code: Some("1234".into()),
                profile: Profile {
                    name: "test-node".into(),
                    meters: vec![(7, 0), (9, 2)],
                    ..Default::default()
                },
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
        assert!(!dir.join("devices.tmp").exists());
        std::fs::write(dir.join(FILE), "{\"format\": 9}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 9"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
