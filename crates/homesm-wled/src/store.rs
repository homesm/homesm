//! The lights this module serves, kept in `lights.json` in its data folder
//! (format 1): each light's id, MAC address, address on the network, and
//! what it could do when it was last seen.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::api::Profile;

pub const FILE: &str = "lights.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub lights: Vec<Stored>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            lights: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub id: String,
    /// Twelve hexadecimal digits.
    pub mac: String,
    /// A host name or IP address, with `:port` when not 80.
    pub host: String,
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

/// Writes the store whole, through a temporary file and a rename.
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_round_trips() {
        let dir = std::env::temp_dir().join(format!("homesm-wled-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            lights: vec![Stored {
                id: "wled_a842e3c3a1b2".into(),
                mac: "a842e3c3a1b2".into(),
                host: "192.168.1.60".into(),
                profile: Profile {
                    name: "Bedroom strip".into(),
                    rgb: true,
                    ..Default::default()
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
