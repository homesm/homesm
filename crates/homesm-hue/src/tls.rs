//! Checking a Hue Bridge's certificate.
//!
//! A bridge's certificate names no address: its subject is `C=NL,
//! O=Philips Hue, CN=<bridge id>`, without a subjectAltName. So the usual
//! check of a host name cannot be made, and this module checks instead:
//!
//! 1. **The handshake:** the bridge proves that it holds the certificate's
//!    private key (TLS 1.2 or 1.3, with the signature algorithms of homesm-tls).
//! 2. **Signed by Signify:** the certificate chains, through the
//!    intermediates the bridge sends, to one of Signify's two roots built
//!    into this module (`certs/`), is valid at the current time and is
//!    allowed for server authentication; and its common name is the
//!    bridge's id (16 hexadecimal digits, in any case).
//! 3. **Or pinned:** an older bridge signs its certificate itself. Such a
//!    certificate is accepted only if it is the very one (its SHA-256) that
//!    was seen when the bridge was paired, when its common name was the id
//!    the bridge reported.
//!
//! Not checked: revocation (Signify publishes no revocation list for
//! bridges) and the address the bridge is reached at.

use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{Resumption, verify_server_cert_signed_by_trust_anchor};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};

/// Signify's roots for bridge certificates: "root-bridge" (Philips Hue,
/// 2017 to 2038) for the Hue Bridge, "Hue Root CA 01" (Signify Hue, 2025 to
/// 2050) for the Hue Bridge Pro.
const SIGNIFY_ROOTS: [&str; 2] = [
    include_str!("../certs/hue-root-bridge.pem"),
    include_str!("../certs/hue-root-ca-01.pem"),
];

/// TLS sessions kept per bridge for a quick reconnection, at most.
const SESSIONS: usize = 4;

/// The roots a bridge's certificate may chain to.
#[derive(Debug, Clone)]
pub struct Trust {
    roots: Arc<RootCertStore>,
}

impl Trust {
    /// Signify's roots.
    pub fn signify() -> Trust {
        let ders = SIGNIFY_ROOTS
            .iter()
            .filter_map(|pem| CertificateDer::from_pem_slice(pem.as_bytes()).ok())
            .map(|c| c.to_vec())
            .collect::<Vec<_>>();
        Trust::with_roots(&ders)
    }

    /// Other roots, in DER: for tests against a bridge of their own.
    pub fn with_roots(ders: &[Vec<u8>]) -> Trust {
        let mut roots = RootCertStore::empty();
        for der in ders {
            if let Err(e) = roots.add(CertificateDer::from(der.clone())) {
                tracing::warn!("a root certificate was not taken: {e}");
            }
        }
        Trust {
            roots: Arc::new(roots),
        }
    }

    /// How many roots it holds.
    pub fn roots(&self) -> usize {
        self.roots.len()
    }
}

/// What a connection saw of a certificate, for pairing.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    /// The subject's common name.
    pub cn: Option<String>,
    /// SHA-256 of the certificate, 64 hexadecimal digits.
    pub sha256: String,
    /// It chains to one of the roots and is valid now.
    pub signed: bool,
}

/// What a connection accepts.
#[derive(Debug, Clone)]
pub enum Expect {
    /// A paired bridge: signed by a root with its id as the common name, or
    /// the pinned certificate.
    Bridge { id: String, pin: Option<String> },
    /// Any certificate, recorded here: only for reading the bridge's public
    /// configuration while pairing, never for anything secret.
    Learn(Arc<Mutex<Option<Seen>>>),
}

#[derive(Debug)]
struct Verifier {
    roots: Arc<RootCertStore>,
    expect: Expect,
    provider: Arc<CryptoProvider>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of a certificate, in hexadecimal.
pub fn fingerprint(der: &[u8]) -> String {
    hex(&Sha256::digest(der))
}

/// One DER element: its tag, its content, and what follows it.
fn tlv(d: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *d.first()?;
    let first = *d.get(1)? as usize;
    let (len, head) = if first < 0x80 {
        (first, 2)
    } else {
        let n = first & 0x7f;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | *d.get(2 + i)? as usize;
        }
        (len, 2 + n)
    };
    let content = d.get(head..head.checked_add(len)?)?;
    Some((tag, content, &d[head + len..]))
}

/// The subject's common name (OID 2.5.4.3) of a certificate.
pub fn common_name(cert: &[u8]) -> Option<String> {
    let (0x30, cert, _) = tlv(cert)? else {
        return None;
    };
    let (0x30, tbs, _) = tlv(cert)? else {
        return None;
    };
    // [0] version (absent in version 1), serial, signature, issuer,
    // validity, subject.
    let (tag, _, mut rest) = tlv(tbs)?;
    if tag == 0xa0 {
        rest = tlv(rest)?.2;
    }
    for _ in 0..3 {
        rest = tlv(rest)?.2;
    }
    let (0x30, mut names, _) = tlv(rest)? else {
        return None;
    };
    while !names.is_empty() {
        let (tag, mut set, next) = tlv(names)?;
        names = next;
        if tag != 0x31 {
            continue;
        }
        while !set.is_empty() {
            let (_, pair, next) = tlv(set)?;
            set = next;
            let (0x06, oid, value) = tlv(pair)? else {
                continue;
            };
            if oid != [0x55, 0x04, 0x03] {
                continue;
            }
            let (tag, text, _) = tlv(value)?;
            // UTF8String, PrintableString, IA5String, T61String.
            if matches!(tag, 0x0c | 0x13 | 0x16 | 0x14) {
                return String::from_utf8(text.to_vec()).ok();
            }
        }
    }
    None
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let sha256 = fingerprint(end_entity);
        let cn = common_name(end_entity);
        let chain = ParsedCertificate::try_from(end_entity).and_then(|cert| {
            verify_server_cert_signed_by_trust_anchor(
                &cert,
                &self.roots,
                intermediates,
                now,
                self.provider.signature_verification_algorithms.all,
            )
        });
        match &self.expect {
            Expect::Learn(slot) => {
                if let Ok(mut s) = slot.lock() {
                    *s = Some(Seen {
                        cn,
                        sha256,
                        signed: chain.is_ok(),
                    });
                }
                Ok(ServerCertVerified::assertion())
            }
            Expect::Bridge { id, pin } => {
                let named = cn.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(id));
                if named && chain.is_ok() {
                    return Ok(ServerCertVerified::assertion());
                }
                if pin.as_deref() == Some(sha256.as_str()) {
                    return Ok(ServerCertVerified::assertion());
                }
                Err(match chain {
                    Ok(()) => Error::InvalidCertificate(CertificateError::NotValidForName),
                    Err(e) if pin.is_none() => e,
                    Err(_) => Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure),
                })
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A client configuration that accepts what `expect` says.
pub fn client_config(trust: &Trust, expect: Expect) -> Result<Arc<ClientConfig>, Error> {
    let provider = homesm_tls::Link::DeviceClient.provider();
    let verifier = Verifier {
        roots: trust.roots.clone(),
        expect,
        provider: provider.clone(),
    };
    let mut config = homesm_tls::Link::DeviceClient
        .client()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.resumption = Resumption::in_memory_sessions(SESSIONS);
    Ok(Arc::new(config))
}

/// The name a bridge is asked for: its id, when known (sent as the TLS
/// server name, as Signify advises), else its address.
pub fn server_name(id: Option<&str>, host: &str) -> ServerName<'static> {
    if let Some(name) = id.and_then(|i| ServerName::try_from(i.to_ascii_lowercase()).ok()) {
        return name;
    }
    let ip = host
        .rsplit_once(':')
        .filter(|(_, p)| p.parse::<u16>().is_ok())
        .map_or(host, |(h, _)| h)
        .trim_start_matches('[')
        .trim_end_matches(']');
    match ip.parse::<std::net::IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(ip.to_owned())
            .unwrap_or_else(|_| ServerName::IpAddress(std::net::Ipv4Addr::LOCALHOST.into())),
    }
}

/// Why a connection's certificate was refused, in plain words, when that
/// was the reason it failed.
pub fn refusal(e: &std::io::Error) -> Option<String> {
    let inner = e.get_ref()?.downcast_ref::<Error>()?;
    let Error::InvalidCertificate(c) = inner else {
        return None;
    };
    Some(match c {
        CertificateError::NotValidForName => "its certificate names another bridge".to_owned(),
        CertificateError::ApplicationVerificationFailure => {
            "its certificate is not the one it had when it was paired".to_owned()
        }
        CertificateError::UnknownIssuer => "its certificate is not signed by Signify".to_owned(),
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            "its certificate has expired (or this machine's clock is wrong)".to_owned()
        }
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            "its certificate is not valid yet (or this machine's clock is wrong)".to_owned()
        }
        other => format!("its certificate was refused ({other:?})"),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn signify_roots_are_read() {
        assert_eq!(Trust::signify().roots(), 2);
        for pem in SIGNIFY_ROOTS {
            let der = CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
            let cn = common_name(&der).unwrap();
            assert!(cn == "root-bridge" || cn == "Hue Root CA 01", "{cn}");
        }
        let der = CertificateDer::from_pem_slice(SIGNIFY_ROOTS[0].as_bytes()).unwrap();
        assert_eq!(
            fingerprint(&der),
            "f0bd8e6509e82f774d63bc009d5388c969fe3dcf7d6d541d6351b72b898d8acf"
        );
    }

    #[test]
    fn a_bridge_certificate_names_its_id() {
        let der = include_bytes!("../tests/certs/bridge-a.der");
        assert_eq!(common_name(der).as_deref(), Some("001788fffe1a2b3c"));
        let der = include_bytes!("../tests/certs/bridge-b.der");
        assert_eq!(common_name(der).as_deref(), Some("001788fffe4d5e6f"));
        assert_eq!(common_name(&[0x30, 0x03, 0x02, 0x01, 0x01]), None);
        assert_eq!(common_name(&[]), None);
        assert_eq!(common_name(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff]), None);
    }

    #[test]
    fn server_names() {
        assert_eq!(
            server_name(Some("001788FFFE1A2B3C"), "192.168.1.20"),
            ServerName::try_from("001788fffe1a2b3c").unwrap()
        );
        assert!(matches!(
            server_name(None, "192.168.1.20:443"),
            ServerName::IpAddress(_)
        ));
    }
}
