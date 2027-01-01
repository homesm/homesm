//! What the module keeps: the devices taught to the hub and their buttons,
//! in `infrared.json` in its data folder, written whole with a rename.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::codes::Code;

pub const FILE: &str = "infrared.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Store {
    pub format: u32,
    pub devices: Vec<IrDevice>,
}

/// Something controlled by infrared: a TV, an air conditioner.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IrDevice {
    pub id: String,
    /// What the person said it is.
    pub kind: String,
    pub buttons: Vec<Button>,
}

/// A learned button. Its label is the one given when it was learned, like
/// the label printed on a remote; the person's own name for it is the core's.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Button {
    pub id: String,
    pub label: String,
    /// The decoded code, when the remote speaks a common protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<Code>,
    /// The frame as received (for a decoded code, for reference only).
    pub raw: Vec<u32>,
    /// The carrier in Hz it was given with (Pronto), or 38,000.
    pub carrier: u32,
}

impl Button {
    /// The frame to send: built from the code when it has one, so that it
    /// goes out with the protocol's own timings.
    pub fn frame(&self) -> Vec<u32> {
        match &self.code {
            Some(c) => crate::codes::encode(c),
            None => self.raw.clone(),
        }
    }
}

pub fn load(dir: &Path) -> Result<Store, String> {
    let path = dir.join(FILE);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let s: Store =
                serde_json::from_slice(&bytes).map_err(|e| format!("{FILE} cannot be read: {e}"))?;
            if s.format != 1 {
                return Err(format!(
                    "{FILE} is of format {}, which this version does not know",
                    s.format
                ));
            }
            Ok(s)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store {
            format: 1,
            devices: Vec::new(),
        }),
        Err(e) => Err(format!("{FILE} cannot be read: {e}")),
    }
}

pub fn save(dir: &Path, s: &Store) -> std::io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, s, false)
}
