//! A value from the web: an address of the person's own, read every so
//! often, and one value from its answer, the field a JSON pointer names
//! (`/data/0/price`) or the whole answer as text.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CAPABILITY: &str = "web_value";
/// The largest answer taken.
pub const BODY_LIMIT: usize = 256 * 1024;
/// The value's text is cut here, in characters.
pub const MAX_TEXT: usize = 255;
/// A JSON pointer, in characters.
pub const MAX_POINTER: usize = 200;
/// An address, in characters.
pub const MAX_URL: usize = 2_000;
/// How often an address may be read, in minutes: at most, at least, by default.
pub const EVERY: (u32, u32, u32) = (5, 1440, 60);

/// What the last answer gave.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Got {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<f64>,
}

/// `Name: value` as a header: a name of letters, digits and hyphens, a
/// value without line breaks; the headers HTTP itself sets cannot be
/// given. The messages module's web request reads its headers the same way.
pub fn parse_header(h: &str) -> Option<(String, String)> {
    let (n, v) = h.split_once(':')?;
    let (n, v) = (n.trim(), v.trim());
    let name_ok = !n.is_empty() && n.len() <= 64 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let banned = [
        "host",
        "content-length",
        "content-type",
        "connection",
        "transfer-encoding",
        "accept-encoding",
        "user-agent",
    ];
    (name_ok
        && !banned.contains(&n.to_ascii_lowercase().as_str())
        && !v.is_empty()
        && v.len() <= 1024
        && !v.contains(['\r', '\n']))
    .then(|| (n.to_ascii_lowercase(), v.to_owned()))
}

/// A JSON pointer (RFC 6901), or empty for the whole answer.
pub fn valid_pointer(p: &str) -> bool {
    p.is_empty()
        || (p.starts_with('/') && p.chars().count() <= MAX_POINTER && !p.chars().any(char::is_control))
}

fn cut(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() <= MAX_TEXT {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(MAX_TEXT - 1).collect();
    out.push('…');
    out
}

/// A text that is a plain number: `21.5`, `-3`, `1e3`.
fn number(s: &str) -> Option<f64> {
    let s = s.trim();
    let plain = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
    plain
        .then(|| s.parse::<f64>().ok())
        .flatten()
        .filter(|n| n.is_finite())
}

/// Reads the value from an answer.
pub fn read(body: &[u8], pointer: &str) -> Result<Got, String> {
    if pointer.is_empty() {
        let text = cut(&String::from_utf8_lossy(body));
        let number = number(&text);
        return Ok(Got { text, number });
    }
    let doc: Value = serde_json::from_slice(body)
        .map_err(|e| format!("the answer is not JSON ({e}), so {pointer} cannot be read"))?;
    let v = doc
        .pointer(pointer)
        .ok_or_else(|| format!("the answer has nothing at {pointer}"))?;
    Ok(match v {
        Value::Number(n) => Got {
            text: n.to_string(),
            number: n.as_f64().filter(|x| x.is_finite()),
        },
        Value::String(s) => Got {
            text: cut(s),
            number: number(s),
        },
        Value::Bool(b) => Got {
            text: b.to_string(),
            number: None,
        },
        Value::Null => return Err(format!("the answer's {pointer} is null")),
        other => Got {
            text: cut(&other.to_string()),
            number: None,
        },
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn values_from_answers() {
        let body =
            br#"{"data":[{"price":21.5,"name":"Heat pump","n":"7","on":true,"none":null,"obj":{"a":1}}]}"#;
        assert_eq!(
            read(body, "/data/0/price").unwrap(),
            Got {
                text: "21.5".into(),
                number: Some(21.5)
            }
        );
        assert_eq!(
            read(body, "/data/0/name").unwrap(),
            Got {
                text: "Heat pump".into(),
                number: None
            }
        );
        assert_eq!(read(body, "/data/0/n").unwrap().number, Some(7.0));
        assert_eq!(read(body, "/data/0/on").unwrap().text, "true");
        assert_eq!(read(body, "/data/0/obj").unwrap().text, r#"{"a":1}"#);
        assert!(read(body, "/data/0/none").is_err());
        assert!(
            read(body, "/data/1/price")
                .unwrap_err()
                .contains("nothing at /data/1/price")
        );
        assert!(read(b"<html>", "/x").is_err());
        // The whole answer as text.
        assert_eq!(
            read(b"  42.0\n", "").unwrap(),
            Got {
                text: "42.0".into(),
                number: Some(42.0)
            }
        );
        assert_eq!(read(b"OK", "").unwrap().number, None);
        assert_eq!(read(b"12,5", "").unwrap().number, None);
        assert_eq!(read(b"inf", "").unwrap().number, None);
        let long = "y".repeat(1000);
        assert_eq!(read(long.as_bytes(), "").unwrap().text.chars().count(), MAX_TEXT);
    }

    #[test]
    fn headers_and_pointers() {
        assert_eq!(
            parse_header("Authorization: Bearer abc"),
            Some(("authorization".into(), "Bearer abc".into()))
        );
        assert!(parse_header("Host: x").is_none());
        assert!(parse_header("Bad Name: x").is_none());
        assert!(parse_header("X-A: b\r\nX-B: c").is_none());
        assert!(parse_header("X-Empty:").is_none());
        assert!(valid_pointer("") && valid_pointer("/data/0/price") && valid_pointer("/a~1b"));
        assert!(!valid_pointer("data.price"));
    }
}
