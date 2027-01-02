//! A module's files in its data folder: written as `homesm_modkit::files`
//! does, the secrets file readable and writable by the module's user only.

use std::io;
use std::path::Path;

pub use homesm_modkit::files::{save_json, write, write_private};
use serde::de::DeserializeOwned;

/// The name of the file that holds a module's tokens and keys.
pub const SECRETS: &str = "secrets.json";

/// Reads a JSON file: `Ok(None)` when there is none, an error in plain
/// words when it cannot be read (the module then keeps it untouched).
pub fn load_json<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<Option<T>, String> {
    match std::fs::read(dir.join(name)) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| format!("{name} cannot be read: {e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{name} cannot be read: {e}")),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn files_round_trip_and_secrets_are_private() {
        let dir = std::env::temp_dir().join(format!("homesm-oauth-files-{}", homesm_base::ids::random(8)));
        save_json(&dir, SECRETS, &serde_json::json!({"format": 1, "t": "x"}), true).unwrap();
        let v: serde_json::Value = load_json(&dir, SECRETS).unwrap().unwrap();
        assert_eq!(v["t"], "x");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(SECRETS)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(
            load_json::<serde_json::Value>(&dir, "none.json")
                .unwrap()
                .is_none()
        );
        std::fs::write(dir.join("bad.json"), b"{").unwrap();
        assert!(
            load_json::<serde_json::Value>(&dir, "bad.json")
                .unwrap_err()
                .contains("bad.json")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
