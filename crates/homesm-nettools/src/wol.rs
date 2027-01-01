//! Wake on LAN: the magic packet (six bytes of 0xFF, then the MAC address
//! sixteen times) in a UDP datagram to the broadcast address, which every
//! network adapter on the home network sees, a sleeping one included.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;

/// The port a magic packet goes to unless the person says otherwise
/// (discard; 7 is the other one adapters listen on).
pub const PORT: u16 = 9;
/// Each wake sends the packet this many times, this far apart: an adapter
/// that is waking misses one now and then.
const TIMES: usize = 3;
const APART: Duration = Duration::from_millis(100);

/// A MAC address from `aa:bb:cc:dd:ee:ff`, `aa-bb-…` or `aabbccddeeff`.
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let hex: String = s
        .trim()
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '.'))
        .collect();
    if hex.len() != 12 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    // A group address (the lowest bit of the first byte) is no adapter's.
    (mac != [0; 6] && mac[0] & 1 == 0).then_some(mac)
}

/// The MAC address written `aa:bb:cc:dd:ee:ff`.
pub fn format_mac(mac: &[u8; 6]) -> String {
    mac.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

pub fn magic(mac: &[u8; 6]) -> [u8; 102] {
    let mut p = [0xffu8; 102];
    for i in 0..16 {
        p[6 + i * 6..12 + i * 6].copy_from_slice(mac);
    }
    p
}

/// Sends the magic packet for `mac` to `to` (the broadcast address unless
/// the person gave another, such as a network's own broadcast address).
pub async fn wake(mac: &[u8; 6], to: SocketAddr) -> io::Result<()> {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))).await?;
    socket.set_broadcast(true)?;
    let packet = magic(mac);
    for i in 0..TIMES {
        if i > 0 {
            tokio::time::sleep(APART).await;
        }
        socket.send_to(&packet, to).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn macs_are_read_in_any_usual_spelling() {
        let mac = [0x00, 0x11, 0x32, 0xab, 0xcd, 0xef];
        assert_eq!(parse_mac("00:11:32:AB:CD:EF"), Some(mac));
        assert_eq!(parse_mac("00-11-32-ab-cd-ef"), Some(mac));
        assert_eq!(parse_mac("001132abcdef"), Some(mac));
        assert_eq!(parse_mac("0011.32ab.cdef"), Some(mac));
        assert_eq!(parse_mac("00:11:32:ab:cd"), None);
        assert_eq!(parse_mac("01:00:5e:00:00:01"), None);
        assert_eq!(parse_mac("00:00:00:00:00:00"), None);
        assert_eq!(format_mac(&mac), "00:11:32:ab:cd:ef");
    }

    #[test]
    fn the_magic_packet_repeats_the_mac_sixteen_times() {
        let mac = [1, 2, 3, 4, 5, 6];
        let p = magic(&mac);
        assert_eq!(&p[..6], &[0xff; 6]);
        assert!(p[6..].chunks(6).all(|c| c == mac));
    }

    #[tokio::test]
    async fn a_wake_sends_the_packet_three_times() {
        let listener = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let to = listener.local_addr().unwrap();
        let mac = [0x00, 0x11, 0x32, 0xab, 0xcd, 0xef];
        wake(&mac, to).await.unwrap();
        let mut buf = [0u8; 200];
        for _ in 0..3 {
            let n = listener.recv(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], &magic(&mac)[..]);
        }
    }
}
