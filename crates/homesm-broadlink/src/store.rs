//! What the module keeps in its data folder, each file written whole
//! through a temporary file and a rename:
//!
//! - `devices.json` (format 1): each Broadlink remote added, by its MAC
//!   address, with its address, type code, and what it was when last read
//!   (the name it carries, its firmware, the sensors it has shown).
//! - `buttons.json` (format 1): the remote-controlled devices and their
//!   learned buttons, in the hub module's shape (`infrared.json`): per device
//!   its id, kind and buttons (id, label, the decoded code if any, the
//!   timings in microseconds, the carrier), and beside it the Broadlink that
//!   sends it, whether its remote is infrared or radio, and for a radio
//!   button the code's type, repeats and frequency.
//!
//! Neither holds a name a person gave, nor any secret: a session's key is
//! made anew each time.

use std::io;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::codes::Code;

pub const DEVICES: &str = "devices.json";
pub const BUTTONS: &str = "buttons.json";
pub const FORMAT: u32 = 1;

/// A Broadlink remote.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Remote {
    /// `broadlink_` and its MAC address's 12 hexadecimal digits.
    pub id: String,
    /// `34:ea:34:c4:3f:31`.
    pub mac: String,
    /// Where it answers: `192.168.1.40:80`.
    pub host: String,
    /// Its type code (`0x6026`: an RM4 pro).
    pub devtype: u16,
    /// The name it was given in Broadlink's app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<u16>,
    /// It has shown a temperature, a humidity: it has the sensor.
    #[serde(default)]
    pub temperature: bool,
    #[serde(default)]
    pub humidity: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Devices {
    pub format: u32,
    #[serde(default)]
    pub remotes: Vec<Remote>,
}

impl Default for Devices {
    fn default() -> Self {
        Devices {
            format: FORMAT,
            remotes: Vec::new(),
        }
    }
}

/// How a remote-controlled device's remote sends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    #[default]
    Infrared,
    Radio,
}

/// Something controlled by a remote: a TV, an air conditioner, a gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RcDevice {
    pub id: String,
    /// What the person said it is.
    pub kind: String,
    pub buttons: Vec<Button>,
    /// The Broadlink remote that sends it.
    pub via: String,
    #[serde(default)]
    pub signal: Signal,
}

/// A learned button, as the hub keeps one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Button {
    pub id: String,
    pub label: String,
    /// The decoded code, when the remote speaks a common infrared protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<Code>,
    /// The timings in microseconds: an infrared frame (a pulse first and
    /// last), or a radio code's on and off as learned.
    pub raw: Vec<u32>,
    /// The carrier in Hz it was given with (Pronto), or 38,000; a Broadlink
    /// sends infrared at 38 kHz.
    pub carrier: u32,
    /// A radio button.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radio: Option<Radio>,
}

/// What a radio code needs besides its timings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Radio {
    /// The code's type byte as learned: 0xb2 or 0xb1 for 433 MHz, 0xd7 or
    /// 0xb4 for 315 MHz.
    #[serde(rename = "type")]
    pub kind: u8,
    /// Its repeat count as learned.
    pub repeat: u8,
    /// The frequency the sweep found, in kHz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_khz: Option<u32>,
}

impl Button {
    /// The infrared frame to send: built from the code when it has one, so
    /// that it goes out with the protocol's own timings.
    pub fn frame(&self) -> Vec<u32> {
        match &self.code {
            Some(c) => crate::codes::encode(c),
            None => self.raw.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Buttons {
    pub format: u32,
    #[serde(default)]
    pub devices: Vec<RcDevice>,
}

impl Default for Buttons {
    fn default() -> Self {
        Buttons {
            format: FORMAT,
            devices: Vec::new(),
        }
    }
}

pub trait Formatted {
    fn format(&self) -> u32;
}

impl Formatted for Devices {
    fn format(&self) -> u32 {
        self.format
    }
}

impl Formatted for Buttons {
    fn format(&self) -> u32 {
        self.format
    }
}

/// Reads a file; an empty one when there is none yet.
pub fn load<T: DeserializeOwned + Default + Formatted>(dir: &Path, file: &str) -> Result<T, String> {
    let text = match std::fs::read_to_string(dir.join(file)) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(format!("{file}: {e}")),
    };
    let s: T = serde_json::from_str(&text).map_err(|e| format!("{file}: {e}"))?;
    if s.format() != FORMAT {
        return Err(format!(
            "{file} has format {}; this module reads {FORMAT}",
            s.format()
        ));
    }
    Ok(s)
}

/// Writes a file whole, through a temporary file and a rename.
pub fn save<T: Serialize>(dir: &Path, file: &str, value: &T) -> io::Result<()> {
    homesm_modkit::files::save_json(dir, file, value, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::Protocol;

    #[test]
    fn the_files_round_trip() {
        let dir =
            std::env::temp_dir().join(format!("homesm-broadlink-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load::<Devices>(&dir, DEVICES).unwrap(), Devices::default());
        let d = Devices {
            format: FORMAT,
            remotes: vec![Remote {
                id: "broadlink_34ea34c43f31".into(),
                mac: "34:ea:34:c4:3f:31".into(),
                host: "192.168.1.40:80".into(),
                devtype: 0x6026,
                label: Some("Garage".into()),
                firmware: Some(52),
                temperature: true,
                humidity: true,
            }],
        };
        save(&dir, DEVICES, &d).unwrap();
        assert_eq!(load::<Devices>(&dir, DEVICES).unwrap(), d);
        let b = Buttons {
            format: FORMAT,
            devices: vec![RcDevice {
                id: "rc_k3m9q2rt".into(),
                kind: "tv".into(),
                via: "broadlink_34ea34c43f31".into(),
                signal: Signal::Infrared,
                buttons: vec![
                    Button {
                        id: "b_a1b2c3".into(),
                        label: "Power".into(),
                        code: Some(Code {
                            protocol: Protocol::Nec,
                            address: 0xFB04,
                            command: 0xF708,
                            bits: 0,
                            mode: 0,
                        }),
                        raw: vec![9000, 4500, 560],
                        carrier: 38_000,
                        radio: None,
                    },
                    Button {
                        id: "b_d4e5f6".into(),
                        label: "Open".into(),
                        code: None,
                        raw: vec![366, 1129, 366],
                        carrier: 38_000,
                        radio: Some(Radio {
                            kind: 0xb2,
                            repeat: 0,
                            frequency_khz: Some(433_920),
                        }),
                    },
                ],
            }],
        };
        save(&dir, BUTTONS, &b).unwrap();
        assert_eq!(load::<Buttons>(&dir, BUTTONS).unwrap(), b);
        let text = std::fs::read_to_string(dir.join(BUTTONS)).unwrap();
        // The hub's shape, with the Broadlink's additions beside it.
        for k in [
            "\"code\"",
            "\"raw\"",
            "\"carrier\"",
            "\"via\"",
            "\"signal\"",
            "\"type\": 178",
        ] {
            assert!(text.contains(k), "{k} in {text}");
        }
        std::fs::write(dir.join(DEVICES), "{\"format\": 3}").unwrap();
        assert!(load::<Devices>(&dir, DEVICES).unwrap_err().contains("format 3"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
