//! HTTPS to a camera. A camera shows a certificate it signed itself, so no
//! authority vouches for it and its name says nothing of its address. This
//! module checks instead:
//!
//! 1. **The handshake:** the camera proves that it holds the certificate's
//!    private key (TLS 1.2 or 1.3, with the signature algorithms of homesm-tls).
//! 2. **Pinned:** the certificate is the very one (its SHA-256) that the
//!    camera showed when it was added. A camera that shows another one is
//!    refused until it is added again.
//!
//! While a camera is added, any certificate is accepted and recorded.
//!
//! A picture address whose certificate the person asked to check is checked
//! as a browser does instead ([`Expect::Authorities`]): signed by an
//! authority among this machine's root certificates, valid now, and for the
//! address's name.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    /// Any certificate, its SHA-256 recorded here: while a camera is added.
    Learn(Arc<Mutex<Option<String>>>),
    /// Only the certificate with this SHA-256.
    Pin(String),
    /// A certificate an authority among this machine's root certificates
    /// signed, for the address's name.
    Authorities,
}

impl Expect {
    pub fn learn() -> (Expect, Arc<Mutex<Option<String>>>) {
        let slot = Arc::new(Mutex::new(None));
        (Expect::Learn(slot.clone()), slot)
    }
}

/// The certificate's SHA-256 a learning connection recorded.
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
            // Authorities are checked by rustls's own verifier, never here.
            Expect::Pin(_) | Expect::Authorities => Err(Error::InvalidCertificate(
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

/// A client configuration that accepts what `expect` says. It keeps no
/// sessions: a camera is asked seldom, and a session kept would hold memory.
/// The machine's root certificates are read for each connection that checks
/// them, and let go after it: such an address is asked seldom too.
pub fn client_config(expect: Expect) -> Result<Arc<ClientConfig>, String> {
    let provider = homesm_tls::Link::DeviceClient.provider();
    let builder = homesm_tls::Link::DeviceClient
        .client()
        .map_err(|e| e.to_string())?;
    let mut config = if matches!(expect, Expect::Authorities) {
        builder.with_root_certificates(roots()?).with_no_client_auth()
    } else {
        let verifier = Arc::new(Verifier { expect, provider });
        builder
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth()
    };
    config.resumption = rustls::client::Resumption::disabled();
    Ok(Arc::new(config))
}

/// This machine's root certificates.
fn roots() -> Result<rustls::RootCertStore, String> {
    let found = rustls_native_certs::load_native_certs();
    let mut roots = rustls::RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(found.certs);
    if added == 0 {
        return Err(match found.errors.first() {
            Some(e) => format!("no root certificates could be read on this machine ({e})"),
            None => {
                "this machine has no root certificates (a package such as ca-certificates gives them)".into()
            }
        });
    }
    Ok(roots)
}

/// TLS over `tcp`, the handshake within `timeout`.
pub async fn wrap(
    tcp: TcpStream,
    host: &str,
    expect: Expect,
    timeout: Duration,
) -> io::Result<TlsStream<TcpStream>> {
    // A configuration that cannot be made (no root certificates on this
    // machine) is no fault of the camera's.
    let config = client_config(expect).map_err(|e| io::Error::new(io::ErrorKind::Unsupported, e))?;
    let name = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(host.to_owned())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?,
    };
    tokio::time::timeout(timeout, TlsConnector::from(config).connect(name, tcp))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{host}: no TLS handshake")))?
}

/// Whether a connection failed because the camera showed another
/// certificate than the one pinned.
pub fn refused_certificate(e: &io::Error) -> bool {
    matches!(
        certificate_error(e),
        Some(CertificateError::ApplicationVerificationFailure)
    )
}

/// The certificate error a connection failed with, if any.
fn certificate_error(e: &io::Error) -> Option<&CertificateError> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = e.get_ref().map(|i| i as _);
    while let Some(err) = cur {
        if let Some(Error::InvalidCertificate(c)) = err.downcast_ref::<Error>() {
            return Some(c);
        }
        if let Some(io) = err.downcast_ref::<io::Error>() {
            cur = io.get_ref().map(|i| i as _);
            continue;
        }
        cur = err.source();
    }
    None
}

/// Why a certificate checked against the machine's authorities was refused,
/// in plain words; `None` when the connection failed for another reason.
pub fn authorities_refused(e: &io::Error) -> Option<String> {
    let why = match certificate_error(e)? {
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            "is for another name than the address's"
        }
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => "has expired",
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            "is not valid yet (or this machine's clock is wrong)"
        }
        CertificateError::Revoked => "has been revoked",
        // An unknown issuer, and what else a camera's own certificate is
        // refused for: one that is its own authority (`CA:TRUE`, webpki's
        // "CA used as end entity"), an extension or an encoding the check
        // does not take.
        _ => "is not signed by an authority this machine trusts (a camera's own certificate is not)",
    };
    Some(why.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_and_refusals() {
        assert_eq!(
            fingerprint(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let e = io::Error::other(Error::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        ));
        assert!(refused_certificate(&e));
        assert!(refused_certificate(&io::Error::other(e)));
        assert!(!refused_certificate(&io::Error::other("x")));
        assert!(client_config(Expect::Pin("00".into())).is_ok());
        let unknown = io::Error::other(Error::InvalidCertificate(CertificateError::UnknownIssuer));
        assert!(!refused_certificate(&unknown), "not a pin's refusal");
        assert!(
            authorities_refused(&unknown)
                .unwrap()
                .contains("not signed by an authority")
        );
        let name = io::Error::other(io::Error::other(Error::InvalidCertificate(
            CertificateError::NotValidForName,
        )));
        assert_eq!(
            authorities_refused(&name).as_deref(),
            Some("is for another name than the address's")
        );
        assert!(authorities_refused(&io::Error::other("x")).is_none());
    }
}
