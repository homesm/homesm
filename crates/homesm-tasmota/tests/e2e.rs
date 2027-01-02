//! The Tasmota module end to end, against a fake Tasmota plug on a local
//! port that answers `/cm?cmnd=…` with its web password as the firmware
//! does, and a tiny fake MQTT broker (MQTT 3.1.1: CONNECT, SUBSCRIBE with
//! `+`, UNSUBSCRIBE, PUBLISH at QoS 0, PINGREQ, retained messages), or
//! HomeSM's own broker (mqttsm) on a socket. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedReadHalf;
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const PLUG: &str = include_str!("fixtures/plug_pow.json");
const PASSWORD: &str = "web&secret";
const ID: &str = "tasmota_cc50e31bba5c";
const TOPIC: &str = "tasmota_1BBA5C";

// ------------------------------------------------------------ the fake plug

#[derive(Default)]
struct PlugState {
    on: bool,
    mqtt_host: String,
    /// Commands asked with the right password.
    asked: Vec<String>,
}

#[derive(Clone)]
struct Plug {
    fixture: Arc<Value>,
    state: Arc<Mutex<PlugState>>,
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 1 {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

impl Plug {
    fn new() -> Plug {
        Plug {
            fixture: Arc::new(serde_json::from_str(PLUG).unwrap()),
            state: Arc::new(Mutex::new(PlugState {
                on: true,
                mqtt_host: "192.168.1.10".into(),
                ..Default::default()
            })),
        }
    }

    fn asked(&self, command: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .asked
            .iter()
            .filter(|c| *c == command)
            .count()
    }

    fn answer(&self, path: &str) -> (&'static str, String) {
        let Some(query) = path.strip_prefix("/cm?") else {
            return ("404 Not Found", String::new());
        };
        let q: HashMap<String, String> = query
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.to_owned(), decode(v)))
            .collect();
        if q.get("user").map(String::as_str) != Some("admin")
            || q.get("password").map(String::as_str) != Some(PASSWORD)
        {
            return ("401 Unauthorized", String::new());
        }
        let cmnd = q.get("cmnd").cloned().unwrap_or_default();
        let mut st = self.state.lock().unwrap();
        st.asked.push(cmnd.clone());
        let on = |b: bool| if b { "ON" } else { "OFF" };
        let mut sts = self.fixture["StatusSTS"].clone();
        sts["POWER"] = json!(on(st.on));
        let body = match cmnd.as_str() {
            "Status 0" => {
                let mut v = (*self.fixture).clone();
                v["StatusSTS"] = sts;
                v["StatusMQT"]["MqttHost"] = json!(st.mqtt_host);
                v
            }
            "FullTopic" => json!({"FullTopic": "%prefix%/%topic%/"}),
            "State" => sts,
            "Status 10" => json!({"StatusSNS": self.fixture["StatusSNS"]}),
            "Power1 ON" => {
                st.on = true;
                json!({"POWER": "ON"})
            }
            "Power1 OFF" => {
                st.on = false;
                json!({"POWER": "OFF"})
            }
            "Power1 TOGGLE" => {
                st.on = !st.on;
                json!({"POWER": on(st.on)})
            }
            c if c.starts_with("Backlog ") => {
                for part in c["Backlog ".len()..].split(';') {
                    if let Some(h) = part.trim().strip_prefix("MqttHost ") {
                        st.mqtt_host = h.to_owned();
                    }
                }
                // What the firmware answers to a backlog over HTTP.
                json!({"WARNING": "Enable weblog 2 if response expected"})
            }
            _ => json!({"Command": "Unknown"}),
        };
        ("200 OK", body.to_string())
    }
}

async fn serve(mut stream: TcpStream, plug: Plug) {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") && buf.len() < 8192 {
        if stream.read(&mut byte).await.unwrap_or(0) == 0 {
            return;
        }
        buf.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let (status, body) = plug.answer(&path);
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(answer.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn start_plug(plug: Plug) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(serve(s, plug.clone()));
        }
    });
    (port, task)
}

// ------------------------------------------------------------ the fake broker

#[derive(Default)]
struct BrokerState {
    retained: HashMap<String, Vec<u8>>,
    clients: Vec<(HashSet<String>, mpsc::UnboundedSender<Vec<u8>>)>,
}

fn remaining(mut n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut b = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            b |= 0x80;
        }
        out.push(b);
        if n == 0 {
            return out;
        }
    }
}

fn publish_packet(topic: &str, payload: &[u8], retain: bool) -> Vec<u8> {
    let mut body = (topic.len() as u16).to_be_bytes().to_vec();
    body.extend_from_slice(topic.as_bytes());
    body.extend_from_slice(payload);
    let mut p = vec![0x30 | u8::from(retain)];
    p.extend(remaining(body.len()));
    p.extend(body);
    p
}

/// A topic filter with `+` for one level.
fn matches(filter: &str, topic: &str) -> bool {
    let f: Vec<&str> = filter.split('/').collect();
    let t: Vec<&str> = topic.split('/').collect();
    f.len() == t.len() && f.iter().zip(&t).all(|(a, b)| *a == "+" || a == b)
}

fn route(state: &mut BrokerState, topic: &str, payload: &[u8], retain: bool) {
    if retain {
        state.retained.insert(topic.to_owned(), payload.to_vec());
    }
    for (subs, tx) in &state.clients {
        if subs.iter().any(|f| matches(f, topic)) {
            let _ = tx.send(publish_packet(topic, payload, false));
        }
    }
}

async fn read_packet(rd: &mut OwnedReadHalf) -> Option<(u8, Vec<u8>)> {
    let mut first = [0u8; 1];
    rd.read_exact(&mut first).await.ok()?;
    let (mut len, mut shift) = (0usize, 0);
    loop {
        let mut b = [0u8; 1];
        rd.read_exact(&mut b).await.ok()?;
        len |= ((b[0] & 0x7F) as usize) << shift;
        shift += 7;
        if b[0] & 0x80 == 0 {
            break;
        }
    }
    let mut body = vec![0u8; len];
    rd.read_exact(&mut body).await.ok()?;
    Some((first[0], body))
}

fn text(body: &[u8], at: &mut usize) -> String {
    let n = u16::from_be_bytes([body[*at], body[*at + 1]]) as usize;
    let s = String::from_utf8_lossy(&body[*at + 2..*at + 2 + n]).to_string();
    *at += 2 + n;
    s
}

async fn client(
    mut rd: OwnedReadHalf,
    me: usize,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    state: Arc<Mutex<BrokerState>>,
) {
    while let Some((head, body)) = read_packet(&mut rd).await {
        let mut st = state.lock().unwrap();
        match head >> 4 {
            1 => drop(tx.send(vec![0x20, 2, 0, 0])),
            3 => {
                let mut at = 0;
                let topic = text(&body, &mut at);
                let payload = body[at..].to_vec();
                route(&mut st, &topic, &payload, head & 1 == 1);
            }
            8 => {
                let mut at = 2;
                let mut topics = Vec::new();
                while at < body.len() {
                    topics.push(text(&body, &mut at));
                    at += 1;
                }
                let mut ack = vec![0x90];
                ack.extend(remaining(2 + topics.len()));
                ack.extend_from_slice(&body[..2]);
                ack.extend(std::iter::repeat_n(0u8, topics.len()));
                let _ = tx.send(ack);
                for f in topics {
                    for (t, p) in &st.retained {
                        if matches(&f, t) {
                            let _ = tx.send(publish_packet(t, p, true));
                        }
                    }
                    st.clients[me].0.insert(f);
                }
            }
            10 => {
                let mut at = 2;
                while at < body.len() {
                    let t = text(&body, &mut at);
                    st.clients[me].0.remove(&t);
                }
                let _ = tx.send(vec![0xB0, 2, body[0], body[1]]);
            }
            12 => drop(tx.send(vec![0xD0, 0])),
            14 => return,
            _ => {}
        }
    }
}

struct Broker {
    addr: SocketAddr,
    state: Arc<Mutex<BrokerState>>,
    task: JoinHandle<()>,
}

impl Broker {
    fn start() -> Broker {
        let state = Arc::new(Mutex::new(BrokerState::default()));
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_reuseaddr(true).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = socket.listen(16).unwrap();
        let addr = listener.local_addr().unwrap();
        let st = state.clone();
        let task = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            while let Ok((s, _)) = listener.accept().await {
                let (rd, mut wr) = s.into_split();
                let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
                let me = {
                    let mut g = st.lock().unwrap();
                    g.clients.push((HashSet::new(), tx.clone()));
                    g.clients.len() - 1
                };
                tasks.spawn(async move {
                    while let Some(p) = rx.recv().await {
                        if wr.write_all(&p).await.is_err() {
                            return;
                        }
                    }
                });
                tasks.spawn(client(rd, me, tx, st.clone()));
            }
        });
        Broker { addr, state, task }
    }

    /// The plug publishes on the broker.
    fn publish(&self, topic: &str, payload: &str, retain: bool) {
        route(&mut self.state.lock().unwrap(), topic, payload.as_bytes(), retain);
    }

    fn subscribed(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .clients
            .iter()
            .any(|(s, _)| s.contains(&format!("tele/{TOPIC}/+")))
    }

    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
        self.state.lock().unwrap().clients.clear();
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

    async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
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
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    async fn moved(&mut self, flow: &Value) -> Value {
        let upd = self.wait("setup.updated", |p| p["flow_id"] == *flow).await;
        upd["step"].clone()
    }

    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }
}

fn reading<'a>(params: &'a Value, capability: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .find(|r| r["device"] == ID && r["capability"] == capability && r["value"] == value)
}

fn command(op: &str, command: &str) -> Value {
    json!({
        "op": op, "device": ID, "part": "relay_1", "capability": "onoff", "command": command,
        "args": {}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
    })
}

fn start(dir: &Path) -> (String, JoinHandle<std::io::Result<()>>) {
    start_with(dir, &[])
}

fn start_with(dir: &Path, more: &[&str]) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "tasmota");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: ["--discovery-ms", "300", "--poll-ms", "300"]
            .iter()
            .chain(more)
            .map(|s| s.to_string())
            .collect(),
    };
    (endpoint, tokio::spawn(homesm_tasmota::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "tasmota");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-tasmota-e2e-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_a_tasmota_plug_reads_it_over_http_then_hears_it_over_mqtt() {
    let plug = Plug::new();
    let (port, plug_task) = start_plug(plug.clone()).await;
    let address = format!("127.0.0.1:{port}");
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

    // ------------------------------------------------ added with its web password
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].clone();
    let pick = core.moved(&flow).await;
    assert_eq!(pick["kind"], "choice", "{pick}");
    core.step(&flow, json!({"choice": "address"})).await;
    core.step(&flow, json!({"address": address})).await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "form", "{s}");
    assert!(s["text"].as_str().unwrap().contains("web password"), "{s}");
    core.step(&flow, json!({"password": "wrong"})).await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("did not accept the password")
    );

    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].clone();
    core.moved(&flow).await;
    core.step(&flow, json!({"choice": "address"})).await;
    core.step(&flow, json!({"address": address, "password": PASSWORD}))
        .await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Kettle");
    assert!(
        s["text"].as_str().unwrap().contains("read every 30 seconds"),
        "{s}"
    );

    core.wait("inventory.changed", |p| p["added"][0]["device"] == ID)
        .await;
    core.wait("values.changed", |p| {
        reading(p, "power_measurement", "power").is_some_and(|r| r["data"] == 1835.0)
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let dev = &inv["devices"][0];
    assert_eq!(dev["availability"], "online", "{dev}");
    assert_eq!(dev["model"], "Tasmota");
    assert_eq!(dev["model_id"], "ESP8266EX");
    assert_eq!(dev["versions"]["software"], "14.2.0");
    assert_eq!(dev["kind"], "switch");
    assert_eq!(dev["parts"][0]["part"], "relay_1");
    assert_eq!(dev["parts"][0]["label"], "Kettle");
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, "energy_meter", "imported").unwrap()["data"],
        6294.0
    );
    assert_eq!(reading(&values, "onoff", "on").unwrap()["data"], true);

    // ------------------------------------------------ read over HTTP on a timer
    // Switched by its own button: the next read shows it.
    plug.state.lock().unwrap().on = false;
    core.wait("values.changed", |p| {
        reading(p, "onoff", "on").is_some_and(|r| r["data"] == false)
    })
    .await;
    assert!(plug.asked("State") >= 1);
    assert!(plug.asked("Status 10") >= 1, "it has an energy meter");

    // ------------------------------------------------ commands over HTTP
    core.ok("command", command("op_on", "turn_on")).await;
    let op = core.wait("operation.updated", |p| p["op"] == "op_on").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The device reported on.");
    assert_eq!(plug.asked("Power1 ON"), 1);
    core.ok("command", command("op_tg", "toggle")).await;
    let op = core.wait("operation.updated", |p| p["op"] == "op_tg").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(!plug.state.lock().unwrap().on);
    let e = core
        .call(
            "command",
            json!({"op": "op_x", "device": ID, "part": "relay_1", "capability": "level",
                "command": "set_level", "args": {"level": 3}, "deadline_ms": 5000,
                "cause": {"by": "person", "id": "p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // ------------------------------------------------ a broker: pushed over MQTT
    let broker = Broker::start();
    plug.state.lock().unwrap().mqtt_host = "127.0.0.1".into();
    // Its last will, retained, as the plug leaves it on the broker.
    broker.publish(&format!("tele/{TOPIC}/LWT"), "Online", true);
    let s = core.ok("setup.start", json!({"flow": "broker"})).await;
    let flow = s["flow_id"].clone();
    assert_eq!(s["step"]["kind"], "form");
    let s = core
        .step(
            &flow,
            json!({"host": "127.0.0.1", "port": broker.addr.port(), "user": "", "password": ""}),
        )
        .await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    // The device is read again (its broker is now this one) when the module
    // restarts or the device is added again; adding it again here.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].clone();
    core.moved(&flow).await;
    core.step(&flow, json!({"choice": "address"})).await;
    core.step(&flow, json!({"address": address, "password": PASSWORD}))
        .await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["title"].as_str().unwrap().contains("already here"), "{s}");
    for _ in 0..100 {
        if broker.subscribed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(broker.subscribed(), "the module follows the plug's topics");
    tokio::time::sleep(Duration::from_millis(400)).await;
    // No longer read on a timer.
    let reads = plug.asked("State");
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(plug.asked("State"), reads, "nothing is polled while MQTT pushes");
    broker.publish(&format!("stat/{TOPIC}/POWER"), "ON", false);
    core.wait("values.changed", |p| {
        reading(p, "onoff", "on").is_some_and(|r| r["data"] == true)
    })
    .await;
    broker.publish(
        &format!("tele/{TOPIC}/SENSOR"),
        r#"{"Time":"2026-11-07T23:30:00","ENERGY":{"Total":6.3,"Power":12.5,"Voltage":229,"Current":0.08}}"#,
        false,
    );
    core.wait("values.changed", |p| {
        reading(p, "power_measurement", "power").is_some_and(|r| r["data"] == 12.5)
    })
    .await;
    broker.publish(&format!("tele/{TOPIC}/LWT"), "Offline", true);
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == ID && p["updated"][0]["availability"] == "offline"
    })
    .await;
    broker.publish(&format!("tele/{TOPIC}/LWT"), "Online", true);
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == ID && p["updated"][0]["availability"] == "online"
    })
    .await;
    // Commands still go over HTTP.
    core.ok("command", command("op_off", "turn_off")).await;
    let op = core.wait("operation.updated", |p| p["op"] == "op_off").await;
    assert_eq!(op["state"], "confirmed", "{op}");

    // ------------------------------------------------ the broker goes away
    // The plug is read over HTTP again.
    broker.stop().await;
    let reads = plug.asked("State");
    let mut polled = false;
    for _ in 0..100 {
        if plug.asked("State") > reads {
            polled = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(polled, "read over HTTP while the broker is away");
    let health = core.ok("health", json!({})).await;
    assert_eq!(health["state"], "degraded", "{health}");
    assert_eq!(health["networks"][0]["id"], "mqtt");

    // ------------------------------------------------ a restart, removal
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(text.contains(ID) && text.contains("\"port\""), "{text}");
    let status0 = plug.asked("Status 0");
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 1);
    for _ in 0..100 {
        if plug.asked("Status 0") > status0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        plug.asked("Status 0") > status0,
        "read again with its kept password"
    );
    core.ok("device.remove", json!({"device": ID})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == ID).await;
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(!text.contains(ID));
    let b = core
        .ok("backup", json!({"folder": dir.join("backup").to_string_lossy()}))
        .await;
    assert!(
        b["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "devices.json")
    );
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    plug_task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------ HomeSM's own broker

/// mqttsm on a socket, its control topic answered as its module role
/// answers it: an account set gets a new password, and is removed.
#[cfg(unix)]
struct Home {
    addr: SocketAddr,
    /// The accounts' names, as they are now.
    names: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    stop: tokio::sync::oneshot::Sender<()>,
    task: JoinHandle<()>,
}

#[cfg(unix)]
async fn home_broker(sock: PathBuf) -> Home {
    use homesm_mqttsm::{AccountConfig, Broker, Limits, Rules, Settings, sha256_secret};
    let mut b = Broker::bind(Settings {
        listen: vec!["127.0.0.1:0".parse().unwrap()],
        unix: Some(sock),
        data: None,
        limits: Limits::default(),
        rules: Rules::default(),
        accounts: Vec::new(),
    })
    .await
    .unwrap();
    let addr = b.local_addrs()[0];
    let mut requests = b.control_requests();
    let handle = b.handle();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let names = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = names.clone();
    let task = tokio::task::spawn_local(async move {
        let run = b.run(async {
            let _ = stopped.await;
        });
        tokio::pin!(run);
        let mut accounts: Vec<AccountConfig> = Vec::new();
        loop {
            tokio::select! {
                _ = &mut run => break,
                Some(req) = requests.recv() => {
                    let req: Value = serde_json::from_slice(&req).unwrap();
                    let mut answer = json!({"request": req["request"], "ok": true});
                    match req["command"].as_str().unwrap() {
                        "set_account" => {
                            let a = &req["account"];
                            let name = a["name"].as_str().unwrap().to_owned();
                            let list = |k: &str| -> Vec<String> {
                                a[k].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
                            };
                            let password = homesm_base::ids::secret(32);
                            accounts.retain(|x| x.name != name);
                            accounts.push(AccountConfig {
                                name: name.clone(),
                                password: sha256_secret(password.as_bytes()),
                                publish: list("publish"),
                                subscribe: list("subscribe"),
                                max_packet: None,
                                note: String::new(),
                            });
                            answer["account"] = name.into();
                            answer["password"] = password.into();
                            answer["port"] = addr.port().into();
                        }
                        "remove_account" => {
                            let before = accounts.len();
                            accounts.retain(|x| x.name != req["name"].as_str().unwrap());
                            answer["removed"] = (before != accounts.len()).into();
                        }
                        other => panic!("no command {other}"),
                    }
                    handle.set_accounts(&accounts).unwrap();
                    *seen.borrow_mut() = accounts.iter().map(|a| a.name.clone()).collect();
                    handle.publish(req["reply"].as_str().unwrap(), answer.to_string().as_bytes());
                }
            }
        }
    });
    Home {
        addr,
        names,
        stop,
        task,
    }
}

/// With HomeSM's own broker set, a plug added is offered the move to it
/// (its own broker first, as it has one); moved, it gets a login of its
/// own in one backlog, reports through the broker with it, and the login
/// goes with the plug.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn a_plug_added_is_moved_to_homesms_own_broker_with_a_login_of_its_own() {
    use homesm_mqtt::client::{self, Address, Event, Options};
    tokio::task::LocalSet::new()
        .run_until(async {
            let plug = Plug::new();
            let (port, plug_task) = start_plug(plug.clone()).await;
            let address = format!("127.0.0.1:{port}");
            let dir = temp();
            std::fs::create_dir_all(&dir).unwrap();
            let sock = dir.join("mqttsm.sock");
            let home = home_broker(sock.clone()).await;
            let (endpoint, module) = start_with(&dir, &["--mqtt", sock.to_str().unwrap()]);
            let (mut core, _) = begin(&endpoint).await;

            // ------------------------------------------ HomeSM's broker set
            let s = core.ok("setup.start", json!({"flow": "broker"})).await;
            let flow = s["flow_id"].clone();
            assert_eq!(s["step"]["kind"], "choice", "{s}");
            core.step(&flow, json!({"choice": "home"})).await;
            let s = core.moved(&flow).await;
            assert_eq!(s["kind"], "done", "{s}");
            let mut up = false;
            for _ in 0..100 {
                let h = core.ok("health", json!({})).await;
                if h["networks"][0]["state"] == "running" {
                    up = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(up, "the module is connected to HomeSM's broker");

            // ------------------------------------------ added, and moved
            let s = core.ok("setup.start", json!({"flow": "add"})).await;
            let flow = s["flow_id"].clone();
            core.moved(&flow).await;
            core.step(&flow, json!({"choice": "address"})).await;
            core.step(&flow, json!({"address": address, "password": PASSWORD}))
                .await;
            let s = core.moved(&flow).await;
            assert_eq!(s["kind"], "choice", "{s}");
            assert_eq!(s["title"], "Report through HomeSM's MQTT broker?");
            assert!(s["text"].as_str().unwrap().contains("192.168.1.10"), "{s}");
            assert_eq!(s["choices"][0]["id"], "no", "the broker it has comes first");
            let s = core.step(&flow, json!({"choice": "yes"})).await;
            assert_eq!(s["kind"], "progress", "{s}");
            let s = core.moved(&flow).await;
            assert_eq!(s["kind"], "done", "{s}");
            assert_eq!(s["title"], "Added Kettle");
            let text = s["text"].as_str().unwrap().to_owned();
            let Some(machine) = homesm_modkit::lan::default_route_ipv4() else {
                // No network address to give the plug: added over HTTP.
                assert!(text.contains("was not moved"), "{text}");
                assert!(home.names.borrow().is_empty());
                return;
            };
            assert!(text.contains("reports through HomeSM's MQTT broker"), "{text}");
            assert!(text.contains("come through the MQTT broker"), "{text}");
            let backlog = plug
                .state
                .lock()
                .unwrap()
                .asked
                .iter()
                .find(|c| c.starts_with("Backlog "))
                .cloned()
                .expect("one backlog");
            let set: HashMap<&str, &str> = backlog["Backlog ".len()..]
                .split(';')
                .filter_map(|p| p.trim().split_once(' '))
                .collect();
            assert_eq!(set["SetOption3"], "1");
            assert_eq!(set["MqttHost"], machine.to_string());
            assert_eq!(set["MqttPort"], home.addr.port().to_string());
            assert_eq!(set["MqttUser"], "tasmota-cc50e31bba5c");
            assert_eq!(set["MqttPassword"].len(), 32);
            assert_eq!(*home.names.borrow(), vec!["tasmota-cc50e31bba5c".to_owned()]);

            // ------------------------------------------ the plug reports with it
            let login = Options::new(
                "DVES_1BBA5C",
                Address::Tcp {
                    host: "127.0.0.1".into(),
                    port: home.addr.port(),
                },
            )
            .credentials(set["MqttUser"], set["MqttPassword"]);
            let (as_plug, mut events) = client::start(login.clone(), 8);
            let ev = tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .unwrap();
            assert_eq!(ev, Some(Event::Connected));
            // Retained, so the module hears it whenever its subscription lands.
            as_plug
                .try_publish(format!("stat/{TOPIC}/POWER"), b"OFF".to_vec(), true)
                .unwrap();
            core.wait("values.changed", |p| {
                reading(p, "onoff", "on").is_some_and(|r| r["data"] == false)
            })
            .await;
            let _ = as_plug.try_disconnect();
            drop(as_plug);

            // ------------------------------------------ removed with its login
            core.ok("device.remove", json!({"device": ID})).await;
            core.wait("inventory.changed", |p| p["removed"][0] == ID).await;
            for _ in 0..100 {
                if home.names.borrow().is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(home.names.borrow().is_empty(), "its account is removed");
            assert!(client::try_connect(&login).await.is_err());

            core.ok("shutdown", json!({})).await;
            tokio::time::timeout(Duration::from_secs(10), module)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let _ = home.stop.send(());
            let _ = home.task.await;
            plug_task.abort();
            let _ = std::fs::remove_dir_all(&dir);
        })
        .await;
}
