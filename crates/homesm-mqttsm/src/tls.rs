//! MQTT over TLS on a port of its own (8883 unless set otherwise): TLS 1.2
//! and 1.3 by rustls, with homesm-tls's rules for a server anyone may reach
//! (the hybrid key exchange X25519MLKEM768 first), as HomeSM's
//! HTTPS clients have (`docs/modules/mqttsm.md#mqtt-over-tls`).
//!
//! The certificate and its key come as PEM, pasted or in files; files are
//! read again when they change, so a renewed certificate is served without a
//! restart. A client is served as one from the network once its handshake is
//! done: it logs in with an account as on the plain port. Handshakes under
//! way are bounded in number and in time, so that clients that open
//! connections and say nothing cost little.

use std::cell::{Cell, RefCell};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::conn::{self, Peer, Shared};

/// The port MQTT over TLS is served on unless set otherwise.
pub const PORT: u16 = 8883;
/// Handshakes under way at once, at most (as many as connections waiting
/// for their CONNECT), and how long one may take.
const HANDSHAKES: usize = 64;
const HANDSHAKE_TIME: Duration = Duration::from_secs(10);
/// The largest certificate chain or key read.
pub const MAX_PEM: usize = 64 * 1024;
/// The longest chain served.
const MAX_CHAIN: usize = 8;

/// A certificate ready to be served, and what is told about it.
#[derive(Clone)]
pub struct Certificate {
    config: Arc<ServerConfig>,
    /// The SHA-256 of the server's certificate, in lower-case hexadecimal:
    /// what a client that pins it compares.
    pub sha256: String,
    /// When it stops being valid, in seconds since 1970 (UTC), when its
    /// validity could be read.
    pub not_after: Option<i64>,
}

impl std::fmt::Debug for Certificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Certificate")
            .field("sha256", &self.sha256)
            .field("not_after", &self.not_after)
            .finish_non_exhaustive()
    }
}

impl Certificate {
    /// From PEM: the chain, the server's certificate first, and its private
    /// key (PKCS #8, PKCS #1 or SEC 1). Line breaks may be missing or
    /// changed, as a pasted text's often are.
    pub fn from_pem(chain: &str, key: &str) -> Result<Certificate, String> {
        if chain.len() > MAX_PEM || key.len() > MAX_PEM {
            return Err(format!("a certificate or key is at most {} KiB", MAX_PEM / 1024));
        }
        let chain = normalize_pem(chain);
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(chain.as_bytes())
            .collect::<Result<_, _>>()
            .map_err(|e| format!("the certificate cannot be read: {e}"))?;
        let Some(leaf) = certs.first() else {
            return Err("no certificate was found (PEM, from -----BEGIN CERTIFICATE-----)".into());
        };
        if certs.len() > MAX_CHAIN {
            return Err(format!("a chain holds at most {MAX_CHAIN} certificates"));
        }
        let sha256 = crate::auth::hex(&Sha256::digest(leaf.as_ref()));
        let not_after = not_after(leaf.as_ref());
        let key = PrivateKeyDer::from_pem_slice(normalize_pem(key).as_bytes())
            .map_err(|e| format!("the private key cannot be read: {e}"))?;
        let config = homesm_tls::Link::Outside
            .server()
            .map_err(|e| format!("TLS cannot be set up: {e}"))?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| format!("the certificate and key cannot be served: {e}"))?;
        Ok(Certificate {
            config: Arc::new(config),
            sha256,
            not_after,
        })
    }

    /// From files of PEM.
    pub fn from_files(chain: &Path, key: &Path) -> Result<Certificate, String> {
        let read = |p: &Path| -> Result<String, String> {
            let len = std::fs::metadata(p)
                .map_err(|e| format!("cannot read {}: {e}", p.display()))?
                .len();
            if len > MAX_PEM as u64 {
                return Err(format!("{} is larger than {} KiB", p.display(), MAX_PEM / 1024));
            }
            std::fs::read_to_string(p).map_err(|e| format!("cannot read {}: {e}", p.display()))
        };
        Certificate::from_pem(&read(chain)?, &read(key)?)
    }

    /// The SHA-256 as certificates are usually shown: `9E:20:5D:…`.
    pub fn fingerprint(&self) -> String {
        let up = self.sha256.to_ascii_uppercase();
        let pairs: Vec<&str> = (0..up.len() / 2)
            .filter_map(|i| up.get(2 * i..2 * i + 2))
            .collect();
        pairs.join(":")
    }
}

/// PEM blocks rebuilt with their lines as PEM wants them, whatever line
/// breaks and spaces the text came with; what lies outside them is dropped.
pub(crate) fn normalize_pem(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 32);
    let mut rest = text;
    while let Some(at) = rest.find("-----BEGIN ") {
        let after = &rest[at + "-----BEGIN ".len()..];
        let Some(end_label) = after.find("-----") else {
            break;
        };
        let label = after[..end_label].trim();
        let body = &after[end_label + 5..];
        let footer = format!("-----END {label}-----");
        let Some(stop) = body.find(&footer) else { break };
        let b64: String = body[..stop].chars().filter(|c| !c.is_whitespace()).collect();
        out.push_str("-----BEGIN ");
        out.push_str(label);
        out.push_str("-----\n");
        for chunk in b64.as_bytes().chunks(64) {
            out.push_str(&String::from_utf8_lossy(chunk));
            out.push('\n');
        }
        out.push_str(&footer);
        out.push('\n');
        rest = &body[stop + footer.len()..];
    }
    out
}

/// One DER element: its tag, its content and what follows it.
fn tlv(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, b) = b.split_first()?;
    let (&first, b) = b.split_first()?;
    let (len, b) = if first < 0x80 {
        (usize::from(first), b)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 {
            return None;
        }
        let (bytes, rest) = b.split_at_checked(n)?;
        (bytes.iter().fold(0usize, |a, &x| (a << 8) | usize::from(x)), rest)
    };
    let (content, rest) = b.split_at_checked(len)?;
    Some((tag, content, rest))
}

/// The end of a certificate's validity, in seconds since 1970 (UTC):
/// Certificate → tbsCertificate → [version], serial, signature, issuer,
/// validity → notAfter.
fn not_after(der: &[u8]) -> Option<i64> {
    let (_, cert, _) = tlv(der)?;
    let (_, mut tbs, _) = tlv(cert)?;
    let (tag, _, rest) = tlv(tbs)?;
    if tag == 0xa0 {
        tbs = rest;
    }
    for _ in 0..3 {
        tbs = tlv(tbs)?.2;
    }
    let (_, validity, _) = tlv(tbs)?;
    let (_, _, rest) = tlv(validity)?;
    let (tag, time, _) = tlv(rest)?;
    der_time(tag, time)
}

/// UTCTime (`YYMMDDHHMMSSZ`, years 1950 to 2049) or GeneralizedTime
/// (`YYYYMMDDHHMMSSZ`), as RFC 5280 writes them, in seconds since 1970.
fn der_time(tag: u8, t: &[u8]) -> Option<i64> {
    let digits = |s: &[u8]| -> Option<i64> {
        s.iter().try_fold(0i64, |a, &c| {
            c.is_ascii_digit().then(|| a * 10 + i64::from(c - b'0'))
        })
    };
    let (year, rest) = match tag {
        0x17 if t.len() == 13 => {
            let yy = digits(t.get(..2)?)?;
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, t.get(2..)?)
        }
        0x18 if t.len() == 15 => (digits(t.get(..4)?)?, t.get(4..)?),
        _ => return None,
    };
    if rest.last() != Some(&b'Z') {
        return None;
    }
    let f = |i: usize| digits(rest.get(i..i + 2)?);
    let (month, day, h, m, s) = (f(0)?, f(2)?, f(4)?, f(6)?, f(8)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || h > 23 || m > 59 || s > 60 {
        return None;
    }
    let days = homesm_base::time::days_from_civil(year, u32::try_from(month).ok()?, u32::try_from(day).ok()?);
    Some(days * 86_400 + h * 3600 + m * 60 + s)
}

/// A TLS port being served. Dropping it stops taking connections; those
/// already served go on until they end.
pub struct Port {
    addr: SocketAddr,
    acceptor: Rc<RefCell<TlsAcceptor>>,
    task: tokio::task::JoinHandle<()>,
}

impl Port {
    /// The address it listens on, as bound.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Serves the connections that come from now on with another
    /// certificate.
    pub fn replace(&self, cert: &Certificate) {
        *self.acceptor.borrow_mut() = TlsAcceptor::from(cert.config.clone());
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Binds `addr` and serves MQTT over TLS on it, on the broker's thread.
pub(crate) fn listen(addr: SocketAddr, cert: &Certificate, shared: Rc<Shared>) -> Result<Port, String> {
    let bound = std::net::TcpListener::bind(addr)
        .and_then(|l| l.set_nonblocking(true).map(|()| l))
        .and_then(TcpListener::from_std)
        .map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    let addr = bound.local_addr().unwrap_or(addr);
    let acceptor = Rc::new(RefCell::new(TlsAcceptor::from(cert.config.clone())));
    let task = tokio::task::spawn_local(accept(bound, acceptor.clone(), shared));
    Ok(Port { addr, acceptor, task })
}

/// Counts a handshake under way for as long as it lives.
struct Busy(Rc<Cell<usize>>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

async fn accept(l: TcpListener, acceptor: Rc<RefCell<TlsAcceptor>>, shared: Rc<Shared>) {
    let busy = Rc::new(Cell::new(0usize));
    loop {
        let Ok((stream, _)) = l.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        if busy.get() >= HANDSHAKES {
            // Closed at once: the client tries again later.
            continue;
        }
        crate::tune(&stream);
        busy.set(busy.get() + 1);
        let guard = Busy(busy.clone());
        let a = acceptor.borrow().clone();
        let shared = shared.clone();
        tokio::task::spawn_local(async move {
            let done = tokio::time::timeout(HANDSHAKE_TIME, a.accept(stream)).await;
            drop(guard);
            match done {
                Ok(Ok(tls)) => conn::serve(tls, Peer::Network, shared).await,
                Ok(Err(e)) => tracing::debug!("a TLS handshake failed: {e}"),
                Err(_) => tracing::debug!("a TLS handshake took longer than {} s", HANDSHAKE_TIME.as_secs()),
            }
        });
    }
}

/// A certificate and key kept in files, read again when either changes:
/// told by their contents, which are small, not by their times, which some
/// file systems keep to the second or two.
#[derive(Debug)]
pub struct Files {
    pub chain: PathBuf,
    pub key: PathBuf,
    stamp: Option<[u8; 32]>,
}

impl Files {
    pub fn new(chain: PathBuf, key: PathBuf) -> Files {
        Files {
            chain,
            key,
            stamp: None,
        }
    }

    /// Notes how they are now, as just written, without reading them.
    pub fn noted(mut self) -> Files {
        self.stamp = self.stamp();
        self
    }

    /// The SHA-256 of both files; none while either is missing. A file too
    /// large to serve counts by its size, so that reading it says why.
    fn stamp(&self) -> Option<[u8; 32]> {
        let mut h = Sha256::new();
        for p in [&self.chain, &self.key] {
            let len = std::fs::metadata(p).ok()?.len();
            h.update(len.to_be_bytes());
            if len <= MAX_PEM as u64 {
                h.update(std::fs::read(p).ok()?);
            }
        }
        Some(h.finalize().into())
    }

    /// Reads them, and notes how they are now.
    pub fn load(&mut self) -> Result<Certificate, String> {
        self.stamp = self.stamp();
        Certificate::from_files(&self.chain, &self.key)
    }

    /// Reads them again when either has changed since last read.
    pub fn changed(&mut self) -> Option<Result<Certificate, String>> {
        let now = self.stamp();
        if now.is_none() || now == self.stamp {
            return None;
        }
        Some(self.load())
    }
}

/// What a certificate's validity calls for: none while more than 14 days
/// are left, else a warning in plain words.
pub fn expiry_warning(not_after: Option<i64>, now_s: i64) -> Option<String> {
    let end = not_after?;
    let left = end - now_s;
    let date = {
        let (y, m, d) = homesm_base::time::civil_from_days(end.div_euclid(86_400));
        format!("{y:04}-{m:02}-{d:02}")
    };
    if left <= 0 {
        Some(format!("the TLS certificate expired on {date}"))
    } else if left < 14 * 86_400 {
        Some(format!("the TLS certificate expires on {date}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = include_str!("../tests/certs/a.pem");
    const A_KEY: &str = include_str!("../tests/certs/a.key.pem");
    const B_KEY: &str = include_str!("../tests/certs/b.key.pem");

    #[test]
    fn a_certificate_is_read_with_its_fingerprint_and_end() {
        let c = Certificate::from_pem(A, A_KEY).unwrap();
        assert_eq!(
            c.sha256,
            "9e205dd3041bdfa8c26c52904656ec933d1875c729ac67dc4843c07d97da5292"
        );
        assert!(c.fingerprint().starts_with("9E:20:5D:D3:"));
        // notAfter=Oct 17 23:47:22 2126 GMT, as openssl shows it.
        let end = homesm_base::time::days_from_civil(2126, 10, 17) * 86_400 + 23 * 3600 + 47 * 60 + 22;
        assert_eq!(c.not_after, Some(end));
    }

    #[test]
    fn pasted_text_without_line_breaks_is_read() {
        let flat = A.replace('\n', " ");
        let key = A_KEY.replace('\n', "");
        let c = Certificate::from_pem(&format!("Bag Attributes {flat} trailing"), &key).unwrap();
        assert!(c.sha256.starts_with("9e205d"));
    }

    #[test]
    fn wrong_input_is_refused_in_plain_words() {
        let e = Certificate::from_pem("not a certificate", A_KEY).unwrap_err();
        assert!(e.contains("no certificate"), "{e}");
        let e = Certificate::from_pem(A, "nothing").unwrap_err();
        assert!(e.contains("private key"), "{e}");
        let e = Certificate::from_pem(A, B_KEY).unwrap_err();
        assert!(e.contains("cannot be served"), "{e}");
        let big = "x".repeat(MAX_PEM + 1);
        assert!(Certificate::from_pem(&big, A_KEY).is_err());
    }

    #[test]
    fn times_are_read_as_rfc_5280_writes_them() {
        assert_eq!(der_time(0x17, b"700101000000Z"), Some(0));
        assert_eq!(der_time(0x17, b"491231235959Z"), Some(2_524_607_999));
        assert_eq!(der_time(0x18, b"19700101000001Z"), Some(1));
        assert_eq!(der_time(0x17, b"7001010000Z"), None);
        assert_eq!(der_time(0x17, b"701301000000Z"), None);
        assert_eq!(der_time(0x05, b""), None);
        assert_eq!(not_after(&[0x30, 0x02, 0x30, 0x00]), None);
        assert_eq!(not_after(&[0x30, 0x85, 1, 1, 1, 1, 1]), None);
    }

    #[test]
    fn the_end_is_warned_of_two_weeks_ahead() {
        let day = 86_400;
        assert_eq!(expiry_warning(None, 0), None);
        assert_eq!(expiry_warning(Some(30 * day), 0), None);
        assert_eq!(
            expiry_warning(Some(10 * day), 0).as_deref(),
            Some("the TLS certificate expires on 1970-01-11")
        );
        assert_eq!(
            expiry_warning(Some(10 * day), 11 * day).as_deref(),
            Some("the TLS certificate expired on 1970-01-11")
        );
    }
}
