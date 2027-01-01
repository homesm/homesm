//! InfluxDB's line protocol, and the write request of each version:
//! `measurement,tag=value field=value timestamp`, the timestamp in
//! milliseconds, tags and fields escaped as the protocol says.

use base64::Engine;
use homesm_modkit::https::Request;

/// A version of InfluxDB and where its data goes.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "version", rename_all = "snake_case")]
pub enum Target {
    /// InfluxDB 1.x: a database, with a user and a password when it has
    /// authentication.
    V1 { database: String, user: String },
    /// InfluxDB 2.x (and Cloud 2): an organisation and a bucket, with a token.
    V2 { org: String, bucket: String },
    /// InfluxDB 3 (Core, Enterprise, Cloud): a database, with a token.
    V3 { database: String },
}

/// What one series is called in InfluxDB: its tags. The value's id is the
/// tag `value_id`, not `value`: InfluxDB 3 keeps tags and fields as columns of
/// one table, and the field `value` holds the number.
#[derive(Debug, Clone, PartialEq)]
pub struct Tags {
    pub device: String,
    pub name: String,
    pub room: Option<String>,
    pub part: String,
    pub capability: String,
    pub value: String,
    pub unit: Option<String>,
}

/// A field's value.
#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    Number(f64),
    Bool(bool),
    Text(String),
}

/// A tag's key or value, or a measurement: commas, spaces and `=` escaped.
fn tag(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            ',' | ' ' | '=' => {
                out.push('\\');
                out.push(c);
            }
            '\n' | '\r' | '\t' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn field_text(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn tags(t: &Tags) -> String {
    let mut out = format!(
        "device={},name={},part={},capability={},value_id={}",
        tag(&t.device),
        tag(&t.name),
        tag(&t.part),
        tag(&t.capability),
        tag(&t.value)
    );
    if let Some(r) = t.room.as_deref().filter(|r| !r.is_empty()) {
        out.push_str(&format!(",room={}", tag(r)));
    }
    if let Some(u) = t.unit.as_deref().filter(|u| !u.is_empty()) {
        out.push_str(&format!(",unit={}", tag(u)));
    }
    out
}

/// A reading as a line of the measurement `homesm`: a number in the field
/// `value`, true or false in `state`, an option in `option`.
pub fn reading(t: &Tags, f: &Field, at_ms: i64) -> String {
    let field = match f {
        Field::Number(x) => format!("value={x}"),
        Field::Bool(b) => format!("state={b}"),
        Field::Text(s) => format!("option={}", field_text(s)),
    };
    format!("homesm,{} {field} {at_ms}", tags(t))
}

/// An hour's statistics as a line of the measurement `homesm_hourly`: a
/// measurement's mean, lowest and highest, a total's sum.
pub fn hourly(t: &Tags, figures: &[(&str, f64)], at_ms: i64) -> Option<String> {
    let fields: Vec<String> = figures
        .iter()
        .filter(|(_, v)| v.is_finite())
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    (!fields.is_empty()).then(|| format!("homesm_hourly,{} {} {at_ms}", tags(t), fields.join(",")))
}

fn enc(s: &str) -> String {
    homesm_modkit::https::encode_component(s)
}

/// The request that writes lines.
pub fn write(base: &str, target: &Target, secret: &str, lines: &[String]) -> Request {
    let base = base.trim_end_matches('/');
    let body = lines.join("\n").into_bytes();
    let req = match target {
        Target::V1 { database, user } => {
            let r = Request::post(
                format!("{base}/write?db={}&precision=ms", enc(database)),
                16 * 1024,
            );
            if user.is_empty() {
                r
            } else {
                let basic = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{secret}"));
                r.header("authorization", format!("Basic {basic}"))
            }
        }
        Target::V2 { org, bucket } => Request::post(
            format!(
                "{base}/api/v2/write?org={}&bucket={}&precision=ms",
                enc(org),
                enc(bucket)
            ),
            16 * 1024,
        )
        .header("authorization", format!("Token {secret}")),
        Target::V3 { database } => Request::post(
            format!(
                "{base}/api/v3/write_lp?db={}&precision=millisecond",
                enc(database)
            ),
            16 * 1024,
        )
        .header("authorization", format!("Bearer {secret}")),
    };
    req.body("text/plain; charset=utf-8", body).accept("*/*")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn t() -> Tags {
        Tags {
            device: "d_hall".into(),
            name: "Hall climate, west".into(),
            room: Some("Living room".into()),
            part: "main".into(),
            capability: "temperature_measurement".into(),
            value: "temperature".into(),
            unit: Some("celsius".into()),
        }
    }

    #[test]
    fn lines_are_escaped() {
        assert_eq!(
            reading(&t(), &Field::Number(21.5), 1_794_312_000_000),
            "homesm,device=d_hall,name=Hall\\ climate\\,\\ west,part=main,capability=temperature_measurement,value_id=temperature,room=Living\\ room,unit=celsius value=21.5 1794312000000"
        );
        assert!(reading(&t(), &Field::Bool(true), 1).ends_with(" state=true 1"));
        assert!(
            reading(&t(), &Field::Text("say \"hi\"".into()), 1).ends_with(" option=\"say \\\"hi\\\"\" 1")
        );
        assert_eq!(
            hourly(&t(), &[("mean", 21.0), ("min", 20.0), ("max", f64::NAN)], 5).unwrap(),
            "homesm_hourly,device=d_hall,name=Hall\\ climate\\,\\ west,part=main,capability=temperature_measurement,value_id=temperature,room=Living\\ room,unit=celsius mean=21,min=20 5"
        );
    }

    #[test]
    fn each_version_writes_its_way() {
        let lines = vec!["a v=1 1".to_owned()];
        let r = write(
            "http://influx:8086/",
            &Target::V1 {
                database: "home".into(),
                user: "homesm".into(),
            },
            "pw",
            &lines,
        );
        assert_eq!(r.url, "http://influx:8086/write?db=home&precision=ms");
        assert_eq!(r.headers[0].1, "Basic aG9tZXNtOnB3");
        let r = write(
            "https://eu.influx.cloud",
            &Target::V2 {
                org: "My org".into(),
                bucket: "home".into(),
            },
            "T",
            &lines,
        );
        assert_eq!(
            r.url,
            "https://eu.influx.cloud/api/v2/write?org=My%20org&bucket=home&precision=ms"
        );
        assert_eq!(r.headers[0].1, "Token T");
        let r = write(
            "http://influx:8181",
            &Target::V3 {
                database: "home".into(),
            },
            "T",
            &lines,
        );
        assert_eq!(
            r.url,
            "http://influx:8181/api/v3/write_lp?db=home&precision=millisecond"
        );
        assert_eq!(r.headers[0].1, "Bearer T");
        assert_eq!(r.body.unwrap().1, b"a v=1 1");
    }
}
