//! The camera module end to end, against fake cameras on this machine
//! (`fake/mod.rs`): found with WS-Discovery or added by address, with a
//! refused and a right password; a Reolink camera over HTTPS with its
//! certificate pinned, and over HTTP with its RTSP and ONVIF turned on at
//! the person's word; an ONVIF camera with HTTP digest authentication; their
//! detections and a doorbell's press pushed through a pull point; the
//! spotlight and siren commanded; still pictures taken (Reolink's `Snap`,
//! ONVIF's `GetSnapshotUri` with HTTP digest) and fetched from the address
//! the module serves them at; a camera that goes away and comes back,
//! or comes back with another certificate; a restart from the module's
//! files; removal and backup. Cameras added by their picture or stream
//! address: with HTTP digest, HTTP Basic or none, over HTTP and over HTTPS
//! with the certificate checked or pinned; refused at set-up for a wrong
//! password, no login, what is no JPEG and nothing answering; a stream
//! alone, its value without its login; found away and back by the check on
//! its timer. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fake;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fake::lock;
use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
    readings: Vec<(Value, bool)>,
}

impl Core {
    async fn connect(endpoint: &str) -> Core {
        for _ in 0..100 {
            if let Ok(s) = connect(endpoint).await {
                return Core {
                    ws: ws_client(s).await.unwrap(),
                    next: 1,
                    seen: Vec::new(),
                    unread: VecDeque::new(),
                    readings: Vec::new(),
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the module did not listen on {endpoint}");
    }

    async fn read(&mut self) -> Incoming {
        let msg = tokio::time::timeout(Duration::from_secs(30), self.ws.next())
            .await
            .expect("a message within 30 s")
            .expect("the connection is open")
            .unwrap();
        let m = Incoming::parse(msg.into_text().unwrap().as_str()).unwrap();
        if let Incoming::Notification { method, params } = &m {
            if method == "values.changed" {
                for r in params["readings"].as_array().into_iter().flatten() {
                    self.readings.push((r.clone(), false));
                }
            }
            self.seen.push((method.clone(), params.clone()));
            self.unread.push_back(self.seen.len() - 1);
        }
        m
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next;
        self.next += 1;
        self.ws
            .send(Message::text(rpc::request(id, method, &params)))
            .await
            .unwrap();
        loop {
            match self.read().await {
                Incoming::Response { id: got, result } if got == id => return Ok(result),
                Incoming::Error { id: Some(got), error } if got == id => return Err(error),
                _ => {}
            }
        }
    }

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        match self.call(method, params).await {
            Ok(v) => v,
            Err(e) => panic!("{method}: {e}"),
        }
    }

    async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(pos) = self
                .unread
                .iter()
                .position(|&i| self.seen[i].0 == method && pred(&self.seen[i].1))
            {
                let i = self.unread.remove(pos).unwrap();
                return self.seen[i].1.clone();
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no {method} as expected; seen {:#?}", self.seen);
            }
            let _ = tokio::time::timeout(Duration::from_secs(30), self.read()).await;
        }
    }

    /// The first reading not taken yet of a value, with the data `pred` takes.
    async fn reading(
        &mut self,
        device: &str,
        part: &str,
        value: &str,
        pred: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Some((r, used)) = self.readings.iter_mut().find(|(r, used)| {
                !*used
                    && r["device"] == device
                    && r["part"] == part
                    && r["value"] == value
                    && pred(&r["data"])
            }) {
                *used = true;
                return r.clone();
            }
            if tokio::time::Instant::now() > deadline {
                let all: Vec<&Value> = self.readings.iter().map(|(r, _)| r).collect();
                panic!("no reading of {part}.{value} as expected; seen {all:#?}");
            }
            let _ = tokio::time::timeout(Duration::from_secs(30), self.read()).await;
        }
    }

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    async fn updated(&mut self, flow: &str) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == flow).await["step"].clone()
    }

    async fn op(&mut self, op: &str) -> Value {
        self.wait("operation.updated", |p| p["op"] == op).await
    }
}

fn command(op: &str, device: &str, part: &str, cap: &str, cmd: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": part, "capability": cap, "command": cmd,
        "args": args, "deadline_ms": 10000, "cause": {"by": "person", "id": "p_owner"}
    })
}

fn start(
    dir: &Path,
    discovery: u16,
    reolink: (u16, u16),
) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "camera");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec![
            "--discovery-ms".into(),
            "500".into(),
            "--discovery-to".into(),
            format!("127.0.0.1:{discovery}"),
            "--reolink-ports".into(),
            format!("{},{}", reolink.0, reolink.1),
            // Cameras by their address are checked five times a second.
            "--check-ms".into(),
            "200".into(),
        ],
    };
    (endpoint, tokio::spawn(homesm_camera::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "camera");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    for r in values["readings"].as_array().into_iter().flatten() {
        core.readings.push((r.clone(), false));
    }
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-camera-e2e-{}", homesm_base::ids::random(8)))
}

async fn stop(mut core: Core, module: tokio::task::JoinHandle<std::io::Result<()>>) {
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), module).await;
}

/// A plain `GET` of an address on this machine: the status and the body.
async fn get(address: &str) -> (u16, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rest = address.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, path) = rest.split_once('/').unwrap();
    let mut s = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .unwrap();
    s.write_all(format!("GET /{path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let end = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&out[..end]).into_owned();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, out[end + 4..].to_vec())
}

/// A port on this machine where nothing listens.
async fn free_port() -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().port()
}

/// Waits until `f` holds of a fake's state.
async fn until<T>(state: &std::sync::Mutex<T>, what: &str, f: impl Fn(&T) -> bool) {
    for _ in 0..300 {
        if f(&lock(state)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the fake camera never saw: {what}");
}

fn part<'a>(dev: &'a Value, id: &str) -> &'a Value {
    dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["part"] == id)
        .unwrap_or_else(|| panic!("no part {id} in {dev:#}"))
}

const PEOPLE: &str = "tns1:RuleEngine/MyRuleDetector/PeopleDetect";
const MOTION: &str = "tns1:RuleEngine/CellMotionDetector/Motion";

#[tokio::test(flavor = "current_thread")]
async fn a_reolink_camera_is_found_added_over_https_and_followed() {
    let mut os = fake::OnvifState::new("Reolink", "RLC-811A", "ec:71:db:12:34:56");
    os.topics = vec![MOTION, PEOPLE, "tns1:RuleEngine/MyRuleDetector/VehicleDetect"];
    let onvif = fake::Onvif::start(os).await;
    let (acc, pin) = fake::acceptor("Reolink");
    let reo = fake::Reolink::start(fake::ReolinkState::new(onvif.port), Some(acc)).await;
    let (disc, probes) = fake::discovery(vec![(onvif.device_service(), "Drive", "RLC-811A")]).await;
    let dir = temp();
    let (endpoint, module) = start(&dir, disc, (reo.port, free_port().await));
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"], json!([]));

    // Found with WS-Discovery; a refused password goes back to the login.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "progress");
    let pick = core.updated(&flow).await;
    assert_eq!(pick["kind"], "choice", "{pick:#}");
    assert!(*lock(&probes) >= 1);
    assert_eq!(pick["choices"][0]["title"], "Drive");
    assert!(
        pick["choices"][0]["text"]
            .as_str()
            .unwrap()
            .contains("RLC-811A, 127.0.0.1")
    );
    let form = core.step(&flow, json!({"choice": "c0"})).await;
    assert_eq!(form["kind"], "form");
    assert_eq!(form["form"]["properties"]["password"]["format"], "password");
    let p = core
        .step(&flow, json!({"user": "admin", "password": "wrong"}))
        .await;
    assert_eq!(p["kind"], "progress");
    let again = core.updated(&flow).await;
    assert_eq!(again["kind"], "form");
    assert!(again["text"].as_str().unwrap().contains("refused"), "{again:#}");
    assert_eq!(lock(&reo.state).refused, 1, "a refused password is tried once");
    core.step(&flow, json!({"user": "admin", "password": "secret"}))
        .await;
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    assert_eq!(done["title"], "Added Drive");

    let id = "reolink_ec71db123456";
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == id)
        .await;
    let dev = &added["added"][0];
    assert_eq!(dev["kind"], "camera");
    assert_eq!(dev["maker"], "Reolink");
    assert_eq!(dev["model"], "RLC-811A");
    assert_eq!(
        dev["identifiers"][0],
        json!({"scheme": "mac", "value": "ec:71:db:12:34:56"})
    );
    assert_eq!(
        part(dev, "main")["capabilities"][0],
        json!({"capability": "camera", "features": ["snapshot"], "values": ["motion", "person", "vehicle", "stream", "small_stream"]})
    );
    assert_eq!(part(dev, "main")["label"], "Drive");
    assert_eq!(part(dev, "spotlight")["kind"], "light");
    assert_eq!(part(dev, "siren")["capabilities"][0]["capability"], "siren");
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "online"
    })
    .await;

    // What it is now: no motion, the spotlight off, the stream addresses.
    core.reading(id, "main", "motion", |d| *d == json!(false)).await;
    core.reading(id, "main", "person", |d| *d == json!(false)).await;
    core.reading(id, "spotlight", "on", |d| *d == json!(false)).await;
    core.reading(id, "spotlight", "level", |d| *d == json!(80.0))
        .await;
    core.reading(id, "main", "stream", |d| {
        *d == "rtsp://127.0.0.1:554/h264Preview_01_main"
    })
    .await;
    core.reading(id, "main", "small_stream", |d| {
        *d == "rtsp://127.0.0.1:554/h264Preview_01_sub"
    })
    .await;

    // Its detections, pushed through the pull point.
    until(&onvif.state, "a pull", |s| s.pulls >= 1).await;
    onvif.push(PEOPLE, "State", true);
    core.reading(id, "main", "person", |d| *d == json!(true)).await;
    onvif.push(MOTION, "IsMotion", true);
    core.reading(id, "main", "motion", |d| *d == json!(true)).await;
    onvif.push(PEOPLE, "State", false);
    core.reading(id, "main", "person", |d| *d == json!(false)).await;
    assert!(
        lock(&onvif.state).tokens_seen > 0,
        "ONVIF calls carry a UsernameToken"
    );

    // The spotlight, confirmed by what the camera reports after.
    let c = command(
        "op_1",
        id,
        "spotlight",
        "level",
        "set_level",
        json!({"level": 40}),
    );
    core.ok("command", c).await;
    let o = core.op("op_1").await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    assert_eq!(o["evidence"], "The camera reported its spotlight on at 40 %.");
    {
        let s = lock(&reo.state);
        assert!(s.white_on);
        assert_eq!(s.bright, 40);
    }
    let r = core
        .reading(id, "spotlight", "level", |d| *d == json!(40.0))
        .await;
    assert_eq!(r["cause"]["id"], "p_owner");
    core.ok(
        "command",
        command("op_2", id, "spotlight", "onoff", "turn_off", json!({})),
    )
    .await;
    assert_eq!(core.op("op_2").await["state"], "confirmed");
    assert!(!lock(&reo.state).white_on);

    // The siren, for a second: sent, as the camera reports no siren state.
    let c = command("op_3", id, "siren", "siren", "start", json!({"duration": "PT1S"}));
    core.ok("command", c).await;
    let o = core.op("op_3").await;
    assert_eq!(o["state"], "sent", "{o:#}");
    core.reading(id, "siren", "active", |d| *d == json!(true)).await;
    core.reading(id, "siren", "active", |d| *d == json!(false)).await;
    assert_eq!(lock(&reo.state).siren_log, [true, false]);

    // A still picture: Snap with the token, served on this machine at the
    // address in the outcome's result.
    core.ok(
        "command",
        command("op_6", id, "main", "camera", "snapshot", json!({})),
    )
    .await;
    let o = core.op("op_6").await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    assert_eq!(
        o["evidence"],
        "The camera took a picture of 1 KiB; it is kept for 10 minutes."
    );
    let address = o["result"]["picture"].as_str().unwrap();
    assert!(address.ends_with(".jpg"), "{address}");
    let (status, body) = get(address).await;
    assert_eq!((status, body.as_slice()), (200, fake::JPEG));
    assert_eq!(lock(&reo.state).snaps, 1);
    let (status, _) = get(&address.replace("/p/", "/p/x")).await;
    assert_eq!(status, 404, "another token is no picture");

    // Refused at once, and never sent.
    let e = core
        .call(
            "command",
            command("op_4", id, "main", "camera", "record", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    let e = core
        .call(
            "command",
            command(
                "op_5",
                id,
                "spotlight",
                "level",
                "set_level",
                json!({"level": 101}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call(
            "command",
            command(
                "op_6",
                "reolink_000000000001",
                "siren",
                "siren",
                "stop",
                json!({}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);

    // Its files: the certificate pinned, the login private.
    let cams = std::fs::read_to_string(dir.join("data/cameras.json")).unwrap();
    assert!(cams.contains(&pin), "the certificate is pinned");
    assert!(!cams.contains("secret"), "no password in cameras.json");
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains("\"password\": \"secret\""));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let backup = dir.join("backup");
    std::fs::create_dir_all(&backup).unwrap();
    let b = core
        .ok("backup", json!({"folder": backup.to_string_lossy()}))
        .await;
    let files: Vec<&str> = b["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"cameras.json") && files.contains(&"secrets.json"),
        "{files:?}"
    );

    // The camera goes away, and comes back with another certificate: it is
    // refused until it is added again.
    let port = reo.port;
    let state = lock(&reo.state).clone();
    let logins = state.logins;
    drop(reo);
    lock(&onvif.state).down = true;
    onvif.events.notify_waiters();
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "offline"
    })
    .await;
    core.reading(id, "main", "motion", |d| d.is_null()).await;
    lock(&onvif.state).down = false;
    let (acc2, _) = fake::acceptor("Another");
    let reo2 = fake::Reolink::start_on(state, Some(acc2), port).await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("another certificate"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    assert_eq!(
        lock(&reo2.state).logins,
        logins,
        "nothing is sent to a camera with another certificate"
    );

    // Removed while it is refused: its health is ok again, its files forget it.
    core.ok("device.remove", json!({"device": id})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == id).await;
    let h = core.wait("health.changed", |p| p["state"] == "ok").await;
    assert!(h.get("detail").is_none());
    let cams = std::fs::read_to_string(dir.join("data/cameras.json")).unwrap();
    assert!(!cams.contains(id));
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn an_onvif_camera_with_http_digest_is_added_by_address_and_kept() {
    const ALARM: &str = "tns1:VideoSource/MotionAlarm";
    const VISITOR: &str = "tns1:RuleEngine/MyRuleDetector/Visitor";
    const TAPO: &str = "tns1:RuleEngine/PeopleDetector/People";
    let mut os = fake::OnvifState::new("HIKVISION", "DS-2CD2043G2-I", "bc:ba:c2:f1:a0:e4");
    os.http_digest = true;
    os.media2 = true;
    os.topics = vec![ALARM, TAPO, VISITOR];
    os.initial = vec![(ALARM, "State", false), (VISITOR, "State", false)];
    let onvif = fake::Onvif::start(os).await;
    let (disc, _) = fake::discovery(Vec::new()).await;
    let dir = temp();
    let no_reolink = free_port().await;
    let (endpoint, module) = start(&dir, disc, (no_reolink, no_reolink));
    let (mut core, _) = begin(&endpoint).await;

    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let pick = core.updated(&flow).await;
    assert_eq!(pick["text"], "No camera answered WS-Discovery on this network.");
    let form = core.step(&flow, json!({"choice": "address"})).await;
    assert_eq!(form["form"]["order"], json!(["address", "user", "password"]));
    let bad = core
        .step(&flow, json!({"address": "a b", "user": "admin", "password": "x"}))
        .await;
    assert_eq!(bad["kind"], "form");
    let address = format!("127.0.0.1:{}", onvif.port);
    core.step(
        &flow,
        json!({"address": address, "user": "admin", "password": "secret"}),
    )
    .await;
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    assert_eq!(done["title"], "Added DS-2CD2043G2-I");

    let id = "onvif_bcbac2f1a0e4";
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == id)
        .await;
    let dev = &added["added"][0];
    assert_eq!(dev["kind"], "doorbell");
    assert_eq!(dev["maker"], "HIKVISION");
    assert_eq!(dev["versions"]["software"], "V5.7.3 build 220112");
    assert_eq!(
        part(dev, "main")["capabilities"][0]["values"],
        json!(["motion", "person", "stream", "small_stream"])
    );
    assert_eq!(part(dev, "doorbell")["capabilities"][0]["capability"], "button");
    // Addresses the camera names on another network are used on its own host.
    core.reading(id, "main", "stream", |d| *d == "rtsp://127.0.0.1:554/main")
        .await;
    core.reading(id, "main", "small_stream", |d| *d == "rtsp://127.0.0.1:554/sub")
        .await;
    core.reading(id, "main", "motion", |d| *d == json!(false)).await;
    {
        let s = lock(&onvif.state);
        assert!(s.digests_seen > 0, "HTTP digest authentication is answered");
        assert_eq!(s.refused, 0, "the challenge is answered, not a wrong password");
    }

    // A doorbell's press is a change to pressed; its release is no event.
    onvif.push(VISITOR, "State", true);
    let e = core.wait("events", |p| p["events"][0]["device"] == id).await;
    assert_eq!(e["events"][0]["part"], "doorbell");
    assert_eq!(e["events"][0]["capability"], "button");
    assert_eq!(e["events"][0]["event"], "pressed");
    onvif.push(VISITOR, "State", false);
    onvif.push(TAPO, "IsPeople", true);
    core.reading(id, "main", "person", |d| *d == json!(true)).await;
    onvif.push(VISITOR, "State", true);
    core.wait("events", |p| p["events"][0]["device"] == id).await;
    let presses = core.seen.iter().filter(|(m, _)| m == "events").count();
    assert_eq!(presses, 2);

    let e = core
        .call(
            "command",
            command("op_1", id, "spotlight", "onoff", "turn_on", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // A still picture: GetSnapshotUri of Media2, its address used on the
    // camera's own host, the picture fetched with HTTP digest.
    assert_eq!(
        part(dev, "main")["capabilities"][0]["features"],
        json!(["snapshot"])
    );
    for op in ["op_2", "op_3"] {
        core.ok(
            "command",
            command(op, id, "main", "camera", "snapshot", json!({})),
        )
        .await;
        let o = core.op(op).await;
        assert_eq!(o["state"], "confirmed", "{o:#}");
        let (status, body) = get(o["result"]["picture"].as_str().unwrap()).await;
        assert_eq!((status, body.as_slice()), (200, fake::JPEG));
    }
    assert_eq!(lock(&onvif.state).snapshots, 2);

    // It goes away and comes back.
    lock(&onvif.state).down = true;
    onvif.events.notify_waiters();
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "offline"
    })
    .await;
    lock(&onvif.state).down = false;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "online"
    })
    .await;
    until(&onvif.state, "a second subscription", |s| s.subscriptions >= 2).await;
    stop(core, module).await;
    assert!(
        lock(&onvif.state).unsubscribed >= 1,
        "unsubscribed when the module stops"
    );

    // Started again from its files, with the kept login.
    let (endpoint, module) = start(&dir, disc, (no_reolink, no_reolink));
    let (mut core, inv) = begin(&endpoint).await;
    if inv["devices"].as_array().unwrap().is_empty() {
        core.wait("inventory.changed", |p| p["added"][0]["device"] == id)
            .await;
    } else {
        assert_eq!(inv["devices"][0]["device"], id);
    }
    until(&onvif.state, "a third subscription", |s| s.subscriptions >= 3).await;
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_reolink_camera_with_onvif_off_has_it_turned_on_when_asked() {
    let mut os = fake::OnvifState::new("Reolink", "Reolink Video Doorbell WiFi", "ec:71:db:3a:5c:10");
    os.topics = vec![MOTION, PEOPLE, "tns1:RuleEngine/MyRuleDetector/Visitor"];
    let onvif = fake::Onvif::start(os).await;
    let mut rs = fake::ReolinkState::new(onvif.port);
    rs.model = "Reolink Video Doorbell WiFi".into();
    rs.name = String::new();
    rs.mac = "ec:71:db:3a:5c:10".into();
    rs.onvif_on = false;
    rs.rtsp_on = false;
    rs.spotlight = false;
    rs.siren = false;
    rs.vehicle = false;
    let reo = fake::Reolink::start(rs, None).await;
    let (disc, _) = fake::discovery(Vec::new()).await;
    let dir = temp();
    let (endpoint, module) = start(&dir, disc, (free_port().await, reo.port));
    let (mut core, _) = begin(&endpoint).await;

    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.updated(&flow).await;
    core.step(&flow, json!({"choice": "address"})).await;
    core.step(
        &flow,
        json!({"address": "127.0.0.1", "user": "admin", "password": "secret"}),
    )
    .await;
    let ask = core.updated(&flow).await;
    assert_eq!(ask["kind"], "choice", "{ask:#}");
    assert_eq!(ask["title"], "Turn on RTSP and ONVIF on the camera?");
    assert!(
        lock(&reo.state).set_net_port.is_none(),
        "nothing is changed before the person says so"
    );
    let p = core.step(&flow, json!({"choice": "turn_on"})).await;
    assert_eq!(p["kind"], "progress");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    assert_eq!(done["title"], "Added Reolink Video Doorbell WiFi");
    {
        let s = lock(&reo.state);
        let np = s.set_net_port.as_ref().unwrap();
        assert_eq!(
            (np["onvifEnable"].clone(), np["rtspEnable"].clone()),
            (json!(1), json!(1))
        );
        assert_eq!(np["httpsPort"], 443, "the other ports are sent back as they were");
        assert!(
            s.tokens.len() <= 1,
            "every login but the camera task's own ended with a logout"
        );
    }
    let id = "reolink_ec71db3a5c10";
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == id)
        .await;
    let dev = &added["added"][0];
    assert_eq!(dev["kind"], "doorbell");
    assert!(part(dev, "main").get("label").is_none());
    assert_eq!(part(dev, "doorbell")["kind"], "doorbell");
    assert!(
        dev["parts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["part"] != "spotlight")
    );
    core.reading(id, "main", "stream", |d| {
        *d == "rtsp://127.0.0.1:554/h264Preview_01_main"
    })
    .await;
    until(&onvif.state, "a pull", |s| s.pulls >= 1).await;
    onvif.push("tns1:RuleEngine/MyRuleDetector/Visitor", "State", true);
    let e = core.wait("events", |p| p["events"][0]["device"] == id).await;
    assert_eq!(e["events"][0]["part"], "doorbell");
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h:#}");
    stop(core, module).await;
    let s = lock(&reo.state);
    assert!(s.tokens.is_empty(), "logged out when the module stops");
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_reolink_camera_left_without_onvif_is_found_away_by_a_command() {
    let mut rs = fake::ReolinkState::new(free_port().await);
    rs.onvif_on = false;
    rs.rtsp_on = false;
    rs.people = false;
    rs.vehicle = false;
    rs.siren = false;
    let reo = fake::Reolink::start(rs, None).await;
    let (disc, _) = fake::discovery(Vec::new()).await;
    let dir = temp();
    let (endpoint, module) = start(&dir, disc, (free_port().await, reo.port));
    let (mut core, _) = begin(&endpoint).await;

    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.updated(&flow).await;
    core.step(&flow, json!({"choice": "address"})).await;
    core.step(
        &flow,
        json!({"address": "127.0.0.1", "user": "admin", "password": "secret"}),
    )
    .await;
    let ask = core.updated(&flow).await;
    assert_eq!(ask["kind"], "choice");
    let done = core.step(&flow, json!({"choice": "leave"})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    assert!(lock(&reo.state).set_net_port.is_none(), "left as it is");
    let id = "reolink_ec71db123456";
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == id)
        .await;
    assert_eq!(
        part(&added["added"][0], "main")["capabilities"][0],
        json!({"capability": "camera", "features": ["snapshot"], "values": ["motion"]}),
        "no stream addresses while RTSP is off"
    );
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("reports no motion: ONVIF is off on the camera"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "online"
    })
    .await;
    core.ok(
        "command",
        command("op_1", id, "spotlight", "onoff", "turn_on", json!({})),
    )
    .await;
    assert_eq!(core.op("op_1").await["state"], "confirmed");

    // Nothing watches it; a command finds it away.
    drop(reo);
    core.ok(
        "command",
        command("op_2", id, "spotlight", "onoff", "turn_off", json!({})),
    )
    .await;
    assert_eq!(core.op("op_2").await["state"], "failed");
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "offline"
    })
    .await;
    let e = core
        .call(
            "command",
            command("op_3", id, "spotlight", "onoff", "turn_on", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1006);
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Starts "Add a camera" and picks "Enter a picture or stream address":
/// the flow and its form.
async fn url_form(core: &mut Core) -> (String, Value) {
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let pick = core.updated(&flow).await;
    let ids: Vec<&str> = pick["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["address", "url"], "{pick:#}");
    let form = core.step(&flow, json!({"choice": "url"})).await;
    (flow, form)
}

/// Sends the form for a camera by its address: the step after its progress.
async fn try_url(core: &mut Core, flow: &str, input: Value) -> Value {
    let p = core.step(flow, input).await;
    if p["kind"] != "progress" {
        return p;
    }
    core.updated(flow).await
}

/// An `inventory.changed` that reports a device online or offline.
fn availability(id: &str, state: &'static str) -> impl Fn(&Value) -> bool {
    let id = id.to_owned();
    move |p| {
        p["updated"].as_array().is_some_and(|u| {
            u.iter()
                .any(|d| d["device"] == id.as_str() && d["availability"] == state)
        })
    }
}

/// The device of the next camera by its address added, other than `not`.
async fn added_by_url(core: &mut Core, not: &[&str]) -> Value {
    let not: Vec<String> = not.iter().map(|s| (*s).to_owned()).collect();
    let added = core
        .wait("inventory.changed", |p| {
            p["added"][0]["device"]
                .as_str()
                .is_some_and(|d| d.starts_with("url_") && !not.iter().any(|n| n == d))
        })
        .await;
    added["added"][0].clone()
}

#[tokio::test(flavor = "current_thread")]
async fn a_camera_is_added_by_its_picture_address_and_followed() {
    let cam = fake::Still::start(None).await;
    let (disc, _) = fake::discovery(Vec::new()).await;
    let dir = temp();
    let no_reolink = free_port().await;
    let (endpoint, module) = start(&dir, disc, (no_reolink, no_reolink));
    let (mut core, _) = begin(&endpoint).await;

    let (flow, form) = url_form(&mut core).await;
    assert_eq!(form["kind"], "form");
    assert_eq!(
        form["form"]["order"],
        json!([
            "picture",
            "stream",
            "user",
            "password",
            "check_certificate",
            "name"
        ])
    );
    let none = core.step(&flow, json!({})).await;
    assert_eq!(none["kind"], "form");
    assert_eq!(
        none["text"],
        "The address of its picture, of its stream, or both is needed."
    );

    // A wrong password is refused, and tried once.
    let base = format!("http://127.0.0.1:{}", cam.port);
    let picture = format!("{base}/cgi-bin/snapshot.cgi?channel=1");
    let again = try_url(
        &mut core,
        &flow,
        json!({"picture": picture, "user": "admin", "password": "wrong"}),
    )
    .await;
    assert_eq!(again["kind"], "form", "{again:#}");
    assert_eq!(again["text"], "The camera refused the user name or password.");
    assert_eq!(
        again["form"]["properties"]["picture"]["default"],
        picture.as_str()
    );
    assert_eq!(again["form"]["properties"]["user"]["default"], "admin");
    assert!(!again.to_string().contains("wrong"), "no password in a step");
    assert_eq!(lock(&cam.state).refused, 1, "a refused password is tried once");

    // No login where the camera asks for one; what is no JPEG; nothing
    // answering.
    let again = try_url(&mut core, &flow, json!({"picture": picture})).await;
    assert_eq!(again["text"], "The camera asks for a user name and password.");
    for (path, says) in [
        ("/index.html", "The address gives a web page, not a picture."),
        (
            "/still.png",
            "The address gives a PNG picture; this module takes JPEG pictures only, which notifications carry.",
        ),
        (
            "/video.mjpg",
            "The address gives a video stream (MJPEG), not a still picture: enter it as the stream's address.",
        ),
        ("/nothing.jpg", "There is no picture at this address (HTTP 404)."),
    ] {
        let again = try_url(&mut core, &flow, json!({"picture": format!("{base}{path}")})).await;
        assert_eq!(again["kind"], "form", "{again:#}");
        assert_eq!(again["text"], says);
    }
    let gone = free_port().await;
    let again = try_url(
        &mut core,
        &flow,
        json!({"picture": format!("http://127.0.0.1:{gone}/snap.jpg")}),
    )
    .await;
    assert_eq!(
        again["text"],
        format!("Nothing answers at 127.0.0.1:{gone}: the connection was refused.")
    );
    assert_eq!(lock(&cam.state).pictures, 0);

    // The right login, with HTTP digest, and a name.
    let done = try_url(
        &mut core,
        &flow,
        json!({"picture": picture, "user": "admin", "password": "secret", "name": "Porch"}),
    )
    .await;
    assert_eq!(done["kind"], "done", "{done:#}");
    assert_eq!(done["title"], "Added Porch");
    assert!(done.get("text").is_none(), "{done:#}");
    let dev = added_by_url(&mut core, &[]).await;
    let id = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), "url_".len() + 12, "{id}");
    assert_eq!(dev["kind"], "camera");
    assert_eq!(dev["suggested_name"], "Porch");
    assert_eq!(
        dev["identifiers"],
        json!([{"scheme": "ip", "value": "127.0.0.1"}])
    );
    assert_eq!(
        dev["parts"],
        json!([{"part": "main", "capabilities": [{"capability": "camera", "features": ["snapshot"]}]}]),
        "a picture, no stream, no detections"
    );
    core.wait("inventory.changed", availability(&id, "online")).await;

    // A still picture, served on this machine.
    core.ok(
        "command",
        command("op_1", &id, "main", "camera", "snapshot", json!({})),
    )
    .await;
    let o = core.op("op_1").await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    assert_eq!(
        o["evidence"],
        "The camera took a picture of 1 KiB; it is kept for 10 minutes."
    );
    let (status, body) = get(o["result"]["picture"].as_str().unwrap()).await;
    assert_eq!((status, body.as_slice()), (200, fake::JPEG));
    {
        let s = lock(&cam.state);
        assert_eq!(s.pictures, 2, "one at set-up, one now");
        assert_eq!(s.refused, 1, "the right password is never refused");
    }
    let e = core
        .call(
            "command",
            command("op_x", &id, "main", "camera", "record", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // Its files: the picture's address and the login in secrets.json only.
    let cams = std::fs::read_to_string(dir.join("data/cameras.json")).unwrap();
    assert!(cams.contains("\"family\": \"url\""), "{cams}");
    assert!(
        !cams.contains("snapshot.cgi") && !cams.contains("secret"),
        "{cams}"
    );
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains(&picture) && secrets.contains("\"password\": \"secret\""));

    // The same address again is the same camera.
    let (flow, _) = url_form(&mut core).await;
    let done = try_url(
        &mut core,
        &flow,
        json!({"picture": picture, "user": "admin", "password": "secret"}),
    )
    .await;
    assert_eq!(
        done["title"], "The camera at 127.0.0.1 is already here",
        "{done:#}"
    );
    core.wait("inventory.changed", availability(&id, "online")).await;

    // It goes away: found by the check on its timer. A picture asked for
    // is tried all the same, and fails.
    let port = cam.port;
    let state = lock(&cam.state).clone();
    drop(cam);
    core.wait("inventory.changed", availability(&id, "offline")).await;
    core.ok(
        "command",
        command("op_2", &id, "main", "camera", "snapshot", json!({})),
    )
    .await;
    let o = core.op("op_2").await;
    assert_eq!(o["state"], "failed", "{o:#}");
    assert_eq!(
        o["error"],
        format!("Nothing answers at 127.0.0.1:{port}: the connection was refused.")
    );
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "a camera away is no fault: {h:#}");

    // Back: online at the next check.
    let cam = fake::Still::start_on(state, None, port).await;
    core.wait("inventory.changed", availability(&id, "online")).await;

    // Started again from its files, with the kept address and login.
    stop(core, module).await;
    let (endpoint, module) = start(&dir, disc, (no_reolink, no_reolink));
    let (mut core, _) = begin(&endpoint).await;
    core.ok(
        "command",
        command("op_3", &id, "main", "camera", "snapshot", json!({})),
    )
    .await;
    let o = core.op("op_3").await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    assert_eq!(lock(&cam.state).pictures, 4, "set-up twice, two pictures");

    // Removed: its address and login go with it.
    core.ok("device.remove", json!({"device": id})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == id.as_str())
        .await;
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!secrets.contains(&id) && !secrets.contains("snapshot.cgi"));
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn cameras_by_their_stream_alone_by_http_basic_and_over_https() {
    let stream = fake::StreamPort::start().await;
    let plain = fake::Still::start(None).await;
    let (acc, pin) = fake::acceptor("IP Camera");
    let secure = fake::Still::start(Some(acc)).await;
    let (disc, _) = fake::discovery(Vec::new()).await;
    let dir = temp();
    let no_reolink = free_port().await;
    let (endpoint, module) = start(&dir, disc, (no_reolink, no_reolink));
    let (mut core, _) = begin(&endpoint).await;

    // A stream alone: its value without its login; no picture.
    let (flow, _) = url_form(&mut core).await;
    let address = format!(
        "rtsp://admin:pw@127.0.0.1:{}/live?user=admin&password=pw&channel=1",
        stream.port
    );
    let done = try_url(&mut core, &flow, json!({"stream": address})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    assert_eq!(done["title"], "Added the camera at 127.0.0.1");
    let dev = added_by_url(&mut core, &[]).await;
    let id = dev["device"].as_str().unwrap().to_owned();
    assert!(dev.get("suggested_name").is_none());
    assert_eq!(
        part(&dev, "main")["capabilities"][0],
        json!({"capability": "camera", "values": ["stream"]})
    );
    let shown = format!("rtsp://127.0.0.1:{}/live?channel=1", stream.port);
    core.reading(&id, "main", "stream", |d| *d == shown.as_str())
        .await;
    let e = core
        .call(
            "command",
            command("op_1", &id, "main", "camera", "snapshot", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002, "no picture address, no picture");
    until(&stream.seen, "checks on the timer", |s| s.0 >= 3).await;
    assert_eq!(lock(&stream.seen).1, 0, "a check sends no byte");
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap_or_default();
    assert!(!secrets.contains("pw"), "no login is kept for a stream alone");
    let cams = std::fs::read_to_string(dir.join("data/cameras.json")).unwrap();
    assert!(cams.contains(&shown) && !cams.contains("password="), "{cams}");

    // The stream goes away: offline at the next check.
    drop(stream);
    core.wait("inventory.changed", availability(&id, "offline")).await;
    core.reading(&id, "main", "stream", |d| d.is_null()).await;

    // HTTP Basic over plain HTTP: added, and the person is told.
    let (flow, _) = url_form(&mut core).await;
    let done = try_url(
        &mut core,
        &flow,
        json!({"picture": format!("http://127.0.0.1:{}/basic.jpg", plain.port), "user": "admin", "password": "secret"}),
    )
    .await;
    assert_eq!(done["kind"], "done", "{done:#}");
    assert!(
        done["text"]
            .as_str()
            .unwrap()
            .contains("asks for its password in the clear (HTTP Basic)"),
        "{done:#}"
    );
    let basic = added_by_url(&mut core, &[&id]).await["device"]
        .as_str()
        .unwrap()
        .to_owned();
    core.ok(
        "command",
        command("op_2", &basic, "main", "camera", "snapshot", json!({})),
    )
    .await;
    assert_eq!(core.op("op_2").await["state"], "confirmed");
    {
        let s = lock(&plain.state);
        assert_eq!((s.pictures, s.basic_seen, s.refused), (2, 2, 0));
    }

    // HTTPS: the camera's own certificate is refused when it is checked,
    // and pinned when it is not.
    let (flow, _) = url_form(&mut core).await;
    let https = format!("https://127.0.0.1:{}/open.jpg", secure.port);
    let again = try_url(
        &mut core,
        &flow,
        json!({"picture": https, "check_certificate": true}),
    )
    .await;
    assert_eq!(again["kind"], "form", "{again:#}");
    assert_eq!(
        again["text"],
        concat!(
            "The address's certificate is not signed by an authority this machine trusts ",
            "(a camera's own certificate is not): turn off \"Check the certificate\" to take the camera's own."
        )
    );
    assert_eq!(again["form"]["properties"]["check_certificate"]["default"], true);
    let done = try_url(
        &mut core,
        &flow,
        json!({"picture": https, "check_certificate": false}),
    )
    .await;
    assert_eq!(done["kind"], "done", "{done:#}");
    let pinned = added_by_url(&mut core, &[&id, &basic]).await["device"]
        .as_str()
        .unwrap()
        .to_owned();
    let cams = std::fs::read_to_string(dir.join("data/cameras.json")).unwrap();
    assert!(cams.contains(&pin), "the certificate is pinned");
    core.ok(
        "command",
        command("op_3", &pinned, "main", "camera", "snapshot", json!({})),
    )
    .await;
    let o = core.op("op_3").await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    let (status, body) = get(o["result"]["picture"].as_str().unwrap()).await;
    assert_eq!((status, body.as_slice()), (200, fake::JPEG));

    // Back with another certificate: refused, and said in the health.
    let port = secure.port;
    drop(secure);
    let (acc2, _) = fake::acceptor("Another");
    let secure = fake::Still::start_on(fake::StillState::new(), Some(acc2), port).await;
    core.ok(
        "command",
        command("op_4", &pinned, "main", "camera", "snapshot", json!({})),
    )
    .await;
    let o = core.op("op_4").await;
    assert_eq!(o["state"], "failed", "{o:#}");
    assert_eq!(
        o["error"],
        "The camera shows another certificate than when it was added: add it again if it was reset."
    );
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("127.0.0.1 shows another certificate"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    assert_eq!(
        lock(&secure.state).pictures,
        0,
        "nothing is asked of another certificate"
    );
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
