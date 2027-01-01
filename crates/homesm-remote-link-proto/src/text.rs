//! Small checks of text that several modules share: base64url, the alphabets
//! of the contract's patterns, addresses.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// base64url without padding, as JWS, JWK and the contract's keys use it.
pub(crate) fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The bytes of a base64url text without padding; `None` when it is not one.
pub(crate) fn from_b64url(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// Whether every character is of the base64url alphabet.
pub(crate) fn is_b64url_text(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether every character is a lower-case letter or a digit.
pub(crate) fn is_lower_alnum(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// A host name as the contract writes one: lower-case letters, digits, dots
/// and hyphens, starting and ending with a letter or a digit, at most 253
/// characters.
pub(crate) fn is_host(text: &str) -> bool {
    let edge = |b: Option<u8>| b.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    (1..=253).contains(&text.len())
        && edge(text.bytes().next())
        && edge(text.bytes().last())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// An absolute address: a scheme, `://`, and something after it, without
/// spaces or control characters, at most 255 characters.
pub(crate) fn is_uri(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
    text.len() <= 255
        && scheme.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        && !rest.is_empty()
        && text.bytes().all(|b| b.is_ascii_graphic())
}

/// For an enum that is written as text and keeps a text it does not know:
/// `Display`, `Serialize` and `Deserialize` through its `as_str` and
/// `From<String>`.
macro_rules! text_serde {
    ($($name:ident),*) => {$(
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                <String as serde::Deserialize>::deserialize(deserializer).map(Self::from)
            }
        }
    )*};
}
pub(crate) use text_serde;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_addresses() {
        assert!(is_host("a.eu1.relay.brand.example"));
        assert!(is_host("k7f2q9"));
        assert!(!is_host(""));
        assert!(!is_host("-a.example"));
        assert!(!is_host("a.example."));
        assert!(!is_host("A.example"));
        assert!(!is_host(&"a".repeat(254)));
        assert!(is_uri("https://account.brand.example/link/WDJB-MJHT"));
        assert!(is_uri("https://pebble:14000/dir"));
        assert!(!is_uri("account.brand.example"));
        assert!(!is_uri("https://"));
        assert!(!is_uri("https://a b"));
        assert!(!is_uri("1https://a"));
    }

    #[test]
    fn base64url_round_trip() {
        let text = b64url(&[0xfb, 0xff, 0x00]);
        assert_eq!(text, "-_8A");
        assert_eq!(from_b64url(&text).unwrap(), vec![0xfb, 0xff, 0x00]);
        assert!(from_b64url("-_8A==").is_none());
        assert!(from_b64url("+/8A").is_none());
        assert!(is_b64url_text("-_8A"));
        assert!(!is_b64url_text("+/8A"));
        assert!(!is_b64url_text(""));
    }
}
