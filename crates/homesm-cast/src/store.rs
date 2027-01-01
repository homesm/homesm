//! The devices this module serves, kept in `devices.json` in its data
//! folder (format 1): each device's Cast id and what it was when last seen
//! (its own name, model, address and capability bits).

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::found::Found;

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
    /// The Cast id: 32 hexadecimal digits.
    pub uuid: String,
    /// The name the device carries.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub model: String,
    /// Its IPv4 address and Cast port.
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca: Option<u32>,
}

impl Stored {
    pub fn id(&self) -> String {
        format!("cast_{}", self.uuid)
    }
}

impl From<&Found> for Stored {
    fn from(f: &Found) -> Stored {
        Stored {
            uuid: f.uuid.clone(),
            name: f.name.clone(),
            model: f.model.clone(),
            host: f.host.to_string(),
            port: f.port,
            ca: f.ca,
        }
    }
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

/// Writes the store whole, through a temporary file and a rename.
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, false)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn a_store_round_trips() {
        let dir = std::env::temp_dir().join(format!("homesm-cast-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            devices: vec![Stored {
                uuid: "8d4d1e1b6b7a4f1d8b7d1a0bcd123456".into(),
                name: "Living Room TV".into(),
                model: "Chromecast".into(),
                host: "192.168.1.40".into(),
                port: 8009,
                ca: Some(4101),
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        assert_eq!(s.devices[0].id(), "cast_8d4d1e1b6b7a4f1d8b7d1a0bcd123456");
        std::fs::write(dir.join(FILE), "{\"format\": 9}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 9"));
        std::fs::write(dir.join(FILE), "{\"format\": 1, \"devices\": [{\"uuid\": 1}]}").unwrap();
        assert!(load(&dir).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
