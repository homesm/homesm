//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename (`homesm_oauth::files`):
//!
//! - `secrets.json` (readable and writable by this module's user only,
//!   mode 0600): the person's access token and country, the client id this
//!   installation uses with LG, the client certificate's key and
//!   certificate, its topic and LG's push server.
//! - `devices.json`: for each device its type, model and profile as LG
//!   gave them, and until when its events are subscribed. No names, no
//!   rooms.

use std::path::Path;

use homesm_oauth::Secret;
use homesm_oauth::files::{self, SECRETS};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

pub const FILE: &str = "devices.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Secret>,
    /// The person's country, two letters: it decides LG's region.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub country: String,
    /// The client id this installation gives LG (`x-client-id`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    /// The client certificate's private key, PKCS #8 DER in base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Secret>,
    /// The client certificate LG signed, PEM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
    /// The topic LG pushes this client's messages on.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub topic: String,
    /// LG's push server, `mqtts://host:port`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mqtt: String,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets {
            format: FORMAT,
            token: None,
            country: String::new(),
            client_id: String::new(),
            key: None,
            certificate: None,
            topic: String::new(),
            mqtt: String::new(),
        }
    }
}

/// What LG said a device is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Known {
    pub id: String,
    /// LG's device type (`DEVICE_WASHER`).
    pub device_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The device's profile: its properties, what each can be, and its
    /// notifications.
    pub profile: Json,
    /// Until when its events are subscribed, milliseconds since 1970.
    #[serde(default)]
    pub events_until: i64,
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

fn check(format: u32, name: &str) -> Result<(), String> {
    if format == FORMAT {
        Ok(())
    } else {
        Err(format!(
            "{name} has format {format}, which this module does not read"
        ))
    }
}

pub fn load(dir: &Path) -> Result<Store, String> {
    let s: Store = files::load_json(dir, FILE)?.unwrap_or_default();
    check(s.format, FILE)?;
    Ok(s)
}

pub fn load_secrets(dir: &Path) -> Result<Secrets, String> {
    let s: Secrets = files::load_json(dir, SECRETS)?.unwrap_or_default();
    check(s.format, SECRETS)?;
    Ok(s)
}

pub fn save(dir: &Path, s: &Store) -> std::io::Result<()> {
    files::save_json(dir, FILE, s, false)
}

pub fn save_secrets(dir: &Path, s: &Secrets) -> std::io::Result<()> {
    files::save_json(dir, SECRETS, s, true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn files_round_trip() {
        let dir = std::env::temp_dir().join(format!("homesm-thinq-store-{}", homesm_base::ids::random(8)));
        let s = Store {
            format: FORMAT,
            devices: vec![Known {
                id: "MW2-1".into(),
                device_type: "DEVICE_WASHER".into(),
                model: Some("F4WV".into()),
                profile: serde_json::json!({"property": {}}),
                events_until: 7,
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        let sec = Secrets {
            token: Some(Secret::new("thinqpat_x")),
            country: "GB".into(),
            client_id: "homesm-abc".into(),
            ..Secrets::default()
        };
        save_secrets(&dir, &sec).unwrap();
        assert_eq!(load_secrets(&dir).unwrap(), sec);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
