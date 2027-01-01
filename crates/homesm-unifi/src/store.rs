//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `consoles.json`: each console's address and port, whether it is a
//!   UniFi OS console or a Network application of its own, the SHA-256 of
//!   the certificate it showed when added, its site, its own name, whether
//!   it runs Protect, how long a followed client may go unseen before it
//!   counts as away, the clients followed (their MAC address and the name
//!   the console gives them), the devices removed in HomeSM (not reported
//!   again), and its devices as last described, so that they are described
//!   the same while the console cannot be reached.
//! - `secrets.json` (readable by this module's user only): each console's
//!   user name and password. They are never logged, and serve no other
//!   console.
//!
//! Who is present, what a camera saw and every value are not kept.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use homesm_protocol::Device;
use serde::{Deserialize, Serialize};

pub const FILE: &str = "consoles.json";
pub const SECRETS: &str = "secrets.json";
pub const FORMAT: u32 = 1;

/// A client the person follows, by its MAC address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Followed {
    /// `aa:bb:cc:dd:ee:ff`.
    pub mac: String,
    /// The console's name for it when it was followed.
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Console {
    /// The module's own id for it (`c` and 10 random characters); a console
    /// is no device.
    pub id: String,
    /// The address it was added with: an IP address or a name.
    pub host: String,
    pub port: u16,
    /// A UniFi OS console (Network and Protect under `/proxy/…`), or a
    /// Network application of its own (on 8443, without Protect).
    pub os: bool,
    /// The SHA-256 of the certificate it showed when it was added.
    pub pin: String,
    /// The Network application's site, `default` unless it has others.
    pub site: String,
    /// Its own name.
    #[serde(default)]
    pub name: String,
    /// It runs UniFi Protect.
    #[serde(default)]
    pub protect: bool,
    /// How long a followed client may go unseen before it counts as away.
    pub away_after_s: u64,
    #[serde(default)]
    pub followed: Vec<Followed>,
    /// Devices removed in HomeSM: not reported again until the console is
    /// added again.
    #[serde(default)]
    pub removed: Vec<String>,
    /// Its devices as last described.
    #[serde(default)]
    pub known: Vec<Device>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub consoles: Vec<Console>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            consoles: Vec::new(),
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Login {
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    #[serde(default)]
    pub logins: BTreeMap<String, Login>,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            logins: BTreeMap::new(),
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

/// Reads the consoles and their logins; none when there are no files yet.
pub fn load(dir: &Path) -> Result<(Store, Secrets), String> {
    let store: Store = read(dir, FILE)?.unwrap_or_default();
    let secrets: Secrets = read(dir, SECRETS)?.unwrap_or_default();
    for (f, n) in [(FILE, store.format), (SECRETS, secrets.format)] {
        if n != FORMAT {
            return Err(format!("{f} has format {n}; this module reads {FORMAT}"));
        }
    }
    Ok((store, secrets))
}

pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, false)
}

/// Writes the logins whole, readable and writable by this module's user
/// only (mode 0600 on Unix).
pub fn save_secrets(dir: &Path, secrets: &Secrets) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, SECRETS, secrets, true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn consoles_and_logins_round_trip() {
        let dir = std::env::temp_dir().join(format!("homesm-unifi-store-{}", homesm_base::ids::random(8)));
        let (s, l) = load(&dir).unwrap();
        assert_eq!(s, Store::default());
        assert_eq!(l, Secrets::default());
        let store = Store {
            format: FORMAT,
            consoles: vec![Console {
                id: "cabcdefghij".into(),
                host: "192.168.1.1".into(),
                port: 443,
                os: true,
                pin: "ab".repeat(32),
                site: "default".into(),
                name: "Dream Machine".into(),
                protect: true,
                away_after_s: 300,
                followed: vec![Followed {
                    mac: "aa:bb:cc:dd:ee:ff".into(),
                    name: "Amy's phone".into(),
                }],
                removed: vec!["unifi_000000000001".into()],
                known: Vec::new(),
            }],
        };
        save(&dir, &store).unwrap();
        let mut secrets = Secrets::default();
        secrets.logins.insert(
            "cabcdefghij".into(),
            Login {
                user: "homesm".into(),
                password: "secret".into(),
            },
        );
        save_secrets(&dir, &secrets).unwrap();
        let (s, l) = load(&dir).unwrap();
        assert_eq!(s, store);
        assert_eq!(l, secrets);
        assert!(
            !format!("{:?}", l).contains("secret"),
            "a password is never shown"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(SECRETS)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join(FILE), "{\"format\": 2}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
