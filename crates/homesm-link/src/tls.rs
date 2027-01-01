//! The link's outside layer: TLS 1.3 with `homesm_tls::Link::Own`'s rules
//! (the hybrid key exchange X25519MLKEM768 alone, AES-256-GCM or
//! ChaCha20-Poly1305), the ALPN name [`crate::ALPN`], and the home's link
//! key's certificate, which the phone pins.
//!
//! The phone's check ([`Pinned`]): the certificate the home presents must
//! have the pinned fingerprint, compared in constant time, and the home's
//! signature of the handshake must verify with that certificate's key.
//! Nothing else of the certificate is read: not its names, not its dates.
//! The pin is a second, classical check; what proves the two ends to each
//! other is the inside layer.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};

use crate::key::LinkKey;
use crate::{ALPN, Error};

/// The home's configuration for the link's TLS: the link key's
/// certificate, the link's rules, the one ALPN name. No session is
/// resumed: each link is a full handshake, whose exporter value is its
/// own.
///
/// # Errors
/// A key that rustls does not take.
pub fn server_config(key: &LinkKey) -> Result<Arc<ServerConfig>, Error> {
    let mut config = homesm_tls::Link::Own
        .server()
        .map_err(|e| Error::Tls(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(vec![key.certificate_der()], key.key_der())
        .map_err(|e| Error::Tls(format!("the link key cannot be used: {e}")))?;
    config.alpn_protocols = vec![ALPN.to_vec()];
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    Ok(Arc::new(config))
}

/// The phone's configuration: the link's rules, the one ALPN name, and the
/// check of the pinned certificate. No session is resumed.
///
/// # Errors
/// A pin that is not a fingerprint.
pub fn client_config(pin: &str) -> Result<Arc<ClientConfig>, Error> {
    let pin = crate::from_b64(pin).filter(|p| p.len() == 32).ok_or(Error::Pin)?;
    let verifier = Arc::new(Pinned {
        pin,
        algorithms: homesm_tls::Link::Own.provider().signature_verification_algorithms,
    });
    let mut config = homesm_tls::Link::Own
        .client()
        .map_err(|e| Error::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![ALPN.to_vec()];
    config.resumption = rustls::client::Resumption::disabled();
    Ok(Arc::new(config))
}

/// The check of the home's certificate by its pinned fingerprint.
#[derive(Debug)]
pub struct Pinned {
    /// SHA-256 of the pinned SubjectPublicKeyInfo.
    pin: Vec<u8>,
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let presented = crate::key::fingerprint(end_entity)
            .ok()
            .and_then(|f| crate::from_b64(&f))
            .ok_or(rustls::Error::InvalidCertificate(
                rustls::CertificateError::BadEncoding,
            ))?;
        if aws_lc_rs::constant_time::verify_slices_are_equal(&presented, &self.pin).is_err() {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // The link is TLS 1.3 alone.
        Err(rustls::Error::General("the link is TLS 1.3 alone".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Whether a server's TLS connection is a link: it agreed the link's ALPN
/// name.
pub fn is_link(alpn: Option<&[u8]>) -> bool {
    alpn == Some(ALPN)
}
