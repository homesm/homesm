//! The UniFi module end to end, against a fake UniFi OS console on a local
//! port: HTTPS with a test certificate (the Cast module's, as the printer
//! module's tests use it), the Network application's API and event
//! WebSocket, and Protect's bootstrap, updates WebSocket (binary packets),
//! still pictures and lights, with Home Assistant's recorded answers
//! (`tests/fixtures/`). This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming as ProtoIncoming, RpcError, rpc};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

const CERT: &[u8] = include_bytes!("certs/console-ec.der");
const KEY: &[u8] = include_bytes!("certs/console-ec.key.der");
const OTHER: &[u8] = include_bytes!("certs/other-rsa.der");
const OTHER_KEY: &[u8] = include_bytes!("certs/other-rsa.key.der");
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4, 5, 6, 7, 8];

const SWITCH: &str = "unifi_100000000101";
const AP: &str = "unifi_200000000102";
const CAMERA: &str = "unifi_72c7836a47dc";
const DOORBELL: &str = "unifi_aabbccddeeff";
const LIGHT: &str = "unifi_d7f1c8d3fcdd";
const SENSOR: &str = "unifi_26dbaff133a4";
const PHONE: &str = "unifi_client_000000000002";

fn fixture(name: &str) -> Value {
    let text = match name {
        "devices" => include_str!("fixtures/network_devices.json"),
        "camera" => include_str!("fixtures/sample_camera.json"),
        "doorbell" => include_str!("fixtures/sample_camera_all_features.json"),
        "light" => include_str!("fixtures/sample_light.json"),
        "sensor" => include_str!("fixtures/sample_sensor.json"),
        "nvr" => include_str!("fixtures/sample_nvr.json"),
        _ => panic!("no fixture {name}"),
    };
    serde_json::from_str(text).unwrap()
}

// ------------------------------------------------------------ the console

struct State {
    token: String,
    csrf: String,
    logins: usize,
    /// The next request with the session is refused once with 401.
    expire: bool,
    devices: Vec<Value>,
    sta: Vec<Value>,
    users: Vec<Value>,
    cameras: Vec<Value>,
    lights: Vec<Value>,
    sensors: Vec<Value>,
    /// Changes asked for: method, path, body.
    calls: Vec<(String, String, Value)>,
    snapshots: usize,
    /// WebSockets opened: Network's, Protect's.
    opened: [usize; 2],
    /// The lastUpdateId each Protect connection asked from.
    update_ids: Vec<String>,
    /// It shows another certificate from now on.
    other_cert: bool,
}

#[derive(Clone)]
struct Fake {
    state: Arc<Mutex<State>>,
    net: broadcast::Sender<Message>,
    protect: broadcast::Sender<Message>,
}

fn lock(s: &Arc<Mutex<State>>) -> std::sync::MutexGuard<'_, State> {
    s.lock().unwrap()
}

fn answer(status: u16, body: Value) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from(body.to_string())));
    *r.status_mut() = StatusCode::from_u16(status).unwrap();
    r.headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    r
}

fn ok(data: Value) -> Response<Full<Bytes>> {
    answer(200, json!({"meta": {"rc": "ok"}, "data": data}))
}

impl Fake {
    fn new() -> Fake {
        let devices = fixture("devices").as_array().unwrap().clone();
        Fake {
            state: Arc::new(Mutex::new(State {
                token: "tok-1".into(),
                csrf: "csrf-1".into(),
                logins: 0,
                expire: false,
                devices,
                sta: vec![
                    json!({"mac": "00:00:00:00:00:02", "hostname": "pixel-8", "name": "Bo's phone",
                                 "last_seen": 1_700_000_000, "is_wired": false, "blocked": false}),
                ],
                users: vec![
                    json!({"mac": "00:00:00:00:00:01", "name": "Amy's laptop", "last_seen": 1_690_000_000}),
                    json!({"mac": "00:00:00:00:00:02", "name": "Bo's phone", "blocked": false}),
                ],
                cameras: vec![fixture("camera"), fixture("doorbell")],
                lights: vec![fixture("light")],
                sensors: vec![fixture("sensor")],
                calls: Vec::new(),
                snapshots: 0,
                opened: [0, 0],
                update_ids: Vec::new(),
                other_cert: false,
            })),
            net: broadcast::channel(64).0,
            protect: broadcast::channel(64).0,
        }
    }

    fn push_net(&self, message: &str, data: Value) {
        let text = json!({"meta": {"rc": "ok", "message": message}, "data": data}).to_string();
        self.net.send(Message::text(text)).unwrap();
    }

    fn push_protect(&self, action: Value, data: Value, deflate: bool) {
        let packet = homesm_unifi::encode_protect(&action, &data, deflate);
        self.protect.send(Message::binary(packet)).unwrap();
    }

    /// Both WebSockets close, as a console that restarts.
    fn drop_sockets(&self) {
        let _ = self.net.send(Message::Close(None));
        let _ = self.protect.send(Message::Close(None));
    }

    fn signed_in(&self, req: &Request<Incoming>) -> bool {
        let s = lock(&self.state);
        let cookie = req
            .headers()
            .get("cookie")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        cookie == format!("TOKEN={}", s.token)
    }

    async fn handle(self, req: Request<Incoming>) -> Response<Full<Bytes>> {
        let method = req.method().as_str().to_owned();
        let path = req.uri().path().to_owned();
        let query = req.uri().query().unwrap_or_default().to_owned();
        if path == "/api/auth/login" && method == "POST" {
            let body = req.into_body().collect().await.unwrap().to_bytes();
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            if v["username"] != "homesm" || v["password"] != "right" {
                return answer(401, json!({"errors": ["wrong"]}));
            }
            let mut s = lock(&self.state);
            s.logins += 1;
            s.token = format!("tok-{}", s.logins);
            let mut r = answer(200, json!({"username": "homesm"}));
            r.headers_mut().insert(
                "set-cookie",
                format!("TOKEN={}; path=/; samesite=strict; secure; httponly", s.token)
                    .parse()
                    .unwrap(),
            );
            r.headers_mut().insert("x-csrf-token", s.csrf.parse().unwrap());
            return r;
        }
        if !self.signed_in(&req) {
            return answer(401, json!({"error": "unauthorized"}));
        }
        {
            let mut s = lock(&self.state);
            if s.expire {
                s.expire = false;
                s.token = "expired".into();
                return answer(401, json!({"error": "session expired"}));
            }
        }
        if req.headers().contains_key("upgrade") {
            return self.upgrade(req, &path, &query);
        }
        if method != "GET" {
            let csrf = req
                .headers()
                .get("x-csrf-token")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            if csrf != lock(&self.state).csrf {
                return answer(403, json!({"error": "csrf"}));
            }
        }
        let body = req.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let mut s = lock(&self.state);
        if method != "GET" {
            s.calls.push((method.clone(), path.clone(), body.clone()));
        }
        let net = "/proxy/network/api/s/default/";
        match (method.as_str(), path.as_str()) {
            ("GET", "/proxy/network/api/self/sites") => ok(json!([{"name": "default", "desc": "Default"}])),
            ("GET", p) if p == format!("{net}stat/sysinfo") => {
                ok(json!([{"name": "Dream Machine", "hostname": "udm", "version": "8.6.9"}]))
            }
            ("GET", p) if p == format!("{net}stat/device") => ok(json!(s.devices)),
            ("GET", p) if p == format!("{net}stat/sta") => ok(json!(s.sta)),
            ("GET", p) if p == format!("{net}rest/user") => ok(json!(s.users)),
            ("POST", p) if p == format!("{net}cmd/stamgr") || p == format!("{net}cmd/devmgr") => {
                ok(json!([]))
            }
            ("PUT", p) if p.starts_with(&format!("{net}rest/device/")) => {
                if p.ends_with("/mock-id") {
                    ok(json!([]))
                } else {
                    answer(
                        400,
                        json!({"meta": {"rc": "error", "msg": "api.err.UnknownDevice"}, "data": []}),
                    )
                }
            }
            ("GET", "/proxy/protect/api/nvr") => answer(200, fixture("nvr")),
            ("GET", "/proxy/protect/api/bootstrap") => answer(
                200,
                json!({
                    "nvr": fixture("nvr"), "cameras": s.cameras, "lights": s.lights, "sensors": s.sensors,
                    "lastUpdateId": "u-0"
                }),
            ),
            ("GET", p) if p.starts_with("/proxy/protect/api/cameras/") && p.ends_with("/snapshot") => {
                s.snapshots += 1;
                let mut r = Response::new(Full::new(Bytes::from_static(JPEG)));
                r.headers_mut()
                    .insert("content-type", "image/jpeg".parse().unwrap());
                r
            }
            ("PATCH", p) if p.starts_with("/proxy/protect/api/lights/") => {
                let mut light = s.lights[0].clone();
                if let Some(on) = body["lightOnSettings"]["isLedForceOn"].as_bool() {
                    light["lightOnSettings"]["isLedForceOn"] = json!(on);
                }
                if let Some(l) = body["lightDeviceSettings"]["ledLevel"].as_u64() {
                    light["lightDeviceSettings"]["ledLevel"] = json!(l);
                }
                s.lights[0] = light.clone();
                answer(200, light)
            }
            _ => answer(404, json!({"error": "not found"})),
        }
    }

    fn upgrade(self, mut req: Request<Incoming>, path: &str, query: &str) -> Response<Full<Bytes>> {
        let which = if path == "/proxy/network/wss/s/default/events" {
            0
        } else if path == "/proxy/protect/ws/updates" {
            let id = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("lastUpdateId="))
                .unwrap_or_default()
                .to_owned();
            lock(&self.state).update_ids.push(id);
            1
        } else {
            return answer(404, json!({}));
        };
        let key = req
            .headers()
            .get("sec-websocket-key")
            .map(|k| derive_accept_key(k.as_bytes()))
            .unwrap();
        lock(&self.state).opened[which] += 1;
        let mut rx = if which == 0 {
            self.net.subscribe()
        } else {
            self.protect.subscribe()
        };
        tokio::spawn(async move {
            let Ok(up) = hyper::upgrade::on(&mut req).await else {
                return;
            };
            let mut ws = WebSocketStream::from_raw_socket(TokioIo::new(up), Role::Server, None).await;
            loop {
                tokio::select! {
                    m = rx.recv() => match m {
                        Ok(Message::Close(c)) => {
                            let _ = ws.send(Message::Close(c)).await;
                            return;
                        }
                        Ok(m) => {
                            if ws.send(m).await.is_err() {
                                return;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(_) => return,
                    },
                    m = ws.next() => if !matches!(m, Some(Ok(_))) {
                        return;
                    },
                }
            }
        });
        let mut r = Response::new(Full::new(Bytes::new()));
        *r.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        let h = r.headers_mut();
        h.insert("upgrade", "websocket".parse().unwrap());
        h.insert("connection", "Upgrade".parse().unwrap());
        h.insert("sec-websocket-accept", key.parse().unwrap());
        r
    }
}

fn acceptor(cert: &[u8], key: &[u8]) -> TlsAcceptor {
    let config = homesm_tls::Link::Outside
        .server()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec())),
        )
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

async fn console(fake: Fake) -> (u16, JoinHandle<()>) {
    let mine = acceptor(CERT, KEY);
    let other = acceptor(OTHER, OTHER_KEY);
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                return;
            };
            let acceptor = if lock(&fake.state).other_cert {
                other.clone()
            } else {
                mine.clone()
            };
            let fake = fake.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(s).await else {
                    return;
                };
                let service = hyper::service::service_fn(move |req| {
                    let fake = fake.clone();
                    async move { Ok::<_, Infallible>(fake.handle(req).await) }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(tls), service)
                    .with_upgrades()
                    .await;
            });
        }
    });
    (port, task)
}

// ---------------------------------------------------------------- the core

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
    /// The message each value was last waited for in.
    marks: std::collections::HashMap<String, usize>,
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
                    marks: std::collections::HashMap::new(),
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the module did not listen on {endpoint}");
    }

    async fn read(&mut self) -> ProtoIncoming {
        match self.read_for(Duration::from_secs(20)).await {
            Some(m) => m,
            None => panic!(
                "no message within 20 s; last seen {:#?}",
                self.seen.iter().rev().take(10).collect::<Vec<_>>()
            ),
        }
    }

    async fn read_for(&mut self, d: Duration) -> Option<ProtoIncoming> {
        let msg = tokio::time::timeout(d, self.ws.next())
            .await
            .ok()?
            .expect("the connection is open")
            .unwrap();
        let m = ProtoIncoming::parse(msg.into_text().unwrap().as_str()).unwrap();
        if let ProtoIncoming::Notification { method, params } = &m {
            self.seen.push((method.clone(), params.clone()));
            self.unread.push_back(self.seen.len() - 1);
        }
        Some(m)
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
                ProtoIncoming::Response { id: got, result } if got == id => return Ok(result),
                ProtoIncoming::Error { id: Some(got), error } if got == id => return Err(error),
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
                panic!(
                    "no {method} as expected; seen {:#?}",
                    self.seen.iter().rev().take(30).collect::<Vec<_>>()
                );
            }
            if self.read_for(Duration::from_secs(1)).await.is_none() && tokio::time::Instant::now() > deadline
            {
                break;
            }
        }
        panic!(
            "no {method} as expected; last seen {:#?}",
            self.seen.iter().rev().take(25).collect::<Vec<_>>()
        );
    }

    /// A reading of a device's value whose data satisfies `pred`.
    /// The next reading of a device's value, after the one waited for
    /// last, whose data satisfies `pred`. Several values may come in one
    /// message, so a reading, not a message, is what is used up.
    async fn reading(
        &mut self,
        device: &str,
        part: &str,
        value: &str,
        pred: impl Fn(&Value) -> bool,
    ) -> Value {
        let key = format!("{device}/{part}/{value}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let from = self.marks.get(&key).map_or(0, |m| m + 1);
            for i in from..self.seen.len() {
                let (m, p) = &self.seen[i];
                if m != "values.changed" {
                    continue;
                }
                let hit = p["readings"].as_array().and_then(|a| {
                    a.iter()
                        .find(|r| {
                            r["device"] == device
                                && r["part"] == part
                                && r["value"] == value
                                && pred(&r["data"])
                        })
                        .cloned()
                });
                if let Some(r) = hit {
                    self.marks.insert(key, i);
                    return r;
                }
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no reading of {key} as expected");
            }
            let _ = self.read_for(Duration::from_secs(1)).await;
        }
    }

    async fn availability(&mut self, device: &str, availability: &str) {
        self.wait("inventory.changed", |p| {
            ["added", "updated"].iter().any(|f| {
                p[*f].as_array().is_some_and(|a| {
                    a.iter()
                        .any(|x| x["device"] == device && x["availability"] == availability)
                })
            })
        })
        .await;
    }

    async fn op(&mut self, op: &str) -> Value {
        self.wait("operation.updated", |p| p["op"] == op).await
    }

    async fn moved(&mut self, flow: &Value) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == *flow).await["step"].clone()
    }

    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    async fn add(&mut self, input: Value) -> Value {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        let flow = s["flow_id"].clone();
        assert_eq!(s["step"]["kind"], "form", "{s}");
        let s = self.step(&flow, input).await;
        assert_eq!(s["kind"], "progress", "{s}");
        self.moved(&flow).await
    }
}

fn command(op: &str, device: &str, part: &str, cap: &str, cmd: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": part, "capability": cap, "command": cmd,
        "args": args, "deadline_ms": 10000, "cause": {"by": "person", "id": "p_owner"}
    })
}

fn start(dir: &Path) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "unifi");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: ["--away-after-s", "2"].iter().map(|s| s.to_string()).collect(),
    };
    (endpoint, tokio::spawn(homesm_unifi::run(args)))
}

async fn begin(endpoint: &str) -> Core {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "unifi");
    core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    core
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-unifi-e2e-{}", homesm_base::ids::random(8)))
}

/// Fetches a still picture from this machine.
async fn get(address: &str) -> (u16, Vec<u8>) {
    let rest = address.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
    s.write_all(format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&out[..at]).to_string();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, out[at + 4..].to_vec())
}

/// Waits until the console has seen this many WebSockets of each kind.
async fn opened(fake: &Fake, n: [usize; 2]) {
    for _ in 0..200 {
        if lock(&fake.state).opened == n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("WebSockets opened {:?}, not {n:?}", lock(&fake.state).opened);
}

fn added(core: &Core, device: &str) -> Option<Value> {
    core.seen.iter().rev().find_map(|(m, p)| {
        (m == "inventory.changed")
            .then(|| {
                p["added"]
                    .as_array()?
                    .iter()
                    .chain(p["updated"].as_array().into_iter().flatten())
                    .find(|d| d["device"] == device)
                    .cloned()
            })
            .flatten()
    })
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_a_console_and_lives_with_it() {
    let fake = Fake::new();
    let (port, console_task) = console(fake.clone()).await;
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let address = format!("127.0.0.1:{port}");

    // ------------------------------------------------ adding the console
    let s = core
        .add(json!({"address": address, "user": "homesm", "password": "wrong"}))
        .await;
    assert_eq!(s["kind"], "error", "{s}");
    assert_eq!(
        s["text"],
        "The console did not accept the user name and password."
    );
    let s = core
        .add(json!({"address": address, "user": "homesm", "password": "right", "away_minutes": 2}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Dream Machine");
    assert!(s["text"].as_str().unwrap().contains("Protect's cameras"), "{s}");
    // The certificate it showed is kept, and the password in a file of its own.
    let stored: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("data/consoles.json")).unwrap()).unwrap();
    assert_eq!(
        stored["consoles"][0]["pin"],
        homesm_modkit::local::fingerprint(CERT)
    );
    assert_eq!(stored["consoles"][0]["protect"], true);
    assert!(
        !stored.to_string().contains("right"),
        "no password in consoles.json"
    );
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains("right"));

    // ------------------------------------------------ the Network application
    for id in [SWITCH, AP, CAMERA, DOORBELL, LIGHT, SENSOR] {
        core.wait("inventory.changed", |p| {
            p["added"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["device"] == id))
        })
        .await;
    }
    let sw = added(&core, SWITCH).unwrap();
    assert_eq!(sw["kind"], "network_switch");
    let parts: Vec<&str> = sw["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["main", "port_1", "port_2", "port_4"]);
    let ap = added(&core, AP).unwrap();
    assert_eq!(ap["kind"], "access_point");
    assert_eq!(ap["firmware"]["update"]["version"], "6.6.55.15189");
    core.reading(AP, "main", "count", |d| *d == json!(3.0)).await;
    core.reading(AP, "main", "temperature", |d| *d == json!(48.0))
        .await;
    core.reading(AP, "main", "since", |d| d.is_string()).await;
    core.reading(SWITCH, "port_1", "power", |d| *d == json!(2.56))
        .await;
    opened(&fake, [1, 1]).await;
    assert_eq!(
        lock(&fake.state).update_ids,
        ["u-0"],
        "Protect's updates start from the bootstrap's"
    );

    // A device pushes what changed.
    let mut ap_raw = fixture("devices")[1].clone();
    ap_raw["num_sta"] = json!(5);
    fake.push_net("device:sync", json!([ap_raw]));
    core.reading(AP, "main", "count", |d| *d == json!(5.0)).await;

    // ------------------------------------------------ following a phone
    let s = core.ok("setup.start", json!({"flow": "follow"})).await;
    let flow = s["flow_id"].clone();
    assert_eq!(s["step"]["kind"], "progress", "{s}");
    let pick = core.moved(&flow).await;
    assert_eq!(pick["kind"], "choice", "{pick}");
    assert_eq!(pick["choices"][0]["id"], "00:00:00:00:00:02", "connected first");
    assert_eq!(pick["choices"][0]["title"], "Bo's phone");
    let s = core.step(&flow, json!({"choice": "00:00:00:00:00:02"})).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Following Bo's phone");
    let d = core
        .wait("inventory.changed", |p| {
            p["added"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["device"] == PHONE))
        })
        .await;
    assert_eq!(d["added"][0]["kind"], "phone");
    core.reading(PHONE, "main", "present", |d| *d == json!(true))
        .await;
    core.reading(PHONE, "main", "allowed", |d| *d == json!(true))
        .await;

    // It leaves: present for the hold, then away; back when it connects.
    fake.push_net(
        "events",
        json!([{"key": "EVT_WU_Disconnected", "user": "00:00:00:00:00:02"}]),
    );
    let left = tokio::time::Instant::now();
    core.reading(PHONE, "main", "present", |d| *d == json!(false))
        .await;
    assert!(left.elapsed() >= Duration::from_millis(1500), "held for a while");
    fake.push_net(
        "events",
        json!([{"key": "EVT_WU_Connected", "user": "00:00:00:00:00:02"}]),
    );
    core.reading(PHONE, "main", "present", |d| *d == json!(true))
        .await;

    // Blocked from the network, by the console.
    core.ok(
        "command",
        command("op_1", PHONE, "main", "network_access", "block", json!({})),
    )
    .await;
    let o = core.op("op_1").await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    let r = core
        .reading(PHONE, "main", "allowed", |d| *d == json!(false))
        .await;
    assert_eq!(r["cause"]["id"], "p_owner");
    assert_eq!(
        lock(&fake.state).calls.last().unwrap(),
        &(
            "POST".to_owned(),
            "/proxy/network/api/s/default/cmd/stamgr".to_owned(),
            json!({"cmd": "block-sta", "mac": "00:00:00:00:00:02"})
        )
    );

    // ------------------------------------------------ PoE
    core.ok(
        "command",
        command("op_2", SWITCH, "port_1", "onoff", "turn_off", json!({})),
    )
    .await;
    let o = core.op("op_2").await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    assert_eq!(o["evidence"], "The console took no PoE for Port 1.");
    core.reading(SWITCH, "port_1", "on", |d| *d == json!(false)).await;
    {
        let s = lock(&fake.state);
        let (m, p, b) = s.calls.last().unwrap();
        assert_eq!(
            (m.as_str(), p.as_str()),
            ("PUT", "/proxy/network/api/s/default/rest/device/mock-id")
        );
        assert_eq!(
            b,
            &json!({"port_overrides": [{"poe_mode": "off", "port_idx": 1, "portconf_id": "1a1"}]})
        );
    }
    core.ok(
        "command",
        command("op_3", SWITCH, "port_2", "restart", "restart", json!({})),
    )
    .await;
    assert_eq!(core.op("op_3").await["state"], "sent");
    assert_eq!(
        lock(&fake.state).calls.last().unwrap().2,
        json!({"cmd": "power-cycle", "mac": "10:00:00:00:01:01", "port_idx": 2})
    );
    // Refused at once: a part that is not there, a command the part does not take.
    let e = core
        .call(
            "command",
            command("op_4", SWITCH, "port_3", "onoff", "turn_on", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    let e = core
        .call(
            "command",
            command(
                "op_5",
                "unifi_000000000009",
                "main",
                "restart",
                "restart",
                json!({}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);

    // ------------------------------------------------ Protect
    let camera_id = fixture("camera")["id"].as_str().unwrap().to_owned();
    let doorbell_id = fixture("doorbell")["id"].as_str().unwrap().to_owned();
    let cam = added(&core, CAMERA).unwrap();
    assert_eq!(cam["kind"], "camera");
    let bell = added(&core, DOORBELL).unwrap();
    assert_eq!(bell["kind"], "doorbell");
    assert_eq!(bell["parts"][1]["part"], "ring");
    core.reading(CAMERA, "main", "stream", |d| {
        *d == json!("rtsp://192.168.216.198:7447/test_high_alias")
    })
    .await;
    fake.push_protect(
        json!({"action": "update", "newUpdateId": "u-1", "modelKey": "camera", "id": camera_id}),
        json!({"isMotionDetected": true, "lastMotion": 1_700_000_001_000_i64}),
        true,
    );
    core.reading(CAMERA, "main", "motion", |d| *d == json!(true))
        .await;
    fake.push_protect(
        json!({"action": "add", "newUpdateId": "u-2", "modelKey": "event", "id": "e1"}),
        json!({"id": "e1", "type": "smartDetectZone", "camera": doorbell_id, "start": 1_700_000_002_000_i64,
               "end": null, "smartDetectTypes": ["person"]}),
        false,
    );
    core.reading(DOORBELL, "main", "person", |d| *d == json!(true))
        .await;
    fake.push_protect(
        json!({"action": "update", "newUpdateId": "u-3", "modelKey": "event", "id": "e1"}),
        json!({"end": 1_700_000_004_000_i64}),
        false,
    );
    core.reading(DOORBELL, "main", "person", |d| *d == json!(false))
        .await;
    // A ring, told twice (the event and the doorbell's lastRing), is one press.
    fake.push_protect(
        json!({"action": "add", "newUpdateId": "u-4", "modelKey": "event", "id": "e2"}),
        json!({"id": "e2", "type": "ring", "camera": doorbell_id, "start": 1_700_000_005_000_i64, "end": null}),
        false,
    );
    fake.push_protect(
        json!({"action": "update", "newUpdateId": "u-5", "modelKey": "camera", "id": doorbell_id}),
        json!({"lastRing": 1_700_000_005_000_i64}),
        false,
    );
    core.wait("events", |p| {
        p["events"].as_array().is_some_and(|a| {
            a.iter()
                .any(|e| e["device"] == DOORBELL && e["part"] == "ring" && e["event"] == "pressed")
        })
    })
    .await;

    // A still picture, served on this machine.
    core.ok(
        "command",
        command("op_6", CAMERA, "main", "camera", "snapshot", json!({})),
    )
    .await;
    let o = core.op("op_6").await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    let address = o["result"]["picture"].as_str().unwrap();
    assert!(address.starts_with("http://127.0.0.1:"), "{address}");
    let (status, body) = get(address).await;
    assert_eq!((status, body.as_slice()), (200, JPEG));
    assert_eq!(lock(&fake.state).snapshots, 1);

    // A light switched on, and dimmed.
    core.ok(
        "command",
        command("op_7", LIGHT, "main", "onoff", "turn_on", json!({})),
    )
    .await;
    assert_eq!(core.op("op_7").await["state"], "confirmed");
    core.reading(LIGHT, "main", "on", |d| *d == json!(true)).await;
    core.ok(
        "command",
        command("op_8", LIGHT, "main", "level", "set_level", json!({"level": 50})),
    )
    .await;
    assert_eq!(core.op("op_8").await["state"], "confirmed");
    core.reading(LIGHT, "main", "level", |d| *d == json!(50.0)).await;
    assert_eq!(
        lock(&fake.state).calls.last().unwrap().2,
        json!({"lightOnSettings": {"isLedForceOn": true}, "lightDeviceSettings": {"ledLevel": 3}})
    );
    let e = core
        .call(
            "command",
            command("op_9", LIGHT, "main", "level", "set_level", json!({"level": 150})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);

    // A sensor's door opens; its temperature changes.
    let sensor_id = fixture("sensor")["id"].as_str().unwrap().to_owned();
    fake.push_protect(
        json!({"action": "update", "newUpdateId": "u-6", "modelKey": "sensor", "id": sensor_id}),
        json!({"isOpened": true, "stats": {"temperature": {"value": 21.5}, "humidity": {"value": 40.0},
               "light": {"value": 120.0}}}),
        true,
    );
    core.reading(SENSOR, "main", "open", |d| *d == json!(true)).await;
    core.reading(SENSOR, "main", "temperature", |d| *d == json!(21.5))
        .await;

    // ------------------------------------------------ the session runs out
    lock(&fake.state).expire = true;
    core.ok(
        "command",
        command("op_10", PHONE, "main", "network_access", "allow", json!({})),
    )
    .await;
    assert_eq!(core.op("op_10").await["state"], "confirmed");
    core.reading(PHONE, "main", "allowed", |d| *d == json!(true))
        .await;
    assert!(lock(&fake.state).logins >= 2, "signed in again");

    // ------------------------------------------------ removing a device
    core.ok("device.remove", json!({"device": AP})).await;
    core.wait("inventory.changed", |p| {
        p["removed"].as_array().is_some_and(|a| a.iter().any(|d| d == AP))
    })
    .await;

    // ------------------------------------------------ the console restarts
    let before = core.seen.len();
    fake.drop_sockets();
    core.availability(SWITCH, "offline").await;
    core.availability(SWITCH, "online").await;
    core.availability(PHONE, "online").await;
    opened(&fake, [2, 2]).await;
    assert_eq!(
        lock(&fake.state).update_ids.last().unwrap(),
        "u-0",
        "the bootstrap read again"
    );
    core.reading(PHONE, "main", "present", |d| *d == json!(true))
        .await;
    assert!(
        !core.seen[before..].iter().any(|(m, p)| m == "inventory.changed"
            && p["added"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["device"] == AP))),
        "a removed device stays away"
    );

    // ------------------------------------------------ forgetting the console
    let s = core.ok("setup.start", json!({"flow": "forget"})).await;
    let flow = s["flow_id"].clone();
    let id = s["step"]["choices"][0]["id"].clone();
    let s = core.step(&flow, json!({"choice": id})).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Forgot Dream Machine");
    for id in [SWITCH, CAMERA, PHONE] {
        core.wait("inventory.changed", |p| {
            p["removed"].as_array().is_some_and(|a| a.iter().any(|d| d == id))
        })
        .await;
    }
    let stored: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("data/consoles.json")).unwrap()).unwrap();
    assert_eq!(stored["consoles"], json!([]));

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    console_task.abort();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_console_that_shows_another_certificate_is_not_trusted() {
    let fake = Fake::new();
    let (port, console_task) = console(fake.clone()).await;
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let s = core
        .add(json!({"address": format!("127.0.0.1:{port}"), "user": "homesm", "password": "right"}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    core.availability(SWITCH, "online").await;
    opened(&fake, [1, 1]).await;
    // The console comes back with another certificate: nothing is sent to
    // it, its devices are offline, and the health says why.
    let logins = lock(&fake.state).logins;
    lock(&fake.state).other_cert = true;
    fake.drop_sockets();
    core.availability(SWITCH, "offline").await;
    let h = core
        .wait("health.changed", |p| {
            p["state"] == "degraded"
                && p["detail"]
                    .as_str()
                    .is_some_and(|d| d.contains("another certificate"))
        })
        .await;
    assert!(h["detail"].as_str().unwrap().contains("127.0.0.1"), "{h}");
    assert_eq!(lock(&fake.state).logins, logins, "no password went to it");
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    console_task.abort();
    let _ = std::fs::remove_dir_all(dir);
}
