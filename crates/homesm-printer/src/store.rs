//! What this module keeps in its data folder: `devices.json` (format 1),
//! each printer's id, address, resource path, whether it is reached over
//! TLS with the SHA-256 of its certificate, its SNMP community when it is
//! not `public`, and what it was when last read.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::api::Profile;

pub const FILE: &str = "devices.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub id: String,
    /// `host` or `host:port`, port 631 when left out.
    pub host: String,
    /// The resource path without its leading `/`: `ipp/print`.
    pub path: String,
    /// Reached over IPPS: the SHA-256 of the certificate it showed when it
    /// was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    /// The SNMP community it is asked with, when it is not `public`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub community: Option<String>,
    #[serde(default)]
    pub profile: Profile,
}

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

/// Writes the file whole, through a temporary file and a rename.
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_round_trips() {
        let dir = std::env::temp_dir().join(format!("homesm-printer-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            devices: vec![Stored {
                id: "printer_4509a3207ab24c5c8f8a6c2b8e7d1f30".into(),
                host: "192.168.1.30".into(),
                path: "ipp/print".into(),
                pin: Some("ab".repeat(32)),
                community: Some("office".into()),
                profile: Profile::default(),
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        std::fs::write(dir.join(FILE), "{\"format\": 3}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 3"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
