//! Finding Shelly devices with one mDNS question for `_shelly._tcp.local`
//! and `_http._tcp.local` ([`homesm_modkit::mdns`]): devices answer
//! straight to this module. Devices of the second generation and later
//! announce `_shelly._tcp`; an `_http._tcp` answer counts when its instance
//! name starts with "shelly", as every Shelly's does.

use std::io;
use std::net::IpAddr;
use std::time::Duration;

use homesm_modkit::mdns::{self, Answer};

pub const SHELLY: &str = "_shelly._tcp.local";
pub const HTTP: &str = "_http._tcp.local";

/// `host`, or `host:port` when not 80, of a Shelly that answered.
fn pick(from: IpAddr, a: &Answer) -> Option<(String, String)> {
    let shelly = a.first(SHELLY);
    let http = a
        .of(HTTP)
        .find(|i| i.name.to_ascii_lowercase().starts_with("shelly"));
    if shelly.is_none() && http.is_none() {
        return None;
    }
    let port = shelly
        .and_then(|i| i.port)
        .or_else(|| http.and_then(|i| i.port))
        .unwrap_or(80);
    let host = a.ipv4(from)?;
    let host = if port == 80 {
        host.to_string()
    } else {
        format!("{host}:{port}")
    };
    Some((host.clone(), host))
}

/// Asks once and listens for `wait`. Returns `host` or `host:port` of each
/// device that answered. A host without multicast finds nothing.
pub async fn discover(wait: Duration) -> io::Result<Vec<String>> {
    mdns::discover(&[SHELLY, HTTP], wait, pick).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    /// An answer as a Shelly Plus sends it: a PTR from the service to the
    /// instance, then the instance's SRV and the host's A record, with
    /// compressed names.
    fn answer(service: &str, instance: &str) -> Answer {
        let p = mdns::build::answer(service, instance, 80, &[], [192, 168, 1, 70]);
        mdns::parse(&p, &[SHELLY, HTTP]).unwrap()
    }

    #[test]
    fn the_question_asks_for_both_services() {
        let q = mdns::query(&[SHELLY, HTTP]);
        assert_eq!(&q[..12], &[0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&q[12..20], b"\x07_shelly");
        assert!(q.windows(6).any(|w| w == b"\x05_http"));
    }

    #[test]
    fn shelly_answers_are_read() {
        let from = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 70));
        let a = answer(SHELLY, "shellyplus1pm-441793d69718");
        assert_eq!(a.addresses, vec![Ipv4Addr::new(192, 168, 1, 70)]);
        assert_eq!(pick(from, &a).unwrap().1, "192.168.1.70");
        let a = answer(HTTP, "shellyplusi4-c4d8d554a1b2");
        assert!(pick(from, &a).is_some(), "an _http answer named shelly…");
        let a = answer(HTTP, "printer-office");
        assert!(pick(from, &a).is_none(), "another _http service is not a Shelly");
    }
}
