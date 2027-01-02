//! Finding ESPHome devices with one mDNS question for
//! `_esphomelib._tcp.local` ([`homesm_modkit::mdns`]): devices answer
//! straight to this module. An answer names the device and its port, and
//! its TXT record carries its MAC address, its friendly name and whether it
//! uses encryption.

use std::io;
use std::net::IpAddr;
use std::time::Duration;

use homesm_modkit::mdns::{self, Answer};

pub const SERVICE: &str = "_esphomelib._tcp.local";

/// A device that answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// `ip:port`.
    pub host: String,
    /// The node name.
    pub name: String,
    pub friendly_name: Option<String>,
    /// Twelve hexadecimal digits, when the device says.
    pub mac: Option<String>,
    /// The device says it uses encryption.
    pub encrypted: bool,
}

impl Found {
    fn from_answer(a: &Answer, from: IpAddr) -> Option<Found> {
        let device = a.first(SERVICE)?;
        let ip = a.ipv4(from)?;
        let port = device.port.unwrap_or(crate::conn::DEFAULT_PORT);
        let txt = &device.txt;
        Some(Found {
            host: format!("{ip}:{port}"),
            name: if device.name.is_empty() {
                ip.to_string()
            } else {
                device.name.clone()
            },
            friendly_name: txt.get("friendly_name").filter(|s| !s.is_empty()).cloned(),
            mac: txt.get("mac").and_then(|m| crate::map::normalize_mac(m)),
            encrypted: txt.contains_key("api_encryption"),
        })
    }
}

/// Asks once and listens for `wait`. A host without multicast finds
/// nothing.
pub async fn discover(wait: Duration) -> io::Result<Vec<Found>> {
    mdns::discover(&[SERVICE], wait, |from, a| {
        let f = Found::from_answer(a, from)?;
        Some((f.host.clone(), f))
    })
    .await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use std::net::Ipv4Addr;

    /// An answer as an ESP32 running ESPHome sends it: a PTR to the
    /// instance, then its SRV, TXT and A records, with compressed names.
    fn answer() -> Vec<u8> {
        mdns::build::answer(
            SERVICE,
            "kitchen-plug",
            6053,
            &[
                "friendly_name=Kitchen plug",
                "version=2025.10.3",
                "mac=a842e3c3a1b2",
                "platform=ESP32",
                "api_encryption=Noise_NNpsk0_25519_ChaChaPoly_SHA256",
            ],
            [192, 168, 1, 70],
        )
    }

    #[test]
    fn an_answer_is_read() {
        let q = mdns::query(&[SERVICE]);
        assert_eq!(&q[12..24], b"\x0b_esphomelib");
        let a = mdns::parse(&answer(), &[SERVICE]).unwrap();
        let device = a.first(SERVICE).unwrap();
        assert_eq!(device.name, "kitchen-plug");
        assert_eq!(device.port, Some(6053));
        assert_eq!(a.addresses, vec![Ipv4Addr::new(192, 168, 1, 70)]);
        assert_eq!(device.txt["mac"], "a842e3c3a1b2");
        let f = Found::from_answer(&a, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 70))).unwrap();
        assert_eq!(f.host, "192.168.1.70:6053");
        assert_eq!(f.name, "kitchen-plug");
        assert_eq!(f.friendly_name.as_deref(), Some("Kitchen plug"));
        assert_eq!(f.mac.as_deref(), Some("a842e3c3a1b2"));
        assert!(f.encrypted);
    }
}
