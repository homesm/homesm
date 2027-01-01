//! What this module keeps in its data folder:
//!
//! - `devices.json` (format 1): each device's id, MAC address, address on
//!   the network, and what it could do when it was last seen.
//! - `secrets.json` (format 1, readable by this module's user only): for
//!   each device of the second generation and later protected by a
//!   password, Shelly's `ha1` hash of it for the device's realm; the
//!   password itself is never written. For each first-generation device
//!   with its restricted login on, the user name and password, which its
//!   basic authentication sends with every request.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::api::Profile;
use crate::gen1::{Basic, Gen1};
use crate::rpc::Secret;

pub const FILE: &str = "devices.json";
pub const SECRETS: &str = "secrets.json";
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
    /// A host name or IP address, with `:port` when not 80.
    pub host: String,
    #[serde(default)]
    pub profile: Profile,
    /// What a first-generation device needs beside its profile; none for
    /// the later generations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gen1: Option<Gen1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    #[serde(default)]
    pub devices: BTreeMap<String, Secret>,
    /// First-generation devices' logins.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub basic: BTreeMap<String, Basic>,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            devices: BTreeMap::new(),
            basic: BTreeMap::new(),
        }
    }
}

fn read<T: for<'de> Deserialize<'de> + Default>(
    dir: &Path,
    file: &str,
    format: impl Fn(&T) -> u32,
) -> Result<T, String> {
    let text = match std::fs::read_to_string(dir.join(file)) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(format!("{file}: {e}")),
    };
    let v: T = serde_json::from_str(&text).map_err(|e| format!("{file}: {e}"))?;
    let f = format(&v);
    if f != FORMAT {
        return Err(format!("{file} has format {f}; this module reads {FORMAT}"));
    }
    Ok(v)
}

/// Reads the devices; none when there is no file yet.
pub fn load(dir: &Path) -> Result<Store, String> {
    read(dir, FILE, |s: &Store| s.format)
}

/// Reads the secrets; none when there is no file yet.
pub fn load_secrets(dir: &Path) -> Result<Secrets, String> {
    read(dir, SECRETS, |s: &Secrets| s.format)
}

/// Writes the devices whole, through a temporary file and a rename.
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, false)
}

/// Writes the secrets whole, readable and writable by this module's user
/// only (mode 0600 on Unix).
pub fn save_secrets(dir: &Path, secrets: &Secrets) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, SECRETS, secrets, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Comp, CompKind};

    fn temp() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("homesm-shelly-store-{}", homesm_base::ids::random(8)))
    }

    #[test]
    fn a_store_round_trips() {
        let dir = temp();
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            devices: vec![Stored {
                id: "shelly_441793d69718".into(),
                mac: "441793d69718".into(),
                host: "192.168.1.70".into(),
                profile: Profile {
                    app: "Plus1PM".into(),
                    components: vec![Comp {
                        kind: CompKind::Switch,
                        id: 0,
                        label: None,
                        values: vec!["power".into()],
                        ct_range: None,
                    }],
                    ..Default::default()
                },
                gen1: None,
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        std::fs::write(dir.join(FILE), "{\"format\": 9}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 9"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn secrets_are_kept_for_this_user_only() {
        let dir = temp();
        assert_eq!(load_secrets(&dir).unwrap(), Secrets::default());
        let mut s = Secrets::default();
        s.devices.insert(
            "shelly_441793d69718".into(),
            Secret::new("shellyplus1pm-441793d69718", "the password"),
        );
        save_secrets(&dir, &s).unwrap();
        assert_eq!(load_secrets(&dir).unwrap(), s);
        let text = std::fs::read_to_string(dir.join(SECRETS)).unwrap();
        assert!(!text.contains("the password"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(SECRETS)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
