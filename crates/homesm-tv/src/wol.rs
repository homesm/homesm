//! Wake-on-LAN: the magic packet that turns on a TV that is off (six bytes
//! of 0xff, then its network address sixteen times), sent as a UDP
//! broadcast to port 9, twice for each address the TV has, since a
//! datagram may be lost. The TV must allow it (LG: "Turn on via Wi-Fi" or
//! "Mobile TV On"; Samsung: "Power On with Mobile"; Android TVs: their
//! network standby).
//!
//! A TV's address is learned while it is on: from what it reports, else
//! from this machine's neighbour table (`/proc/net/arp` on Linux) for the
//! address it was reached at.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

use tokio::net::UdpSocket;

/// Where magic packets go.
pub const BROADCAST: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, 9));
/// Copies of the packet sent for each address.
const COPIES: usize = 2;

/// The magic packet for `mac` (`aa:bb:cc:dd:ee:ff`).
pub fn packet(mac: &str) -> Option<[u8; 102]> {
    let bytes: Vec<u8> = mac
        .split(':')
        .map(|h| u8::from_str_radix(h, 16).ok())
        .collect::<Option<_>>()?;
    if bytes.len() != 6 {
        return None;
    }
    let mut p = [0xffu8; 102];
    for i in 0..16 {
        p[6 + i * 6..12 + i * 6].copy_from_slice(&bytes);
    }
    Some(p)
}

/// Sends the magic packets for `macs` to `to`; how many went out.
pub async fn wake(macs: &[String], to: SocketAddr) -> std::io::Result<usize> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;
    let mut sent = 0;
    for p in macs.iter().filter_map(|m| packet(m)) {
        for _ in 0..COPIES {
            socket.send_to(&p, to).await?;
        }
        sent += 1;
    }
    Ok(sent)
}

/// The network address this machine last saw for `ip`, from Linux's
/// neighbour table; none elsewhere or when it is not there.
pub fn neighbour(ip: &str) -> Option<String> {
    let table = std::fs::read_to_string("/proc/net/arp").ok()?;
    from_table(&table, ip)
}

/// `IP address  HW type  Flags  HW address  Mask  Device`, one line each.
fn from_table(table: &str, ip: &str) -> Option<String> {
    table.lines().skip(1).find_map(|l| {
        let cols: Vec<&str> = l.split_whitespace().collect();
        // Flags 0x2: the entry is complete.
        (cols.first() == Some(&ip) && cols.get(2) != Some(&"0x0"))
            .then(|| cols.get(3).and_then(|m| crate::store::mac(m)))
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn a_magic_packet() {
        let p = packet("a8:23:7f:12:34:56").unwrap();
        assert_eq!(&p[..6], &[0xff; 6]);
        assert_eq!(&p[6..12], &[0xa8, 0x23, 0x7f, 0x12, 0x34, 0x56]);
        assert_eq!(&p[96..102], &[0xa8, 0x23, 0x7f, 0x12, 0x34, 0x56]);
        assert!(packet("a8:23:7f").is_none());
        assert!(packet("zz:23:7f:12:34:56").is_none());
    }

    #[test]
    fn the_neighbour_table() {
        // text-spaces: meant
        let t = "IP address       HW type     Flags       HW address            Mask     Device\n\
                 192.168.1.30     0x1         0x2         a8:23:7f:12:34:56     *        eth0\n\
                 192.168.1.31     0x1         0x0         00:00:00:00:00:00     *        eth0\n";
        assert_eq!(
            from_table(t, "192.168.1.30").as_deref(),
            Some("a8:23:7f:12:34:56")
        );
        assert_eq!(from_table(t, "192.168.1.31"), None);
        assert_eq!(from_table(t, "192.168.1.3"), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn packets_are_sent() {
        let rx = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let to = rx.local_addr().unwrap();
        let n = wake(&["a8:23:7f:12:34:56".into(), "bad".into()], to)
            .await
            .unwrap();
        assert_eq!(n, 1);
        let mut buf = [0u8; 200];
        let (len, _) = rx.recv_from(&mut buf).await.unwrap();
        assert_eq!(len, 102);
    }
}
