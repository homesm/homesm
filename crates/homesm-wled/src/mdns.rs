//! Finding WLED lights with one mDNS question for `_wled._tcp.local`
//! ([`homesm_modkit::mdns`]): lights answer straight to this module.

use std::io;
use std::net::IpAddr;
use std::time::Duration;

use homesm_modkit::mdns::{self, Answer};

pub const SERVICE: &str = "_wled._tcp.local";

/// `host`, or `host:port` when not 80, of a light that answered.
fn pick(from: IpAddr, a: &Answer) -> Option<(String, String)> {
    let light = a.first(SERVICE)?;
    let host = a.ipv4(from)?;
    let port = light.port.unwrap_or(80);
    let host = if port == 80 {
        host.to_string()
    } else {
        format!("{host}:{port}")
    };
    Some((host.clone(), host))
}

/// Asks once and listens for `wait`. Returns the address of each light that
/// answered. A host without multicast finds nothing.
pub async fn discover(wait: Duration) -> io::Result<Vec<String>> {
    mdns::discover(&[SERVICE], wait, pick).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    /// An answer as an ESP32 running WLED sends it: a PTR to the instance,
    /// and its SRV and A records, with compressed names.
    fn answer(port: u16) -> Vec<u8> {
        mdns::build::answer(SERVICE, "wled-c3a1b2", port, &[], [192, 168, 1, 60])
    }

    #[test]
    fn a_light_is_picked_from_its_answer() {
        let from = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 60));
        let a = mdns::parse(&answer(80), &[SERVICE]).unwrap();
        assert_eq!(pick(from, &a).unwrap().1, "192.168.1.60");
        let a = mdns::parse(&answer(8080), &[SERVICE]).unwrap();
        assert_eq!(pick(from, &a).unwrap().1, "192.168.1.60:8080");
        let other = mdns::build::answer("_http._tcp.local", "printer", 80, &[], [192, 168, 1, 9]);
        let a = mdns::parse(&other, &[SERVICE]).unwrap();
        assert!(pick(from, &a).is_none(), "another service is not a light");
    }
}
