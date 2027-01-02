//! Finding SMLIGHT devices on the home network: one mDNS question for
//! `_slzb-06._tcp`, `_esphomelib._tcp` and `_smhub._tcp`
//! ([`homesm_modkit::mdns`]), and one for the address of `smhub.local`,
//! sent from an ordinary port so that devices answer this module directly
//! (`docs/modules/smlight.md`, "Finding devices").
//!
//! - **An SLZB device** answers `_slzb-06._tcp`; its TXT names its chip's
//!   hardware address (`mac`). Its SRV port is its radio's port, not its
//!   web page's: the device is asked on port 80 of the address it answered
//!   from.
//! - **An SMHUB** announces no service of its own: an answer to
//!   `_esphomelib._tcp` named `rtos-smhub-…` or with TXT
//!   `project_name=smlight.smhub` (the ESPHome firmware of its second
//!   core), an answer for `smhub.local` and one to `_smhub._tcp` make a
//!   candidate. Such an answer's A record may name an address the hub had
//!   before, so the address it came from is asked first and the A record's
//!   only after it; the TXT `mac` is the second core's, never the hub's id.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use homesm_modkit::mdns::{self, Answer};
use tokio::net::UdpSocket;

use crate::slzb::model::mac12;

pub const SLZB: &str = "_slzb-06._tcp.local";
pub const ESPHOME: &str = "_esphomelib._tcp.local";
pub const SMHUB: &str = "_smhub._tcp.local";
/// A hub's host name until a person changes it, and the name in its certificate.
pub const SMHUB_HOST: &str = "smhub.local";
/// Addresses kept per hub candidate, at most.
const MAX_ADDRESSES: usize = 4;

/// What answered.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// An SLZB device at `host`, with the hardware address it announces.
    Slzb { host: String, mac: Option<String> },
    /// Something that may be an SMHUB: its addresses, the one it answered
    /// from first.
    Hub { addresses: Vec<String> },
}

fn pick(from: IpAddr, a: &Answer) -> Option<(String, Heard)> {
    let ip = a.ipv4(from)?;
    if let Some(s) = a.first(SLZB) {
        let mac = s.txt.get("mac").and_then(|m| mac12(m));
        let key = mac.clone().unwrap_or_else(|| ip.to_string());
        return Some((
            format!("slzb:{key}"),
            Heard::Slzb {
                host: ip.to_string(),
                mac,
            },
        ));
    }
    let hub = a.first(SMHUB).is_some()
        || a.of(ESPHOME).any(|i| {
            i.name.to_ascii_lowercase().starts_with("rtos-smhub-")
                || i.txt.get("project_name").is_some_and(|p| p == "smlight.smhub")
        });
    if !hub {
        return None;
    }
    Some((
        format!("hub:{ip}"),
        Heard::Hub {
            addresses: addresses(ip, &a.addresses),
        },
    ))
}

/// The address an answer came from, then the others it names.
fn addresses(from: Ipv4Addr, named: &[Ipv4Addr]) -> Vec<String> {
    let mut out = vec![from.to_string()];
    for a in named {
        let s = a.to_string();
        if !out.contains(&s) && !a.is_loopback() && !a.is_unspecified() && out.len() < MAX_ADDRESSES {
            out.push(s);
        }
    }
    out
}

/// An mDNS question for the IPv4 address of `name`, asking for a unicast answer.
fn a_query(name: &str) -> Vec<u8> {
    let mut q = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.').filter(|l| !l.is_empty()) {
        q.push(label.len().min(63) as u8);
        q.extend(label.bytes().take(63));
    }
    q.push(0);
    q.extend(1u16.to_be_bytes());
    q.extend(0x8001u16.to_be_bytes());
    q
}

/// Asks who is `smhub.local` and listens for `wait`.
async fn ask_hub_name(to: SocketAddr, wait: Duration) -> io::Result<Vec<Heard>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    let _ = socket.set_multicast_ttl_v4(255);
    homesm_modkit::lan::send(&socket, &a_query(SMHUB_HOST), to).await?;
    let deadline = tokio::time::Instant::now() + wait;
    let mut found: BTreeMap<String, Heard> = BTreeMap::new();
    let mut buf = vec![0u8; mdns::MAX_PACKET];
    while found.len() < mdns::MAX_FOUND {
        let got = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await;
        let Ok(Ok((n, from))) = got else {
            break;
        };
        let Some(a) = mdns::parse(&buf[..n], &[]) else {
            continue;
        };
        let IpAddr::V4(ip) = from.ip() else {
            continue;
        };
        if a.addresses.is_empty() {
            continue;
        }
        found.insert(
            ip.to_string(),
            Heard::Hub {
                addresses: addresses(ip, &a.addresses),
            },
        );
    }
    Ok(found.into_values().collect())
}

/// Asks once and listens for `wait`; `to` is the mDNS group, or a stand-in
/// in tests. A host without multicast finds nothing.
pub async fn discover(to: SocketAddr, wait: Duration) -> Vec<Heard> {
    let (services, names) = tokio::join!(
        mdns::discover_at(to, &[SLZB, ESPHOME, SMHUB], wait, pick),
        ask_hub_name(to, wait)
    );
    let mut out = match services {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        }
    };
    for h in names.unwrap_or_default() {
        if let Heard::Hub { addresses } = &h
            && out
                .iter()
                .any(|o| matches!(o, Heard::Hub { addresses: a } if a.first() == addresses.first()))
        {
            continue;
        }
        if out.len() < mdns::MAX_FOUND {
            out.push(h);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn an_slzb_is_heard_with_its_chips_address() {
        // As the SLZB-Ultima3 answers: its radio's port, its TXT.
        let p = mdns::build::answer(
            SLZB,
            "SLZB-Ultima3",
            7638,
            &[
                "mac=58:E6:C5:12:34:56",
                "data_flow_control=software",
                "baud_rate=460800",
                "radio_type=znp",
                "version=1.0",
            ],
            [192, 168, 1, 62],
        );
        let a = mdns::parse(&p, &[SLZB, ESPHOME, SMHUB]).unwrap();
        let from = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 62));
        let (_, h) = pick(from, &a).unwrap();
        assert_eq!(
            h,
            Heard::Slzb {
                host: "192.168.1.62".into(),
                mac: Some("58e6c5123456".into())
            }
        );
    }

    #[test]
    fn a_hub_is_asked_where_it_answered_from_first() {
        // As a hub may answer: its A record names an address it had before.
        let p = mdns::build::answer(
            ESPHOME,
            "rtos-smhub-123456",
            6053,
            &[
                "project_name=smlight.smhub",
                "board=smhub",
                "mac=5a:c6:a5:12:34:56",
            ],
            [192, 168, 1, 112],
        );
        let a = mdns::parse(&p, &[SLZB, ESPHOME, SMHUB]).unwrap();
        let from = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 72));
        let (_, h) = pick(from, &a).unwrap();
        assert_eq!(
            h,
            Heard::Hub {
                addresses: vec!["192.168.1.72".into(), "192.168.1.112".into()]
            }
        );
        // Another ESPHome device is not a hub.
        let p = mdns::build::answer(
            ESPHOME,
            "kitchen-plug",
            6053,
            &["project_name=athom.plug"],
            [10, 0, 0, 5],
        );
        let a = mdns::parse(&p, &[SLZB, ESPHOME, SMHUB]).unwrap();
        assert!(pick(from, &a).is_none());
    }

    #[test]
    fn the_hub_name_question_asks_for_an_address() {
        let q = a_query(SMHUB_HOST);
        assert_eq!(&q[..12], &[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&q[12..18], b"\x05smhub");
        assert_eq!(&q[q.len() - 4..], &[0, 1, 0x80, 1]);
    }
}
