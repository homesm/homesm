//! The OCPP central system end to end: a fake charge point speaks OCPP 1.6J
//! over a real WebSocket to the module, and this test is the core. The
//! charge point waits until it is added, takes the password HomeSM makes,
//! signs in with it, and charges a session started and stopped from HomeSM
//! with a current limit set between.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::VecDeque;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use common::{begin, command, start, stop};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const ID: &str = "CP-1";
const DEVICE: &str = "ocpp_CP-1";

/// A fake charge point.
#[derive(Debug)]
struct Cp {
    ws: WebSocketStream<TcpStream>,
    next: u64,
    /// Requests from the central system read while waiting for a result.
    inbox: VecDeque<(String, String, Value)>,
}

async fn open(port: u16, id: &str, password: Option<&[u8]>) -> Result<Cp, String> {
    let mut req = format!("ws://127.0.0.1:{port}/ocpp/{id}")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Sec-WebSocket-Protocol", "ocpp1.6".parse().unwrap());
    if let Some(pw) = password {
        let mut cred = format!("{id}:").into_bytes();
        cred.extend_from_slice(pw);
        let h = format!("Basic {}", BASE64_STANDARD.encode(cred));
        req.headers_mut().insert("Authorization", h.parse().unwrap());
    }
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|e| e.to_string())?;
    let (ws, resp) = tokio_tungstenite::client_async(req, stream)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(resp.headers()["Sec-WebSocket-Protocol"], "ocpp1.6");
    Ok(Cp {
        ws,
        next: 1,
        inbox: VecDeque::new(),
    })
}

impl Cp {
    async fn frame(&mut self) -> Value {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(15), self.ws.next())
                .await
                .expect("a frame within 15 s")
                .expect("the connection is open")
                .unwrap();
            if let Message::Text(t) = m {
                return serde_json::from_str(t.as_str()).unwrap();
            }
        }
    }

    /// Sends a call and returns its result's payload, or the error frame.
    async fn call(&mut self, action: &str, payload: Value) -> Result<Value, Value> {
        let id = format!("cp{}", self.next);
        self.next += 1;
        self.ws
            .send(Message::text(json!([2, id, action, payload]).to_string()))
            .await
            .unwrap();
        loop {
            let f = self.frame().await;
            match f[0].as_u64() {
                Some(3) if f[1] == id.as_str() => return Ok(f[2].clone()),
                Some(4) if f[1] == id.as_str() => return Err(f),
                Some(2) => self.inbox.push_back((
                    f[1].as_str().unwrap().to_owned(),
                    f[2].as_str().unwrap().to_owned(),
                    f[3].clone(),
                )),
                _ => panic!("an unexpected frame {f}"),
            }
        }
    }

    /// The next request from the central system.
    async fn request(&mut self) -> (String, String, Value) {
        if let Some(r) = self.inbox.pop_front() {
            return r;
        }
        let f = self.frame().await;
        assert_eq!(f[0], 2, "a call: {f}");
        (
            f[1].as_str().unwrap().to_owned(),
            f[2].as_str().unwrap().to_owned(),
            f[3].clone(),
        )
    }

    /// The next request, which must be `action`; answered with `answer`.
    async fn expect(&mut self, action: &str, answer: Value) -> Value {
        let (id, got, payload) = self.request().await;
        assert_eq!(got, action, "{payload}");
        self.ws
            .send(Message::text(json!([3, id, answer]).to_string()))
            .await
            .unwrap();
        payload
    }

    async fn status(&mut self, status: &str) {
        let r = self
            .call(
                "StatusNotification",
                json!({"connectorId": 1, "errorCode": "NoError", "status": status, "timestamp": "2026-11-11T10:00:00Z"}),
            )
            .await;
        assert_eq!(r, Ok(json!({})));
    }
}

fn boot() -> Value {
    json!({"chargePointVendor": "Alfen BV", "chargePointModel": "NG910", "chargePointSerialNumber": "ACE00123", "firmwareVersion": "6.4.0"})
}

#[tokio::test(flavor = "current_thread")]
async fn a_charge_point_is_added_signs_in_and_charges() {
    let dir = common::temp("ocpp");
    let port = common::free_port();
    let args = vec!["--ocpp-port".to_owned(), port.to_string()];
    let (endpoint, module) = start(&dir, args.clone());
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["networks"][0]["state"], "running", "{h}");

    // A charge point that is not added connects without a password and is
    // told to wait.
    let mut cp = open(port, ID, None).await.unwrap();
    let b = cp.call("BootNotification", boot()).await.unwrap();
    assert_eq!(b["status"], "Pending");
    assert_eq!(b["interval"], 20);
    assert!(b["currentTime"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        cp.call("Heartbeat", json!({})).await.unwrap()["currentTime"]
            .as_str()
            .map(|s| s.len()),
        Some(24)
    );
    let e = cp
        .call(
            "StartTransaction",
            json!({"connectorId": 1, "idTag": "x", "meterStart": 0, "timestamp": "2026-11-11T10:00:00Z"}),
        )
        .await
        .unwrap_err();
    assert_eq!(e[2], "SecurityError");

    // "Add a device" lists it with what it said at its boot.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    assert_eq!(s["step"]["kind"], "choice", "{s}");
    let flow = s["flow_id"].clone();
    let choices = s["step"]["choices"].as_array().unwrap();
    let c = choices
        .iter()
        .find(|c| c["id"] == DEVICE)
        .expect("the charge point is listed");
    assert_eq!(c["title"], "Alfen BV NG910");
    assert!(
        s["step"]["text"]
            .as_str()
            .unwrap()
            .contains(&format!(":{port}/ocpp/"))
    );

    // Added: it is given its password over the open connection.
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"choice": DEVICE}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "progress", "{s}");
    let cc = cp
        .expect("ChangeConfiguration", json!({"status": "Accepted"}))
        .await;
    assert_eq!(cc["key"], "AuthorizationKey");
    let password = cc["value"].as_str().unwrap().to_owned();
    assert_eq!(password.len(), 40);
    let (_, done) = core.wait("setup.updated", |p| p["flow_id"] == flow).await;
    assert_eq!(done["step"]["kind"], "done", "{done}");
    assert_eq!(done["step"]["device"], DEVICE);
    assert!(!done["step"]["text"].as_str().unwrap().contains(&password));
    let tm = cp.expect("TriggerMessage", json!({"status": "Accepted"})).await;
    assert_eq!(tm["requestedMessage"], "StatusNotification");
    core.wait("inventory.changed", |p| p["added"][0]["device"] == DEVICE)
        .await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "online"
    })
    .await;
    // Its next boot is accepted.
    let b = cp.call("BootNotification", boot()).await.unwrap();
    assert_eq!(b["status"], "Accepted");
    assert_eq!(b["interval"], 300);
    cp.status("Available").await;
    core.reading(DEVICE, "main", "state", |r| r["data"] == "available")
        .await;
    core.reading(DEVICE, "main", "plugged", |r| r["data"] == false)
        .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let dev = &inv["devices"][0];
    assert_eq!(dev["maker"], "Alfen BV");
    assert_eq!(dev["model"], "NG910");
    assert_eq!(dev["kind"], "ev_charger");
    assert_eq!(dev["versions"]["software"], "6.4.0");
    assert!(
        dev["identifiers"]
            .as_array()
            .unwrap()
            .contains(&json!({"scheme": "serial", "value": "ACE00123"}))
    );
    let file = std::fs::read_to_string(dir.join("data/passwords.json")).unwrap();
    assert!(file.contains(&password));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/passwords.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(
        !std::fs::read_to_string(dir.join("data/charging.json"))
            .unwrap()
            .contains(&password)
    );

    // From now on it signs in: without the password, or with another, it
    // is refused; with it, as text or as the bytes it stands for, it is in.
    drop(cp);
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "offline"
    })
    .await;
    assert!(open(port, ID, None).await.unwrap_err().contains("401"));
    assert!(
        open(port, ID, Some(b"0123456789"))
            .await
            .unwrap_err()
            .contains("401")
    );
    let raw: Vec<u8> = (0..20)
        .map(|i| u8::from_str_radix(&password[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    let cp = open(port, ID, Some(&raw)).await.unwrap();
    drop(cp);
    let mut cp = open(port, ID, Some(password.as_bytes())).await.unwrap();
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "online"
    })
    .await;
    cp.expect("TriggerMessage", json!({"status": "NotImplemented"}))
        .await;
    assert_eq!(
        cp.call("DataTransfer", json!({"vendorId": "com.example"}))
            .await
            .unwrap()["status"],
        "UnknownVendorId"
    );
    assert_eq!(
        cp.call("Authorize", json!({"idTag": "B4F62CEF"})).await.unwrap()["idTagInfo"]["status"],
        "Accepted"
    );
    let e = cp.call("GetCompositeSchedule", json!({})).await.unwrap_err();
    assert_eq!(e[2], "NotImplemented");
    let e = cp
        .call("MeterValues", json!({"connectorId": "one"}))
        .await
        .unwrap_err();
    assert_eq!(e[2], "FormationViolation");

    // A car is plugged in; HomeSM starts the session.
    cp.status("Preparing").await;
    core.reading(DEVICE, "main", "plugged", |r| r["data"] == true)
        .await;
    core.ok(
        "command",
        command("op_1", DEVICE, "main", "ev_charger", "start", json!({})),
    )
    .await;
    let rs = cp
        .expect("RemoteStartTransaction", json!({"status": "Accepted"}))
        .await;
    assert_eq!(rs, json!({"connectorId": 1, "idTag": "homesm"}));
    let st = cp
        .call("StartTransaction", json!({"connectorId": 1, "idTag": "homesm", "meterStart": 1000, "timestamp": "2026-11-11T10:00:00Z"}))
        .await
        .unwrap();
    assert_eq!(st["idTagInfo"]["status"], "Accepted");
    let tx = st["transactionId"].as_i64().unwrap();
    let op = core.outcome("op_1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(
        op["evidence"]
            .as_str()
            .unwrap()
            .contains(&format!("session {tx}"))
    );
    cp.status("Charging").await;
    core.reading(DEVICE, "main", "state", |r| r["data"] == "charging")
        .await;
    let mv = json!({"connectorId": 1, "transactionId": tx, "meterValue": [{"timestamp": "2026-11-11T10:05:00Z", "sampledValue": [
        {"value": "11040", "measurand": "Power.Active.Import", "unit": "W"},
        {"value": "2.5", "measurand": "Energy.Active.Import.Register", "unit": "kWh"}
    ]}]});
    assert_eq!(cp.call("MeterValues", mv).await, Ok(json!({})));
    core.reading(DEVICE, "main", "power", |r| r["data"] == 11040.0)
        .await;
    core.reading(DEVICE, "main", "energy", |r| r["data"] == 2500.0)
        .await;
    core.reading(DEVICE, "main", "session_energy", |r| r["data"] == 1500.0)
        .await;

    // A current limit, as the connector's default charging profile.
    core.ok(
        "command",
        command(
            "op_2",
            DEVICE,
            "main",
            "ev_charger",
            "set_current_limit",
            json!({"current_limit": 10}),
        ),
    )
    .await;
    let sp = cp
        .expect("SetChargingProfile", json!({"status": "Accepted"}))
        .await;
    assert_eq!(sp["connectorId"], 1);
    let prof = &sp["csChargingProfiles"];
    assert_eq!(prof["chargingProfilePurpose"], "TxDefaultProfile");
    assert_eq!(prof["chargingSchedule"]["chargingRateUnit"], "A");
    assert_eq!(
        prof["chargingSchedule"]["chargingSchedulePeriod"][0]["limit"],
        10.0
    );
    let r = core
        .reading(DEVICE, "main", "current_limit", |r| r["data"] == 10.0)
        .await;
    assert_eq!(r["cause"]["id"], "p_owner");
    assert_eq!(core.outcome("op_2").await["state"], "confirmed");

    // Refused before anything is sent.
    let e = core
        .call(
            "command",
            command(
                "op_3",
                DEVICE,
                "main",
                "ev_charger",
                "set_current_limit",
                json!({"current_limit": 40}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call(
            "command",
            command(
                "op_4",
                DEVICE,
                "main",
                "ev_charger",
                "set_mode",
                json!({"mode": "pv"}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // HomeSM stops the session.
    core.ok(
        "command",
        command("op_5", DEVICE, "main", "ev_charger", "stop", json!({})),
    )
    .await;
    let rs = cp
        .expect("RemoteStopTransaction", json!({"status": "Accepted"}))
        .await;
    assert_eq!(rs, json!({"transactionId": tx}));
    let sp = cp
        .call(
            "StopTransaction",
            json!({"transactionId": tx, "meterStop": 9000, "timestamp": "2026-11-11T11:00:00Z", "reason": "Remote"}),
        )
        .await
        .unwrap();
    assert_eq!(sp["idTagInfo"]["status"], "Accepted");
    assert_eq!(core.outcome("op_5").await["state"], "confirmed");
    core.reading(DEVICE, "main", "session_energy", |r| r["data"] == 8000.0)
        .await;
    core.reading(DEVICE, "main", "power", |r| r["data"] == 0.0).await;
    cp.status("Finishing").await;
    core.reading(DEVICE, "main", "state", |r| r["data"] == "finishing")
        .await;

    // Out of service and back, and a restart.
    core.ok(
        "command",
        command("op_6", DEVICE, "main", "ev_charger", "disable", json!({})),
    )
    .await;
    let ca = cp
        .expect("ChangeAvailability", json!({"status": "Accepted"}))
        .await;
    assert_eq!(ca, json!({"connectorId": 1, "type": "Inoperative"}));
    cp.status("Unavailable").await;
    assert_eq!(core.outcome("op_6").await["state"], "confirmed");
    core.ok(
        "command",
        command("op_7", DEVICE, "main", "restart", "restart", json!({})),
    )
    .await;
    assert_eq!(
        cp.expect("Reset", json!({"status": "Accepted"})).await,
        json!({"type": "Soft"})
    );
    assert_eq!(
        cp.call("BootNotification", boot()).await.unwrap()["status"],
        "Accepted"
    );
    let op = core.outcome("op_7").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    // A request the charger refuses fails.
    core.ok(
        "command",
        command("op_8", DEVICE, "main", "ev_charger", "start", json!({})),
    )
    .await;
    cp.expect("RemoteStartTransaction", json!({"status": "Rejected"}))
        .await;
    assert_eq!(core.outcome("op_8").await["state"], "failed");

    stop(core, module).await;
    drop(cp);

    // Started again: the charger is there before it connects, and back
    // online once it signs in.
    let (endpoint, module) = start(&dir, args);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"][0]["device"], DEVICE);
    let mut cp = open(port, ID, Some(password.as_bytes())).await.unwrap();
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "online"
    })
    .await;
    cp.expect("TriggerMessage", json!({"status": "Accepted"})).await;
    cp.status("Available").await;
    core.reading(DEVICE, "main", "state", |r| r["data"] == "available")
        .await;

    // Removed: its password goes, and it waits to be added again.
    core.ok("device.remove", json!({"device": DEVICE})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == DEVICE)
        .await;
    assert!(
        !std::fs::read_to_string(dir.join("data/passwords.json"))
            .unwrap()
            .contains(&password)
    );
    let mut cp = open(port, ID, None).await.unwrap();
    assert_eq!(
        cp.call("BootNotification", boot()).await.unwrap()["status"],
        "Pending"
    );
    let b = core
        .ok("backup", json!({"folder": dir.join("backup").to_string_lossy()}))
        .await;
    assert!(
        b["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "charging.json")
    );
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn handshakes_are_checked() {
    let dir = common::temp("ocpp-hs");
    let port = common::free_port();
    let (endpoint, module) = start(&dir, vec!["--ocpp-port".into(), port.to_string()]);
    let (core, _) = begin(&endpoint).await;
    // Another address, another subprotocol.
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let e = tokio_tungstenite::client_async(format!("ws://127.0.0.1:{port}/other/CP"), stream)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("404"), "{e}");
    let mut req = format!("ws://127.0.0.1:{port}/ocpp/CP")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Sec-WebSocket-Protocol", "ocpp2.0.1".parse().unwrap());
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let e = tokio_tungstenite::client_async(req, stream).await.unwrap_err();
    assert!(e.to_string().contains("400"), "{e}");
    // A frame that is not OCPP-J is answered where it can be.
    let mut cp = open(port, "CP-9", None).await.unwrap();
    cp.ws
        .send(Message::text("[2,\"x1\",\"Heartbeat\"]"))
        .await
        .unwrap();
    let f = cp.frame().await;
    assert_eq!(
        f,
        json!([4, "x1", "FormationViolation", "This frame cannot be read.", {}])
    );
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
