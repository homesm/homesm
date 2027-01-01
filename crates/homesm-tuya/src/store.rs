//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `secrets.json` (readable and writable by this module's user only,
//!   mode 0600): the sign-in's tokens, terminal id, API host and user
//!   code, and each device's local key.
//! - `devices.json`: for each device what Tuya said it is (its home,
//!   category, product, data points and their local numbers), the local
//!   protocol version heard from it, and the energy counted from the
//!   increments a plug reports. No names, no rooms.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::cloud::{DpMap, Tokens};
use crate::model::Specs;

pub const FILE: &str = "devices.json";
pub const SECRETS: &str = "secrets.json";
pub const FORMAT: u32 = 1;

/// A local key: never shown, never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LocalKey(String);

impl LocalKey {
    pub fn new(k: String) -> LocalKey {
        LocalKey(k)
    }
    /// The 16 bytes of an AES key, where the key is one.
    pub fn bytes(&self) -> Option<[u8; 16]> {
        self.0.as_bytes().try_into().ok()
    }
}

impl std::fmt::Debug for LocalKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LocalKey(…)")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
    /// Local keys by device id.
    #[serde(default)]
    pub keys: BTreeMap<String, LocalKey>,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            tokens: None,
            keys: BTreeMap::new(),
        }
    }
}

/// What Tuya said a device is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Known {
    pub id: String,
    pub home: String,
    pub category: String,
    #[serde(default)]
    pub product_id: String,
    #[serde(default)]
    pub product_name: String,
    /// Reached through a Tuya gateway (Zigbee, Bluetooth): only through the
    /// cloud.
    #[serde(default)]
    pub sub: bool,
    pub specs: Specs,
    #[serde(default)]
    pub dps: Vec<DpMap>,
    /// Every data point converts plainly: the device can be reached at home.
    #[serde(default)]
    pub local: bool,
    /// Codes reported as increments.
    #[serde(default)]
    pub sum: Vec<String>,
    /// The local protocol version the device broadcast.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// When Tuya was last asked about it, in milliseconds.
    pub fetched: i64,
    /// Energy counted from increments, in watt-hours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy_wh: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub devices: Vec<Known>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            devices: Vec::new(),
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

pub fn load(dir: &Path) -> Result<Store, String> {
    let s: Store = read(dir, FILE)?.unwrap_or_default();
    if s.format != FORMAT {
        return Err(format!(
            "{FILE} has format {}; this module reads {FORMAT}",
            s.format
        ));
    }
    Ok(s)
}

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

pub fn save(dir: &Path, s: &Store) -> io::Result<()> {
    let bytes = serde_json::to_vec(s).map_err(io::Error::other)?;
    homesm_modkit::files::write(dir, FILE, &bytes)
}

/// Writes the secrets whole, mode 0600 from the moment the file exists.
pub fn save_secrets(dir: &Path, s: &Secrets) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, SECRETS, s, true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_files_round_trip_and_secrets_stay_hidden() {
        let dir = std::env::temp_dir().join(format!("homesm-tuya-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        assert_eq!(load_secrets(&dir).unwrap(), Secrets::default());
        let mut s = Secrets {
            tokens: Some(Tokens {
                uid: "u1".into(),
                access: "ACCESS-SECRET".into(),
                refresh: "REFRESH-SECRET".into(),
                expires: 1,
                endpoint: "https://apigw.tuyaeu.com".into(),
                terminal: "t1".into(),
                user_code: "abc".into(),
            }),
            ..Secrets::default()
        };
        s.keys
            .insert("bf01".into(), LocalKey::new("0123456789abcdef".into()));
        save_secrets(&dir, &s).unwrap();
        assert_eq!(load_secrets(&dir).unwrap(), s);
        let shown = format!("{s:?}");
        assert!(
            !shown.contains("SECRET") && !shown.contains("0123456789abcdef"),
            "{shown}"
        );
        assert_eq!(s.keys["bf01"].bytes(), Some(*b"0123456789abcdef"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(SECRETS)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let st = Store {
            format: FORMAT,
            devices: vec![Known {
                id: "bf01".into(),
                home: "h1".into(),
                category: "cz".into(),
                product_id: "p".into(),
                product_name: "Plug".into(),
                sub: false,
                specs: Specs::new(),
                dps: Vec::new(),
                local: true,
                sum: vec!["add_ele".into()],
                version: Some("3.3".into()),
                fetched: 5,
                energy_wh: Some(12.5),
            }],
        };
        save(&dir, &st).unwrap();
        assert_eq!(load(&dir).unwrap(), st);
        std::fs::write(dir.join(FILE), "{\"format\": 7}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 7"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
