//! An SMHUB's certificate. A hub shows a certificate it signed itself
//! (`CN=smhub.local`), so no authority vouches for it and its name says
//! nothing of its address. The module checks instead:
//!
//! 1. **The handshake:** the hub proves that it holds the certificate's
//!    private key (TLS 1.2 or 1.3, with the signature algorithms of homesm-tls).
//! 2. **Pinned:** the certificate is the very one (its SHA-256) that the hub
//!    showed when it was added. A hub that shows another one is refused
//!    until a person trusts the new one in the `reconnect` conversation.
//!
//! While a hub is found or added, any certificate is accepted and
//! recorded; nothing secret is sent on such a connection but the sign-in
//! the person types for that hub.

use std::io;
use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// What a connection accepts.
#[derive(Debug, Clone)]
pub enum Expect {
    /// Any certificate, its SHA-256 recorded here.
    Learn(Arc<Mutex<Option<String>>>),
    /// Only the certificate with this SHA-256.
    Pin(String),
}

impl Expect {
    pub fn learn() -> (Expect, Arc<Mutex<Option<String>>>) {
        let slot = Arc::new(Mutex::new(None));
        (Expect::Learn(slot.clone()), slot)
    }
}

/// The SHA-256 a learning connection recorded.
pub fn seen(slot: &Arc<Mutex<Option<String>>>) -> Option<String> {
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
                    *s = Some(sha256);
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

fn client_config(expect: Expect) -> Result<Arc<ClientConfig>, String> {
    let provider = homesm_tls::Link::DeviceClient.provider();
    let verifier = Verifier {
        expect,
        provider: provider.clone(),
    };
    let config = homesm_tls::Link::DeviceClient
        .client()
        .map_err(|e| format!("TLS cannot be set up: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// TLS on an open connection to `host` (its name, or its IP address).
pub async fn wrap(tcp: TcpStream, host: &str, expect: Expect) -> io::Result<TlsStream<TcpStream>> {
    let config = client_config(expect).map_err(io::Error::other)?;
    let name = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(host.to_owned())
            .map_err(|_| io::Error::other(format!("{host} is not a host name")))?,
    };
    TlsConnector::from(config).connect(name, tcp).await
}

/// Whether a connection failed because the certificate is not the pinned one.
pub fn refused_certificate(e: &io::Error) -> bool {
    e.get_ref()
        .and_then(|i| i.downcast_ref::<Error>())
        .is_some_and(|i| matches!(i, Error::InvalidCertificate(_)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn fingerprints_are_hex() {
        assert_eq!(
            fingerprint(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let (e, slot) = Expect::learn();
        assert!(matches!(e, Expect::Learn(_)));
        assert_eq!(seen(&slot), None);
    }
}
