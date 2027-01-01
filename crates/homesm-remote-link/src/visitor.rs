//! A visitor's connection, from the stream a relay opened to a decrypted
//! connection the core serves.
//!
//! The stream begins with one `stream` line (the visitor's address, the name
//! asked for); the bytes after its line feed are the visitor's, from the
//! first. The home ends the visitor's TLS here, with its own certificate.
//! A certificate authority's check (TLS-ALPN-01, RFC 8737) arrives the same
//! way: a ClientHello that offers `acme-tls/1` alone is answered with the
//! challenge certificate while an order is open, and never otherwise; a
//! visitor is never shown the challenge certificate. Until the home holds a
//! certificate, a visitor's handshake is refused.
//!
//! A visitor's TLS follows `homesm_tls::Link::Visitors`: TLS 1.3, 256-bit
//! ciphers, the hybrid key exchange X25519MLKEM768 and P-384, never a
//! 256-bit curve alone. rustls takes the key exchange in the client's order
//! of the groups it lists: a browser that lists P-384 before the hybrid gets
//! P-384; one that lists the hybrid first but shares only P-384 is asked
//! again (a HelloRetryRequest) and gets the hybrid. With the administrator's switch "From
//! outside: post-quantum connections only" on ([`Tls::set_post_quantum_only`])
//! the hybrid is the only key exchange, so any other connection fails in its
//! handshake, before a request is sent. Whether a connection agreed the
//! hybrid is read once its handshake is done ([`Visitor::post_quantum`]).
//! The answer to the certificate authority's check follows
//! `homesm_tls::Link::Outside`.
//!
//! The app's link (docs/contracts/app-link.md) arrives the same way: a
//! ClientHello that offers the ALPN name `homesm-link/1` is answered, while
//! the home has a link key ([`Tls::set_app_link`]), with the link key's
//! certificate and the rules of `homesm_tls::Link::Own` (the hybrid key
//! exchange alone), whatever the administrator's switch says; one that
//! offers `http/1.1` is a browser, as above. The link's visitor carries the
//! TLS connection's exporter value ([`Visitor::link`]), which the core's
//! end of the link (homesm-core's app_link.rs) binds its inside layer to.
//!
//! The places among the visitors' connections are one pool for all tunnels,
//! and one address, as the relay names it, holds a share of them at most:
//! whoever opens connections and says nothing keeps others out only from
//! the addresses they have.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use homesm_remote_link_proto::tunnel::{self, Message};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use crate::cert::{self, ACME_ALPN, Facts};
use crate::limits::{MAX_FROM_ONE_ADDRESS, MAX_STARTING, MAX_VISITORS, TLS_SESSIONS, VISITOR_START};

/// The protocol the home speaks to visitors.
pub const VISITOR_ALPN: &[u8] = b"http/1.1";

/// A connection that reads and writes: what a visitor's decrypted connection
/// is to the core.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Io for T {}

/// A visitor's connection, decrypted, for the core to serve as arrived
/// through the relay.
pub struct Visitor {
    pub io: Box<dyn Io>,
    /// The visitor's address as the relay's `stream` line named it.
    pub remote: SocketAddr,
    /// The connection agreed a post-quantum key exchange
    /// (`homesm_tls::is_post_quantum`).
    pub post_quantum: bool,
    /// The app's link: the TLS connection's exporter value, for its inside
    /// layer. None for a browser.
    pub link: Option<homesm_link::Exporter>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The certificates the home answers visitors with.
#[derive(Default)]
pub struct Tls {
    inner: Mutex<TlsInner>,
}

#[derive(Default)]
struct TlsInner {
    /// The home's host name; a visitor that asks for another is refused.
    host: Option<String>,
    /// The home's certificate, and when it ends.
    home: Option<Home>,
    /// The administrator's switch: post-quantum connections only.
    post_quantum_only: bool,
    /// The answer to the certificate authority's check, while an order is open.
    challenge: Option<Arc<ServerConfig>>,
    /// The app's link: the link key's configuration, while the home has one.
    link: Option<Arc<ServerConfig>>,
}

/// The home's certificate, served by two configurations that share one
/// store of sessions: the visitors' rules, and the same with the
/// administrator's switch on.
struct Home {
    open: Arc<ServerConfig>,
    strict: Arc<ServerConfig>,
    /// When the certificate ends.
    ends: u64,
}

fn server_config(
    strict: bool,
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    alpn: &[u8],
    sessions: Arc<dyn rustls::server::StoresServerSessions>,
) -> Result<Arc<ServerConfig>, String> {
    let mut config = homesm_tls::Link::Visitors { strict }
        .server()
        .map_err(|e| format!("TLS cannot be set up: {e}"))?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|e| format!("the certificate cannot be used: {e}"))?;
    config.alpn_protocols = vec![alpn.to_vec()];
    config.session_storage = sessions;
    Ok(Arc::new(config))
}

/// Answers every handshake with one certificate, taken as it is. The
/// challenge's certificate carries a critical extension no TLS library
/// knows (`acmeIdentifier`, RFC 8737), so it cannot pass the check a
/// library makes of a server's own certificate; the authority reads it.
#[derive(Debug)]
struct Always(Arc<rustls::sign::CertifiedKey>);

impl rustls::server::ResolvesServerCert for Always {
    fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(self.0.clone())
    }
}

/// The configuration a certificate authority's check is answered with: the
/// challenge's certificate and the one protocol `acme-tls/1`.
fn challenge_config(
    certificate: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<ServerConfig>, String> {
    let key = homesm_tls::signing_key(key).map_err(|e| format!("the challenge's key cannot be used: {e}"))?;
    let answer = Arc::new(rustls::sign::CertifiedKey::new(vec![certificate], key));
    let mut config = homesm_tls::Link::Outside
        .server()
        .map_err(|e| format!("TLS cannot be set up: {e}"))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Always(answer)));
    config.alpn_protocols = vec![ACME_ALPN.to_vec()];
    // Nothing follows the handshake: no session is kept for it.
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}

impl Tls {
    pub fn set_host(&self, host: Option<String>) {
        lock(&self.inner).host = host.map(|h| h.to_ascii_lowercase());
    }

    /// Takes the home's certificate (the chain in PEM, its key as PKCS#8)
    /// into use; answers what the certificate says of itself.
    pub fn set_certificate(&self, chain_pem: &str, key_pkcs8: &[u8]) -> Result<Facts, String> {
        let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(chain_pem.as_bytes())
            .collect::<Result<_, _>>()
            .map_err(|e| format!("the certificate cannot be read: {e}"))?;
        let facts = chain
            .first()
            .and_then(|leaf| cert::facts(leaf))
            .ok_or("the certificate cannot be read")?;
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pkcs8.to_vec()));
        let sessions = rustls::server::ServerSessionMemoryCache::new(TLS_SESSIONS);
        let open = server_config(
            false,
            chain.clone(),
            key.clone_key(),
            VISITOR_ALPN,
            sessions.clone(),
        )?;
        let strict = server_config(true, chain, key, VISITOR_ALPN, sessions)?;
        lock(&self.inner).home = Some(Home {
            open,
            strict,
            ends: facts.not_after,
        });
        Ok(facts)
    }

    pub fn clear_certificate(&self) {
        lock(&self.inner).home = None;
    }

    /// Whether the home holds a certificate that has not ended at `now`.
    pub fn has_certificate(&self, now: u64) -> bool {
        lock(&self.inner).home.as_ref().is_some_and(|h| now < h.ends)
    }

    /// The administrator's switch "From outside: post-quantum connections
    /// only": with it on, a visitor's handshake agrees the hybrid key
    /// exchange or fails. It holds for handshakes from now on.
    pub fn set_post_quantum_only(&self, on: bool) {
        lock(&self.inner).post_quantum_only = on;
    }

    /// Whether the switch is on.
    pub fn post_quantum_only(&self) -> bool {
        lock(&self.inner).post_quantum_only
    }

    /// Holds the answer to a certificate authority's check for `host`.
    pub fn set_challenge(&self, host: &str, digest: &[u8]) -> Result<(), String> {
        let (certificate, key) = cert::challenge(host, digest)?;
        lock(&self.inner).challenge = Some(challenge_config(certificate, key)?);
        Ok(())
    }

    pub fn clear_challenge(&self) {
        lock(&self.inner).challenge = None;
    }

    /// The app's link's configuration (`homesm_link::tls::server_config`):
    /// a ClientHello that offers its ALPN name is answered with it. None
    /// refuses such a handshake.
    pub fn set_app_link(&self, config: Option<Arc<ServerConfig>>) {
        lock(&self.inner).link = config;
    }

    /// The certificate a handshake is answered with: the challenge's for a
    /// certificate authority's check, the home's for a visitor. `None`
    /// refuses the handshake: another name than the home's, no certificate
    /// yet or one that has ended, a check while no order is open.
    /// The app's link (`link`) is answered with the link key's
    /// configuration, for the home's name, while the home has a link key.
    pub fn choose(&self, name: Option<&str>, acme: bool, link: bool, now: u64) -> Option<Arc<ServerConfig>> {
        let inner = lock(&self.inner);
        let host = inner.host.as_deref()?;
        if !name.is_some_and(|n| n.trim_end_matches('.').eq_ignore_ascii_case(host)) {
            return None;
        }
        if acme {
            return inner.challenge.clone();
        }
        if link {
            return inner.link.clone();
        }
        inner.home.as_ref().filter(|h| now < h.ends).map(|h| {
            if inner.post_quantum_only {
                h.strict.clone()
            } else {
                h.open.clone()
            }
        })
    }
}

/// What every visitor's connection passes: the limits, the certificates, the
/// count of bytes.
pub struct Gate {
    pub tls: Arc<Tls>,
    starting: Arc<Semaphore>,
    open: Arc<Semaphore>,
    /// Bytes through visitors' streams, both ways, since the count was last
    /// taken.
    carried: Arc<AtomicU64>,
    /// The connections open from each address: at most [`MAX_VISITORS`]
    /// addresses, since each has a place.
    from: Arc<Mutex<HashMap<Origin, usize>>>,
    /// Told when a visitor's connection ends.
    pub ended: Arc<Notify>,
}

/// Where a visitor comes from, for the share of the places: an IPv4
/// address, or the first 64 bits of an IPv6 address, which is what one
/// subscriber has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Origin {
    V4([u8; 4]),
    V6([u8; 8]),
}

impl Origin {
    fn of(address: IpAddr) -> Origin {
        match address {
            IpAddr::V4(v4) => Origin::V4(v4.octets()),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => Origin::V4(v4.octets()),
                None => {
                    let mut net = [0u8; 8];
                    net.copy_from_slice(&v6.octets()[..8]);
                    Origin::V6(net)
                }
            },
        }
    }
}

/// One of an address's places; given back when it is dropped.
pub struct Share {
    from: Arc<Mutex<HashMap<Origin, usize>>>,
    origin: Origin,
}

impl Drop for Share {
    fn drop(&mut self) {
        let mut from = lock(&self.from);
        if let Some(open) = from.get_mut(&self.origin) {
            *open = open.saturating_sub(1);
            if *open == 0 {
                from.remove(&self.origin);
            }
        }
    }
}

impl Gate {
    pub fn new(tls: Arc<Tls>) -> Gate {
        Gate {
            tls,
            starting: Arc::new(Semaphore::new(MAX_STARTING)),
            open: Arc::new(Semaphore::new(MAX_VISITORS)),
            carried: Arc::new(AtomicU64::new(0)),
            from: Arc::new(Mutex::new(HashMap::new())),
            ended: Arc::new(Notify::new()),
        }
    }

    /// A place for a connection from `address`, unless that address holds
    /// its share ([`MAX_FROM_ONE_ADDRESS`]) already.
    pub fn share(&self, address: IpAddr) -> Option<Share> {
        let origin = Origin::of(address);
        let mut from = lock(&self.from);
        let open = from.entry(origin).or_insert(0);
        if *open >= MAX_FROM_ONE_ADDRESS {
            return None;
        }
        *open += 1;
        Some(Share {
            from: self.from.clone(),
            origin,
        })
    }

    /// The bytes counted since this was last asked.
    pub fn take_carried(&self) -> u64 {
        self.carried.swap(0, Ordering::Relaxed)
    }

    /// The bytes counted and not taken yet.
    pub fn carried(&self) -> u64 {
        self.carried.load(Ordering::Relaxed)
    }

    /// Visitors' connections open now.
    pub fn open_now(&self) -> usize {
        MAX_VISITORS - self.open.available_permits()
    }
}

/// A relay's stream as the visitor's TLS sees it: what was read past the
/// `stream` line first, then the stream; every byte counted; a place among
/// the visitors' connections held while it lives.
struct Carried<S> {
    inner: S,
    first: Vec<u8>,
    at: usize,
    count: Arc<AtomicU64>,
    ended: Arc<Notify>,
    _place: OwnedSemaphorePermit,
    _share: Share,
}

impl<S> Drop for Carried<S> {
    fn drop(&mut self) {
        self.ended.notify_one();
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Carried<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        if this.at < this.first.len() {
            let n = (this.first.len() - this.at).min(buf.remaining());
            buf.put_slice(&this.first[this.at..this.at + n]);
            this.at += n;
            if this.at == this.first.len() {
                this.first = Vec::new();
                this.at = 0;
            }
            return Poll::Ready(Ok(()));
        }
        let before = buf.filled().len();
        let read = Pin::new(&mut this.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &read {
            this.count
                .fetch_add((buf.filled().len() - before) as u64, Ordering::Relaxed);
        }
        read
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Carried<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = &mut *self;
        let written = Pin::new(&mut this.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &written {
            this.count.fetch_add(*n as u64, Ordering::Relaxed);
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Takes a stream a relay opened: reads its `stream` line and ends the
/// visitor's TLS. `Ok(None)` when it was a certificate authority's check,
/// which is answered by the handshake alone.
pub async fn start<S: Io>(stream: S, gate: &Gate) -> Result<Option<Visitor>, String> {
    let place = gate
        .open
        .clone()
        .try_acquire_owned()
        .map_err(|_| format!("{MAX_VISITORS} visitors' connections are open already"))?;
    let _starting = gate
        .starting
        .clone()
        .try_acquire_owned()
        .map_err(|_| format!("{MAX_STARTING} visitors' connections are starting already"))?;
    tokio::time::timeout(VISITOR_START, started(stream, gate, place))
        .await
        .map_err(|_| "the connection did not start in time".to_owned())?
}

async fn started<S: Io>(
    mut stream: S,
    gate: &Gate,
    place: OwnedSemaphorePermit,
) -> Result<Option<Visitor>, String> {
    // The stream line: never more than a control message is held for it.
    let mut read = Vec::with_capacity(256);
    let (line, used) = loop {
        match tunnel::take_line(&read).map_err(|e| e.to_string())? {
            Some((Message::Stream(line), used)) => break (line, used),
            Some((other, _)) => return Err(format!("a stream began with `{}`", other.kind())),
            None => {}
        }
        let mut chunk = [0u8; 256];
        let n = stream.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("the stream ended before its first line".into());
        }
        read.extend_from_slice(&chunk[..n]);
    };
    // The line and what came with it count as carried too.
    gate.carried.fetch_add(read.len() as u64, Ordering::Relaxed);
    let remote: SocketAddr = line
        .remote
        .parse()
        .map_err(|_| "the stream line names no address".to_owned())?;
    let share = gate
        .share(remote.ip())
        .ok_or_else(|| format!("{MAX_FROM_ONE_ADDRESS} connections from this address are open already"))?;
    let io = Carried {
        inner: stream,
        first: read.split_off(used),
        at: 0,
        count: gate.carried.clone(),
        ended: gate.ended.clone(),
        _place: place,
        _share: share,
    };
    let hello = tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), io)
        .await
        .map_err(|e| format!("no TLS handshake: {e}"))?;
    let (config, acme, link) = {
        let asked = hello.client_hello();
        // RFC 8737: the authority offers this one protocol and no other.
        let acme = asked
            .alpn()
            .is_some_and(|mut offered| offered.next() == Some(ACME_ALPN) && offered.next().is_none());
        // The app's link offers its own name.
        let link = !acme
            && asked
                .alpn()
                .is_some_and(|mut offered| offered.any(|p| p == homesm_link::ALPN));
        let name = asked.server_name();
        if !name.is_some_and(|n| n.eq_ignore_ascii_case(line.sni.trim_end_matches('.'))) {
            return Err("the handshake asks for another name than the stream line".into());
        }
        match gate.tls.choose(name, acme, link, crate::now_s()) {
            Some(config) => (config, acme, link),
            None if acme => return Err("a certificate authority's check while no order is open".into()),
            None if link => return Err("the app's link while the home has no link key".into()),
            None => return Err("no certificate for this name yet".into()),
        }
    };
    if acme {
        // The handshake is the whole answer. An authority closes the
        // connection as soon as it has read the certificate, so how the
        // handshake ends on this side says nothing.
        if let Ok(mut tls) = hello.into_stream(config).await {
            let _ = tls.shutdown().await;
        }
        return Ok(None);
    }
    let tls = hello
        .into_stream(config)
        .await
        .map_err(|e| format!("the TLS handshake failed: {e}"))?;
    // Read once the handshake is done, before the stream is boxed.
    let post_quantum = homesm_tls::negotiated_post_quantum(tls.get_ref().1);
    let link = if link {
        // The link's rules agree the hybrid alone and its one ALPN name;
        // a handshake that did otherwise is not taken.
        if !post_quantum || !homesm_link::tls::is_link(tls.get_ref().1.alpn_protocol()) {
            return Err("the app's link agreed other rules than its own".into());
        }
        Some(homesm_link::exporter(tls.get_ref().1).map_err(|e| e.to_string())?)
    } else {
        None
    };
    Ok(Some(Visitor {
        io: Box::new(tls),
        remote,
        post_quantum,
        link,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_holds_a_share_of_the_places() {
        let gate = Gate::new(Arc::new(Tls::default()));
        let one: IpAddr = "203.0.113.9".parse().unwrap();
        let held: Vec<Share> = (0..MAX_FROM_ONE_ADDRESS)
            .map(|_| gate.share(one).expect("a place"))
            .collect();
        assert!(gate.share(one).is_none(), "its share is taken");
        // Another address has its own, and so has the home network's.
        assert!(gate.share("198.51.100.7".parse().unwrap()).is_some());
        assert!(gate.share("192.168.1.20".parse().unwrap()).is_some());
        // A place given back is free again, and an address with none open is forgotten.
        drop(held);
        assert!(lock(&gate.from).is_empty());
        assert!(gate.share(one).is_some());
        assert!(lock(&gate.from).is_empty());

        // An IPv6 subscriber's addresses are one origin: its first 64 bits.
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        let held: Vec<Share> = (0..MAX_FROM_ONE_ADDRESS)
            .map(|i| gate.share(if i % 2 == 0 { a } else { b }).expect("a place"))
            .collect();
        assert!(gate.share(a).is_none() && gate.share(b).is_none());
        assert!(gate.share(other).is_some());
        // An IPv4 address written as IPv6 is that IPv4 address.
        let mapped: IpAddr = "::ffff:203.0.113.9".parse().unwrap();
        assert_eq!(Origin::of(mapped), Origin::of(one));
        drop(held);
    }

    /// A visitor's handshake through [`start`] with a client of these key
    /// exchanges: whether the home took it, and what it marked it.
    async fn visit(
        gate: &Arc<Gate>,
        groups: &[&'static dyn rustls::crypto::SupportedKxGroup],
    ) -> Result<bool, String> {
        use homesm_remote_link_proto::tunnel::{Stream, encode};
        let (mut relay, home) = tokio::io::duplex(64 * 1024);
        let served = {
            let gate = gate.clone();
            tokio::spawn(async move { start(home, &gate).await })
        };
        let line = encode(&Message::Stream(Stream {
            remote: "203.0.113.9:44000".into(),
            sni: HOST.into(),
        }))
        .unwrap();
        relay.write_all(&line).await.unwrap();
        let provider = rustls::crypto::CryptoProvider {
            kx_groups: groups.to_vec(),
            ..rustls::crypto::aws_lc_rs::default_provider()
        };
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_slice(CERT.with(|c| c.0.clone()).as_bytes()).unwrap())
            .unwrap();
        let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![VISITOR_ALPN.to_vec()];
        let name = rustls::pki_types::ServerName::try_from(HOST).unwrap();
        let connected = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(name, relay)
            .await;
        let served = served.await.unwrap();
        drop(connected);
        served.map(|v| v.expect("a visitor").post_quantum)
    }

    const HOST: &str = "k7f2q9.mybrand.example";

    thread_local! {
        /// The home's certificate (PEM) and its key (PKCS #8): ECDSA P-384.
        static CERT: (String, Vec<u8>) = {
            let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
            let cert = rcgen::CertificateParams::new(vec![HOST.to_owned()])
                .unwrap()
                .self_signed(&key)
                .unwrap();
            (cert.pem(), key.serialize_der())
        };
    }

    fn gate() -> Arc<Gate> {
        let tls = Arc::new(Tls::default());
        tls.set_host(Some(HOST.into()));
        let (pem, key) = CERT.with(Clone::clone);
        tls.set_certificate(&pem, &key).unwrap();
        Arc::new(Gate::new(tls))
    }

    /// A browser that offers the hybrid is marked post-quantum; one that
    /// offers P-384 alone is taken and marked not; one with X25519 alone is
    /// refused.
    #[tokio::test]
    async fn a_visitor_is_marked_by_its_key_exchange() {
        use rustls::crypto::aws_lc_rs::kx_group;
        let gate = gate();
        assert_eq!(
            visit(&gate, &[kx_group::X25519MLKEM768, kx_group::X25519]).await,
            Ok(true)
        );
        assert_eq!(visit(&gate, &[kx_group::SECP384R1]).await, Ok(false));
        assert!(visit(&gate, &[kx_group::X25519]).await.is_err());
        assert!(visit(&gate, &[kx_group::SECP256R1]).await.is_err());
    }

    /// With the administrator's switch on, a connection without the hybrid
    /// fails in its handshake; turned off again, it is taken.
    #[tokio::test]
    async fn the_switch_refuses_a_visitor_without_the_hybrid() {
        use rustls::crypto::aws_lc_rs::kx_group;
        let gate = gate();
        gate.tls.set_post_quantum_only(true);
        assert!(gate.tls.post_quantum_only());
        let refused = visit(&gate, &[kx_group::SECP384R1]).await;
        assert!(
            refused.as_ref().is_err_and(|e| e.contains("handshake")),
            "{refused:?}"
        );
        assert_eq!(visit(&gate, &[kx_group::X25519MLKEM768]).await, Ok(true));
        gate.tls.set_post_quantum_only(false);
        assert_eq!(visit(&gate, &[kx_group::SECP384R1]).await, Ok(false));
    }

    /// The app's link: a ClientHello that offers `homesm-link/1` gets the
    /// link key's certificate while the home has one, with the hybrid alone
    /// and the TLS exporter value carried to the core; none refuses it.
    #[tokio::test]
    async fn the_apps_link_gets_the_link_key_and_its_exporter_value() {
        use homesm_remote_link_proto::tunnel::{Stream, encode};
        let gate = gate();
        let key = homesm_link::key::LinkKey::generate().unwrap();
        let pin = key.fingerprint().unwrap();
        let link = |gate: Arc<Gate>| {
            let pin = pin.clone();
            async move {
                let (mut relay, home) = tokio::io::duplex(64 * 1024);
                let served = tokio::spawn(async move { start(home, &gate).await });
                let line = encode(&Message::Stream(Stream {
                    remote: "203.0.113.9:44000".into(),
                    sni: HOST.into(),
                }))
                .unwrap();
                relay.write_all(&line).await.unwrap();
                let phone = homesm_link::client::outside(relay, &pin, HOST).await;
                let served = served.await.unwrap();
                (phone.map(|(_, x)| x), served)
            }
        };
        let (phone, served) = link(gate.clone()).await;
        assert!(phone.is_err());
        assert!(served.is_err_and(|e| e.contains("no link key")));
        gate.tls
            .set_app_link(Some(homesm_link::tls::server_config(&key).unwrap()));
        // With the administrator's switch on or off, the link's own rules hold.
        gate.tls.set_post_quantum_only(false);
        let (phone, served) = link(gate.clone()).await;
        let visitor = served.unwrap().expect("a visitor");
        assert!(visitor.post_quantum);
        assert_eq!(
            visitor.link.unwrap().as_bytes(),
            phone.unwrap().as_bytes(),
            "both ends have the same exporter value"
        );
        // A browser is a browser, as before.
        assert_eq!(
            visit(&gate, &[rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768]).await,
            Ok(true)
        );
    }
}
