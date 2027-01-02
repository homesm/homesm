//! What this module keeps in its data folder, each file written whole: a
//! new file of mode 0600 from its first byte, then renamed over the old.
//!
//! - `meters.json`, format 1, in the backup: each meter's device id, how it
//!   is reached (a serial port with its speed and framing, a bridge's
//!   address, a HomeWizard P1 meter's address and serial number, and for
//!   its API v2 that it has a token and the SHA-256 of its certificate) and
//!   what it sent so far ([`Seen`]), so that it is described the same while
//!   it cannot be read. Nothing secret.
//! - `private/homewizard.json` (`homesm_protocol::PRIVATE_DIR`), format 1,
//!   in no backup, in a folder of mode 0700: this installation's own name
//!   for its tokens, and each meter's API v2 token by its device id, with
//!   the serial and certificate it was given for ([`Private`]). A token is
//!   used only with those; one that is not there, or was given for another
//!   meter, counts as missing.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::meter::Seen;

pub const FILE: &str = "meters.json";
pub const FORMAT: u32 = 1;
pub const PRIVATE_FILE: &str = "homewizard.json";

/// How a meter is reached.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Link {
    /// A P1 cable on this machine.
    Serial {
        port: String,
        baud: u32,
        /// `8N1`, `7E1`.
        framing: String,
    },
    /// A network bridge that passes the raw telegrams on over TCP.
    Bridge { host: String, port: u16 },
    /// HomeWizard's P1 meter, over its local API: v2 or v1.
    #[serde(rename = "homewizard")]
    HomeWizard {
        host: String,
        port: u16,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        serial: String,
        /// Read by API v2, with a token kept in `private/`.
        #[serde(default, skip_serializing_if = "is_false")]
        v2: bool,
        /// The SHA-256 of API v2's certificate, kept when it was added.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        certificate: String,
    },
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A secret kept in the file, never shown in a log.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl Secret {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "none" } else { "(kept)" })
    }
}

impl Link {
    /// Where it is, as people read it.
    pub fn shown(&self) -> String {
        match self {
            Link::Serial { port, baud, framing } => format!("{port} at {} baud, {framing}", grouped(*baud)),
            Link::Bridge { host, port } => {
                homesm_modkit::local::Target::plain(host.clone(), *port).authority()
            }
            Link::HomeWizard { host, port, v2, .. } => {
                let default = if *v2 {
                    crate::homewizard::PORT_V2
                } else {
                    crate::homewizard::PORT
                };
                let at = if *port == default {
                    host.clone()
                } else {
                    homesm_modkit::local::Target::plain(host.clone(), *port).authority()
                };
                format!("the HomeWizard P1 meter at {at}")
            }
        }
    }

    /// Whether it is read by HomeWizard's API v2.
    pub fn is_v2(&self) -> bool {
        matches!(self, Link::HomeWizard { v2: true, .. })
    }

    /// How a HomeWizard P1 meter is asked: by API v2 with its certificate
    /// and `token` (none when it is missing), else by v1.
    pub fn way(&self, token: Option<String>) -> Option<crate::homewizard::Way> {
        let Link::HomeWizard {
            host,
            port,
            v2,
            certificate,
            ..
        } = self
        else {
            return None;
        };
        Some(if *v2 {
            crate::homewizard::Way::v2(
                host.clone(),
                *port,
                homesm_modkit::local::Trust::Pin(certificate.clone()),
                token,
            )
        } else {
            crate::homewizard::Way::v1(host.clone(), *port)
        })
    }

    /// Its address alone, for an identifier: the port, `host:port`.
    pub fn reached(&self) -> String {
        match self {
            Link::Serial { port, .. } => port.clone(),
            Link::Bridge { host, port } => {
                homesm_modkit::local::Target::plain(host.clone(), *port).authority()
            }
            Link::HomeWizard { serial, host, .. } if serial.is_empty() => format!("homewizard:{host}"),
            Link::HomeWizard { serial, .. } => format!("homewizard:{serial}"),
        }
    }

    /// Whether two links reach the same meter: for a serial port, the device
    /// its name is or links to (`/dev/serial/by-id/…` and `/dev/ttyUSB0` are
    /// one port), by the name alone for a port that is not there.
    pub fn same(&self, other: &Link) -> bool {
        match (self, other) {
            (Link::Serial { port: a, .. }, Link::Serial { port: b, .. }) => {
                a == b || homesm_serial::device(Path::new(a)) == homesm_serial::device(Path::new(b))
            }
            (Link::Bridge { host: a, port: p }, Link::Bridge { host: b, port: q }) => {
                a.eq_ignore_ascii_case(b) && p == q
            }
            (
                Link::HomeWizard {
                    serial: a, host: h, ..
                },
                Link::HomeWizard {
                    serial: b, host: g, ..
                },
            ) => (!a.is_empty() && a == b) || ((a.is_empty() || b.is_empty()) && h.eq_ignore_ascii_case(g)),
            _ => false,
        }
    }
}

/// 115200 as "115,200".
pub fn grouped(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Its device id here.
    pub id: String,
    pub link: Link,
    #[serde(default)]
    pub seen: Seen,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub meters: Vec<Entry>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            meters: Vec::new(),
        }
    }
}

/// Reads the meters; none when there is no file yet.
pub fn load(dir: &Path) -> Result<Store, String> {
    let text = match std::fs::read_to_string(dir.join(FILE)) {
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

/// Writes the meters whole.
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec_pretty(store).map_err(io::Error::other)?;
    homesm_modkit::files::write_private(dir, FILE, &bytes)
}

/// A meter's API v2 token, with the meter it was given for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub token: Secret,
    pub serial: String,
    pub certificate: String,
}

/// What `private/homewizard.json` keeps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Private {
    pub format: u32,
    /// This installation's own id, 8 letters and digits made once: its
    /// tokens are made for `local/homesm-<user>`, so that another
    /// installation's never cancel them.
    #[serde(default)]
    pub user: String,
    /// Each meter's token, by its device id.
    #[serde(default)]
    pub tokens: BTreeMap<String, Kept>,
}

impl Default for Private {
    fn default() -> Self {
        Private {
            format: FORMAT,
            user: String::new(),
            tokens: BTreeMap::new(),
        }
    }
}

impl Private {
    /// The name HomeSM's tokens are made for, its id made the first time.
    /// Whether it was made now (and is to be written).
    pub fn name(&mut self) -> (String, bool) {
        let made = self.user.is_empty();
        if made {
            self.user = homesm_base::ids::random(8);
        }
        (format!("{}{}", crate::homewizard::USER_PREFIX, self.user), made)
    }

    /// Meter `id`'s token, when it was given for the meter `link` reaches:
    /// the same serial and certificate.
    pub fn token_for(&self, id: &str, link: &Link) -> Option<String> {
        let Link::HomeWizard {
            serial,
            certificate,
            v2: true,
            ..
        } = link
        else {
            return None;
        };
        self.tokens
            .get(id)
            .filter(|k| !k.token.is_empty() && k.serial == *serial && k.certificate == *certificate)
            .map(|k| k.token.0.clone())
    }
}

/// Reads what is kept in `private/`: nothing when there is none; why, when
/// it cannot be read (its tokens are not used, and it is not written over).
pub fn load_private(dir: &Path) -> Result<Private, String> {
    let path = dir.join(homesm_protocol::PRIVATE_DIR).join(PRIVATE_FILE);
    let shown = format!("{}/{PRIVATE_FILE}", homesm_protocol::PRIVATE_DIR);
    match std::fs::read_to_string(&path) {
        Ok(t) => match serde_json::from_str::<Private>(&t) {
            Ok(p) if p.format == FORMAT => Ok(p),
            Ok(p) => Err(format!(
                "{shown} has format {}; this module reads {FORMAT}",
                p.format
            )),
            Err(e) => Err(format!("{shown} cannot be read: {e}")),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Private::default()),
        Err(e) => Err(format!("{shown} cannot be read: {e}")),
    }
}

/// Writes what is kept in `private/`, the folder of mode 0700.
pub fn save_private(dir: &Path, p: &Private) -> io::Result<()> {
    let at = dir.join(homesm_protocol::PRIVATE_DIR);
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(&at)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(&at)?.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    let bytes = serde_json::to_vec_pretty(p).map_err(io::Error::other)?;
    homesm_modkit::files::write_private(&at, PRIVATE_FILE, &bytes)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_store_reads_back_as_written() {
        let dir = std::env::temp_dir().join(format!("homesm-p1-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let store = Store {
            format: FORMAT,
            meters: vec![
                Entry {
                    id: "p1_a".into(),
                    link: Link::Serial {
                        port: "/dev/ttyUSB0".into(),
                        baud: 115_200,
                        framing: "8N1".into(),
                    },
                    seen: Seen {
                        equipment: "K8EG004046395507".into(),
                        import: 0b110,
                        power: true,
                        ..Default::default()
                    },
                },
                Entry {
                    id: "p1_b".into(),
                    link: Link::HomeWizard {
                        host: "192.168.1.30".into(),
                        port: 80,
                        serial: "3c39e7aabbcc".into(),
                        v2: false,
                        certificate: String::new(),
                    },
                    seen: Seen::default(),
                },
                Entry {
                    id: "p1_c".into(),
                    link: Link::HomeWizard {
                        host: "192.168.1.31".into(),
                        port: 443,
                        serial: "5c2fafaabbcc".into(),
                        v2: true,
                        certificate: "ab".repeat(32),
                    },
                    seen: Seen::default(),
                },
            ],
        };
        save(&dir, &store).unwrap();
        assert_eq!(load(&dir).unwrap(), store);
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(text.contains("\"kind\": \"homewizard\""), "{text}");
        // A meter of API v2 says so; no token is in the file.
        assert_eq!(text.matches("\"v2\": true").count(), 1, "{text}");
        assert!(!text.contains("token"), "{text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join(FILE), r#"{"format": 2, "meters": []}"#).unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn links_are_shown_and_compared() {
        let usb = Link::Serial {
            port: "/dev/ttyUSB0".into(),
            baud: 9_600,
            framing: "7E1".into(),
        };
        assert_eq!(usb.shown(), "/dev/ttyUSB0 at 9,600 baud, 7E1");
        assert_eq!(grouped(115_200), "115,200");
        let hw = |host: &str, serial: &str| Link::HomeWizard {
            host: host.into(),
            port: 80,
            serial: serial.into(),
            v2: false,
            certificate: String::new(),
        };
        assert!(hw("192.168.1.30", "aa").same(&hw("192.168.1.31", "aa")));
        assert!(!hw("192.168.1.30", "aa").same(&hw("192.168.1.30", "bb")));
        assert_eq!(
            hw("192.168.1.30", "aa").shown(),
            "the HomeWizard P1 meter at 192.168.1.30"
        );
        // API v2's port is its default for a meter of v2.
        let v2 = Link::HomeWizard {
            host: "192.168.1.30".into(),
            port: 443,
            serial: "aa".into(),
            v2: true,
            certificate: "ab".repeat(32),
        };
        assert_eq!(v2.shown(), "the HomeWizard P1 meter at 192.168.1.30");
        assert!(v2.same(&hw("192.168.1.32", "aa")));
        let way = v2.way(Some("AB".into())).unwrap();
        assert!(way.is_v2() && way.token.as_deref() == Some("AB"));
        assert!(v2.way(None).unwrap().token.is_none());
        assert!(!hw("192.168.1.30", "aa").way(Some("AB".into())).unwrap().is_v2());
        let bridge = Link::Bridge {
            host: "p1.local".into(),
            port: 8088,
        };
        assert!(bridge.same(&Link::Bridge {
            host: "P1.local".into(),
            port: 8088
        }));
        assert_eq!(bridge.shown(), "p1.local:8088");
    }

    /// The tokens are kept in `private/`, of mode 0700, the file 0600, with
    /// this installation's name made once; a token is given only for the
    /// meter it was made for (its serial and certificate); a file that
    /// cannot be read keeps none.
    #[test]
    fn tokens_are_kept_in_private_for_their_meter() {
        let dir = std::env::temp_dir().join(format!("homesm-p1-private-{}", homesm_base::ids::random(8)));
        let mut p = load_private(&dir).unwrap();
        assert_eq!(p, Private::default());
        let (name, made) = p.name();
        assert!(made);
        let user = name.strip_prefix("local/homesm-").unwrap().to_owned();
        assert!(
            user.len() == 8 && user.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
            "{name}"
        );
        assert_eq!(p.name(), (name.clone(), false));
        let link = Link::HomeWizard {
            host: "192.168.1.31".into(),
            port: 443,
            serial: "5c2fafaabbcc".into(),
            v2: true,
            certificate: "ab".repeat(32),
        };
        p.tokens.insert(
            "p1_c".into(),
            Kept {
                token: Secret("0123456789ABCDEF0123456789ABCDEF".into()),
                serial: "5c2fafaabbcc".into(),
                certificate: "ab".repeat(32),
            },
        );
        save_private(&dir, &p).unwrap();
        let mut back = load_private(&dir).unwrap();
        assert_eq!(back, p);
        assert_eq!(back.name().0, name);
        assert_eq!(
            back.token_for("p1_c", &link).as_deref(),
            Some("0123456789ABCDEF0123456789ABCDEF")
        );
        assert!(!format!("{back:?}").contains("0123456789ABCDEF"));
        // Given for another meter, or another certificate: missing.
        assert!(back.token_for("p1_d", &link).is_none());
        let other = Link::HomeWizard {
            certificate: "cd".repeat(32),
            host: "192.168.1.31".into(),
            port: 443,
            serial: "5c2fafaabbcc".into(),
            v2: true,
        };
        assert!(back.token_for("p1_c", &other).is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir.join("private")), 0o700);
            assert_eq!(mode(&dir.join("private").join(PRIVATE_FILE)), 0o600);
        }
        std::fs::write(dir.join("private").join(PRIVATE_FILE), "not json").unwrap();
        assert!(load_private(&dir).unwrap_err().contains("cannot be read"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A port's stable name and the device it links to are one port.
    #[cfg(unix)]
    #[test]
    fn a_port_is_the_same_by_any_of_its_names() {
        let dir = std::env::temp_dir().join(format!("homesm-p1-names-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(dir.join("serial/by-id")).unwrap();
        std::fs::write(dir.join("ttyUSB0"), b"").unwrap();
        std::fs::write(dir.join("ttyUSB1"), b"").unwrap();
        let by_id = dir.join("serial/by-id/usb-FTDI_FT232R_USB_UART_A10KXYZ1-if00-port0");
        std::os::unix::fs::symlink("../../ttyUSB0", &by_id).unwrap();
        let serial = |p: &std::path::Path, baud: u32| Link::Serial {
            port: p.to_str().unwrap().to_owned(),
            baud,
            framing: "8N1".into(),
        };
        assert!(serial(&by_id, 115_200).same(&serial(&dir.join("ttyUSB0"), 9_600)));
        assert!(serial(&dir.join("ttyUSB0"), 115_200).same(&serial(&by_id, 115_200)));
        assert!(!serial(&by_id, 115_200).same(&serial(&dir.join("ttyUSB1"), 115_200)));
        // A port that is not there is the same by its name alone.
        let gone = dir.join("ttyUSB7");
        assert!(serial(&gone, 115_200).same(&serial(&gone, 115_200)));
        assert!(!serial(&gone, 115_200).same(&serial(&dir.join("ttyUSB0"), 115_200)));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
