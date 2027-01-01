//! What this module keeps in its data folder:
//!
//! - `sources.json`, format 3, with no secret: each source's id, maker, way
//!   in, address, Modbus unit id, what each of its things gave so far
//!   ([`Seen`]), the devices removed from it and those its hybrid took in;
//! - `private/powerwalls.json` (`homesm_protocol::PRIVATE_DIR`, in no
//!   backup), format 1: each Powerwall's customer password and the SHA-256
//!   of its certificate, by its source's id; the folder of mode 0700.
//!
//! Each is written whole through a temporary file of mode 0600 from its
//! first byte, then renamed.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::device::{Seen, device_id};
use crate::source::{Maker, Reader, Way};
use crate::{fronius, huawei, sungrow, sunspec, tesla};

pub const FILE: &str = "sources.json";
pub const FORMAT: u32 = 3;
/// The Powerwalls' passwords and certificates, in `private/`.
pub const PRIVATE_FILE: &str = "powerwalls.json";
pub const PRIVATE_FORMAT: u32 = 1;

fn direct(w: &Way) -> bool {
    *w == Way::Direct
}

/// A source added.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Made by HomeSM: part of its devices' ids.
    pub id: String,
    pub maker: Maker,
    #[serde(default, skip_serializing_if = "direct")]
    pub way: Way,
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<u8>,
    /// A Powerwall's customer password, kept in `private/` alone. Never
    /// logged.
    #[serde(skip)]
    pub password: String,
    /// The SHA-256 of a Powerwall's certificate, kept at first contact, in
    /// `private/` alone.
    #[serde(skip)]
    pub certificate: String,
    /// What each thing gave so far, by its key.
    #[serde(default)]
    pub seen: BTreeMap<String, Seen>,
    /// The keys of the things whose devices were removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// The keys of the things a hybrid took in as its parts (a meter or a
    /// battery found before the hybrid was): their devices are offline and
    /// no longer announced until the person removes them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absorbed: Vec<String>,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Entry")
            .field("id", &self.id)
            .field("maker", &self.maker)
            .field("way", &self.way)
            .field("address", &self.address())
            .field("unit", &self.unit)
            .field("password", &(!self.password.is_empty()).then_some("…"))
            .field("seen", &self.seen.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl Entry {
    /// `host:port`, the key of the task that reads it.
    pub fn address(&self) -> String {
        homesm_modkit::local::Target::plain(self.host.to_ascii_lowercase(), self.port).authority()
    }

    /// Where it is, as people read it: "the Fronius at 192.168.1.50",
    /// "the SunSpec device at 192.168.1.60:502, unit 3".
    pub fn shown(&self) -> String {
        let what = match self.maker {
            Maker::Sunspec => "the SunSpec device",
            Maker::Fronius => "the Fronius",
            Maker::Tesla => "the Powerwall",
            Maker::Huawei => "the Huawei inverter",
            Maker::Sungrow => "the Sungrow inverter",
        };
        let at = if self.port == self.maker.port(self.way) && !self.maker.modbus() {
            self.host.clone()
        } else {
            self.address()
        };
        match self.unit {
            Some(u) if self.maker.modbus() => format!("{what} at {at}, unit {u}"),
            _ => format!("{what} at {at}"),
        }
    }

    /// Whether `other` is the same source.
    pub fn same(&self, other: &Entry) -> bool {
        self.maker == other.maker
            && self.host.eq_ignore_ascii_case(&other.host)
            && self.port == other.port
            && self.unit == other.unit
    }

    /// Its devices' ids, removed ones left out.
    pub fn devices(&self) -> Vec<String> {
        self.seen
            .keys()
            .filter(|k| !self.removed.contains(k))
            .map(|k| device_id(&self.id, k))
            .collect()
    }

    /// Its devices read now: removed ones and those a hybrid took in left
    /// out.
    pub fn live_devices(&self) -> Vec<String> {
        self.seen
            .keys()
            .filter(|k| !self.removed.contains(k) && !self.absorbed.contains(k))
            .map(|k| device_id(&self.id, k))
            .collect()
    }

    /// The inverter a read before found a hybrid (its key `inverter_<n>`,
    /// a device of several parts), which stays one.
    pub fn hybrid(&self) -> Option<&str> {
        self.seen
            .iter()
            .find(|(_, s)| s.streams())
            .and_then(|(k, _)| k.strip_prefix("inverter_"))
    }

    /// Its reader.
    pub fn reader(&self) -> Reader {
        let unit = self.unit.unwrap_or_else(|| self.maker.unit(self.way));
        match self.maker {
            Maker::Sunspec => Reader::SunSpec(sunspec::Reader::new(unit)),
            Maker::Huawei => Reader::Huawei(huawei::Reader::new(unit, !self.seen.is_empty())),
            Maker::Sungrow => Reader::Sungrow(sungrow::Reader::new(
                unit,
                !self.seen.is_empty(),
                self.seen.values().any(Seen::streams),
            )),
            Maker::Fronius => Reader::Fronius(Box::new(fronius::Reader::new(
                &self.host,
                self.port,
                self.hybrid().map(str::to_owned),
            ))),
            Maker::Tesla => Reader::Tesla(Box::new(tesla::Reader::new(
                &self.host,
                self.port,
                &self.password,
                (!self.certificate.is_empty()).then_some(self.certificate.as_str()),
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub sources: Vec<Entry>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: FORMAT,
            sources: Vec::new(),
        }
    }
}

/// Reads the sources; none when there is no file yet.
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

/// Writes the sources whole (no secret is in them).
pub fn save(dir: &Path, store: &Store) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec_pretty(store).map_err(io::Error::other)?;
    homesm_modkit::files::write_private(dir, FILE, &bytes)
}

/// A Powerwall's secrets.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secret {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub certificate: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Private {
    format: u32,
    #[serde(default)]
    sources: BTreeMap<String, Secret>,
}

/// Reads the Powerwalls' secrets into their sources: none where there is
/// no file (a module restored from a backup); why, when it cannot be read
/// (it is then not used, and never written over).
pub fn load_private(dir: &Path, store: &mut Store) -> Result<(), String> {
    let shown = format!("{}/{PRIVATE_FILE}", homesm_protocol::PRIVATE_DIR);
    let text = match std::fs::read_to_string(dir.join(homesm_protocol::PRIVATE_DIR).join(PRIVATE_FILE)) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{shown} cannot be read: {e}")),
    };
    let p: Private = serde_json::from_str(&text).map_err(|e| format!("{shown} cannot be read: {e}"))?;
    if p.format != PRIVATE_FORMAT {
        return Err(format!(
            "{shown} has format {}; this module reads {PRIVATE_FORMAT}",
            p.format
        ));
    }
    for e in &mut store.sources {
        if let Some(s) = p.sources.get(&e.id) {
            e.password.clone_from(&s.password);
            e.certificate.clone_from(&s.certificate);
        }
    }
    Ok(())
}

/// Writes the Powerwalls' secrets whole in `private/`, the folder of mode
/// 0700.
pub fn save_private(dir: &Path, store: &Store) -> io::Result<()> {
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
    let p = Private {
        format: PRIVATE_FORMAT,
        sources: store
            .sources
            .iter()
            .filter(|e| !e.password.is_empty() || !e.certificate.is_empty())
            .map(|e| {
                (
                    e.id.clone(),
                    Secret {
                        password: e.password.clone(),
                        certificate: e.certificate.clone(),
                    },
                )
            })
            .collect(),
    };
    let bytes = serde_json::to_vec_pretty(&p).map_err(io::Error::other)?;
    homesm_modkit::files::write_private(&at, PRIVATE_FILE, &bytes)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::model::Kind;

    pub fn entry(maker: Maker, host: &str, port: u16, unit: Option<u8>) -> Entry {
        Entry {
            id: "ab12cd34".into(),
            maker,
            way: Way::Direct,
            host: host.into(),
            port,
            unit,
            password: String::new(),
            certificate: String::new(),
            seen: BTreeMap::new(),
            removed: Vec::new(),
            absorbed: Vec::new(),
        }
    }

    #[test]
    fn the_store_reads_back_as_written_and_keeps_its_password_private() {
        let dir = std::env::temp_dir().join(format!("homesm-solar-store-{}", homesm_base::ids::random(8)));
        assert_eq!(load(&dir).unwrap(), Store::default());
        let mut tesla = entry(Maker::Tesla, "192.168.1.70", 443, None);
        tesla.password = "made-up-word".into();
        tesla.certificate = "ab".repeat(32);
        tesla.seen.insert("battery".into(), Seen::new(Kind::Battery));
        let mut huawei = entry(Maker::Huawei, "192.168.200.1", 6607, Some(0));
        huawei.way = Way::Inverter;
        huawei.id = "ef56gh78".into();
        let store = Store {
            format: FORMAT,
            sources: vec![tesla.clone(), huawei],
        };
        save(&dir, &store).unwrap();
        save_private(&dir, &store).unwrap();
        let mut back = load(&dir).unwrap();
        load_private(&dir, &mut back).unwrap();
        assert_eq!(back, store);
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(text.contains("\"way\": \"inverter\""), "{text}");
        // No secret in sources.json: the password and the certificate are
        // in private/ alone.
        assert!(
            !text.contains("made-up-word") && !text.contains(&"ab".repeat(32)),
            "{text}"
        );
        let secret = std::fs::read_to_string(dir.join("private").join(PRIVATE_FILE)).unwrap();
        assert!(secret.contains("made-up-word"), "{secret}");
        assert!(!format!("{tesla:?}").contains("made-up-word"));
        // Without private/ (restored from a backup) the sources read, with
        // no password.
        std::fs::remove_dir_all(dir.join("private")).unwrap();
        let mut bare = load(&dir).unwrap();
        load_private(&dir, &mut bare).unwrap();
        assert!(bare.sources[0].password.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A file of an older format (one with the password in it) is not read.
        std::fs::write(dir.join(FILE), r#"{"format": 2, "sources": []}"#).unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2; this module reads 3"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sources_are_shown_and_compared() {
        let a = entry(Maker::Sunspec, "Inverter.local", 502, Some(1));
        assert_eq!(a.shown(), "the SunSpec device at inverter.local:502, unit 1");
        assert!(a.same(&entry(Maker::Sunspec, "inverter.local", 502, Some(1))));
        assert!(!a.same(&entry(Maker::Sunspec, "inverter.local", 502, Some(2))));
        assert_eq!(
            entry(Maker::Fronius, "192.168.1.50", 80, None).shown(),
            "the Fronius at 192.168.1.50"
        );
        assert_eq!(a.address(), "inverter.local:502");
        let mut b = a.clone();
        b.seen.insert("inverter".into(), Seen::new(Kind::Inverter));
        b.seen.insert("meter".into(), Seen::new(Kind::Grid));
        b.removed.push("meter".into());
        assert_eq!(b.devices(), ["solar_ab12cd34_inverter"]);
    }
}
