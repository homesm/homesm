//! The router's outer IPv4 address over UPnP IGD (`GetExternalIPAddress`
//! of its WANIPConnection or WANPPPConnection service), for a module that is
//! not this one: the DDNS module asks it to tell a shared address from the
//! home's own (docs/modules/ddns.md). One search, one description, one
//! action: nothing is subscribed, kept or opened, and no port is mapped.
//!
//! Which router counts: with the default gateway known, only an answer
//! whose description and control address are on the gateway itself (an
//! access point, a mesh node or a NAS that answers as a router has an
//! "outer" address of the home's own); without it, only the one router
//! when one alone answered. Otherwise nothing is said.
//!
//! Limits: the search listens for `wait` (at most 5 s); the descriptions of
//! at most [`MAX_ROUTERS`] answers are read, each as the module reads them
//! ([`crate::desc::MAX_DESCRIPTION`], 3 s to connect, 6 s in all), and the
//! whole question ends after [`MAX_TOTAL`].

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use homesm_modkit::ssdp;

use crate::url::Url;
use crate::{desc, http, profile, soap};

/// Routers asked, of the answers to one search.
pub const MAX_ROUTERS: usize = 4;
/// The longest the whole question takes.
pub const MAX_TOTAL: Duration = Duration::from_secs(15);
const TARGETS: [&str; 2] = [
    "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
    "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
];

/// The outer IPv4 address the router names, asking `to` (the SSDP group,
/// [`ssdp::GROUP`], or one address in tests): the router at `gateway` when
/// it is known, else the one router that answered. None when no such
/// router answers, it has not the service, or its answer is not an address.
pub async fn external_ipv4(to: SocketAddr, wait: Duration, gateway: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
    tokio::time::timeout(MAX_TOTAL, ask(to, wait.min(Duration::from_secs(5)), gateway))
        .await
        .ok()
        .flatten()
}

/// The descriptions to read of the answers' `LOCATION`s: those on the
/// gateway, or, without one known, the only host that answered.
fn routers(locations: &[String], gateway: Option<Ipv4Addr>) -> Vec<Url> {
    let urls: Vec<Url> = locations.iter().filter_map(|l| Url::parse(l)).collect();
    match gateway {
        Some(gw) => {
            let gw = gw.to_string();
            urls.into_iter()
                .filter(|u| u.host == gw)
                .take(MAX_ROUTERS)
                .collect()
        }
        None => {
            let first = urls.first().map(|u| u.host.clone());
            if urls.iter().all(|u| Some(&u.host) == first.as_ref()) {
                urls.into_iter().take(MAX_ROUTERS).collect()
            } else {
                Vec::new()
            }
        }
    }
}

async fn ask(to: SocketAddr, wait: Duration, gateway: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
    let found = ssdp::search(&TARGETS, to, wait).await.ok()?;
    let mut locations: Vec<String> = Vec::new();
    for m in found {
        if let Some(l) = m.location
            && !locations.contains(&l)
            && locations.len() < 4 * MAX_ROUTERS
        {
            locations.push(l);
        }
    }
    for url in routers(&locations, gateway) {
        let Ok(doc) = http::get(&url, desc::MAX_DESCRIPTION).await else {
            continue;
        };
        let Ok(dev) = desc::parse(&url, &doc) else {
            continue;
        };
        let Some(svc) = dev
            .service_anywhere(profile::WAN_IP)
            .or_else(|| dev.service_anywhere(profile::WAN_PPP))
        else {
            continue;
        };
        // The action goes to the router that described it, nowhere else.
        if svc.control.host != url.host {
            continue;
        }
        if let Ok(out) = soap::call(&svc.control, &svc.service_type, "GetExternalIPAddress", &[]).await
            && let Some(ip) = soap::arg(&out, "NewExternalIPAddress").and_then(|a| a.trim().parse().ok())
        {
            return Some(ip);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, UdpSocket};

    /// A router on this machine: it answers the search, serves its
    /// description and answers the action with `outer`.
    async fn router(outer: &'static str) -> SocketAddr {
        let web = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = web.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = web.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let body = if head.starts_with("GET") {
                    format!(
                        "<?xml version=\"1.0\"?><root xmlns=\"urn:schemas-upnp-org:device-1-0\"><device>\
                         <deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType>\
                         <friendlyName>Router</friendlyName><UDN>uuid:r1</UDN><deviceList><device>\
                         <deviceType>urn:schemas-upnp-org:device:WANDevice:1</deviceType><UDN>uuid:r2</UDN>\
                         <deviceList><device><deviceType>urn:schemas-upnp-org:device:WANConnectionDevice:1</deviceType>\
                         <UDN>uuid:r3</UDN><serviceList><service>\
                         <serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>\
                         <serviceId>urn:upnp-org:serviceId:WANIPConn1</serviceId>\
                         <controlURL>http://127.0.0.1:{port}/ctl</controlURL><eventSubURL>/ev</eventSubURL>\
                         <SCPDURL>/scpd.xml</SCPDURL></service></serviceList></device></deviceList></device>\
                         </deviceList></device></root>"
                    )
                } else {
                    assert!(head.contains("GetExternalIPAddress"), "{head}");
                    format!(
                        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\">\
                         <s:Body><u:GetExternalIPAddressResponse xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\">\
                         <NewExternalIPAddress>{outer}</NewExternalIPAddress></u:GetExternalIPAddressResponse></s:Body></s:Envelope>"
                    )
                };
                let out = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(out.as_bytes()).await;
            }
        });
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let at = udp.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((_, from)) = udp.recv_from(&mut buf).await {
                let a = format!(
                    "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\
                     USN: uuid:r1::urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nLOCATION: http://127.0.0.1:{port}/desc.xml\r\n\r\n"
                );
                let _ = udp.send_to(a.as_bytes(), from).await;
            }
        });
        at
    }

    #[tokio::test]
    async fn the_routers_outer_address_is_read() {
        let at = router("100.64.12.34").await;
        let gw = Some(Ipv4Addr::LOCALHOST);
        let ip = external_ipv4(at, Duration::from_millis(400), gw).await;
        assert_eq!(ip, Some(Ipv4Addr::new(100, 64, 12, 34)));
        // The one router that answered, the gateway not known.
        let ip = external_ipv4(at, Duration::from_millis(400), None).await;
        assert_eq!(ip, Some(Ipv4Addr::new(100, 64, 12, 34)));
        // A router that is not the gateway is not asked.
        let ip = external_ipv4(at, Duration::from_millis(400), Some(Ipv4Addr::new(192, 0, 2, 1))).await;
        assert_eq!(ip, None);
    }

    #[test]
    fn only_the_gateway_or_the_one_router_counts() {
        let l = |h: &str| format!("http://{h}:5000/desc.xml");
        let both = vec![l("192.168.1.20"), l("192.168.1.1")];
        let gw = Some(Ipv4Addr::new(192, 168, 1, 1));
        let got = routers(&both, gw);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].host, "192.168.1.1");
        assert!(
            routers(&both, None).is_empty(),
            "two routers, no gateway: no verdict"
        );
        assert!(routers(&[l("192.168.1.20")], gw).is_empty());
        let one = vec![l("192.168.1.1"), "http://192.168.1.1:5000/igd2.xml".into()];
        assert_eq!(routers(&one, None).len(), 2);
    }

    #[tokio::test]
    async fn no_router_is_no_answer() {
        let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ip = external_ipv4(silent.local_addr().unwrap(), Duration::from_millis(300), None).await;
        assert_eq!(ip, None);
    }
}
