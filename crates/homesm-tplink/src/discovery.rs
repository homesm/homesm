//! Finding devices on the home network, with two broadcasts from one UDP
//! socket on an ordinary port:
//!
//! - **Kasa's legacy discovery:** `{"system":{"get_sysinfo":{}}}` in the
//!   XOR cipher, without the length, to port 9999. A device on the legacy
//!   protocol answers its `get_sysinfo` the same way, from that port.
//! - **TP-Link's discovery on port 20002**, for the newer devices: a
//!   16-byte header (version 2, message type 0, operation 1, the length of
//!   what follows, flags 17, a random number, and a CRC-32 of the whole
//!   packet worked out with `5A6B7C8D` in its place), then
//!   `{"params":{"rsa_key":"<PEM>"}}`. A device answers the same header and
//!   JSON: its `device_type`, `device_model`, `mac`, and in
//!   `mgt_encrypt_schm` how it is reached (`encrypt_type` `KLAP` or `AES`,
//!   the passthrough, and `http_port`). The module reads only those plain
//!   fields; what a device encrypts to the key is passed over.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::net::UdpSocket;

use crate::api::{cut, hex12};
use crate::crypto::{self, crc32};
use crate::kasa;
use crate::link::{Fail, Way};
use crate::passthrough;

/// Devices kept from one search, at most; the largest answer read.
pub const MAX_FOUND: usize = 64;
const MAX_PACKET: usize = 4096;
pub const LEGACY_PORT: u16 = 9999;
pub const TDP_PORT: u16 = 20002;

/// Where the broadcasts go: everyone on the network, at TP-Link's ports
/// (other addresses and ports in tests).
#[derive(Debug, Clone, Copy)]
pub struct Targets {
    pub to: Ipv4Addr,
    pub legacy: u16,
    pub tdp: u16,
}

impl Default for Targets {
    fn default() -> Targets {
        Targets {
            to: Ipv4Addr::BROADCAST,
            legacy: LEGACY_PORT,
            tdp: TDP_PORT,
        }
    }
}

/// A device that answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub host: String,
    pub port: u16,
    pub way: Way,
    /// Twelve hexadecimal digits.
    pub mac: Option<String>,
    /// Its name, else its product.
    pub title: String,
    /// Why this module does not take it, when it does not.
    pub not_covered: Option<String>,
}

/// The probe for port 20002.
pub fn tdp_probe(serial: u32, key_pem: &str) -> Vec<u8> {
    let payload = json!({"params": {"rsa_key": key_pem}}).to_string().into_bytes();
    let mut p = Vec::with_capacity(16 + payload.len());
    p.extend([2, 0]);
    p.extend(1u16.to_be_bytes());
    p.extend((payload.len() as u16).to_be_bytes());
    p.extend([17, 0]);
    p.extend(serial.to_be_bytes());
    p.extend(0x5A6B_7C8Du32.to_be_bytes());
    p.extend(payload);
    let crc = crc32(&p);
    p[12..16].copy_from_slice(&crc.to_be_bytes());
    p
}

fn product(device_type: &str, model: &str) -> String {
    let brand = if device_type.starts_with("IOT.") || device_type.contains("KASA") {
        "Kasa"
    } else {
        "Tapo"
    };
    let code = model.split('(').next().unwrap_or(model).trim();
    if code.is_empty() {
        format!("A {brand} device")
    } else {
        format!("{brand} {code}")
    }
}

/// A device's answer on port 20002.
pub fn parse_tdp(data: &[u8], from: IpAddr) -> Option<Found> {
    let v: Value = serde_json::from_slice(data.get(16..)?).ok()?;
    if v["error_code"].as_i64() != Some(0) {
        return None;
    }
    let r = &v["result"];
    let device_type = r["device_type"].as_str().unwrap_or_default().to_ascii_uppercase();
    let model = r["device_model"].as_str().map(cut).unwrap_or_default();
    let scheme = &r["mgt_encrypt_schm"];
    let port = scheme["http_port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .unwrap_or(80);
    let covered_kind = ["PLUG", "PLUGSWITCH", "BULB", "SWITCH"]
        .iter()
        .any(|k| device_type.ends_with(k));
    let (way, mut not_covered) = match scheme["encrypt_type"].as_str() {
        Some("KLAP") => (Way::Klap, None),
        Some("AES") => (Way::Passthrough, None),
        Some(other) => (
            Way::Klap,
            Some(format!(
                "it speaks {}, a protocol this module does not speak",
                cut(other)
            )),
        ),
        None => (Way::Legacy, None),
    };
    if !covered_kind {
        not_covered = Some(if device_type.contains("HUB") {
            "a hub, which this module does not cover".to_owned()
        } else if device_type.contains("CAMERA") {
            "a camera: the camera module connects it".to_owned()
        } else {
            "a kind of device this module does not cover".to_owned()
        });
    }
    Some(Found {
        host: from.to_string(),
        port: if way == Way::Legacy { LEGACY_PORT } else { port },
        way,
        mac: r["mac"].as_str().and_then(hex12),
        title: product(&device_type, &model),
        not_covered,
    })
}

/// A device's answer to the legacy discovery, from `port`.
pub fn parse_legacy(data: &[u8], from: SocketAddr) -> Option<Found> {
    let v: Value = serde_json::from_slice(&crypto::xor_decrypt(data)).ok()?;
    let si = &v["system"]["get_sysinfo"];
    if !si.is_object() {
        return None;
    }
    let mac = ["mac", "mic_mac", "ethernet_mac"]
        .iter()
        .find_map(|k| si[*k].as_str().and_then(hex12));
    let (title, not_covered) = match kasa::profile(si) {
        Ok(p) => (p.title(), None),
        Err(Fail::Unsupported(why)) => (
            si["alias"]
                .as_str()
                .map(cut)
                .unwrap_or_else(|| "A Kasa device".into()),
            Some(why),
        ),
        Err(e) => ("A Kasa device".into(), Some(e.words())),
    };
    Some(Found {
        host: from.ip().to_string(),
        // The device is reached on TCP at the port it answers from.
        port: from.port(),
        way: Way::Legacy,
        mac,
        title,
        not_covered,
    })
}

/// Asks the network and listens for `wait`. A device that answers both
/// ways is listed once, reached on the legacy protocol.
pub async fn search(t: Targets, wait: Duration) -> Vec<Found> {
    match run(t, wait).await {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!("the search failed: {e}");
            Vec::new()
        }
    }
}

async fn run(t: Targets, wait: Duration) -> std::io::Result<Vec<Found>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;
    let ask = crypto::xor_encrypt(br#"{"system":{"get_sysinfo":{}}}"#);
    if let Err(e) = socket.send_to(&ask, (t.to, t.legacy)).await {
        tracing::debug!("the legacy discovery on port {} did not go out: {e}", t.legacy);
    }
    // The probe carries a public key; a key made for this search, let go
    // after it.
    match passthrough::new_key()
        .await
        .and_then(|k| passthrough::pem(&k).map_err(Fail::Protocol))
    {
        Ok(pem) => {
            let serial = u32::from_be_bytes(crypto::random());
            if let Err(e) = socket.send_to(&tdp_probe(serial, &pem), (t.to, t.tdp)).await {
                tracing::debug!("the probe on port {} did not go out: {e}", t.tdp);
            }
        }
        Err(e) => tracing::warn!("no probe on port {}: {}", t.tdp, e.words()),
    }
    let mut found: BTreeMap<String, Found> = BTreeMap::new();
    let mut buf = vec![0u8; MAX_PACKET];
    let deadline = tokio::time::Instant::now() + wait;
    while found.len() < MAX_FOUND {
        let Ok(r) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await else {
            break;
        };
        let Ok((n, from)) = r else {
            continue;
        };
        let f = if from.port() == t.tdp {
            parse_tdp(&buf[..n], from.ip())
        } else {
            parse_legacy(&buf[..n], from)
        };
        let Some(f) = f else {
            continue;
        };
        let key = f.mac.clone().unwrap_or_else(|| format!("{}:{}", f.host, f.port));
        match found.get(&key) {
            Some(had) if had.way == Way::Legacy => {}
            _ => {
                found.insert(key, f);
            }
        }
    }
    Ok(found.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::hex;

    #[test]
    fn the_probe_on_port_20002() {
        // Worked out with Node.js's zlib.crc32 over the packet with
        // 5A6B7C8D in the CRC's place.
        let p = tdp_probe(0x0102_0304, "K");
        assert_eq!(
            hex(&p),
            "02000001001a1100010203048e4d29887b22706172616d73223a7b227273615f6b6579223a224b227d7d"
        );
    }

    fn answer(json: &str) -> Vec<u8> {
        let mut p = vec![2, 0, 0, 1, 0, 0, 17, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        p.extend(json.as_bytes());
        p
    }

    #[test]
    fn answers_on_port_20002() {
        let ip: IpAddr = "192.168.1.30".parse().unwrap();
        let f = parse_tdp(
            &answer(
                r#"{"error_code":0,"result":{"device_id":"x","device_type":"SMART.TAPOBULB","device_model":"L530E(EU)","ip":"192.168.1.30","mac":"AA-BB-CC-00-00-30","factory_default":false,"mgt_encrypt_schm":{"is_support_https":false,"encrypt_type":"KLAP","http_port":80,"lv":2}}}"#,
            ),
            ip,
        )
        .unwrap();
        assert_eq!(f.way, Way::Klap);
        assert_eq!((f.host.as_str(), f.port), ("192.168.1.30", 80));
        assert_eq!(f.mac.as_deref(), Some("aabbcc000030"));
        assert_eq!(f.title, "Tapo L530E");
        assert_eq!(f.not_covered, None);
        let f = parse_tdp(
            &answer(r#"{"error_code":0,"result":{"device_type":"SMART.TAPOPLUG","device_model":"P110(EU)","mac":"AA-BB-CC-00-00-10","mgt_encrypt_schm":{"encrypt_type":"AES","http_port":80}}}"#),
            ip,
        )
        .unwrap();
        assert_eq!(f.way, Way::Passthrough);
        let f = parse_tdp(
            &answer(r#"{"error_code":0,"result":{"device_type":"IOT.SMARTPLUGSWITCH","device_model":"HS300(US)","mac":"B0-A7-B9-00-00-01","mgt_encrypt_schm":{"encrypt_type":"KLAP","http_port":80}}}"#),
            ip,
        )
        .unwrap();
        assert_eq!(f.title, "Kasa HS300");
        let hub = parse_tdp(
            &answer(r#"{"error_code":0,"result":{"device_type":"SMART.TAPOHUB","device_model":"H100(EU)","mac":"AA-BB-CC-00-00-50","mgt_encrypt_schm":{"encrypt_type":"AES","http_port":80}}}"#),
            ip,
        )
        .unwrap();
        assert!(hub.not_covered.unwrap().contains("hub"));
        let tpap = parse_tdp(
            &answer(r#"{"error_code":0,"result":{"device_type":"SMART.KASAPLUG","device_model":"KP125M(US)","mac":"AA-BB-CC-00-00-60","mgt_encrypt_schm":{"encrypt_type":"TPAP","http_port":80}}}"#),
            ip,
        )
        .unwrap();
        assert!(tpap.not_covered.unwrap().contains("TPAP"));
        assert!(parse_tdp(b"short", ip).is_none());
        assert!(parse_tdp(&answer(r#"{"error_code":-1}"#), ip).is_none());
    }

    #[test]
    fn answers_to_the_legacy_discovery() {
        let v: Value = serde_json::from_str(include_str!("../tests/fixtures/hs110.json")).unwrap();
        let data = crypto::xor_encrypt(v.to_string().as_bytes());
        let f = parse_legacy(&data, "192.168.1.20:9999".parse().unwrap()).unwrap();
        assert_eq!(f.way, Way::Legacy);
        assert_eq!(f.port, 9999);
        assert_eq!(f.title, "some plug");
        assert_eq!(f.mac.as_deref(), Some("aabbccddeeff"));
        assert!(parse_legacy(b"\x01\x02", "192.168.1.20:9999".parse().unwrap()).is_none());
    }
}
