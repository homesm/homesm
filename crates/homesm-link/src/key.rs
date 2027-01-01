//! The home's link key: an ECDSA P-384 key the home makes when the first
//! phone is paired, with a self-signed certificate that the phone pins by
//! its fingerprint. No certificate authority is involved, and the
//! certificate's names and dates are not checked: the pin is.
//!
//! The fingerprint is the SHA-256 of the certificate's public key (its
//! SubjectPublicKeyInfo, DER), in base64url without padding: 43
//! characters.

use aws_lc_rs::digest;
use rcgen::{CertificateParams, DistinguishedName, KeyPair, PKCS_ECDSA_P384_SHA384};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use zeroize::Zeroizing;

use crate::Error;

/// The link key as the home keeps it.
pub struct LinkKey {
    /// The self-signed certificate, DER.
    pub certificate: Vec<u8>,
    /// The key as PKCS#8, DER. Secret: wiped when dropped.
    pub key: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for LinkKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkKey").finish_non_exhaustive()
    }
}

fn rcgen_error(e: rcgen::Error) -> Error {
    Error::Tls(format!("the link key's certificate could not be written: {e}"))
}

impl LinkKey {
    /// A new key and its certificate.
    ///
    /// # Errors
    /// The key or the certificate could not be made.
    pub fn generate() -> Result<LinkKey, Error> {
        let pair = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).map_err(rcgen_error)?;
        let mut params = CertificateParams::default();
        params.distinguished_name = DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "HomeSM link key");
        let cert = params.self_signed(&pair).map_err(rcgen_error)?;
        Ok(LinkKey {
            certificate: cert.der().to_vec(),
            key: Zeroizing::new(pair.serialize_der()),
        })
    }

    /// A key as it was kept: checked to be a P-384 key and a certificate
    /// that carries it.
    ///
    /// # Errors
    /// Bytes that are no such key, or a certificate of another key.
    pub fn from_parts(certificate: Vec<u8>, key: Vec<u8>) -> Result<LinkKey, Error> {
        let key = Zeroizing::new(key);
        let pair = KeyPair::from_pkcs8_der_and_sign_algo(
            &PrivatePkcs8KeyDer::from(key.as_slice()),
            &PKCS_ECDSA_P384_SHA384,
        )
        .map_err(|_| Error::Tls("the kept link key is not an ECDSA P-384 key".into()))?;
        let spki = spki(&certificate)?;
        if rcgen::PublicKeyData::subject_public_key_info(&pair) != spki {
            return Err(Error::Tls("the kept certificate is not the link key's".into()));
        }
        Ok(LinkKey { certificate, key })
    }

    /// The certificate as rustls takes it.
    pub fn certificate_der(&self) -> CertificateDer<'static> {
        CertificateDer::from(self.certificate.clone())
    }

    /// The key as rustls takes it.
    pub fn key_der(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.to_vec()))
    }

    /// The fingerprint the phone pins.
    ///
    /// # Errors
    /// A certificate that cannot be read (one this crate wrote can).
    pub fn fingerprint(&self) -> Result<String, Error> {
        fingerprint(&self.certificate)
    }
}

/// The SubjectPublicKeyInfo of a certificate (DER).
fn spki(certificate: &[u8]) -> Result<Vec<u8>, Error> {
    let der = CertificateDer::from(certificate);
    let parsed = rustls::server::ParsedCertificate::try_from(&der)
        .map_err(|e| Error::Tls(format!("the certificate cannot be read: {e}")))?;
    Ok(parsed.subject_public_key_info().as_ref().to_vec())
}

/// The fingerprint of a certificate: SHA-256 of its SubjectPublicKeyInfo,
/// base64url without padding.
///
/// # Errors
/// A certificate that cannot be read.
pub fn fingerprint(certificate: &[u8]) -> Result<String, Error> {
    let spki = spki(certificate)?;
    Ok(crate::b64(digest::digest(&digest::SHA256, &spki).as_ref()))
}
