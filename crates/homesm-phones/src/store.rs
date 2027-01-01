//! What this module keeps in its data folder: `phones.json` (format 1), the
//! phones a person added, each by its id and MAC with the addresses it last
//! answered at, and the leave delay the person set. It keeps no name, room
//! or right, and no presence (a restart moves nobody).

use std::io;
use std::net::IpAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::tracker::GONE_DEFAULT_MINUTES;

pub const FILE: &str = "phones.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    /// `phone_<mac>`.
    pub id: String,
    /// The per-network MAC, twelve lowercase hexadecimal digits.
    pub mac: String,
    /// The addresses it last answered at, newest first.
    #[serde(default)]
    pub ips: Vec<IpAddr>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    /// How long without an answer before a phone counts as gone, in minutes.
    #[serde(default = "default_gone")]
    pub gone_minutes: u64,
    #[serde(default)]
    pub phones: Vec<Stored>,
}

fn default_gone() -> u64 {
    GONE_DEFAULT_MINUTES
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            gone_minutes: GONE_DEFAULT_MINUTES,
            phones: Vec::new(),
        }
    }
}

/// Reads the file; an empty store when there is none yet. An error leaves
/// the file untouched, and the module runs without phones (health degraded).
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
    use std::net::Ipv4Addr;

    #[test]
    fn a_store_round_trips_and_an_old_format_is_refused() {
        let dir = std::env::temp_dir().join(format!("homesm-phones-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            gone_minutes: 15,
            phones: vec![Stored {
                id: "phone_a66212345601".into(),
                mac: "a66212345601".into(),
                ips: vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 69))],
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        std::fs::write(dir.join(FILE), "{\"format\": 2}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        std::fs::write(dir.join(FILE), "not json").unwrap();
        assert!(load(&dir).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
