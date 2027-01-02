//! The Shelly module end to end, against fake Shelly devices on local ports
//! that answer `GET /rpc/Shelly.GetDeviceInfo` and the RPC WebSocket as
//! Gen2 firmware does, with digest authentication for a device protected
//! by a password. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const PLUS1PM: &str = include_str!("fixtures/plus1pm.json");
const DIMMER: &str = include_str!("fixtures/dimmerg3.json");
const COVER: &str = include_str!("fixtures/plus2pm_cover.json");
const PASSWORD: &str = "kitchen-secret";

// ---------------------------------------------------------------- a fake Shelly

fn sha(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Clone)]
struct Shared {
    info: Value,
    config: Arc<Mutex<Value>>,
    status: Arc<Mutex<Value>>,
    password: Option<String>,
    gen1: bool,
    /// Requests that passed authentication: `{"method", "params"}`.
    received: Arc<Mutex<Vec<Value>>>,
    /// Requests refused for their authentication.
    refused: Arc<Mutex<u32>>,
    /// Nonces given out, with the last counter used with each.
    nonces: Arc<Mutex<HashMap<String, u64>>>,
    push: broadcast::Sender<Value>,
    stop: broadcast::Sender<()>,
    refuse: Arc<Mutex<Option<(i64, String)>>>,
    mute: Arc<Mutex<bool>>,
}

struct Fake {
    port: u16,
    shared: Shared,
    server: tokio::task::JoinHandle<()>,
}

impl Shared {
    fn new(fixture: &str, password: Option<&str>, gen1: bool) -> Shared {
        let f: Value = serde_json::from_str(fixture).unwrap();
        let mut info = f["info"].clone();
        info["auth_en"] = json!(password.is_some());
        info["auth_domain"] = if password.is_some() {
            info["id"].clone()
        } else {
            Value::Null
        };
        Shared {
            info,
            config: Arc::new(Mutex::new(f["config"].clone())),
            status: Arc::new(Mutex::new(f["status"].clone())),
            password: password.map(str::to_owned),
            gen1,
            received: Arc::new(Mutex::new(Vec::new())),
            refused: Arc::new(Mutex::new(0)),
            nonces: Arc::new(Mutex::new(HashMap::new())),
            push: broadcast::channel(64).0,
            stop: broadcast::channel(4).0,
            refuse: Arc::new(Mutex::new(None)),
            mute: Arc::new(Mutex::new(false)),
        }
    }

    fn realm(&self) -> String {
        self.info["id"].as_str().unwrap().to_owned()
    }

    /// A 401 answer with a fresh nonce, as firmware 2.0 gives it.
    fn challenge(&self) -> String {
        let mut nonces = self.nonces.lock().unwrap();
        let nonce = format!("AAAAAABn{:06}", nonces.len() + 1);
        nonces.insert(nonce.clone(), 0);
        json!({"auth_type": "digest", "nonce": nonce, "realm": self.realm(), "algorithm": "SHA-256"})
            .to_string()
    }

    /// Checks a request's `auth` as the device does.
    fn authorised(&self, req: &Value) -> bool {
        let Some(pw) = &self.password else {
            return true;
        };
        let a = &req["auth"];
        let (Some(nonce), Some(nc), Some(cnonce), Some(response)) = (
            a["nonce"].as_str(),
            a["nc"].as_str(),
            a["cnonce"].as_u64(),
            a["response"].as_str(),
        ) else {
            return false;
        };
        let mut nonces = self.nonces.lock().unwrap();
        let Some(last) = nonces.get_mut(nonce) else {
            return false;
        };
        let Ok(n) = u64::from_str_radix(nc, 16) else {
            return false;
        };
        if nc.len() != 8 || n <= *last {
            return false;
        }
        let realm = self.realm();
        let ha1 = sha(&format!("admin:{realm}:{pw}"));
        let ha2 = sha("dummy_method:dummy_uri");
        let expected = sha(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"));
        if a["username"] != "admin" || a["realm"] != realm.as_str() || response != expected {
            return false;
        }
        *last = n;
        true
    }

    /// Answers a request; returns the answer and the notifications that
    /// follow it.
    fn handle(&self, method: &str, params: &Value) -> (Result<Value, (i64, String)>, Vec<Value>) {
        match method {
            "Shelly.GetDeviceInfo" => return (Ok(self.info.clone()), vec![]),
            "Shelly.GetConfig" => return (Ok(self.config.lock().unwrap().clone()), vec![]),
            "Shelly.GetStatus" => return (Ok(self.status.lock().unwrap().clone()), vec![]),
            _ => {}
        }
        let Some((prefix, action)) = method.split_once('.') else {
            return (Err((404, format!("No handler for {method}"))), vec![]);
        };
        if let Some(e) = self.refuse.lock().unwrap().take() {
            return (Err(e), vec![]);
        }
        let id = params["id"].as_u64().unwrap_or(0);
        let key = format!("{}:{id}", prefix.to_ascii_lowercase());
        let mut status = self.status.lock().unwrap();
        if status.get(&key).is_none() {
            return (
                Err((-103, "Invalid argument 'id': no instance exists".into())),
                vec![],
            );
        }
        if prefix == "Cover" {
            return (Ok(Value::Null), move_cover(&mut status[&key], id, action, params));
        }
        let was_on = status[&key]["output"].as_bool().unwrap_or(false);
        let on = match action {
            "Toggle" => !was_on,
            _ => params["on"].as_bool().unwrap_or(was_on),
        };
        status[&key]["output"] = json!(on);
        let mut notes = Vec::new();
        let mut delta = json!({"id": id, "output": on, "source": "WS_in"});
        if prefix == "Switch" {
            let power = if on { 12.3 } else { 0.0 };
            status[&key]["apower"] = json!(power);
            delta["apower"] = json!(power);
            if on != was_on {
                notes.push(json!({"ts": 1731012000.5, key.clone(): delta}));
            }
            return (Ok(json!({"was_on": was_on})), notes);
        }
        // A light: a fade first reports where it goes, then where it ends.
        let brightness = params["brightness"]
            .as_f64()
            .unwrap_or_else(|| status[&key]["brightness"].as_f64().unwrap_or(0.0));
        status[&key]["brightness"] = json!(brightness);
        if let Some(d) = params["transition_duration"].as_f64() {
            let mut start = delta.clone();
            start["transition"] = json!({
                "target": {"output": on, "brightness": brightness},
                "started_at": 1731012000.5, "duration": d
            });
            notes.push(json!({"ts": 1731012000.5, key.clone(): start}));
            notes.push(json!({"ts": 1731012001.5, key.clone(): {"id": id, "brightness": brightness, "transition": null}}));
        } else {
            delta["brightness"] = json!(brightness);
            notes.push(json!({"ts": 1731012000.5, key.clone(): delta}));
        }
        (Ok(Value::Null), notes)
    }
}

/// A cover moves as a Plus 2PM reports it: the direction and the target
/// first, the position halfway a moment later, and at the end the position
/// and the state at rest. `_after_ms` holds a notification back.
fn move_cover(cover: &mut Value, id: u64, action: &str, params: &Value) -> Vec<Value> {
    let key = format!("cover:{id}");
    let at = cover["current_pos"].as_f64().unwrap_or(0.0);
    let to = match action {
        "Open" => 100.0,
        "Close" => 0.0,
        "GoToPosition" => params["pos"].as_f64().unwrap(),
        // Stop: at rest already.
        _ => return vec![],
    };
    if (to - at).abs() < 0.5 {
        return vec![];
    }
    let (dir, end) = match to {
        t if t >= 100.0 => ("opening", "open"),
        t if t <= 0.0 => ("closing", "closed"),
        t if t > at => ("opening", "stopped"),
        _ => ("closing", "stopped"),
    };
    cover["state"] = json!(end);
    cover["current_pos"] = json!(to);
    vec![
        json!({"ts": 1731012010.0, key.clone(): {"id": id, "state": dir, "target_pos": to, "source": "WS_in", "apower": 96.5}}),
        json!({"_after_ms": 150, "ts": 1731012011.0, key.clone(): {"id": id, "current_pos": ((at + to) / 2.0).round()}}),
        json!({"_after_ms": 150, "ts": 1731012012.0, key.clone(): {"id": id, "state": end, "current_pos": to, "target_pos": null, "apower": 0.0}}),
    ]
}

async fn send_frame(ws: &mut WebSocketStream<TcpStream>, v: Value) -> bool {
    ws.send(Message::text(v.to_string())).await.is_ok()
}

async fn serve_ws(stream: TcpStream, shared: Shared) {
    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
        return;
    };
    let mut push = shared.push.subscribe();
    let mut stop = shared.stop.subscribe();
    let src = shared.realm();
    // Notifications go to a client once it sent a request with its `src`.
    let mut dst: Option<String> = None;
    loop {
        tokio::select! {
            m = ws.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    let req: Value = serde_json::from_str(t.as_str()).unwrap();
                    let id = req["id"].clone();
                    let method = req["method"].as_str().unwrap_or_default().to_owned();
                    if !shared.authorised(&req) {
                        *shared.refused.lock().unwrap() += 1;
                        let e = json!({"id": id, "src": src, "dst": req["src"], "error": {"code": 401, "message": shared.challenge()}});
                        if !send_frame(&mut ws, e).await {
                            return;
                        }
                        continue;
                    }
                    dst = req["src"].as_str().map(str::to_owned);
                    shared.received.lock().unwrap().push(json!({"method": method, "params": req["params"]}));
                    if !method.starts_with("Shelly.") && *shared.mute.lock().unwrap() {
                        continue;
                    }
                    let (answer, notes) = shared.handle(&method, &req["params"]);
                    let frame = match answer {
                        Ok(result) => json!({"id": id, "src": src, "dst": dst, "result": result}),
                        Err((code, message)) => json!({"id": id, "src": src, "dst": dst, "error": {"code": code, "message": message}}),
                    };
                    if !send_frame(&mut ws, frame).await {
                        return;
                    }
                    for mut n in notes {
                        if let Some(ms) = n.as_object_mut().and_then(|o| o.remove("_after_ms")) {
                            tokio::time::sleep(Duration::from_millis(ms.as_u64().unwrap())).await;
                        }
                        let f = json!({"src": src, "dst": dst, "method": "NotifyStatus", "params": n});
                        if !send_frame(&mut ws, f).await {
                            return;
                        }
                    }
                }
                Some(Ok(_)) => {}
                _ => return,
            },
            n = push.recv() => {
                if let (Ok(n), Some(d)) = (n, &dst) {
                    let f = json!({"src": src, "dst": d, "method": n["method"], "params": n["params"]});
                    if !send_frame(&mut ws, f).await {
                        return;
                    }
                }
            }
            _ = stop.recv() => return,
        }
    }
}

async fn serve(stream: TcpStream, shared: Shared) {
    let mut peek = [0u8; 16];
    let Ok(n) = stream.peek(&mut peek).await else {
        return;
    };
    if peek[..n].starts_with(b"GET /rpc ") && !shared.gen1 {
        return serve_ws(stream, shared).await;
    }
    // Plain HTTP: one request, one answer, then the connection closes.
    let mut stream = stream;
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") && buf.len() < 8192 {
        if stream.read(&mut byte).await.unwrap_or(0) == 0 {
            return;
        }
        buf.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&buf);
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let mac = shared.info["mac"].clone();
    let (status, body) = match (path.as_str(), shared.gen1) {
        ("/rpc/Shelly.GetDeviceInfo", false) => ("200 OK", shared.info.to_string()),
        ("/shelly", true) => (
            "200 OK",
            json!({"type": "Camera", "mac": mac, "auth": false, "fw": "1.0"}).to_string(),
        ),
        _ => ("404 Not Found", "Not Found".to_owned()),
    };
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(answer.as_bytes()).await;
    let _ = stream.shutdown().await;
}

impl Fake {
    async fn start(port: u16, shared: Shared) -> Fake {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let s = shared.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve(stream, s.clone()));
            }
        });
        Fake { port, shared, server }
    }

    fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// The device sends a notification by itself.
    fn notify(&self, method: &str, params: Value) {
        let _ = self.shared.push.send(json!({"method": method, "params": params}));
    }

    fn press(&self, events: &[&str]) {
        let events: Vec<Value> = events
            .iter()
            .map(|e| json!({"component": "input:0", "id": 0, "event": e, "ts": 1731012002.0}))
            .collect();
        self.notify("NotifyEvent", json!({"ts": 1731012002.0, "events": events}));
    }

    fn last(&self) -> Value {
        self.shared.received.lock().unwrap().last().cloned().unwrap()
    }

    /// The device loses power.
    fn stop(self) -> (u16, Shared) {
        self.server.abort();
        let _ = self.shared.stop.send(());
        (self.port, self.shared)
    }
}

// ---------------------------------------------------------------- the core

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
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
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the module did not listen on {endpoint}");
    }

    async fn read(&mut self) -> Incoming {
        let msg = tokio::time::timeout(Duration::from_secs(15), self.ws.next())
            .await
            .expect("a message within 15 s")
            .expect("the connection is open")
            .unwrap();
        let m = Incoming::parse(msg.into_text().unwrap().as_str()).unwrap();
        if let Incoming::Notification { method, params } = &m {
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

    async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> (usize, Value) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(pos) = self
                .unread
                .iter()
                .position(|&i| self.seen[i].0 == method && pred(&self.seen[i].1))
            {
                let i = self.unread.remove(pos).unwrap();
                return (i, self.seen[i].1.clone());
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no {method} as expected; seen {:#?}", self.seen);
            }
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    /// The step a set-up conversation moved on to by itself.
    async fn moved(&mut self, flow: &Value) -> Value {
        let (_, upd) = self.wait("setup.updated", |p| p["flow_id"] == *flow).await;
        upd["step"].clone()
    }

    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// The `add` conversation up to the address form; returns the flow.
    async fn add_by_address(&mut self) -> Value {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        assert_eq!(s["step"]["kind"], "progress", "{s}");
        let flow = s["flow_id"].clone();
        let pick = self.moved(&flow).await;
        assert_eq!(pick["kind"], "choice", "{pick}");
        assert!(
            pick["choices"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["id"] == "address")
        );
        let form = self.step(&flow, json!({"choice": "address"})).await;
        assert_eq!(form["kind"], "form", "{form}");
        assert_eq!(form["form"]["properties"]["password"]["format"], "password");
        flow
    }
}

fn reading<'a>(params: &'a Value, device: &str, capability: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .find(|r| r["device"] == device && r["capability"] == capability && r["value"] == value)
}

fn event<'a>(params: &'a Value, name: &str) -> Option<&'a Value> {
    params["events"].as_array()?.iter().find(|e| {
        e["device"] == RELAY && e["part"] == "input_0" && e["capability"] == "button" && e["event"] == name
    })
}

const RELAY: &str = "shelly_441793d69718";
const DIMMER_ID: &str = "shelly_34987a123456";
const COVER_ID: &str = "shelly_80646fe1a2b3";

fn start(dir: &Path) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "shelly");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec!["--discovery-ms".into(), "300".into()],
    };
    (endpoint, tokio::spawn(homesm_shelly::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "shelly");
    assert_eq!(h["module"]["setup"][0]["id"], "add");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn command(op: &str, device: &str, part: &str, capability: &str, command: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": part, "capability": capability, "command": command,
        "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
    })
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-shelly-e2e-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_shelly_devices_and_drives_them() {
    let relay = Fake::start(0, Shared::new(PLUS1PM, Some(PASSWORD), false)).await;
    let dimmer = Fake::start(0, Shared::new(DIMMER, None, false)).await;
    // A device that answers `/shelly` but not as a Shelly does.
    let stranger = Fake::start(0, Shared::new(PLUS1PM, None, true)).await;
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

    // ------------------------------------------------ adding a protected relay
    // Without a password the device asks for one; a wrong one ends the
    // conversation with the reason.
    let flow = core.add_by_address().await;
    let s = core.step(&flow, json!({"address": relay.address()})).await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "form", "{s}");
    assert_eq!(s["form"]["required"], json!(["password"]));
    assert!(s["text"].as_str().unwrap().contains("protected by a password"));
    let s = core.step(&flow, json!({"password": "wrong"})).await;
    assert_eq!(s["kind"], "progress");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("did not accept the password"),
        "{s}"
    );
    // The device challenged the request without a password once, and
    // refused the wrong one once: a refused password is not tried again.
    assert_eq!(*relay.shared.refused.lock().unwrap(), 2);

    let flow = core.add_by_address().await;
    let s = core
        .step(&flow, json!({"address": relay.address(), "password": PASSWORD}))
        .await;
    assert_eq!(s["kind"], "progress");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Kitchen");

    // It appears, connects with its password and reports its state.
    core.wait("inventory.changed", |p| p["added"][0]["device"] == RELAY)
        .await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == RELAY && p["updated"][0]["availability"] == "online"
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, RELAY, "onoff", "on").is_some_and(|r| r["data"] == false)
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let dev = &inv["devices"][0];
    assert_eq!(dev["availability"], "online");
    assert_eq!(
        dev["identifiers"][0],
        json!({"scheme": "mac", "value": "44:17:93:d6:97:18"})
    );
    assert_eq!(dev["maker"], "Shelly");
    assert_eq!(dev["model"], "Plus 1PM");
    assert_eq!(dev["model_id"], "SNSW-001P16EU");
    assert_eq!(dev["versions"]["software"], "1.4.4");
    assert_eq!(dev["kind"], "switch");
    let parts: Vec<&str> = dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, vec!["switch_0", "input_0", "device"]);
    assert_eq!(dev["parts"][0]["label"], "Kitchen");
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, RELAY, "energy_meter", "imported").unwrap()["data"],
        1234.567
    );
    assert_eq!(
        reading(&values, RELAY, "power_measurement", "voltage").unwrap()["data"],
        231.4
    );
    assert_eq!(
        reading(&values, RELAY, "signal", "strength").unwrap()["data"],
        -58.0
    );

    // ------------------------------------------------ commands and outcomes
    core.ok(
        "command",
        command("op_1", RELAY, "switch_0", "onoff", "turn_on", json!({})),
    )
    .await;
    let (at_value, changed) = core
        .wait("values.changed", |p| {
            reading(p, RELAY, "onoff", "on").is_some_and(|r| r["data"] == true)
        })
        .await;
    assert_eq!(
        reading(&changed, RELAY, "onoff", "on").unwrap()["cause"]["id"],
        "p_owner"
    );
    let (at_op, op) = core.wait("operation.updated", |p| p["op"] == "op_1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The device reported on.");
    assert!(at_value < at_op);
    assert_eq!(
        relay.last(),
        json!({"method": "Switch.Set", "params": {"id": 0, "on": true}})
    );
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, RELAY, "power_measurement", "power").unwrap()["data"],
        12.3
    );

    core.ok(
        "command",
        command("op_2", RELAY, "switch_0", "onoff", "toggle", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_2").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(relay.last()["method"], "Switch.Toggle");
    core.wait("values.changed", |p| {
        reading(p, RELAY, "onoff", "on").is_some_and(|r| r["data"] == false)
    })
    .await;

    // Turning off what is off: the device reports nothing new, and its
    // answer confirms it.
    core.ok(
        "command",
        command("op_2b", RELAY, "switch_0", "onoff", "turn_off", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_2b").await;
    assert_eq!(op["state"], "confirmed", "{op}");

    // Refused before anything is sent.
    let sent = relay.shared.received.lock().unwrap().len();
    let e = core
        .call(
            "command",
            command("op_x1", RELAY, "switch_0", "onoff", "turn_on", json!({"x": 1})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call(
            "command",
            command("op_x2", RELAY, "switch_0", "onoff", "explode", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    let e = core
        .call(
            "command",
            command(
                "op_x3",
                RELAY,
                "switch_0",
                "level",
                "set_level",
                json!({"level": 5}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    assert_eq!(relay.shared.received.lock().unwrap().len(), sent);

    // The device refuses: failed, with its own message.
    *relay.shared.refuse.lock().unwrap() = Some((-109, "Overpower protection is on".into()));
    core.ok(
        "command",
        command("op_3", RELAY, "switch_0", "onoff", "turn_on", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_3").await;
    assert_eq!(op["state"], "failed", "{op}");
    assert!(
        op["error"]
            .as_str()
            .unwrap()
            .contains("Overpower protection is on"),
        "{op}"
    );

    // No answer before the deadline: unknown.
    *relay.shared.mute.lock().unwrap() = true;
    let mut c = command("op_4", RELAY, "switch_0", "onoff", "turn_on", json!({}));
    c["deadline_ms"] = json!(400);
    core.ok("command", c).await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_4").await;
    assert_eq!(op["state"], "unknown", "{op}");
    *relay.shared.mute.lock().unwrap() = false;

    // ------------------------------------------------ the button and the device's own changes
    relay.press(&["btn_down", "btn_up", "single_push"]);
    let (_, ev) = core.wait("events", |p| event(p, "pressed").is_some()).await;
    assert!(event(&ev, "pressed").unwrap().get("data").is_none());
    relay.press(&["btn_down", "btn_up", "btn_down", "btn_up", "double_push"]);
    let (_, ev) = core.wait("events", |p| event(p, "multi_pressed").is_some()).await;
    assert_eq!(event(&ev, "multi_pressed").unwrap()["data"]["count"], 2.0);
    relay.press(&["btn_down", "long_push", "btn_up"]);
    core.wait("events", |p| event(p, "long_pressed").is_some()).await;
    core.wait("events", |p| event(p, "released").is_some()).await;

    // Someone presses the relay's own button: pushed, not polled, no cause.
    relay.notify(
        "NotifyStatus",
        json!({"ts": 1731012003.0, "switch:0": {"id": 0, "output": true, "source": "button"}}),
    );
    core.wait("values.changed", |p| {
        reading(p, RELAY, "onoff", "on").is_some_and(|r| r["data"] == true && r.get("cause").is_none())
    })
    .await;
    relay.notify(
        "NotifyStatus",
        json!({"ts": 1731012004.0, "switch:0": {"id": 0, "apower": 61.5, "current": 0.27}}),
    );
    core.wait("values.changed", |p| {
        reading(p, RELAY, "power_measurement", "power").is_some_and(|r| r["data"] == 61.5)
    })
    .await;

    // The input is set to a switch in the Shelly app: the module reads the
    // configuration again and the button part goes.
    relay.shared.config.lock().unwrap()["input:0"]["type"] = json!("switch");
    relay.notify(
        "NotifyEvent",
        json!({"ts": 1731012005.0, "events": [{"component": "input:0", "id": 0, "event": "config_changed", "restart_required": false, "ts": 1731012005.0, "cfg_rev": 11}]}),
    );
    let (_, upd) = core
        .wait("inventory.changed", |p| {
            p["updated"][0]["device"] == RELAY
                && p["updated"][0]["parts"].as_array().is_some_and(|a| a.len() == 2)
        })
        .await;
    assert_eq!(upd["updated"][0]["parts"][1]["part"], "device");

    // ------------------------------------------------ a dimmer without a password
    let flow = core.add_by_address().await;
    let s = core.step(&flow, json!({"address": dimmer.address()})).await;
    assert_eq!(s["kind"], "progress");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Dimmer G3");
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == DIMMER_ID && p["updated"][0]["availability"] == "online"
    })
    .await;
    core.ok(
        "command",
        command(
            "op_5",
            DIMMER_ID,
            "light_0",
            "level",
            "set_level",
            json!({"level": 75, "transition": "PT1S"}),
        ),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_5").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(
        op["evidence"],
        "The device reported that it is fading to on, level 75 %."
    );
    assert_eq!(
        dimmer.last(),
        json!({"method": "Light.Set", "params": {"id": 0, "on": true, "brightness": 75, "transition_duration": 1.0}})
    );
    let (_, changed) = core
        .wait("values.changed", |p| {
            reading(p, DIMMER_ID, "level", "level").is_some_and(|r| r["data"] == 75.0)
        })
        .await;
    assert_eq!(
        reading(&changed, DIMMER_ID, "level", "level").unwrap()["cause"]["id"],
        "p_owner",
        "the end of the fade is the command's doing"
    );
    let e = core
        .call(
            "command",
            command(
                "op_x4",
                DIMMER_ID,
                "light_0",
                "level",
                "set_level",
                json!({"level": 120}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);

    // ------------------------------------------------ not a Shelly
    let flow = core.add_by_address().await;
    core.step(&flow, json!({"address": stranger.address()})).await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "error");
    assert!(s["text"].as_str().unwrap().contains("not as a Shelly"), "{s}");

    // ------------------------------------------------ a Plus 2PM driving a shutter
    let cover = Fake::start(0, Shared::new(COVER, None, false)).await;
    let flow = core.add_by_address().await;
    core.step(&flow, json!({"address": cover.address()})).await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Plus 2PM");
    let (_, upd) = core
        .wait("inventory.changed", |p| {
            p["updated"][0]["device"] == COVER_ID && p["updated"][0]["availability"] == "online"
        })
        .await;
    let dev = &upd["updated"][0];
    assert_eq!(dev["kind"], "shutter");
    assert_eq!(dev["parts"][0]["part"], "cover_0");
    assert_eq!(dev["parts"][0]["kind"], "shutter");
    assert_eq!(
        dev["parts"][0]["capabilities"][0],
        json!({"capability": "window_covering", "features": ["position"], "values": ["position", "moving"]})
    );
    // It moves to 30 %: moving, halfway, there; confirmed when the
    // position arrives, not before.
    core.ok(
        "command",
        command(
            "op_c1",
            COVER_ID,
            "cover_0",
            "window_covering",
            "set_position",
            json!({"position": 30}),
        ),
    )
    .await;
    let (at_moving, changed) = core
        .wait("values.changed", |p| {
            reading(p, COVER_ID, "window_covering", "moving").is_some_and(|r| r["data"] == "closing")
        })
        .await;
    assert_eq!(
        reading(&changed, COVER_ID, "window_covering", "moving").unwrap()["cause"]["id"],
        "p_owner"
    );
    let (at_halfway, _) = core
        .wait("values.changed", |p| {
            reading(p, COVER_ID, "window_covering", "position").is_some_and(|r| r["data"] == 65.0)
        })
        .await;
    let (at_there, changed) = core
        .wait("values.changed", |p| {
            reading(p, COVER_ID, "window_covering", "position").is_some_and(|r| r["data"] == 30.0)
        })
        .await;
    assert_eq!(
        reading(&changed, COVER_ID, "window_covering", "position").unwrap()["cause"]["id"],
        "p_owner"
    );
    let (at_op, op) = core.wait("operation.updated", |p| p["op"] == "op_c1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The device reported position 30 %.");
    assert!(at_moving < at_halfway && at_halfway < at_there && at_there < at_op);
    assert_eq!(
        cover.last(),
        json!({"method": "Cover.GoToPosition", "params": {"id": 0, "pos": 30}})
    );
    // Stopping a cover at rest: its answer confirms it. Open: confirmed
    // when it is open.
    core.ok(
        "command",
        command("op_c2", COVER_ID, "cover_0", "window_covering", "stop", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_c2").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    core.ok(
        "command",
        command("op_c3", COVER_ID, "cover_0", "window_covering", "open", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_c3").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The device reported open.");
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, COVER_ID, "window_covering", "position").unwrap()["data"],
        100.0
    );
    assert_eq!(
        reading(&values, COVER_ID, "power_measurement", "power").unwrap()["data"],
        0.0
    );
    // A move that outlasts the deadline: sent, saying where it goes.
    let mut c = command(
        "op_c4",
        COVER_ID,
        "cover_0",
        "window_covering",
        "close",
        json!({}),
    );
    c["deadline_ms"] = json!(100);
    core.ok("command", c).await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_c4").await;
    assert_eq!(op["state"], "sent", "{op}");
    assert_eq!(
        op["evidence"],
        "The device reported that it is closing, but had not arrived by the deadline."
    );
    let e = core
        .call(
            "command",
            command(
                "op_c5",
                COVER_ID,
                "cover_0",
                "window_covering",
                "set_tilt",
                json!({"tilt": 20}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002, "a shutter without slats does not tilt");
    let e = core
        .call(
            "command",
            command(
                "op_c6",
                COVER_ID,
                "cover_0",
                "window_covering",
                "set_position",
                json!({"position": 130}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);

    // ------------------------------------------------ the relay loses power, and comes back
    let (port, shared) = relay.stop();
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == RELAY && p["updated"][0]["availability"] == "offline"
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, RELAY, "onoff", "on").is_some_and(|r| r["quality"] == "unavailable")
    })
    .await;
    core.ok(
        "command",
        command("op_6", RELAY, "switch_0", "onoff", "turn_on", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_6").await;
    assert_eq!(op["state"], "failed");
    let relay = Fake::start(port, shared).await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == RELAY && p["updated"][0]["availability"] == "online"
    })
    .await;
    core.ok(
        "command",
        command("op_7", RELAY, "switch_0", "onoff", "turn_off", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_7").await;
    assert_eq!(op["state"], "confirmed", "{op}");

    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    // ------------------------------------------------ started again
    // Both devices are there under the same ids, described as before even
    // while they connect; the relay connects with the kept password.
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains(RELAY) && !secrets.contains(PASSWORD));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    let mut ids: Vec<&str> = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap())
        .collect();
    ids.sort();
    assert_eq!(ids, vec![DIMMER_ID, RELAY, COVER_ID]);
    let mut on = None;
    for _ in 0..100 {
        let values = core.ok("values.snapshot", json!({})).await;
        on = reading(&values, RELAY, "onoff", "on")
            .filter(|r| r["quality"] == "fresh")
            .map(|r| r["data"].clone());
        if on.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(on, Some(json!(false)));

    // Removed: gone from the inventory and from both files.
    core.ok("device.remove", json!({"device": RELAY})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == RELAY).await;
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(!text.contains(RELAY) && text.contains(DIMMER_ID));
    let text = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!text.contains(RELAY));
    let backup = dir.join("backup");
    let b = core
        .ok("backup", json!({"folder": backup.to_string_lossy()}))
        .await;
    let files: Vec<&str> = b["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(files.contains(&"devices.json"), "{files:?}");
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop((relay, dimmer, stranger, cover));
    let _ = std::fs::remove_dir_all(&dir);
}
