//! Small helpers shared by the servers: numbers that come as text, names
//! cut to a length, part ids, form fields.

use serde_json::{Map, Value};

/// Names are cut to this many characters.
pub const MAX_LABEL: usize = 60;

/// A number, whether the server sends it as a number or as text.
pub fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

/// A text, trimmed; none when empty.
pub fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| cut(s, MAX_LABEL))
}

pub fn cut(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

/// A part id from a server's own id: lower-case letters, digits and `_`,
/// with a prefix, at most 32 characters.
pub fn part_id(prefix: &str, own: &str) -> String {
    let mut out = String::from(prefix);
    for c in own.chars() {
        let c = c.to_ascii_lowercase();
        out.push(if c.is_ascii_alphanumeric() { c } else { '_' });
    }
    out.chars().take(32).collect()
}

/// A device id from a server's own id (a serial number): letters, digits
/// and `_`, at most 64 characters.
pub fn device_id(prefix: &str, own: &str) -> Option<String> {
    let clean: String = own
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .take(48)
        .collect();
    (!clean.is_empty() && clean.chars().any(|c| c != '0')).then(|| format!("{prefix}{clean}"))
}

/// A new device id, for a server that tells no serial number.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}{}", homesm_base::ids::random(12))
}

/// A form's text field, trimmed and at most `max` bytes.
pub fn field(input: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty() && a.len() <= max)
        .map(str::to_owned)
}

/// A form's password field, as it was typed (spaces kept), at most `max`
/// bytes.
pub fn secret(input: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .filter(|a| !a.is_empty() && a.len() <= max)
        .map(str::to_owned)
}

/// What a choice step's answer picked.
pub fn picked(input: &Map<String, Value>) -> Option<String> {
    ["choice", "id", "value"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str).map(str::to_owned))
}

/// Encodes a value for a query or a form body.
pub fn encode(s: &str) -> String {
    homesm_modkit::https::encode_component(s)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_come_either_way() {
        assert_eq!(num(&json!("24000277250048")), Some(24000277250048.0));
        assert_eq!(num(&json!(32)), Some(32.0));
        assert_eq!(num(&json!(" 1.5 ")), Some(1.5));
        assert_eq!(num(&json!("n/a")), None);
        assert_eq!(num(&json!(null)), None);
    }

    #[test]
    fn ids_are_cleaned() {
        assert_eq!(part_id("disk_", "sata1"), "disk_sata1");
        assert_eq!(part_id("disk_", "NVMe-0n1"), "disk_nvme_0n1");
        assert_eq!(part_id("volume_", &"x".repeat(60)).len(), 32);
        assert_eq!(
            device_id("nas_", "2150ABC 123").as_deref(),
            Some("nas_2150abc123")
        );
        assert_eq!(device_id("ups_", "000000000000  "), None);
        assert_eq!(device_id("ups_", ""), None);
        assert!(new_id("adguard_").starts_with("adguard_"));
    }
}
