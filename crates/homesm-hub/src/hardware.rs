//! The switches of the hub's own hardware beside infrared: the light ring,
//! the buzzer, the buttons and text messages through the LTE modem, each
//! off until the person turns it on; the key of the hub's ESPHome firmware
//! when it is not the factory key, and the SIM's PIN when it needs one.
//! Kept in `hardware.json` in the module's data folder, written whole with
//! a rename; on Unix readable by the module's user only, since it may hold
//! the key and the PIN.

use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FILE: &str = "hardware.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Switches {
    pub format: u32,
    #[serde(default)]
    pub light: bool,
    #[serde(default)]
    pub buzzer: bool,
    #[serde(default)]
    pub buttons: bool,
    /// Text messages through the hub's LTE modem.
    #[serde(default)]
    pub sms: bool,
    /// The hub's ESPHome key in base64, when the person gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The ring's effects as the firmware last listed them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<String>,
    /// The SIM's PIN, when it needs one and the person gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
}

impl Default for Switches {
    fn default() -> Self {
        Switches {
            format: 1,
            light: false,
            buzzer: false,
            buttons: false,
            sms: false,
            key: None,
            effects: Vec::new(),
            pin: None,
        }
    }
}

pub fn load(dir: &Path) -> Result<Switches, String> {
    match std::fs::read(dir.join(FILE)) {
        Ok(bytes) => {
            let s: Switches =
                serde_json::from_slice(&bytes).map_err(|e| format!("{FILE} cannot be read: {e}"))?;
            if s.format != 1 {
                return Err(format!(
                    "{FILE} is of format {}, which this version does not know",
                    s.format
                ));
            }
            Ok(s)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Switches::default()),
        Err(e) => Err(format!("{FILE} cannot be read: {e}")),
    }
}

pub fn save(dir: &Path, s: &Switches) -> std::io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, s, true)
}

/// A key as the hub's ESPHome page shows it: 32 bytes in base64.
pub fn parse_key(text: &str) -> Option<[u8; 32]> {
    use base64::prelude::{BASE64_STANDARD, Engine};
    BASE64_STANDARD
        .decode(text.trim())
        .ok()
        .and_then(|k| <[u8; 32]>::try_from(k).ok())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(
            parse_key("VGVzdGluZ1RSTkdFbmNyeXB0aW9uS2V5MTIzNDU2Nzg="),
            Some(*b"TestingTRNGEncryptionKey12345678")
        );
        assert_eq!(parse_key("dG9vIHNob3J0"), None);
        assert_eq!(parse_key("not base64!"), None);
    }

    #[test]
    fn written_and_read_back() {
        let dir = std::env::temp_dir().join(format!("homesm-hub-hw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir).unwrap(), Switches::default());
        let s = Switches {
            light: true,
            key: Some("k".into()),
            ..Switches::default()
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join(FILE), br#"{"format": 2}"#).unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
