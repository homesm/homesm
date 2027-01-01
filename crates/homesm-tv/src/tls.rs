//! TLS to the TVs. Each of them shows a certificate it signed itself (LG's
//! on port 3001, Samsung's on 8002, an Android TV's on 6466 and 6467), so
//! no authority vouches for it and its name says nothing of its address.
//! This module checks instead:
//!
//! 1. **The handshake:** the TV proves that it holds the certificate's
//!    private key (TLS 1.2 or 1.3, with the signature algorithms of homesm-tls).
//! 2. **Pinned:** the certificate is the very one (its SHA-256) that the TV
//!    showed when it was added. A TV that shows another one is refused until
//!    it is added again.
//!
//! While a TV is added, any certificate is accepted and recorded; what the
//! module sends on that connection is what pairing needs.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::identity::Identity;

/// TLS sessions kept per configuration for a quick reconnection.
const SESSIONS: usize = 2;

/// What a connection saw of the TV's certificate.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    /// SHA-256 of the certificate, 64 hexadecimal digits.
    pub sha256: String,
    pub der: Vec<u8>,
}

/// What a connection accepts.
#[derive(Debug, Clone)]
pub enum Expect {
    /// Any certificate, recorded here: while a TV is added.
    Learn(Arc<Mutex<Option<Seen>>>),
    /// Only the certificate with this SHA-256.
    Pin(String),
}

impl Expect {
    pub fn learn() -> (Expect, Arc<Mutex<Option<Seen>>>) {
        let slot = Arc::new(Mutex::new(None));
        (Expect::Learn(slot.clone()), slot)
    }
}

/// The certificate a learning connection recorded.
pub fn seen(slot: &Arc<Mutex<Option<Seen>>>) -> Option<Seen> {
    slot.lock().ok().and_then(|s| s.clone())
}

pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug)]
struct Verifier {
    expect: Expect,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let sha256 = fingerprint(end_entity);
        match &self.expect {
            Expect::Learn(slot) => {
                if let Ok(mut s) = slot.lock() {
                    *s = Some(Seen {
                        sha256,
                        der: end_entity.to_vec(),
                    });
                }
                Ok(ServerCertVerified::assertion())
            }
            Expect::Pin(pin) if *pin == sha256 => Ok(ServerCertVerified::assertion()),
            Expect::Pin(_) => Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            )),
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

/// A client configuration that accepts what `expect` says, showing
/// `identity` when the TV asks for a client certificate.
pub fn client_config(expect: Expect, identity: Option<&Identity>) -> Result<Arc<ClientConfig>, String> {
    let provider = homesm_tls::Link::DeviceClient.provider();
    let verifier = Arc::new(Verifier {
        expect,
        provider: provider.clone(),
    });
    let builder = homesm_tls::Link::DeviceClient
        .client()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let mut config = match identity {
        Some(id) => builder
            .with_client_auth_cert(
                vec![CertificateDer::from(id.cert.clone())],
                PrivateKeyDer::Pkcs8(id.key.clone().into()),
            )
            .map_err(|e| format!("this module's identity was refused: {e}"))?,
        None => builder.with_no_client_auth(),
    };
    config.resumption = Resumption::in_memory_sessions(SESSIONS);
    Ok(Arc::new(config))
}

/// A TCP connection within `timeout`, with keep-alive: a TV that loses its
/// power or its network is noticed within about a minute (30 s idle, then
/// 3 probes 10 s apart) even when nothing is sent.
pub async fn tcp(host: &str, port: u16, timeout: Duration) -> io::Result<TcpStream> {
    let s = tokio::time::timeout(timeout, TcpStream::connect((host, port)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{host}:{port} did not answer")))??;
    let _ = s.set_nodelay(true);
    let keep = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(10))
        .with_retries(3);
    if let Err(e) = socket2::SockRef::from(&s).set_tcp_keepalive(&keep) {
        tracing::debug!("TCP keep-alive was not set: {e}");
    }
    Ok(s)
}

/// TLS over a new TCP connection, the handshake within `timeout` too.
pub async fn connect(
    host: &str,
    port: u16,
    expect: Expect,
    identity: Option<&Identity>,
    timeout: Duration,
) -> io::Result<TlsStream<TcpStream>> {
    let config = client_config(expect, identity).map_err(io::Error::other)?;
    let tcp = tcp(host, port, timeout).await?;
    let name = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(host.to_owned())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?,
    };
    tokio::time::timeout(timeout, TlsConnector::from(config).connect(name, tcp))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{host}:{port}: no TLS handshake"),
            )
        })?
}

/// Whether the TV ended the handshake with an alert about this module's
/// certificate: it does not know it (any more).
pub fn refused_by_peer(e: &io::Error) -> bool {
    use rustls::AlertDescription as A;
    e.get_ref()
        .and_then(|i| i.downcast_ref::<Error>())
        .is_some_and(|e| {
            matches!(
                e,
                Error::AlertReceived(
                    A::BadCertificate
                        | A::CertificateUnknown
                        | A::UnknownCA
                        | A::AccessDenied
                        | A::CertificateRequired
                )
            )
        })
}

/// Whether a connection failed because the TV showed another certificate.
pub fn refused_certificate(e: &io::Error) -> bool {
    e.get_ref()
        .and_then(|i| i.downcast_ref::<Error>())
        .is_some_and(|e| {
            matches!(
                e,
                Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure)
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints() {
        assert_eq!(
            fingerprint(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let e = io::Error::other(Error::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        ));
        assert!(refused_certificate(&e));
        assert!(!refused_certificate(&io::Error::other("x")));
    }
}
