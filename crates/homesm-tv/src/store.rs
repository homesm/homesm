//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `tvs.json`: each TV's id, family, address, network (MAC) addresses for
//!   Wake-on-LAN, maker, model and software, the SHA-256 of the certificate
//!   it showed when it was added, how it is reached, and its apps and
//!   inputs as it names them.
//! - `secrets.json` (readable by this module's user only): each TV's key
//!   (LG's client key, Samsung's token), and this module's identity for
//!   Android TVs (its certificate and private key).
//!
//! What a TV reports (power, volume, the app in front) is not kept.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::Path;

use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::identity::Identity;

pub const FILE: &str = "tvs.json";
pub const SECRETS: &str = "secrets.json";
pub const FORMAT: u32 = 1;
/// Apps kept per TV, and inputs.
pub const MAX_APPS: usize = 200;
pub const MAX_INPUTS: usize = 16;
/// The longest name of an app or an input kept, in characters.
pub const MAX_NAME: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    /// LG webOS: SSAP over a WebSocket.
    WebOs,
    /// Samsung Tizen: the remote-control WebSocket.
    Samsung,
    /// Android TV and Google TV: the Android TV Remote protocol v2.
    Android,
}

impl Family {
    pub fn title(self) -> &'static str {
        match self {
            Family::WebOs => "LG TV",
            Family::Samsung => "Samsung TV",
            Family::Android => "Android TV",
        }
    }
    pub fn prefix(self) -> &'static str {
        match self {
            Family::WebOs => "lg",
            Family::Samsung => "samsung",
            Family::Android => "android",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// The TV's own id: webOS's app id, Samsung's app id, Android's package.
    pub id: String,
    /// Its name as the TV shows it.
    pub name: String,
    /// Samsung's app type (2: opened by a deep link, 4: a native app).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// webOS's input id (`HDMI_1`).
    pub id: String,
    /// Its label as the TV shows it.
    pub label: String,
    /// The app that shows it (`com.webos.app.hdmi1`).
    pub app: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub id: String,
    pub family: Family,
    /// Its IP address.
    pub host: String,
    /// Its UPnP device name (`uuid:…`), to follow its announcements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udn: Option<String>,
    /// Its network (MAC) addresses, lower case with colons.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macs: Vec<String>,
    #[serde(default)]
    pub maker: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub software: String,
    /// SHA-256 of its certificate when it was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    /// LG: TLS on port 3001 (else port 3000). Samsung: TLS on 8002 with a
    /// token (else 8001).
    #[serde(default)]
    pub secure: bool,
    /// Samsung: a Frame TV, which a short press of its power key puts in
    /// art mode.
    #[serde(default)]
    pub frame: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<App>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Input>,
    /// Why it refuses this module, when it does: it is not connected again
    /// until it is added again (an LG TV would ask the person each time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub tvs: Vec<Stored>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            tvs: Vec::new(),
        }
    }
}

/// A TV's key: shown to nobody, never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Key(String);

impl Key {
    pub fn new(key: String) -> Key {
        Key(key)
    }
    /// The key itself, for the message that carries it only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(…)")
    }
}

/// The identity as kept: base64 of its DER.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptIdentity {
    pub cert: String,
    pub key: String,
}

impl fmt::Debug for KeptIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeptIdentity(…)")
    }
}

impl KeptIdentity {
    pub fn from(id: &Identity) -> KeptIdentity {
        let b = base64::engine::general_purpose::STANDARD;
        KeptIdentity {
            cert: b.encode(&id.cert),
            key: b.encode(&id.key),
        }
    }
    pub fn identity(&self) -> Option<Identity> {
        let b = base64::engine::general_purpose::STANDARD;
        Some(Identity {
            cert: b.decode(&self.cert).ok()?,
            key: b.decode(&self.key).ok()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    /// Keys by TV id.
    #[serde(default)]
    pub keys: BTreeMap<String, Key>,
    /// This module's identity on Android TVs, made at the first pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android: Option<KeptIdentity>,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            keys: BTreeMap::new(),
            android: None,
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

/// Reads the TVs; none when there is no file yet.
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

/// A name the TV gave, cut to [`MAX_NAME`] characters and trimmed.
pub fn name(s: &str) -> String {
    s.trim()
        .chars()
        .take(MAX_NAME)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// A MAC address as `aa:bb:cc:dd:ee:ff`, from any common spelling.
pub fn mac(s: &str) -> Option<String> {
    let hex: String = s.chars().filter(char::is_ascii_hexdigit).collect();
    let sep_ok = s
        .chars()
        .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '-' | '.'));
    if hex.len() != 12 || !sep_ok {
        return None;
    }
    let lower = hex.to_ascii_lowercase();
    if lower == "000000000000" || lower == "ffffffffffff" {
        return None;
    }
    let parts: Vec<&str> = (0..6).map(|i| &lower[2 * i..2 * i + 2]).collect();
    Some(parts.join(":"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn the_files_round_trip_and_keys_stay_hidden() {
        let dir = std::env::temp_dir().join(format!("homesm-tv-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        assert_eq!(load_secrets(&dir).unwrap(), Secrets::default());
        let s = Store {
            format: FORMAT,
            tvs: vec![Stored {
                id: "lg_a8237f123456".into(),
                family: Family::WebOs,
                host: "192.168.1.30".into(),
                udn: None,
                macs: vec!["a8:23:7f:12:34:56".into()],
                maker: "LG Electronics".into(),
                model: "OLED55C9PLA".into(),
                software: String::new(),
                pin: Some("ab".repeat(32)),
                secure: true,
                frame: false,
                apps: vec![App {
                    id: "netflix".into(),
                    name: "Netflix".into(),
                    kind: None,
                }],
                inputs: Vec::new(),
                refused: None,
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        let mut k = Secrets::default();
        k.keys
            .insert("lg_a8237f123456".into(), Key::new("c0ffeeSECRET".into()));
        k.android = Some(KeptIdentity::from(&Identity {
            cert: vec![1, 2, 3],
            key: b"SECRET".to_vec(),
        }));
        save_secrets(&dir, &k).unwrap();
        let back = load_secrets(&dir).unwrap();
        assert_eq!(back, k);
        assert_eq!(back.android.unwrap().identity().unwrap().key, b"SECRET");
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

    #[test]
    fn mac_addresses() {
        assert_eq!(mac("A8:23:7F:12:34:56").as_deref(), Some("a8:23:7f:12:34:56"));
        assert_eq!(mac("a8-23-7f-12-34-56").as_deref(), Some("a8:23:7f:12:34:56"));
        assert_eq!(mac("a8237f123456").as_deref(), Some("a8:23:7f:12:34:56"));
        assert_eq!(mac("00:00:00:00:00:00"), None);
        assert_eq!(mac("a8:23:7f:a0:c4"), None);
        assert_eq!(mac("SHIELD Android TV"), None);
        assert_eq!(name("  [TV] Living room  "), "[TV] Living room");
    }
}
