//! The devices this module serves, kept in `devices.json` in its data
//! folder (format 1): each device's id and what it was when last seen.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::profile::Profile;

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

/// Writes the store whole, through a temporary file and a rename.
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Family;

    #[test]
    fn a_store_round_trips() {
        let dir = std::env::temp_dir().join(format!("homesm-upnp-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            devices: vec![Stored {
                id: "upnp_abc".into(),
                profile: Profile {
                    family: Family::Router,
                    udn: "uuid:abc".into(),
                    location: "http://10.0.0.1:5000/rootDesc.xml".into(),
                    name: "Router".into(),
                    maker: String::new(),
                    model: String::new(),
                    model_id: String::new(),
                    software: String::new(),
                    hardware: String::new(),
                    mac: String::new(),
                    transport: None,
                    rendering: None,
                    groups: None,
                    volume: None,
                    missing: Vec::new(),
                    connections: Vec::new(),
                    counters: None,
                    directory: None,
                    receiver: None,
                },
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        std::fs::write(dir.join(FILE), "{\"format\": 9}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 9"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
