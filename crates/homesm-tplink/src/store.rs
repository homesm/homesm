//! What this module keeps in its data folder, both format 1, written whole
//! through a temporary file and a rename:
//!
//! - `devices.json`: each device's id, MAC address, address and port, the
//!   protocol it is reached with, and what it was and could do when last
//!   read (its JSON, kind, model, versions, its own name, its light, its
//!   meters, its outlets with their ids and names), so that it is
//!   described the same while it cannot be reached. No secret.
//! - `account.json` (readable by this module's user only, mode 0600): the
//!   TP-Link account, its e-mail and password, which every device of the
//!   module that needs one uses. It is never logged.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::api::Profile;
use crate::link::{Account, Way};

pub const FILE: &str = "devices.json";
pub const ACCOUNT: &str = "account.json";
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub id: String,
    /// Twelve hexadecimal digits.
    pub mac: String,
    /// An IP address or a host name.
    pub host: String,
    pub port: u16,
    pub way: Way,
    #[serde(default)]
    pub profile: Profile,
}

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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountFile {
    format: u32,
    email: String,
    password: String,
}

fn read(dir: &Path, name: &str) -> Result<Option<String>, String> {
    match std::fs::read_to_string(dir.join(name)) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

fn format_error(name: &str, found: u32) -> String {
    format!("{name} has format {found}; this module reads {FORMAT}")
}

/// Reads the devices; an empty store when there is none yet.
pub fn load(dir: &Path) -> Result<Store, String> {
    let Some(text) = read(dir, FILE)? else {
        return Ok(Store::default());
    };
    let s: Store = serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}"))?;
    if s.format != FORMAT {
        return Err(format_error(FILE, s.format));
    }
    Ok(s)
}

/// Reads the account; none when there is none yet. The error names the
/// file, never what it holds.
pub fn load_account(dir: &Path) -> Result<Option<Account>, String> {
    let Some(text) = read(dir, ACCOUNT)? else {
        return Ok(None);
    };
    let a: AccountFile = serde_json::from_str(&text).map_err(|_| format!("{ACCOUNT} cannot be read"))?;
    if a.format != FORMAT {
        return Err(format_error(ACCOUNT, a.format));
    }
    Ok(Some(Account {
        email: a.email,
        password: a.password,
    }))
}

pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(store).map_err(io::Error::other)?;
    homesm_modkit::files::write(dir, FILE, &bytes)
}

/// Writes the account, or removes the file when there is none.
pub fn save_account(dir: &Path, account: Option<&Account>) -> io::Result<()> {
    match account {
        Some(a) => {
            let f = AccountFile {
                format: FORMAT,
                email: a.email.clone(),
                password: a.password.clone(),
            };
            let bytes = serde_json::to_vec_pretty(&f).map_err(io::Error::other)?;
            homesm_modkit::files::write_private(dir, ACCOUNT, &bytes)
        }
        None => match std::fs::remove_file(dir.join(ACCOUNT)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_round_trip_and_the_account_is_this_users_only() {
        let dir = std::env::temp_dir().join(format!("homesm-tplink-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        assert_eq!(load_account(&dir).unwrap(), None);
        let s = Store {
            format: FORMAT,
            devices: vec![Stored {
                id: "tplink_50c7bf000001".into(),
                mac: "50c7bf000001".into(),
                host: "192.168.1.20".into(),
                port: 9999,
                way: Way::Legacy,
                profile: Profile::default(),
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        let a = Account {
            email: "person@example.com".into(),
            password: "not-a-real-password".into(),
        };
        save_account(&dir, Some(&a)).unwrap();
        assert_eq!(load_account(&dir).unwrap(), Some(a.clone()));
        assert!(
            !format!("{a:?}").contains("not-a-real"),
            "the password is never shown"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(ACCOUNT)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(
            !std::fs::read_to_string(dir.join(FILE))
                .unwrap()
                .contains("not-a-real"),
            "the devices' file holds no secret"
        );
        std::fs::write(dir.join(ACCOUNT), "{\"format\": 1, \"email\": \"x\"").unwrap();
        let e = load_account(&dir).unwrap_err();
        assert!(!e.contains("\"x\""), "{e}");
        save_account(&dir, None).unwrap();
        assert_eq!(load_account(&dir).unwrap(), None);
        std::fs::write(dir.join(FILE), "{\"format\": 2}").unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
