//! The LG ThinQ module end to end, against fakes on this machine written
//! from LG's published ThinQ Connect API: its device list, profiles and
//! states (Home Assistant's recorded answers, Apache-2.0), its client
//! registration and certificate, its subscriptions and commands, over plain
//! HTTP; and its push service, an MQTT 3.1.1 broker over plain TCP. This
//! test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_mqtt::{ConnAck, Packet, Properties, Publish, QoS, SubAck, Version, decode, encode, frame_len};
use homesm_oauth::testing::{Answer, Core, Fake, Seen, args, reading, temp};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const WASHER: &str = "MW2-0B530EFD-1ADF-4F54-A2C3-46C37F94C689";
const AC: &str = "MW2-2E247F93-B570-46A6-B827-920E9E10F966";
const DEHUM: &str = "MW2-77AA11BB-DEHU-4F54-A2C3-0000000000AA";
const PURIFIER: &str = "MW2-WATER-PURIFIER-0001";
const TOKEN: &str = "thinqpat_0123456789abcdef";
const TOPIC: &str = "app/clients/homesm/push";

// ------------------------------------------------------------ the broker

#[derive(Default)]
struct BrokerState {
    clients: Vec<String>,
    topics: Vec<String>,
    acks: usize,
    to: Vec<mpsc::UnboundedSender<Vec<u8>>>,
}

struct Broker {
    state: Arc<Mutex<BrokerState>>,
    port: u16,
}

impl Broker {
    async fn start() -> Broker {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(BrokerState::default()));
        let s = state.clone();
        tokio::spawn(async move {
            while let Ok((c, _)) = l.accept().await {
                tokio::spawn(client(c, s.clone()));
            }
        });
        Broker { state, port }
    }
    fn publish(&self, payload: Value) {
        for c in &self.state.lock().unwrap().to {
            let _ = c.send(payload.to_string().into_bytes());
        }
    }
    fn connects(&self) -> usize {
        self.state.lock().unwrap().clients.len()
    }
}

async fn client(mut c: TcpStream, st: Arc<Mutex<BrokerState>>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let mut buf: Vec<u8> = Vec::new();
    let mut pkid = 0u16;
    loop {
        let mut chunk = [0u8; 4096];
        tokio::select! {
            r = c.read(&mut chunk) => {
                let n = match r { Ok(0) | Err(_) => return, Ok(n) => n };
                buf.extend_from_slice(&chunk[..n]);
                loop {
                    let n = match frame_len(&buf, 1 << 20) {
                        Ok(Some(n)) if n <= buf.len() => n,
                        _ => break,
                    };
                    // CONNECT is read without a version; the rest as 3.1.1.
                    let version = if buf[0] >> 4 == 1 { None } else { Some(Version::V311) };
                    let mut out = Vec::new();
                    match decode(&buf[..n], version).unwrap() {
                        Packet::Connect(cn) => {
                            assert!(!cn.clean_start, "a session LG keeps");
                            st.lock().unwrap().clients.push(cn.client_id.to_owned());
                            let ack = ConnAck { session_present: false, code: 0, properties: Properties::default() };
                            encode(&Packet::ConnAck(ack), Version::V311, &mut out).unwrap();
                        }
                        Packet::Subscribe(s) => {
                            // Granted at QoS 1.
                            let codes = vec![1u8; s.filters.len()];
                            for f in &s.filters {
                                assert_eq!(f.options.qos, QoS::AtLeastOnce);
                                st.lock().unwrap().topics.push(f.filter.to_owned());
                            }
                            st.lock().unwrap().to.push(tx.clone());
                            let ack = SubAck { packet_id: s.packet_id, properties: Properties::default(), codes: &codes };
                            encode(&Packet::SubAck(ack), Version::V311, &mut out).unwrap();
                        }
                        Packet::PubAck(_) => st.lock().unwrap().acks += 1,
                        Packet::PingReq => encode(&Packet::PingResp, Version::V311, &mut out).unwrap(),
                        Packet::Disconnect(_) => return,
                        _ => {}
                    }
                    buf.drain(..n);
                    if !out.is_empty() && c.write_all(&out).await.is_err() {
                        return;
                    }
                }
            }
            m = rx.recv() => {
                let Some(payload) = m else { return };
                pkid = pkid.wrapping_add(1).max(1);
                let p = Publish {
                    dup: false,
                    qos: QoS::AtLeastOnce,
                    retain: false,
                    topic: TOPIC,
                    packet_id: pkid,
                    properties: Properties::default(),
                    payload: &payload,
                };
                let mut out = Vec::new();
                encode(&Packet::Publish(p), Version::V311, &mut out).unwrap();
                if c.write_all(&out).await.is_err() {
                    return;
                }
            }
        }
    }
}

// ------------------------------------------------------------ LG's API

#[derive(Default)]
struct St {
    broker: String,
    refuse_token: bool,
    unregistered: Vec<String>,
    /// Status reports the API's control makes the broker push.
    to_push: Vec<Value>,
}

fn ok(v: Value) -> Answer {
    Answer::json(
        200,
        json!({"messageId": "m", "timestamp": "2026-11-10T10:00:00Z", "response": v}),
    )
}
fn lg_error(status: u16, code: &str, message: &str) -> Answer {
    Answer::json(
        status,
        json!({"messageId": "m", "timestamp": "t", "error": {"code": code, "message": message}}),
    )
}

fn washer_profile() -> Value {
    json!({
        "notification": {"push": ["WASHING_IS_COMPLETE", "ERROR_DURING_WASHING"]},
        "property": [{
            "cycle": {"cycleCount": {"mode": ["r"], "type": "number"}},
            "detergent": {"detergentSetting": "NORMAL"},
            "location": {"locationName": "MAIN"},
            "operation": {"washerOperationMode": {"mode": ["w"], "type": "enum", "value": {"w": ["START", "STOP", "POWER_OFF", "POWER_ON"]}}},
            "remoteControlEnable": {"remoteControlEnabled": {"mode": ["r"], "type": "boolean", "value": {"r": [false, true]}}},
            "runState": {"currentState": {"mode": ["r"], "type": "enum", "value": {"r": ["DISPENSING", "END", "RUNNING", "PAUSE", "DETECTING", "INITIAL", "RINSING", "POWER_OFF", "RESERVED", "ERROR", "SPINNING"]}}},
            "timer": {
                "remainHour": {"mode": ["r"], "type": "range", "value": {"r": {"max": 30, "min": 0, "step": 1}}},
                "remainMinute": {"mode": ["r"], "type": "range", "value": {"r": {"max": 59, "min": 0, "step": 1}}}
            }
        }]
    })
}

fn ac_profile() -> Value {
    json!({
        "notification": {"push": ["WATER_IS_FULL"]},
        "property": {
            "airConJobMode": {"currentJobMode": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["AIR_CLEAN", "COOL", "AIR_DRY"], "w": ["AIR_CLEAN", "COOL", "AIR_DRY"]}}},
            "airFlow": {"windStrength": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["LOW", "MID", "HIGH", "AUTO"], "w": ["LOW", "MID", "HIGH", "AUTO"]}}},
            "operation": {"airConOperationMode": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["POWER_ON", "POWER_OFF"], "w": ["POWER_ON", "POWER_OFF"]}}},
            "temperature": {
                "currentTemperature": {"mode": ["r"], "type": "number"},
                "targetTemperature": {"mode": ["r", "w"], "type": "range", "value": {"r": {"max": 30, "min": 18, "step": 1}, "w": {"max": 30, "min": 18, "step": 1}}},
                "unit": {"mode": ["r"], "type": "enum", "value": {"r": ["C", "F"]}}
            }
        }
    })
}

fn dehum_profile() -> Value {
    json!({
        "notification": {"push": ["WATER_IS_FULL"]},
        "property": {
            "airFlow": {"windStrengthLevel": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["LOW", "HIGH"], "w": ["LOW", "HIGH"]}}},
            "operation": {"dehumidifierOperationMode": {"mode": ["r", "w"], "type": "enum", "value": {"r": ["POWER_ON", "POWER_OFF"], "w": ["POWER_ON", "POWER_OFF"]}}},
            "humidity": {"currentHumidity": {"mode": ["r"], "type": "range", "value": {"r": {"max": 100, "min": 0, "step": 1}}}}
        }
    })
}

fn handle(st: &Arc<Mutex<St>>, r: &Seen) -> Answer {
    let mut s = st.lock().unwrap();
    if s.refuse_token || r.bearer() != Some(TOKEN) {
        return lg_error(401, "1103", "Invalid token");
    }
    assert_eq!(
        r.header("x-api-key"),
        Some("v6GFvkweNo7DK7yD3ylIZ9w52aKBU0eJ7wLXkSR3")
    );
    assert_eq!(r.header("x-country"), Some("GB"));
    assert_eq!(r.header("x-service-phase"), Some("OP"));
    assert!(r.header("x-client-id").is_some_and(|c| c.starts_with("homesm-")));
    assert!(r.header("x-message-id").is_some_and(|m| m.len() == 22));
    let path = r.path().to_owned();
    match (r.method.as_str(), path.as_str()) {
        ("GET", "/devices") => {
            let all = [
                (WASHER, "DEVICE_WASHER", "FAFXU22027", "Test washer"),
                (
                    AC,
                    "DEVICE_AIR_CONDITIONER",
                    "PAC_910604_WW",
                    "Test air conditioner",
                ),
                (DEHUM, "DEVICE_DEHUMIDIFIER", "DH_1", "Basement dryer"),
                (PURIFIER, "DEVICE_WATER_PURIFIER", "WP", "Water"),
            ];
            ok(Value::Array(
                all.iter()
                    .filter(|(id, ..)| !s.unregistered.iter().any(|u| u == id))
                    .map(|(id, t, m, a)| json!({"deviceId": id, "deviceInfo": {"deviceType": t, "modelName": m, "alias": a, "reportable": true}}))
                    .collect(),
            ))
        }
        ("GET", p) if p.ends_with("/profile") => match p.split('/').nth(2) {
            Some(WASHER) => ok(washer_profile()),
            Some(AC) => ok(ac_profile()),
            Some(DEHUM) => ok(dehum_profile()),
            _ => lg_error(400, "1205", "Not exist device"),
        },
        ("GET", p) if p.ends_with("/state") => match p.split('/').nth(2) {
            Some(WASHER) => ok(json!({
                "cycle": {"cycleCount": 10}, "location": {"locationName": "MAIN"},
                "remoteControlEnable": {"remoteControlEnabled": true},
                "runState": {"currentState": "RINSING"},
                "timer": {"remainHour": 0, "remainMinute": 45, "totalHour": 0, "totalMinute": 50}
            })),
            Some(AC) => ok(json!({
                "airConJobMode": {"currentJobMode": "COOL"}, "airFlow": {"windStrength": "MID"},
                "operation": {"airConOperationMode": "POWER_ON"},
                "temperature": {"currentTemperature": 25, "targetTemperature": 19, "unit": "C"}
            })),
            Some(DEHUM) => ok(json!({
                "airFlow": {"windStrengthLevel": "HIGH"}, "humidity": {"currentHumidity": 80},
                "operation": {"dehumidifierOperationMode": "POWER_ON"}
            })),
            _ => lg_error(400, "1205", "Not exist device"),
        },
        ("POST", "/client") => {
            assert_eq!(r.json()["service-code"], "SVC202");
            ok(json!({}))
        }
        ("DELETE", "/client") => ok(json!({})),
        ("POST", "/client/certificate") => {
            use base64::Engine;
            let csr = r.json()["csr"].as_str().unwrap().to_owned();
            let der = base64::engine::general_purpose::STANDARD.decode(csr).unwrap();
            assert_eq!(der[0], 0x30, "a request in DER");
            ok(json!({"resultCode": "0000", "result": {
                "certificatePem": "-----BEGIN CERTIFICATE-----\nMAA=\n-----END CERTIFICATE-----\n",
                "subscriptions": [TOPIC]
            }}))
        }
        ("GET", "/route") => ok(json!({"apiServer": "x", "mqttServer": s.broker.clone()})),
        ("POST", p) if p.starts_with("/push/") && p.ends_with("/subscribe") => {
            if p.contains(AC) {
                lg_error(400, "1207", "Already subscribed push")
            } else {
                ok(json!({}))
            }
        }
        ("POST", p) if p.starts_with("/event/") && p.ends_with("/subscribe") => {
            assert_eq!(r.json(), json!({"expire": {"unit": "HOUR", "timer": 4464}}));
            ok(json!({}))
        }
        ("POST", "/push/devices") | ("DELETE", "/push/devices") => ok(json!({})),
        ("DELETE", _) => ok(json!({})),
        ("POST", p) if p.ends_with("/control") => {
            assert_eq!(r.header("x-conditional-control"), Some("true"));
            let id = p.split('/').nth(2).unwrap_or_default().to_owned();
            let body = r.json();
            if id == AC && body.get("airConJobMode").is_some() {
                return lg_error(400, "2305", "Command not supported in mode");
            }
            if id == WASHER && body["operation"]["washerOperationMode"] == "STOP" {
                s.to_push.push(
                    json!({"pushType": "DEVICE_STATUS", "deviceId": WASHER, "deviceType": "DEVICE_WASHER",
                                      "report": {"runState": {"currentState": "INITIAL"}}}),
                );
            }
            if id == AC && body["temperature"]["targetTemperature"].is_number() {
                s.to_push.push(json!({"pushType": "DEVICE_STATUS", "deviceId": AC, "deviceType": "DEVICE_AIR_CONDITIONER",
                                      "report": {"temperature": {"targetTemperature": body["temperature"]["targetTemperature"], "unit": "C"}}}));
            }
            ok(json!({}))
        }
        _ => lg_error(404, "1000", "Bad request"),
    }
}

async fn fake(broker: &Broker) -> (Fake, Arc<Mutex<St>>) {
    let st = Arc::new(Mutex::new(St {
        broker: format!("mqtt://127.0.0.1:{}", broker.port),
        ..St::default()
    }));
    let s2 = st.clone();
    (Fake::start(move |r| handle(&s2, r)).await, st)
}

fn start(dir: &std::path::Path, api: &str) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let a = args(dir, "thinq", &["--api-url", api, "--events-renew-ms", "1500"]);
    let endpoint = a.endpoint.clone();
    (endpoint, tokio::spawn(homesm_thinq::run(a)))
}

/// Pushes what the fake API's commands asked for.
fn flush(st: &Arc<Mutex<St>>, broker: &Broker) {
    for m in std::mem::take(&mut st.lock().unwrap().to_push) {
        broker.publish(m);
    }
}

async fn value(core: &mut Core, device: &str, part: &str, v: &str, want: Value) {
    for _ in 0..200 {
        if core
            .seen("values.changed")
            .iter()
            .any(|p| reading(p, device, part, v).is_some_and(|r| r["data"] == want))
        {
            return;
        }
        core.settle(100).await;
    }
    panic!("no reading {device} {part} {v} = {want}");
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what} did not happen");
}

async fn health_until(core: &mut Core, pred: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        let h = core.ok("health", json!({})).await;
        if pred(&h) {
            return h;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the health did not become as expected");
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_signs_in_to_lg_thinq_and_uses_the_appliances() {
    let broker = Broker::start().await;
    let (api, st) = fake(&broker).await;
    let dir = temp("thinq");
    let (endpoint, task) = start(&dir, &api.url);
    let (mut core, inv) = Core::begin(&endpoint, "thinq").await;
    assert_eq!(inv["devices"], json!([]));

    // The token form with LG's page, a country LG does not serve, a token
    // LG refuses, then the token.
    let (flow, form) = core.start_flow("sign_in").await;
    assert_eq!(form["link"]["url"], "https://connect-pat.lgthinq.com");
    assert_eq!(form["form"]["properties"]["token"]["format"], "password");
    let s = core.step(&flow, json!({"token": TOKEN, "country": "XX"})).await;
    assert!(s["text"].as_str().unwrap().contains("does not serve"), "{s}");
    let s = core
        .step_through(&flow, json!({"token": "thinqpat_wrong_one", "country": "gb"}))
        .await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("did not take the access token"),
        "{s}"
    );
    let s = core.step(&flow, json!({})).await;
    assert_eq!(s["kind"], "form", "back to the token: {s}");
    let s = core
        .step_through(&flow, json!({"token": TOKEN, "country": "gb"}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(
        s["text"].as_str().unwrap().starts_with("3 appliances found"),
        "{s}"
    );

    // The appliances: kinds, parts, names once; the water purifier is left out.
    let mut added = Vec::new();
    while added.len() < 3 {
        let p = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
        added.extend(p["added"].as_array().unwrap().clone());
    }
    let dev = |id: &str| added.iter().find(|d| d["device"] == id).unwrap().clone();
    let w = dev(WASHER);
    assert_eq!(
        (w["kind"].as_str(), w["maker"].as_str(), w["model"].as_str()),
        (Some("washer"), Some("LG"), Some("FAFXU22027"))
    );
    assert_eq!(w["suggested_name"], "Test washer");
    assert_eq!(
        w["identifiers"][0],
        json!({"scheme": "vendor", "value": format!("thinq:{WASHER}")})
    );
    let caps: Vec<&str> = w["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    assert_eq!(caps, ["onoff", "operational_state"]);
    assert_eq!(dev(AC)["kind"], "air_conditioner");
    assert_eq!(dev(DEHUM)["kind"], "dehumidifier");
    assert!(added.iter().all(|d| d["device"] != PURIFIER));
    value(&mut core, WASHER, "main", "state", json!("running")).await;
    value(&mut core, WASHER, "main", "phase", json!("Rinsing")).await;
    value(&mut core, AC, "main", "setpoint", json!(19.0)).await;
    value(&mut core, DEHUM, "main", "humidity", json!(80.0)).await;

    // The push service: this client, its topic; a change pushed.
    until("the broker's connection", || broker.connects() == 1).await;
    let client = broker.state.lock().unwrap().clients[0].clone();
    assert!(client.starts_with("homesm-"));
    until("the subscription", || {
        broker.state.lock().unwrap().topics == [TOPIC]
    })
    .await;
    assert!(
        api.seen()
            .iter()
            .any(|s| s.path() == format!("/event/{AC}/subscribe")),
        "1207 on push still subscribes events"
    );
    broker.publish(
        json!({"pushType": "DEVICE_STATUS", "deviceId": DEHUM, "deviceType": "DEVICE_DEHUMIDIFIER",
                          "report": {"humidity": {"currentHumidity": 61}}}),
    );
    value(&mut core, DEHUM, "main", "humidity", json!(61.0)).await;
    until("the message acknowledged", || {
        broker.state.lock().unwrap().acks >= 1
    })
    .await;

    // Commands: confirmed by the pushed state, refused at once, refused by LG.
    let op = {
        let c = core.command(WASHER, "main", "operational_state", "stop", json!({}));
        let st2 = st.clone();
        let flusher = async {
            for _ in 0..100 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                flush(&st2, &broker);
            }
        };
        tokio::select! { op = c => op, _ = flusher => panic!("no outcome") }
    };
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(
        api.last(&format!("/devices/{WASHER}/control")).unwrap().json(),
        json!({"location": {"locationName": "MAIN"}, "operation": {"washerOperationMode": "STOP"}})
    );
    value(&mut core, WASHER, "main", "state", json!("idle")).await;
    assert_eq!(
        core.refused(AC, "main", "thermostat", "set_setpoint", json!({"setpoint": 10}))
            .await,
        1003
    );
    assert_eq!(core.refused(AC, "main", "vacuum", "start", json!({})).await, 1002);
    let op = core
        .command(AC, "main", "thermostat", "set_mode", json!({"mode": "dry"}))
        .await;
    assert_eq!(op["state"], "failed", "{op}");
    assert!(op["error"].as_str().unwrap().contains("present mode"), "{op}");

    // An appliance's alert and its finished program.
    broker.publish(json!({"pushType": "DEVICE_PUSH", "deviceId": WASHER, "deviceType": "DEVICE_WASHER", "pushCode": "ERROR_DURING_WASHING"}));
    let e = core
        .wait("events", |p| {
            p["events"]
                .as_array()
                .is_some_and(|a| a.iter().any(|e| e["event"] == "alert"))
        })
        .await;
    assert!(
        e["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["data"]["text"] == "Error during washing"),
        "{e}"
    );
    broker.publish(
        json!({"pushType": "DEVICE_STATUS", "deviceId": WASHER, "deviceType": "DEVICE_WASHER",
                          "report": {"runState": {"currentState": "RUNNING"}}}),
    );
    value(&mut core, WASHER, "main", "state", json!("running")).await;
    broker.publish(
        json!({"pushType": "DEVICE_STATUS", "deviceId": WASHER, "deviceType": "DEVICE_WASHER",
                          "report": {"runState": {"currentState": "END"}}}),
    );
    core.wait("events", |p| {
        p["events"].as_array().is_some_and(|a| {
            a.iter()
                .any(|e| e["device"] == WASHER && e["event"] == "finished")
        })
    })
    .await;

    // The event subscriptions renewed on their timer.
    api.wait_count(&format!("/event/{WASHER}/subscribe"), 2).await;

    // An appliance removed in the app.
    st.lock().unwrap().unregistered.push(DEHUM.into());
    broker.publish(json!({"pushType": "DEVICE_UNREGISTERED", "deviceId": DEHUM}));
    core.wait("inventory.changed", |p| p["removed"] == json!([DEHUM]))
        .await;

    // The files: the secrets for this user only, no names in the devices.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let devices = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(
        !devices.contains("Test washer") && !devices.contains(TOKEN),
        "{devices}"
    );
    let b = dir.join("backup");
    std::fs::create_dir_all(&b).unwrap();
    let r = core.ok("backup", json!({"folder": b})).await;
    let files: Vec<&str> = r["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"secrets.json") && files.contains(&"devices.json"),
        "{files:?}"
    );

    // A restart: the appliances back at once without names, the push
    // service again with the same client and certificate.
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let certs = api.count("/client/certificate");
    let (endpoint, task) = start(&dir, &api.url);
    let (mut core, inv) = Core::begin(&endpoint, "thinq").await;
    let inv = inv["devices"].as_array().unwrap().clone();
    assert_eq!(inv.len(), 2, "{inv:?}");
    assert!(inv.iter().all(|d| d.get("suggested_name").is_none()));
    until("the second connection", || broker.connects() == 2).await;
    assert_eq!(broker.state.lock().unwrap().clients[1], client);
    assert_eq!(api.count("/client/certificate"), certs, "the certificate is kept");

    // A token LG no longer takes: sign in again.
    st.lock().unwrap().refuse_token = true;
    broker.publish(json!({"pushType": "DEVICE_REGISTERED", "deviceId": "MW2-NEW"}));
    let h = health_until(&mut core, |h| h["state"] == "degraded").await;
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains("Sign in with LG ThinQ again"),
        "{h}"
    );

    // Signing out: the appliances leave, the token is gone.
    st.lock().unwrap().refuse_token = false;
    let (flow, s) = core.start_flow("sign_out").await;
    assert_eq!(s["kind"], "choice", "{s}");
    let s = core.step(&flow, json!({"choice": "yes"})).await;
    assert_eq!(s["kind"], "done", "{s}");
    let mut removed = Vec::new();
    while removed.len() < 2 {
        let p = core
            .wait("inventory.changed", |p| p.get("removed").is_some())
            .await;
        removed.extend(p["removed"].as_array().unwrap().clone());
    }
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!secrets.contains(TOKEN), "{secrets}");
    until("the client unregistered", || {
        api.seen()
            .iter()
            .any(|s| s.method == "DELETE" && s.path() == "/client")
    })
    .await;
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let _ = std::fs::remove_dir_all(&dir);
}
