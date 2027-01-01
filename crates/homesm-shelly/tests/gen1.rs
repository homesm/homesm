//! The Shelly module's first generation end to end, against fake devices on
//! local ports: each answers `/shelly`, `/settings`, `/status`, `/cit/d`
//! and `/relay/0` over HTTP, with basic authentication when its login is
//! on, and sends CoIoT reports (CoAP code 0.30 to `/cit/s`) to the port the
//! module listens on. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const PM: &str = include_str!("fixtures/gen1_1pm.json");
const HT: &str = include_str!("fixtures/gen1_ht.json");
/// `admin:kitchen-secret`, as basic authentication sends it.
const LOGIN: &str = "Basic YWRtaW46a2l0Y2hlbi1zZWNyZXQ=";
const RELAY: &str = "shelly_a4cf12f45678";
const HT_ID: &str = "shelly_5c2b3d4e5f60";

// ------------------------------------------------------------ fake devices

#[derive(Default)]
struct State {
    ison: bool,
    name: String,
    /// Paths asked with the right login, and the address each came to.
    asked: Vec<(String, IpAddr)>,
    refused: u32,
    /// `/relay/0?turn=off` is refused with 400.
    refuse_off: bool,
}

#[derive(Clone)]
struct Dev {
    fixture: Arc<Value>,
    login: bool,
    state: Arc<Mutex<State>>,
}

impl Dev {
    fn new(fixture: &str, login: bool) -> Dev {
        let f: Value = serde_json::from_str(fixture).unwrap();
        let name = f["settings"]["name"].as_str().unwrap_or_default().to_owned();
        Dev {
            fixture: Arc::new(f),
            login,
            state: Arc::new(Mutex::new(State {
                name,
                ..Default::default()
            })),
        }
    }

    fn asked(&self, path: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .asked
            .iter()
            .filter(|(p, _)| p == path)
            .count()
    }

    fn answer(&self, path: &str, auth: Option<&str>, local: IpAddr) -> (&'static str, String) {
        let f = &self.fixture;
        if path == "/shelly" {
            let mut s = f["shelly"].clone();
            s["auth"] = json!(self.login);
            return ("200 OK", s.to_string());
        }
        if self.login && auth != Some(LOGIN) {
            self.state.lock().unwrap().refused += 1;
            return ("401 Unauthorized", String::new());
        }
        let mut st = self.state.lock().unwrap();
        st.asked.push((path.to_owned(), local));
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
        match route {
            "/settings" => {
                let mut s = f["settings"].clone();
                s["name"] = json!(st.name);
                s["login"]["enabled"] = json!(self.login);
                ("200 OK", s.to_string())
            }
            "/status" => {
                let mut s = f["status"].clone();
                if s.get("relays").is_some() {
                    s["relays"][0]["ison"] = json!(st.ison);
                }
                ("200 OK", s.to_string())
            }
            "/cit/d" => ("200 OK", f["cit_d"].to_string()),
            "/relay/0" => {
                match query {
                    "turn=on" => st.ison = true,
                    "turn=off" if st.refuse_off => return ("400 Bad Request", "Bad turn!".into()),
                    "turn=off" => st.ison = false,
                    "turn=toggle" => st.ison = !st.ison,
                    _ => {}
                }
                let r = json!({"ison": st.ison, "has_timer": false, "timer_started": 0,
                    "timer_duration": 0, "timer_remaining": 0, "overpower": false, "source": "http"});
                ("200 OK", r.to_string())
            }
            _ => ("404 Not Found", "Not Found".into()),
        }
    }
}

async fn serve(mut stream: TcpStream, dev: Dev) {
    let local = stream.local_addr().unwrap().ip();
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
    let auth = head
        .lines()
        .find_map(|l| {
            l.strip_prefix("authorization: ")
                .or_else(|| l.strip_prefix("Authorization: "))
        })
        .map(str::trim);
    let (status, body) = dev.answer(&path, auth, local);
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(answer.as_bytes()).await;
    let _ = stream.shutdown().await;
}

struct Fake {
    port: u16,
    dev: Dev,
    server: tokio::task::JoinHandle<()>,
}

impl Fake {
    /// Answers on every address of this machine, so that it can also be
    /// reached at 127.0.0.2 after it "moves".
    async fn start(dev: Dev) -> Fake {
        let listener = TcpListener::bind(("0.0.0.0", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let d = dev.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve(stream, d.clone()));
            }
        });
        Fake { port, dev, server }
    }

    fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// The device sleeps: its web server answers nothing.
    fn sleep(&self) {
        self.server.abort();
    }
}

/// A CoIoT status as a first-generation device publishes it.
fn coiot(device: &str, validity: u16, serial: u16, payload: &Value) -> Vec<u8> {
    let mut p = vec![0x50, 30, 0x12, 0x34];
    let mut last = 0u32;
    let mut opt = |p: &mut Vec<u8>, n: u32, v: &[u8]| {
        let delta = n - last;
        last = n;
        let (dn, dx): (u8, Vec<u8>) = if delta >= 269 {
            (14, ((delta - 269) as u16).to_be_bytes().to_vec())
        } else if delta >= 13 {
            (13, vec![(delta - 13) as u8])
        } else {
            (delta as u8, Vec::new())
        };
        let (ln, lx): (u8, Vec<u8>) = if v.len() >= 13 {
            (13, vec![(v.len() - 13) as u8])
        } else {
            (v.len() as u8, Vec::new())
        };
        p.push((dn << 4) | ln);
        p.extend(dx);
        p.extend(lx);
        p.extend(v);
    };
    opt(&mut p, 11, b"cit");
    opt(&mut p, 11, b"s");
    opt(&mut p, 3332, device.as_bytes());
    opt(&mut p, 3412, &validity.to_be_bytes());
    opt(&mut p, 3420, &serial.to_be_bytes());
    p.push(0xff);
    p.extend(payload.to_string().as_bytes());
    p
}

async fn send_from(from: Ipv4Addr, to: u16, packet: &[u8]) {
    let s = UdpSocket::bind((from, 0)).await.unwrap();
    s.send_to(packet, SocketAddr::from((Ipv4Addr::LOCALHOST, to)))
        .await
        .unwrap();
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

    /// The `add` conversation up to the address form; returns the flow.
    async fn add_by_address(&mut self) -> Value {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        let flow = s["flow_id"].clone();
        let pick = self.moved(&flow).await;
        assert_eq!(pick["kind"], "choice", "{pick}");
        let form = self.step(&flow, json!({"choice": "address"})).await;
        assert_eq!(form["kind"], "form", "{form}");
        flow
    }

    async fn operation(&mut self, op: &str) -> Value {
        self.wait("operation.updated", |p| p["op"] == op).await
    }
}

fn reading<'a>(params: &'a Value, device: &str, capability: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .find(|r| r["device"] == device && r["capability"] == capability && r["value"] == value)
}

fn command(op: &str, part: &str, capability: &str, command: &str, args: Value) -> Value {
    json!({
        "op": op, "device": RELAY, "part": part, "capability": capability, "command": command,
        "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
    })
}

/// A UDP port nobody uses now.
async fn free_port() -> u16 {
    let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    s.local_addr().unwrap().port()
}

fn start(dir: &Path, coiot: u16) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "shelly");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: [
            "--discovery-ms",
            "300",
            "--coiot-port",
            &coiot.to_string(),
            "--silence-ms",
            "500",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    };
    (endpoint, tokio::spawn(homesm_shelly::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    core.ok(
        "hello",
        json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
    )
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-shelly-gen1-{}", homesm_base::ids::random(8)))
}

/// A report of the 1PM: the relay, its power and energy, its button's
/// count and event, and the count of changes to its settings.
fn pm_report(on: bool, power: f64, presses: u64, event: &str, config: u64) -> Value {
    json!({"G": [[0, 9103, config], [0, 1101, u8::from(on)], [0, 2101, 0], [0, 2102, event],
        [0, 2103, presses], [0, 4101, power], [0, 4103, 74100], [0, 3104, 45.1]]})
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_first_generation_devices_and_hears_them() {
    let relay = Fake::start(Dev::new(PM, true)).await;
    let ht = Fake::start(Dev::new(HT, false)).await;
    let port = free_port().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, port);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

    // ------------------------------------------------ a 1PM with its login on
    // Without a login the device asks for one; a wrong password ends the
    // conversation with the reason.
    let flow = core.add_by_address().await;
    let s = core.step(&flow, json!({"address": relay.address()})).await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "form", "{s}");
    assert_eq!(s["form"]["properties"]["user"]["default"], "admin");
    assert!(s["text"].as_str().unwrap().contains("Restricted login"), "{s}");
    let s = core
        .step(&flow, json!({"user": "admin", "password": "wrong"}))
        .await;
    assert_eq!(s["kind"], "progress");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("did not accept the user name and password"),
        "{s}"
    );

    let flow = core.add_by_address().await;
    core.step(&flow, json!({"address": relay.address()})).await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "form", "{s}");
    core.step(&flow, json!({"user": "admin", "password": "kitchen-secret"}))
        .await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Kitchen");

    // It appears, is read once over HTTP with its login, and is online.
    core.wait("inventory.changed", |p| p["added"][0]["device"] == RELAY)
        .await;
    core.wait("values.changed", |p| {
        reading(p, RELAY, "onoff", "on").is_some_and(|r| r["data"] == false)
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let dev = &inv["devices"][0];
    assert_eq!(dev["availability"], "online", "{dev}");
    assert_eq!(dev["maker"], "Shelly");
    assert_eq!(dev["model"], "1PM");
    assert_eq!(dev["model_id"], "SHSW-PM");
    assert_eq!(dev["versions"]["software"], "1.14.0");
    assert_eq!(dev["kind"], "switch");
    assert_eq!(
        dev["identifiers"][0],
        json!({"scheme": "mac", "value": "a4:cf:12:f4:56:78"})
    );
    let parts: Vec<&str> = dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, vec!["switch_0", "input_0"]);
    assert_eq!(dev["parts"][0]["label"], "Kitchen");
    let values = core.ok("values.snapshot", json!({})).await;
    let wh = reading(&values, RELAY, "energy_meter", "imported").unwrap()["data"]
        .as_f64()
        .unwrap();
    assert!((wh - 1234.57).abs() < 0.01, "{wh}");
    // The login is kept, the password with it: basic authentication sends it.
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains("kitchen-secret"));

    // ------------------------------------------------ changes pushed by CoIoT
    let id = "SHSW-PM#A4CF12F45678#2";
    send_from(
        Ipv4Addr::LOCALHOST,
        port,
        &coiot(id, 600, 2, &pm_report(true, 41.2, 4, "", 0)),
    )
    .await;
    let p = core
        .wait("values.changed", |p| {
            reading(p, RELAY, "onoff", "on").is_some_and(|r| r["data"] == true)
        })
        .await;
    assert_eq!(
        reading(&p, RELAY, "power_measurement", "power").unwrap()["data"],
        41.2
    );
    // A report that names another device, or that is not CoIoT, changes
    // nothing.
    send_from(Ipv4Addr::LOCALHOST, port, b"hello").await;
    send_from(
        Ipv4Addr::LOCALHOST,
        port,
        &coiot("SHSW-PM#A4CF12F45699#2", 600, 3, &pm_report(false, 0.0, 4, "", 0)),
    )
    .await;
    // The button: its count grows, and its event says what it was.
    send_from(
        Ipv4Addr::LOCALHOST,
        port,
        &coiot(id, 600, 3, &pm_report(true, 41.2, 5, "S", 0)),
    )
    .await;
    let ev = core
        .wait("events", |p| {
            p["events"][0]["device"] == RELAY && p["events"][0]["part"] == "input_0"
        })
        .await;
    assert_eq!(ev["events"][0]["event"], "pressed");
    send_from(
        Ipv4Addr::LOCALHOST,
        port,
        &coiot(id, 600, 4, &pm_report(true, 41.2, 6, "L", 0)),
    )
    .await;
    let ev = core.wait("events", |p| p["events"][0]["device"] == RELAY).await;
    assert_eq!(ev["events"][0]["event"], "long_pressed");
    // The same report again repeats the readings but no press.
    send_from(
        Ipv4Addr::LOCALHOST,
        port,
        &coiot(id, 600, 4, &pm_report(true, 41.2, 6, "L", 0)),
    )
    .await;

    // ------------------------------------------------ commands over HTTP
    core.ok(
        "command",
        command("op_off", "switch_0", "onoff", "turn_off", json!({})),
    )
    .await;
    let op = core.operation("op_off").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The device reported off.");
    assert_eq!(relay.dev.asked("/relay/0?turn=off"), 1);
    core.ok(
        "command",
        command("op_tg", "switch_0", "onoff", "toggle", json!({})),
    )
    .await;
    let op = core.operation("op_tg").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(relay.dev.state.lock().unwrap().ison);
    // The device refuses: the outcome says what it said.
    relay.dev.state.lock().unwrap().refuse_off = true;
    core.ok(
        "command",
        command("op_no", "switch_0", "onoff", "turn_off", json!({})),
    )
    .await;
    let op = core.operation("op_no").await;
    assert_eq!(op["state"], "failed", "{op}");
    assert!(
        op["error"].as_str().unwrap().contains("HTTP 400: Bad turn!"),
        "{op}"
    );
    // Two presses were told: the repeated report told none.
    let presses = core
        .seen
        .iter()
        .filter(|(m, p)| m == "events" && p["events"][0]["device"] == RELAY)
        .count();
    assert_eq!(presses, 2);
    // Commands the part does not have are refused, and nothing is sent.
    let e = core
        .call(
            "command",
            command("op_x", "switch_0", "level", "set_level", json!({"level": 5})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // ------------------------------------------------ a changed setting
    // The count of changes grows: the module reads the device again and
    // describes it anew.
    relay.dev.state.lock().unwrap().name = "Pantry".into();
    let before = relay.dev.asked("/settings");
    send_from(
        Ipv4Addr::LOCALHOST,
        port,
        &coiot(id, 600, 5, &pm_report(true, 41.2, 6, "", 1)),
    )
    .await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == RELAY && p["updated"][0]["parts"][0]["label"] == "Pantry"
    })
    .await;
    assert_eq!(relay.dev.asked("/settings"), before + 1);

    // ------------------------------------------------ a new address
    // Its reports come from 127.0.0.2: commands follow it there.
    send_from(
        Ipv4Addr::new(127, 0, 0, 2),
        port,
        &coiot(id, 600, 6, &pm_report(true, 41.2, 6, "", 1)),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    core.ok(
        "command",
        command("op_on", "switch_0", "onoff", "turn_on", json!({})),
    )
    .await;
    let op = core.operation("op_on").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let last = relay.dev.state.lock().unwrap().asked.last().cloned().unwrap();
    assert_eq!(
        last,
        (
            "/relay/0?turn=on".to_owned(),
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
        )
    );
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(text.contains(&format!("127.0.0.2:{}", relay.port)), "{text}");

    // ------------------------------------------------ silent: offline
    // A report valid for 0.2 s that is not followed by another.
    send_from(
        Ipv4Addr::new(127, 0, 0, 2),
        port,
        &coiot(id, 2, 7, &pm_report(true, 41.2, 6, "", 1)),
    )
    .await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == RELAY && p["updated"][0]["availability"] == "offline"
    })
    .await;
    send_from(
        Ipv4Addr::new(127, 0, 0, 2),
        port,
        &coiot(id, 600, 8, &pm_report(true, 41.2, 6, "", 1)),
    )
    .await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == RELAY && p["updated"][0]["availability"] == "online"
    })
    .await;

    // ------------------------------------------------ an H&T on batteries
    let flow = core.add_by_address().await;
    core.step(&flow, json!({"address": ht.address()})).await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Bedroom");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("runs on batteries and reports when it wakes up"),
        "{s}"
    );
    assert!(s["text"].as_str().unwrap().contains("every 6 hours"), "{s}");
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == HT_ID)
        .await;
    assert_eq!(added["added"][0]["kind"], "climate_sensor");
    // It goes back to sleep; asked nothing more, it reports when it wakes.
    ht.sleep();
    let ht_report = json!({"G": [[0, 9103, 0], [0, 3101, 19.25], [0, 3102, 66.65], [0, 3103, 55.5],
        [0, 3115, 0], [0, 3111, 80], [0, 9102, ["periodic"]]]});
    send_from(
        Ipv4Addr::LOCALHOST,
        port,
        &coiot("SHHT-1#4E5F60#2", 600, 1, &ht_report),
    )
    .await;
    core.wait("values.changed", |p| {
        reading(p, HT_ID, "temperature_measurement", "temperature").is_some_and(|r| r["data"] == 19.25)
    })
    .await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, HT_ID, "humidity_measurement", "humidity").unwrap()["data"],
        55.5
    );
    assert_eq!(reading(&values, HT_ID, "battery", "level").unwrap()["data"], 80.0);
    assert_eq!(ht.dev.asked("/status"), 1, "read once while it was awake");

    // ------------------------------------------------ a restart
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let refused = relay.dev.state.lock().unwrap().refused;
    let (endpoint, module) = start(&dir, port);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 2);
    // The 1PM is read again with its kept login, at its new address; the
    // H&T, asleep, is not asked.
    let mut online = false;
    for _ in 0..100 {
        let inv = core.ok("inventory.snapshot", json!({})).await;
        online = inv["devices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["device"] == RELAY && d["availability"] == "online");
        if online {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(online);
    assert_eq!(relay.dev.state.lock().unwrap().refused, refused);
    let read_at = relay
        .dev
        .state
        .lock()
        .unwrap()
        .asked
        .iter()
        .rev()
        .find(|(p, _)| p == "/status")
        .map(|(_, ip)| *ip);
    assert_eq!(read_at, Some(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))));
    assert_eq!(ht.dev.asked("/status"), 1);

    // Removed: gone from both files.
    core.ok("device.remove", json!({"device": RELAY})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == RELAY).await;
    let text = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!text.contains("kitchen-secret"));
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(!text.contains(RELAY) && text.contains(HT_ID));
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
    drop((relay, ht));
    let _ = std::fs::remove_dir_all(&dir);
}
