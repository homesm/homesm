//! The router's outer IPv4 address, asked of the router itself: NAT-PMP
//! (RFC 6886, opcode 0) at the default gateway, else UPnP IGD's
//! `GetExternalIPAddress` (the UPnP module's own reading, called without
//! the module) of the router at the default gateway, or, when that is not
//! known, of the one router that answered. Nothing is opened or mapped.
//!
//! Limits: NAT-PMP asks up to four times, 250 ms, then 500 ms, 1 s and 2 s
//! apart (3.75 s in all), and reads one answer of up to 16 bytes from the
//! gateway's address only; the IGD search listens 2 s, and the whole IGD
//! question ends after 15 s ([`homesm_upnp::igd::MAX_TOTAL`]).

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;

/// NAT-PMP's port on the gateway.
pub const NATPMP_PORT: u16 = 5351;
/// How long the IGD search listens.
pub const IGD_WAIT: Duration = Duration::from_secs(2);
const TRIES: [u64; 4] = [250, 500, 1000, 2000];

/// The external address the NAT-PMP gateway at `gw` names.
pub async fn natpmp(gw: SocketAddr) -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok()?;
    let mut buf = [0u8; 16];
    for wait in TRIES {
        socket.send_to(&[0, 0], gw).await.ok()?;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait);
        loop {
            match tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await {
                Ok(Ok((n, from))) if from.ip() == gw.ip() => {
                    // Version 0, opcode 128, result 0, seconds, the address.
                    if n >= 12 && buf[0] == 0 && buf[1] == 128 && buf[2] == 0 && buf[3] == 0 {
                        return Some(Ipv4Addr::new(buf[8], buf[9], buf[10], buf[11]));
                    }
                    if n >= 4 && buf[1] == 128 {
                        // The gateway speaks NAT-PMP and refuses: no address.
                        return None;
                    }
                }
                Ok(Ok(_)) => continue,
                Ok(Err(_)) => return None,
                Err(_) => break,
            }
        }
    }
    None
}

/// Where the router is asked: the NAT-PMP gateway, the SSDP address, and
/// the default gateway an IGD answer must come from.
#[derive(Debug, Clone, Copy)]
pub struct Router {
    pub natpmp: Option<SocketAddr>,
    pub ssdp: Option<SocketAddr>,
    pub gateway: Option<Ipv4Addr>,
}

impl Router {
    /// This machine's: its default gateway, the SSDP group.
    pub fn here() -> Router {
        let gw = crate::address::default_gateway();
        Router {
            natpmp: gw.map(|g| SocketAddr::from((g, NATPMP_PORT))),
            ssdp: Some(SocketAddr::V4(homesm_modkit::ssdp::GROUP)),
            gateway: gw,
        }
    }

    /// The router's outer address, or none when it does not say.
    pub async fn outer(&self) -> Option<Ipv4Addr> {
        if let Some(gw) = self.natpmp
            && let Some(ip) = natpmp(gw).await
        {
            return Some(ip);
        }
        match self.ssdp {
            Some(to) => homesm_upnp::igd::external_ipv4(to, IGD_WAIT, self.gateway).await,
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[tokio::test]
    async fn a_natpmp_gateway_names_its_address() {
        let gw = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let at = gw.local_addr().unwrap();
        tokio::spawn(async move {
            let mut b = [0u8; 16];
            // The first question is lost.
            let _ = gw.recv_from(&mut b).await.unwrap();
            let (n, from) = gw.recv_from(&mut b).await.unwrap();
            assert_eq!(&b[..n], &[0, 0]);
            let answer = [0, 128, 0, 0, 0, 0, 1, 0, 100, 64, 3, 4];
            gw.send_to(&answer, from).await.unwrap();
        });
        assert_eq!(natpmp(at).await, Some(Ipv4Addr::new(100, 64, 3, 4)));
    }

    #[tokio::test]
    async fn a_silent_or_refusing_gateway_names_nothing() {
        let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let started = std::time::Instant::now();
        assert_eq!(natpmp(silent.local_addr().unwrap()).await, None);
        assert!(started.elapsed() < Duration::from_secs(5));
        let gw = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let at = gw.local_addr().unwrap();
        tokio::spawn(async move {
            let mut b = [0u8; 16];
            let (_, from) = gw.recv_from(&mut b).await.unwrap();
            // Result 3: network failure.
            gw.send_to(&[0, 128, 0, 3, 0, 0, 0, 0], from).await.unwrap();
        });
        assert_eq!(natpmp(at).await, None);
        // Neither way answers: no verdict.
        let r = Router {
            natpmp: Some(silent.local_addr().unwrap()),
            ssdp: Some(silent.local_addr().unwrap()),
            gateway: None,
        };
        assert_eq!(r.outer().await, None);
    }
}
