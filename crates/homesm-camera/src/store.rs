//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `cameras.json`: each camera's id, family, address and how it is
//!   reached, and what it was and could do when last seen (maker, model,
//!   versions, MAC address and serial number, its detections, spotlight,
//!   siren and doorbell, its stream addresses), so that it is described the
//!   same while it cannot be reached.
//! - `secrets.json` (readable by this module's user only): each camera's
//!   user name and password, and the picture address of a camera added by
//!   it (its query may carry a password). They are never logged, and serve
//!   no other camera.
//!
//! What a camera detects is not kept.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::onvif::Detection;

pub const FILE: &str = "cameras.json";
pub const SECRETS: &str = "secrets.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    /// Reolink's HTTP API, and its events through ONVIF.
    Reolink,
    /// Any ONVIF Profile S or T camera.
    Onvif,
    /// Any camera added by the address of its still picture or of its
    /// video stream (`address.rs`).
    Url,
}

impl Family {
    pub fn prefix(self) -> &'static str {
        match self {
            Family::Reolink => "reolink",
            Family::Onvif => "onvif",
            Family::Url => "url",
        }
    }
}

/// What a camera was and could do when last seen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    /// The name the camera itself carries (set in its own app), if any.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub maker: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hardware: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub software: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub serial: String,
    #[serde(default)]
    pub detects: Vec<Detection>,
    #[serde(default)]
    pub spotlight: bool,
    #[serde(default)]
    pub siren: bool,
    #[serde(default)]
    pub doorbell: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub small_stream: Option<String>,
    /// Why the camera cannot send its events, when it cannot: ONVIF is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_events: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    pub id: String,
    pub family: Family,
    /// The address it was added with: an IPv4 address or a name.
    pub host: String,
    /// Reolink: the API's scheme and port, and the SHA-256 of the
    /// certificate it showed when added (HTTPS).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<Api>,
    /// The ONVIF device service's port and path; none for a camera added
    /// by its picture or stream address.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub onvif_port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub onvif_path: String,
    /// A camera added by its picture address: how that address is reached.
    /// The address itself is in `secrets.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
    pub seen: Seen,
}

fn is_zero(n: &u16) -> bool {
    *n == 0
}

/// How the picture address of a camera added by it is reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Picture {
    /// Over HTTPS.
    pub https: bool,
    /// Its certificate is checked against this machine's root certificates
    /// and the address's name; otherwise the camera's own is pinned.
    #[serde(default)]
    pub checked: bool,
    /// The SHA-256 of the certificate it showed when it was added, for an
    /// HTTPS address whose certificate is not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Api {
    pub https: bool,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub cameras: Vec<Camera>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            cameras: Vec::new(),
        }
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Login {
    /// Empty for a camera added by its address that asks for no login.
    pub user: String,
    pub password: String,
    /// A camera added by its picture address: that address, kept here as
    /// its query may carry a password (`?pwd=…`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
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

/// Reads the cameras and their logins; none when there are no files yet.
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

/// A MAC address as `aa:bb:cc:dd:ee:ff`, from any common spelling.
pub fn mac(s: &str) -> Option<String> {
    let hex: String = s.chars().filter(char::is_ascii_hexdigit).collect();
    if hex.len() != 12 || s.len() > 17 {
        return None;
    }
    let hex = hex.to_ascii_lowercase();
    if hex == "000000000000" {
        return None;
    }
    Some(
        (0..6)
            .map(|i| &hex[i * 2..i * 2 + 2])
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// A camera's id: the family's prefix and its MAC address, else its serial
/// number, else its endpoint reference, as the protocol allows ids.
pub fn camera_id(family: Family, mac: Option<&str>, serial: &str, other: &str) -> Option<String> {
    let clean = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
            .take(48)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let body = match mac {
        Some(m) => m.replace(':', ""),
        None if !clean(serial).is_empty() => clean(serial),
        None => clean(other.trim_start_matches("urn:uuid:")),
    };
    (!body.is_empty()).then(|| format!("{}_{body}", family.prefix()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macs_and_ids() {
        assert_eq!(mac("EC-71-DB-12-34-56").as_deref(), Some("ec:71:db:12:34:56"));
        assert_eq!(mac("ec71db123456").as_deref(), Some("ec:71:db:12:34:56"));
        assert_eq!(mac("00:00:00:00:00:00"), None);
        assert_eq!(mac("x"), None);
        assert_eq!(
            camera_id(Family::Reolink, Some("ec:71:db:12:34:56"), "x", "").as_deref(),
            Some("reolink_ec71db123456")
        );
        assert_eq!(
            camera_id(Family::Onvif, None, "DS-2CD2043G2-I 2021/AB", "").as_deref(),
            Some("onvif_ds-2cd2043g2-i2021ab")
        );
        assert_eq!(
            camera_id(Family::Onvif, None, "", "urn:uuid:2419d68a-2dd2").as_deref(),
            Some("onvif_2419d68a-2dd2")
        );
        assert_eq!(camera_id(Family::Onvif, None, "", ""), None);
    }

    #[test]
    fn files_round_trip_and_logins_stay_private() {
        let dir = std::env::temp_dir().join(format!("homesm-camera-store-{}", homesm_base::ids::random(8)));
        let store = Store {
            format: FORMAT,
            cameras: vec![
                Camera {
                    id: "reolink_ec71db123456".into(),
                    family: Family::Reolink,
                    host: "192.168.1.21".into(),
                    api: Some(Api {
                        https: true,
                        port: 443,
                        certificate: Some("ab".repeat(32)),
                    }),
                    onvif_port: 8000,
                    onvif_path: "/onvif/device_service".into(),
                    picture: None,
                    seen: Seen {
                        detects: vec![Detection::Motion, Detection::Person],
                        spotlight: true,
                        ..Seen::default()
                    },
                },
                Camera {
                    id: "url_k3j4h5g6f7d8".into(),
                    family: Family::Url,
                    host: "192.168.1.40".into(),
                    api: None,
                    onvif_port: 0,
                    onvif_path: String::new(),
                    picture: Some(Picture {
                        https: true,
                        checked: false,
                        certificate: Some("cd".repeat(32)),
                    }),
                    seen: Seen {
                        stream: Some("rtsp://192.168.1.40:554/stream1".into()),
                        ..Seen::default()
                    },
                },
            ],
        };
        let mut secrets = Secrets::default();
        secrets.logins.insert(
            "reolink_ec71db123456".into(),
            Login {
                user: "admin".into(),
                password: "secret pw".into(),
                picture: None,
            },
        );
        secrets.logins.insert(
            "url_k3j4h5g6f7d8".into(),
            Login {
                user: String::new(),
                password: String::new(),
                picture: Some("https://192.168.1.40/snap.cgi?usr=admin&pwd=hidden".into()),
            },
        );
        save(&dir, &store).unwrap();
        save_secrets(&dir, &secrets).unwrap();
        let (s, k) = load(&dir).unwrap();
        assert_eq!(s, store);
        assert_eq!(k, secrets);
        let debug = format!("{k:?}");
        assert!(
            !debug.contains("secret pw") && !debug.contains("hidden"),
            "a login's debug form hides the password and the picture address"
        );
        let cams = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(
            !cams.contains("onvif_port\": 0"),
            "a camera by address has no ONVIF fields"
        );
        assert!(
            !cams.contains("pwd="),
            "the picture address is not in cameras.json"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(SECRETS)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join(FILE), "{\"format\": 2}").unwrap();
        assert!(load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
