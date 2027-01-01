//! The home servers module end to end, against fakes on local ports written
//! from each maker's published interface: a Synology NAS answering the DSM
//! Web API over TLS with a certificate it made itself (`tests/certs/`, the
//! printer module's test certificate), a NUT server whose UPSes report the
//! variables of real UPS models as Home Assistant's tests recorded them
//! (`tests/fixtures/nut/`), and AdGuard Home answering its REST API over
//! HTTP. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const EC: &[u8] = include_bytes!("certs/server-ec.der");
const EC_KEY: &[u8] = include_bytes!("certs/server-ec.key.der");
const NAS: &str = "nas_2150abc123";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap()
}

// ------------------------------------------------------------ a small HTTP server

struct Req {
    method: String,
    /// The path and query.
    target: String,
    headers: BTreeMap<String, String>,
    body: String,
}

impl Req {
    fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }
    fn query(&self) -> BTreeMap<String, String> {
        form(self.target.split_once('?').map(|(_, q)| q).unwrap_or_default())
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let h = std::str::from_utf8(&b[i + 1..i + 3]).unwrap();
                out.push(u8::from_str_radix(h, 16).unwrap());
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap()
}

fn form(s: &str) -> BTreeMap<String, String> {
    s.split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

async fn read_req<S: AsyncRead + Unpin>(s: &mut S) -> Option<Req> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") && buf.len() < 16384 {
        if s.read(&mut byte).await.ok()? == 0 {
            return None;
        }
        buf.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let mut lines = head.lines();
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_owned();
    let target = first.next()?.to_owned();
    let headers: BTreeMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).await.ok()?;
    Some(Req {
        method,
        target,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    })
}

/// What a fake answers: a status and a JSON body, or nothing (the
/// connection is closed: a machine that is down).
type Handler = Arc<dyn Fn(&Req) -> Option<(u16, Value)> + Send + Sync>;

async fn answer<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, handler: Handler) {
    let Some(req) = read_req(&mut s).await else {
        return;
    };
    let Some((status, body)) = handler(&req) else {
        return;
    };
    let body = body.to_string();
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes()).await;
    let _ = s.write_all(body.as_bytes()).await;
    let _ = s.shutdown().await;
}

fn acceptor() -> TlsAcceptor {
    let config = homesm_tls::Link::Outside
        .server()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(EC.to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(EC_KEY.to_vec())),
        )
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

async fn http(tls: Option<TlsAcceptor>, handler: Handler) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                return;
            };
            let handler = handler.clone();
            match &tls {
                None => drop(tokio::spawn(answer(s, handler))),
                Some(a) => {
                    let a = a.clone();
                    tokio::spawn(async move {
                        if let Ok(t) = a.accept(s).await {
                            answer(t, handler).await;
                        }
                    });
                }
            }
        }
    });
    (port, task)
}

// ------------------------------------------------------------ a fake Synology NAS

struct Dsm {
    password: String,
    sid: Option<String>,
    logins: u32,
    logouts: u32,
    actions: Vec<String>,
    volume_status: String,
    temperature: i64,
    down: bool,
}

fn dsm() -> Arc<Mutex<Dsm>> {
    Arc::new(Mutex::new(Dsm {
        password: "right horse".into(),
        sid: None,
        logins: 0,
        logouts: 0,
        actions: Vec::new(),
        volume_status: "normal".into(),
        temperature: 44,
        down: false,
    }))
}

fn dsm_handler(st: Arc<Mutex<Dsm>>) -> Handler {
    Arc::new(move |req: &Req| {
        let mut d = lock(&st);
        if d.down {
            return None;
        }
        let ok = |data: Value| Some((200, json!({"success": true, "data": data})));
        let err = |code: i64| Some((200, json!({"success": false, "error": {"code": code}})));
        if req.path() == "/webapi/query.cgi" {
            let api = |max: u32| json!({"maxVersion": max, "minVersion": 1, "path": "entry.cgi"});
            return ok(json!({
                "SYNO.API.Auth": api(7), "SYNO.DSM.Info": api(2), "SYNO.Core.System": api(3),
                "SYNO.Core.System.Utilization": api(1), "SYNO.Storage.CGI.Storage": api(1)
            }));
        }
        if req.path() != "/webapi/entry.cgi" {
            return Some((404, json!({})));
        }
        if req.method == "POST" {
            let f = form(&req.body);
            assert!(!req.target.contains("passwd"), "the password goes in the body");
            if f.get("method").map(String::as_str) != Some("login") {
                return err(103);
            }
            assert_eq!(f.get("format").map(String::as_str), Some("sid"));
            if f.get("account").map(String::as_str) != Some("homesm") || f.get("passwd") != Some(&d.password)
            {
                return err(400);
            }
            d.logins += 1;
            let sid = format!("sid{}", d.logins);
            d.sid = Some(sid.clone());
            return ok(json!({"sid": sid, "did": "x"}));
        }
        let q = req.query();
        let api = q.get("api").cloned().unwrap_or_default();
        let method = q.get("method").cloned().unwrap_or_default();
        if api == "SYNO.API.Auth" && method == "logout" {
            d.logouts += 1;
            d.sid = None;
            return ok(Value::Null);
        }
        if q.get("_sid") != d.sid.as_ref() || d.sid.is_none() {
            return err(119);
        }
        match (api.as_str(), method.as_str()) {
            ("SYNO.DSM.Info", "getinfo") => ok(json!({
                "model": "DS1821+", "ram": 32768, "serial": "2150ABC123",
                "temperature": d.temperature, "temperature_warn": false, "uptime": 123456,
                "version": "72806", "version_string": "DSM 7.2.2-72806 Update 3"
            })),
            ("SYNO.Core.System.Utilization", "get") => ok(json!({
                "cpu": {"user_load": 7, "system_load": 3, "other_load": 1,
                        "1min_load": 52, "5min_load": 40, "15min_load": 38},
                "memory": {"total_real": 4000000, "avail_real": 3000000, "real_usage": 25}
            })),
            ("SYNO.Storage.CGI.Storage", "load_info") => ok(json!({
                "volumes": [{
                    "id": "volume_1", "num_id": 1, "vol_path": "/volume1", "status": d.volume_status,
                    "size": {"total": "24000277250048", "used": "12000138625024"}, "fs_type": "btrfs"
                }],
                "disks": [
                    {"id": "sata1", "name": "Drive 1", "vendor": "Seagate", "model": "ST24000NT002-3N1101",
                     "temp": 32, "status": "normal", "smart_status": "normal"},
                    {"id": "sata2", "name": "Drive 2", "vendor": "Seagate", "model": "ST24000NT002-3N1101",
                     "temp": 33, "status": "normal", "smart_status": "normal"}
                ],
                "storagePools": []
            })),
            ("SYNO.Core.System", m @ ("reboot" | "shutdown")) => {
                d.actions.push(m.to_owned());
                ok(Value::Null)
            }
            _ => err(103),
        }
    })
}

// ------------------------------------------------------------ a fake NUT server

struct Nut {
    ups: BTreeMap<String, (String, BTreeMap<String, String>)>,
    /// A user and password it asks for before anything is listed.
    login: Option<(String, String)>,
    down: bool,
}

fn fixture(name: &str) -> BTreeMap<String, String> {
    let path = format!("{}/tests/fixtures/nut/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v.as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect()
}

fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

async fn nut_server(st: Arc<Mutex<Nut>>) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                return;
            };
            let st = st.clone();
            tokio::spawn(async move {
                let (r, mut w) = s.into_split();
                let mut lines = BufReader::new(r).lines();
                let (mut user, mut signed_in) = (String::new(), false);
                while let Ok(Some(l)) = lines.next_line().await {
                    let (out, close) = {
                        let n = lock(&st);
                        if n.down {
                            return;
                        }
                        let words: Vec<&str> = l.split_whitespace().collect();
                        let allowed = n.login.is_none() || signed_in;
                        match words.as_slice() {
                            ["USERNAME", u] => {
                                user = u.to_string();
                                ("OK\n".to_owned(), false)
                            }
                            ["PASSWORD", p] => match &n.login {
                                Some((u, pw)) if *u != user || pw != p => {
                                    ("ERR INVALID-PASSWORD\n".to_owned(), false)
                                }
                                _ => {
                                    signed_in = true;
                                    ("OK\n".to_owned(), false)
                                }
                            },
                            ["LIST", ..] if !allowed => ("ERR ACCESS-DENIED\n".to_owned(), false),
                            ["LIST", "UPS"] => {
                                let mut o = String::from("BEGIN LIST UPS\n");
                                for (name, (desc, _)) in &n.ups {
                                    o.push_str(&format!("UPS {name} {}\n", quoted(desc)));
                                }
                                (o + "END LIST UPS\n", false)
                            }
                            ["LIST", "VAR", name] => match n.ups.get(*name) {
                                None => ("ERR UNKNOWN-UPS\n".to_owned(), false),
                                Some((_, vars)) => {
                                    let mut o = format!("BEGIN LIST VAR {name}\n");
                                    for (k, v) in vars {
                                        o.push_str(&format!("VAR {name} {k} {}\n", quoted(v)));
                                    }
                                    (o + &format!("END LIST VAR {name}\n"), false)
                                }
                            },
                            ["LOGOUT"] => ("OK Goodbye\n".to_owned(), true),
                            _ => ("ERR UNKNOWN-COMMAND\n".to_owned(), false),
                        }
                    };
                    if w.write_all(out.as_bytes()).await.is_err() || close {
                        return;
                    }
                }
            });
        }
    });
    (port, task)
}

// ------------------------------------------------------------ a fake AdGuard Home

struct Ag {
    protection: bool,
    filtering: bool,
    safebrowsing: bool,
    parental: bool,
    safesearch: Value,
    asked: Vec<String>,
    down: bool,
}

fn adguard() -> Arc<Mutex<Ag>> {
    Arc::new(Mutex::new(Ag {
        protection: true,
        filtering: true,
        safebrowsing: false,
        parental: true,
        safesearch: json!({"enabled": false, "bing": true, "duckduckgo": true, "google": true,
                           "pixabay": true, "yandex": true, "youtube": true}),
        asked: Vec::new(),
        down: false,
    }))
}

fn adguard_handler(st: Arc<Mutex<Ag>>) -> Handler {
    Arc::new(move |req: &Req| {
        let mut a = lock(&st);
        if a.down {
            return None;
        }
        // user:pass
        if req.headers.get("authorization").map(String::as_str) != Some("Basic dXNlcjpwYXNz") {
            return Some((401, json!({})));
        }
        a.asked.push(format!("{} {}", req.method, req.path()));
        let body: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
        let ok = Some((200, json!({})));
        match (req.method.as_str(), req.path()) {
            ("GET", "/control/status") => Some((
                200,
                json!({"version": "v0.107.50", "running": true, "dns_port": 53, "http_port": 3000,
                       "protection_enabled": a.protection}),
            )),
            ("GET", "/control/stats") => Some((
                200,
                json!({"num_dns_queries": 1200, "num_blocked_filtering": 300,
                       "num_replaced_safebrowsing": 4, "avg_processing_time": 0.0125,
                       "top_queried_domains": [{"example.com": 40}]}),
            )),
            ("GET", "/control/filtering/status") => Some((
                200,
                json!({"enabled": a.filtering, "interval": 72, "filters": []}),
            )),
            ("GET", "/control/safebrowsing/status") => Some((200, json!({"enabled": a.safebrowsing}))),
            ("GET", "/control/parental/status") => Some((200, json!({"enabled": a.parental}))),
            ("GET", "/control/safesearch/status") => Some((200, a.safesearch.clone())),
            ("POST", "/control/protection") => {
                a.protection = body["enabled"].as_bool().unwrap();
                ok
            }
            ("POST", "/control/filtering/config") => {
                assert_eq!(body["interval"], 72, "the interval read is kept");
                a.filtering = body["enabled"].as_bool().unwrap();
                ok
            }
            ("POST", "/control/safebrowsing/enable") => {
                a.safebrowsing = true;
                ok
            }
            ("POST", "/control/safebrowsing/disable") => {
                a.safebrowsing = false;
                ok
            }
            ("PUT", "/control/safesearch/settings") => {
                assert_eq!(body["youtube"], true, "the other settings are kept");
                a.safesearch = body;
                ok
            }
            _ => Some((404, json!({}))),
        }
    })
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

    /// Waits for a reading of a value that passes `pred`.
    async fn reading(
        &mut self,
        device: &str,
        part: &str,
        value: &str,
        pred: impl Fn(&Value) -> bool,
    ) -> Value {
        let p = self
            .wait("values.changed", |p| {
                reading(p, device, part, value).is_some_and(|r| pred(&r["data"]))
            })
            .await;
        reading(&p, device, part, value).unwrap().clone()
    }

    async fn availability(&mut self, device: &str, a: &str) {
        self.wait("inventory.changed", |p| {
            p["updated"]
                .as_array()
                .is_some_and(|u| u.iter().any(|d| d["device"] == device && d["availability"] == a))
        })
        .await;
    }

    async fn moved(&mut self, flow: &Value) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == *flow).await["step"].clone()
    }

    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// A conversation that starts with a form; returns the step it ends with.
    async fn add(&mut self, flow: &str, input: Value) -> Value {
        let s = self.ok("setup.start", json!({ "flow": flow })).await;
        assert_eq!(s["step"]["kind"], "form", "{s}");
        let id = s["flow_id"].clone();
        let s = self.step(&id, input).await;
        assert_eq!(s["kind"], "progress", "{s}");
        self.moved(&id).await
    }

    async fn command(
        &mut self,
        op: &str,
        device: &str,
        part: &str,
        capability: &str,
        command: &str,
    ) -> Value {
        self.ok(
            "command",
            json!({"op": op, "device": device, "part": part, "capability": capability, "command": command,
                   "args": {}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}}),
        )
        .await;
        self.wait("operation.updated", |p| p["op"] == op).await
    }
}

fn reading<'a>(params: &'a Value, device: &str, part: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .rev()
        .find(|r| r["device"] == device && r["part"] == part && r["value"] == value)
}

fn start(dir: &Path) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "servers");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: ["--discovery-ms", "200", "--interval-ms", "300"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    };
    (endpoint, tokio::spawn(homesm_servers::run(args)))
}

async fn begin(endpoint: &str) -> Core {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "servers");
    core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    core
}

async fn stop(mut core: Core, module: JoinHandle<std::io::Result<()>>) {
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

fn temp(what: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "homesm-servers-e2e-{what}-{}",
        homesm_base::ids::random(8)
    ))
}

fn parts(dev: &Value) -> Vec<String> {
    dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn a_nas_is_read_restarted_and_shut_down() {
    let state = dsm();
    let (port, fake) = http(Some(acceptor()), dsm_handler(state.clone())).await;
    let dir = temp("nas");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    // A wrong password is said so.
    let address = format!("127.0.0.1:{port}");
    let s = core
        .add(
            "synology",
            json!({"address": address, "user": "homesm", "password": "wrong"}),
        )
        .await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("refused the user name or password"),
        "{s}"
    );

    let s = core
        .add(
            "synology",
            json!({"address": address, "user": "homesm", "password": "right horse"}),
        )
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Synology DS1821+");
    assert!(s["text"].as_str().unwrap().contains("over HTTPS"), "{s}");
    // The conversation's session is ended.
    assert_eq!(lock(&state).logouts, 1);
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == NAS)
        .await;
    let dev = &added["added"][0];
    assert_eq!(dev["kind"], "nas");
    assert_eq!(dev["maker"], "Synology");
    assert_eq!(dev["model"], "DS1821+");
    assert_eq!(dev["versions"]["software"], "DSM 7.2.2-72806 Update 3");
    assert_eq!(parts(dev), ["main", "volume_1", "disk_sata1", "disk_sata2"]);
    let caps: Vec<&str> = dev["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    assert_eq!(
        caps,
        [
            "processor",
            "memory",
            "uptime",
            "temperature_measurement",
            "restart",
            "shutdown"
        ]
    );
    core.reading(NAS, "volume_1", "state", |d| d == "healthy").await;
    core.wait("values.changed", |p| {
        p["readings"].as_array().unwrap().iter().any(|r| {
            r["device"] == NAS && r["capability"] == "processor" && r["value"] == "usage" && r["data"] == 11.0
        })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, NAS, "volume_1", "free").unwrap()["data"],
        12000138625024.0
    );
    assert_eq!(
        reading(&values, NAS, "disk_sata2", "temperature").unwrap()["data"],
        33.0
    );
    assert_eq!(
        reading(&values, NAS, "main", "temperature").unwrap()["data"],
        44.0
    );
    let kept = std::fs::read_to_string(dir.join("data/servers.json")).unwrap();
    assert!(
        kept.contains("\"pin\"") && !kept.contains("right horse"),
        "{kept}"
    );
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains("right horse"));

    // A volume that lost a disk.
    lock(&state).volume_status = "degraded".into();
    core.reading(NAS, "volume_1", "state", |d| d == "degraded").await;

    // The session ends: the module signs in again by itself.
    let before = {
        let mut d = lock(&state);
        d.sid = None;
        d.temperature = 47;
        d.logins
    };
    core.reading(NAS, "main", "temperature", |d| d == 47.0).await;
    assert_eq!(lock(&state).logins, before + 1);

    // Restart and shut down; a command it does not have.
    let op = core.command("op_r", NAS, "main", "restart", "restart").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let op = core.command("op_s", NAS, "main", "shutdown", "shut_down").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(lock(&state).actions, ["reboot", "shutdown"]);
    let e = core
        .call(
            "command",
            json!({"op": "op_x", "device": NAS, "part": "main", "capability": "onoff", "command": "turn_on",
                   "args": {}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // It does not answer, then answers again.
    core.unread.clear();
    lock(&state).down = true;
    core.availability(NAS, "offline").await;
    lock(&state).down = false;
    core.availability(NAS, "online").await;

    // Its password is changed on the NAS: the account is refused.
    core.reading(NAS, "main", "temperature", |_| true).await;
    core.unread.clear();
    {
        let mut d = lock(&state);
        d.password = "changed".into();
        d.sid = None;
    }
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("refused the user name or password"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    core.availability(NAS, "offline").await;
    lock(&state).password = "right horse".into();
    core.wait("health.changed", |p| p["state"] == "ok").await;
    core.availability(NAS, "online").await;

    // Kept over a restart of the module, and removed: the session is ended.
    stop(core, module).await;
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    core.reading(NAS, "main", "temperature", |_| true).await;
    let logouts = lock(&state).logouts;
    core.ok("device.remove", json!({"device": NAS})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == NAS).await;
    for _ in 0..50 {
        if lock(&state).logouts > logouts {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(lock(&state).logouts, logouts + 1);
    assert!(
        !std::fs::read_to_string(dir.join("data/secrets.json"))
            .unwrap()
            .contains("right horse")
    );
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_ups_reports_a_power_cut() {
    let state = Arc::new(Mutex::new(Nut {
        ups: BTreeMap::from([
            (
                "office".to_owned(),
                ("CyberPower in the office".to_owned(), fixture("CP1500PFCLCD")),
            ),
            (
                "rack".to_owned(),
                ("Description unavailable".to_owned(), fixture("PR3000RT2U")),
            ),
        ]),
        login: Some(("monuser".into(), "secret".into())),
        down: false,
    }));
    let (port, fake) = nut_server(state.clone()).await;
    let dir = temp("nut");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    // The search, then an address; the server asks for an account.
    let s = core.ok("setup.start", json!({"flow": "nut"})).await;
    let flow = s["flow_id"].clone();
    assert_eq!(s["step"]["kind"], "progress", "{s}");
    let pick = core.moved(&flow).await;
    assert_eq!(pick["kind"], "choice", "{pick}");
    let f = core.step(&flow, json!({"choice": "address"})).await;
    assert_eq!(f["kind"], "form", "{f}");
    let address = format!("127.0.0.1:{port}");
    let s = core.step(&flow, json!({ "address": address })).await;
    assert_eq!(s["kind"], "progress", "{s}");
    let f = core.moved(&flow).await;
    assert_eq!(f["kind"], "form", "{f}");
    assert!(
        f["text"]
            .as_str()
            .unwrap()
            .contains("does not let this machine read it"),
        "{f}"
    );
    let s = core
        .step(
            &flow,
            json!({"address": address, "user": "monuser", "password": "secret"}),
        )
        .await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added 2 UPSes");
    let mut ids = Vec::new();
    for _ in 0..2 {
        let a = core
            .wait("inventory.changed", |p| p["added"][0]["kind"] == "ups")
            .await;
        ids.push((
            a["added"][0]["device"].as_str().unwrap().to_owned(),
            a["added"][0].clone(),
        ));
    }
    ids.sort_by_key(|(_, d)| d["model"].as_str().unwrap().to_owned());
    let (office, dev) = ids[0].clone();
    assert_eq!(dev["model"], "CP1500PFCLCD");
    assert_eq!(dev["maker"], "CPS");
    assert_eq!(dev["suggested_name"], "CyberPower in the office");
    let (rack, dev) = ids[1].clone();
    assert_eq!(dev["model"], "PR3000RT2U");
    assert_eq!(dev["identifiers"][0]["value"], "PYVJO2000034");
    assert_eq!(rack, "ups_pyvjo2000034");

    core.reading(&office, "main", "state", |d| d == "on_mains").await;
    core.reading(&office, "main", "runtime", |d| d == 10530.0).await;
    assert!(
        core.seen.iter().all(|(m, _)| m != "events"),
        "no event at the first read"
    );

    // The power fails, the battery runs low, the power comes back.
    let set = |status: &str| {
        let mut n = lock(&state);
        let vars = &mut n.ups.get_mut("office").unwrap().1;
        vars.insert("ups.status".into(), status.into());
    };
    set("OB DISCHRG");
    let e = core
        .wait("events", |p| {
            p["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["device"] == office.as_str())
        })
        .await;
    assert_eq!(e["events"][0]["event"], "on_battery");
    assert_eq!(e["events"][0]["capability"], "ups");
    core.reading(&office, "main", "state", |d| d == "on_battery")
        .await;
    set("OB DISCHRG LB");
    let e = core
        .wait("events", |p| p["events"][0]["event"] == "battery_low")
        .await;
    assert_eq!(e["events"][0]["device"], office.as_str());
    core.reading(&office, "main", "low", |d| d == true).await;
    set("OL CHRG");
    core.wait("events", |p| p["events"][0]["event"] == "on_mains")
        .await;
    core.reading(&office, "main", "state", |d| d == "on_mains").await;

    // The server does not answer, then answers again.
    core.unread.clear();
    lock(&state).down = true;
    core.availability(&office, "offline").await;
    lock(&state).down = false;
    core.availability(&office, "online").await;

    // One UPS removed: the other is read on.
    core.ok("device.remove", json!({"device": rack})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == rack.as_str())
        .await;
    lock(&state)
        .ups
        .get_mut("office")
        .unwrap()
        .1
        .insert("battery.charge".into(), "80".into());
    core.reading(&office, "main", "level", |d| d == 80.0).await;
    let kept = std::fs::read_to_string(dir.join("data/servers.json")).unwrap();
    assert!(!kept.contains(&rack) && kept.contains(&office), "{kept}");
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn adguard_home_is_switched() {
    let state = adguard();
    let (port, fake) = http(None, adguard_handler(state.clone())).await;
    let dir = temp("adguard");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    let address = format!("127.0.0.1:{port}");
    let s = core
        .add(
            "adguard",
            json!({"address": address, "user": "user", "password": "nope"}),
        )
        .await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(s["text"].as_str().unwrap().contains("refused"), "{s}");
    let s = core
        .add(
            "adguard",
            json!({"address": address, "user": "user", "password": "pass"}),
        )
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["kind"] == "dns_filter")
        .await;
    let dev = &added["added"][0];
    let id = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(dev["model"], "AdGuard Home");
    assert_eq!(dev["versions"]["software"], "v0.107.50");
    assert_eq!(
        parts(dev),
        [
            "main",
            "protection",
            "filtering",
            "safe_browsing",
            "parental",
            "safe_search"
        ]
    );
    core.reading(&id, "main", "blocked_share", |d| d == 25.0).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(reading(&values, &id, "main", "queries").unwrap()["data"], 1200.0);
    assert_eq!(
        reading(&values, &id, "main", "response_time").unwrap()["data"],
        0.0125
    );
    assert_eq!(reading(&values, &id, "protection", "on").unwrap()["data"], true);
    assert_eq!(reading(&values, &id, "safe_search", "on").unwrap()["data"], false);

    // Protection off; safe search toggled on with its other settings kept.
    let op = core.command("op_p", &id, "protection", "onoff", "turn_off").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(!lock(&state).protection);
    core.reading(&id, "protection", "on", |d| d == false).await;
    let op = core.command("op_s", &id, "safe_search", "onoff", "toggle").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(lock(&state).safesearch["enabled"], true);
    let op = core.command("op_f", &id, "filtering", "onoff", "turn_off").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(!lock(&state).filtering);
    let op = core
        .command("op_b", &id, "safe_browsing", "onoff", "turn_on")
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(lock(&state).safebrowsing);

    // It does not answer, then answers again.
    core.unread.clear();
    lock(&state).down = true;
    core.availability(&id, "offline").await;
    lock(&state).down = false;
    core.availability(&id, "online").await;
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
