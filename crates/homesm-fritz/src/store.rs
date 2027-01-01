//! What this module keeps in its data folder: `boxes.json` (format 1),
//! readable by this module's user only, as it holds passwords: each box's
//! id, address and ports, the FRITZ!Box user and password it signs in with,
//! what the box was when last read, the hosts followed as presence, and the
//! smart home devices it listed or that were removed; and how long a followed host may be
//! unseen before it is away.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model::{Dect, Profile};

pub const FILE: &str = "boxes.json";
pub const FORMAT: u32 = 1;
/// A followed host is away this many minutes after the box last saw it
/// (1–30).
pub const AWAY_DEFAULT_MINUTES: u64 = 5;

/// A host followed as presence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Followed {
    /// Twelve lower-case hexadecimal digits.
    pub mac: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub id: String,
    /// The box's serial number, as DeviceInfo gives it.
    pub serial: String,
    /// A host name or an IP address.
    pub host: String,
    /// Its web interface's port, where AHA-HTTP answers (80).
    pub web_port: u16,
    /// TR-064's port (49000).
    pub tr064_port: u16,
    pub user: String,
    pub password: String,
    #[serde(default)]
    pub profile: Profile,
    #[serde(default)]
    pub hosts: Vec<Followed>,
    #[serde(default)]
    pub dect: Vec<Dect>,
    /// Smart home devices removed from HomeSM, by AIN: not reported again
    /// until the box is added again.
    #[serde(default)]
    pub ignored: Vec<String>,
}

impl std::fmt::Debug for Stored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stored")
            .field("id", &self.id)
            .field("host", &self.host)
            .field("user", &self.user)
            .field("hosts", &self.hosts.len())
            .field("dect", &self.dect.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default = "away_default")]
    pub away_minutes: u64,
    #[serde(default)]
    pub boxes: Vec<Stored>,
}

fn away_default() -> u64 {
    AWAY_DEFAULT_MINUTES
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            away_minutes: AWAY_DEFAULT_MINUTES,
            boxes: Vec::new(),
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
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_store_round_trips_for_this_user_only() {
        let dir = std::env::temp_dir().join(format!("homesm-fritz-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            away_minutes: 10,
            boxes: vec![Stored {
                id: "fritz_box_1ced6f123411".into(),
                serial: "1CED6F123411".into(),
                host: "fritz.box".into(),
                web_port: 80,
                tr064_port: 49000,
                user: "homesm".into(),
                password: "box secret".into(),
                profile: Profile::default(),
                hosts: vec![Followed {
                    mac: "aabbcc001122".into(),
                    name: "phone".into(),
                }],
                dect: Vec::new(),
                ignored: vec!["08761 0114116".into()],
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        assert!(!format!("{:?}", s.boxes[0]).contains("box secret"));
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
