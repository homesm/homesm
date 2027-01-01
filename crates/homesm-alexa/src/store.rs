//! What the module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `secrets.json` (mode 0600): this installation's serial with Amazon,
//!   the country, the refresh token, the web service's cookies and its
//!   `csrf`, the account's id. Never the password: HomeSM never sees it.
//! - `devices.json`: for each Echo device what Amazon's list said it is, so
//!   that a start shows them at once and a name goes to the core only for a
//!   new device. No names, no rooms.

use std::path::Path;

use homesm_oauth::{Secret, files};
use serde::{Deserialize, Serialize};

use crate::model::Echo;

pub const FILE: &str = "devices.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    /// This installation's serial with Amazon, made at the first sign-in.
    pub serial: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<Account>,
}

/// A signed-in account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    /// The country chosen at sign-in, by its code.
    pub country: String,
    pub refresh: Secret,
    pub cookies: Vec<(String, Secret)>,
    pub csrf: Secret,
    pub customer_id: String,
    /// When the cookies were last given, in milliseconds since 1970.
    pub cookies_at: i64,
}

impl Default for Secrets {
    fn default() -> Secrets {
        let mut b = [0u8; 16];
        let _ = homesm_base::ids::fill(&mut b);
        Secrets {
            format: FORMAT,
            serial: b.iter().map(|x| format!("{x:02X}")).collect(),
            account: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub echoes: Vec<Echo>,
}

impl Default for Store {
    fn default() -> Store {
        Store {
            format: FORMAT,
            echoes: Vec::new(),
        }
    }
}

pub fn load(dir: &Path) -> Result<(Secrets, Store), String> {
    let secrets: Secrets = files::load_json(dir, files::SECRETS)?.unwrap_or_default();
    let store: Store = files::load_json(dir, FILE)?.unwrap_or_default();
    if secrets.format != FORMAT || store.format != FORMAT {
        return Err(format!("the module's files have a format other than {FORMAT}"));
    }
    Ok((secrets, store))
}

pub fn save_secrets(dir: &Path, s: &Secrets) -> std::io::Result<()> {
    files::save_json(dir, files::SECRETS, s, true)
}

pub fn save(dir: &Path, s: &Store) -> std::io::Result<()> {
    files::save_json(dir, FILE, s, false)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_files_round_trip() {
        let dir = std::env::temp_dir().join(format!("homesm-alexa-store-{}", homesm_base::ids::random(8)));
        let (mut s, st) = load(&dir).unwrap();
        assert_eq!(s.serial.len(), 32);
        s.account = Some(Account {
            country: "de".into(),
            refresh: Secret::new("Atnr|x"),
            cookies: vec![("at-main".into(), Secret::new("y"))],
            csrf: Secret::new("123"),
            customer_id: "C1".into(),
            cookies_at: 5,
        });
        save_secrets(&dir, &s).unwrap();
        save(&dir, &st).unwrap();
        assert_eq!(load(&dir).unwrap(), (s, st));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
