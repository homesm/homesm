//! The home's addresses: the public IPv4 address an echo service sees,
//! this machine's own stable global IPv6 address, the default gateway, and
//! the verdict on a shared address from the router's outer address.

use std::net::{Ipv4Addr, Ipv6Addr};

/// The longest answer of an echo service that is read as an address.
pub const MAX_ECHO: usize = 64;
/// The echo service asked when the one set fails.
pub const ECHO_FALLBACK: &str = "https://ipv4.icanhazip.com/";

/// Whether an IPv4 address is one of the internet's own: not private
/// (10/8, 172.16/12, 192.168/16), not the shared space of providers
/// (100.64/10), not loopback, link-local, unspecified, the IETF's
/// 192.0.0.0/24, multicast, reserved (240/4) or the broadcast address.
pub fn public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_broadcast()
        || o[0] == 0
        || o[0] >= 240
        || (o[0] == 100 && (o[1] & 0xc0) == 64)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0))
}

/// An echo service's answer, when it is one public IPv4 address and
/// nothing else but white space.
pub fn echo_answer(body: &[u8]) -> Option<Ipv4Addr> {
    if body.len() > MAX_ECHO {
        return None;
    }
    let ip: Ipv4Addr = std::str::from_utf8(body).ok()?.trim().parse().ok()?;
    public_v4(ip).then_some(ip)
}

/// A global unicast IPv6 address (2000::/3), but Teredo (2001::/32) and
/// 6to4 (2002::/16), which are not this machine's own.
pub fn global_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && s[1] == 0) && s[0] != 0x2002
}

/// Flags of `/proc/net/if_inet6` (the kernel's `IFA_F_*`, low byte).
const TEMPORARY: u8 = 0x01;
const DADFAILED: u8 = 0x08;
const DEPRECATED: u8 = 0x20;
const TENTATIVE: u8 = 0x40;
const PERMANENT: u8 = 0x80;

/// The interface of the IPv6 default route with the lowest metric, from
/// the text of `/proc/net/ipv6_route`: a route to ::/0 that is up and not
/// a reject route, not on `lo`.
pub fn v6_default_dev(route: &str) -> Option<String> {
    const RTF_UP: u32 = 0x1;
    const RTF_REJECT: u32 = 0x200;
    route
        .lines()
        .take(1024)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let (dest, plen, metric, flags, dev) = (f.first()?, f.get(1)?, f.get(5)?, f.get(8)?, f.get(9)?);
            let flags = u32::from_str_radix(flags, 16).ok()?;
            let metric = u32::from_str_radix(metric, 16).ok()?;
            (dest.bytes().all(|b| b == b'0')
                && dest.len() == 32
                && *plen == "00"
                && flags & RTF_UP != 0
                && flags & RTF_REJECT == 0
                && *dev != "lo")
                .then(|| (metric, (*dev).to_owned()))
        })
        .min()
        .map(|(_, d)| d)
}

/// This machine's stable global IPv6 address on the interface `dev` from
/// the text of `/proc/net/if_inet6`: global scope, global unicast, not
/// temporary, deprecated, tentative or failed; one set by hand first, then
/// the first in the kernel's order.
pub fn stable_v6(if_inet6: &str, dev: &str) -> Option<Ipv6Addr> {
    let mut found: Vec<(bool, Ipv6Addr)> = Vec::new();
    for line in if_inet6.lines().take(256) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let (Some(hex), Some(scope), Some(flags)) = (f.first(), f.get(3), f.get(4)) else {
            continue;
        };
        if f.get(5) != Some(&dev) {
            continue;
        }
        let Ok(raw) = u128::from_str_radix(hex, 16) else {
            continue;
        };
        if hex.len() != 32 {
            continue;
        }
        let ip = Ipv6Addr::from(raw);
        let Ok(flags) = u8::from_str_radix(flags, 16) else {
            continue;
        };
        if *scope != "00" || !global_v6(ip) || flags & (TEMPORARY | DADFAILED | DEPRECATED | TENTATIVE) != 0 {
            continue;
        }
        found.push((flags & PERMANENT != 0, ip));
    }
    found
        .iter()
        .find(|(p, _)| *p)
        .or(found.first())
        .map(|(_, ip)| *ip)
}

/// Whether this system can tell its stable IPv6 address: Linux only.
/// Elsewhere the address the system sends from is often a temporary one
/// (RFC 8981), which stops working within days, and none is published.
pub const STABLE_V6_KNOWN: bool = cfg!(target_os = "linux");

/// This machine's own IPv6 address for the name: on Linux the stable one
/// of the IPv6 default route's interface, from `/proc/net/ipv6_route` and
/// `/proc/net/if_inet6`; none on other systems, or without a default route.
pub fn own_v6() -> Option<Ipv6Addr> {
    if !STABLE_V6_KNOWN {
        return None;
    }
    let route = std::fs::read_to_string("/proc/net/ipv6_route").ok()?;
    let dev = v6_default_dev(&route)?;
    std::fs::read_to_string("/proc/net/if_inet6")
        .ok()
        .and_then(|t| stable_v6(&t, &dev))
}

/// The gateway of the IPv4 default route with the lowest metric, from the
/// text of `/proc/net/route` (its addresses are written in the kernel's
/// byte order, little-endian on the machines HomeSM runs on).
pub fn gateway(route: &str) -> Option<Ipv4Addr> {
    const RTF_UP: u32 = 0x1;
    const RTF_GATEWAY: u32 = 0x2;
    route
        .lines()
        .skip(1)
        .take(256)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let flags = u32::from_str_radix(f.get(3)?, 16).ok()?;
            let metric: u32 = f.get(6)?.parse().ok()?;
            let gw = u32::from_str_radix(f.get(2)?, 16).ok()?;
            (*f.get(1)? == "00000000" && flags & RTF_UP != 0 && flags & RTF_GATEWAY != 0 && gw != 0)
                .then(|| (metric, Ipv4Addr::from(gw.to_le_bytes())))
        })
        .min()
        .map(|(_, ip)| ip)
}

/// The default gateway of this machine, on Linux.
pub fn default_gateway() -> Option<Ipv4Addr> {
    std::fs::read_to_string("/proc/net/route")
        .ok()
        .and_then(|r| gateway(&r))
}

/// What the router's outer address says, for the person; none when there
/// is nothing to say or the router did not answer.
pub fn verdict(outer: Option<Ipv4Addr>, has_v6: bool, ipv6_on: bool) -> Option<String> {
    let o = outer?.octets();
    if (o[0] == 100 && (o[1] & 0xc0) == 64) || (o[0] == 192 && o[1] == 0 && o[2] == 0 && o[3] < 8) {
        let v6 = match (has_v6, ipv6_on) {
            (true, true) => " It is reached over IPv6, the address this machine has of its own.",
            (true, false) => {
                " This machine has an IPv6 address of its own: \"Also publish this machine's IPv6 address\" in Settings can make it reachable over IPv6."
            }
            (false, _) => "",
        };
        return Some(format!(
            "The internet provider shares one IPv4 address among its customers: the name cannot make this home reachable over IPv4.{v6}"
        ));
    }
    let ip = Ipv4Addr::from(o);
    if ip.is_private() {
        return Some(
            "There is a second router in front of this one: a connection from outside must be let in on both.".into(),
        );
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn only_public_ipv4_addresses_are_taken() {
        for a in ["203.0.113.7", "8.8.8.8", "1.1.1.1", "100.128.0.1", "172.32.0.1"] {
            assert!(echo_answer(a.as_bytes()).is_some(), "{a}");
        }
        for a in [
            "10.0.0.1",
            "172.16.5.4",
            "192.168.1.1",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "169.254.1.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "192.0.0.2",
        ] {
            assert!(echo_answer(a.as_bytes()).is_none(), "{a}");
        }
        assert_eq!(
            echo_answer(b" 203.0.113.7\n"),
            Some(Ipv4Addr::new(203, 0, 113, 7))
        );
        for bad in [
            "",
            "2001:db8::1",
            "203.0.113.7 203.0.113.8",
            "<html>203.0.113.7</html>",
            "203.0.113",
        ] {
            assert!(echo_answer(bad.as_bytes()).is_none(), "{bad}");
        }
        assert!(echo_answer(format!("203.0.113.7{}", " ".repeat(80)).as_bytes()).is_none());
    }

    #[test]
    fn the_stable_global_ipv6_address_is_chosen() {
        // The kernel's own columns, as /proc/net/if_inet6 has them.
        // text-spaces: meant
        let t = "\
fe80000000000000021122fffe334455 02 40 20 80     eth0
fd00000000000000021122fffe334455 02 40 00 80     eth0
20010db8000000001234567812345678 02 40 00 01     eth0
20010db800000000aaaa000000000001 02 40 00 20     eth0
20010db800000000bbbb000000000002 02 40 00 40     eth0
20010db8000000000211 22fffe334455 02 40 00 00     eth0
20010db8000000000211220000000099 02 40 00 00     eth0
20010db8000000000211220000000077 02 40 00 80     eth0
00000000000000000000000000000001 01 80 10 80       lo
20010db8000000000000000000000abc 05 40 00 80      wg0
";
        assert_eq!(
            stable_v6(t, "eth0"),
            Some("2001:db8::211:2200:0:77".parse().unwrap())
        );
        // Another interface's address is not this one's.
        assert_eq!(stable_v6(t, "wg0"), Some("2001:db8::abc".parse().unwrap()));
        assert_eq!(stable_v6(t, "eth1"), None);
        // text-spaces: meant
        let only_dynamic = "20010db8000000000211220000000099 02 40 00 00     eth0\n";
        assert_eq!(
            stable_v6(only_dynamic, "eth0"),
            Some("2001:db8::211:2200:0:99".parse().unwrap())
        );
        assert_eq!(
            stable_v6("fd00000000000000021122fffe334455 02 40 00 80 eth0\n", "eth0"),
            None
        );
        assert!(!global_v6("2001:0:4136:e378::1".parse().unwrap()));
        assert!(!global_v6("2002:cb00:7107::1".parse().unwrap()));
    }

    /// The kernel's own columns, as /proc/net/ipv6_route has them.
    #[test]
    fn the_ipv6_default_routes_interface_is_read() {
        let z = "00000000000000000000000000000000";
        let route = format!(
            // text-spaces: meant
            "20010db8000000000000000000000000 40 {z} 00 {z} 00000100 00000001 00000000 00000001     eth0\n\
             {z} 00 {z} 00 fe800000000000000000000000000001 00000400 00000002 00000000 00450003     eth0\n\
             {z} 00 {z} 00 fe800000000000000000000000000002 00000100 00000001 00000000 00000003      wg0\n\
             {z} 00 {z} 00 {z} ffffffff 00000001 00000000 00200200       lo\n"
        );
        assert_eq!(v6_default_dev(&route).as_deref(), Some("wg0"));
        let route = route.replace(
            "00000100 00000001 00000000 00000003",
            "00000800 00000001 00000000 00000003",
        );
        assert_eq!(v6_default_dev(&route).as_deref(), Some("eth0"));
        // Only a reject route: none.
        // text-spaces: meant
        let reject = format!("{z} 00 {z} 00 {z} ffffffff 00000001 00000000 00200200       lo\n");
        assert_eq!(v6_default_dev(&reject), None);
    }

    #[test]
    fn the_default_gateway_is_read() {
        let route = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0
eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0
usb0\t00000000\t01085DC0\t0003\t0\t0\t50\t00000000\t0\t0\t0
";
        assert_eq!(gateway(route), Some(Ipv4Addr::new(192, 93, 8, 1)));
        assert_eq!(gateway("Iface\tDestination\n"), None);
    }

    #[test]
    fn the_verdicts() {
        let cgnat = verdict(Some(Ipv4Addr::new(100, 72, 1, 2)), false, false).unwrap();
        assert!(
            cgnat.contains("shares one IPv4 address") && !cgnat.contains("IPv6"),
            "{cgnat}"
        );
        assert!(
            verdict(Some(Ipv4Addr::new(100, 72, 1, 2)), true, false)
                .unwrap()
                .contains("Settings")
        );
        assert!(
            verdict(Some(Ipv4Addr::new(192, 0, 0, 2)), true, true)
                .unwrap()
                .contains("reached over IPv6")
        );
        assert!(
            verdict(Some(Ipv4Addr::new(192, 168, 0, 2)), false, false)
                .unwrap()
                .contains("second router")
        );
        assert!(
            verdict(Some(Ipv4Addr::new(10, 1, 0, 2)), false, false)
                .unwrap()
                .contains("second router")
        );
        assert_eq!(verdict(Some(Ipv4Addr::new(203, 0, 113, 7)), false, false), None);
        assert_eq!(verdict(None, true, true), None);
    }
}
