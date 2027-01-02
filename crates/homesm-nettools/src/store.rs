//! What this module keeps in its data folder: `devices.json` (format 1).
//! For each machine its id, its address and MAC address where given, where
//! its magic packet goes and what kind of device it is; for the speed test
//! how often it runs by itself and when it last ran. No names: the core
//! keeps those.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FILE: &str = "devices.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    pub id: String,
    /// An IP address or a host name, asked whether it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// `aa:bb:cc:dd:ee:ff`, woken with a magic packet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    /// Where the magic packet goes, `address:port`; the broadcast address
    /// and port 9 when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_to: Option<String>,
    /// Its kind: `computer`, `tv`, `router`, `printer` or `other`.
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeedTest {
    pub id: String,
    /// Hours between tests it runs by itself; 0 for none.
    pub every_hours: u32,
    /// When it last ran (ms since 1970), so that a restart keeps the rhythm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub machines: Vec<Machine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_test: Option<SpeedTest>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            machines: Vec::new(),
            speed_test: None,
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
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_store_round_trips() {
        let dir = std::env::temp_dir().join(format!("homesm-nettools-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            machines: vec![Machine {
                id: "machine_001132abcdef".into(),
                address: Some("192.168.1.20".into()),
                mac: Some("00:11:32:ab:cd:ef".into()),
                wake_to: None,
                kind: "computer".into(),
            }],
            speed_test: Some(SpeedTest {
                id: "speed_test".into(),
                every_hours: 6,
                last_run: Some(1_700_000_000_000),
            }),
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        std::fs::write(dir.join(FILE), "{\"format\": 2}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
