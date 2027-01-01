//! homesm-oauth: what the modules for makers' clouds share.
//!
//! - [`oauth`]: signing a person in with OAuth 2.0 on the maker's own page,
//!   by the authorization code with PKCE (RFC 7636) or by the device flow
//!   (RFC 8628); exchanging and renewing the tokens.
//! - [`files`]: a module's files, written whole through a temporary file and
//!   a rename; the secrets file readable by the module's user only.
//! - [`setting`]: a registration's value (a client id, a redirect address),
//!   given when HomeSM is built or when it runs.
//! - `testing` (feature `testing`): a fake HTTP server and a fake core for
//!   the modules' end-to-end tests.
//!
//! Nothing here logs a token, a code or a secret: [`Secret`]'s `Debug` and
//! `Display` show none of it.

#[cfg(test)]
mod broken_tests;
pub mod files;
pub mod oauth;
#[cfg(feature = "testing")]
pub mod testing;

use serde::{Deserialize, Serialize};

/// A value given when HomeSM is built (`option_env!`, passed in by the
/// module) or in the environment when it runs, the second first: a
/// registration's client id, its secret or its redirect address. An empty
/// value counts as none.
pub fn setting(name: &str, built: Option<&'static str>) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| built.filter(|v| !v.trim().is_empty()).map(str::to_owned))
        .map(|v| v.trim().to_owned())
}

/// A token, a code or a key: kept and sent, never shown.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Secret {
        Secret(s.into())
    }
    /// The value itself, for the request that carries it.
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

impl std::fmt::Display for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("…")
    }
}

/// `application/x-www-form-urlencoded`, as a token endpoint takes it.
pub fn form(pairs: &[(&str, &str)]) -> Vec<u8> {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", form_component(k), form_component(v)))
        .collect::<Vec<_>>()
        .join("&")
        .into_bytes()
}

fn form_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Reads `a=1&b=x+y` (a query or a form), percent-decoded.
pub fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (unpercent(k), unpercent(v))
        })
        .collect()
}

/// Percent-decoding, with `+` as a space.
pub fn unpercent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn secrets_are_never_shown() {
        let s = Secret::new("abc");
        assert_eq!(format!("{s:?} {s}"), "Secret(…) …");
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"abc\"");
    }

    #[test]
    fn forms_and_queries_round_trip() {
        let f = form(&[("a b", "c&d=e"), ("x", "é~")]);
        assert_eq!(String::from_utf8(f.clone()).unwrap(), "a+b=c%26d%3De&x=%C3%A9~");
        let q = parse_query(std::str::from_utf8(&f).unwrap());
        assert_eq!(q[0], ("a b".into(), "c&d=e".into()));
        assert_eq!(q[1], ("x".into(), "é~".into()));
        assert_eq!(unpercent("100%"), "100%");
        assert_eq!(unpercent("%4"), "%4");
        assert_eq!(unpercent("%zz"), "%zz");
    }

    #[test]
    fn settings_prefer_the_running_value() {
        assert_eq!(
            setting("HOMESM_OAUTH_TEST_NONE", Some("built")),
            Some("built".into())
        );
        assert_eq!(setting("HOMESM_OAUTH_TEST_NONE", Some("  ")), None);
        assert_eq!(setting("HOMESM_OAUTH_TEST_NONE", None), None);
    }
}
