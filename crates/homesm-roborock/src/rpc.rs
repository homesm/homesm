//! The requests inside the robots' messages, and their answers and pushes.
//!
//! A request's payload is `{"dps": {"101": "<request>"}, "t": <seconds>}`,
//! the request itself JSON as text: `{"id", "method", "params"}`. The answer
//! comes as `{"dps": {"102": "<answer>"}}`, `{"id", "result"}` or `{"id",
//! "error"}`. A robot also pushes changes by themselves as data points of
//! their own numbers (`{"dps": {"121": 8, "122": 100}}`).

use serde_json::{Value as Json, json};

/// The data points a robot pushes.
pub mod dps {
    pub const ERROR_CODE: u32 = 120;
    pub const STATE: u32 = 121;
    pub const BATTERY: u32 = 122;
    pub const FAN_POWER: u32 = 123;
    pub const WATER_BOX_MODE: u32 = 124;
    pub const MAIN_BRUSH_WORK_TIME: u32 = 125;
    pub const SIDE_BRUSH_WORK_TIME: u32 = 126;
    pub const FILTER_WORK_TIME: u32 = 127;
}

/// A request's payload.
pub fn request(id: u32, method: &str, params: &Json, ts: u32) -> Vec<u8> {
    let inner = json!({"id": id, "method": method, "params": params}).to_string();
    json!({"dps": {"101": inner}, "t": ts}).to_string().into_bytes()
}

/// What a robot sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    /// The answer to a request: its result, or the robot's error in words.
    Answer { id: u32, result: Result<Json, String> },
    /// Changes the robot pushed, by data point.
    Push(Vec<(u32, Json)>),
}

/// Reads a payload; none for one this module does not read.
pub fn read(payload: &[u8]) -> Option<Inbound> {
    let v: Json = serde_json::from_slice(payload).ok()?;
    let dps = v.get("dps")?.as_object()?;
    if let Some(a) = dps.get("102") {
        let a: Json = match a {
            Json::String(s) => serde_json::from_str(s).ok()?,
            other => other.clone(),
        };
        let id = a.get("id")?.as_u64()? as u32;
        let result = match a.get("error") {
            Some(e) => Err(e
                .get("message")
                .and_then(Json::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| e.to_string())),
            None => Ok(a.get("result").cloned().unwrap_or(Json::Null)),
        };
        return Some(Inbound::Answer { id, result });
    }
    let push: Vec<(u32, Json)> = dps
        .iter()
        .filter_map(|(k, v)| {
            k.parse::<u32>()
                .ok()
                .filter(|c| (120..=135).contains(c))
                .map(|c| (c, v.clone()))
        })
        .collect();
    (!push.is_empty()).then_some(Inbound::Push(push))
}

/// Whether a result says the command was done: `["ok"]`, `"ok"`, or a list
/// of results with `ok` first.
pub fn is_ok(result: &Json) -> bool {
    match result {
        Json::String(s) => s == "ok",
        Json::Array(a) => a.first().and_then(Json::as_str) == Some("ok"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn requests_and_answers() {
        let r = request(12345, "get_status", &json!([]), 1_800_000_000);
        assert_eq!(
            String::from_utf8(r).unwrap(),
            r#"{"dps":{"101":"{\"id\":12345,\"method\":\"get_status\",\"params\":[]}"},"t":1800000000}"#
        );
        let a = br#"{"t":1,"dps":{"102":"{\"id\":12345,\"result\":[{\"state\":8,\"battery\":100}]}"}}"#;
        assert_eq!(
            read(a),
            Some(Inbound::Answer {
                id: 12345,
                result: Ok(json!([{"state": 8, "battery": 100}]))
            })
        );
        let e = br#"{"dps":{"102":"{\"id\":7,\"error\":{\"code\":-10007,\"message\":\"invalid status\"}}"}}"#;
        assert_eq!(
            read(e),
            Some(Inbound::Answer {
                id: 7,
                result: Err("invalid status".into())
            })
        );
        assert_eq!(
            read(br#"{"dps":{"121":5,"122":88,"999":1}}"#),
            Some(Inbound::Push(vec![(121, json!(5)), (122, json!(88))]))
        );
        assert_eq!(read(b"not json"), None);
        assert!(is_ok(&json!(["ok"])) && is_ok(&json!("ok")) && !is_ok(&json!([0])));
    }
}
