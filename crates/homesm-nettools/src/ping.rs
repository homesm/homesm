//! Whether an address answers: ICMP echo requests (a ping) on an
//! unprivileged ICMP socket where the system allows it (Linux for the
//! groups in `net.ipv4.ping_group_range`, macOS), else a TCP connection to
//! a few ports, where a refused connection counts as an answer too: only a
//! machine that is there refuses.
//!
//! A round sends [`COUNT`] echo requests, the next one as soon as the one
//! before is answered or after [`WAIT`]; the machine answers when one of
//! them comes back.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::Instant;

/// Echo requests in one round.
pub const COUNT: u32 = 3;
/// How long one echo request waits for its answer.
pub const WAIT: Duration = Duration::from_secs(1);
/// How long a host name may take to look up.
const LOOKUP: Duration = Duration::from_secs(2);
/// The ports a TCP round knocks on, at once.
pub const TCP_PORTS: [u16; 4] = [80, 443, 22, 7];
/// The bytes after the echo header: a fixed mark and the round's own number.
const PAYLOAD: usize = 16;
/// The largest packet read back.
const MAX_PACKET: usize = 256;

/// How a round asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Icmp,
    Tcp,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Icmp => "icmp",
            Method::Tcp => "tcp",
        }
    }
}

/// What a round found.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub sent: u32,
    pub answered: u32,
    /// The mean time an answer took to come back.
    pub round_trip: Option<Duration>,
}

impl Answer {
    pub fn reachable(&self) -> bool {
        self.answered > 0
    }
    /// The share of requests not answered, in per cent.
    pub fn loss(&self) -> f64 {
        if self.sent == 0 {
            return 100.0;
        }
        f64::from(self.sent - self.answered) * 100.0 / f64::from(self.sent)
    }
}

/// The internet checksum (RFC 1071) of an ICMPv4 message.
pub fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    for pair in data.chunks(2) {
        let word = u16::from_be_bytes([pair[0], pair.get(1).copied().unwrap_or(0)]);
        sum += u32::from(word);
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// An echo request: ICMPv4 type 8 or ICMPv6 type 128. The kernel sets the
/// identifier of an unprivileged socket, and for IPv6 the checksum.
pub fn echo_request(v6: bool, seq: u16, payload: &[u8; PAYLOAD]) -> Vec<u8> {
    let mut p = vec![if v6 { 128 } else { 8 }, 0, 0, 0, 0, 0];
    p.extend(seq.to_be_bytes());
    p.extend(payload);
    if !v6 {
        let c = checksum(&p);
        p[2..4].copy_from_slice(&c.to_be_bytes());
    }
    p
}

/// The sequence number of an echo reply that carries `payload`. A socket of
/// macOS gives the IPv4 header before the ICMP message; Linux does not.
pub fn echo_reply(v6: bool, packet: &[u8], payload: &[u8; PAYLOAD]) -> Option<u16> {
    let icmp = if !v6 && packet.first().is_some_and(|b| b >> 4 == 4) {
        let ihl = usize::from(packet[0] & 0x0f) * 4;
        packet.get(ihl..)?
    } else {
        packet
    };
    let reply = if v6 { 129 } else { 0 };
    if icmp.len() < 8 + PAYLOAD || icmp[0] != reply || icmp[1] != 0 {
        return None;
    }
    (icmp[8..8 + PAYLOAD] == payload[..]).then(|| u16::from_be_bytes([icmp[6], icmp[7]]))
}

/// The address of a host: an address as it is, a name looked up (IPv4
/// first).
pub async fn resolve(host: &str) -> io::Result<IpAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ip);
    }
    let found: Vec<SocketAddr> = tokio::time::timeout(LOOKUP, tokio::net::lookup_host((host, 0)))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{host} was not looked up in time"),
            )
        })??
        .collect();
    found
        .iter()
        .find(|a| a.is_ipv4())
        .or_else(|| found.first())
        .map(SocketAddr::ip)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{host} has no address")))
}

/// An unprivileged ICMP socket to `ip`; `PermissionDenied` where the
/// system does not allow one for this user.
fn icmp_socket(ip: IpAddr) -> io::Result<UdpSocket> {
    let (domain, protocol) = match ip {
        IpAddr::V4(_) => (Domain::IPV4, Protocol::ICMPV4),
        IpAddr::V6(_) => (Domain::IPV6, Protocol::ICMPV6),
    };
    let s = Socket::new(domain, Type::DGRAM, Some(protocol)).map_err(|e| {
        if matches!(e.raw_os_error(), Some(1 | 13)) || e.kind() == io::ErrorKind::PermissionDenied {
            io::Error::new(io::ErrorKind::PermissionDenied, e.to_string())
        } else {
            e
        }
    })?;
    s.set_nonblocking(true)?;
    let std: std::net::UdpSocket = s.into();
    let socket = UdpSocket::from_std(std)?;
    Ok(socket)
}

/// Whether this system lets this user open an unprivileged ICMP socket.
pub fn icmp_allowed() -> bool {
    match icmp_socket(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)) {
        Ok(_) => true,
        Err(e) => {
            tracing::debug!("no unprivileged ICMP socket: {e}");
            false
        }
    }
}

async fn icmp_round(ip: IpAddr, count: u32, wait: Duration) -> io::Result<Answer> {
    let socket = icmp_socket(ip)?;
    socket.connect(SocketAddr::new(ip, 0)).await?;
    let v6 = ip.is_ipv6();
    let mut payload = [0u8; PAYLOAD];
    payload[..8].copy_from_slice(b"homesm-p");
    homesm_base::ids::fill(&mut payload[8..]).map_err(io::Error::other)?;
    let mut answer = Answer {
        sent: 0,
        answered: 0,
        round_trip: None,
    };
    let mut total = Duration::ZERO;
    let mut buf = [0u8; MAX_PACKET];
    for seq in 1..=count {
        let seq = seq as u16;
        let at = Instant::now();
        if socket.send(&echo_request(v6, seq, &payload)).await.is_err() {
            // No route to it now: unanswered, like a lost one.
            answer.sent += 1;
            tokio::time::sleep(wait).await;
            continue;
        }
        answer.sent += 1;
        let until = at + wait;
        loop {
            match tokio::time::timeout_at(until, socket.recv(&mut buf)).await {
                Ok(Ok(n)) => {
                    if echo_reply(v6, &buf[..n], &payload) == Some(seq) {
                        answer.answered += 1;
                        total += at.elapsed();
                        break;
                    }
                }
                // An ICMP error for an earlier request (unreachable): unanswered.
                Ok(Err(_)) => {}
                Err(_) => break,
            }
            if Instant::now() >= until {
                break;
            }
        }
    }
    if answer.answered > 0 {
        answer.round_trip = Some(total / answer.answered);
    }
    Ok(answer)
}

async fn knock(addr: SocketAddr, wait: Duration) -> bool {
    match tokio::time::timeout(wait, TcpStream::connect(addr)).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => e.kind() == io::ErrorKind::ConnectionRefused,
        Err(_) => false,
    }
}

async fn tcp_round(ip: IpAddr, count: u32, wait: Duration) -> Answer {
    let mut answer = Answer {
        sent: 0,
        answered: 0,
        round_trip: None,
    };
    let mut total = Duration::ZERO;
    for _ in 0..count {
        let at = Instant::now();
        answer.sent += 1;
        let tries = TCP_PORTS.map(|p| Box::pin(knock(SocketAddr::new(ip, p), wait)));
        let mut pending: Vec<_> = tries.into_iter().collect();
        let mut answered = false;
        while !pending.is_empty() {
            let (ok, _, rest) = futures_util::future::select_all(pending).await;
            if ok {
                answered = true;
                break;
            }
            pending = rest;
        }
        if answered {
            answer.answered += 1;
            total += at.elapsed();
        } else if let Some(left) = wait.checked_sub(at.elapsed()) {
            tokio::time::sleep(left).await;
        }
    }
    if answer.answered > 0 {
        answer.round_trip = Some(total / answer.answered);
    }
    answer
}

/// One round to `ip`. An ICMP round that the system refuses becomes a TCP
/// round, and `method` says so from then on.
pub async fn round(ip: IpAddr, method: &mut Method, count: u32, wait: Duration) -> Answer {
    if *method == Method::Icmp {
        match icmp_round(ip, count, wait).await {
            Ok(a) => return a,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                tracing::info!("ICMP is not allowed here ({e}); answers are asked for over TCP");
                *method = Method::Tcp;
            }
            Err(e) => {
                tracing::debug!("an ICMP round to {ip} failed: {e}");
                return Answer {
                    sent: count,
                    answered: 0,
                    round_trip: None,
                };
            }
        }
    }
    tcp_round(ip, count, wait).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn echo_requests_carry_their_checksum() {
        let payload = *b"homesm-p01234567";
        let p = echo_request(false, 3, &payload);
        assert_eq!(p[0], 8);
        assert_eq!(&p[6..8], &[0, 3]);
        // A message with its checksum in place sums to zero.
        assert_eq!(checksum(&p), 0);
        let p6 = echo_request(true, 1, &payload);
        assert_eq!(p6[0], 128);
        assert_eq!(&p6[2..4], &[0, 0]);
    }

    #[test]
    fn echo_replies_are_matched_by_their_payload() {
        let payload = *b"homesm-p01234567";
        let mut reply = echo_request(false, 2, &payload);
        reply[0] = 0;
        assert_eq!(echo_reply(false, &reply, &payload), Some(2));
        // With the IPv4 header in front, as macOS gives it.
        let mut with_ip = vec![0x45; 1];
        with_ip.extend([0u8; 19]);
        with_ip.extend(&reply);
        assert_eq!(echo_reply(false, &with_ip, &payload), Some(2));
        assert_eq!(echo_reply(false, &reply, b"another-payload!"), None);
        let mut v6 = echo_request(true, 7, &payload);
        v6[0] = 129;
        assert_eq!(echo_reply(true, &v6, &payload), Some(7));
        assert_eq!(echo_reply(false, &reply[..10], &payload), None);
    }

    #[test]
    fn loss_is_the_share_unanswered() {
        let a = Answer {
            sent: 3,
            answered: 2,
            round_trip: Some(Duration::from_millis(4)),
        };
        assert!(a.reachable());
        assert!((a.loss() - 33.333).abs() < 0.01);
    }

    #[tokio::test]
    async fn this_machine_answers() {
        let mut method = if icmp_allowed() { Method::Icmp } else { Method::Tcp };
        let a = round(
            "127.0.0.1".parse().unwrap(),
            &mut method,
            2,
            Duration::from_millis(500),
        )
        .await;
        assert!(a.reachable(), "{method:?}: {a:?}");
        let mut tcp = Method::Tcp;
        let a = round(
            "127.0.0.1".parse().unwrap(),
            &mut tcp,
            1,
            Duration::from_millis(500),
        )
        .await;
        assert!(a.reachable());
        assert_eq!(resolve("127.0.0.1").await.unwrap(), IpAddr::from([127, 0, 0, 1]));
    }
}
