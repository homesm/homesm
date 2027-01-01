//! The WLED module end to end, against a fake WLED on a local port that
//! answers `/json/info`, `/json/eff`, `/presets.json` and the WebSocket like
//! WLED 0.14 does. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const INFO: &str = include_str!("fixtures/info.json");
const STATE: &str = include_str!("fixtures/state.json");
const EFF: &str = include_str!("fixtures/eff.json");
const PRESETS: &str = include_str!("fixtures/presets.json");

// ---------------------------------------------------------------- a fake WLED

#[derive(Clone)]
struct Shared {
    state: Arc<Mutex<Value>>,
    received: Arc<Mutex<Vec<Value>>>,
    push: broadcast::Sender<()>,
    stop: broadcast::Sender<()>,
}

struct Fake {
    port: u16,
    shared: Shared,
    server: tokio::task::JoinHandle<()>,
}

/// Changes a state as WLED does for the JSON it accepts.
fn apply(state: &mut Value, cmd: &Value) {
    let mut manual = false;
    match cmd.get("on") {
        Some(Value::Bool(b)) => {
            state["on"] = json!(b);
            manual = true;
        }
        Some(Value::String(t)) if t == "t" => {
            let on = state["on"].as_bool().unwrap_or(false);
            state["on"] = json!(!on);
            manual = true;
        }
        _ => {}
    }
    if let Some(bri) = cmd.get("bri") {
        state["bri"] = bri.clone();
        manual = true;
    }
    if let Some(segs) = cmd["seg"].as_array() {
        for s in segs {
            let id = s["id"].as_u64().unwrap_or(0) as usize;
            for k in ["col", "fx", "sx", "cct"] {
                if let Some(v) = s.get(k) {
                    let v = match (k, v.as_f64()) {
                        ("cct", Some(kelvin)) if kelvin > 255.0 => json!(((kelvin - 1900.0) / 32.0) as u64),
                        _ => v.clone(),
                    };
                    state["seg"][id][k] = v;
                    manual = true;
                }
            }
        }
    }
    if manual {
        state["ps"] = json!(-1);
    }
    if let Some(ps) = cmd.get("ps") {
        let presets: Value = serde_json::from_str(PRESETS).unwrap();
        let p = &presets[ps.to_string()];
        if let Some(bri) = p.get("bri") {
            state["bri"] = bri.clone();
        }
        state["on"] = json!(true);
        state["ps"] = ps.clone();
    }
}

fn full(shared: &Shared) -> String {
    let info: Value = serde_json::from_str(INFO).unwrap();
    json!({"state": *shared.state.lock().unwrap(), "info": info}).to_string()
}

async fn serve(stream: TcpStream, shared: Shared) {
    let mut peek = [0u8; 16];
    let Ok(n) = stream.peek(&mut peek).await else {
        return;
    };
    if peek[..n].starts_with(b"GET /ws") {
        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        let mut push = shared.push.subscribe();
        let mut stop = shared.stop.subscribe();
        if ws.send(Message::text(full(&shared))).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                m = ws.next() => match m {
                    Some(Ok(Message::Text(t))) => {
                        let cmd: Value = serde_json::from_str(t.as_str()).unwrap();
                        shared.received.lock().unwrap().push(cmd.clone());
                        apply(&mut shared.state.lock().unwrap(), &cmd);
                        if ws.send(Message::text(full(&shared))).await.is_err() {
                            return;
                        }
                    }
                    Some(Ok(_)) => {}
                    _ => return,
                },
                _ = push.recv() => {
                    if ws.send(Message::text(full(&shared))).await.is_err() {
                        return;
                    }
                }
                _ = stop.recv() => return,
            }
        }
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
    let (status, body) = match path.as_str() {
        "/json/info" => ("200 OK", INFO.to_owned()),
        "/json/eff" => ("200 OK", EFF.to_owned()),
        "/presets.json" => ("200 OK", PRESETS.to_owned()),
        "/json/state" => ("200 OK", shared.state.lock().unwrap().to_string()),
        _ => ("404 Not Found", "{}".to_owned()),
    };
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(answer.as_bytes()).await;
    let _ = stream.shutdown().await;
}

impl Fake {
    async fn start(port: u16, shared: Option<Shared>) -> Fake {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = shared.unwrap_or_else(|| Shared {
            state: Arc::new(Mutex::new(serde_json::from_str(STATE).unwrap())),
            received: Arc::new(Mutex::new(Vec::new())),
            push: broadcast::channel(16).0,
            stop: broadcast::channel(4).0,
        });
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

    /// Someone changes the light in WLED's own app.
    fn change(&self, f: impl FnOnce(&mut Value)) {
        f(&mut self.shared.state.lock().unwrap());
        let _ = self.shared.push.send(());
    }

    fn last(&self) -> Value {
        self.shared.received.lock().unwrap().last().cloned().unwrap()
    }

    /// The light loses power.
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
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
            let _ = tokio::time::timeout(Duration::from_secs(15), self.read()).await;
        }
    }
}

fn reading<'a>(params: &'a Value, capability: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .find(|r| r["device"] == ID && r["capability"] == capability && r["value"] == value)
}

const ID: &str = "wled_a842e3c3a1b2";

fn start(dir: &Path) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "wled");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec!["--discovery-ms".into(), "300".into()],
    };
    (endpoint, tokio::spawn(homesm_wled::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "wled");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn command(op: &str, capability: &str, command: &str, args: Value) -> Value {
    json!({
        "op": op, "device": ID, "part": "main", "capability": capability, "command": command,
        "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
    })
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-wled-e2e-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_a_light_and_drives_it() {
    let fake = Fake::start(0, None).await;
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

    // The add flow: a search, the list with "Enter an address", the form.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    assert_eq!(s["step"]["kind"], "progress", "{s}");
    let flow = s["flow_id"].clone();
    let (_, upd) = core.wait("setup.updated", |p| p["flow_id"] == flow).await;
    assert_eq!(upd["step"]["kind"], "choice");
    assert!(
        upd["step"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "address")
    );
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"choice": "address"}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "form");
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"address": "127.0.0.1:1"}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "form", "a wrong address asks again: {s}");
    assert!(s["step"]["text"].as_str().unwrap().contains("127.0.0.1:1"));
    let address = format!("127.0.0.1:{}", fake.port);
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"address": address}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "done", "{s}");
    assert_eq!(s["step"]["title"], "Added Bedroom strip");

    // The light appears, connects and reports its state.
    core.wait("inventory.changed", |p| p["added"][0]["device"] == ID)
        .await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "online"
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, "onoff", "on").is_some_and(|r| r["data"] == true)
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let dev = &inv["devices"][0];
    assert_eq!(dev["availability"], "online");
    assert_eq!(
        dev["identifiers"][0],
        json!({"scheme": "mac", "value": "a8:42:e3:c3:a1:b2"})
    );
    assert_eq!(dev["model"], "WLED on ESP32");
    assert_eq!(dev["versions"]["software"], "0.14.4");
    let caps: Vec<&Value> = dev["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .collect();
    let cap = |id: &str| caps.iter().find(|c| c["capability"] == id).copied();
    assert!(
        cap("light_effect").unwrap()["limits"]["effect"]["options"]
            .as_array()
            .unwrap()
            .contains(&json!("Rainbow"))
    );
    assert_eq!(
        cap("stored_scenes").unwrap()["limits"]["current"]["options"],
        json!(["Evening", "Party", "Preset 3"])
    );
    assert!(cap("color_temperature").is_some() && cap("color").is_some() && cap("signal").is_some());
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(reading(&values, "level", "level").unwrap()["data"], 50.0);
    assert_eq!(reading(&values, "signal", "strength").unwrap()["data"], -62.0);

    // A level with a transition: the reading, then the outcome.
    core.ok(
        "command",
        command(
            "op_1",
            "level",
            "set_level",
            json!({"level": 25, "transition": "PT1S"}),
        ),
    )
    .await;
    let (at_value, changed) = core
        .wait("values.changed", |p| {
            reading(p, "level", "level").is_some_and(|r| r["data"] == 25.0)
        })
        .await;
    assert_eq!(
        reading(&changed, "level", "level").unwrap()["cause"]["id"],
        "p_owner"
    );
    let (at_op, op) = core.wait("operation.updated", |p| p["op"] == "op_1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(at_value < at_op);
    assert_eq!(fake.last(), json!({"on": true, "bri": 65, "tt": 10, "v": true}));

    // Effects, presets, white and colour.
    core.ok(
        "command",
        command(
            "op_2",
            "light_effect",
            "set_effect",
            json!({"effect": "Rainbow", "speed": 80}),
        ),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == "op_2" && p["state"] == "confirmed"
    })
    .await;
    assert_eq!(fake.last()["seg"][0]["fx"], 9);
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, "light_effect", "effect").unwrap()["data"],
        "Rainbow"
    );
    assert_eq!(reading(&values, "light_effect", "speed").unwrap()["data"], 80.0);
    core.ok(
        "command",
        command("op_3", "stored_scenes", "recall", json!({"scene": "Evening"})),
    )
    .await;
    core.wait("values.changed", |p| {
        reading(p, "stored_scenes", "current").is_some_and(|r| r["data"] == "Evening")
    })
    .await;
    core.ok(
        "command",
        command(
            "op_4",
            "color_temperature",
            "set_color_temperature",
            json!({"kelvin": 2700}),
        ),
    )
    .await;
    core.wait("values.changed", |p| {
        reading(p, "color_temperature", "kelvin").is_some_and(|r| r["data"] == 2700.0)
    })
    .await;
    core.ok(
        "command",
        command("op_5", "color", "set_color", json!({"color": {"hs": [120, 100]}})),
    )
    .await;
    core.wait("values.changed", |p| {
        reading(p, "color", "color").is_some_and(|r| r["data"]["rgb"] == "#00ff00")
    })
    .await;

    // Refused before anything is sent.
    let e = core
        .call(
            "command",
            command("op_6", "light_effect", "set_effect", json!({"effect": "Disco"})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call("command", command("op_7", "onoff", "explode", json!({})))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // Someone turns it off in the WLED app: pushed, not polled.
    fake.change(|s| s["on"] = json!(false));
    core.wait("values.changed", |p| {
        reading(p, "onoff", "on").is_some_and(|r| r["data"] == false && r.get("cause").is_none())
    })
    .await;

    // The light loses power: offline, values unavailable, commands fail.
    let (port, shared) = fake.stop();
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "offline"
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, "onoff", "on").is_some_and(|r| r["quality"] == "unavailable")
    })
    .await;
    core.ok("command", command("op_8", "onoff", "turn_on", json!({})))
        .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_8").await;
    assert_eq!(op["state"], "failed");

    // It comes back: the module reconnects by itself.
    let fake = Fake::start(port, Some(shared)).await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["availability"] == "online"
    })
    .await;
    core.ok("command", command("op_9", "onoff", "toggle", json!({})))
        .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_9").await;
    assert_eq!(op["state"], "confirmed");
    assert_eq!(fake.last(), json!({"on": "t", "v": true}));

    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    // Started again: the light is there under the same id, described as
    // before even while it connects.
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["device"], ID);
    assert!(
        devices[0]["parts"][0]["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["capability"] == "stored_scenes")
    );
    // Its state is in the snapshot once it has connected.
    let mut on = None;
    for _ in 0..100 {
        let values = core.ok("values.snapshot", json!({})).await;
        on = reading(&values, "onoff", "on").map(|r| r["data"].clone());
        if on.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(on, Some(json!(true)), "toggled on from off");

    // Removed: gone from the inventory and from the file.
    core.ok("device.remove", json!({"device": ID})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == ID).await;
    let text = std::fs::read_to_string(dir.join("data/lights.json")).unwrap();
    assert!(!text.contains(ID));
    let backup = dir.join("backup");
    let b = core
        .ok("backup", json!({"folder": backup.to_string_lossy()}))
        .await;
    assert_eq!(b["files"][0]["path"], "lights.json");
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(fake);
    let _ = std::fs::remove_dir_all(&dir);
}
