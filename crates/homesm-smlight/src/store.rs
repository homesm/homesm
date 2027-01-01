//! The devices this module serves, kept in `devices.json` in its data
//! folder (format 1): for each its id, kind, hardware address and address,
//! what it was when last seen, and its secret (an SLZB's Digest key, an
//! SMHUB's token) and an SMHUB's pinned certificate. It holds secrets, so on
//! Unix it is readable by the module's user only; it is written whole
//! through a temporary file and a rename.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::slzb::model::Seen;
use crate::slzb::sign::Key;
use crate::smhub::model::HubSeen;

pub const FILE: &str = "devices.json";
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Slzb,
    Smhub,
}

/// An SMHUB's API token, made by the module or given by a person.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Token {
    /// The token's id on the hub, to revoke it; none for a token a person made.
    #[serde(default)]
    pub id: Option<String>,
    pub token: String,
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The token opens the hub: never written anywhere, logs included.
        f.debug_struct("Token")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub id: String,
    pub kind: Kind,
    /// Twelve hexadecimal digits.
    pub mac: String,
    /// An IP address or host name, with `:port` when not the usual one.
    pub host: String,
    /// The SMHUB HomeSM runs on, reached on `127.0.0.1` without TLS.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub this_hub: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slzb: Option<Seen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smhub: Option<HubSeen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Key>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Token>,
    /// SHA-256 of an SMHUB's certificate, in hexadecimal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
}

/// Reads the store; an empty one when there is no file yet.
pub fn load(dir: &Path) -> Result<Store, String> {
    let path = dir.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(e) => return Err(format!("{FILE}: {e}")),
    };
    let store: Store = serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}"))?;
    if store.format != FORMAT {
        return Err(format!(
            "{FILE} has format {}; this module reads {FORMAT}",
            store.format
        ));
    }
    Ok(store)
}

/// Writes the store whole, through a temporary file and a rename; on Unix
/// readable by the module's user only, from its first byte.
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, store, true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn a_store_round_trips_and_keeps_its_secrets_hidden() {
        let dir = std::env::temp_dir().join(format!("homesm-smlight-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: FORMAT,
            devices: vec![
                Stored {
                    id: "slzb_58e6c5123456".into(),
                    kind: Kind::Slzb,
                    mac: "58e6c5123456".into(),
                    host: "192.168.1.62".into(),
                    this_hub: false,
                    slzb: Some(Seen {
                        model: "SLZB-Ultima3".into(),
                        ..Default::default()
                    }),
                    smhub: None,
                    key: Some(Key::new("admin", "secret")),
                    token: None,
                    pin: None,
                },
                Stored {
                    id: "smhub_5ac6a5123456".into(),
                    kind: Kind::Smhub,
                    mac: "5ac6a5123456".into(),
                    host: "192.168.1.72".into(),
                    this_hub: false,
                    slzb: None,
                    smhub: Some(HubSeen::default()),
                    key: None,
                    token: Some(Token {
                        id: Some("t1".into()),
                        token: "SECRET-TOKEN".into(),
                    }),
                    pin: Some("ab".repeat(32)),
                },
            ],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        let shown = format!("{s:?}");
        assert!(!shown.contains("SECRET-TOKEN"), "a token is never printed");
        assert!(
            !shown.contains(&Key::new("admin", "secret").ha1),
            "a key is never printed"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join(FILE), "{\"format\": 9}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 9"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
