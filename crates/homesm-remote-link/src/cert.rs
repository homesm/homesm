//! The certificates and keys the home writes itself, and the little it reads
//! from a certificate it was issued.
//!
//! Written (with `rcgen` on `aws-lc-rs`):
//! - the self-signed certificate around the hub key's P-384 half, which the
//!   home presents to a relay; the relay takes the public key from it and
//!   nothing else, and the home proves the pair's ML-DSA-65 half on the
//!   tunnel's control stream;
//! - the certificate key (ECDSA P-384) and the request for the home's
//!   public certificate;
//! - the TLS-ALPN-01 answer (RFC 8737): a self-signed certificate for the
//!   home's name with the `acmeIdentifier` extension.
//!
//! Read (a small DER reader of our own): when a certificate starts and ends,
//! and the two values that name it to its authority for renewal information
//! (RFC 9773): its serial number and its authority key identifier.

use homesm_remote_link_proto::key::SigningPair;
use rcgen::{
    CertificateParams, CustomExtension, DistinguishedName, KeyPair, PKCS_ECDSA_P384_SHA384,
    SignatureAlgorithm,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

/// The algorithm of the certificate key, of the challenge's key and of the
/// hub key's certificate on the tunnel: the one place it is named.
const KEY_ALGORITHM: &SignatureAlgorithm = &PKCS_ECDSA_P384_SHA384;
/// The same, as the pages say it.
pub const CERTIFICATE_KEY_ALGORITHM: &str = "ECDSA P-384";
/// The ALPN protocol of the TLS-ALPN-01 check (RFC 8737).
pub const ACME_ALPN: &[u8] = b"acme-tls/1";
/// The digest in the `acmeIdentifier` extension: SHA-256.
pub const ACME_DIGEST_LEN: usize = 32;

fn rcgen_error(e: rcgen::Error) -> String {
    format!("a certificate could not be written: {e}")
}

/// The self-signed certificate of the hub key's P-384 half and that half as
/// rustls takes it, for the tunnel's client side.
pub fn hub_identity(key: &SigningPair) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), String> {
    let der = key
        .ec_pkcs8_der()
        .map_err(|e| format!("the hub key cannot be written: {e}"))?;
    let pkcs8 = PrivatePkcs8KeyDer::from(der.to_vec());
    let pair = KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8, KEY_ALGORITHM).map_err(rcgen_error)?;
    let mut params = CertificateParams::default();
    // The relay reads the key alone: the name says only what this is.
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "HomeSM hub key");
    let cert = params.self_signed(&pair).map_err(rcgen_error)?;
    Ok((cert.der().clone(), PrivateKeyDer::Pkcs8(pkcs8)))
}

/// A new certificate key, as PKCS#8 in DER. Secret.
pub fn new_certificate_key() -> Result<Vec<u8>, String> {
    Ok(KeyPair::generate_for(KEY_ALGORITHM)
        .map_err(rcgen_error)?
        .serialize_der())
}

fn certificate_key(pkcs8: &[u8]) -> Result<KeyPair, String> {
    KeyPair::from_pkcs8_der_and_sign_algo(&PrivatePkcs8KeyDer::from(pkcs8.to_vec()), KEY_ALGORITHM)
        .map_err(rcgen_error)
}

/// Whether a kept certificate key is of the algorithm the home uses now. A
/// key of another (one kept from before) is not used: a new one is made and
/// the certificate ordered again.
pub fn is_certificate_key(pkcs8: &[u8]) -> bool {
    certificate_key(pkcs8).is_ok()
}

/// The request for a certificate for `host`, signed with the certificate
/// key, in DER.
pub fn request(host: &str, key_pkcs8: &[u8]) -> Result<Vec<u8>, String> {
    let pair = certificate_key(key_pkcs8)?;
    let mut params = CertificateParams::new(vec![host.to_owned()]).map_err(rcgen_error)?;
    params.distinguished_name = DistinguishedName::new();
    let request = params.serialize_request(&pair).map_err(rcgen_error)?;
    Ok(request.der().to_vec())
}

/// The answer to a TLS-ALPN-01 check for `host`: a self-signed certificate
/// with the digest of the key authorization, and its key.
pub fn challenge(
    host: &str,
    digest: &[u8],
) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), String> {
    if digest.len() != ACME_DIGEST_LEN {
        return Err("a challenge's digest is 32 bytes".into());
    }
    let pair = KeyPair::generate_for(KEY_ALGORITHM).map_err(rcgen_error)?;
    let mut params = CertificateParams::new(vec![host.to_owned()]).map_err(rcgen_error)?;
    params.distinguished_name = DistinguishedName::new();
    params.custom_extensions = vec![CustomExtension::new_acme_identifier(digest)];
    let cert = params.self_signed(&pair).map_err(rcgen_error)?;
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pair.serialize_der()));
    Ok((cert.der().clone(), key))
}

/// What the home reads from a certificate it was issued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// From when it is valid, seconds since 1970.
    pub not_before: u64,
    /// Until when.
    pub not_after: u64,
    /// The serial number as the certificate holds it (the INTEGER's bytes).
    pub serial: Vec<u8>,
    /// The key identifier of the authority that signed it, when it names one.
    pub authority_key_id: Option<Vec<u8>>,
}

impl Facts {
    /// When the next certificate is ordered: [`crate::limits::RENEW_BEFORE`]
    /// before this one ends; for a certificate that lives no longer than
    /// that, when half its life is over.
    pub fn renew_at(&self) -> u64 {
        let before = crate::limits::RENEW_BEFORE.as_secs();
        let life = self.not_after.saturating_sub(self.not_before);
        if life > before {
            self.not_after - before
        } else {
            self.not_before + life / 2
        }
    }
}

/// What the first certificate of a chain in PEM says of itself.
pub fn facts_of_chain(chain_pem: &str) -> Option<Facts> {
    use rustls::pki_types::pem::PemObject;
    let leaf = CertificateDer::pem_slice_iter(chain_pem.as_bytes())
        .next()?
        .ok()?;
    facts(&leaf)
}

/// One element of DER: its tag, its content, and what follows it.
fn element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        let (bytes, rest) = rest.split_at(count);
        (bytes.iter().fold(0usize, |n, b| (n << 8) | usize::from(*b)), rest)
    };
    if rest.len() < len {
        return None;
    }
    let (content, rest) = rest.split_at(len);
    Some((tag, content, rest))
}

/// The content of the next element when it has `tag`, and what follows it.
fn expect(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (found, content, rest) = element(input)?;
    (found == tag).then_some((content, rest))
}

const SEQUENCE: u8 = 0x30;
const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const OID: u8 = 0x06;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
/// `[0]`, explicit: the version.
const VERSION: u8 = 0xa0;
/// `[3]`, explicit: the extensions.
const EXTENSIONS: u8 = 0xa3;
/// `[0]`, implicit, in an authority key identifier: the key identifier.
const KEY_IDENTIFIER: u8 = 0x80;
/// 2.5.29.35, the authority key identifier extension.
const AUTHORITY_KEY_ID: &[u8] = &[0x55, 0x1d, 0x23];

/// A time of a certificate, `YYMMDDHHMMSSZ` or `YYYYMMDDHHMMSSZ`, as seconds
/// since 1970.
fn time(tag: u8, text: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(text).ok()?.strip_suffix('Z')?;
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (year, rest) = match (tag, text.len()) {
        (UTC_TIME, 12) => {
            let yy: i64 = text[..2].parse().ok()?;
            // RFC 5280: 50 to 99 are 1950 to 1999.
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &text[2..])
        }
        (GENERALIZED_TIME, 14) => (text[..4].parse().ok()?, &text[4..]),
        _ => return None,
    };
    let part = |i: usize| rest[i..i + 2].parse::<u32>().ok();
    let (month, day, hour, minute, second) = (part(0)?, part(2)?, part(4)?, part(6)?, part(8)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = homesm_base::time::days_from_civil(year, month, day);
    let seconds = days * 86_400 + i64::from(hour * 3600 + minute * 60 + second);
    u64::try_from(seconds).ok()
}

/// Reads a certificate in DER. `None` when it is not one.
pub fn facts(der: &[u8]) -> Option<Facts> {
    let (certificate, _) = expect(der, SEQUENCE)?;
    let (tbs, _) = expect(certificate, SEQUENCE)?;
    // The version is there in every certificate with extensions.
    let tbs = match expect(tbs, VERSION) {
        Some((_, rest)) => rest,
        None => tbs,
    };
    let (serial, tbs) = expect(tbs, INTEGER)?;
    let (_signature, tbs) = expect(tbs, SEQUENCE)?;
    let (_issuer, tbs) = expect(tbs, SEQUENCE)?;
    let (validity, tbs) = expect(tbs, SEQUENCE)?;
    let (tag, not_before, validity) = element(validity)?;
    let not_before = time(tag, not_before)?;
    let (tag, not_after, _) = element(validity)?;
    let not_after = time(tag, not_after)?;
    let (_subject, tbs) = expect(tbs, SEQUENCE)?;
    let (_key, mut tbs) = expect(tbs, SEQUENCE)?;
    // The unique ids, which nobody writes, then the extensions.
    let mut authority_key_id = None;
    while let Some((tag, content, rest)) = element(tbs) {
        tbs = rest;
        if tag != EXTENSIONS {
            continue;
        }
        let (mut list, _) = expect(content, SEQUENCE)?;
        while let Some((extension, rest)) = expect(list, SEQUENCE) {
            list = rest;
            let Some((oid, after)) = expect(extension, OID) else {
                continue;
            };
            if oid != AUTHORITY_KEY_ID {
                continue;
            }
            // An optional `critical`, then the value in an octet string.
            let value = match element(after) {
                Some((OCTET_STRING, value, _)) => value,
                Some((_, _, rest)) => expect(rest, OCTET_STRING)?.0,
                None => continue,
            };
            let (fields, _) = expect(value, SEQUENCE)?;
            authority_key_id = expect(fields, KEY_IDENTIFIER).map(|(id, _)| id.to_vec());
        }
    }
    Some(Facts {
        not_before,
        not_after,
        serial: serial.to_vec(),
        authority_key_id,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use homesm_remote_link_proto::key::EcPublicKey;

    pub(crate) fn pair(n: u8) -> SigningPair {
        let mut scalar = [n; 48];
        scalar[0] = 1;
        SigningPair::from_secrets(&scalar, &[n; 32]).unwrap()
    }

    #[test]
    fn the_hub_keys_certificate_carries_its_p384_half() {
        let key = pair(7);
        let (cert, _) = hub_identity(&key).unwrap();
        let parsed = rustls::server::ParsedCertificate::try_from(&cert).unwrap();
        let spki = parsed.subject_public_key_info();
        assert_eq!(EcPublicKey::from_spki_der(&spki).unwrap(), *key.public().ec());
    }

    #[test]
    fn a_certificate_key_is_p384_and_one_of_another_kind_is_not_used() {
        let key = new_certificate_key().unwrap();
        assert!(is_certificate_key(&key));
        let p256 = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
            .unwrap()
            .serialize_der();
        assert!(!is_certificate_key(&p256));
        assert!(request("k7f2q9.mybrand.example", &p256).is_err());
        assert!(!is_certificate_key(b"no key"));
    }

    #[test]
    fn a_request_and_a_challenge_are_written() {
        let key = new_certificate_key().unwrap();
        let csr = request("k7f2q9.mybrand.example", &key).unwrap();
        assert_eq!(csr[0], SEQUENCE);
        let (cert, _) = challenge("k7f2q9.mybrand.example", &[9; 32]).unwrap();
        // The acmeIdentifier extension (1.3.6.1.5.5.7.1.31), critical, with the digest.
        let oid = [0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x1f];
        let at = cert
            .windows(oid.len())
            .position(|w| w == oid)
            .expect("the extension");
        let after = &cert[at + oid.len()..];
        assert_eq!(&after[..3], &[0x01, 0x01, 0xff], "critical");
        assert!(after.windows(32).any(|w| w == [9; 32]));
        assert!(challenge("k7f2q9.mybrand.example", &[9; 31]).is_err());
    }

    #[test]
    fn times() {
        assert_eq!(time(UTC_TIME, b"700101000000Z"), Some(0));
        assert_eq!(time(UTC_TIME, b"261113120000Z"), Some(1_794_571_200));
        assert_eq!(time(GENERALIZED_TIME, b"20261113120000Z"), Some(1_794_571_200));
        assert_eq!(time(UTC_TIME, b"491231235959Z"), Some(2_524_607_999));
        assert_eq!(time(UTC_TIME, b"2611131200Z"), None);
        assert_eq!(time(UTC_TIME, b"261313120000Z"), None);
        assert_eq!(time(GENERALIZED_TIME, b"20261113120000+0100"), None);
    }

    /// A certificate signed by an authority, as an ACME authority issues one.
    fn issued(not_before: (i32, u8, u8), not_after: (i32, u8, u8)) -> CertificateDer<'static> {
        let ca_key = KeyPair::generate_for(KEY_ALGORITHM).unwrap();
        let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let issuer = rcgen::Issuer::new(ca, ca_key);
        let key = KeyPair::generate_for(KEY_ALGORITHM).unwrap();
        let mut params = CertificateParams::new(vec!["k7f2q9.mybrand.example".to_owned()]).unwrap();
        params.not_before = rcgen::date_time_ymd(not_before.0, not_before.1, not_before.2);
        params.not_after = rcgen::date_time_ymd(not_after.0, not_after.1, not_after.2);
        params.use_authority_key_identifier_extension = true;
        params.serial_number = Some(rcgen::SerialNumber::from(vec![0x12, 0x34, 0x56]));
        params.signed_by(&key, &issuer).unwrap().der().clone()
    }

    #[test]
    fn what_is_read_from_an_issued_certificate() {
        let cert = issued((2026, 11, 13), (2027, 2, 11));
        let facts = facts(&cert).unwrap();
        assert_eq!(facts.not_before, 1_794_528_000);
        assert_eq!(facts.not_after, 1_794_528_000 + 90 * 86_400);
        assert_eq!(facts.serial, vec![0x12, 0x34, 0x56]);
        assert_eq!(facts.authority_key_id.as_ref().map(Vec::len), Some(20));
        // 30 days before it ends.
        assert_eq!(facts.renew_at(), facts.not_after - 30 * 86_400);
        // A certificate of six days is renewed when three are over.
        let short = super::facts(&issued((2026, 11, 13), (2026, 11, 19))).unwrap();
        assert_eq!(short.renew_at(), short.not_before + 3 * 86_400);
        // What is no certificate is not read.
        assert_eq!(super::facts(&cert[..cert.len() - 1]), None);
        assert_eq!(super::facts(b"not a certificate"), None);
        // The hub key's own certificate has no authority key identifier.
        let (own, _) = hub_identity(&pair(7)).unwrap();
        assert_eq!(super::facts(&own).unwrap().authority_key_id, None);
    }
}
