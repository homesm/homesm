//! CoIoT: how first-generation Shelly devices push their state. Each device
//! sends a CoAP request with Shelly's code 0.30 to the URI `/cit/s`, with
//! its status as JSON: to the multicast group 224.0.1.187, port 5683, or to
//! one address when its "CoIoT peer" is set. It does so when its state
//! changes and at least once in each period it states (Shelly's options:
//! 3332 the device's type and id, 3412 how long the report is valid, 3420 a
//! serial that grows with each change).
//!
//! The module listens on UDP port 5683 of every address, shared with other
//! programs that also allow it, in the multicast group. It sends nothing on
//! this socket.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::mpsc;

/// The group first-generation devices send to.
pub const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 1, 187);
pub const PORT: u16 = 5683;
/// The largest datagram read; a longer one is dropped.
pub const MAX_DATAGRAM: usize = 4096;
/// Options read from one message, at most.
const MAX_OPTIONS: usize = 32;

const OPT_URI_PATH: u32 = 11;
const OPT_DEVID: u32 = 3332;
const OPT_VALIDITY: u32 = 3412;
const OPT_SERIAL: u32 = 3420;
/// Shelly's code for a status published by the device (0.30), and CoAP's
/// 2.05 Content, with which a device answers a request.
const CODE_PUBLISH: u8 = 30;
const CODE_CONTENT: u8 = 69;

/// One CoIoT message.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// `SHSW-PM#A4CF12F45678#2`: type, id and protocol version.
    pub device: String,
    /// How long the report is valid: the longest time to the next one.
    pub validity: Option<Duration>,
    pub serial: Option<u16>,
    /// `cit/s` for a status.
    pub path: String,
    pub payload: Vec<u8>,
}

impl Message {
    /// The id part of the device's name: 12 or 6 hexadecimal digits, lower
    /// case.
    pub fn device_hex(&self) -> Option<String> {
        let mut parts = self.device.split('#');
        let _kind = parts.next()?;
        let id = parts.next()?.to_ascii_lowercase();
        let version = parts.next().unwrap_or("1");
        let ok = (id.len() == 12 || id.len() == 6) && id.chars().all(|c| c.is_ascii_hexdigit());
        // Version 1 (firmware before 1.8.0) numbers its values otherwise.
        (ok && version == "2").then_some(id)
    }

    /// The device has this MAC address (12 hexadecimal digits).
    pub fn is_from(&self, mac: &str) -> bool {
        self.device_hex().is_some_and(|id| {
            if id.len() == 12 {
                id == mac
            } else {
                mac.ends_with(&id)
            }
        })
    }
}

/// Validity as the device sends it: in tenths of a second when the lowest
/// bit is 0, in units of 4 seconds when it is 1.
pub fn validity(v: u16) -> Duration {
    if v & 1 == 0 {
        Duration::from_millis(u64::from(v) * 100)
    } else {
        Duration::from_secs(u64::from(v) * 4)
    }
}

fn uint(b: &[u8]) -> Option<u32> {
    if b.len() > 4 {
        return None;
    }
    Some(b.iter().fold(0u32, |a, x| (a << 8) | u32::from(*x)))
}

/// An extended option delta or length (13: one more byte, 14: two more).
fn ext(nibble: u8, p: &[u8], pos: &mut usize) -> Option<u32> {
    match nibble {
        13 => {
            let b = *p.get(*pos)?;
            *pos += 1;
            Some(13 + u32::from(b))
        }
        14 => {
            let b = u16::from_be_bytes([*p.get(*pos)?, *p.get(*pos + 1)?]);
            *pos += 2;
            Some(269 + u32::from(b))
        }
        15 => None,
        n => Some(u32::from(n)),
    }
}

/// Reads a CoIoT status: a CoAP message with code 0.30 or 2.05 that names
/// a device. `None` for anything else.
pub fn parse(p: &[u8]) -> Option<Message> {
    let first = *p.first()?;
    if first >> 6 != 1 {
        return None;
    }
    let tkl = usize::from(first & 0x0f);
    let code = *p.get(1)?;
    if code != CODE_PUBLISH && code != CODE_CONTENT {
        return None;
    }
    let mut pos = 4 + tkl;
    if pos > p.len() {
        return None;
    }
    let mut number = 0u32;
    let mut m = Message {
        device: String::new(),
        validity: None,
        serial: None,
        path: String::new(),
        payload: Vec::new(),
    };
    for _ in 0..MAX_OPTIONS {
        let Some(&b) = p.get(pos) else {
            break;
        };
        if b == 0xff {
            m.payload = p.get(pos + 1..)?.to_vec();
            break;
        }
        pos += 1;
        let delta = ext(b >> 4, p, &mut pos)?;
        let len = ext(b & 0x0f, p, &mut pos)? as usize;
        number += delta;
        let value = p.get(pos..pos + len)?;
        pos += len;
        match number {
            OPT_URI_PATH => {
                if !m.path.is_empty() {
                    m.path.push('/');
                }
                m.path.push_str(&String::from_utf8_lossy(value));
            }
            OPT_DEVID => m.device = String::from_utf8_lossy(value).chars().take(64).collect(),
            OPT_VALIDITY => {
                m.validity = uint(value).and_then(|v| u16::try_from(v).ok()).map(validity);
            }
            OPT_SERIAL => m.serial = uint(value).and_then(|v| u16::try_from(v).ok()),
            _ => {}
        }
    }
    (!m.device.is_empty()).then_some(m)
}

/// The socket: port `port` of every address, shared with other programs,
/// in the CoIoT group where the machine allows it (a machine without
/// multicast still hears devices whose CoIoT peer is set to it).
pub fn bind(port: u16) -> io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    if let Err(e) = s.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED) {
        tracing::warn!("CoIoT: joining {GROUP} failed ({e}); only devices sending to this machine are heard");
    }
    UdpSocket::from_std(s.into())
}

/// Reads CoIoT messages until the receiver closes and passes each status on
/// with the address it came from. A message the module cannot take at once
/// is dropped: the device reports again within its period.
pub async fn listen(socket: UdpSocket, tx: mpsc::Sender<(IpAddr, Message)>) {
    let mut buf = vec![0u8; MAX_DATAGRAM + 1];
    loop {
        let (n, from) = match socket.recv_from(&mut buf).await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!("CoIoT: {e}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        if n > MAX_DATAGRAM {
            continue;
        }
        let Some(m) = parse(&buf[..n]) else {
            continue;
        };
        if m.path != "cit/s" && !m.path.is_empty() {
            continue;
        }
        if tx.is_closed() {
            return;
        }
        let _ = tx.try_send((from.ip(), m));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A status as a first-generation device publishes it.
    pub fn status(device: &str, validity: u16, serial: u16, payload: &str) -> Vec<u8> {
        let mut p = vec![0x50, CODE_PUBLISH, 0x12, 0x34];
        let mut last = 0u32;
        let mut opt = |p: &mut Vec<u8>, n: u32, v: &[u8]| {
            let delta = n - last;
            last = n;
            let (dn, dx): (u8, Vec<u8>) = if delta >= 269 {
                (14, ((delta - 269) as u16).to_be_bytes().to_vec())
            } else if delta >= 13 {
                (13, vec![(delta - 13) as u8])
            } else {
                (delta as u8, Vec::new())
            };
            let (ln, lx): (u8, Vec<u8>) = if v.len() >= 13 {
                (13, vec![(v.len() - 13) as u8])
            } else {
                (v.len() as u8, Vec::new())
            };
            p.push((dn << 4) | ln);
            p.extend(dx);
            p.extend(lx);
            p.extend(v);
        };
        opt(&mut p, OPT_URI_PATH, b"cit");
        opt(&mut p, OPT_URI_PATH, b"s");
        opt(&mut p, OPT_DEVID, device.as_bytes());
        opt(&mut p, OPT_VALIDITY, &validity.to_be_bytes());
        opt(&mut p, OPT_SERIAL, &serial.to_be_bytes());
        p.push(0xff);
        p.extend(payload.as_bytes());
        p
    }

    #[test]
    fn a_status_is_read() {
        let p = status("SHSW-PM#A4CF12F45678#2", 77, 9, r#"{"G":[[0,1101,1]]}"#);
        let m = parse(&p).unwrap();
        assert_eq!(m.path, "cit/s");
        assert_eq!(m.device, "SHSW-PM#A4CF12F45678#2");
        assert_eq!(m.serial, Some(9));
        assert_eq!(m.validity, Some(Duration::from_secs(77 * 4)));
        assert_eq!(m.payload, br#"{"G":[[0,1101,1]]}"#);
        assert!(m.is_from("a4cf12f45678"));
        assert!(!m.is_from("a4cf12f45679"));
    }

    #[test]
    fn validity_has_two_scales() {
        assert_eq!(validity(600), Duration::from_secs(60));
        assert_eq!(validity(2), Duration::from_millis(200));
        assert_eq!(validity(3), Duration::from_secs(12));
        assert_eq!(validity(11), Duration::from_secs(44));
    }

    #[test]
    fn short_ids_and_old_versions() {
        let m = parse(&status("SHHT-1#5E3F60#2", 600, 1, "{}")).unwrap();
        assert!(m.is_from("5c2b3d5e3f60"));
        let old = parse(&status("SHSW-1#A020A6146209#1", 600, 1, "{}")).unwrap();
        assert_eq!(old.device_hex(), None, "version 1 is not read");
    }

    #[test]
    fn other_packets_are_refused() {
        assert!(parse(&[]).is_none());
        // A CoAP GET is not a status.
        let mut get = status("SHSW-PM#A4CF12F45678#2", 77, 9, "{}");
        get[1] = 1;
        assert!(parse(&get).is_none());
        // Cut short inside an option.
        let p = status("SHSW-PM#A4CF12F45678#2", 77, 9, "{}");
        assert!(parse(&p[..12]).is_none());
        // Not CoAP version 1.
        let mut v2 = p.clone();
        v2[0] = 0x90;
        assert!(parse(&v2).is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_socket_hears_a_device() {
        let Ok(socket) = bind(0) else {
            return;
        };
        let port = socket.local_addr().unwrap().port();
        let (tx, mut rx) = mpsc::channel(4);
        tokio::spawn(listen(socket, tx));
        let dev = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        dev.send_to(b"not coap", (Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let p = status("SHSW-PM#A4CF12F45678#2", 77, 9, r#"{"G":[]}"#);
        dev.send_to(&p, (Ipv4Addr::LOCALHOST, port)).await.unwrap();
        let (from, m) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(from, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(m.serial, Some(9));
    }
}
