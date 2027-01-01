//! This module's own identity on Android TVs: a 2048-bit RSA key and a
//! self-signed certificate (X.509 version 3, SHA-256 with RSA, valid for
//! ten years, basic constraints CA with a path length of 0, the name as its
//! common name and DNS name), the form the Android TV Remote protocol's
//! clients use. A TV pairs with this certificate's key; one identity serves
//! every Android TV of the home. Fakes in the tests use the same to stand
//! in for TVs.
//!
//! The key must be RSA: the Android TV Remote protocol's pairing secret is a
//! hash of both sides' modulus and exponent. aws-lc-rs, the cryptography under
//! rustls, signs with RSA keys but does not make them, so the key is made
//! by the `rsa` crate (RustCrypto) from the system's random numbers, and
//! nothing else of that crate is used: aws-lc-rs loads the key, checks it, and
//! makes every signature. A key is made once, the first time an Android TV
//! is paired, on a blocking thread away from the module's own work.

use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey};
use rustls::SignatureScheme;
use rustls::pki_types::PrivateKeyDer;

use crate::der::{self, seq, tlv, uint};

/// Ten years, as the identity's validity.
const VALID_MS: i64 = 3650 * 86_400_000;
/// Bits of the key's modulus; its public exponent is 65537.
const RSA_BITS: usize = 2048;

/// A certificate and its private key, both DER.
#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    pub cert: Vec<u8>,
    /// PKCS #8.
    pub key: Vec<u8>,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Identity(…)")
    }
}

/// UTCTime before 2050, GeneralizedTime from then on (RFC 5280, 4.1.2.5).
fn time(ms: i64) -> Vec<u8> {
    let c = homesm_base::time::Civil::from_ms(ms, 0);
    let rest = format!(
        "{:02}{:02}{:02}{:02}{:02}Z",
        c.month, c.day, c.hour, c.minute, c.second
    );
    if (1950..2050).contains(&c.year) {
        tlv(0x17, format!("{:02}{rest}", c.year % 100).as_bytes())
    } else {
        tlv(0x18, format!("{:04}{rest}", c.year).as_bytes())
    }
}

/// A new RSA key: its SubjectPublicKeyInfo (RFC 5280) and the private key
/// as PKCS #8 (RFC 5208), both DER.
fn rsa_key() -> Result<(Vec<u8>, Vec<u8>), String> {
    let key = rsa::PrivateKey::new(&mut rsa::rand_core::UnwrapErr(getrandom::SysRng), RSA_BITS)
        .map_err(|e| format!("no RSA key could be made: {e}"))?;
    let pkcs8 = key.to_pkcs8_der().map_err(|e| e.to_string())?;
    let spki = key
        .to_public_key()
        .to_public_key_der()
        .map_err(|e| e.to_string())?;
    Ok((spki.into_vec(), pkcs8.as_bytes().to_vec()))
}

/// Makes a new identity named `name` (a few plain characters).
pub fn generate(name: &str) -> Result<Identity, String> {
    let (spki, pkcs8) = rsa_key()?;
    let now = homesm_base::time::now_ms();
    let mut serial = [0u8; 8];
    homesm_base::ids::fill(&mut serial)?;
    serial[0] &= 0x7f;
    serial[0] |= 0x01;
    let alg = der::algorithm(der::SHA256_WITH_RSA);
    let rdn = seq(&[&tlv(
        der::SET,
        &seq(&[
            &tlv(der::OID, der::COMMON_NAME),
            &tlv(der::UTF8_STRING, name.as_bytes()),
        ]),
    )]);
    let basic = seq(&[
        &tlv(der::OID, der::BASIC_CONSTRAINTS),
        &tlv(
            der::OCTET_STRING,
            &seq(&[&tlv(der::BOOLEAN, &[0xff]), &uint(&[0])]),
        ),
    ]);
    let alt = seq(&[
        &tlv(der::OID, der::SUBJECT_ALT_NAME),
        &tlv(der::OCTET_STRING, &seq(&[&tlv(0x82, name.as_bytes())])),
    ]);
    let tbs = seq(&[
        &tlv(0xa0, &uint(&[2])),
        &uint(&serial),
        &alg,
        &rdn,
        &seq(&[&time(now), &time(now + VALID_MS)]),
        &rdn,
        &spki,
        &tlv(0xa3, &seq(&[&basic, &alt])),
    ]);
    let sig = sign(&pkcs8, &tbs)?;
    let mut bits = vec![0u8];
    bits.extend(sig);
    let cert = seq(&[&tbs, &alg, &tlv(der::BIT_STRING, &bits)]);
    Ok(Identity { cert, key: pkcs8 })
}

/// Signs with aws-lc-rs (through rustls and homesm-tls), which checks the key as it loads it.
fn sign(pkcs8: &[u8], message: &[u8]) -> Result<Vec<u8>, String> {
    let key = PrivateKeyDer::Pkcs8(pkcs8.to_vec().into());
    let signer = homesm_tls::signing_key(key).map_err(|e| format!("the new key was refused: {e}"))?;
    let s = signer
        .choose_scheme(&[SignatureScheme::RSA_PKCS1_SHA256])
        .ok_or("the new key does not sign with RSA and SHA-256")?;
    s.sign(message).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn times() {
        assert_eq!(time(0), [&[0x17, 13][..], b"700101000000Z"].concat());
        let y2051 = homesm_base::time::days_from_civil(2051, 2, 3) * 86_400_000;
        assert_eq!(time(y2051), [&[0x18, 15][..], b"20510203000000Z"].concat());
    }

    /// A new key: 2048 bits and the exponent 65537; aws-lc-rs loads its PKCS #8
    /// and signs with it, and the signature checks with its public key.
    #[test]
    fn a_key_loads_into_aws_lc_rs_and_signs() {
        let (spki, pkcs8) = rsa_key().unwrap();
        let (_, content, _) = der::read(&spki).unwrap();
        let (n, e) = der::rsa_key(content).unwrap();
        assert_eq!((n.len(), n[0] >> 7, e.as_slice()), (256, 1, &[1u8, 0, 1][..]));
        let sig = sign(&pkcs8, b"hello").unwrap();
        assert_eq!(sig.len(), 256);
        let public = der::seq(&[&der::uint(&n), &der::uint(&e)]);
        let algs = homesm_tls::signature_algorithms();
        let (_, v) = algs
            .mapping
            .iter()
            .find(|(s, _)| *s == SignatureScheme::RSA_PKCS1_SHA256)
            .unwrap();
        v[0].verify_signature(&public, b"hello", &sig).unwrap();
        assert!(v[0].verify_signature(&public, b"hellO", &sig).is_err());
        assert_ne!(rsa_key().unwrap().0, spki, "every key is new");
    }

    /// The certificate reads back, and its own signature checks with its key.
    #[test]
    fn a_certificate_is_signed_by_its_key() {
        let id = generate("HomeSM").unwrap();
        let info = der::cert_info(&id.cert).unwrap();
        assert_eq!(info.cn.as_deref(), Some("HomeSM"));
        let (n, e) = info.rsa.unwrap();
        assert_eq!((n.len(), e.as_slice()), (256, &[1u8, 0, 1][..]));
        // Certificate: SEQUENCE { tbs, algorithm, BIT STRING signature }.
        let (_, body, _) = der::read(&id.cert).unwrap();
        let (_, tbs_content, rest) = der::read(body).unwrap();
        let tbs = &body[..body.len() - rest.len()];
        assert!(!tbs_content.is_empty());
        let (_, _, rest) = der::read(rest).unwrap();
        let (_, sig, _) = der::read(rest).unwrap();
        let public = der::seq(&[&der::uint(&n), &der::uint(&e)]);
        let algs = homesm_tls::signature_algorithms();
        let (_, v) = algs
            .mapping
            .iter()
            .find(|(s, _)| *s == SignatureScheme::RSA_PKCS1_SHA256)
            .unwrap();
        v[0].verify_signature(&public, tbs, &sig[1..]).unwrap();
        assert!(!format!("{id:?}").contains('0'), "nothing of the key is printed");
    }
}
