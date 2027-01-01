//! The Ring module end to end, against a fake of Ring's cloud on this
//! machine (plain HTTP: the token endpoint, the device list, the lights,
//! sirens and still pictures, the alarm's tickets) and a fake of the Ring
//! Alarm's real-time connection (a WebSocket), both answering as Ring's
//! answers are shaped. This test is the core.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::result_large_err
)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_oauth::testing::{Answer, Core, Fake, Seen, args, reading, temp};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4, 5, 6, 7, 8];

/// What the fake Ring holds.
struct Ring {
    password: &'static str,
    code: &'static str,
    access: String,
    refresh: String,
    /// The refresh token is refused.
    refuse_refresh: bool,
    expires_in: i64,
    led: &'static str,
    siren_s: u64,
    ws_host: String,
    hardware_ids: Vec<String>,
    with_alarm: bool,
}

fn list(r: &Ring) -> Value {
    let mut v = json!({
        "doorbots": [{
            "id": 101, "description": "Front door", "kind": "doorbell_v3", "battery_life": "84",
            "firmware_version": "Up to Date", "location_id": "loc-1", "alerts": {"connection": "online"}
        }],
        "authorized_doorbots": [],
        "stickup_cams": [{
            "id": 202, "description": "Garden", "kind": "hp_cam_v1", "battery_life": null,
            "led_status": r.led, "ring_cam_light_installed": "true",
            "siren_status": {"seconds_remaining": r.siren_s},
            "alerts": {"connection": "online"}, "location_id": "loc-1"
        }],
        "chimes": [],
        "base_stations": []
    });
    if r.with_alarm {
        v["base_stations"] = json!([{"id": 9, "location_id": "loc-1", "kind": "base_station_v1"}]);
    }
    v
}

fn handle(st: &Arc<Mutex<Ring>>, s: &Seen) -> Answer {
    let mut r = st.lock().unwrap();
    if let Some(h) = s.header("hardware_id") {
        r.hardware_ids.push(h.to_owned());
    }
    match (s.method.as_str(), s.path()) {
        ("POST", "/oauth/token") => {
            let b = s.json();
            assert_eq!(b["client_id"], "test-client");
            match b["grant_type"].as_str() {
                Some("password") => {
                    assert_eq!(s.header("2fa-support"), Some("true"));
                    if b["password"] != r.password {
                        return Answer::json(
                            401,
                            json!({"error": "access_denied", "error_description": "invalid user credentials"}),
                        );
                    }
                    match s.header("2fa-code") {
                        None => Answer::json(
                            412,
                            json!({"next_time_in_secs": 60, "phone": "+xxxxxxxxx12", "tsv_state": "sms"}),
                        ),
                        Some(c) if c != r.code => Answer::json(400, json!({"error": "invalid_grant"})),
                        Some(_) => Answer::json(
                            200,
                            json!({
                                "access_token": r.access, "refresh_token": r.refresh, "expires_in": r.expires_in,
                                "scope": "client", "token_type": "Bearer"
                            }),
                        ),
                    }
                }
                Some("refresh_token") => {
                    if r.refuse_refresh || b["refresh_token"] != r.refresh.as_str() {
                        return Answer::json(
                            400,
                            json!({"error": "invalid_grant", "error_description": "token is invalid"}),
                        );
                    }
                    r.access = "access-2".into();
                    r.refresh = "refresh-2".into();
                    Answer::json(
                        200,
                        json!({"access_token": "access-2", "refresh_token": "refresh-2", "expires_in": 3600}),
                    )
                }
                _ => Answer::status(400),
            }
        }
        _ if s.bearer() != Some(r.access.as_str()) => Answer::status(401),
        ("POST", "/clients_api/session") => {
            assert_eq!(s.json()["device"]["os"], "android");
            Answer::json(201, json!({"profile": {"id": 1}}))
        }
        ("GET", "/clients_api/ring_devices") => Answer::json(200, list(&r)),
        ("PUT", "/clients_api/doorbots/202/floodlight_light_on") => {
            r.led = "on";
            Answer::status(200)
        }
        ("PUT", "/clients_api/doorbots/202/floodlight_light_off") => {
            r.led = "off";
            Answer::status(200)
        }
        ("PUT", "/clients_api/doorbots/202/siren_on") => {
            r.siren_s = s.query("duration").and_then(|d| d.parse().ok()).unwrap_or(0);
            Answer::status(200)
        }
        ("PUT", "/clients_api/doorbots/202/siren_off") => {
            r.siren_s = 0;
            Answer::status(200)
        }
        ("GET", "/snapshots/next/202") => Answer::bytes(200, "image/jpeg", JPEG.to_vec()),
        ("GET", "/snapshots/next/101") => Answer::status(504),
        ("POST", "/api/v1/clap/tickets") => {
            assert_eq!(s.query("locationID").as_deref(), Some("loc-1"));
            Answer::json(
                200,
                json!({
                    "host": r.ws_host, "ticket": "ticket-1",
                    "assets": [{"uuid": "asset-1", "kind": "base_station_v1", "status": "online"}]
                }),
            )
        }
        _ => Answer::status(404),
    }
}

/// A fake of the alarm's connection: sends what the test puts on `push`,
/// gives the test what the module sent.
async fn alarm_server(push: mpsc::Receiver<Value>, heard: mpsc::Sender<Value>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap().to_string();
    let push = Arc::new(tokio::sync::Mutex::new(push));
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            let push = push.clone();
            let heard = heard.clone();
            tokio::spawn(async move {
                let mut target = String::new();
                let cb =
                    |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                     resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                        target = req.uri().to_string();
                        Ok(resp)
                    };
                let mut ws = tokio_tungstenite::accept_hdr_async(s, cb).await.unwrap();
                heard.send(json!({"opened": target})).await.unwrap();
                let mut push = push.lock().await;
                loop {
                    tokio::select! {
                        m = ws.next() => match m {
                            Some(Ok(Message::Text(t))) => {
                                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                                heard.send(v).await.unwrap();
                            }
                            Some(Ok(_)) => {}
                            _ => return,
                        },
                        p = push.recv() => match p {
                            Some(v) if v == json!("close") => return,
                            Some(v) => ws.send(Message::text(v.to_string())).await.unwrap(),
                            None => return,
                        },
                    }
                }
            });
        }
    });
    host
}

fn docs() -> Value {
    json!({"channel": "message", "msg": {
        "msg": "DeviceInfoDocGetList", "datatype": "DeviceInfoDocType", "src": "asset-1",
        "body": [
            {"general": {"v2": {"zid": "p1", "deviceType": "security-panel", "name": "Alarm", "commStatus": "ok"}},
             "device": {"v1": {"mode": "none", "alarmInfo": null}}},
            {"general": {"v2": {"zid": "c1", "deviceType": "sensor.contact", "name": "Back door",
                                 "batteryLevel": 90, "batteryStatus": "ok", "commStatus": "ok"}},
             "device": {"v1": {"faulted": false}}},
            {"general": {"v2": {"zid": "k1", "deviceType": "security-keypad", "name": "Keypad"}}}
        ]
    }})
}

fn update(body: Value) -> Value {
    json!({"channel": "DataUpdate", "msg": {"msg": "DataUpdate", "datatype": "DeviceInfoDocType", "src": "asset-1", "body": body}})
}

async fn next_heard(rx: &mut mpsc::Receiver<Value>) -> Value {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .unwrap()
        .unwrap()
}

fn ring(ws_host: String) -> Arc<Mutex<Ring>> {
    Arc::new(Mutex::new(Ring {
        password: "right password",
        code: "123456",
        access: "access-1".into(),
        refresh: "refresh-1".into(),
        refuse_refresh: false,
        expires_in: 30,
        led: "off",
        siren_s: 0,
        ws_host,
        hardware_ids: Vec::new(),
        with_alarm: true,
    }))
}

fn rest(fake: &str) -> Vec<String> {
    [
        "--oauth-url",
        fake,
        "--api-url",
        fake,
        "--app-url",
        fake,
        "--snaps-url",
        fake,
        "--client-id",
        "test-client",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn start(dir: &std::path::Path, fake: &str) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let r = rest(fake);
    let a = args(dir, "ring", &r.iter().map(String::as_str).collect::<Vec<_>>());
    let endpoint = a.endpoint.clone();
    (endpoint, tokio::spawn(homesm_ring::run(a)))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_signs_in_and_uses_ring_s_devices_and_alarm() {
    let (push_tx, push_rx) = mpsc::channel(16);
    let (heard_tx, mut heard) = mpsc::channel(64);
    let ws_host = alarm_server(push_rx, heard_tx).await;
    let st = ring(ws_host);
    let st2 = st.clone();
    let fake = Fake::start(move |s| handle(&st2, s)).await;
    let dir = temp("ring");
    let (endpoint, module) = start(&dir, &fake.url);
    let (mut core, inv) = Core::begin(&endpoint, "ring").await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0));

    // Signing in: a wrong password, then the code Ring sends, a wrong one
    // first.
    let (flow, s) = core.start_flow("sign_in").await;
    assert_eq!(s["kind"], "form", "{s}");
    assert_eq!(s["form"]["properties"]["password"]["format"], "password");
    let s = core
        .step_through(&flow, json!({"email": "amy@example.com", "password": "wrong"}))
        .await;
    assert_eq!(s["kind"], "form");
    assert!(
        s["text"].as_str().unwrap().contains("invalid user credentials"),
        "{s}"
    );
    let s = core
        .step_through(
            &flow,
            json!({"email": "amy@example.com", "password": "right password"}),
        )
        .await;
    assert!(s["text"].as_str().unwrap().contains("+xxxxxxxxx12"), "{s}");
    assert!(s["form"]["properties"]["code"].is_object());
    let s = core.step_through(&flow, json!({"code": "000000"})).await;
    assert!(s["text"].as_str().unwrap().contains("did not take"), "{s}");
    let s = core.step_through(&flow, json!({"code": "123 456"})).await;
    let s = if s["kind"] == "progress" {
        core.moved(&flow).await
    } else {
        s
    };
    assert_eq!(s["kind"], "done", "{s}");
    assert!(
        s["text"].as_str().unwrap().contains("1 doorbells and 1 cameras"),
        "{s}"
    );
    {
        let r = st.lock().unwrap();
        let first = r.hardware_ids[0].clone();
        assert!(
            r.hardware_ids.iter().all(|h| *h == first),
            "one hardware id throughout"
        );
    }
    // The password went to the token endpoint only, and is kept nowhere.
    for seen in fake.seen() {
        let body = String::from_utf8_lossy(&seen.body).into_owned();
        if seen.path() != "/oauth/token" {
            assert!(!body.contains("right password"), "{}", seen.path());
        }
    }
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(
        secrets.contains("refresh-1") && !secrets.contains("right password") && !secrets.contains("amy@")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // The doorbell and the camera, with the names given in Ring's app.
    let bell = device(&mut core, "ring_101").await;
    assert_eq!(bell["kind"], "doorbell");
    assert_eq!(bell["suggested_name"], "Front door");
    assert_eq!(bell["model"], "Video Doorbell 2");
    let cam = device(&mut core, "ring_202").await;
    let parts: Vec<&str> = cam["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["main", "spotlight", "siren"]);
    value_is(&mut core, "ring_101", "main", "level", json!(84.0)).await;
    let stored = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(
        !stored.contains("Front door") && !stored.contains("Garden"),
        "no names kept"
    );

    // The light and the siren: Ring takes them, its list shows them.
    let out = core
        .command("ring_202", "spotlight", "onoff", "turn_on", json!({}))
        .await;
    assert_eq!(out["state"], "confirmed", "{out}");
    assert!(out["evidence"].as_str().unwrap().contains("light on"));
    let out = core
        .command(
            "ring_202",
            "siren",
            "siren",
            "start",
            json!({"duration": "PT10S"}),
        )
        .await;
    assert_eq!(out["state"], "confirmed", "{out}");
    assert_eq!(
        fake.last("/clients_api/doorbots/202/siren_on")
            .unwrap()
            .query("duration")
            .as_deref(),
        Some("10")
    );
    assert_eq!(
        core.refused("ring_202", "siren", "siren", "start", json!({"duration": "PT1H"}))
            .await,
        1003
    );
    assert_eq!(
        core.refused("ring_101", "spotlight", "onoff", "turn_on", json!({}))
            .await,
        1002
    );
    assert_eq!(
        core.refused("ring_999", "main", "camera", "snapshot", json!({}))
            .await,
        1001
    );

    // A still picture, served on this machine.
    let out = core
        .command("ring_202", "main", "camera", "snapshot", json!({}))
        .await;
    assert_eq!(out["state"], "confirmed", "{out}");
    let url = out["result"]["picture"].as_str().unwrap().to_owned();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let got = fetch(&url).await;
    assert!(got.ends_with(JPEG), "the picture as Ring gave it");
    let out = core
        .command("ring_101", "main", "camera", "snapshot", json!({}))
        .await;
    assert_eq!(out["state"], "failed", "{out}");

    // The alarm: its connection opened with the ticket, its devices asked
    // for, its panel and its contact sensor (not the keypad).
    let opened = next_heard(&mut heard).await;
    assert!(
        opened["opened"].as_str().unwrap().contains("authcode=ticket-1"),
        "{opened}"
    );
    let asked = next_heard(&mut heard).await;
    assert_eq!(asked["msg"]["msg"], "DeviceInfoDocGetList");
    assert_eq!(asked["msg"]["dst"], "asset-1");
    push_tx.send(docs()).await.unwrap();
    let panel = device(&mut core, "ring_alarm_p1").await;
    assert_eq!(panel["kind"], "alarm");
    let contact = device(&mut core, "ring_alarm_c1").await;
    assert_eq!(contact["via"], "ring_alarm_p1");
    assert_eq!(contact["suggested_name"], "Back door");
    value_is(&mut core, "ring_alarm_p1", "main", "state", json!("disarmed")).await;
    push_tx
        .send(update(
            json!([{"zid": "c1", "device": {"v1": {"faulted": true}}}]),
        ))
        .await
        .unwrap();
    value_is(&mut core, "ring_alarm_c1", "main", "open", json!(true)).await;

    // Arming away: the change goes to the base station; the update confirms.
    assert_eq!(
        core.refused(
            "ring_alarm_p1",
            "main",
            "alarm_panel",
            "arm",
            json!({"mode": "armed_night"})
        )
        .await,
        1003
    );
    let op = "op_arm";
    core.ok(
        "command",
        json!({"op": op, "device": "ring_alarm_p1", "part": "main", "capability": "alarm_panel", "command": "arm",
               "args": {"mode": "armed_away"}, "deadline_ms": 15000, "cause": {"by": "person", "id": "u_amy"}}),
    )
    .await;
    let set = next_heard(&mut heard).await;
    assert_eq!(set["msg"]["msg"], "DeviceInfoSet");
    assert_eq!(set["msg"]["body"][0]["command"]["v1"][0]["data"]["mode"], "all");
    let seq = set["msg"]["seq"].clone();
    push_tx
        .send(json!({"channel": "message", "msg": {"msg": "DeviceInfoSet", "seq": seq, "body": [{"zid": "p1", "status": 0}]}}))
        .await
        .unwrap();
    push_tx
        .send(update(json!([{"zid": "p1", "device": {"v1": {"mode": "all"}}}])))
        .await
        .unwrap();
    let out = core
        .wait("operation.updated", |p| p["op"] == op && p["state"] != "running")
        .await;
    assert_eq!(out["state"], "confirmed", "{out}");
    assert!(out["evidence"].as_str().unwrap().contains("armed away"));
    push_tx
        .send(update(
            json!([{"zid": "p1", "device": {"v1": {"alarmInfo": {"state": "burglar-alarm"}}}}]),
        ))
        .await
        .unwrap();
    core.wait("events", |p| {
        p["events"].as_array().is_some_and(|e| {
            e.iter()
                .any(|e| e["device"] == "ring_alarm_p1" && e["event"] == "triggered")
        })
    })
    .await;

    // The tokens are renewed half way through their 30 s, and used.
    fake.wait_count("/oauth/token", 5).await;
    for _ in 0..200 {
        if fake.seen().iter().any(|s| s.bearer() == Some("access-2")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let renewed = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(renewed.contains("refresh-2"), "the new refresh token is kept");

    // A restart: the devices are back at once, without names.
    let _ = core.call("shutdown", json!({})).await;
    let _ = module.await;
    push_tx.send(json!("close")).await.unwrap();
    let (endpoint, module) = start(&dir, &fake.url);
    let (mut core, inv) = Core::begin(&endpoint, "ring").await;
    let devices = inv["devices"].as_array().unwrap();
    assert!(
        devices
            .iter()
            .any(|d| d["device"] == "ring_202" && d["suggested_name"].is_null()),
        "{inv}"
    );

    // Signing out removes them all.
    let (flow, s) = core.start_flow("sign_out").await;
    assert_eq!(s["kind"], "choice");
    let s = core.step(&flow, json!({"choice": "sign_out"})).await;
    assert_eq!(s["kind"], "done");
    core.wait("inventory.changed", |p| {
        p["removed"]
            .as_array()
            .is_some_and(|r| r.iter().any(|d| d == "ring_202"))
    })
    .await;
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!secrets.contains("refresh-2"));
    let _ = core.call("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_renewal_asks_to_sign_in_again() {
    let st = ring("127.0.0.1:9".into());
    {
        let mut r = st.lock().unwrap();
        r.refuse_refresh = true;
        r.with_alarm = false;
    }
    let st2 = st.clone();
    let fake = Fake::start(move |s| handle(&st2, s)).await;
    let dir = temp("ring");
    std::fs::create_dir_all(dir.join("data")).unwrap();
    let soon = homesm_base::time::now_ms() + 30_000;
    std::fs::write(
        dir.join("data/secrets.json"),
        json!({"format": 1, "hardware_id": "0f5e0c3a-1111-4222-8333-444455556666",
               "tokens": {"access": "old", "refresh": "refresh-1", "expires_at": soon}})
        .to_string(),
    )
    .unwrap();
    let (endpoint, module) = start(&dir, &fake.url);
    let (mut core, _) = Core::begin(&endpoint, "ring").await;
    let h = health_until(&mut core, |h| h["state"] == "degraded").await;
    assert!(
        h["detail"].as_str().unwrap().contains("Sign in to Ring again"),
        "{h}"
    );
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!secrets.contains("refresh-1"), "the refused tokens are forgotten");
    let _ = core.call("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn without_a_client_id_signing_in_is_not_offered() {
    let fake = Fake::start(|_| Answer::status(500)).await;
    let dir = temp("ring");
    let a = args(&dir, "ring", &["--oauth-url", &fake.url, "--api-url", &fake.url]);
    let endpoint = a.endpoint.clone();
    let module = tokio::spawn(homesm_ring::run(a));
    let (mut core, _) = Core::begin(&endpoint, "ring").await;
    let (_, s) = core.start_flow("sign_in").await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(fake.seen().is_empty(), "Ring was not asked");
    let _ = core.call("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The device `id` as the latest inventory change that has it gives it,
/// waiting up to 20 s for one.
async fn device(core: &mut Core, id: &str) -> Value {
    for _ in 0..100 {
        let found = core
            .seen("inventory.changed")
            .iter()
            .flat_map(|p| ["added", "updated"].map(|k| p[k].as_array().cloned().unwrap_or_default()))
            .flatten()
            .rfind(|d| d["device"] == id);
        if let Some(d) = found {
            return d;
        }
        core.settle(200).await;
    }
    panic!("no device {id}");
}

/// Waits up to 20 s for the latest reading of a value to be `want`.
async fn value_is(core: &mut Core, device: &str, part: &str, value: &str, want: Value) {
    let mut last = Value::Null;
    for _ in 0..100 {
        if let Some(r) = core
            .seen("values.changed")
            .iter()
            .rev()
            .find_map(|p| reading(p, device, part, value).cloned())
        {
            last = r["data"].clone();
            if last == want {
                return;
            }
        }
        core.settle(200).await;
    }
    panic!("{device} {part} {value} is {last}, not {want}");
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

async fn fetch(address: &str) -> Vec<u8> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rest = address.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
    s.write_all(format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    out
}
