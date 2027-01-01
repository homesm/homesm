//! The two ways a camera checks a password without it crossing the network:
//!
//! - **HTTP digest authentication** (RFC 7616, and RFC 2617 before it), with
//!   MD5 or SHA-256 and `qop=auth`, answering a `WWW-Authenticate: Digest`
//!   challenge. A challenge serves many requests, each with a counter `nc`
//!   one higher; a new one is taken when the camera calls the old one
//!   `stale` or refuses it.
//! - **WS-UsernameToken with a password digest**, which ONVIF asks for in
//!   the SOAP header: `Base64(SHA-1(nonce + created + password))`, the nonce
//!   16 random bytes sent in Base64, `created` the time in UTC as the camera
//!   counts it.

use base64::Engine;
// MD5 and SHA-1 are on digest 0.10, SHA-256 on 0.11: two traits of one name.
use md5::{Digest as _, Md5};
use sha1::Sha1;
use sha2::Sha256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    Md5,
    Sha256,
}

/// A camera's `Digest` challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    pub algorithm: Algorithm,
    /// `qop=auth` is offered; without it the answer is RFC 2069's.
    pub qop_auth: bool,
    pub stale: bool,
}

/// The longest challenge read.
const MAX_CHALLENGE: usize = 2048;

/// The best `Digest` challenge among a response's `WWW-Authenticate`
/// headers: SHA-256 before MD5. `Basic` and others are never answered.
pub fn best_challenge<'a>(headers: impl Iterator<Item = &'a str>) -> Option<Challenge> {
    let mut best: Option<Challenge> = None;
    for h in headers {
        let Some(c) = parse_challenge(h) else { continue };
        if best
            .as_ref()
            .is_none_or(|b| b.algorithm == Algorithm::Md5 && c.algorithm == Algorithm::Sha256)
        {
            best = Some(c);
        }
    }
    best
}

/// Reads one `Digest realm="…", nonce="…", …` header; `None` for any other
/// scheme, an algorithm other than MD5 or SHA-256, or a challenge without a
/// nonce.
pub fn parse_challenge(header: &str) -> Option<Challenge> {
    if header.len() > MAX_CHALLENGE {
        return None;
    }
    let h = header.trim();
    let scheme_end = h.find(char::is_whitespace)?;
    if !h[..scheme_end].eq_ignore_ascii_case("digest") {
        return None;
    }
    let mut realm = None;
    let mut nonce = None;
    let mut opaque = None;
    let mut algorithm = Algorithm::Md5;
    let mut qop_auth = false;
    let mut stale = false;
    for (k, v) in params(&h[scheme_end..]) {
        match k.to_ascii_lowercase().as_str() {
            "realm" => realm = Some(v),
            "nonce" => nonce = Some(v),
            "opaque" => opaque = Some(v),
            "algorithm" => {
                algorithm = match v.to_ascii_uppercase().as_str() {
                    "MD5" => Algorithm::Md5,
                    "SHA-256" => Algorithm::Sha256,
                    _ => return None,
                }
            }
            "qop" => qop_auth = v.split(',').any(|q| q.trim().eq_ignore_ascii_case("auth")),
            "stale" => stale = v.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    Some(Challenge {
        realm: realm.unwrap_or_default(),
        nonce: nonce.filter(|n| !n.is_empty())?,
        opaque,
        algorithm,
        qop_auth,
        stale,
    })
}

/// `key=value` and `key="quoted value"` pairs separated by commas.
fn params(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && out.len() < 16 {
        while i < b.len() && (b[i] == b',' || b[i].is_ascii_whitespace()) {
            i += 1;
        }
        let k0 = i;
        while i < b.len() && b[i] != b'=' && b[i] != b',' {
            i += 1;
        }
        let key = s[k0..i].trim().to_owned();
        if i >= b.len() || b[i] != b'=' {
            continue;
        }
        i += 1;
        let mut val = String::new();
        if i < b.len() && b[i] == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                }
                let start = i;
                // A whole UTF-8 character at a time.
                i += 1;
                while i < b.len() && !s.is_char_boundary(i) {
                    i += 1;
                }
                val.push_str(&s[start..i]);
            }
            i += 1;
        } else {
            let v0 = i;
            while i < b.len() && b[i] != b',' {
                i += 1;
            }
            val = s[v0..i].trim().to_owned();
        }
        if !key.is_empty() {
            out.push((key, val));
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(a: Algorithm, s: &str) -> String {
    match a {
        Algorithm::Md5 => hex(&Md5::digest(s.as_bytes())),
        Algorithm::Sha256 => hex(&Sha256::digest(s.as_bytes())),
    }
}

/// The `Authorization` header answering `c` for one request.
pub fn authorization(
    c: &Challenge,
    nc: u32,
    cnonce: &str,
    user: &str,
    password: &str,
    method: &str,
    uri: &str,
) -> String {
    let ha1 = hash(c.algorithm, &format!("{user}:{}:{password}", c.realm));
    let ha2 = hash(c.algorithm, &format!("{method}:{uri}"));
    let nc_text = format!("{nc:08x}");
    let response = if c.qop_auth {
        hash(
            c.algorithm,
            &format!("{ha1}:{}:{nc_text}:{cnonce}:auth:{ha2}", c.nonce),
        )
    } else {
        hash(c.algorithm, &format!("{ha1}:{}:{ha2}", c.nonce))
    };
    let q = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let mut out = format!(
        "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{response}\"",
        q(user),
        q(&c.realm),
        q(&c.nonce),
        q(uri)
    );
    out.push_str(match c.algorithm {
        Algorithm::Md5 => ", algorithm=MD5",
        Algorithm::Sha256 => ", algorithm=SHA-256",
    });
    if c.qop_auth {
        out.push_str(&format!(", qop=auth, nc={nc_text}, cnonce=\"{cnonce}\""));
    }
    if let Some(o) = &c.opaque {
        out.push_str(&format!(", opaque=\"{}\"", q(o)));
    }
    out
}

/// A fresh client nonce: 16 random bytes in hexadecimal.
pub fn cnonce() -> String {
    hex(&random16())
}

pub fn random16() -> [u8; 16] {
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        // The OS's random source is not expected to fail; the clock keeps
        // nonces apart then.
        let t = homesm_base::time::now_ms().to_le_bytes();
        b[..8].copy_from_slice(&t);
        b[8..].copy_from_slice(&std::process::id().to_le_bytes().repeat(2));
    }
    b
}

/// WS-UsernameToken's password digest for `nonce` and `created`.
pub fn password_digest(nonce: &[u8], created: &str, password: &str) -> String {
    let mut h = Sha1::new();
    h.update(nonce);
    h.update(created.as_bytes());
    h.update(password.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_2617_md5() {
        let c = parse_challenge(
            r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#,
        )
        .unwrap();
        assert_eq!(c.algorithm, Algorithm::Md5);
        assert!(c.qop_auth && !c.stale);
        let a = authorization(
            &c,
            1,
            "0a4f113b",
            "Mufasa",
            "Circle Of Life",
            "GET",
            "/dir/index.html",
        );
        assert!(a.contains("response=\"6629fae49393a05397450978507c4ef1\""), "{a}");
        assert!(a.contains("nc=00000001") && a.contains("opaque=\"5ccc069c403ebaf9f0171e9517f40e41\""));
    }

    #[test]
    fn rfc_7616_sha256_preferred_to_md5() {
        let md5 = r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=MD5, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#;
        let sha = r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=SHA-256, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#;
        let c = best_challenge([md5, "Basic realm=\"x\"", sha].into_iter()).unwrap();
        assert_eq!(c.algorithm, Algorithm::Sha256);
        let cn = "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ";
        let a = authorization(&c, 1, cn, "Mufasa", "Circle of Life", "GET", "/dir/index.html");
        assert!(
            a.contains("response=\"753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1\""),
            "{a}"
        );
        let c = parse_challenge(md5).unwrap();
        let a = authorization(&c, 1, cn, "Mufasa", "Circle of Life", "GET", "/dir/index.html");
        assert!(a.contains("response=\"8ca523f5e9506fed4657c9700eebdbec\""), "{a}");
    }

    #[test]
    fn other_challenges_are_not_answered() {
        assert!(parse_challenge("Basic realm=\"cam\"").is_none());
        assert!(parse_challenge("Digest realm=\"cam\", algorithm=SHA-512-256, nonce=\"n\"").is_none());
        assert!(parse_challenge("Digest realm=\"cam\"").is_none());
        let c = parse_challenge("Digest realm=\"a \\\"b\\\"\", nonce=n1, stale=TRUE").unwrap();
        assert_eq!(
            (c.realm.as_str(), c.nonce.as_str(), c.stale, c.qop_auth),
            ("a \"b\"", "n1", true, false)
        );
        // Without qop, RFC 2069's answer: no nc and no cnonce.
        let a = authorization(&c, 1, "x", "u", "p", "GET", "/");
        assert!(!a.contains("nc=") && !a.contains("cnonce"));
    }

    #[test]
    fn onvif_password_digest() {
        // The example of ONVIF's Application Programmer's Guide.
        let nonce = base64::engine::general_purpose::STANDARD
            .decode("LKqI6G/AikKCQrN0zqZFlg==")
            .unwrap();
        assert_eq!(
            password_digest(&nonce, "2010-09-16T07:50:45Z", "userpassword"),
            "tuOSpGlFlIXsozq4HFNeeGeFLEI="
        );
        assert_ne!(random16(), random16());
        assert_eq!(cnonce().len(), 32);
    }
}
