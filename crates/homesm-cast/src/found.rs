//! What an mDNS answer says about Cast devices: each instance of
//! `_googlecast._tcp` with its Cast id, its own name, its model, its port
//! and its capability bits, from its TXT entries (`id`, `fn`, `md`, `ca`).

use std::net::{IpAddr, Ipv4Addr};

use homesm_modkit::mdns::{Answer, Instance};

/// The service Cast devices and speaker groups announce.
pub const SERVICE: &str = "_googlecast._tcp.local";
/// The Cast port of a device; a speaker group has its own, from its SRV record.
pub const PORT: u16 = 8009;
/// The longest name kept.
pub const MAX_NAME: usize = 100;

/// A Cast device or speaker group that answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// Its Cast id: 32 hexadecimal digits, in lower case.
    pub uuid: String,
    /// Its own name, as set in the Google Home app.
    pub name: String,
    pub model: String,
    pub host: Ipv4Addr,
    pub port: u16,
    /// Its capability bits (`ca`).
    pub ca: Option<u32>,
}

impl Found {
    /// The module's id for it.
    pub fn device_id(&self) -> String {
        format!("cast_{}", self.uuid)
    }

    fn from_instance(i: &Instance, host: Ipv4Addr) -> Option<Found> {
        let uuid: String = i.txt.get("id")?.chars().filter(|c| *c != '-').collect();
        if uuid.len() != 32 || !uuid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let name = i
            .txt
            .get("fn")
            .map(|n| n.trim())
            .filter(|n| !n.is_empty())
            .unwrap_or(i.name.as_str());
        Some(Found {
            uuid: uuid.to_ascii_lowercase(),
            name: name.chars().take(MAX_NAME).collect(),
            model: i
                .txt
                .get("md")
                .map(|m| m.trim().chars().take(MAX_NAME).collect())
                .unwrap_or_default(),
            host,
            port: i.port.filter(|p| *p != 0).unwrap_or(PORT),
            ca: i.txt.get("ca").and_then(|c| c.trim().parse().ok()),
        })
    }
}

/// Every Cast instance one answer names: a device answers for itself and
/// for the speaker groups it leads, at its own address. Kept under the
/// address and the ids, so that another answer of the same device with the
/// same instances replaces it.
pub fn pick(from: IpAddr, a: &Answer) -> Option<(String, Vec<Found>)> {
    let host = a.ipv4(from)?;
    let found: Vec<Found> = a
        .of(SERVICE)
        .filter_map(|i| Found::from_instance(i, host))
        .collect();
    if found.is_empty() {
        return None;
    }
    let ids: Vec<&str> = found.iter().map(|f| f.uuid.as_str()).collect();
    Some((format!("{host}|{}", ids.join(",")), found))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use homesm_modkit::mdns::{self, build};

    #[test]
    fn a_chromecast_answers() {
        let p = build::answer(
            SERVICE,
            "Chromecast-8d4d1e1b6b7a4f1d8b7d1a0bcd123456",
            8009,
            &[
                "id=8D4D1E1B6B7A4F1D8B7D1A0BCD123456",
                "md=Chromecast",
                "fn=Living Room TV",
                "ca=4101",
                "st=0",
                "rs=",
            ],
            [192, 168, 1, 40],
        );
        let a = mdns::parse(&p, &[SERVICE]).unwrap();
        let (key, found) = pick("192.168.1.40".parse().unwrap(), &a).unwrap();
        assert_eq!(key, "192.168.1.40|8d4d1e1b6b7a4f1d8b7d1a0bcd123456");
        let f = &found[0];
        assert_eq!(f.device_id(), "cast_8d4d1e1b6b7a4f1d8b7d1a0bcd123456");
        assert_eq!(f.name, "Living Room TV");
        assert_eq!(f.model, "Chromecast");
        assert_eq!((f.port, f.ca), (8009, Some(4101)));
    }

    #[test]
    fn answers_without_a_cast_id_are_left_out() {
        for txt in [
            &["md=Chromecast"][..],
            &["id=1234"],
            &["id=zz4d1e1b6b7a4f1d8b7d1a0bcd123456"],
        ] {
            let p = build::answer(SERVICE, "x", 8009, txt, [192, 168, 1, 40]);
            let a = mdns::parse(&p, &[SERVICE]).unwrap();
            assert!(pick("192.168.1.40".parse().unwrap(), &a).is_none(), "{txt:?}");
        }
        // A Cast id written as a UUID, a name from the instance, and a group's own port.
        let p = build::answer(
            SERVICE,
            "Google-Cast-Group-5f0c",
            32187,
            &["id=5f0c9d2e-3b1a-4c7d-9e8f-0a1b2c3d4e5f", "md=Google Cast Group"],
            [192, 168, 1, 41],
        );
        let a = mdns::parse(&p, &[SERVICE]).unwrap();
        let (_, found) = pick("192.168.1.41".parse().unwrap(), &a).unwrap();
        assert_eq!(found[0].uuid, "5f0c9d2e3b1a4c7d9e8f0a1b2c3d4e5f");
        assert_eq!(found[0].name, "Google-Cast-Group-5f0c");
        assert_eq!(found[0].port, 32187);
        assert_eq!(found[0].ca, None);
    }
}
