//! Conversions a description declares, never programs: from a device's
//! encoding to the catalogue's (`scale`, `offset`, `bit`, `mireds`, `map`),
//! command payloads from templates (`{"$arg": name}`), `{name}`
//! placeholders, and the checks on what a person enters.

use std::collections::BTreeMap;

use homesm_base::catalogue::{ArgDef, ValueDef, ValueType};
use homesm_base::{Color, Data};
use serde::Deserialize;
use serde_json::{Map, Value};

/// The longest text a reading or a setting may be.
pub const MAX_TEXT: usize = 256;

/// One pair of a `map`: the device's value and the catalogue's.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapEntry {
    pub device: Value,
    pub value: Value,
}

/// How a device's value becomes the catalogue's: `bit` first, then
/// value × `scale` + `offset`, then `mireds` (to kelvin), then `map`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transform {
    pub scale: Option<f64>,
    pub offset: Option<f64>,
    pub map: Vec<MapEntry>,
    pub bit: Option<u8>,
    pub mireds: bool,
}

/// A number as JSON: an integer when it is one, so that devices get `60`
/// and not `60.0`.
pub fn num(n: f64) -> Value {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 9.0e15 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

pub fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

pub fn as_integer(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| {
            let f = n.as_f64()?;
            (f.fract() == 0.0 && f.abs() < 9.0e18).then_some(f as i64)
        }),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// Whether a device's value is the one a `map` entry names: equal JSON, or
/// equal numbers when one side is a number written as text.
pub fn same(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Value::Number(_), _) | (_, Value::Number(_)) => match (as_number(a), as_number(b)) {
            (Some(x), Some(y)) => (x - y).abs() < 1e-9,
            _ => false,
        },
        _ => false,
    }
}

fn round_to(n: f64, decimals: u32) -> f64 {
    let f = 10f64.powi(decimals.min(9) as i32);
    (n * f).round() / f
}

/// A device's value as the catalogue's, or `None` when it does not fit:
/// the device sent something the description does not expect.
pub fn to_catalogue(raw: &Value, t: &Transform, def: &ValueDef) -> Option<Data> {
    if raw.is_null() {
        return None;
    }
    let mut v = raw.clone();
    if let Some(bit) = t.bit {
        let n = as_integer(&v)?;
        v = Value::Bool(((n as u64) >> bit) & 1 == 1);
    }
    if t.scale.is_some() || t.offset.is_some() {
        let n = as_number(&v)?;
        v = num(n * t.scale.unwrap_or(1.0) + t.offset.unwrap_or(0.0));
    }
    if t.mireds {
        let n = as_number(&v)?;
        if n <= 0.0 {
            return None;
        }
        v = num(1.0e6 / n);
    }
    if !t.map.is_empty() {
        v = t.map.iter().find(|e| same(&e.device, &v))?.value.clone();
    }
    coerce(&v, def)
}

/// A JSON value as the catalogue's type for `def`, inside its range.
pub fn coerce(v: &Value, def: &ValueDef) -> Option<Data> {
    match def.kind {
        ValueType::Boolean => match v {
            Value::Bool(b) => Some(Data::Bool(*b)),
            Value::Number(_) => {
                let n = as_number(v)?;
                (n == 0.0 || n == 1.0).then_some(Data::Bool(n == 1.0))
            }
            _ => None,
        },
        ValueType::Integer | ValueType::Number => {
            let mut n = as_number(v)?;
            if def.kind == ValueType::Integer {
                n = n.round();
            } else if let Some(d) = def.decimals {
                n = round_to(n, d);
            }
            let slack = 1e-9 * n.abs().max(1.0);
            if def.min.is_some_and(|m| n < m - slack) || def.max.is_some_and(|m| n > m + slack) {
                return None;
            }
            Some(Data::Number(n))
        }
        ValueType::Enum => {
            let s = v.as_str()?;
            let known = def.options.is_empty() || def.options.iter().any(|o| o == s);
            (s.len() <= MAX_TEXT && (known || def.options_from_device)).then(|| Data::Text(s.to_owned()))
        }
        ValueType::Text => v
            .as_str()
            .filter(|s| s.len() <= MAX_TEXT)
            .map(|s| Data::Text(s.to_owned())),
        ValueType::Color => serde_json::from_value::<Color>(v.clone())
            .ok()
            .filter(Color::is_valid)
            .map(Data::Color),
        ValueType::Instant => as_number(v).filter(|n| *n >= 0.0).map(Data::Number),
        ValueType::Duration => v
            .as_str()
            .filter(|s| homesm_base::time::parse_duration(s).is_some())
            .map(|s| Data::Text(s.to_owned())),
        ValueType::TimeOfDay => v
            .as_str()
            .filter(|s| homesm_base::time::parse_time_of_day(s).is_some())
            .map(|s| Data::Text(s.to_owned())),
    }
}

/// The JSON for a command's argument; a duration becomes seconds.
fn arg_json(data: &Data, def: Option<&ArgDef>) -> Option<Value> {
    match data {
        Data::Bool(b) => Some(Value::Bool(*b)),
        Data::Number(n) => Some(num(*n)),
        Data::Text(s) => {
            if def.is_some_and(|d| d.kind == ValueType::Duration) {
                let ms = homesm_base::time::parse_duration(s)?;
                Some(num(ms as f64 / 1000.0))
            } else {
                Some(Value::String(s.clone()))
            }
        }
        Data::Color(c) => serde_json::to_value(c).ok(),
        Data::Null => None,
    }
}

/// Fills a payload template with a command's arguments. A `{"$arg": a}`
/// object becomes the argument: through `map` (catalogue value to device
/// value), or to mireds when `mireds` is true, then × `scale` + `offset`,
/// then rounded when `round` is true. An optional argument that was not
/// given leaves its object member out (`null` in an array). `Ok(None)`: the
/// whole template was an argument that was not given.
pub fn render(t: &Value, args: &BTreeMap<String, Data>, defs: &[ArgDef]) -> Result<Option<Value>, String> {
    match t {
        Value::Object(obj) => {
            if let Some(name) = obj.get("$arg") {
                let name = name.as_str().ok_or("$arg must name an argument")?;
                let def = defs.iter().find(|d| d.id == name);
                let Some(mut v) = args.get(name).and_then(|d| arg_json(d, def)) else {
                    return Ok(None);
                };
                if let Some(map) = obj.get("map") {
                    let map: Vec<MapEntry> =
                        serde_json::from_value(map.clone()).map_err(|e| e.to_string())?;
                    v = map
                        .iter()
                        .find(|e| same(&e.value, &v))
                        .map(|e| e.device.clone())
                        .ok_or_else(|| format!("the device has no value for {name} {v}"))?;
                }
                if obj.get("mireds").and_then(Value::as_bool) == Some(true) {
                    let n = as_number(&v)
                        .filter(|n| *n > 0.0)
                        .ok_or("mireds need a positive number")?;
                    v = num(1.0e6 / n);
                }
                let scale = obj.get("scale").and_then(Value::as_f64);
                let offset = obj.get("offset").and_then(Value::as_f64);
                if scale.is_some() || offset.is_some() {
                    let n = as_number(&v).ok_or_else(|| format!("{name} is not a number"))?;
                    v = num(n * scale.unwrap_or(1.0) + offset.unwrap_or(0.0));
                }
                if obj.get("round").and_then(Value::as_bool) == Some(true) {
                    let n = as_number(&v).ok_or_else(|| format!("{name} is not a number"))?;
                    v = num(n.round());
                }
                return Ok(Some(v));
            }
            let mut out = Map::new();
            for (k, x) in obj {
                if let Some(v) = render(x, args, defs)? {
                    out.insert(k.clone(), v);
                }
            }
            Ok(Some(Value::Object(out)))
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for x in items {
                out.push(render(x, args, defs)?.unwrap_or(Value::Null));
            }
            Ok(Some(Value::Array(out)))
        }
        other => Ok(Some(other.clone())),
    }
}

/// The `$arg` names a template uses, and a problem for each malformed
/// argument object.
pub fn template_args(t: &Value, depth: usize, names: &mut Vec<String>, problems: &mut Vec<String>) {
    if depth > 16 {
        problems.push("the template nests too deeply".into());
        return;
    }
    match t {
        Value::Object(obj) => {
            if let Some(name) = obj.get("$arg") {
                match name.as_str() {
                    Some(n) => names.push(n.to_owned()),
                    None => problems.push("$arg must name an argument".into()),
                }
                for (k, v) in obj {
                    let ok = match k.as_str() {
                        "$arg" => true,
                        "scale" | "offset" => v.is_number(),
                        "round" | "mireds" => v.is_boolean(),
                        "map" => serde_json::from_value::<Vec<MapEntry>>(v.clone()).is_ok(),
                        _ => false,
                    };
                    if !ok {
                        problems.push(format!("{k} is not allowed or not valid beside $arg"));
                    }
                }
                return;
            }
            for v in obj.values() {
                template_args(v, depth + 1, names, problems);
            }
        }
        Value::Array(items) => {
            for v in items {
                template_args(v, depth + 1, names, problems);
            }
        }
        _ => {}
    }
}

/// The `{name}` placeholders in a text.
pub fn placeholders(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) if is_name(&after[..close]) => {
                out.push(&after[..close]);
                rest = &after[close + 1..];
            }
            _ => rest = after,
        }
    }
    out
}

/// Replaces `{name}` placeholders with what `lookup` gives; a placeholder
/// it does not know is an error. Braces around anything else stay.
pub fn fill(text: &str, mut lookup: impl FnMut(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) if is_name(&after[..close]) => {
                let name = &after[..close];
                out.push_str(&lookup(name).ok_or_else(|| format!("nothing to put in {{{name}}}"))?);
                rest = &after[close + 1..];
            }
            _ => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// A placeholder or setting name: `[a-z][a-z0-9_]*`, at most 32 long.
pub fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && s.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Percent-encodes everything but the unreserved characters.
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A setting's value as text, for a placeholder.
pub fn setting_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A rendered payload as the bytes a device gets: a string as itself,
/// anything else as JSON.
pub fn payload_bytes(v: &Value) -> Vec<u8> {
    match v {
        Value::String(s) => s.as_bytes().to_vec(),
        Value::Null => Vec::new(),
        other => other.to_string().into_bytes(),
    }
}

/// A device's answer or message as JSON: parsed when it is JSON, otherwise
/// the trimmed text as a JSON string (so that a plain `ON` or `23.5` can be
/// read with the pointer "" or no pointer).
pub fn parse_payload(bytes: &[u8]) -> Value {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(v) => v,
        Err(_) => Value::String(String::from_utf8_lossy(bytes).trim().to_owned()),
    }
}

/// A JSON Pointer into `v`; no pointer means the whole value.
pub fn pointer<'a>(v: &'a Value, p: Option<&str>) -> Option<&'a Value> {
    match p {
        None | Some("") => Some(v),
        Some(p) => v.pointer(p),
    }
}

/// A host name, an IPv4 address or a bracketed IPv6 address, with an
/// optional port: `plug.local`, `192.168.1.20:8080`, `[fd00::1]:502`.
pub fn valid_host(s: &str) -> bool {
    if s.is_empty() || s.len() > 260 {
        return false;
    }
    let (host, port) = if let Some(rest) = s.strip_prefix('[') {
        let Some((inner, after)) = rest.split_once(']') else {
            return false;
        };
        if inner.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        match after {
            "" => return true,
            a => match a.strip_prefix(':') {
                Some(p) => (None, Some(p)),
                None => return false,
            },
        }
    } else {
        match s.rsplit_once(':') {
            Some((h, p)) => (Some(h), Some(p)),
            None => (Some(s), None),
        }
    };
    if let Some(p) = port
        && !p.parse::<u16>().is_ok_and(|p| p > 0)
    {
        return false;
    }
    let Some(host) = host else {
        return true;
    };
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Splits `host[:port]` into the host and the port, with a default port.
pub fn host_port(s: &str, default: u16) -> Option<(String, u16)> {
    if let Some(rest) = s.strip_prefix('[') {
        let (inner, after) = rest.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if after.is_empty() => default,
            None => return None,
        };
        return Some((inner.to_owned(), port));
    }
    match s.rsplit_once(':') {
        Some((h, p)) => Some((h.to_owned(), p.parse().ok()?)),
        None => Some((s.to_owned(), default)),
    }
}

/// Standard base64, for an HTTP basic authorisation.
pub fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(ABC[(n >> 18) as usize & 63] as char);
        out.push(ABC[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ABC[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ABC[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::catalogue::Catalogue;
    use serde_json::json;

    fn def(cap: &str, value: &str) -> &'static ValueDef {
        Catalogue::get().capability(cap).unwrap().value(value).unwrap()
    }

    fn args(cap: &str, command: &str) -> &'static [ArgDef] {
        &Catalogue::get()
            .capability(cap)
            .unwrap()
            .command(command)
            .unwrap()
            .args
    }

    #[test]
    fn transforms_read_values() {
        let energy = def("energy_meter", "imported");
        let kwh = Transform {
            scale: Some(1000.0),
            ..Default::default()
        };
        assert_eq!(
            to_catalogue(&json!(1.234), &kwh, energy),
            Some(Data::Number(1234.0))
        );
        // Numbers written as text are read too.
        assert_eq!(
            to_catalogue(&json!("2.5"), &kwh, energy),
            Some(Data::Number(2500.0))
        );
        // Below the catalogue's range: refused.
        assert_eq!(to_catalogue(&json!(-1), &kwh, energy), None);

        let on = def("onoff", "on");
        let map = Transform {
            map: vec![
                MapEntry {
                    device: json!("ON"),
                    value: json!(true),
                },
                MapEntry {
                    device: json!("OFF"),
                    value: json!(false),
                },
            ],
            ..Default::default()
        };
        assert_eq!(to_catalogue(&json!("ON"), &map, on), Some(Data::Bool(true)));
        assert_eq!(to_catalogue(&json!("OFF"), &map, on), Some(Data::Bool(false)));
        assert_eq!(to_catalogue(&json!("BLINK"), &map, on), None);
        assert_eq!(to_catalogue(&json!("ON"), &Transform::default(), on), None);

        let leak = def("water_leak", "leak");
        let bit = Transform {
            bit: Some(0),
            ..Default::default()
        };
        assert_eq!(to_catalogue(&json!(0b0101), &bit, leak), Some(Data::Bool(true)));
        assert_eq!(to_catalogue(&json!(0b0100), &bit, leak), Some(Data::Bool(false)));

        let kelvin = def("color_temperature", "kelvin");
        let mireds = Transform {
            mireds: true,
            ..Default::default()
        };
        assert_eq!(
            to_catalogue(&json!(250), &mireds, kelvin),
            Some(Data::Number(4000.0))
        );
        assert_eq!(to_catalogue(&json!(0), &mireds, kelvin), None);

        let temp = def("temperature_measurement", "temperature");
        let tenths = Transform {
            scale: Some(0.1),
            offset: Some(-40.0),
            ..Default::default()
        };
        // 0.1 × 652 − 40, rounded to the catalogue's two decimals.
        assert_eq!(to_catalogue(&json!(652), &tenths, temp), Some(Data::Number(25.2)));
        assert_eq!(to_catalogue(&json!(null), &tenths, temp), None);
    }

    #[test]
    fn templates_fill_arguments() {
        let mut a = BTreeMap::new();
        a.insert("level".to_string(), Data::Number(60.0));
        a.insert("transition".to_string(), Data::Text("PT2S".into()));
        let defs = args("level", "set_level");
        let t = json!({"bri": {"$arg": "level", "scale": 2.54, "round": true}, "tt": {"$arg": "transition"}, "on": true});
        assert_eq!(
            render(&t, &a, defs).unwrap(),
            Some(json!({"bri": 152, "tt": 2, "on": true}))
        );
        // An optional argument that was not given leaves its member out.
        a.remove("transition");
        assert_eq!(
            render(&t, &a, defs).unwrap(),
            Some(json!({"bri": 152, "on": true}))
        );
        assert_eq!(render(&json!({"$arg": "transition"}), &a, defs).unwrap(), None);
        assert_eq!(
            render(&json!([{"$arg": "level"}, {"$arg": "transition"}]), &a, defs).unwrap(),
            Some(json!([60, null]))
        );

        let mut k = BTreeMap::new();
        k.insert("kelvin".to_string(), Data::Number(4000.0));
        let defs = args("color_temperature", "set_color_temperature");
        assert_eq!(
            render(
                &json!({"$arg": "kelvin", "mireds": true, "round": true}),
                &k,
                defs
            )
            .unwrap(),
            Some(json!(250))
        );

        let mut on = BTreeMap::new();
        on.insert("on".to_string(), Data::Bool(true));
        let mapped = json!({"$arg": "on", "map": [{"device": "ON", "value": true}, {"device": "OFF", "value": false}]});
        assert_eq!(render(&mapped, &on, &[]).unwrap(), Some(json!("ON")));
        on.insert("on".to_string(), Data::Number(3.0));
        assert!(render(&mapped, &on, &[]).is_err());

        let mut names = Vec::new();
        let mut problems = Vec::new();
        template_args(
            &json!({"a": [{"$arg": "level", "scale": 2}], "b": {"$arg": "x", "bogus": 1}}),
            0,
            &mut names,
            &mut problems,
        );
        assert_eq!(names, vec!["level".to_string(), "x".to_string()]);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn placeholders_and_texts() {
        assert_eq!(placeholders("http://{host}/x/{id}?{"), vec!["host", "id"]);
        let filled = fill("tele/{topic}/{x}", |n| (n == "topic").then(|| "plug".to_string()));
        assert!(filled.is_err());
        assert_eq!(fill("{a}/{ b }/{}", |_| Some("1".into())).unwrap(), "1/{ b }/{}");
        assert_eq!(url_encode("Power On/ä"), "Power%20On%2F%C3%A4");
        assert_eq!(base64(b"admin:joker"), "YWRtaW46am9rZXI=");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b""), "");
        assert_eq!(payload_bytes(&json!("ON")), b"ON");
        assert_eq!(payload_bytes(&json!({"a": 1})), br#"{"a":1}"#);
        assert_eq!(parse_payload(b" Online \n"), json!("Online"));
        assert_eq!(parse_payload(b"23.5"), json!(23.5));
        assert_eq!(num(60.0), json!(60));
        assert_eq!(num(0.5), json!(0.5));
    }

    #[test]
    fn hosts() {
        for ok in [
            "plug.local",
            "192.168.1.20",
            "192.168.1.20:8080",
            "[fd00::1]",
            "[fd00::1]:502",
            "a-b",
        ] {
            assert!(valid_host(ok), "{ok}");
        }
        for bad in [
            "",
            "a/b",
            "user@host",
            "host:0",
            "host:99999",
            "-a",
            "a..b",
            "[zz]",
            "a b",
        ] {
            assert!(!valid_host(bad), "{bad}");
        }
        assert_eq!(host_port("10.0.0.2:8080", 80), Some(("10.0.0.2".into(), 8080)));
        assert_eq!(host_port("[fd00::1]", 502), Some(("fd00::1".into(), 502)));
        assert_eq!(host_port("meter", 502), Some(("meter".into(), 502)));
    }
}
