//! Signing in to a FRITZ!Box without sending the password in clear:
//!
//! - TR-064 asks for HTTP digest authentication (RFC 2617, MD5, `qop=auth`):
//!   [`Digest`] answers its challenge, and counts its uses of one nonce.
//! - AHA-HTTP's session (`/login_sid.lua?version=2`) is a challenge and a
//!   response: from FRITZ!OS 7.24 on, PBKDF2 with HMAC-SHA256 twice
//!   ([`pbkdf2_response`]); before, MD5 of the challenge and the password in
//!   UTF-16LE ([`md5_response`]). AVM, "Session-IDs im FRITZ!OS mit PBKDF2"
//!   and "AVM Technical Note: Session ID", give the examples the tests use.

use md5::{Digest as _, Md5};
use std::num::NonZeroU32;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn md5_hex(s: &[u8]) -> String {
    hex(&Md5::digest(s))
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// The answer to AHA's PBKDF2 challenge `2$<iter1>$<salt1>$<iter2>$<salt2>`:
/// `<salt2>$<hash2>`, where hash1 is PBKDF2-SHA256 of the password with
/// salt1, and hash2 of hash1 with salt2. `None` for a challenge that is not
/// one, or that asks for more than a million iterations.
pub fn pbkdf2_response(challenge: &str, password: &str) -> Option<String> {
    let mut parts = challenge.split('$');
    if parts.next()? != "2" {
        return None;
    }
    let iter1: u32 = parts.next()?.parse().ok()?;
    let salt1 = unhex(parts.next()?)?;
    let iter2: u32 = parts.next()?.parse().ok()?;
    let salt2_hex = parts.next()?;
    let salt2 = unhex(salt2_hex)?;
    if parts.next().is_some() || iter1 > 1_000_000 || iter2 > 1_000_000 {
        return None;
    }
    let mut hash1 = [0u8; 32];
    aws_lc_rs::pbkdf2::derive(
        aws_lc_rs::pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(iter1)?,
        &salt1,
        password.as_bytes(),
        &mut hash1,
    );
    let mut hash2 = [0u8; 32];
    aws_lc_rs::pbkdf2::derive(
        aws_lc_rs::pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(iter2)?,
        &salt2,
        &hash1,
        &mut hash2,
    );
    Some(format!("{salt2_hex}${}", hex(&hash2)))
}

/// The answer to AHA's older MD5 challenge: `<challenge>-<md5>`, the MD5 of
/// `<challenge>-<password>` in UTF-16LE, where every character above 255 is
/// a dot, as AVM's note says.
pub fn md5_response(challenge: &str, password: &str) -> String {
    let text = format!("{challenge}-{password}");
    let mut bytes = Vec::with_capacity(text.len() * 2);
    for c in text.chars() {
        let u = if (c as u32) > 255 {
            u16::from(b'.')
        } else {
            c as u16
        };
        bytes.extend(u.to_le_bytes());
    }
    format!("{challenge}-{}", md5_hex(&bytes))
}

/// A digest challenge's fields.
#[derive(Debug, Clone, PartialEq)]
pub struct Challenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    /// `auth` is offered (else the old RFC 2069 response).
    pub qop_auth: bool,
}

/// Reads `WWW-Authenticate: Digest realm="…", nonce="…", qop="auth"`. Only
/// MD5 (named or left out) is taken.
pub fn challenge(header: &str) -> Option<Challenge> {
    let rest = header.trim().strip_prefix("Digest")?.trim_start();
    let mut realm = None;
    let mut nonce = None;
    let mut opaque = None;
    let mut qop_auth = false;
    let mut md5 = true;
    let mut s = rest;
    while !s.is_empty() {
        let (key, after) = s.split_once('=')?;
        let key = key.trim().trim_start_matches(',').trim().to_ascii_lowercase();
        let after = after.trim_start();
        let (value, next) = if let Some(q) = after.strip_prefix('"') {
            let end = q.find('"')?;
            (q[..end].to_owned(), &q[end + 1..])
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (after[..end].trim().to_owned(), &after[end..])
        };
        match key.as_str() {
            "realm" => realm = Some(value),
            "nonce" => nonce = Some(value),
            "opaque" => opaque = Some(value),
            "qop" => qop_auth = value.split(',').any(|q| q.trim().eq_ignore_ascii_case("auth")),
            "algorithm" => md5 = value.eq_ignore_ascii_case("md5"),
            _ => {}
        }
        s = next.trim_start().trim_start_matches(',').trim_start();
    }
    if !md5 {
        return None;
    }
    Some(Challenge {
        realm: realm?,
        nonce: nonce?,
        opaque,
        qop_auth,
    })
}

/// Digest authentication with one box: the last challenge and how often its
/// nonce was used, so that the next request is signed at once.
#[derive(Debug, Default, Clone)]
pub struct Digest {
    pub challenge: Option<Challenge>,
    count: u32,
}

impl Digest {
    pub fn take(&mut self, c: Challenge) {
        self.challenge = Some(c);
        self.count = 0;
    }

    /// The `Authorization` header for a request, or `None` before a
    /// challenge was seen.
    pub fn header(&mut self, user: &str, password: &str, method: &str, uri: &str) -> Option<String> {
        let c = self.challenge.clone()?;
        self.count = self.count.wrapping_add(1);
        let mut cnonce = [0u8; 8];
        if homesm_base::ids::fill(&mut cnonce).is_err() {
            cnonce = (self.count as u64).to_be_bytes();
        }
        Some(authorization(
            &c,
            user,
            password,
            method,
            uri,
            self.count,
            &hex(&cnonce),
        ))
    }
}

/// The `Authorization` header's value for one request.
pub fn authorization(
    c: &Challenge,
    user: &str,
    password: &str,
    method: &str,
    uri: &str,
    nc: u32,
    cnonce: &str,
) -> String {
    let ha1 = md5_hex(format!("{user}:{}:{password}", c.realm).as_bytes());
    let ha2 = md5_hex(format!("{method}:{uri}").as_bytes());
    let nc = format!("{nc:08x}");
    let (response, qop) = if c.qop_auth {
        (
            md5_hex(format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", c.nonce).as_bytes()),
            format!(", qop=auth, nc={nc}, cnonce=\"{cnonce}\""),
        )
    } else {
        (
            md5_hex(format!("{ha1}:{}:{ha2}", c.nonce).as_bytes()),
            String::new(),
        )
    };
    let opaque = c
        .opaque
        .as_ref()
        .map(|o| format!(", opaque=\"{o}\""))
        .unwrap_or_default();
    format!(
        "Digest username=\"{user}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\", algorithm=MD5, response=\"{response}\"{qop}{opaque}",
        c.realm, c.nonce
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn avm_pbkdf2_example() {
        assert_eq!(
            pbkdf2_response("2$10000$5A1711$2000$5A1722", "1example!").unwrap(),
            "5A1722$1798a1672bca7c6463d6b245f82b53703b0f50813401b03e4045a5861e689adb"
        );
        assert!(pbkdf2_response("1234567z", "x").is_none());
        assert!(pbkdf2_response("2$0$5A$10$5A", "x").is_none());
        assert!(pbkdf2_response("2$2000000$5A$10$5A", "x").is_none());
        assert!(pbkdf2_response("2$10$5Z$10$5A", "x").is_none());
    }

    #[test]
    fn avm_md5_example() {
        assert_eq!(
            md5_response("1234567z", "äbc"),
            "1234567z-9e224a41eeefa284df7bb0f26c2913e2"
        );
    }

    #[test]
    fn rfc_2617_example() {
        let c = challenge(
            r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#,
        )
        .unwrap();
        assert!(c.qop_auth);
        let h = authorization(
            &c,
            "Mufasa",
            "Circle Of Life",
            "GET",
            "/dir/index.html",
            1,
            "0a4f113b",
        );
        assert!(
            h.contains(r#"response="6629fae49393a05397450978507c4ef1""#),
            "{h}"
        );
        assert!(h.contains("nc=00000001"));
        assert!(h.contains(r#"opaque="5ccc069c403ebaf9f0171e9517f40e41""#));
    }

    #[test]
    fn challenges_are_read() {
        let c = challenge(r#"Digest realm="F!Box SOAP-Auth", nonce="9F3A7E2C1B", algorithm=MD5, qop="auth""#)
            .unwrap();
        assert_eq!(c.realm, "F!Box SOAP-Auth");
        assert_eq!(c.nonce, "9F3A7E2C1B");
        assert!(c.qop_auth);
        assert!(challenge(r#"Digest realm="x", nonce="y", algorithm=SHA-256"#).is_none());
        assert!(challenge(r#"Basic realm="x""#).is_none());
        let mut d = Digest::default();
        assert!(d.header("u", "p", "POST", "/x").is_none());
        d.take(c);
        let h1 = d.header("u", "p", "POST", "/x").unwrap();
        let h2 = d.header("u", "p", "POST", "/x").unwrap();
        assert!(h1.contains("nc=00000001") && h2.contains("nc=00000002"));
    }
}
