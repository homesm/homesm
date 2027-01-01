//! OCPP 1.6J as this central system speaks it: the three kinds of frame
//! (a call, its result, its error), the messages a charge point sends and
//! their answers, the requests HomeSM sends, and what a connector's status
//! and its meter values mean for the catalogue's `ev_charger`.

use serde::Deserialize;
use serde_json::{Value, json};

/// The WebSocket subprotocol of OCPP 1.6J.
pub const SUBPROTOCOL: &str = "ocpp1.6";
/// A message's unique id, at most (OCPP-J: 36 characters).
pub const MAX_ID: usize = 36;
/// The id tag HomeSM starts a session with.
pub const ID_TAG: &str = "homesm";
/// How long a charge point waits between heartbeats, as HomeSM tells it.
pub const HEARTBEAT_S: u32 = 300;
/// How long a charge point that is not added yet waits before it boots
/// again.
pub const WAITING_S: u32 = 20;

/// The errors of a CALLERROR (OCPP-J 1.6, 4.2.3).
pub mod error {
    pub const NOT_IMPLEMENTED: &str = "NotImplemented";
    pub const SECURITY: &str = "SecurityError";
    pub const FORMATION: &str = "FormationViolation";
}

/// One frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// `[2, id, action, payload]`
    Call {
        id: String,
        action: String,
        payload: Value,
    },
    /// `[3, id, payload]`
    Result { id: String, payload: Value },
    /// `[4, id, code, description, details]`
    Error {
        id: String,
        code: String,
        description: String,
    },
}

/// Reads a frame. A frame that cannot be read gives the id it carried,
/// when it is a call whose id could be read, so that it can be answered
/// with an error; anything else is dropped.
pub fn parse(text: &str) -> Result<Frame, Option<String>> {
    let v: Value = serde_json::from_str(text).map_err(|_| None)?;
    let a = v.as_array().ok_or(None)?;
    let kind = a.first().and_then(Value::as_u64).ok_or(None)?;
    let id = a
        .get(1)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= MAX_ID)
        .map(str::to_owned)
        .ok_or(None)?;
    match kind {
        2 => {
            let (Some(action), Some(payload)) = (a.get(2).and_then(Value::as_str), a.get(3)) else {
                return Err(Some(id));
            };
            if a.len() != 4 || !payload.is_object() || action.is_empty() || action.len() > 64 {
                return Err(Some(id));
            }
            Ok(Frame::Call {
                id,
                action: action.to_owned(),
                payload: payload.clone(),
            })
        }
        3 => match a.get(2) {
            Some(p) if a.len() == 3 => Ok(Frame::Result {
                id,
                payload: p.clone(),
            }),
            _ => Err(None),
        },
        4 => {
            let code = a.get(2).and_then(Value::as_str).ok_or(None)?;
            let description = a.get(3).and_then(Value::as_str).unwrap_or_default();
            Ok(Frame::Error {
                id,
                code: cut(code, 64),
                description: cut(description, 255),
            })
        }
        _ => Err(None),
    }
}

/// A call frame.
pub fn call(id: &str, action: &str, payload: &Value) -> String {
    json!([2, id, action, payload]).to_string()
}

/// A result frame.
pub fn result(id: &str, payload: &Value) -> String {
    json!([3, id, payload]).to_string()
}

/// An error frame.
pub fn error(id: &str, code: &str, description: &str) -> String {
    json!([4, id, code, description, {}]).to_string()
}

/// A text cut to `max` characters.
pub fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

// ------------------------------------------------------------ from a charge point

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootNotification {
    pub charge_point_vendor: String,
    pub charge_point_model: String,
    #[serde(default)]
    pub charge_point_serial_number: Option<String>,
    #[serde(default)]
    pub charge_box_serial_number: Option<String>,
    #[serde(default)]
    pub firmware_version: Option<String>,
}

impl BootNotification {
    /// Its serial number: the charge point's, else the charge box's.
    pub fn serial(&self) -> Option<String> {
        self.charge_point_serial_number
            .as_deref()
            .or(self.charge_box_serial_number.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| cut(s, 25))
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusNotification {
    pub connector_id: u32,
    pub error_code: String,
    pub status: String,
    #[serde(default)]
    pub info: Option<String>,
    #[serde(default)]
    pub vendor_error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SampledValue {
    pub value: String,
    #[serde(default)]
    pub measurand: Option<String>,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeterValue {
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub sampled_value: Vec<SampledValue>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeterValues {
    pub connector_id: u32,
    #[serde(default)]
    pub transaction_id: Option<i64>,
    #[serde(default)]
    pub meter_value: Vec<MeterValue>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartTransaction {
    pub connector_id: u32,
    pub id_tag: String,
    pub meter_start: i64,
    #[serde(default)]
    pub timestamp: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopTransaction {
    pub transaction_id: i64,
    pub meter_stop: i64,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub transaction_data: Option<Vec<MeterValue>>,
}

/// Reads a call's payload as the message it is.
pub fn payload<T: for<'de> Deserialize<'de>>(v: &Value) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| e.to_string())
}

/// A connector's status as the catalogue's state.
pub fn state(status: &str) -> Option<&'static str> {
    Some(match status {
        "Available" => "available",
        "Preparing" => "preparing",
        "Charging" => "charging",
        "SuspendedEV" => "suspended_by_car",
        "SuspendedEVSE" => "suspended_by_charger",
        "Finishing" => "finishing",
        "Reserved" => "reserved",
        "Unavailable" => "unavailable",
        "Faulted" => "faulted",
        _ => return None,
    })
}

/// Whether a car is plugged in, where a status tells it.
pub fn plugged(status: &str) -> Option<bool> {
    match status {
        "Available" => Some(false),
        "Preparing" | "Charging" | "SuspendedEV" | "SuspendedEVSE" | "Finishing" => Some(true),
        _ => None,
    }
}

/// What a set of meter values says, in the catalogue's units.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Meter {
    /// W.
    pub power: Option<f64>,
    /// The meter's register, Wh.
    pub energy: Option<f64>,
}

fn number(s: &SampledValue) -> Option<f64> {
    if s.format.as_deref() == Some("SignedData") {
        return None;
    }
    let n: f64 = s.value.trim().parse().ok()?;
    n.is_finite().then_some(n)
}

/// A sample in W or Wh, from its unit (`W`, `kW`, `Wh`, `kWh`; Wh when
/// left out, as OCPP says).
fn scaled(s: &SampledValue, n: f64, default_unit: &str) -> Option<f64> {
    match s.unit.as_deref().unwrap_or(default_unit) {
        "W" | "Wh" => Some(n),
        "kW" | "kWh" => Some(n * 1000.0),
        _ => None,
    }
}

/// The power and the energy register of the latest meter value: a total
/// without a phase where the charger gives one, else the sum of its phases.
pub fn meter(values: &[MeterValue]) -> Meter {
    let mut out = Meter::default();
    for mv in values {
        let mut power = (None, 0.0, false);
        let mut energy = (None, 0.0, false);
        for s in &mv.sampled_value {
            let measurand = s.measurand.as_deref().unwrap_or("Energy.Active.Import.Register");
            let Some(n) = number(s) else { continue };
            let (slot, unit) = match measurand {
                "Power.Active.Import" => (&mut power, "W"),
                "Energy.Active.Import.Register" => (&mut energy, "Wh"),
                _ => continue,
            };
            let Some(v) = scaled(s, n, unit) else { continue };
            match s.phase.as_deref() {
                None => slot.0 = Some(v),
                Some("L1" | "L2" | "L3" | "L1-N" | "L2-N" | "L3-N") => {
                    slot.1 += v;
                    slot.2 = true;
                }
                Some(_) => {}
            }
        }
        let pick = |(total, sum, phased): (Option<f64>, f64, bool)| total.or(phased.then_some(sum));
        if let Some(p) = pick(power) {
            out.power = Some(p.max(0.0));
        }
        if let Some(e) = pick(energy) {
            out.energy = Some(e.max(0.0));
        }
    }
    out
}

// ------------------------------------------------------------ answers

pub fn boot_conf(accepted: bool, now_ms: i64) -> Value {
    json!({
        "status": if accepted { "Accepted" } else { "Pending" },
        "currentTime": homesm_base::time::format_rfc3339(now_ms),
        "interval": if accepted { HEARTBEAT_S } else { WAITING_S },
    })
}

pub fn heartbeat_conf(now_ms: i64) -> Value {
    json!({"currentTime": homesm_base::time::format_rfc3339(now_ms)})
}

pub fn accepted_tag() -> Value {
    json!({"status": "Accepted"})
}

pub fn start_conf(transaction: i64) -> Value {
    json!({"idTagInfo": accepted_tag(), "transactionId": transaction})
}

/// DataTransfer: no vendor's extension is known here.
pub fn data_transfer_conf() -> Value {
    json!({"status": "UnknownVendorId"})
}

// ------------------------------------------------------------ requests to a charge point

pub fn remote_start(connector: u32) -> Value {
    json!({"connectorId": connector, "idTag": ID_TAG})
}

pub fn remote_stop(transaction: i64) -> Value {
    json!({"transactionId": transaction})
}

/// A default profile for every session on the connector: at most `amperes`
/// per phase from the session's start, for as long as it lasts. The
/// profile's id is the connector's, so that a new limit replaces the last.
pub fn current_limit(connector: u32, amperes: f64) -> Value {
    json!({
        "connectorId": connector,
        "csChargingProfiles": {
            "chargingProfileId": connector,
            "stackLevel": 0,
            "chargingProfilePurpose": "TxDefaultProfile",
            "chargingProfileKind": "Relative",
            "chargingSchedule": {
                "chargingRateUnit": "A",
                "chargingSchedulePeriod": [{"startPeriod": 0, "limit": (amperes * 10.0).round() / 10.0}]
            }
        }
    })
}

pub fn change_availability(connector: u32, operative: bool) -> Value {
    json!({"connectorId": connector, "type": if operative { "Operative" } else { "Inoperative" }})
}

pub fn reset() -> Value {
    json!({"type": "Soft"})
}

pub fn change_configuration(key: &str, value: &str) -> Value {
    json!({"key": key, "value": value})
}

/// The status a request's result carries: `Accepted`, `Rejected` …
pub fn status_of(payload: &Value) -> &str {
    payload["status"].as_str().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// The examples of OCPP-J 1.6, 4.2.1 and 4.2.2: a BootNotification and
    /// its result.
    #[test]
    fn the_specifications_frames_are_read() {
        let call = r#"[2,"19223201","BootNotification",{"chargePointVendor": "VendorX", "chargePointModel": "SingleSocketCharger"}]"#;
        let Frame::Call { id, action, payload } = parse(call).unwrap() else {
            panic!("a call");
        };
        assert_eq!((id.as_str(), action.as_str()), ("19223201", "BootNotification"));
        let boot: BootNotification = super::payload(&payload).unwrap();
        assert_eq!(boot.charge_point_vendor, "VendorX");
        assert_eq!(boot.charge_point_model, "SingleSocketCharger");
        assert_eq!(boot.serial(), None);

        let res = r#"[3,"19223201",{"status":"Accepted","currentTime":"2013-02-01T20:53:32.486Z","heartbeatInterval":300}]"#;
        assert_eq!(
            parse(res).unwrap(),
            Frame::Result {
                id: "19223201".into(),
                payload: json!({"status": "Accepted", "currentTime": "2013-02-01T20:53:32.486Z", "heartbeatInterval": 300})
            }
        );
        let err = r#"[4,"162376037","NotSupported","SetDisplayMessageRequest not implemented",{}]"#;
        assert_eq!(
            parse(err).unwrap(),
            Frame::Error {
                id: "162376037".into(),
                code: "NotSupported".into(),
                description: "SetDisplayMessageRequest not implemented".into()
            }
        );
    }

    #[test]
    fn broken_frames_give_the_id_to_answer() {
        assert_eq!(parse("not json"), Err(None));
        assert_eq!(parse("[9,\"a\"]"), Err(None));
        assert_eq!(parse("[2,\"a\",\"Heartbeat\"]"), Err(Some("a".into())));
        assert_eq!(parse("[2,\"a\",\"Heartbeat\",[]]"), Err(Some("a".into())));
        assert_eq!(
            parse(&format!("[2,\"{}\",\"Heartbeat\",{{}}]", "x".repeat(37))),
            Err(None)
        );
        assert!(matches!(
            parse("[2,\"a\",\"Heartbeat\",{}]"),
            Ok(Frame::Call { .. })
        ));
    }

    #[test]
    fn frames_are_built() {
        assert_eq!(call("7", "Reset", &reset()), r#"[2,"7","Reset",{"type":"Soft"}]"#);
        assert_eq!(result("7", &json!({})), r#"[3,"7",{}]"#);
        assert_eq!(
            error("7", error::NOT_IMPLEMENTED, "no"),
            r#"[4,"7","NotImplemented","no",{}]"#
        );
        let b = boot_conf(true, 1_359_751_412_486);
        assert_eq!(b["status"], "Accepted");
        assert_eq!(b["currentTime"], "2013-02-01T20:43:32.486Z");
        assert_eq!(b["interval"], HEARTBEAT_S);
        assert_eq!(boot_conf(false, 0)["status"], "Pending");
        assert_eq!(
            start_conf(12),
            json!({"idTagInfo": {"status": "Accepted"}, "transactionId": 12})
        );
        assert_eq!(data_transfer_conf()["status"], "UnknownVendorId");
    }

    #[test]
    fn requests_are_built_as_ocpp_defines_them() {
        assert_eq!(remote_start(1), json!({"connectorId": 1, "idTag": "homesm"}));
        assert_eq!(remote_stop(5), json!({"transactionId": 5}));
        let p = current_limit(2, 13.04);
        assert_eq!(p["connectorId"], 2);
        let cp = &p["csChargingProfiles"];
        assert_eq!(cp["chargingProfilePurpose"], "TxDefaultProfile");
        assert_eq!(cp["chargingProfileKind"], "Relative");
        assert_eq!(cp["chargingSchedule"]["chargingRateUnit"], "A");
        assert_eq!(cp["chargingSchedule"]["chargingSchedulePeriod"][0]["limit"], 13.0);
        assert_eq!(change_availability(1, false)["type"], "Inoperative");
        assert_eq!(
            change_configuration("AuthorizationKey", "ab"),
            json!({"key": "AuthorizationKey", "value": "ab"})
        );
    }

    #[test]
    fn statuses_map_to_states() {
        for (s, st, p) in [
            ("Available", "available", Some(false)),
            ("Preparing", "preparing", Some(true)),
            ("Charging", "charging", Some(true)),
            ("SuspendedEV", "suspended_by_car", Some(true)),
            ("SuspendedEVSE", "suspended_by_charger", Some(true)),
            ("Finishing", "finishing", Some(true)),
            ("Reserved", "reserved", None),
            ("Unavailable", "unavailable", None),
            ("Faulted", "faulted", None),
        ] {
            assert_eq!(state(s), Some(st), "{s}");
            assert_eq!(plugged(s), p, "{s}");
        }
        assert_eq!(state("Occupied"), None);
        let st: StatusNotification =
            payload(&json!({"connectorId": 1, "errorCode": "NoError", "status": "Charging", "timestamp": "2026-11-11T10:00:00Z"}))
                .unwrap();
        assert_eq!(st.status, "Charging");
    }

    #[test]
    fn meter_values_give_power_and_energy() {
        // A total in kW and a register in kWh, as some chargers send them.
        let mv: MeterValues = payload(&json!({
            "connectorId": 1, "transactionId": 7,
            "meterValue": [{"timestamp": "2026-11-11T10:00:00Z", "sampledValue": [
                {"value": "11.04", "measurand": "Power.Active.Import", "unit": "kW"},
                {"value": "1523.5", "measurand": "Energy.Active.Import.Register", "unit": "kWh"},
                {"value": "16", "measurand": "Current.Import", "phase": "L1", "unit": "A"}
            ]}]
        }))
        .unwrap();
        let m = meter(&mv.meter_value);
        assert_eq!(m.power, Some(11040.0));
        assert_eq!(m.energy, Some(1_523_500.0));
        // Phases summed, no measurand meaning the register in Wh.
        let mv: MeterValues = payload(&json!({
            "connectorId": 1,
            "meterValue": [
                {"timestamp": "2026-11-11T10:00:00Z", "sampledValue": [{"value": "100"}]},
                {"timestamp": "2026-11-11T10:01:00Z", "sampledValue": [
                    {"value": "200"},
                    {"value": "3680", "measurand": "Power.Active.Import", "phase": "L1"},
                    {"value": "3700", "measurand": "Power.Active.Import", "phase": "L2"},
                    {"value": "3660", "measurand": "Power.Active.Import", "phase": "L3"},
                    {"value": "x", "measurand": "Power.Active.Import"}
                ]}
            ]
        }))
        .unwrap();
        let m = meter(&mv.meter_value);
        assert_eq!(m.power, Some(11040.0));
        assert_eq!(m.energy, Some(200.0));
        assert_eq!(meter(&[]), Meter::default());
    }

    #[test]
    fn transactions_are_read() {
        let s: StartTransaction = payload(&json!({
            "connectorId": 1, "idTag": "B4F62CEF", "meterStart": 1000, "timestamp": "2026-11-11T10:00:00Z"
        }))
        .unwrap();
        assert_eq!((s.connector_id, s.meter_start), (1, 1000));
        let e: StopTransaction = payload(&json!({
            "transactionId": 3, "meterStop": 8200, "timestamp": "2026-11-11T11:00:00Z", "reason": "Remote"
        }))
        .unwrap();
        assert_eq!((e.transaction_id, e.meter_stop), (3, 8200));
        assert!(payload::<StartTransaction>(&json!({"connectorId": 1})).is_err());
    }
}
