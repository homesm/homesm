//! What the module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `secrets.json` (mode 0600): this installation's id with Ring and the
//!   sign-in's tokens. Never the e-mail address or the password.
//! - `devices.json`: for each doorbell and camera what Ring's list said it
//!   is, and the alarm devices already announced, so that a start shows
//!   them at once and a name goes to the core only for a new device. No
//!   names, no rooms.

use std::path::Path;

use homesm_oauth::files;
use homesm_oauth::oauth::Tokens;
use serde::{Deserialize, Serialize};

use crate::model::Cam;

pub const FILE: &str = "devices.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub format: u32,
    pub hardware_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
}

impl Default for Secrets {
    fn default() -> Secrets {
        Secrets {
            format: FORMAT,
            hardware_id: hardware_id(),
            tokens: None,
        }
    }
}

/// A new id for this installation, in the shape of a UUID.
fn hardware_id() -> String {
    let mut b = [0u8; 16];
    let _ = homesm_base::ids::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub cameras: Vec<Cam>,
    /// The alarm devices announced to the core, by HomeSM's id.
    #[serde(default)]
    pub alarm: Vec<String>,
}

impl Default for Store {
    fn default() -> Store {
        Store {
            format: FORMAT,
            cameras: Vec::new(),
            alarm: Vec::new(),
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
        let dir = std::env::temp_dir().join(format!("homesm-ring-store-{}", homesm_base::ids::random(8)));
        let (s, st) = load(&dir).unwrap();
        assert_eq!(s.hardware_id.len(), 36);
        assert_eq!(&s.hardware_id[14..15], "4");
        save_secrets(&dir, &s).unwrap();
        save(&dir, &st).unwrap();
        let (s2, st2) = load(&dir).unwrap();
        assert_eq!((s2, st2), (s, st));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
