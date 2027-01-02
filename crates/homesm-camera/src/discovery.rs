//! Finding ONVIF cameras with WS-Discovery: a `Probe` for network video
//! transmitters sent to 239.255.255.250:3702 from an ordinary port (on the system's choice and
//! the default route's interface, [`homesm_modkit::lan`]), and the
//! `ProbeMatches` cameras send back to that port. Nothing is sent but the
//! probe, and nothing listens once the search is over.
//!
//! Limits: answers are read for the search's time (3 s), at most
//! [`MAX_FOUND`] cameras, each answer at most [`MAX_DATAGRAM`] bytes.

use std::collections::HashSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use tokio::net::UdpSocket;

use crate::url::{self, Url};
use homesm_modkit::xml::{self, Item};

pub const GROUP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 3702);
/// Cameras one search keeps.
pub const MAX_FOUND: usize = 64;
/// The largest answer read; a longer one is cut and dropped.
pub const MAX_DATAGRAM: usize = 8 * 1024;

/// A camera that answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Its endpoint reference (`urn:uuid:…`).
    pub endpoint: String,
    /// Its device service.
    pub device: Url,
    /// The name and hardware its scopes give, if any.
    pub name: String,
    pub hardware: String,
}

/// The probe, with a message id of its own.
pub fn probe(id: &str, types: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <e:Envelope xmlns:e=\"http://www.w3.org/2003/05/soap-envelope\" \
         xmlns:w=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" \
         xmlns:d=\"http://schemas.xmlsoap.org/ws/2005/04/discovery\" \
         xmlns:dn=\"http://www.onvif.org/ver10/network/wsdl\" \
         xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\">\
         <e:Header><w:MessageID>uuid:{id}</w:MessageID>\
         <w:To e:mustUnderstand=\"true\">urn:schemas-xmlsoap-org:ws:2005:04:discovery</w:To>\
         <w:Action e:mustUnderstand=\"true\">http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</w:Action>\
         </e:Header><e:Body><d:Probe><d:Types>{types}</d:Types></d:Probe></e:Body></e:Envelope>"
    )
}

/// A uuid-shaped id from 16 random bytes.
fn uuid() -> String {
    let b = crate::digest::random16();
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

/// The cameras in one `ProbeMatches`.
pub fn matches(doc: &str) -> Vec<Found> {
    let mut out = Vec::new();
    let mut endpoint = String::new();
    let mut xaddrs = String::new();
    let mut scopes = String::new();
    let mut is_match = false;
    let _ = xml::walk(doc, |path, item| {
        let last = path.last().map(String::as_str);
        match item {
            Item::Open(_) if last == Some("ProbeMatch") => {
                endpoint.clear();
                xaddrs.clear();
                scopes.clear();
                is_match = true;
            }
            Item::Text(t) if is_match => match last {
                Some("Address") => endpoint = xml::cut(t, 128),
                Some("XAddrs") => xaddrs = xml::cut(t, 2048),
                Some("Scopes") => scopes = xml::cut(t, 4096),
                _ => {}
            },
            Item::Close if last == Some("ProbeMatch") => {
                is_match = false;
                // The first plain-HTTP address of the device service.
                let device = xaddrs
                    .split_whitespace()
                    .filter_map(Url::parse)
                    .find(|u| !u.https && u.host.parse::<Ipv4Addr>().is_ok());
                if let Some(device) = device
                    && out.len() < MAX_FOUND
                {
                    let scope = |kind: &str| {
                        scopes
                            .split_whitespace()
                            .find_map(|s| {
                                s.strip_prefix("onvif://www.onvif.org/")
                                    .and_then(|r| r.strip_prefix(kind))
                                    .and_then(|r| r.strip_prefix('/'))
                            })
                            .map(|v| xml::cut(url::decode(v).trim(), 60))
                            .unwrap_or_default()
                    };
                    out.push(Found {
                        endpoint: endpoint.clone(),
                        device,
                        name: scope("name"),
                        hardware: scope("hardware"),
                    });
                }
            }
            _ => {}
        }
        true
    });
    out
}

/// Probes `to` (the group, or one address in tests) and listens for `wait`.
/// Each camera is kept once, by its endpoint reference or its address.
pub async fn search(to: SocketAddr, wait: Duration) -> io::Result<Vec<Found>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    let id = uuid();
    // Some cameras answer only to the device type, others only to the
    // network video transmitter: both are asked.
    for types in ["dn:NetworkVideoTransmitter", "tds:Device"] {
        homesm_modkit::lan::send(&socket, probe(&id, types).as_bytes(), to).await?;
    }
    let mut out: Vec<Found> = Vec::new();
    let mut seen = HashSet::new();
    let mut buf = vec![0u8; MAX_DATAGRAM];
    let end = tokio::time::Instant::now() + wait;
    let mut errors = 0;
    loop {
        let (n, from) = match tokio::time::timeout_at(end, socket.recv_from(&mut buf)).await {
            Err(_) => break,
            Ok(Ok(got)) => got,
            Ok(Err(e)) => {
                // A host that refused the probe (Windows reports it on the
                // next read); a few are passed over, not more.
                tracing::debug!("WS-Discovery: {e}");
                errors += 1;
                if errors > 16 {
                    break;
                }
                continue;
            }
        };
        if n >= MAX_DATAGRAM {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&buf[..n]) else {
            continue;
        };
        for f in matches(text) {
            let key = if f.endpoint.is_empty() {
                f.device.host.clone()
            } else {
                f.endpoint.clone()
            };
            if out.len() < MAX_FOUND && seen.insert(key) {
                tracing::debug!("WS-Discovery: {} answered from {from}", f.device);
                out.push(f);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_and_matches() {
        let p = probe("1234", "dn:NetworkVideoTransmitter");
        assert!(p.contains("<d:Types>dn:NetworkVideoTransmitter</d:Types>"));
        assert!(p.contains("<w:MessageID>uuid:1234</w:MessageID>"));
        let answer = r#"<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl">
<SOAP-ENV:Header><wsa:MessageID>uuid:a</wsa:MessageID><wsa:RelatesTo>uuid:1234</wsa:RelatesTo></SOAP-ENV:Header>
<SOAP-ENV:Body><d:ProbeMatches><d:ProbeMatch>
<wsa:EndpointReference><wsa:Address>urn:uuid:2419d68a-2dd2-21b2-a205-ec71db3a5c10</wsa:Address></wsa:EndpointReference>
<d:Types>dn:NetworkVideoTransmitter tds:Device</d:Types>
<d:Scopes>onvif://www.onvif.org/type/video_encoder onvif://www.onvif.org/name/Front%20door onvif://www.onvif.org/hardware/RLC-811A onvif://www.onvif.org/Profile/Streaming</d:Scopes>
<d:XAddrs>http://[fe80::1]/onvif/device_service http://192.168.1.21:8000/onvif/device_service</d:XAddrs>
<d:MetadataVersion>1</d:MetadataVersion></d:ProbeMatch></d:ProbeMatches></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;
        let m = matches(answer);
        assert_eq!(m.len(), 1);
        assert_eq!(
            m[0].device.to_string(),
            "http://192.168.1.21:8000/onvif/device_service"
        );
        assert_eq!(m[0].name, "Front door");
        assert_eq!(m[0].hardware, "RLC-811A");
        assert_eq!(m[0].endpoint, "urn:uuid:2419d68a-2dd2-21b2-a205-ec71db3a5c10");
        assert!(matches("<x/>").is_empty());
        assert_eq!(uuid().len(), 36);
    }
}
