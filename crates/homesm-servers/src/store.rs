//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `servers.json`: each server's id, what it is (a Synology NAS, a NUT
//!   server, AdGuard Home), its address, whether it is reached over TLS with
//!   the SHA-256 of its certificate, the UPSes followed on a NUT server, and
//!   what each was when last read (model, version, volumes and disks, which
//!   values a UPS reports), so that it is described the same while it cannot
//!   be reached.
//! - `secrets.json` (readable by this module's user only): each server's
//!   user name and password. They are never logged, and serve no other
//!   server.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FILE: &str = "servers.json";
pub const SECRETS: &str = "secrets.json";
pub const FORMAT: u32 = 1;

/// What a server is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A Synology NAS, over the DSM Web API.
    Synology,
    /// A Network UPS Tools server (`upsd`) and the UPSes it serves.
    Nut,
    /// AdGuard Home, over its REST API.
    Adguard,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Synology => "Synology NAS",
            Kind::Nut => "NUT server",
            Kind::Adguard => "AdGuard Home",
        }
    }
}

/// A volume of a NAS, as it was when last read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Volume {
    /// DSM's own id: `volume_1`.
    pub id: String,
    pub part: String,
    pub label: String,
}

/// A disk of a NAS, as it was when last read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Disk {
    /// DSM's own id: `sata1`.
    pub id: String,
    pub part: String,
    pub label: String,
    /// It reports its temperature.
    #[serde(default)]
    pub temperature: bool,
}

/// What a NAS or AdGuard Home was when last read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub serial: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    /// A NAS reports its temperature.
    #[serde(default)]
    pub temperature: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<Volume>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<Disk>,
}

/// What a UPS reports, so that it is described the same while it cannot
/// be read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsSeen {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub maker: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub serial: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub firmware: String,
    #[serde(default)]
    pub runtime: bool,
    #[serde(default)]
    pub load: bool,
    #[serde(default)]
    pub charge: bool,
    #[serde(default)]
    pub battery_voltage: bool,
    /// It tells its power (`ups.realpower`, or its load and nominal power).
    #[serde(default)]
    pub power: bool,
    #[serde(default)]
    pub input_voltage: bool,
}

/// A UPS followed on a NUT server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ups {
    /// Its name on the server (`LIST UPS`).
    pub name: String,
    /// Its device id here.
    pub device: String,
    /// The description the server gives it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub seen: UpsSeen,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub id: String,
    pub kind: Kind,
    /// A host name or an address.
    pub host: String,
    pub port: u16,
    /// Reached over TLS: the SHA-256 of the certificate it showed when it
    /// was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    /// The UPSes followed on a NUT server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ups: Vec<Ups>,
    #[serde(default)]
    pub seen: Seen,
}

impl Server {
    /// The device ids this server reports.
    pub fn devices(&self) -> Vec<String> {
        match self.kind {
            Kind::Nut => self.ups.iter().map(|u| u.device.clone()).collect(),
            _ => vec![self.id.clone()],
        }
    }

    /// `host:port`, an IPv6 address in brackets.
    pub fn address(&self) -> String {
        homesm_modkit::local::Target::plain(self.host.clone(), self.port).authority()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub servers: Vec<Server>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            servers: Vec::new(),
        }
    }
}

/// A server's account.
#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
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

/// Reads the servers and their accounts; none when there are no files yet.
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

/// Writes the accounts whole, readable and writable by this module's user
/// only (mode 0600 on Unix).
pub fn save_secrets(dir: &Path, secrets: &Secrets) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, SECRETS, secrets, true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_store_round_trips() {
        let dir = std::env::temp_dir().join(format!("homesm-servers-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), (Store::default(), Secrets::default()));
        let s = Store {
            format: FORMAT,
            servers: vec![
                Server {
                    id: "nas_2150abc".into(),
                    kind: Kind::Synology,
                    host: "192.168.1.20".into(),
                    port: 5001,
                    pin: Some("ab".repeat(32)),
                    ups: Vec::new(),
                    seen: Seen {
                        model: "DS920+".into(),
                        volumes: vec![Volume {
                            id: "volume_1".into(),
                            part: "volume_1".into(),
                            label: "Volume 1".into(),
                        }],
                        ..Seen::default()
                    },
                },
                Server {
                    id: "nut_abc".into(),
                    kind: Kind::Nut,
                    host: "fd00::5".into(),
                    port: 3493,
                    pin: None,
                    ups: vec![Ups {
                        name: "ups".into(),
                        device: "ups_abc".into(),
                        description: String::new(),
                        seen: UpsSeen::default(),
                    }],
                    seen: Seen::default(),
                },
            ],
        };
        let mut secrets = Secrets::default();
        secrets.logins.insert(
            "nas_2150abc".into(),
            Login {
                user: "homesm".into(),
                password: "secret".into(),
            },
        );
        save(&dir, &s).unwrap();
        save_secrets(&dir, &secrets).unwrap();
        assert_eq!(load(&dir).unwrap(), (s.clone(), secrets.clone()));
        assert_eq!(s.servers[1].address(), "[fd00::5]:3493");
        assert_eq!(s.servers[1].devices(), ["ups_abc"]);
        assert!(!format!("{:?}", secrets).contains("secret"));
        std::fs::write(dir.join(FILE), "{\"format\": 3}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 3"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
