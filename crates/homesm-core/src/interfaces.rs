//! This machine's own connections to the home's network: its cable ports,
//! Wi-Fi adapters and mobile-data modems (`GET /system/interfaces`;
//! docs/contracts/api.md, "This machine's connections"). Read from the operating system when asked;
//! nothing is kept or watched, and nothing here changes them.
//!
//! Hardware decides, not names. An interface is listed when a device is
//! behind it (`/sys/class/net/<name>/device`). It is Wi-Fi when it has
//! `wireless` or `phy80211`; mobile data when its `uevent` says
//! `DEVTYPE=wwan`, or its driver is a modem's (RNDIS, QMI, MBIM, Huawei's
//! NCM), or a generic USB network driver runs a mobile modem's maker's
//! device; Ethernet when its type is Ethernet (1) and its `uevent` names no
//! other kind of device (`bluetooth`, `gadget` for a USB gadget, ...). Loopback, Docker's bridges
//! and `veth` pairs, bridges, Tailscale, WireGuard and `tun` have no device
//! behind them, so they are left out without a list of names, and a
//! container (whose `eth0` is a `veth`) lists nothing.
//!
//! On Linux the kind, the state, the hardware address and a cable's speed
//! come from `/sys/class/net`, the addresses from `getifaddrs`, a Wi-Fi
//! network's name, whether the machine is its access point and the signal
//! of the one it joined from nl80211 (generic netlink), and the signal from
//! `/proc/net/wireless` when nl80211 has none (an SMHUB's kernel has no
//! `/proc/net/wireless`). What cannot be read is left out, never an error.
//! Elsewhere (the Windows test build) nothing is listed.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;

use serde_json::{Map, Value as Json, json};

/// Interfaces listed, at most.
pub const MAX_INTERFACES: usize = 16;
/// Addresses listed per interface, at most.
pub const MAX_ADDRESSES: usize = 16;
/// Entries of `/sys/class/net`, and addresses from `getifaddrs`, looked at,
/// at most: a machine with many containers has a `veth` for each.
const MAX_ENTRIES: usize = 1024;
/// `IFF_UP` in an interface's `flags`: turned on.
const IFF_UP: u32 = 0x1;
/// `ARPHRD_ETHER`, an interface's `type` for Ethernet (and for Wi-Fi).
const ARPHRD_ETHER: &str = "1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Ethernet,
    Wifi,
    Mobile,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Ethernet => "ethernet",
            Kind::Wifi => "wifi",
            Kind::Mobile => "mobile",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Its link is up.
    Connected,
    /// A cable port without carrier.
    NoCable,
    /// Wi-Fi that joined no network, or a port whose link is not up yet.
    NotConnected,
    /// The interface is down, or its radio is blocked (rfkill).
    Off,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Connected => "connected",
            State::NoCable => "no_cable",
            State::NotConnected => "not_connected",
            State::Off => "off",
        }
    }
}

/// A connected Wi-Fi adapter's network; each field is `None` when unknown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Wifi {
    pub ssid: Option<String>,
    pub signal_dbm: Option<i32>,
    /// The machine makes this network itself.
    pub access_point: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub index: Option<u32>,
    pub kind: Kind,
    pub state: State,
    pub mac: Option<String>,
    /// IPv4 first, then IPv6, link-local last.
    pub addresses: Vec<(IpAddr, u8)>,
    pub speed_mbps: Option<u32>,
    pub wifi: Option<Wifi>,
}

/// What the kernel tells beyond files.
pub trait Kernel {
    /// Every interface's addresses: (interface, address, prefix length).
    fn addresses(&self) -> Vec<(String, IpAddr, u8)>;
    /// A connected Wi-Fi adapter's network, by its interface index.
    fn wifi(&self, index: u32) -> Option<Wifi>;
}

/// This machine's interfaces, now.
pub fn read() -> Vec<Interface> {
    #[cfg(target_os = "linux")]
    {
        read_from(Path::new("/sys/class/net"), Path::new("/proc"), &linux::Linux)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

/// The interfaces under `sys` (`/sys/class/net`), with what `proc` (`/proc`)
/// and `kernel` tell of them.
pub fn read_from(sys: &Path, proc: &Path, kernel: &dyn Kernel) -> Vec<Interface> {
    let mut list = hardware(sys);
    if list.is_empty() {
        return list;
    }
    let addresses = kernel.addresses();
    let signals = std::fs::read_to_string(proc.join("net/wireless"))
        .map(|t| wireless_signals(&t))
        .unwrap_or_default();
    for i in &mut list {
        let mut own: Vec<(IpAddr, u8)> = addresses
            .iter()
            .filter(|(name, ..)| *name == i.name)
            .map(|(_, a, p)| (*a, *p))
            .collect();
        own.sort_by_key(|(a, _)| address_order(a));
        own.truncate(MAX_ADDRESSES);
        i.addresses = own;
        if i.kind == Kind::Wifi && i.state == State::Connected {
            let mut w = i.index.and_then(|x| kernel.wifi(x)).unwrap_or_default();
            if w.signal_dbm.is_none() && !w.access_point {
                w.signal_dbm = signals.get(&i.name).copied();
            }
            if w != Wifi::default() {
                i.wifi = Some(w);
            }
        }
    }
    list
}

/// IPv4, then IPv6, link-local (`fe80::/10`) last.
fn address_order(a: &IpAddr) -> u8 {
    match a {
        IpAddr::V4(_) => 0,
        IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80 => 2,
        IpAddr::V6(_) => 1,
    }
}

/// The cable ports and Wi-Fi adapters under `sys`, Ethernet first, then
/// Wi-Fi, each by name.
fn hardware(sys: &Path) -> Vec<Interface> {
    let Ok(dir) = std::fs::read_dir(sys) else {
        return Vec::new();
    };
    let mut out: Vec<Interface> = dir
        .flatten()
        .take(MAX_ENTRIES)
        .filter_map(|e| one(&e.path(), e.file_name().to_str()?))
        .collect();
    out.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
    out.truncate(MAX_INTERFACES);
    out
}

fn text(dir: &Path, file: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(file))
        .ok()
        .map(|s| s.trim().to_owned())
}

/// Whether an interface is a mobile-data modem: the kernel says so, or its
/// driver or its USB maker does (`homesm_base::netif`, which the network
/// tools' speed test asks too).
fn mobile(dir: &Path, uevent: Option<&str>) -> bool {
    homesm_base::netif::is_mobile(dir, uevent)
}

/// One entry of `/sys/class/net`, if it is a cable port, a Wi-Fi adapter or
/// a mobile-data modem.
fn one(dir: &Path, name: &str) -> Option<Interface> {
    if !dir.join("device").exists() {
        // No hardware behind it: loopback, a bridge, a veth, a VPN.
        return None;
    }
    let uevent = text(dir, "uevent");
    let kind = if dir.join("phy80211").exists() || dir.join("wireless").exists() {
        Kind::Wifi
    } else if mobile(dir, uevent.as_deref()) {
        Kind::Mobile
    } else {
        let ether = text(dir, "type").as_deref() == Some(ARPHRD_ETHER);
        let other = uevent.is_some_and(|u| u.lines().any(|l| l.starts_with("DEVTYPE=")));
        if !ether || other {
            return None;
        }
        Kind::Ethernet
    };
    let flags = text(dir, "flags")
        .and_then(|f| u32::from_str_radix(f.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0);
    let operstate = text(dir, "operstate").unwrap_or_default();
    // Reading `carrier` fails while the interface is down.
    let carrier = text(dir, "carrier").as_deref() == Some("1");
    let blocked = kind == Kind::Wifi && rfkill_blocked(&dir.join("phy80211"));
    let state = if flags & IFF_UP == 0 || blocked {
        State::Off
    } else if operstate == "up" || (operstate == "unknown" && carrier) {
        State::Connected
    } else if kind == Kind::Ethernet && !carrier {
        State::NoCable
    } else {
        State::NotConnected
    };
    let speed_mbps = if kind == Kind::Ethernet && state == State::Connected {
        text(dir, "speed")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|s| *s > 0)
            .and_then(|s| u32::try_from(s).ok())
    } else {
        None
    };
    Some(Interface {
        name: name.to_owned(),
        index: text(dir, "ifindex").and_then(|s| s.parse().ok()),
        kind,
        state,
        mac: text(dir, "address").and_then(|m| mac(&m)),
        addresses: Vec::new(),
        speed_mbps,
        wifi: None,
    })
}

/// A hardware address as `5a:c6:a5:12:34:56`; none for all zeros.
fn mac(s: &str) -> Option<String> {
    let m = s.to_ascii_lowercase();
    let ok = m.len() == 17
        && m.split(':')
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    (ok && m != "00:00:00:00:00:00").then_some(m)
}

/// Whether a Wi-Fi adapter's radio is blocked: `phy80211/rfkill*/soft` or
/// `hard` is 1.
fn rfkill_blocked(phy: &Path) -> bool {
    let Ok(dir) = std::fs::read_dir(phy) else {
        return false;
    };
    dir.flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("rfkill")))
        .take(8)
        .any(|e| {
            ["soft", "hard"]
                .iter()
                .any(|f| text(&e.path(), f).as_deref() == Some("1"))
        })
}

/// The signal level of each interface in `/proc/net/wireless`, in dBm, when
/// it is given in dBm (a negative level).
fn wireless_signals(text: &str) -> HashMap<String, i32> {
    text.lines()
        .skip(2)
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            // status, link quality, level, noise, ...
            let level: f64 = rest
                .split_whitespace()
                .nth(2)?
                .trim_end_matches('.')
                .parse()
                .ok()?;
            (-127.0..0.0)
                .contains(&level)
                .then(|| (name.trim().to_owned(), level.round() as i32))
        })
        .take(MAX_INTERFACES)
        .collect()
}

/// The answer of `GET /system/interfaces`.
pub fn to_json(list: &[Interface]) -> Json {
    Json::Array(
        list.iter()
            .map(|i| {
                let mut v = json!({ "name": i.name, "type": i.kind.as_str(), "state": i.state.as_str() });
                if let Some(m) = &i.mac {
                    v["mac"] = json!(m);
                }
                if !i.addresses.is_empty() {
                    v["addresses"] = Json::Array(
                        i.addresses
                            .iter()
                            .map(|(a, p)| json!({ "address": a.to_string(), "prefix": p }))
                            .collect(),
                    );
                }
                if let Some(s) = i.speed_mbps {
                    v["speed_mbps"] = json!(s);
                }
                if let Some(w) = &i.wifi {
                    let mut o = Map::new();
                    if let Some(s) = &w.ssid {
                        o.insert("ssid".into(), json!(s));
                    }
                    if let Some(d) = w.signal_dbm {
                        o.insert("signal_dbm".into(), json!(d));
                    }
                    if w.access_point {
                        o.insert("access_point".into(), json!(true));
                    }
                    v["wifi"] = Json::Object(o);
                }
                v
            })
            .collect(),
    )
}

// ------------------------------------------------------------------ nl80211

/// The few parts of netlink and nl80211 read here (`linux/netlink.h`,
/// `linux/genetlink.h`, `linux/nl80211.h`), and the messages, written and
/// read as bytes: no netlink library for three questions.
mod nl {
    pub const NLMSG_ERROR: u16 = 2;
    pub const NLMSG_DONE: u16 = 3;
    pub const NLM_F_REQUEST: u16 = 0x1;
    pub const NLM_F_DUMP: u16 = 0x300;
    pub const GENL_ID_CTRL: u16 = 0x10;
    pub const CTRL_CMD_GETFAMILY: u8 = 3;
    pub const CTRL_ATTR_FAMILY_ID: u16 = 1;
    pub const CTRL_ATTR_FAMILY_NAME: u16 = 2;
    pub const NL80211_CMD_GET_INTERFACE: u8 = 5;
    pub const NL80211_CMD_GET_STATION: u8 = 17;
    pub const NL80211_ATTR_IFINDEX: u16 = 3;
    pub const NL80211_ATTR_IFTYPE: u16 = 5;
    pub const NL80211_ATTR_STA_INFO: u16 = 21;
    pub const NL80211_ATTR_SSID: u16 = 52;
    pub const NL80211_STA_INFO_SIGNAL: u16 = 7;
    pub const NL80211_STA_INFO_SIGNAL_AVG: u16 = 13;
    pub const NL80211_IFTYPE_AP: u32 = 3;
    pub const NL80211_IFTYPE_P2P_GO: u32 = 9;
    /// The longest SSID.
    pub const MAX_SSID: usize = 32;
    const HEADER: usize = 16;
    const GENL_HEADER: usize = 4;
    /// An attribute's type without its flags (`NLA_F_NESTED`, `NLA_F_NET_BYTEORDER`).
    const NLA_TYPE_MASK: u16 = 0x3fff;

    fn u16_at(b: &[u8], at: usize) -> Option<u16> {
        Some(u16::from_ne_bytes(b.get(at..at + 2)?.try_into().ok()?))
    }

    pub fn u32_at(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
    }

    /// A generic netlink request: the header, `cmd` and `version`, the attributes.
    pub fn request(
        family: u16,
        flags: u16,
        seq: u32,
        cmd: u8,
        version: u8,
        attrs: &[(u16, &[u8])],
    ) -> Vec<u8> {
        let mut body = vec![cmd, version, 0, 0];
        for (t, data) in attrs {
            let len = u16::try_from(4 + data.len()).unwrap_or(u16::MAX);
            body.extend_from_slice(&len.to_ne_bytes());
            body.extend_from_slice(&t.to_ne_bytes());
            body.extend_from_slice(data);
            body.resize(body.len().next_multiple_of(4), 0);
        }
        let len = u32::try_from(HEADER + body.len()).unwrap_or(u32::MAX);
        let mut b = Vec::with_capacity(HEADER + body.len());
        b.extend_from_slice(&len.to_ne_bytes());
        b.extend_from_slice(&family.to_ne_bytes());
        b.extend_from_slice(&(flags | NLM_F_REQUEST).to_ne_bytes());
        b.extend_from_slice(&seq.to_ne_bytes());
        b.extend_from_slice(&0u32.to_ne_bytes());
        b.extend_from_slice(&body);
        b
    }

    /// The messages of one datagram: (type, sequence number, payload).
    pub fn messages(b: &[u8]) -> Vec<(u16, u32, &[u8])> {
        let mut out = Vec::new();
        let mut at = 0;
        while let (Some(len), Some(ty), Some(seq)) = (u32_at(b, at), u16_at(b, at + 4), u32_at(b, at + 8)) {
            let len = len as usize;
            // A length shorter than the header gives an empty range: None.
            let Some(payload) = b.get(at + HEADER..at + len) else {
                break;
            };
            out.push((ty, seq, payload));
            at += len.next_multiple_of(4);
        }
        out
    }

    /// The attributes of a generic netlink payload (after its own header), or
    /// of a nested attribute.
    pub fn attrs(b: &[u8]) -> Vec<(u16, &[u8])> {
        let mut out = Vec::new();
        let mut at = 0;
        while let (Some(len), Some(t)) = (u16_at(b, at), u16_at(b, at + 2)) {
            let len = usize::from(len);
            let Some(data) = b.get(at + 4..at + len) else {
                break;
            };
            out.push((t & NLA_TYPE_MASK, data));
            at += len.next_multiple_of(4);
        }
        out
    }

    /// The attributes of a generic netlink message's payload.
    pub fn genl_attrs(payload: &[u8]) -> Vec<(u16, &[u8])> {
        payload.get(GENL_HEADER..).map(attrs).unwrap_or_default()
    }

    /// The error of an `NLMSG_ERROR` payload: 0 for an acknowledgement.
    pub fn error(payload: &[u8]) -> Option<i32> {
        Some(i32::from_ne_bytes(payload.get(0..4)?.try_into().ok()?))
    }

    /// The family id in the answer to `CTRL_CMD_GETFAMILY`.
    pub fn family_id(payload: &[u8]) -> Option<u16> {
        genl_attrs(payload)
            .into_iter()
            .find(|(t, _)| *t == CTRL_ATTR_FAMILY_ID)
            .and_then(|(_, d)| u16_at(d, 0))
    }

    /// The network's name and whether the machine is its access point, from
    /// the answer to `NL80211_CMD_GET_INTERFACE`.
    pub fn interface(payload: &[u8], w: &mut super::Wifi) {
        for (t, d) in genl_attrs(payload) {
            match t {
                NL80211_ATTR_SSID if !d.is_empty() && d.len() <= MAX_SSID => {
                    w.ssid = Some(String::from_utf8_lossy(d).into_owned());
                }
                NL80211_ATTR_IFTYPE => {
                    w.access_point = matches!(u32_at(d, 0), Some(NL80211_IFTYPE_AP | NL80211_IFTYPE_P2P_GO));
                }
                _ => {}
            }
        }
    }

    /// The signal of a station, in dBm, from an answer to
    /// `NL80211_CMD_GET_STATION`: its average, else its last.
    pub fn station_signal(payload: &[u8]) -> Option<i32> {
        let info = genl_attrs(payload)
            .into_iter()
            .find(|(t, _)| *t == NL80211_ATTR_STA_INFO)?
            .1;
        let found = attrs(info);
        let of = |want: u16| {
            found
                .iter()
                .find(|(t, _)| *t == want)
                .and_then(|(_, d)| d.first())
                .map(|b| i32::from(i8::from_ne_bytes([*b])))
        };
        of(NL80211_STA_INFO_SIGNAL_AVG)
            .or_else(|| of(NL80211_STA_INFO_SIGNAL))
            .filter(|d| *d < 0)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::net::IpAddr;
    use std::os::fd::{AsRawFd, OwnedFd};

    use nix::sys::socket::{self, AddressFamily, MsgFlags, SockFlag, SockProtocol, SockType, sockopt};
    use nix::sys::time::{TimeVal, TimeValLike};

    use super::{Kernel, MAX_ENTRIES, Wifi, nl};

    /// How long an answer from the kernel is awaited.
    const ANSWER_MS: i64 = 500;
    /// The buffer an answer is read into.
    const BUFFER: usize = 16 * 1024;
    /// Datagrams read for one question, at most.
    const MAX_READS: usize = 16;

    pub struct Linux;

    impl Kernel for Linux {
        fn addresses(&self) -> Vec<(String, IpAddr, u8)> {
            let Ok(all) = nix::ifaddrs::getifaddrs() else {
                return Vec::new();
            };
            all.take(MAX_ENTRIES)
                .filter_map(|a| {
                    let (addr, mask) = (a.address?, a.netmask);
                    if let Some(v4) = addr.as_sockaddr_in() {
                        let prefix = mask
                            .as_ref()
                            .and_then(|m| m.as_sockaddr_in())
                            .map_or(32, |m| u32::from(m.ip()).count_ones());
                        Some((a.interface_name, IpAddr::V4(v4.ip()), prefix as u8))
                    } else {
                        let v6 = addr.as_sockaddr_in6()?;
                        let prefix = mask
                            .as_ref()
                            .and_then(|m| m.as_sockaddr_in6())
                            .map_or(128, |m| u128::from(m.ip()).count_ones());
                        Some((a.interface_name, IpAddr::V6(v6.ip()), prefix as u8))
                    }
                })
                .collect()
        }

        fn wifi(&self, index: u32) -> Option<Wifi> {
            let mut s = Netlink::open()?;
            let family = s.family("nl80211")?;
            let mut w = Wifi::default();
            let ifindex = index.to_ne_bytes();
            let attrs: [(u16, &[u8]); 1] = [(nl::NL80211_ATTR_IFINDEX, &ifindex)];
            for p in s.ask(family, nl::NL80211_CMD_GET_INTERFACE, 0, false, &attrs)? {
                nl::interface(&p, &mut w);
            }
            if !w.access_point {
                // A station dump of a joined adapter holds the access point.
                w.signal_dbm = s
                    .ask(family, nl::NL80211_CMD_GET_STATION, 0, true, &attrs)
                    .and_then(|ps| ps.iter().find_map(|p| nl::station_signal(p)));
            }
            Some(w)
        }
    }

    /// A generic netlink socket for questions to the kernel, closed when dropped.
    struct Netlink {
        fd: OwnedFd,
        seq: u32,
        buf: Vec<u8>,
    }

    impl Netlink {
        fn open() -> Option<Netlink> {
            let fd = socket::socket(
                AddressFamily::Netlink,
                SockType::Raw,
                SockFlag::SOCK_CLOEXEC,
                SockProtocol::NetlinkGeneric,
            )
            .ok()?;
            socket::setsockopt(&fd, sockopt::ReceiveTimeout, &TimeVal::milliseconds(ANSWER_MS)).ok()?;
            Some(Netlink {
                fd,
                seq: 0,
                buf: vec![0; BUFFER],
            })
        }

        /// A generic netlink family's id.
        fn family(&mut self, name: &str) -> Option<u16> {
            let mut z = name.as_bytes().to_vec();
            z.push(0);
            let attrs: [(u16, &[u8]); 1] = [(nl::CTRL_ATTR_FAMILY_NAME, &z)];
            self.ask(nl::GENL_ID_CTRL, nl::CTRL_CMD_GETFAMILY, 1, false, &attrs)?
                .iter()
                .find_map(|p| nl::family_id(p))
        }

        /// Sends a question and reads its answers' payloads; with `dump`,
        /// every answer up to the end of the dump. None when the kernel
        /// refuses it or does not answer in time.
        fn ask(
            &mut self,
            family: u16,
            cmd: u8,
            version: u8,
            dump: bool,
            attrs: &[(u16, &[u8])],
        ) -> Option<Vec<Vec<u8>>> {
            self.seq = self.seq.wrapping_add(1);
            let flags = if dump { nl::NLM_F_DUMP } else { 0 };
            let req = nl::request(family, flags, self.seq, cmd, version, attrs);
            socket::send(self.fd.as_raw_fd(), &req, MsgFlags::empty()).ok()?;
            let mut out = Vec::new();
            for _ in 0..MAX_READS {
                let n = socket::recv(self.fd.as_raw_fd(), &mut self.buf, MsgFlags::empty()).ok()?;
                let mut ended = !dump;
                for (ty, seq, payload) in nl::messages(self.buf.get(..n)?) {
                    if seq != self.seq {
                        continue;
                    }
                    match ty {
                        nl::NLMSG_ERROR => {
                            if nl::error(payload) != Some(0) {
                                return None;
                            }
                            ended = true;
                        }
                        nl::NLMSG_DONE => ended = true,
                        _ if ty == family => out.push(payload.to_vec()),
                        _ => {}
                    }
                }
                if ended {
                    return Some(out);
                }
            }
            Some(out)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The questions asked of the kernel the tests run on: the generic
        /// netlink controller always answers for itself, and nl80211, where
        /// the kernel has it, refuses loopback.
        #[test]
        fn the_kernel_answers() {
            let mut s = Netlink::open().unwrap();
            assert_eq!(s.family("nlctrl"), Some(nl::GENL_ID_CTRL));
            assert_eq!(s.family("no such family"), None);
            assert_eq!(
                s.family("nlctrl"),
                Some(nl::GENL_ID_CTRL),
                "asked again on the same socket"
            );
            let lo: u32 = std::fs::read_to_string("/sys/class/net/lo/ifindex")
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert_eq!(Linux.wifi(lo), None);
            assert!(
                Linux
                    .addresses()
                    .iter()
                    .any(|(n, a, p)| n == "lo" && a.is_loopback() && *p == 8)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    /// A fake `/sys/class/net` and `/proc`, removed when dropped.
    struct Tree(PathBuf);

    impl Tree {
        fn new() -> Tree {
            let dir = std::env::temp_dir().join(format!("homesm-interfaces-{}", homesm_base::ids::random(8)));
            fs::create_dir_all(dir.join("sys")).unwrap();
            fs::create_dir_all(dir.join("proc/net")).unwrap();
            Tree(dir)
        }
        fn sys(&self) -> PathBuf {
            self.0.join("sys")
        }
        fn proc(&self) -> PathBuf {
            self.0.join("proc")
        }
        /// An interface with these files; `device` and `phy80211`, `wireless`
        /// and `phy80211/rfkill0` are directories.
        fn interface(&self, name: &str, files: &[(&str, &str)]) {
            let d = self.sys().join(name);
            fs::create_dir_all(&d).unwrap();
            for (f, v) in files {
                let p = d.join(f);
                if v.is_empty() && ["device", "phy80211", "wireless"].contains(f) {
                    fs::create_dir_all(p).unwrap();
                } else {
                    fs::create_dir_all(p.parent().unwrap()).unwrap();
                    fs::write(p, format!("{v}\n")).unwrap();
                }
            }
        }
        /// The SMHUB's: eth0 connected at 100 Mbit/s.
        fn cable(&self, name: &str, operstate: &str, carrier: &str) {
            self.interface(
                name,
                &[
                    ("device", ""),
                    ("type", "1"),
                    ("flags", "0x1003"),
                    ("operstate", operstate),
                    ("carrier", carrier),
                    ("speed", if carrier == "1" { "100" } else { "-1" }),
                    ("address", "5a:c6:a5:12:34:56"),
                    ("ifindex", "2"),
                    ("uevent", &format!("INTERFACE={name}\nIFINDEX=2")),
                ],
            );
        }
        /// The SMHUB's: wlan0 on SDIO, with its phy and rfkill.
        fn wifi(&self, name: &str, operstate: &str, flags: &str, soft: &str) {
            self.interface(
                name,
                &[
                    ("device", ""),
                    ("phy80211", ""),
                    ("phy80211/rfkill0/soft", soft),
                    ("phy80211/rfkill0/hard", "0"),
                    ("type", "1"),
                    ("flags", flags),
                    ("operstate", operstate),
                    ("carrier", "1"),
                    ("address", "88:00:33:12:34:56"),
                    ("ifindex", "3"),
                    ("uevent", &format!("DEVTYPE=wlan\nINTERFACE={name}\nIFINDEX=3")),
                ],
            );
        }
        /// What a machine has without hardware behind it: no `device`.
        fn virtual_ones(&self) {
            self.interface(
                "lo",
                &[
                    ("type", "772"),
                    ("flags", "0x9"),
                    ("operstate", "unknown"),
                    ("carrier", "1"),
                    ("address", "00:00:00:00:00:00"),
                ],
            );
            self.interface(
                "tailscale0",
                &[
                    ("type", "65534"),
                    ("flags", "0x1091"),
                    ("operstate", "unknown"),
                    ("carrier", "1"),
                ],
            );
            self.interface(
                "docker0",
                &[
                    ("type", "1"),
                    ("flags", "0x1003"),
                    ("operstate", "up"),
                    ("bridge", ""),
                    ("uevent", "DEVTYPE=bridge"),
                ],
            );
            self.interface(
                "veth3f2a1b0",
                &[
                    ("type", "1"),
                    ("flags", "0x1003"),
                    ("operstate", "up"),
                    ("carrier", "1"),
                ],
            );
            self.interface(
                "wg0",
                &[("type", "65534"), ("flags", "0x91"), ("operstate", "unknown")],
            );
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Default)]
    struct Fake {
        addresses: Vec<(String, IpAddr, u8)>,
        wifi: Option<Wifi>,
    }

    impl Kernel for Fake {
        fn addresses(&self) -> Vec<(String, IpAddr, u8)> {
            self.addresses.clone()
        }
        fn wifi(&self, index: u32) -> Option<Wifi> {
            assert_eq!(index, 3, "asked by the Wi-Fi adapter's index");
            self.wifi.clone()
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn the_hubs_addresses() -> Vec<(String, IpAddr, u8)> {
        [
            ("lo", "127.0.0.1", 8),
            ("eth0", "fe80::1234:56ff:fe78:9abc", 64),
            ("eth0", "2001:db8:1::72", 64),
            ("eth0", "192.168.1.72", 24),
            ("tailscale0", "100.64.0.38", 32),
            ("wlan0", "192.168.1.80", 24),
        ]
        .into_iter()
        .map(|(n, a, p)| (n.to_owned(), ip(a), p))
        .collect()
    }

    fn read(t: &Tree, k: &Fake) -> Vec<Interface> {
        read_from(&t.sys(), &t.proc(), k)
    }

    fn summary(list: &[Interface]) -> Vec<(&str, Kind, State)> {
        list.iter().map(|i| (i.name.as_str(), i.kind, i.state)).collect()
    }

    #[test]
    fn neither_and_a_container_list_nothing() {
        let t = Tree::new();
        assert!(read(&t, &Fake::default()).is_empty(), "an empty /sys/class/net");
        t.virtual_ones();
        let k = Fake {
            addresses: the_hubs_addresses(),
            ..Default::default()
        };
        assert!(
            read(&t, &k).is_empty(),
            "loopback, a VPN, a bridge, a veth, WireGuard"
        );
        // A container: its eth0 is a veth, with no device behind it.
        t.interface(
            "eth0",
            &[
                ("type", "1"),
                ("flags", "0x1003"),
                ("operstate", "up"),
                ("carrier", "1"),
                ("address", "02:42:ac:11:00:02"),
            ],
        );
        assert!(read(&t, &k).is_empty(), "a container's eth0");
        assert_eq!(to_json(&[]), json!([]));
        assert!(
            read_from(&t.0.join("missing"), &t.proc(), &k).is_empty(),
            "no /sys/class/net at all"
        );
    }

    #[test]
    fn a_cable_only() {
        let t = Tree::new();
        t.virtual_ones();
        t.cable("eth0", "up", "1");
        let k = Fake {
            addresses: the_hubs_addresses(),
            ..Default::default()
        };
        let list = read(&t, &k);
        assert_eq!(summary(&list), [("eth0", Kind::Ethernet, State::Connected)]);
        let e = &list[0];
        assert_eq!(e.speed_mbps, Some(100));
        assert_eq!(e.mac.as_deref(), Some("5a:c6:a5:12:34:56"));
        assert_eq!(
            e.addresses,
            [
                (ip("192.168.1.72"), 24),
                (ip("2001:db8:1::72"), 64),
                (ip("fe80::1234:56ff:fe78:9abc"), 64)
            ],
            "IPv4 first, link-local last"
        );
        assert_eq!(e.wifi, None);
        assert_eq!(
            to_json(&list),
            json!([{
                "name": "eth0", "type": "ethernet", "state": "connected", "mac": "5a:c6:a5:12:34:56",
                "addresses": [
                    { "address": "192.168.1.72", "prefix": 24 },
                    { "address": "2001:db8:1::72", "prefix": 64 },
                    { "address": "fe80::1234:56ff:fe78:9abc", "prefix": 64 }
                ],
                "speed_mbps": 100
            }])
        );
    }

    #[test]
    fn wifi_only() {
        let t = Tree::new();
        t.virtual_ones();
        t.wifi("wlan0", "up", "0x1003", "0");
        let k = Fake {
            addresses: the_hubs_addresses(),
            wifi: Some(Wifi {
                ssid: Some("Home".into()),
                signal_dbm: Some(-58),
                access_point: false,
            }),
        };
        let list = read(&t, &k);
        assert_eq!(summary(&list), [("wlan0", Kind::Wifi, State::Connected)]);
        assert_eq!(
            list[0].mac.as_deref(),
            Some("88:00:33:12:34:56"),
            "written in small letters"
        );
        assert_eq!(list[0].speed_mbps, None, "a speed only for a cable");
        assert_eq!(
            to_json(&list),
            json!([{
                "name": "wlan0", "type": "wifi", "state": "connected", "mac": "88:00:33:12:34:56",
                "addresses": [{ "address": "192.168.1.80", "prefix": 24 }],
                "wifi": { "ssid": "Home", "signal_dbm": -58 }
            }])
        );
    }

    #[test]
    fn both_cable_first() {
        let t = Tree::new();
        t.virtual_ones();
        t.wifi("wlan0", "up", "0x1003", "0");
        t.cable("eth0", "up", "1");
        t.cable("enp3s0", "down", "0");
        let list = read(&t, &Fake::default());
        assert_eq!(
            summary(&list),
            [
                ("enp3s0", Kind::Ethernet, State::NoCable),
                ("eth0", Kind::Ethernet, State::Connected),
                ("wlan0", Kind::Wifi, State::Connected)
            ]
        );
        assert_eq!(list[0].speed_mbps, None, "no speed without a link");
        assert_eq!(list[2].wifi, None, "nothing known of its network");
    }

    /// A USB network interface: the cable's files, its driver as a link
    /// under `device`, and its USB maker one up from it.
    fn usb(t: &Tree, name: &str, driver: &str, maker: &str, operstate: &str, uevent: &str) {
        t.cable(name, operstate, if operstate == "up" { "1" } else { "0" });
        let d = t.sys().join(name);
        fs::write(
            d.join("uevent"),
            format!(
                "INTERFACE={name}
IFINDEX=4
{uevent}"
            ),
        )
        .unwrap();
        let drivers = t.0.join("drivers").join(driver);
        fs::create_dir_all(&drivers).unwrap();
        std::os::unix::fs::symlink(&drivers, d.join("device/driver")).unwrap();
        fs::write(
            d.join("idVendor"),
            format!(
                "{maker}
"
            ),
        )
        .unwrap();
    }

    #[test]
    fn mobile_data_is_not_a_cable() {
        let t = Tree::new();
        t.cable("eth0", "up", "1");
        // The SMHUB's LTE module (SIMCom, USB 1e0e:9011) on RNDIS, powered.
        usb(&t, "eth1", "rndis_host", "1e0e", "up", "");
        // A USB cable adapter on the generic driver: a cable.
        usb(&t, "eth2", "cdc_ether", "0bda", "down", "");
        // A Quectel modem on the same driver: mobile data.
        usb(&t, "usb0", "cdc_ether", "2c7c", "down", "");
        // A modem the kernel names as one.
        usb(&t, "wwan0", "option", "0000", "down", "DEVTYPE=wwan");
        let list = read(&t, &Fake::default());
        let mut got = summary(&list);
        got.sort_by(|a, b| a.0.cmp(b.0));
        assert_eq!(
            got,
            [
                ("eth0", Kind::Ethernet, State::Connected),
                ("eth1", Kind::Mobile, State::Connected),
                ("eth2", Kind::Ethernet, State::NoCable),
                ("usb0", Kind::Mobile, State::NotConnected),
                ("wwan0", Kind::Mobile, State::NotConnected)
            ]
        );
        let j = to_json(&list);
        let eth1 = j
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == "eth1")
            .unwrap();
        assert_eq!(eth1["type"], "mobile");
        assert!(eth1.get("speed_mbps").is_none(), "no cable's speed: {eth1}");
    }

    #[test]
    fn both_down_say_why() {
        let t = Tree::new();
        // The SMHUB's with no cable and Wi-Fi set up for no network: its
        // wlan0 is dormant with carrier 1.
        t.cable("eth0", "down", "0");
        t.wifi("wlan0", "dormant", "0x1003", "0");
        let k = Fake {
            addresses: the_hubs_addresses(),
            wifi: Some(Wifi {
                ssid: Some("never asked".into()),
                ..Default::default()
            }),
        };
        let list = read(&t, &k);
        assert_eq!(
            summary(&list),
            [
                ("eth0", Kind::Ethernet, State::NoCable),
                ("wlan0", Kind::Wifi, State::NotConnected)
            ]
        );
        assert_eq!(list[1].wifi, None, "nl80211 is asked only for connected Wi-Fi");
        assert_eq!(to_json(&list)[0]["state"], "no_cable");
        assert_eq!(to_json(&list)[1]["state"], "not_connected");
        // Turned off: the interface down, or the radio blocked.
        t.cable("eth0", "down", "0");
        fs::write(t.sys().join("eth0/flags"), "0x1002\n").unwrap();
        fs::remove_file(t.sys().join("eth0/carrier")).unwrap();
        t.wifi("wlan0", "down", "0x1003", "1");
        let list = read(&t, &k);
        assert_eq!(
            summary(&list),
            [
                ("eth0", Kind::Ethernet, State::Off),
                ("wlan0", Kind::Wifi, State::Off)
            ]
        );
        fs::write(t.sys().join("wlan0/phy80211/rfkill0/soft"), "0\n").unwrap();
        fs::write(t.sys().join("wlan0/flags"), "0x1002\n").unwrap();
        assert_eq!(read(&t, &k)[1].state, State::Off, "down");
    }

    #[test]
    fn other_hardware_is_left_out() {
        // A modem is mobile data (`mobile_data_is_not_a_cable`); these are none.
        let t = Tree::new();
        t.interface(
            "usb0",
            &[
                ("device", ""),
                ("type", "1"),
                ("flags", "0x1003"),
                ("operstate", "up"),
                ("uevent", "DEVTYPE=gadget"),
            ],
        );
        t.interface(
            "bnep0",
            &[
                ("device", ""),
                ("type", "1"),
                ("flags", "0x1003"),
                ("operstate", "up"),
                ("uevent", "DEVTYPE=bluetooth"),
            ],
        );
        t.interface(
            "can0",
            &[
                ("device", ""),
                ("type", "280"),
                ("flags", "0x1003"),
                ("operstate", "up"),
            ],
        );
        assert!(read(&t, &Fake::default()).is_empty());
    }

    #[test]
    fn wifi_from_the_old_interface_and_unknown_operstate() {
        let t = Tree::new();
        // A driver of the old wireless extensions: `wireless`, no phy80211.
        t.interface(
            "wlp2s0",
            &[
                ("device", ""),
                ("wireless", ""),
                ("type", "1"),
                ("flags", "0x1003"),
                ("operstate", "unknown"),
                ("carrier", "1"),
                ("ifindex", "3"),
            ],
        );
        fs::write(
            t.proc().join("net/wireless"),
            // text-spaces: meant
            "Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE\n \
             face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22\n\
             wlp2s0: 0000   54.  -56.  -256        0      0      0      0      0        0\n",
        )
        .unwrap();
        let list = read(&t, &Fake::default());
        assert_eq!(summary(&list), [("wlp2s0", Kind::Wifi, State::Connected)]);
        assert_eq!(
            list[0].wifi,
            Some(Wifi {
                ssid: None,
                signal_dbm: Some(-56),
                access_point: false
            })
        );
        assert_eq!(list[0].mac, None);
        // nl80211's signal comes first; an access point has none of its own.
        let k = Fake {
            wifi: Some(Wifi {
                ssid: Some("Hub setup".into()),
                signal_dbm: None,
                access_point: true,
            }),
            ..Default::default()
        };
        assert_eq!(
            to_json(&read(&t, &k))[0]["wifi"],
            json!({ "ssid": "Hub setup", "access_point": true })
        );
    }

    #[test]
    fn limits() {
        let t = Tree::new();
        for n in 0..20 {
            t.cable(&format!("eth{n:02}"), "up", "1");
        }
        let k = Fake {
            addresses: (0..40)
                .map(|n| ("eth00".to_owned(), IpAddr::from([10, 0, 0, n]), 24))
                .collect(),
            ..Default::default()
        };
        let list = read(&t, &k);
        assert_eq!(list.len(), MAX_INTERFACES);
        assert_eq!(list[0].addresses.len(), MAX_ADDRESSES);
        assert_eq!(mac("5A:C6:A5:12:34:56").as_deref(), Some("5a:c6:a5:12:34:56"));
        assert_eq!(mac("00:00:00:00:00:00"), None);
        assert_eq!(
            mac("80:00:00:00:fe:80:00:00:00:00:00:00:00:00:00:00:00:00:00:01"),
            None
        );
    }

    #[test]
    fn nl80211_messages() {
        // CTRL_CMD_GETFAMILY for nl80211, as `iw` sends it.
        let req = nl::request(
            nl::GENL_ID_CTRL,
            0,
            7,
            nl::CTRL_CMD_GETFAMILY,
            1,
            &[(nl::CTRL_ATTR_FAMILY_NAME, b"nl80211\0")],
        );
        assert_eq!(req.len(), 16 + 4 + 12);
        assert_eq!(nl::u32_at(&req, 0), Some(32));
        let msgs = nl::messages(&req);
        assert_eq!(msgs.len(), 1);
        let (ty, seq, payload) = msgs[0];
        assert_eq!((ty, seq), (nl::GENL_ID_CTRL, 7));
        assert_eq!(
            nl::genl_attrs(payload),
            [(nl::CTRL_ATTR_FAMILY_NAME, &b"nl80211\0"[..])]
        );

        // The answer: the family id 28, with more attributes after it.
        let answer = nl::request(
            nl::GENL_ID_CTRL,
            0,
            7,
            1,
            2,
            &[
                (nl::CTRL_ATTR_FAMILY_NAME, b"nl80211\0"),
                (nl::CTRL_ATTR_FAMILY_ID, &28u16.to_ne_bytes()),
                (3, &1u32.to_ne_bytes()),
            ],
        );
        assert_eq!(nl::family_id(nl::messages(&answer)[0].2), Some(28));

        // NL80211_CMD_NEW_INTERFACE for a station that joined "Home".
        let mut w = Wifi::default();
        let iface = nl::request(
            28,
            0,
            8,
            7,
            1,
            &[
                (nl::NL80211_ATTR_IFINDEX, &3u32.to_ne_bytes()),
                (nl::NL80211_ATTR_IFTYPE, &2u32.to_ne_bytes()),
                (nl::NL80211_ATTR_SSID, b"Home"),
            ],
        );
        nl::interface(nl::messages(&iface)[0].2, &mut w);
        assert_eq!((w.ssid.as_deref(), w.access_point), (Some("Home"), false));
        let ap = nl::request(
            28,
            0,
            8,
            7,
            1,
            &[
                (nl::NL80211_ATTR_IFTYPE, &3u32.to_ne_bytes()),
                (nl::NL80211_ATTR_SSID, &[0xff, b'x']),
            ],
        );
        nl::interface(nl::messages(&ap)[0].2, &mut w);
        assert!(w.access_point);
        assert_eq!(
            w.ssid.as_deref(),
            Some("\u{fffd}x"),
            "a name that is not UTF-8 is still shown"
        );

        // NL80211_CMD_NEW_STATION: the signal nested in STA_INFO, -61 dBm, average -59.
        let mut info = Vec::new();
        for (t, v) in [
            (nl::NL80211_STA_INFO_SIGNAL, -61i8),
            (nl::NL80211_STA_INFO_SIGNAL_AVG, -59i8),
        ] {
            info.extend_from_slice(&5u16.to_ne_bytes());
            info.extend_from_slice(&t.to_ne_bytes());
            info.extend_from_slice(&[v.to_ne_bytes()[0], 0, 0, 0]);
        }
        let mut station = nl::request(28, 0x2, 9, 19, 1, &[(nl::NL80211_ATTR_STA_INFO | 0x8000, &info)]);
        assert_eq!(
            nl::station_signal(nl::messages(&station)[0].2),
            Some(-59),
            "the average first"
        );
        let done = nl::request(nl::NLMSG_DONE, 0x2, 9, 0, 0, &[]);
        station.extend_from_slice(&done);
        let both = nl::messages(&station);
        assert_eq!(both.len(), 2, "two messages in one datagram");
        assert_eq!(both[1].0, nl::NLMSG_DONE);
        let only_last = nl::request(28, 0, 9, 19, 1, &[(nl::NL80211_ATTR_STA_INFO, &info[..8])]);
        assert_eq!(nl::station_signal(nl::messages(&only_last)[0].2), Some(-61));

        // An error answer, and bytes that end in the middle.
        let mut err = Vec::new();
        err.extend_from_slice(&20u32.to_ne_bytes());
        err.extend_from_slice(&nl::NLMSG_ERROR.to_ne_bytes());
        err.extend_from_slice(&0u16.to_ne_bytes());
        err.extend_from_slice(&9u32.to_ne_bytes());
        err.extend_from_slice(&0u32.to_ne_bytes());
        err.extend_from_slice(&(-19i32).to_ne_bytes());
        let m = nl::messages(&err);
        assert_eq!(nl::error(m[0].2), Some(-19));
        assert!(nl::messages(&err[..12]).is_empty());
        assert!(nl::messages(&station[..30]).is_empty(), "a message cut short");
        assert!(nl::attrs(&[8, 0, 1, 0, 1]).is_empty(), "an attribute cut short");
        assert_eq!(nl::family_id(&[]), None);
        assert_eq!(nl::station_signal(&[1, 0, 0, 0]), None);
    }

    #[test]
    fn the_signal_from_proc() {
        // text-spaces: meant
        let text = "Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE\n \
                    face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22\n \
                    wlan0: 0000   70.  -40.  -256        0      0      0      0      0        0\n \
                    wlan1: 0000   50.  60.  0        0      0      0      0      0        0\n";
        let s = wireless_signals(text);
        assert_eq!(s.get("wlan0"), Some(&-40));
        assert_eq!(s.get("wlan1"), None, "a level that is not in dBm");
    }

    /// Reads the machine the test runs on: whatever it has, the answer fits
    /// the contract's limits and never fails.
    #[test]
    fn this_machine() {
        let list = super::read();
        assert!(list.len() <= MAX_INTERFACES);
        for i in &list {
            assert!(i.addresses.len() <= MAX_ADDRESSES);
        }
    }
}
