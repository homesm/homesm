//! The Linux side: the kernel's neighbour table over rtnetlink (one dump,
//! then its changes pushed through the `RTMGRP_NEIGH` multicast group, no
//! privilege), unprivileged probes that make the kernel resolve an address
//! (a UDP datagram that triggers ARP for IPv4 or a neighbour solicitation
//! for IPv6), and, where the module holds `CAP_NET_RAW`, a packet socket
//! the kernel delivers only ARP frames to, so a phone that joins is heard
//! within a second. No netlink or packet-filter library: the few messages
//! are written and read as bytes, as the core's `interfaces.rs` does for
//! nl80211.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, OwnedFd};

use nix::sys::socket::{self, AddressFamily, MsgFlags, NetlinkAddr, SockFlag, SockProtocol, SockType};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::net::UdpSocket;

use crate::tracker::{Heard, Mac, Neigh};

/// The port a probe's datagram is sent to: Discard (RFC 863). Nothing need
/// listen there; the point is to make the kernel resolve the address.
const PROBE_PORT: u16 = 9;
/// The most addresses one sweep covers, and how many a second.
pub const SWEEP_MAX: usize = 1_024;
pub const SWEEP_PER_SECOND: usize = 50;

// ---- rtnetlink constants (linux/neighbour.h, linux/rtnetlink.h) ----
const RTM_GETNEIGH: u16 = 30;
const RTM_NEWNEIGH: u16 = 28;
const RTM_DELNEIGH: u16 = 29;
const NLM_F_REQUEST: u16 = 0x1;
const NLM_F_DUMP: u16 = 0x300;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NDA_DST: u16 = 1;
const NDA_LLADDR: u16 = 2;
/// The neighbour states that mean the kernel has a usable answer (a MAC):
/// reachable, stale, delay, probe, permanent or no-ARP.
const NUD_ANSWERED: u16 = 0x02 | 0x04 | 0x08 | 0x10 | 0x80 | 0x40;
/// `RTMGRP_NEIGH`: the multicast group of neighbour-table changes.
const RTMGRP_NEIGH: u32 = 0x4;
const NLMSG_HDR: usize = 16;
const NDMSG: usize = 12;
const AF_INET: u8 = 2;
const AF_INET6: u8 = 10;

/// `CAP_NET_RAW` in a capability bitmask (bit 13).
const CAP_NET_RAW: u64 = 1 << 13;
const ETH_P_ARP: u16 = 0x0806;

/// The sockets the module reads, opened once at start.
pub struct Sockets {
    /// The rtnetlink socket; `None` when it could not be opened, and the
    /// table is then read from `/proc/net/arp` on each probe round.
    pub neigh: Option<Netlink>,
    /// Where the table comes from, for the health, when it is not rtnetlink.
    pub table: Option<String>,
    /// The ARP arrival listener, where `CAP_NET_RAW` let it open.
    pub listener: Option<ArpListener>,
    pub prober: Prober,
    /// Whether the module holds `CAP_NET_RAW` (full mode).
    pub capable: bool,
    /// Why the listener is not there, for the health, when it is not.
    pub reduced: Option<String>,
    /// This machine's IPv4 networks, for the sweep.
    pub nets: Vec<(Ipv4Addr, u8)>,
}

/// Opens the neighbour-table socket and the prober (both unprivileged), and
/// the ARP listener where the capability allows it.
pub async fn open() -> io::Result<Sockets> {
    let (neigh, table) = match Netlink::open() {
        Ok(n) => (Some(n), None),
        Err(e) => (
            None,
            Some(format!(
                "the neighbour table is read from /proc/net/arp on each probe round, IPv4 \
                 only (rtnetlink did not open: {e})"
            )),
        ),
    };
    let prober = Prober::open().await?;
    let nets = own_networks();
    let (listener, capable, reduced) = match ArpListener::open() {
        Ok(l) => (Some(l), true, None),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => (
            None,
            false,
            Some(
                "runs in reduced mode: it reads the neighbour table and probes over UDP, but \
                 cannot listen for arrivals (it needs CAP_NET_RAW)"
                    .to_owned(),
            ),
        ),
        Err(e) => (
            None,
            has_cap_net_raw(),
            Some(format!("the arrival listener did not open: {e}")),
        ),
    };
    Ok(Sockets {
        neigh,
        table,
        listener,
        prober,
        capable,
        reduced,
        nets,
    })
}

/// Whether this process's effective capabilities include `CAP_NET_RAW`,
/// read from `/proc/self/status`.
pub fn has_cap_net_raw() -> bool {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return false;
    };
    status
        .lines()
        .find_map(|l| l.strip_prefix("CapEff:"))
        .and_then(|v| u64::from_str_radix(v.trim(), 16).ok())
        .is_some_and(|caps| caps & CAP_NET_RAW != 0)
}

// ------------------------------------------------------------ neighbour table

/// The rtnetlink socket: a dump of the neighbour table, then its changes as
/// the kernel reports them. Reading and asking for a dump both take `&self`
/// (the sequence number is atomic), so one task can read while another asks.
pub struct Netlink {
    fd: AsyncFd<OwnedFd>,
    seq: std::sync::atomic::AtomicU32,
}

impl Netlink {
    fn open() -> io::Result<Netlink> {
        let fd = socket::socket(
            AddressFamily::Netlink,
            SockType::Raw,
            SockFlag::SOCK_CLOEXEC | SockFlag::SOCK_NONBLOCK,
            SockProtocol::NetlinkRoute,
        )
        .map_err(errno)?;
        // Bind to the neighbour group: changes arrive without being asked for.
        socket::bind(fd.as_raw_fd(), &NetlinkAddr::new(0, RTMGRP_NEIGH)).map_err(errno)?;
        // `new` is deprecated for fds this does not own; the `OwnedFd` it
        // takes is owned for the `AsyncFd`'s lifetime, so it is sound here,
        // and `register` is `unsafe`, which the workspace forbids.
        #[allow(deprecated)]
        let fd = AsyncFd::new(fd)?;
        Ok(Netlink {
            fd,
            seq: std::sync::atomic::AtomicU32::new(0),
        })
    }

    /// Asks the kernel for the whole neighbour table; its entries then
    /// arrive through [`Netlink::recv`] like any change.
    pub fn request_dump(&self) -> io::Result<()> {
        let seq = self
            .seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        let mut msg = Vec::with_capacity(NLMSG_HDR + NDMSG);
        let len = (NLMSG_HDR + NDMSG) as u32;
        msg.extend_from_slice(&len.to_ne_bytes());
        msg.extend_from_slice(&RTM_GETNEIGH.to_ne_bytes());
        msg.extend_from_slice(&(NLM_F_REQUEST | NLM_F_DUMP).to_ne_bytes());
        msg.extend_from_slice(&seq.to_ne_bytes());
        msg.extend_from_slice(&0u32.to_ne_bytes());
        // ndmsg: family AF_UNSPEC, so both IPv4 and IPv6 are dumped.
        msg.extend_from_slice(&[0u8; NDMSG]);
        socket::send(self.fd.as_raw_fd(), &msg, MsgFlags::MSG_DONTWAIT).map_err(errno)?;
        Ok(())
    }

    /// Waits for the next datagram of neighbour messages and reads the
    /// entries it carries (both dump answers and pushed changes).
    pub async fn recv(&self) -> io::Result<Vec<Neigh>> {
        let mut buf = [0u8; 16 * 1024];
        loop {
            let mut guard = self.fd.readable().await?;
            match guard
                .try_io(|fd| socket::recv(fd.as_raw_fd(), &mut buf, MsgFlags::MSG_DONTWAIT).map_err(errno))
            {
                Ok(Ok(n)) => return Ok(parse_neigh(buf.get(..n).unwrap_or(&[]))),
                Ok(Err(e)) => return Err(e),
                Err(_would_block) => continue,
            }
        }
    }
}

/// The neighbour entries of one netlink datagram: each answered entry's
/// address and MAC. A removal (`RTM_DELNEIGH`) or an entry without a usable
/// MAC is marked not answered.
fn parse_neigh(buf: &[u8]) -> Vec<Neigh> {
    let mut out = Vec::new();
    let mut at = 0;
    while let (Some(len), Some(ty)) = (u32_at(buf, at), u16_at(buf, at + 4)) {
        let len = len as usize;
        if len < NLMSG_HDR || at + len > buf.len() {
            break;
        }
        if ty == NLMSG_DONE || ty == NLMSG_ERROR {
            at += len.next_multiple_of(4);
            continue;
        }
        if (ty == RTM_NEWNEIGH || ty == RTM_DELNEIGH)
            && let Some(n) = parse_one(&buf[at + NLMSG_HDR..at + len], ty == RTM_NEWNEIGH)
        {
            out.push(n);
        }
        at += len.next_multiple_of(4);
    }
    out
}

/// One `ndmsg` and its attributes: the address and the MAC behind it.
fn parse_one(body: &[u8], is_new: bool) -> Option<Neigh> {
    let family = *body.first()?;
    let state = u16_at(body, 8)?;
    let mut ip: Option<IpAddr> = None;
    let mut mac: Option<Mac> = None;
    let mut at = NDMSG;
    while let (Some(alen), Some(aty)) = (u16_at(body, at), u16_at(body, at + 2)) {
        let alen = alen as usize;
        if alen < 4 || at + alen > body.len() {
            break;
        }
        let data = body.get(at + 4..at + alen)?;
        match aty {
            NDA_DST => {
                ip = match family {
                    AF_INET if data.len() == 4 => {
                        Some(IpAddr::V4(Ipv4Addr::new(data[0], data[1], data[2], data[3])))
                    }
                    AF_INET6 if data.len() == 16 => {
                        let mut b = [0u8; 16];
                        b.copy_from_slice(data);
                        Some(IpAddr::V6(Ipv6Addr::from(b)))
                    }
                    _ => ip,
                };
            }
            NDA_LLADDR if data.len() == 6 => {
                let mut m = [0u8; 6];
                m.copy_from_slice(data);
                mac = Some(m);
            }
            _ => {}
        }
        at += alen.next_multiple_of(4);
    }
    let answered = is_new && mac.is_some() && state & NUD_ANSWERED != 0;
    Some(Neigh {
        ip: ip?,
        mac: mac?,
        answered,
    })
}

/// The kernel's IPv4 neighbour table as text, the fallback where rtnetlink
/// cannot be opened.
const PROC_ARP: &str = "/proc/net/arp";
/// `ATF_COM` in `/proc/net/arp`'s flags: the entry has a MAC.
const ATF_COM: u32 = 0x2;
/// Lines of `/proc/net/arp` read at most.
const PROC_ARP_LINES: usize = 1_024;

/// The entries of `/proc/net/arp` (`IP address  HW type  Flags  HW address
/// Mask  Device`): an entry is answered when it is complete (`ATF_COM`) and
/// has a MAC that is not all zeros. The file tells no state beyond that, so
/// a stale entry counts as an answer, as it does from rtnetlink.
fn parse_proc_arp(text: &str) -> Vec<Neigh> {
    text.lines()
        .skip(1)
        .take(PROC_ARP_LINES)
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let ip: Ipv4Addr = f.next()?.parse().ok()?;
            let _hw_type = f.next()?;
            let flags = u32::from_str_radix(f.next()?.trim_start_matches("0x"), 16).ok()?;
            let mut mac = [0u8; 6];
            let mut parts = f.next()?.split(':');
            for b in &mut mac {
                *b = u8::from_str_radix(parts.next()?, 16).ok()?;
            }
            if parts.next().is_some() {
                return None;
            }
            Some(Neigh {
                ip: IpAddr::V4(ip),
                mac,
                answered: flags & ATF_COM != 0 && mac != [0; 6],
            })
        })
        .collect()
}

// ------------------------------------------------------------ probes

/// Unprivileged probes: a datagram the kernel resolves the address for,
/// which refreshes the neighbour table without a raw socket.
pub struct Prober {
    v4: UdpSocket,
    v6: Option<UdpSocket>,
}

impl Prober {
    async fn open() -> io::Result<Prober> {
        let v4 = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        let v6 = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).await.ok();
        Ok(Prober { v4, v6 })
    }

    /// Sends one datagram towards `ip`, so the kernel resolves it (ARP for
    /// IPv4, a neighbour solicitation for IPv6). Errors are ignored: a
    /// probe is a nudge, not a message. A link-local IPv6 address needs a
    /// scope the table does not carry, so it is left alone.
    pub async fn probe(&self, ip: IpAddr) {
        match ip {
            IpAddr::V4(a) => {
                let _ = self.v4.send_to(&[0u8], (a, PROBE_PORT)).await;
            }
            IpAddr::V6(a) if !a.is_loopback() && (a.segments()[0] & 0xffc0) != 0xfe80 => {
                if let Some(s) = &self.v6 {
                    let _ = s.send_to(&[0u8], (a, PROBE_PORT)).await;
                }
            }
            IpAddr::V6(_) => {}
        }
    }
}

// ------------------------------------------------------------ ARP listener

/// A packet socket the kernel delivers only ARP frames to (`ETH_P_ARP`):
/// cheap when the network is quiet, and a phone that joins is heard at once
/// from its ARP. Opening it needs `CAP_NET_RAW`.
pub struct ArpListener {
    fd: AsyncFd<socket2::Socket>,
}

impl ArpListener {
    fn open() -> io::Result<ArpListener> {
        use socket2::{Domain, Protocol, Socket, Type};
        // AF_PACKET, SOCK_DGRAM (the link header is stripped), protocol
        // ETH_P_ARP in network order: the kernel delivers ARP and nothing else.
        let proto = Protocol::from(i32::from((ETH_P_ARP).to_be()));
        let socket = Socket::new(Domain::PACKET, Type::DGRAM, Some(proto))?;
        socket.set_nonblocking(true)?;
        // Sound here: the `socket2::Socket` owns its fd for the `AsyncFd`'s
        // lifetime (see `Netlink::open`); `register_with_interest` is `unsafe`.
        #[allow(deprecated)]
        let fd = AsyncFd::with_interest(socket, Interest::READABLE)?;
        Ok(ArpListener { fd })
    }

    /// The next ARP frame's sender ([`Heard`]). The socket is a packet
    /// socket from `socket2` (for `AF_PACKET` with a chosen ethertype), read
    /// through `nix` into a plain buffer, so no `unsafe` is needed.
    pub async fn recv(&self) -> io::Result<Heard> {
        let mut buf = [0u8; 256];
        loop {
            let mut guard = self.fd.readable().await?;
            match guard.try_io(|fd| {
                socket::recv(fd.get_ref().as_raw_fd(), &mut buf, MsgFlags::MSG_DONTWAIT).map_err(errno)
            }) {
                Ok(Ok(n)) => {
                    if let Some(found) = parse_arp(buf.get(..n).unwrap_or(&[])) {
                        return Ok(found);
                    }
                }
                Ok(Err(e)) => return Err(e),
                Err(_would_block) => continue,
            }
        }
    }
}

/// An ARP payload over Ethernet and IPv4 (the link header stripped): the
/// sender's MAC at offset 8, its IPv4 address at 14 and the target address
/// at 24. A device that joins a network checks and claims its address: an
/// ARP probe (sender address 0.0.0.0, the address it wants as the target,
/// RFC 5227) and an announcement (sender address equal to the target, a
/// gratuitous ARP). Those count as joining; every other request or reply
/// (a router asking who has an address, a device answering) is only heard,
/// so a busy device is not marked "Just joined".
fn parse_arp(b: &[u8]) -> Option<Heard> {
    // htype(2) ptype(2) hlen(1) plen(1) oper(2) sha(6) spa(4) tha(6) tpa(4)
    if b.len() < 28 {
        return None;
    }
    // Ethernet (htype 1), IPv4 (ptype 0x0800), 6-byte MAC, 4-byte address.
    let ethernet_ipv4 = b[0] == 0 && b[1] == 1 && b[2] == 8 && b[3] == 0 && b[4] == 6 && b[5] == 4;
    if !ethernet_ipv4 {
        return None;
    }
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&b[8..14]);
    let spa = Ipv4Addr::new(b[14], b[15], b[16], b[17]);
    let tpa = Ipv4Addr::new(b[24], b[25], b[26], b[27]);
    let probe = spa.is_unspecified();
    let announcement = !probe && spa == tpa;
    let ip = if probe {
        (!tpa.is_unspecified()).then_some(tpa)
    } else {
        Some(spa)
    };
    Some(Heard {
        mac,
        ip: ip.map(IpAddr::V4),
        joined: probe || announcement,
    })
}

// ------------------------------------------------------------ the home's networks

/// This machine's IPv4 networks that a sweep may look across: private,
/// not loopback, and small enough to sweep (prefix 22 or longer).
fn own_networks() -> Vec<(Ipv4Addr, u8)> {
    let Ok(addrs) = nix::ifaddrs::getifaddrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for a in addrs.take(256) {
        let (Some(addr), Some(mask)) = (a.address, a.netmask) else {
            continue;
        };
        let (Some(v4), Some(m)) = (addr.as_sockaddr_in(), mask.as_sockaddr_in()) else {
            continue;
        };
        let ip = v4.ip();
        let prefix = u32::from(m.ip()).count_ones() as u8;
        if ip.is_private() && !ip.is_loopback() && (22..=30).contains(&prefix) {
            let net = Ipv4Addr::from(u32::from(ip) & u32::from(m.ip()));
            if !out.iter().any(|(n, p)| *n == net && *p == prefix) && out.len() < 8 {
                out.push((net, prefix));
            }
        }
    }
    out
}

/// The host addresses of the machine's IPv4 networks, for a sweep, at most
/// [`SWEEP_MAX`]: the network and broadcast addresses left out.
pub fn sweep_hosts(nets: &[(Ipv4Addr, u8)]) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for (net, prefix) in nets {
        let bits = 32 - u32::from(*prefix);
        let count = 1u32.checked_shl(bits).unwrap_or(0);
        let base = u32::from(*net);
        for h in 1..count.saturating_sub(1) {
            if out.len() >= SWEEP_MAX {
                return out;
            }
            out.push(Ipv4Addr::from(base + h));
        }
    }
    out
}

// ------------------------------------------------------------ the engine

use std::sync::Arc;

/// The module's engine on Linux: a reader task pushes neighbour readings and
/// arrivals into a channel, and the probe round, dumps and sweep go out
/// through the prober and the netlink socket.
pub struct LinuxEngine {
    neigh: Option<Arc<Netlink>>,
    /// Without rtnetlink: where a reading of `/proc/net/arp` is pushed.
    arp_tx: Option<tokio::sync::mpsc::Sender<crate::Input>>,
    listener: Option<Arc<ArpListener>>,
    prober: Prober,
    nets: Vec<(Ipv4Addr, u8)>,
}

impl LinuxEngine {
    pub fn new(s: Sockets) -> LinuxEngine {
        LinuxEngine {
            neigh: s.neigh.map(Arc::new),
            arp_tx: None,
            listener: s.listener.map(Arc::new),
            prober: s.prober,
            nets: s.nets,
        }
    }
}

impl crate::Engine for LinuxEngine {
    fn inputs(&mut self) -> tokio::sync::mpsc::Receiver<crate::Input> {
        let (tx, rx) = tokio::sync::mpsc::channel(256);
        match &self.neigh {
            Some(neigh) => {
                let neigh = neigh.clone();
                let ntx = tx.clone();
                tokio::spawn(async move {
                    loop {
                        match neigh.recv().await {
                            Ok(entries) if !entries.is_empty() => {
                                if ntx.send(crate::Input::Neighbours(entries)).await.is_err() {
                                    break;
                                }
                            }
                            Ok(_) => {}
                            Err(e) => {
                                tracing::warn!("reading the neighbour table failed: {e}");
                                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                            }
                        }
                    }
                });
            }
            // No pushed changes: each dump reads the file (on the probe timer).
            None => self.arp_tx = Some(tx.clone()),
        }
        if let Some(listener) = &self.listener {
            let listener = listener.clone();
            tokio::spawn(async move {
                loop {
                    match listener.recv().await {
                        Ok(heard) => {
                            if tx.send(crate::Input::Arrival(heard)).await.is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            tracing::warn!("the arrival listener failed: {e}");
                            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        }
                    }
                }
            });
        }
        rx
    }

    fn request_dump(&self) {
        match (&self.neigh, &self.arp_tx) {
            (Some(neigh), _) => {
                if let Err(e) = neigh.request_dump() {
                    tracing::debug!("asking for a neighbour dump failed: {e}");
                }
            }
            (None, Some(tx)) => match std::fs::read_to_string(PROC_ARP) {
                // A small file, read at most once a probe round.
                Ok(text) => {
                    let _ = tx.try_send(crate::Input::Neighbours(parse_proc_arp(&text)));
                }
                Err(e) => tracing::debug!("reading {PROC_ARP} failed: {e}"),
            },
            (None, None) => {}
        }
    }

    async fn probe(&self, ip: IpAddr) {
        self.prober.probe(ip).await;
    }

    async fn sweep(&self) {
        let hosts = sweep_hosts(&self.nets);
        tracing::debug!("sweeping {} addresses for a phone on a new address", hosts.len());
        for chunk in hosts.chunks(SWEEP_PER_SECOND.max(1)) {
            for ip in chunk {
                self.prober.probe(IpAddr::V4(*ip)).await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
}

fn errno(e: nix::errno::Errno) -> io::Error {
    io::Error::from_raw_os_error(e as i32)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A neighbour message the kernel sends, as bytes, is read into entries.
    fn message(ty: u16, family: u8, state: u16, ip: &[u8], mac: Option<[u8; 6]>) -> Vec<u8> {
        let mut body = vec![family, 0, 0, 0, 0, 0, 0, 0];
        body.extend_from_slice(&state.to_ne_bytes());
        body.extend_from_slice(&[0, 0]); // flags, type
        let attr = |out: &mut Vec<u8>, t: u16, data: &[u8]| {
            let len = (4 + data.len()) as u16;
            out.extend_from_slice(&len.to_ne_bytes());
            out.extend_from_slice(&t.to_ne_bytes());
            out.extend_from_slice(data);
            out.resize(out.len().next_multiple_of(4), 0);
        };
        attr(&mut body, NDA_DST, ip);
        if let Some(m) = mac {
            attr(&mut body, NDA_LLADDR, &m);
        }
        let total = (NLMSG_HDR + body.len()) as u32;
        let mut msg = Vec::new();
        msg.extend_from_slice(&total.to_ne_bytes());
        msg.extend_from_slice(&ty.to_ne_bytes());
        msg.extend_from_slice(&[0, 0]); // flags
        msg.extend_from_slice(&[0, 0, 0, 0]); // seq
        msg.extend_from_slice(&[0, 0, 0, 0]); // pid
        msg.extend_from_slice(&body);
        msg.resize(msg.len().next_multiple_of(4), 0);
        msg
    }

    #[test]
    fn a_neighbour_datagram_is_read() {
        let mac = [0xa6, 0x62, 0x12, 0x34, 0x56, 0x01];
        let mut dgram = message(RTM_NEWNEIGH, AF_INET, 0x02, &[192, 168, 1, 69], Some(mac));
        // A second, stale entry for IPv6 with a MAC: answered.
        let v6 = [0x20u8, 1, 0xd, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        dgram.extend(message(RTM_NEWNEIGH, AF_INET6, 0x04, &v6, Some(mac)));
        // An incomplete entry (no MAC, state 0x01): not answered.
        dgram.extend(message(RTM_NEWNEIGH, AF_INET, 0x01, &[192, 168, 1, 70], None));
        // A removal: not answered.
        dgram.extend(message(
            RTM_DELNEIGH,
            AF_INET,
            0x02,
            &[192, 168, 1, 69],
            Some(mac),
        ));
        let out = parse_neigh(&dgram);
        assert_eq!(out.len(), 3);
        assert_eq!(
            out[0],
            Neigh {
                ip: "192.168.1.69".parse().unwrap(),
                mac,
                answered: true
            }
        );
        assert!(out[1].answered && out[1].ip == "2001:db8::1".parse::<IpAddr>().unwrap());
        assert!(!out[2].answered);
    }

    #[test]
    fn an_arp_frame_gives_its_sender_and_whether_it_was_joining() {
        let mac = [0xa6, 0x62, 0x12, 0x34, 0x56, 0x01];
        // htype 1, ptype 0x0800, hlen 6, plen 4, oper, sha, spa, tha, tpa.
        let frame = |oper: u8, spa: [u8; 4], tpa: [u8; 4]| {
            let mut f = vec![0, 1, 8, 0, 6, 4, 0, oper];
            f.extend_from_slice(&mac);
            f.extend_from_slice(&spa);
            f.extend_from_slice(&[0; 6]);
            f.extend_from_slice(&tpa);
            f
        };
        let at = |s: &str| Some(s.parse::<IpAddr>().unwrap());
        let heard = |ip: Option<IpAddr>, joined: bool| Heard { mac, ip, joined };
        // An ordinary request (a router asking for another address): heard,
        // not joining.
        let asked = parse_arp(&frame(1, [192, 168, 1, 1], [192, 168, 1, 84])).unwrap();
        assert_eq!(asked, heard(at("192.168.1.1"), false));
        // A reply: heard, not joining.
        let reply = parse_arp(&frame(2, [192, 168, 1, 84], [192, 168, 1, 1])).unwrap();
        assert_eq!(reply, heard(at("192.168.1.84"), false));
        // A probe for the address it is about to use (sender 0.0.0.0):
        // joining, at that address.
        let probe = parse_arp(&frame(1, [0, 0, 0, 0], [192, 168, 1, 84])).unwrap();
        assert_eq!(probe, heard(at("192.168.1.84"), true));
        // An announcement (sender = target): joining.
        let told = parse_arp(&frame(1, [192, 168, 1, 84], [192, 168, 1, 84])).unwrap();
        assert_eq!(told, heard(at("192.168.1.84"), true));
        // A probe without an address gives none.
        let empty = parse_arp(&frame(1, [0, 0, 0, 0], [0, 0, 0, 0])).unwrap();
        assert_eq!(empty, heard(None, true));
        // A frame that is not Ethernet/IPv4 ARP, or is short, is ignored.
        let mut other = frame(1, [192, 168, 1, 1], [192, 168, 1, 84]);
        other[1] = 2;
        assert!(parse_arp(&other).is_none());
        let full = frame(1, [192, 168, 1, 1], [192, 168, 1, 84]);
        assert!(parse_arp(&full[..27]).is_none());
    }

    /// `/proc/net/arp` as Linux shows it, with an incomplete entry
    /// and a line that is not an entry.
    #[test]
    fn the_proc_arp_fallback_is_read() {
        // text-spaces: meant
        let text = "IP address       HW type     Flags       HW address            Mask     Device\n\
                    192.168.1.69     0x1         0x2         70:c9:12:12:34:56     *        eth0\n\
                    192.168.1.146    0x1         0x2         0a:a6:62:12:34:56     *        eth0\n\
                    192.168.1.70     0x1         0x0         00:00:00:00:00:00     *        eth0\n\
                    nonsense\n";
        let out = parse_proc_arp(text);
        assert_eq!(out.len(), 3);
        assert_eq!(
            out[1],
            Neigh {
                ip: "192.168.1.146".parse().unwrap(),
                mac: [0x0a, 0xa6, 0x62, 0x12, 0x34, 0x56],
                answered: true,
            }
        );
        assert!(out[0].answered);
        assert!(!out[2].answered);
    }

    #[test]
    fn a_sweep_covers_a_networks_hosts_within_the_limit() {
        // A /24: 254 hosts (network and broadcast left out).
        let hosts = sweep_hosts(&[(Ipv4Addr::new(192, 168, 1, 0), 24)]);
        assert_eq!(hosts.len(), 254);
        assert_eq!(hosts[0], Ipv4Addr::new(192, 168, 1, 1));
        assert_eq!(hosts[253], Ipv4Addr::new(192, 168, 1, 254));
        // A /22 across two networks is capped at the sweep limit.
        let big = sweep_hosts(&[(Ipv4Addr::new(10, 0, 0, 0), 22), (Ipv4Addr::new(10, 1, 0, 0), 22)]);
        assert_eq!(big.len(), SWEEP_MAX);
    }
}
