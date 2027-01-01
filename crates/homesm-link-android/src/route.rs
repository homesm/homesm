//! Choosing the address: the home network's first when the phone is on a
//! home network (a Wi-Fi or a cable the app names by its network handle),
//! the public name through the relay otherwise; the other when one fails.
//! The way that worked last is tried first until the network changes, so a
//! phone on a Wi-Fi that is not the home's does not wait for the home's
//! address at every connection.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::net::{TcpSocket, TcpStream};

/// How long a connection to the home network's address may take: a hub on
/// the home network answers at once.
pub const HOME_CONNECT: Duration = Duration::from_secs(2);
/// How long a connection to the public name may take.
pub const OUTSIDE_CONNECT: Duration = Duration::from_secs(6);

/// The way to the home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// The home network's address, at home.
    Home,
    /// The public name, through Remote Link's relay.
    Outside,
}

/// An address to try, and the way it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub address: String,
    pub way: Way,
}

/// The addresses in the order they are tried: those of `first`, then the
/// other way's.
pub fn order(home: &[String], outside: &[String], first: Way) -> Vec<Target> {
    let of = |list: &[String], way: Way| {
        list.iter()
            .map(|a| Target {
                address: a.clone(),
                way,
            })
            .collect::<Vec<_>>()
    };
    let (mut a, b) = match first {
        Way::Home => (of(home, Way::Home), of(outside, Way::Outside)),
        Way::Outside => (of(outside, Way::Outside), of(home, Way::Home)),
    };
    a.extend(b);
    a
}

/// The way tried first: the one that worked last, else the home network's
/// when the phone is on one (`network` is its handle, 0 for none).
pub fn first(preferred: Option<Way>, network: u64) -> Way {
    preferred.unwrap_or(if network != 0 { Way::Home } else { Way::Outside })
}

/// A TCP connection to `target`, and the name its TLS asks for (an
/// address sends none). At home the socket is bound to the home network
/// (`network`, Android's handle of it), so it goes over the Wi-Fi even
/// where Android sends everything else over mobile data; from outside it
/// takes the phone's default network.
///
/// # Errors
/// The address is not one, its name does not resolve, or no connection
/// was made in time.
pub async fn connect(target: &Target, network: u64) -> std::io::Result<(TcpStream, String)> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "not an address");
    let (host, port) = homesm_link::code::split_address(&target.address).ok_or_else(bad)?;
    let wait = match target.way {
        Way::Home => HOME_CONNECT,
        Way::Outside => OUTSIDE_CONNECT,
    };
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::time::timeout(wait, tokio::net::lookup_host((host.as_str(), port)))
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "the name did not resolve in time")
            })??
            .collect(),
    };
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "the name has no address");
    for addr in addrs {
        let socket = if addr.is_ipv4() {
            TcpSocket::new_v4()?
        } else {
            TcpSocket::new_v6()?
        };
        if target.way == Way::Home && network != 0 {
            network::bind(&socket, network)?;
        }
        match tokio::time::timeout(wait, socket.connect(addr)).await {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                return Ok((s, host));
            }
            Ok(Err(e)) => last = e,
            Err(_) => last = std::io::Error::new(std::io::ErrorKind::TimedOut, "no connection in time"),
        }
    }
    Err(last)
}

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
mod network {
    use std::os::fd::AsRawFd;
    use std::os::raw::c_int;

    #[link(name = "android")]
    unsafe extern "C" {
        /// NDK, API level 23: binds a socket to a network by its handle
        /// (`android.net.Network.getNetworkHandle()`).
        fn android_setsocknetwork(network: u64, fd: c_int) -> c_int;
    }

    pub fn bind(socket: &tokio::net::TcpSocket, network: u64) -> std::io::Result<()> {
        // SAFETY: the descriptor is the socket's own and open for the call.
        let r = unsafe { android_setsocknetwork(network, socket.as_raw_fd()) };
        if r == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

#[cfg(not(target_os = "android"))]
mod network {
    /// Elsewhere (the tests on Linux) a socket is not bound to a network.
    pub fn bind(_socket: &tokio::net::TcpSocket, _network: u64) -> std::io::Result<()> {
        Ok(())
    }
}
