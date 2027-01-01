//! Fakes on this machine: SLZB devices answering SLZB-OS's API v3 as
//! `web-api-v3.md` describes it (or only the old API of a firmware without
//! it), with their WebSocket, their Digest sign-in, their commands and
//! their updates; SMLIGHT's update server; and an mDNS responder. Each
//! records what it was sent; the tests read and change their state.

#![allow(dead_code)]

pub mod hub;

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use md5::{Digest as _, Md5};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn md5(s: &str) -> String {
    Md5::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---------------------------------------------------------------- HTTP

pub struct Req {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Req {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Resp {
    pub fn json(status: u16, v: Value) -> Resp {
        Resp {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: v.to_string(),
        }
    }
    pub fn text(status: u16, body: &str) -> Resp {
        Resp {
            status,
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: body.into(),
        }
    }
    fn error(status: u16, code: &str) -> Resp {
        Resp::json(status, json!({"error": {"code": code}}))
    }
}

async fn read_req<S: AsyncRead + Unpin>(s: &mut S) -> Option<Req> {
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 * 1024 || s.read_exact(&mut b).await.is_err() {
            return None;
        }
        head.push(b[0]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = text.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let len: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len.min(1 << 20)];
    s.read_exact(&mut body).await.ok()?;
    Some(Req {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

async fn write_resp<S: AsyncWrite + Unpin>(s: &mut S, r: Resp) {
    let mut out = format!("HTTP/1.1 {} X\r\n", r.status);
    for (k, v) in &r.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        r.body.len()
    ));
    out.push_str(&r.body);
    let _ = s.write_all(out.as_bytes()).await;
    let _ = s.shutdown().await;
}

// ---------------------------------------------------------------- SLZB-OS

/// What a fake SLZB device is and does.
pub struct SlzbState {
    /// Its resources, as `GET /api/v3/<name>` answers them.
    pub res: BTreeMap<String, Value>,
    /// No API v3: `/ha_info` answers this (`None`: 401, a web password).
    pub legacy: Option<Option<Value>>,
    /// The web password.
    pub password: Option<(String, String)>,
    pub sessions: Vec<String>,
    pub nonces: Vec<String>,
    /// Both of its WebSocket sessions are taken by browsers.
    pub sessions_full: bool,
    pub log: Vec<(String, String, Value)>,
    pub subs: Vec<String>,
    pub ws_opened: usize,
    pub logins: usize,
    pub wrong_logins: usize,
    /// The version an OTA installs.
    pub ota_to: String,
    pub down: bool,
}

impl SlzbState {
    /// The SLZB-Ultima3 as recorded: two radios, an ESP32-S3.
    pub fn ultima3() -> SlzbState {
        let mut res = BTreeMap::new();
        for n in [
            "system",
            "network",
            "internet",
            "radios",
            "radioflash",
            "ota",
            "leds",
            "updates",
            "lte",
            "otbr",
            "zhb",
        ] {
            res.insert(n.to_owned(), fixture(&format!("ultima3/{n}")));
        }
        SlzbState::with(res)
    }

    /// An SLZB-06 on a classic ESP32: one CC2652P radio, no LTE, no Ultima
    /// resources (404).
    pub fn slzb06(mac: &str) -> SlzbState {
        let mut res = BTreeMap::new();
        res.insert(
            "system".into(),
            json!({"model": "SLZB-06", "devType": 1, "hwRev": 2, "name": "SLZB-06", "fw": "v3.4.5.dev1",
                   "build": 20261108, "chip": {"model": "ESP32", "cores": 2, "mhz": 240, "flash": 4194304},
                   "flags": {"u": false, "mr": false, "ult": false, "rr": false, "zhb": true, "usb": false, "lte": false},
                   "radios": 1, "uptimeMs": 600000, "time": 1794236444, "temp": 44.5,
                   "mem": {"ram": {"total": 200000, "free": 90000, "min": 80000, "largest": 60000},
                           "fs": {"total": 1048576, "used": 262144}},
                   "web": {"maxSessions": 2, "sessions": 0}}),
        );
        res.insert(
            "network".into(),
            json!({"mode": "ethernet", "modes": ["ethernet", "wifi", "usb"],
                   "status": {"ethernet": {"connected": true, "mac": "AA:00:00:00:00:01", "ip": "127.0.0.1", "speed": 100},
                              "wifi": {"mode": "off", "connected": false, "mac": mac}}}),
        );
        res.insert("internet".into(), json!({"state": "unknown"}));
        res.insert(
            "radios".into(),
            json!({"radios": [{"idx": 0, "chip": "CC2652P", "family": "cc26", "baud": 115200, "port": 6638,
                   "mode": "coordinator", "modes": ["coordinator", "router", "thread_rcp", "zigbee_hub"],
                   "fw": {"version": 20240710, "channel": "release"}, "socket": {"clients": 0}}]}),
        );
        res.insert(
            "radioflash".into(),
            json!({"state": "idle", "idx": null, "percent": 0}),
        );
        res.insert("ota".into(), json!({"state": "idle", "source": "", "percent": 0}));
        res.insert(
            "leds".into(),
            json!({"disabled": false, "off": {"service": false}, "nightMode": {"enabled": false, "start": 22, "end": 7}}),
        );
        res.insert(
            "updates".into(),
            json!({"channel": "release", "lastCheck": {"core": null, "radio1": null}}),
        );
        SlzbState::with(res)
    }

    /// An SLZB-U2L-Bridge: no radio, Wi-Fi and USB only, no LEDs.
    pub fn u2l(mac: &str) -> SlzbState {
        let mut res = BTreeMap::new();
        res.insert(
            "system".into(),
            json!({"model": "SLZB-U2L-Bridge", "devType": 40, "hwRev": 1, "name": "u2l-bridge", "fw": "v3.4.5",
                   "chip": {"model": "ESP32-S3"}, "flags": {"u": true, "lte": true}, "radios": 0, "uptimeMs": 5000,
                   "mem": {"ram": {"total": 300000, "free": 200000}, "fs": {"total": 3538944, "used": 100000}}}),
        );
        res.insert(
            "network".into(),
            json!({"mode": "wifi", "modes": ["wifi", "usb"],
                   "status": {"wifi": {"mode": "sta", "connected": true, "mac": mac, "ip": "127.0.0.1", "rssi": -58}}}),
        );
        res.insert("internet".into(), json!({"state": "ok"}));
        res.insert("radios".into(), json!({"radios": []}));
        res.insert(
            "radioflash".into(),
            json!({"state": "idle", "idx": null, "percent": 0}),
        );
        res.insert("ota".into(), json!({"state": "idle", "source": "", "percent": 0}));
        res.insert("updates".into(), json!({"channel": "any"}));
        res.insert(
            "lte".into(),
            json!({"available": false, "enabled": false, "primary": false, "status": {"state": "off", "modem": false}}),
        );
        SlzbState::with(res)
    }

    /// An SLZB-OS without API v3 whose `/ha_info` answers (or, `None`, asks
    /// for its password).
    pub fn legacy(ha_info: Option<Value>) -> SlzbState {
        let mut s = SlzbState::with(BTreeMap::new());
        s.legacy = Some(ha_info);
        s
    }

    fn with(res: BTreeMap<String, Value>) -> SlzbState {
        SlzbState {
            res,
            legacy: None,
            password: None,
            sessions: Vec::new(),
            nonces: Vec::new(),
            sessions_full: false,
            log: Vec::new(),
            subs: Vec::new(),
            ws_opened: 0,
            logins: 0,
            wrong_logins: 0,
            ota_to: "v3.4.6".into(),
            down: false,
        }
    }
}

#[derive(Debug, Clone)]
enum Push {
    Res(String, Value),
    Resync,
    Close,
}

pub struct FakeSlzb {
    pub addr: SocketAddr,
    pub state: Arc<Mutex<SlzbState>>,
    push: broadcast::Sender<Push>,
    task: JoinHandle<()>,
}

impl FakeSlzb {
    pub async fn start(ip: &str, port: u16, state: SlzbState) -> FakeSlzb {
        let listener = TcpListener::bind((ip, port)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(state));
        let (push, _) = broadcast::channel(64);
        let st = state.clone();
        let tx = push.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let st = st.clone();
                let tx = tx.clone();
                tokio::spawn(serve(tcp, st, tx));
            }
        });
        FakeSlzb {
            addr,
            state,
            push,
            task,
        }
    }

    /// `ip:port` as a person types it.
    pub fn host(&self) -> String {
        self.addr.to_string()
    }

    /// Pushes a change of a resource to every WebSocket subscribed to it.
    pub fn change(&self, r: &str, d: Value) {
        {
            let mut s = lock(&self.state);
            if let Some(v) = s.res.get_mut(r) {
                merge(v, &d);
            }
        }
        let _ = self.push.send(Push::Res(r.into(), d));
    }

    pub fn resync(&self) {
        let _ = self.push.send(Push::Resync);
    }

    /// Closes every WebSocket, as a restart does.
    pub fn drop_sockets(&self) {
        let _ = self.push.send(Push::Close);
    }

    pub fn log(&self) -> Vec<(String, String, Value)> {
        lock(&self.state).log.clone()
    }

    pub fn posted(&self, path: &str) -> Vec<Value> {
        self.log()
            .into_iter()
            .filter(|(m, p, _)| m != "GET" && p == path)
            .map(|(_, _, b)| b)
            .collect()
    }
}

impl Drop for FakeSlzb {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn merge(into: &mut Value, d: &Value) {
    match (into, d) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(k) {
                    Some(old) if old.is_object() && v.is_object() => merge(old, v),
                    _ => {
                        a.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (into, d) => *into = d.clone(),
    }
}

fn signed_in(st: &SlzbState, req: &Req) -> bool {
    if st.password.is_none() {
        return true;
    }
    let cookie = req.header("cookie").unwrap_or_default();
    st.sessions
        .iter()
        .any(|s| cookie.split(';').any(|c| c.trim() == format!("SLZB_SID3={s}")))
}

async fn serve(mut tcp: TcpStream, st: Arc<Mutex<SlzbState>>, push: broadcast::Sender<Push>) {
    let Some(req) = read_req(&mut tcp).await else {
        return;
    };
    if lock(&st).down {
        return;
    }
    if req.path == "/api/v3/ws" && lock(&st).legacy.is_none() {
        websocket(tcp, req, st, push).await;
        return;
    }
    {
        let mut s = lock(&st);
        let body = req.json();
        s.log.push((req.method.clone(), req.path.clone(), body));
    }
    let resp = answer(&req, &st, &push);
    write_resp(&mut tcp, resp).await;
}

fn answer(req: &Req, st: &Arc<Mutex<SlzbState>>, push: &broadcast::Sender<Push>) -> Resp {
    let mut s = lock(st);
    if let Some(ha) = s.legacy.clone() {
        return match (req.path.as_str(), ha) {
            ("/ha_info", Some(v)) => Resp::json(200, v),
            ("/ha_info", None) => Resp::text(401, "unauthorized"),
            _ => Resp::text(404, "Not found"),
        };
    }
    let path = req.path.split('?').next().unwrap_or_default().to_owned();
    match (req.method.as_str(), path.as_str()) {
        ("GET", "/api/v3/health") => {
            let fw = s.res["system"]["fw"].clone();
            return Resp::json(200, json!({"ok": true, "fw": fw}));
        }
        ("GET", "/api/v3/auth") => {
            let enabled = s.password.is_some();
            let signed = signed_in(&s, req);
            return Resp::json(200, json!({"enabled": enabled, "signedIn": signed}));
        }
        ("GET", "/api/v3/auth/challenge") => {
            let nonce = format!("n{}", s.nonces.len() + 1);
            s.nonces.push(nonce.clone());
            return Resp::json(
                200,
                json!({"realm": "slzb", "qop": "auth", "nonce": nonce, "opaque": "o"}),
            );
        }
        ("POST", "/api/v3/auth/login") => {
            let b = req.json();
            let nonce = b["nonce"].as_str().unwrap_or_default().to_owned();
            if !s.nonces.contains(&nonce) {
                return Resp::error(401, "stale_nonce");
            }
            s.nonces.retain(|n| *n != nonce);
            let Some((user, pass)) = s.password.clone() else {
                return Resp::error(401, "wrong_credentials");
            };
            let ha1 = md5(&format!("{user}:slzb:{pass}"));
            let ha2 = md5("POST:/api/v3/auth/login");
            let want = md5(&format!(
                "{ha1}:{nonce}:{}:{}:auth:{ha2}",
                b["nc"].as_str().unwrap_or_default(),
                b["cnonce"].as_str().unwrap_or_default()
            ));
            if b["user"] != user.as_str() || b["response"] != want.as_str() {
                s.wrong_logins += 1;
                return Resp::error(401, "wrong_credentials");
            }
            s.logins += 1;
            let sid = format!("sid{}", s.logins);
            // A newer sign-in pushes the oldest out beyond two.
            s.sessions.push(sid.clone());
            let mut r = Resp::json(200, json!({"ok": true}));
            r.headers.push((
                "Set-Cookie".into(),
                format!("SLZB_SID3={sid}; HttpOnly; SameSite=Strict"),
            ));
            return r;
        }
        ("POST", "/api/v3/auth/logout") => {
            let cookie = req.header("cookie").unwrap_or_default().to_owned();
            s.sessions.retain(|x| !cookie.contains(x.as_str()));
            return Resp::json(200, json!({"ok": true}));
        }
        _ => {}
    }
    if !signed_in(&s, req) {
        return Resp::error(401, "auth_required");
    }
    if req.method != "GET"
        && req.header("x-slzb-ui").is_none()
        && req.header("content-type") != Some("application/json")
    {
        return Resp::error(403, "cross_site");
    }
    let tx = push.clone();
    let state = st.clone();
    match (req.method.as_str(), path.as_str()) {
        ("GET", p) => {
            let name = p.trim_start_matches("/api/v3/");
            match s.res.get(name) {
                Some(v) => Resp::json(200, v.clone()),
                None => Resp::error(404, "not_found"),
            }
        }
        ("PATCH", "/api/v3/leds") => {
            let b = req.json();
            let Some(leds) = s.res.get_mut("leds") else {
                return Resp::error(404, "not_found");
            };
            merge(leds, &b);
            let state = leds.clone();
            let _ = tx.send(Push::Res("leds".into(), b));
            Resp::json(200, json!({"ok": true, "needReboot": false, "state": state}))
        }
        ("POST", "/api/v3/internet/check") => {
            if let Some(i) = s.res.get_mut("internet") {
                *i = json!({"state": "ok", "ageS": 0});
            }
            let _ = tx.send(Push::Res("internet".into(), json!({"state": "ok", "ageS": 0})));
            Resp::json(200, json!({"ok": true}))
        }
        ("POST", "/api/v3/system/reboot") => {
            drop(s);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                {
                    let mut s = lock(&state);
                    if let Some(sys) = s.res.get_mut("system") {
                        sys["uptimeMs"] = json!(800);
                    }
                }
                let _ = tx.send(Push::Close);
            });
            Resp::json(200, json!({"ok": true}))
        }
        ("POST", p) if p.starts_with("/api/v3/radios/") && p.ends_with("/restart") => {
            Resp::json(200, json!({"ok": true}))
        }
        ("POST", "/api/v3/ota/url") => {
            let to = s.ota_to.clone();
            drop(s);
            tokio::spawn(async move {
                for (state, pct) in [
                    ("downloading", 0),
                    ("downloading", 40),
                    ("writing", 70),
                    ("writing", 100),
                    ("done", 100),
                ] {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    let d = json!({"state": state, "source": "url", "percent": pct});
                    let _ = tx.send(Push::Res("ota".into(), d));
                }
                {
                    let mut s = lock(&state);
                    if let Some(sys) = s.res.get_mut("system") {
                        sys["fw"] = json!(to);
                        sys["uptimeMs"] = json!(900);
                    }
                }
                let _ = tx.send(Push::Close);
            });
            Resp::json(200, json!({"ok": true}))
        }
        ("POST", p) if p.starts_with("/api/v3/radios/") && p.ends_with("/flash") => {
            let n: u64 = p
                .trim_start_matches("/api/v3/radios/")
                .trim_end_matches("/flash")
                .parse()
                .unwrap_or(0);
            let b = req.json();
            drop(s);
            tokio::spawn(async move {
                for (state, pct) in [
                    ("downloading", 10),
                    ("bootloader", 20),
                    ("flashing", 60),
                    ("done", 100),
                ] {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    let d = json!({"state": state, "idx": n - 1, "percent": pct});
                    let _ = tx.send(Push::Res("radioflash".into(), d));
                }
                let radios = {
                    let mut s = lock(&state);
                    let r = s.res.get_mut("radios").unwrap();
                    r["radios"][(n - 1) as usize]["fw"]["version"] = b["version"].clone();
                    r.clone()
                };
                let _ = tx.send(Push::Res("radios".into(), radios));
            });
            Resp::json(200, json!({"ok": true}))
        }
        _ => Resp::error(404, "not_found"),
    }
}

async fn websocket(mut tcp: TcpStream, req: Req, st: Arc<Mutex<SlzbState>>, push: broadcast::Sender<Push>) {
    let Some(key) = req.header("sec-websocket-key") else {
        return;
    };
    let accept = derive_accept_key(key.as_bytes());
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if tcp.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let mut ws = WebSocketStream::from_raw_socket(tcp, Role::Server, None).await;
    let (full, authorized) = {
        let s = lock(&st);
        (s.sessions_full, signed_in(&s, &req))
    };
    if !authorized {
        let _ = ws
            .send(Message::text(
                json!({"t": "error", "code": "auth_required"}).to_string(),
            ))
            .await;
        let _ = ws.close(None).await;
        return;
    }
    if full {
        let _ = ws
            .send(Message::text(
                json!({"t": "error", "code": "too_many_sessions"}).to_string(),
            ))
            .await;
        let _ = ws.close(None).await;
        return;
    }
    lock(&st).ws_opened += 1;
    let mut rx = push.subscribe();
    let _ = ws
        .send(Message::text(json!({"t": "hello", "max": 2}).to_string()))
        .await;
    let mut subs: Vec<String> = Vec::new();
    loop {
        tokio::select! {
            m = ws.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap_or_default();
                    match v["op"].as_str() {
                        Some("sub") => {
                            for r in v["r"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                                subs.push(r.to_owned());
                                lock(&st).subs.push(r.to_owned());
                            }
                        }
                        Some("ping") => {
                            let _ = ws.send(Message::text(json!({"t": "pong"}).to_string())).await;
                        }
                        _ => {}
                    }
                }
                Some(Ok(_)) => {}
                _ => return,
            },
            p = rx.recv() => match p {
                Ok(Push::Res(r, d)) if subs.contains(&r) => {
                    let m = json!({"t": "res", "r": r, "o": "device", "d": d}).to_string();
                    if ws.send(Message::text(m)).await.is_err() {
                        return;
                    }
                }
                Ok(Push::Resync) => {
                    let _ = ws.send(Message::text(json!({"t": "resync"}).to_string())).await;
                }
                Ok(Push::Close) => {
                    let _ = ws.close(None).await;
                    return;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            },
        }
    }
}

// ---------------------------------------------------------------- the update server

/// SMLIGHT's update server: the lists by their query.
pub struct UpdateServer {
    pub addr: SocketAddr,
    pub asked: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl UpdateServer {
    pub async fn start(lists: BTreeMap<String, Value>) -> UpdateServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let lists = Arc::new(lists);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut tcp, _)) = listener.accept().await else {
                    return;
                };
                let lists = lists.clone();
                let log = log.clone();
                tokio::spawn(async move {
                    let Some(req) = read_req(&mut tcp).await else {
                        return;
                    };
                    let query = req
                        .path
                        .split_once('?')
                        .map(|(_, q)| q.to_owned())
                        .unwrap_or_default();
                    lock(&log).push(query.clone());
                    let r = match lists.get(&query) {
                        Some(v) => Resp::json(200, v.clone()),
                        None => Resp::json(200, json!([])),
                    };
                    write_resp(&mut tcp, r).await;
                });
            }
        });
        UpdateServer { addr, asked, task }
    }

    pub fn url(&self) -> String {
        format!("http://{}/services/api/slzb-06x-ota.php", self.addr)
    }
}

impl Drop for UpdateServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

// ---------------------------------------------------------------- mDNS

/// Answers every mDNS question, from each answer's own address, with the
/// answers given: what the devices on 127.0.0.x announce.
pub struct Responder {
    pub addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Responder {
    /// `answers`: the source address of each and the packet it sends.
    pub async fn start(answers: Vec<(IpAddr, Vec<u8>)>) -> Responder {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            loop {
                let Ok((n, from)) = socket.recv_from(&mut buf).await else {
                    return;
                };
                // Only questions for services: a device answers no question for another's name.
                if n < 4 || buf[n - 4..n - 2] != [0, 12] {
                    continue;
                }
                for (ip, packet) in &answers {
                    if let Ok(s) = UdpSocket::bind((*ip, 0)).await {
                        let _ = s.send_to(packet, from).await;
                    }
                }
            }
        });
        Responder { addr, task }
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.task.abort();
    }
}

// ---------------------------------------------------------------- SMHUB

/// A TLS acceptor with a certificate made for the test, and its SHA-256.
pub fn acceptor() -> (tokio_rustls::TlsAcceptor, String) {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let id = homesm_tv::identity::generate("smhub.local").unwrap();
    let config = homesm_tls::Link::Outside
        .server()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(id.cert.clone())],
            PrivateKeyDer::Pkcs8(id.key.clone().into()),
        )
        .unwrap();
    let pin: String = <sha2::Sha256 as sha2::Digest>::digest(&id.cert)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    (tokio_rustls::TlsAcceptor::from(Arc::new(config)), pin)
}
