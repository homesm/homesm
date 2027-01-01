//! The module's client certificate for LG's push service: a 2048-bit RSA
//! key made here, a certificate signing request for it (PKCS #10, RFC 2986:
//! the subject `CN=lg_thinq`, SHA-512 with RSA, as LG's own client asks for
//! one), which LG's API signs, and the PEM of what it gives back.
//!
//! The key is made by the `rsa` crate (RustCrypto) from the system's random
//! numbers, and nothing else of that crate is used: aws-lc-rs, through rustls,
//! loads the key, checks it and makes the request's signature, and uses the
//! key in the TLS connection. A key is made once per sign-in, on a blocking
//! thread away from the module's own work.

use base64::Engine;
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey};
use rustls::SignatureScheme;
use rustls::pki_types::PrivateKeyDer;

/// Bits of the key's modulus; its public exponent is 65537.
const RSA_BITS: usize = 2048;
/// sha512WithRSAEncryption, 1.2.840.113549.1.1.13.
const SHA512_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
/// commonName, 2.5.4.3.
const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
/// The subject LG's own client gives its requests.
pub const SUBJECT: &str = "lg_thinq";

/// One element of DER (ITU-T X.690): its tag, its length and its content.
pub fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes: Vec<u8> = n.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

/// One element at the start of `d`: its tag, its content, and what follows.
#[cfg(test)]
pub fn read(d: &[u8]) -> Option<(u8, &[u8], &[u8])> {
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

/// A new key and a request for its certificate.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    /// The private key, PKCS #8 DER.
    pub key: Vec<u8>,
    /// The request, DER.
    pub csr: Vec<u8>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Request(…)")
    }
}

impl Request {
    /// The request as LG's API takes it: the base64 of its DER, without
    /// the PEM's lines.
    pub fn csr_text(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(&self.csr)
    }
}

/// Makes a key and a request for its certificate. Takes a second or so on
/// a small machine: call it on a blocking thread.
pub fn request() -> Result<Request, String> {
    let key = rsa::PrivateKey::new(&mut rsa::rand_core::UnwrapErr(getrandom::SysRng), RSA_BITS)
        .map_err(|e| format!("no RSA key could be made: {e}"))?;
    let pkcs8 = key.to_pkcs8_der().map_err(|e| e.to_string())?.as_bytes().to_vec();
    let spki = key
        .to_public_key()
        .to_public_key_der()
        .map_err(|e| e.to_string())?
        .into_vec();
    let subject = seq(&[&tlv(
        0x31,
        &seq(&[&tlv(0x06, COMMON_NAME), &tlv(0x0c, SUBJECT.as_bytes())]),
    )]);
    // CertificationRequestInfo: version 0, the subject, the key, no
    // attributes ([0] IMPLICIT SET OF, empty).
    let info = seq(&[&tlv(0x02, &[0]), &subject, &spki, &[0xa0, 0x00]]);
    let sig = sign(&pkcs8, &info)?;
    let mut bits = vec![0u8];
    bits.extend(sig);
    let alg = seq(&[&tlv(0x06, SHA512_WITH_RSA), &[0x05, 0x00]]);
    let csr = seq(&[&info, &alg, &tlv(0x03, &bits)]);
    Ok(Request { key: pkcs8, csr })
}

/// Signs with aws-lc-rs (through rustls and homesm-tls), which checks the key as it loads it.
fn sign(pkcs8: &[u8], message: &[u8]) -> Result<Vec<u8>, String> {
    let key = PrivateKeyDer::Pkcs8(pkcs8.to_vec().into());
    let signer = homesm_tls::signing_key(key).map_err(|e| format!("the new key was refused: {e}"))?;
    let s = signer
        .choose_scheme(&[SignatureScheme::RSA_PKCS1_SHA512])
        .ok_or("the new key does not sign with RSA and SHA-512")?;
    s.sign(message).map_err(|e| e.to_string())
}

/// The DER certificates of a PEM text, in its order.
pub fn pem_certificates(pem: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut body = String::new();
    let mut inside = false;
    for line in pem.lines().map(str::trim) {
        if line == "-----BEGIN CERTIFICATE-----" {
            inside = true;
            body.clear();
        } else if line == "-----END CERTIFICATE-----" {
            inside = false;
            if let Ok(der) = base64::engine::general_purpose::STANDARD.decode(body.as_bytes()) {
                out.push(der);
            }
        } else if inside {
            body.push_str(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    /// The request reads back as PKCS #10; its signature checks with the
    /// key it carries, by SHA-512 with RSA; aws-lc-rs takes the key.
    #[test]
    fn a_request_is_signed_by_its_key() {
        let r = request().unwrap();
        let (tag, body, rest) = read(&r.csr).unwrap();
        assert_eq!((tag, rest.len()), (0x30, 0));
        let (_, _, after_info) = read(body).unwrap();
        let info = &body[..body.len() - after_info.len()];
        let (_, alg, after_alg) = read(after_info).unwrap();
        assert_eq!(read(alg).unwrap().1, SHA512_WITH_RSA);
        let (tag, bits, _) = read(after_alg).unwrap();
        assert_eq!((tag, bits[0], bits.len()), (0x03, 0, 257));
        // The info: version, subject with CN=lg_thinq, the key.
        let (_, info_body, _) = read(info).unwrap();
        let (_, version, rest) = read(info_body).unwrap();
        assert_eq!(version, [0]);
        let (_, subject, rest) = read(rest).unwrap();
        assert!(subject.windows(8).any(|w| w == b"lg_thinq"));
        let (_, spki, rest) = read(rest).unwrap();
        assert_eq!(rest, [0xa0, 0x00]);
        let (_, _, key_bits) = read(spki).unwrap();
        let (_, key_bits, _) = read(key_bits).unwrap();
        let public = &key_bits[1..];
        let algs = homesm_tls::signature_algorithms();
        let (_, v) = algs
            .mapping
            .iter()
            .find(|(s, _)| *s == SignatureScheme::RSA_PKCS1_SHA512)
            .unwrap();
        v[0].verify_signature(public, info, &bits[1..]).unwrap();
        assert!(v[0].verify_signature(public, b"other", &bits[1..]).is_err());
        assert!(homesm_tls::signing_key(PrivateKeyDer::Pkcs8(r.key.clone().into())).is_ok());
        assert!(!format!("{r:?}").contains('0'), "nothing of the key is printed");
        assert!(!r.csr_text().contains('\n'));
    }

    #[test]
    fn certificates_from_pem() {
        let pem = "-----BEGIN CERTIFICATE-----\nAAEC\nAw==\n-----END CERTIFICATE-----\n\
                   -----BEGIN CERTIFICATE-----\nBAU=\n-----END CERTIFICATE-----\n";
        assert_eq!(pem_certificates(pem), vec![vec![0, 1, 2, 3], vec![4, 5]]);
        assert!(pem_certificates("nothing").is_empty());
    }
}
