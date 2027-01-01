//! A device over HTTPS of the tests' own, and of the real run's container
//! (`examples/device.rs`): a plug that answers over TLS with a certificate
//! it made itself, wants its key in the header `X-Api-Key`, and can be told
//! to show another certificate, to show its first certificate without
//! holding that certificate's key, to answer 302 or 429 with `Retry-After`,
//! or to say nothing at all. It speaks the example description
//! `contracts/examples/device-descriptions/example-https-plug.device.yaml`.
//!
//! It records every handshake and every request it read, so that a test can
//! say what reached it and what did not.
//!
//! Its [`Announcer`] answers mDNS questions for a service type, a name and
//! TXT entries of the test's choosing: on a port of a test's own on this
//! machine, or on the group's port 5353 in the real run's container.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// What the device answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// As a plug: its state, with the key.
    Normal,
    /// 302 to this address, for every request.
    Redirect(String),
    /// 429 with `Retry-After` in seconds.
    TooMany(u64),
    /// It takes the connection and says nothing.
    Silent,
    /// It closes every connection at once: a device that is gone.
    Gone,
}

/// One request as the device read it.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    /// Header names in lower case.
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

/// A certificate and its key, as the device holds them.
pub struct Identity {
    pub der: CertificateDer<'static>,
    pub key: PrivateKeyDer<'static>,
}

impl Identity {
    /// A certificate the device makes itself, for these names.
    pub fn own(names: &[&str]) -> Identity {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let params =
            rcgen::CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()).unwrap();
        let cert = params.self_signed(&key).unwrap();
        Identity {
            der: cert.der().clone(),
            key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        }
    }

    /// The SHA-256 of the certificate, as the module remembers it.
    pub fn sha256(&self) -> String {
        homesm_modkit::local::fingerprint(&self.der)
    }

    fn certified(&self) -> Arc<CertifiedKey> {
        let key = homesm_tls::signing_key(self.key.clone_key()).unwrap();
        Arc::new(CertifiedKey::new(vec![self.der.clone()], key))
    }

    /// This certificate, presented with the key of another: a peer that
    /// shows a remembered certificate without holding its key.
    fn stolen_by(&self, thief: &Identity) -> Arc<CertifiedKey> {
        let key = homesm_tls::signing_key(thief.key.clone_key()).unwrap();
        Arc::new(CertifiedKey::new(vec![self.der.clone()], key))
    }
}

/// A certificate authority of the tests' own, and certificates it issues.
pub struct Authority {
    issuer: rcgen::Issuer<'static, rcgen::KeyPair>,
    pub der: CertificateDer<'static>,
}

impl Authority {
    pub fn new() -> Authority {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "HomeSM test only authority");
        let der = params.self_signed(&key).unwrap().der().clone();
        Authority {
            issuer: rcgen::Issuer::new(params, key),
            der,
        }
    }

    /// A certificate it issues for these names.
    pub fn issue(&self, names: &[&str]) -> Identity {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let params =
            rcgen::CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()).unwrap();
        let cert = params.signed_by(&key, &self.issuer).unwrap();
        Identity {
            der: cert.der().clone(),
            key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        }
    }
}

/// The certificate shown, and the one shown from the handshake after the
/// next one on.
#[derive(Debug)]
struct Shows(Mutex<Arc<CertifiedKey>>, Mutex<Option<Arc<CertifiedKey>>>);

impl ResolvesServerCert for Shows {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let mut now = self.0.lock().ok()?;
        let shown = now.clone();
        if let Some(next) = self.1.lock().ok()?.take() {
            *now = next;
        }
        Some(shown)
    }
}

/// The device's state, shared with the test.
pub struct State {
    shows: Arc<Shows>,
    pub mode: Mutex<Mode>,
    pub key: String,
    pub on: AtomicBool,
    pub seen: Mutex<Vec<Seen>>,
    /// Handshakes begun, and those that failed.
    pub connections: AtomicUsize,
    pub refused: AtomicUsize,
    /// The server names clients asked for.
    pub names: Mutex<Vec<String>>,
}

pub struct Device {
    pub addr: SocketAddr,
    pub state: Arc<State>,
}

impl Device {
    /// Starts the device on `bind` (`127.0.0.1:0` in a test), showing
    /// `identity`, wanting `key` in `X-Api-Key`.
    pub async fn start(bind: &str, identity: &Identity, key: &str) -> Device {
        let listener = TcpListener::bind(bind).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shows = Arc::new(Shows(Mutex::new(identity.certified()), Mutex::new(None)));
        let state = Arc::new(State {
            shows: shows.clone(),
            mode: Mutex::new(Mode::Normal),
            key: key.to_owned(),
            on: AtomicBool::new(false),
            seen: Mutex::new(Vec::new()),
            connections: AtomicUsize::new(0),
            refused: AtomicUsize::new(0),
            names: Mutex::new(Vec::new()),
        });
        let config = homesm_tls::Link::Outside
            .server()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(shows);
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let s = state.clone();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let (s, acceptor) = (s.clone(), acceptor.clone());
                tokio::spawn(async move { serve(s, acceptor, tcp).await });
            }
        });
        Device { addr, state }
    }

    /// Shows another certificate from now on.
    pub fn show(&self, identity: &Identity) {
        *self.state.shows.0.lock().unwrap() = identity.certified();
    }

    /// Shows what it shows now for one more handshake, then `identity`: as
    /// something that answers at the device's address after a handshake
    /// alone.
    pub fn show_after_next(&self, identity: &Identity) {
        *self.state.shows.1.lock().unwrap() = Some(identity.certified());
    }

    /// Shows `cert`'s certificate while holding `thief`'s key.
    pub fn show_stolen(&self, cert: &Identity, thief: &Identity) {
        *self.state.shows.0.lock().unwrap() = cert.stolen_by(thief);
    }

    pub fn answer(&self, mode: Mode) {
        *self.state.mode.lock().unwrap() = mode;
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.state.seen.lock().unwrap().clone()
    }
}

async fn serve(s: Arc<State>, acceptor: TlsAcceptor, tcp: tokio::net::TcpStream) {
    s.connections.fetch_add(1, Ordering::SeqCst);
    if *s.mode.lock().unwrap() == Mode::Gone {
        drop(tcp);
        return;
    }
    if *s.mode.lock().unwrap() == Mode::Silent {
        // Holds the connection and says nothing, not even TLS.
        let _keep = tcp;
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        return;
    }
    let mut tls = match acceptor.accept(tcp).await {
        Ok(t) => t,
        Err(_) => {
            s.refused.fetch_add(1, Ordering::SeqCst);
            return;
        }
    };
    if let Some(name) = tls.get_ref().1.server_name() {
        s.names.lock().unwrap().push(name.to_owned());
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        match tls.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        if buf.len() > 64 * 1024 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let first: Vec<&str> = lines.next().unwrap_or_default().split(' ').collect();
    let mut headers = BTreeMap::new();
    for line in lines.filter(|l| !l.is_empty()) {
        if let Some((n, v)) = line.split_once(':') {
            headers.insert(n.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let length: usize = headers
        .get("content-length")
        .and_then(|l| l.parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + length {
        match tls.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let body = String::from_utf8_lossy(&buf[head_end..(head_end + length).min(buf.len())]).to_string();
    let seen = Seen {
        method: first.first().copied().unwrap_or_default().to_owned(),
        path: first.get(1).copied().unwrap_or_default().to_owned(),
        headers: headers.clone(),
        body: body.clone(),
    };
    s.seen.lock().unwrap().push(seen.clone());
    let mode = s.mode.lock().unwrap().clone();
    let (status, extra, answer) = match mode {
        Mode::Redirect(to) => ("302 Found", format!("Location: {to}\r\n"), String::new()),
        Mode::TooMany(secs) => (
            "429 Too Many Requests",
            format!("Retry-After: {secs}\r\n"),
            "{}".to_owned(),
        ),
        Mode::Silent | Mode::Gone => return,
        Mode::Normal if headers.get("x-api-key") != Some(&s.key) => (
            "401 Unauthorized",
            String::new(),
            "{\"error\": \"key\"}".to_owned(),
        ),
        Mode::Normal => match (seen.method.as_str(), seen.path.as_str()) {
            ("GET", "/api/state") => ("200 OK", String::new(), state_json(&s)),
            ("POST", "/api/state") => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
                    && let Some(on) = v["on"].as_bool()
                {
                    s.on.store(on, Ordering::SeqCst);
                }
                ("200 OK", String::new(), state_json(&s))
            }
            _ => ("404 Not Found", String::new(), "{}".to_owned()),
        },
    };
    let out = format!(
        "HTTP/1.1 {status}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
        answer.len()
    );
    let _ = tls.write_all(out.as_bytes()).await;
    let _ = tls.shutdown().await;
}

fn state_json(s: &State) -> String {
    let on = s.on.load(Ordering::SeqCst);
    serde_json::json!({"on": on, "power": if on { 7.5 } else { 0.0 }}).to_string()
}

/// The device's mDNS answer: one instance of a service type, with its port,
/// TXT entries and address, sent straight back to whoever asks for the
/// service type (the module asks for unicast answers).
pub struct Announcer {
    /// Where it listens.
    pub addr: SocketAddr,
    asked: Arc<AtomicUsize>,
}

impl Announcer {
    /// Answers on `bind` (`127.0.0.1:0` in a test) for `service`
    /// (`_example-plug._tcp`) under `name`, its A record the address it
    /// listens on, or this machine's address on the default route when
    /// that is 0.0.0.0.
    pub async fn start(bind: &str, service: &str, name: &str, port: u16, txt: &[&str]) -> Announcer {
        let socket = Arc::new(tokio::net::UdpSocket::bind(bind).await.unwrap());
        Self::serve(socket, service, name, port, txt)
    }

    /// Answers on the mDNS group's port, 5353, joined to the group: the real
    /// run's container, where nothing else holds it. It joins again every
    /// 2 s, as a device does when its network comes back, so that it is
    /// heard after it was moved to another address of the network.
    pub async fn start_on_group(service: &str, name: &str, port: u16, txt: &[&str]) -> Announcer {
        let socket = Arc::new(tokio::net::UdpSocket::bind("0.0.0.0:5353").await.unwrap());
        let group = std::net::Ipv4Addr::new(224, 0, 0, 251);
        socket
            .join_multicast_v4(group, std::net::Ipv4Addr::UNSPECIFIED)
            .unwrap();
        let again = socket.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let _ = again.join_multicast_v4(group, std::net::Ipv4Addr::UNSPECIFIED);
            }
        });
        Self::serve(socket, service, name, port, txt)
    }

    fn serve(
        socket: Arc<tokio::net::UdpSocket>,
        service: &str,
        name: &str,
        port: u16,
        txt: &[&str],
    ) -> Announcer {
        let addr = socket.local_addr().unwrap();
        let fixed = match addr.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
            _ => None,
        };
        let service = format!("{service}.local");
        let (name, txt): (String, Vec<String>) =
            (name.to_owned(), txt.iter().map(|t| (*t).to_owned()).collect());
        let mut wanted = Vec::new();
        homesm_modkit::mdns::build::labels(&mut wanted, &service);
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 9000];
            loop {
                let Ok((n, from)) = socket.recv_from(&mut buf).await else {
                    return;
                };
                let q = &buf[..n];
                // A question (not an answer) that names the service type.
                let question = n >= 12 && q[2] & 0x80 == 0;
                let names = q.windows(wanted.len()).any(|w| w.eq_ignore_ascii_case(&wanted));
                if question && names {
                    count.fetch_add(1, Ordering::SeqCst);
                    // The address it has now, in its A record.
                    let ip = fixed
                        .or_else(homesm_modkit::lan::default_route_ipv4)
                        .unwrap_or(std::net::Ipv4Addr::LOCALHOST);
                    let txt: Vec<&str> = txt.iter().map(String::as_str).collect();
                    let answer = homesm_modkit::mdns::build::answer(&service, &name, port, &txt, ip.octets());
                    let _ = socket.send_to(&answer, from).await;
                }
            }
        });
        Announcer { addr, asked }
    }

    /// The questions for its service type it answered.
    pub fn questions(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}
