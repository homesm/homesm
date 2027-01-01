//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `bridges.json`: each paired bridge's id, its address, its model, and
//!   for an older bridge that signs its own certificate, that
//!   certificate's SHA-256.
//! - `secrets.json` (readable by this module's user only): each bridge's
//!   application key.
//!
//! Nothing else: the devices, rooms and scenes are read from the bridge at
//! each connection.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FILE: &str = "bridges.json";
pub const SECRETS: &str = "secrets.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub bridges: Vec<Stored>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            bridges: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    /// The bridge id: 16 hexadecimal digits, lower case.
    pub id: String,
    /// Its IP address, with `:port` when not 443.
    pub host: String,
    /// Its model (`BSB002`), as it reported it.
    #[serde(default)]
    pub model: String,
    /// SHA-256 of the certificate of a bridge that signs its own, as it was
    /// when the bridge was paired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
}

/// An application key: shown to nobody, never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AppKey(String);

impl AppKey {
    pub fn new(key: String) -> AppKey {
        AppKey(key)
    }
    /// The key itself, for the request header only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AppKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AppKey(…)")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    /// Application keys by bridge id.
    #[serde(default)]
    pub keys: BTreeMap<String, AppKey>,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            keys: BTreeMap::new(),
        }
    }
}

fn read<T: for<'de> Deserialize<'de>>(dir: &Path, file: &str) -> Result<Option<T>, String> {
    let text = match std::fs::read_to_string(dir.join(file)) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{file}: {e}")),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{file}: {e}"))
}

/// Reads the bridges; none when there is no file yet.
pub fn load(dir: &Path) -> Result<Store, String> {
    let store: Store = read(dir, FILE)?.unwrap_or_default();
    if store.format != FORMAT {
        return Err(format!(
            "{FILE} has format {}; this module reads {FORMAT}",
            store.format
        ));
    }
    Ok(store)
}

/// Reads the keys; none when there is no file yet.
pub fn load_secrets(dir: &Path) -> Result<Secrets, String> {
    let s: Secrets = read(dir, SECRETS)?.unwrap_or_default();
    if s.format != FORMAT {
        return Err(format!(
            "{SECRETS} has format {}; this module reads {FORMAT}",
            s.format
        ));
    }
    Ok(s)
}

pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, false)
}

/// Writes the keys whole, readable and writable by this module's user only
/// (mode 0600 on Unix).
pub fn save_secrets(dir: &Path, secrets: &Secrets) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, SECRETS, secrets, true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn the_files_round_trip_and_keys_stay_hidden() {
        let dir = std::env::temp_dir().join(format!("homesm-hue-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        assert_eq!(load_secrets(&dir).unwrap(), Secrets::default());
        let s = Store {
            format: FORMAT,
            bridges: vec![Stored {
                id: "001788fffe1a2b3c".into(),
                host: "192.168.1.20".into(),
                model: "BSB002".into(),
                pin: None,
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        let mut k = Secrets::default();
        k.keys
            .insert("001788fffe1a2b3c".into(), AppKey::new("abcdefSECRET".into()));
        save_secrets(&dir, &k).unwrap();
        assert_eq!(load_secrets(&dir).unwrap(), k);
        assert!(!format!("{k:?}").contains("SECRET"), "a key is never printed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(SECRETS)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join(FILE), "{\"format\": 9}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 9"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
