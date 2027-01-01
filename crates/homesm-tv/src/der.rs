//! The little of DER (ITU-T X.690) this module writes and reads: its own
//! certificate and key, and the RSA key and common name of a TV's
//! certificate.

/// rsaEncryption, 1.2.840.113549.1.1.1.
pub const RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
/// sha256WithRSAEncryption, 1.2.840.113549.1.1.11.
pub const SHA256_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
/// commonName, 2.5.4.3.
pub const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
/// basicConstraints, 2.5.29.19.
pub const BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
/// subjectAltName, 2.5.29.17.
pub const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];

pub const SEQUENCE: u8 = 0x30;
pub const SET: u8 = 0x31;
pub const INTEGER: u8 = 0x02;
pub const BIT_STRING: u8 = 0x03;
pub const OCTET_STRING: u8 = 0x04;
pub const NULL: u8 = 0x05;
pub const OID: u8 = 0x06;
pub const UTF8_STRING: u8 = 0x0c;
pub const BOOLEAN: u8 = 0x01;

/// One element: its tag, its length and its content.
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

/// A SEQUENCE of elements already encoded.
pub fn seq(parts: &[&[u8]]) -> Vec<u8> {
    tlv(SEQUENCE, &parts.concat())
}

/// An INTEGER from an unsigned big-endian number.
pub fn uint(be: &[u8]) -> Vec<u8> {
    let first = be.iter().position(|b| *b != 0).unwrap_or(be.len());
    let digits = &be[first..];
    let mut content = Vec::with_capacity(digits.len() + 1);
    if digits.first().is_none_or(|b| b & 0x80 != 0) {
        content.push(0);
    }
    content.extend_from_slice(digits);
    tlv(INTEGER, &content)
}

/// An AlgorithmIdentifier with NULL parameters.
pub fn algorithm(oid: &[u8]) -> Vec<u8> {
    seq(&[&tlv(OID, oid), &[NULL, 0]])
}

/// One element at the start of `d`: its tag, its content, and what follows.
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

/// The content of an element that must have `tag`.
fn expect(d: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    match read(d)? {
        (t, content, rest) if t == tag => Some((content, rest)),
        _ => None,
    }
}

/// An INTEGER's digits without leading zeros.
fn digits(content: &[u8]) -> Vec<u8> {
    let first = content.iter().position(|b| *b != 0).unwrap_or(content.len());
    content[first..].to_vec()
}

/// What this module reads of a certificate.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CertInfo {
    /// The subject's common name.
    pub cn: Option<String>,
    /// The RSA public key's modulus and exponent, big-endian without
    /// leading zeros, when the key is RSA.
    pub rsa: Option<(Vec<u8>, Vec<u8>)>,
}

/// Reads the subject's common name and the RSA key of a certificate.
pub fn cert_info(cert: &[u8]) -> Option<CertInfo> {
    let (cert, _) = expect(cert, SEQUENCE)?;
    let (tbs, _) = expect(cert, SEQUENCE)?;
    // [0] version (absent in version 1), serial, signature, issuer,
    // validity, subject, subjectPublicKeyInfo.
    let (tag, _, mut rest) = read(tbs)?;
    if tag == 0xa0 {
        rest = read(rest)?.2;
    }
    for _ in 0..3 {
        rest = read(rest)?.2;
    }
    let (subject, rest) = expect(rest, SEQUENCE)?;
    let (spki, _) = expect(rest, SEQUENCE)?;
    Some(CertInfo {
        cn: common_name(subject),
        rsa: rsa_key(spki),
    })
}

fn common_name(mut names: &[u8]) -> Option<String> {
    while !names.is_empty() {
        let (tag, mut set, next) = read(names)?;
        names = next;
        if tag != SET {
            continue;
        }
        while !set.is_empty() {
            let (_, pair, next) = read(set)?;
            set = next;
            let Some((oid, value)) = expect(pair, OID) else {
                continue;
            };
            if oid != COMMON_NAME {
                continue;
            }
            let (tag, text, _) = read(value)?;
            // UTF8String, PrintableString, IA5String, T61String.
            if matches!(tag, 0x0c | 0x13 | 0x16 | 0x14) {
                return String::from_utf8(text.to_vec()).ok();
            }
        }
    }
    None
}

/// The modulus and exponent in the content of a SubjectPublicKeyInfo,
/// when its key is RSA.
pub fn rsa_key(spki: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (alg, rest) = expect(spki, SEQUENCE)?;
    let (oid, _) = expect(alg, OID)?;
    if oid != RSA_ENCRYPTION {
        return None;
    }
    let (bits, _) = expect(rest, BIT_STRING)?;
    let (&unused, key) = bits.split_first()?;
    if unused != 0 {
        return None;
    }
    let (key, _) = expect(key, SEQUENCE)?;
    let (n, rest) = expect(key, INTEGER)?;
    let (e, _) = expect(rest, INTEGER)?;
    Some((digits(n), digits(e)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn lengths_and_integers() {
        assert_eq!(tlv(OCTET_STRING, &[1, 2]), [4, 2, 1, 2]);
        let long = tlv(OCTET_STRING, &[0; 200]);
        assert_eq!(&long[..3], &[4, 0x81, 200]);
        assert_eq!(tlv(OCTET_STRING, &[0; 300])[..4], [4, 0x82, 1, 44]);
        assert_eq!(uint(&[0, 0, 1, 0, 1]), [2, 3, 1, 0, 1]);
        assert_eq!(uint(&[0x80]), [2, 2, 0, 0x80]);
        assert_eq!(uint(&[]), [2, 1, 0]);
        let (tag, content, rest) = read(&long).unwrap();
        assert_eq!((tag, content.len(), rest.len()), (4, 200, 0));
        assert!(read(&long[..100]).is_none(), "cut short");
        assert!(read(&[0x30, 0x85, 1, 1, 1, 1, 1]).is_none());
        assert!(cert_info(&[0x30, 0x03, 0x02, 0x01, 0x01]).is_none());
    }
}
