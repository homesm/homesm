//! The TLS of a Cast connection, and what is checked of a device's
//! certificate.
//!
//! A Cast device presents a certificate it makes and signs itself: it is
//! signed by no authority this module could check, names no address, and
//! is short-lived. So the module checks:
//!
//! 1. **The handshake:** TLS 1.2 or 1.3, with homesm-tls's rules for devices (no hybrid key exchange); the device
//!    proves that it holds the private key of the certificate it presents
//!    (its signature over the handshake is checked with the public key
//!    read from that certificate, X.509 version 1 or 3).
//!
//! Not checked: who signed the certificate, its dates, the names in it,
//! and that the device is a genuine Cast device (Google's own device
//! authentication is not done: Google's published Cast documentation
//! describes neither it nor the certificates it rests on). The connection
//! is therefore encrypted against anyone who only listens, but a device on
//! the home network that pretends to be a Cast device is not told apart.
//! Nothing secret is sent to a device: commands, and the addresses it is
//! asked to play.

use std::net::IpAddr;
use std::sync::Arc;

use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, SignatureVerificationAlgorithm, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme};

/// TLS sessions kept for a quick reconnection, at most (one per device).
const SESSIONS: usize = 32;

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
    let end = head.checked_add(len)?;
    Some((tag, d.get(head..end)?, d.get(end..)?))
}

/// A certificate's public key: the content of its algorithm identifier,
/// and the key itself (the bits of `subjectPublicKey`).
#[derive(Debug, PartialEq)]
pub struct PublicKey<'a> {
    pub algorithm: &'a [u8],
    pub key: &'a [u8],
}

/// Reads the public key of an X.509 certificate (version 1 or 3).
pub fn public_key(cert: &[u8]) -> Option<PublicKey<'_>> {
    let (0x30, cert, _) = tlv(cert)? else {
        return None;
    };
    let (0x30, tbs, _) = tlv(cert)? else {
        return None;
    };
    // [0] version (absent in version 1), serial, signature, issuer,
    // validity, subject, then the public key.
    let (tag, _, after) = tlv(tbs)?;
    let mut rest = if tag == 0xa0 { after } else { tbs };
    for _ in 0..5 {
        rest = tlv(rest)?.2;
    }
    let (0x30, spki, _) = tlv(rest)? else {
        return None;
    };
    let (0x30, algorithm, rest) = tlv(spki)? else {
        return None;
    };
    let (0x03, bits, _) = tlv(rest)? else {
        return None;
    };
    let (0, key) = bits.split_first()? else {
        return None;
    };
    Some(PublicKey { algorithm, key })
}

/// The algorithm identifier without RSA's empty parameters, which some
/// certificates leave out.
fn bare(id: &[u8]) -> &[u8] {
    id.strip_suffix(&[0x05, 0x00]).unwrap_or(id)
}

/// The schemes TLS 1.3 allows.
fn tls13(scheme: SignatureScheme) -> bool {
    matches!(
        scheme,
        SignatureScheme::ECDSA_NISTP256_SHA256
            | SignatureScheme::ECDSA_NISTP384_SHA384
            | SignatureScheme::ECDSA_NISTP521_SHA512
            | SignatureScheme::RSA_PSS_SHA256
            | SignatureScheme::RSA_PSS_SHA384
            | SignatureScheme::RSA_PSS_SHA512
            | SignatureScheme::ED25519
            | SignatureScheme::ED448
    )
}

#[derive(Debug)]
struct Verifier {
    provider: Arc<CryptoProvider>,
}

impl Verifier {
    /// Checks the device's signature over the handshake with its
    /// certificate's key. In TLS 1.3 the scheme names one algorithm; in
    /// TLS 1.2 any of the scheme's algorithms for that kind of key.
    fn check(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
        tls13: bool,
    ) -> Result<HandshakeSignatureValid, Error> {
        let bad = || Error::InvalidCertificate(CertificateError::BadSignature);
        let pk = public_key(cert).ok_or(Error::InvalidCertificate(CertificateError::BadEncoding))?;
        let algs: &[&dyn SignatureVerificationAlgorithm] = self
            .provider
            .signature_verification_algorithms
            .mapping
            .iter()
            .find(|(s, _)| *s == dss.scheme)
            .map(|(_, a)| *a)
            .ok_or_else(|| Error::General(format!("the device signed with {:?}", dss.scheme)))?;
        let algs = if tls13 { &algs[..algs.len().min(1)] } else { algs };
        let alg = algs
            .iter()
            .find(|a| bare(a.public_key_alg_id().as_ref()) == bare(pk.algorithm))
            .ok_or_else(bad)?;
        alg.verify_signature(pk.key, message, dss.signature())
            .map(|()| HandshakeSignatureValid::assertion())
            .map_err(|_| bad())
    }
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
        // Any certificate whose key can be read; the handshake's signature
        // is checked with it below.
        match public_key(end_entity) {
            Some(_) => Ok(ServerCertVerified::assertion()),
            None => Err(Error::InvalidCertificate(CertificateError::BadEncoding)),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.check(message, cert, dss, false)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        if !tls13(dss.scheme) {
            return Err(Error::General(format!(
                "the device signed with {:?}, which TLS 1.3 does not allow",
                dss.scheme
            )));
        }
        self.check(message, cert, dss, true)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// The client configuration for every device.
pub fn client_config() -> Result<Arc<ClientConfig>, Error> {
    let provider = homesm_tls::Link::DeviceClient.provider();
    let verifier = Verifier {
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

/// The name a device is asked for: its address (no name is sent).
pub fn server_name(host: &str) -> ServerName<'static> {
    match host.parse::<IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(host.to_owned())
            .unwrap_or_else(|_| ServerName::IpAddress(std::net::Ipv4Addr::LOCALHOST.into())),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    const RSA: &[u8] = include_bytes!("../tests/certs/cast-rsa.der");
    const RSA_KEY: &[u8] = include_bytes!("../tests/certs/cast-rsa.pub.der");
    const EC: &[u8] = include_bytes!("../tests/certs/cast-ec.der");
    const EC_KEY: &[u8] = include_bytes!("../tests/certs/cast-ec.pub.der");

    /// The key's bits, from the SubjectPublicKeyInfo OpenSSL wrote.
    fn bits(spki: &[u8]) -> &[u8] {
        let (_, inner, _) = tlv(spki).unwrap();
        let (_, _, rest) = tlv(inner).unwrap();
        &tlv(rest).unwrap().1[1..]
    }

    fn sequence(content: &[u8]) -> Vec<u8> {
        let mut out = vec![0x30];
        let n = content.len();
        if n < 0x80 {
            out.push(n as u8);
        } else {
            out.extend([0x82, (n >> 8) as u8, n as u8]);
        }
        out.extend(content);
        out
    }

    /// The certificate in the form of X.509 version 1: its version field
    /// taken out (its signature no longer matches, which is not read here).
    fn version_1(cert: &[u8]) -> Vec<u8> {
        let (_, c, _) = tlv(cert).unwrap();
        let (_, tbs, rest) = tlv(c).unwrap();
        let (0xa0, _, without) = tlv(tbs).unwrap() else {
            panic!("no version field")
        };
        let mut c = sequence(without);
        c.extend(rest);
        sequence(&c)
    }

    #[test]
    fn the_public_key_is_read_from_a_certificate() {
        let pk = public_key(RSA).unwrap();
        assert_eq!(pk.key, bits(RSA_KEY));
        assert_eq!(
            &pk.algorithm[..11],
            &[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1]
        );
        let pk = public_key(EC).unwrap();
        assert_eq!(pk.key, bits(EC_KEY));
        assert_eq!(pk.key[0], 4, "an uncompressed point");
        // Version 1, with no version field.
        let v1 = version_1(RSA);
        assert_eq!(public_key(&v1).unwrap().key, bits(RSA_KEY));
        assert!(public_key(&RSA[..RSA.len() / 2]).is_none());
        assert!(public_key(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff]).is_none());
        assert!(public_key(&[]).is_none());
    }

    #[test]
    fn the_configuration_is_made() {
        client_config().unwrap();
        assert!(matches!(server_name("192.168.1.40"), ServerName::IpAddress(_)));
        assert_eq!(bare(&[6, 1, 1, 5, 0]), &[6, 1, 1]);
    }
}
