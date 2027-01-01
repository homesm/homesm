//! The solar module end to end, against fakes on local ports: a Modbus TCP
//! device that answers a SunSpec map (written from the SunSpec Alliance's
//! model definitions), a Huawei SUN2000's and a Sungrow SH's registers
//! (written from the open-source projects' register tables); a Fronius
//! answering its Solar API with the answers Home Assistant's tests recorded;
//! a Powerwall's gateway over TLS with a certificate of its own, answering
//! as the community's capture of firmware 21.44 recorded it. This test is
//! the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap()
}

async fn free_port() -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    l.local_addr().unwrap().port()
}

// ---------------------------------------------------------------- a Modbus TCP device

#[derive(Default)]
struct Regs {
    /// Each register by unit, function code and address.
    map: HashMap<(u8, u8, u16), u16>,
    /// Takes connections and closes them at once.
    down: bool,
    /// A fault pinned to one request: (unit, address, exception code, how
    /// many times more).
    fault: Option<(u8, u16, u8, u32)>,
    /// When the fault was answered its last time, ms since 1970.
    served_at: i64,
    /// Connections taken.
    connections: u32,
}

type Shared = Arc<Mutex<Regs>>;

const HOLDING: u8 = 3;
const INPUT: u8 = 4;

fn set(r: &Shared, unit: u8, code: u8, start: u16, words: &[u16]) {
    let mut r = lock(r);
    for (i, w) in words.iter().enumerate() {
        r.map.insert((unit, code, start + i as u16), *w);
    }
}

async fn modbus(state: Shared) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            if lock(&state).down {
                continue;
            }
            lock(&state).connections += 1;
            let state = state.clone();
            tokio::spawn(async move {
                loop {
                    let mut head = [0u8; 7];
                    if s.read_exact(&mut head).await.is_err() {
                        return;
                    }
                    let len = u16::from_be_bytes([head[4], head[5]]) as usize;
                    let mut pdu = vec![0u8; len - 1];
                    if s.read_exact(&mut pdu).await.is_err() || lock(&state).down {
                        return;
                    }
                    let (unit, code) = (head[6], pdu[0]);
                    let addr = u16::from_be_bytes([pdu[1], pdu[2]]);
                    let count = u16::from_be_bytes([pdu[3], pdu[4]]);
                    let words: Option<Vec<u16>> = {
                        let r = lock(&state);
                        (0..count)
                            .map(|i| r.map.get(&(unit, code, addr + i)).copied())
                            .collect()
                    };
                    let fault = {
                        let mut r = lock(&state);
                        let hit = match &mut r.fault {
                            Some((u, a, c, n)) if *u == unit && *a == addr && *n > 0 => {
                                *n -= 1;
                                Some((*c, *n == 0))
                            }
                            _ => None,
                        };
                        if let Some((_, true)) = hit {
                            r.served_at = homesm_base::time::now_ms();
                        }
                        hit.map(|h| h.0)
                    };
                    let answer = match words {
                        _ if fault.is_some() => vec![code | 0x80, fault.unwrap_or_default()],
                        Some(w) => {
                            let mut a = vec![code, (w.len() * 2) as u8];
                            for x in w {
                                a.extend_from_slice(&x.to_be_bytes());
                            }
                            a
                        }
                        // No such register.
                        None => vec![code | 0x80, 2],
                    };
                    let mut f = head[..4].to_vec();
                    f.extend_from_slice(&((answer.len() + 1) as u16).to_be_bytes());
                    f.push(unit);
                    f.extend(answer);
                    if s.write_all(&f).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, task)
}

/// Pins a fault: the next `n` requests for `addr` of `unit` are answered
/// with the exception `code`.
fn fault(r: &Shared, unit: u8, addr: u16, code: u8, n: u32) {
    lock(r).fault = Some((unit, addr, code, n));
}

/// Waits until the fault pinned was answered as often as asked; when it
/// was answered its last time, ms since 1970.
async fn faults_done(r: &Shared) -> i64 {
    while lock(r).fault.is_some_and(|f| f.3 > 0) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    lock(r).served_at
}

/// Text as registers, two letters each.
fn words(text: &str, count: usize) -> Vec<u16> {
    let mut b = text.as_bytes().to_vec();
    b.resize(count * 2, 0);
    b.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect()
}

fn hi(v: i64) -> [u16; 2] {
    let v = v as u32;
    [(v >> 16) as u16, v as u16]
}

fn lo(v: i64) -> [u16; 2] {
    let v = v as u32;
    [v as u16, (v >> 16) as u16]
}

/// A model's points, "not implemented" (0xFFFF) but where set.
fn model(len: usize, set: &[(usize, &[u16])]) -> Vec<u16> {
    let mut p = vec![0xFFFF; len];
    for (off, w) in set {
        p[*off..*off + w.len()].copy_from_slice(w);
    }
    p
}

/// A SunSpec map at 40000: common, inverter 103, MPPT 160 with two
/// strings, meter 203 and battery 802 (`full`), or common and an inverter.
fn sunspec(r: &Shared, unit: u8, day: bool, full: bool) {
    let mut regs = vec![0x5375, 0x6E53, 1, 66];
    let mut common = model(66, &[(64, &[1])]);
    common[0..16].copy_from_slice(&words("Fronius", 16));
    common[16..32].copy_from_slice(&words("Symo GEN24 10.0", 16));
    common[48..64].copy_from_slice(&words("34119102", 16));
    regs.extend(common);
    // 1,234.5 W out by day (W 12345, W_SF −1); 12,345,678 Wh produced.
    let w: u16 = if day { 12345 } else { 0 };
    let inverter = model(
        50,
        &[
            (12, &[w, (-1i16) as u16]),
            (22, &hi(12_345_678)),
            (24, &[0]),
            (36, &[4]),
        ],
    );
    regs.extend([103, 50]);
    regs.extend(inverter);
    if full {
        let mut mppt = model(8, &[(2, &[0, 0]), (6, &[2, 0])]);
        for (i, w) in [if day { 650 } else { 0 }, if day { 584 } else { 0 }]
            .iter()
            .enumerate()
        {
            // 5,000 and 4,000 kWh produced.
            let wh = [5_000_000, 4_000_000][i];
            let mut m = model(20, &[(0, &[i as u16 + 1]), (11, &[*w]), (12, &hi(wh))]);
            m[1..9].copy_from_slice(&words(&format!("PV{}", i + 1), 8));
            mppt.extend(m);
        }
        regs.extend([160, mppt.len() as u16]);
        regs.extend(mppt);
        // Returning 2,500 W by day; drawing 820 W at night.
        let mw: i16 = if day { -2500 } else { 820 };
        let meter = model(
            105,
            &[
                (16, &[mw as u16]),
                (20, &[0]),
                (36, &hi(5_310_200)),
                (44, &hi(8_123_456)),
                (52, &[0]),
            ],
        );
        regs.extend([203, 105]);
        regs.extend(meter);
        // Charging 1,500 W at 65.0 % by day (802's W below zero); discharging 700 W at 64.0 %.
        let (soc, st, bw): (u16, u16, i16) = if day { (650, 4, -1500) } else { (640, 3, 700) };
        let battery = model(
            62,
            &[
                (1, &[1024]),
                (5, &[1000, 50]),
                (8, &[200, soc]),
                (14, &[st]),
                (20, &[3]),
                (45, &[bw as u16]),
                (51, &[1]),
                (54, &[(-1i16) as u16]),
                (61, &[0]),
            ],
        );
        regs.extend([802, 62]);
        regs.extend(battery);
    }
    regs.extend([0xFFFF, 0]);
    set(r, unit, HOLDING, 40000, &regs);
}

/// A Huawei SUN2000 with two strings, its meter and its battery, at unit 1.
fn huawei(r: &Shared) {
    let mut id = words("SUN2000-10KTL-M1", 15);
    id.extend(words("HV2150012345", 10));
    set(r, 1, HOLDING, 30000, &id);
    set(r, 1, HOLDING, 30071, &[2]);
    set(r, 1, HOLDING, 32016, &[3800, 700, 3755, 688]);
    let mut power = vec![0u16; 18];
    power[0..2].copy_from_slice(&hi(5230));
    set(r, 1, HOLDING, 32064, &power);
    // A hybrid's AC yield, the battery's discharge in it; its panels' DC input.
    set(r, 1, HOLDING, 32106, &hi(1_300_000));
    set(r, 1, HOLDING, 32108, &hi(1_234_567));
    let mut meter = vec![0u16; 23];
    meter[0] = 1;
    // Feeding 2,000 W into the grid: Huawei's meter positive.
    meter[13..15].copy_from_slice(&hi(2000));
    meter[19..21].copy_from_slice(&hi(-531_020));
    meter[21..23].copy_from_slice(&hi(812_345));
    set(r, 1, HOLDING, 37100, &meter);
    let mut bat = vec![0u16; 26];
    bat[0..2].copy_from_slice(&hi(10_000));
    bat[2] = 555;
    bat[4] = 2;
    bat[7..9].copy_from_slice(&hi(1200));
    bat[22..24].copy_from_slice(&hi(229_080));
    bat[24..26].copy_from_slice(&hi(210_040));
    set(r, 1, HOLDING, 37758, &bat);
    set(r, 1, HOLDING, 47086, &[2]);
    set(r, 1, HOLDING, 47102, &[150]);
}

/// A Sungrow SH10RT and its battery at unit 1, input registers numbered
/// from 1 and asked one lower, low word first.
fn sungrow(r: &Shared, day: bool) {
    let doc = |n: u16| n - 1;
    let mut id = words("A2190612345", 10);
    id.push(0x0E03);
    set(r, 1, INPUT, doc(4990), &id);
    set(r, 1, INPUT, doc(5017), &lo(if day { 6400 } else { 0 }));
    let mut state = vec![0u16; 25];
    let (bits, export, bp, soc): (u16, i64, i16, u16) = if day {
        (0x2 | 0x10, 2100, 1800, 623)
    } else {
        (0x4 | 0x20, -750, -500, 350)
    };
    state[0] = 0x0040;
    state[1] = bits;
    state[3..5].copy_from_slice(&lo(234_567));
    state[10..12].copy_from_slice(&lo(export));
    state[22] = bp as u16;
    state[23] = soc;
    set(r, 1, INPUT, doc(13000), &state);
    let mut totals = vec![0u16; 22];
    totals[1..3].copy_from_slice(&lo(21_004));
    totals[11..13].copy_from_slice(&lo(81_234));
    totals[15..17].copy_from_slice(&lo(22_908));
    totals[20..22].copy_from_slice(&lo(53_102));
    set(r, 1, INPUT, doc(13026), &totals);
    set(r, 1, INPUT, doc(5639), &[960]);
    set(r, 1, HOLDING, doc(13050), &[0]);
    set(r, 1, HOLDING, doc(13100), &[10]);
}

// ---------------------------------------------------------------- HTTP

/// A request's path, its headers in small letters, and its body.
async fn read_req<S: AsyncRead + Unpin>(s: &mut S) -> Option<(String, String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") && buf.len() < 16384 {
        if s.read(&mut byte).await.ok()? == 0 {
            return None;
        }
        buf.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&buf).to_lowercase();
    let first = String::from_utf8_lossy(&buf).lines().next()?.to_owned();
    let path = first.split_whitespace().nth(1)?.to_owned();
    let len = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).await.ok()?;
    Some((path, head, body))
}

async fn reply<S: AsyncWrite + Unpin>(s: &mut S, status: u16, extra: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes()).await;
    let _ = s.write_all(body.as_bytes()).await;
    let _ = s.shutdown().await;
}

#[derive(Default)]
struct Web {
    routes: HashMap<String, String>,
    down: bool,
    /// The next requests answered so, whatever their path: (status, body,
    /// how many more).
    fail: Option<(u16, String, u32)>,
}

/// A Fronius's Solar API: each path its answer.
async fn web(state: Arc<Mutex<Web>>) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            if lock(&state).down {
                continue;
            }
            let state = state.clone();
            tokio::spawn(async move {
                let Some((path, _, _)) = read_req(&mut s).await else {
                    return;
                };
                let failed = {
                    let mut w = lock(&state);
                    match &mut w.fail {
                        Some((status, body, n)) if *n > 0 => {
                            *n -= 1;
                            Some((*status, body.clone()))
                        }
                        _ => None,
                    }
                };
                if let Some((status, body)) = failed {
                    return reply(&mut s, status, "", &body).await;
                }
                let body = lock(&state).routes.get(&path).cloned();
                match body {
                    Some(b) => reply(&mut s, 200, "", &b).await,
                    None => reply(&mut s, 404, "", "{}").await,
                }
            });
        }
    });
    (port, task)
}

macro_rules! fixture {
    ($p:literal) => {
        include_str!(concat!("fixtures/", $p))
    };
}

fn fronius_routes() -> HashMap<String, String> {
    let mut r = HashMap::new();
    let v1 = "/solar_api/v1/";
    r.insert(
        format!("{v1}GetPowerFlowRealtimeData.fcgi"),
        fixture!("fronius/gen24_storage_powerflow.json").to_owned(),
    );
    r.insert(
        format!("{v1}GetInverterRealtimeData.cgi?Scope=Device&DeviceId=1&DataCollection=CommonInverterData"),
        fixture!("fronius/gen24_storage_inverter.json").to_owned(),
    );
    r.insert(
        format!("{v1}GetMeterRealtimeData.cgi?Scope=System"),
        fixture!("fronius/gen24_storage_meter.json").to_owned(),
    );
    r.insert(
        format!("{v1}GetStorageRealtimeData.cgi?Scope=System"),
        fixture!("fronius/gen24_storage_storage.json").to_owned(),
    );
    r.insert(
        format!("{v1}GetInverterInfo.cgi"),
        fixture!("fronius/gen24_storage_inverter_info.json").to_owned(),
    );
    r
}

// ---------------------------------------------------------------- a Powerwall's gateway

struct Identity {
    der: rustls::pki_types::CertificateDer<'static>,
    key: Vec<u8>,
}

impl Identity {
    fn new() -> Identity {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let params = rcgen::CertificateParams::new(vec!["teg".to_owned()]).unwrap();
        let cert = params.self_signed(&key).unwrap();
        Identity {
            der: cert.der().clone(),
            key: key.serialize_der(),
        }
    }

    fn sha256(&self) -> String {
        homesm_modkit::local::fingerprint(&self.der)
    }

    fn acceptor(&self) -> tokio_rustls::TlsAcceptor {
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
            self.key.clone(),
        ));
        let config = homesm_tls::Link::Outside
            .server()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![self.der.clone()], key)
            .unwrap();
        tokio_rustls::TlsAcceptor::from(Arc::new(config))
    }
}

struct Wall {
    identity: Identity,
    logins: u32,
    /// The customer password the gateway takes now.
    password: String,
    /// Whether the token handed out still holds: a changed password ends it.
    signed_in: bool,
}

/// The test's own made-up customer password.
const PASSWORD: &str = "made-up-word";

async fn wall(state: Arc<Mutex<Wall>>) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = lock(&state).identity.acceptor();
            let state = state.clone();
            tokio::spawn(async move {
                let Ok(mut s) = acceptor.accept(tcp).await else {
                    return;
                };
                let Some((path, head, body)) = read_req(&mut s).await else {
                    return;
                };
                if path == "/api/login/Basic" {
                    lock(&state).logins += 1;
                    let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                    let right = {
                        let mut w = lock(&state);
                        let right = v["password"] == w.password.as_str() && v["username"] == "customer";
                        w.signed_in |= right;
                        right
                    };
                    if right {
                        let cookies = "Set-Cookie: AuthCookie=test-cookie; Path=/\r\nSet-Cookie: UserRecord=test-record; Path=/\r\n";
                        reply(&mut s, 200, cookies, fixture!("tesla/login.json")).await;
                    } else {
                        reply(&mut s, 401, "", fixture!("tesla/login_refused.json")).await;
                    }
                    return;
                }
                let signed = head.contains("authorization: bearer a-test-token")
                    && head.contains("authcookie=test-cookie")
                    && lock(&state).signed_in;
                let body = match path.as_str() {
                    "/api/status" => Some(fixture!("tesla/status.json")),
                    _ if !signed => None,
                    "/api/meters/aggregates" => Some(fixture!("tesla/aggregates.json")),
                    "/api/system_status/soe" => Some(fixture!("tesla/soe.json")),
                    "/api/operation" => Some(fixture!("tesla/operation.json")),
                    "/api/system_status" => Some(fixture!("tesla/system_status.json")),
                    _ => Some("{}"),
                };
                match body {
                    Some(b) => reply(&mut s, 200, "", b).await,
                    None => {
                        let refused = r#"{"code":403,"error":"Unable to GET to resource","message":"User does not have adequate access rights"}"#;
                        reply(&mut s, 403, "", refused).await;
                    }
                }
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
    /// Readings [`Core::reading`] gave already, by message and place.
    used: HashSet<(usize, usize)>,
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
                    used: HashSet::new(),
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

    /// Waits for a reading of a device's value that passes `pred`.
    async fn reading(
        &mut self,
        device: &str,
        part: &str,
        value: &str,
        pred: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            // The first reading not given yet, of any message, as a message
            // carries the readings of several devices.
            let found = self.seen.iter().enumerate().find_map(|(i, (m, p))| {
                if m != "values.changed" {
                    return None;
                }
                p["readings"].as_array()?.iter().enumerate().find_map(|(j, r)| {
                    (r["device"] == device
                        && r["part"] == part
                        && r["value"] == value
                        && pred(&r["data"])
                        && !self.used.contains(&(i, j)))
                    .then(|| ((i, j), r.clone()))
                })
            });
            if let Some((at, r)) = found {
                self.used.insert(at);
                return r;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no {device} {part} {value} as expected; seen {:#?}", self.seen);
            }
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    /// Waits until a device is said to be `a`.
    async fn device_is(&mut self, id: &str, a: &str) {
        let inv = self.ok("inventory.snapshot", json!({})).await;
        let now = inv["devices"]
            .as_array()
            .and_then(|d| d.iter().find(|d| d["device"] == id))
            .map(|d| d["availability"].clone());
        if now.is_some_and(|n| n == a) {
            return;
        }
        self.wait("inventory.changed", |p| {
            ["updated", "added"].iter().any(|k| {
                p[*k]
                    .as_array()
                    .is_some_and(|u| u.iter().any(|d| d["device"] == id && d["availability"] == a))
            })
        })
        .await;
    }

    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    async fn moved(&mut self, flow: &Value) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == *flow).await["step"].clone()
    }

    /// "Add a solar inverter or battery" up to the maker picked.
    async fn add(&mut self, maker: &str) -> (Value, Value) {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        assert_eq!(s["step"]["kind"], "choice", "{s}");
        let ids: Vec<&str> = s["step"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["sunspec", "fronius", "tesla", "powerwall3", "huawei", "sungrow"]
        );
        let flow = s["flow_id"].clone();
        let step = self.step(&flow, json!({"choice": maker})).await;
        (flow, step)
    }

    /// Waits for a read made after `since` (ms since 1970: when a pinned
    /// fault was answered its last time, so a read before the fault is never
    /// taken) that holds `first` and each of `others`. A read's readings
    /// share its time and may come in more than one message.
    async fn same_read(&mut self, since: i64, first: (&str, &str, &str), others: &[(&str, &str, &str)]) {
        fn all(seen: &[(String, Value)], (d, p, v): (&str, &str, &str)) -> Vec<Value> {
            seen.iter()
                .filter(|(m, _)| m == "values.changed")
                .flat_map(|(_, x)| x["readings"].as_array().cloned().unwrap_or_default())
                .filter(|r| r["device"] == d && r["part"] == p && r["value"] == v)
                .collect()
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let reads: Vec<i64> = all(&self.seen, first)
                .into_iter()
                .filter_map(|r| r["at"].as_i64())
                .filter(|at| *at >= since)
                .collect();
            if reads.iter().any(|at| {
                others
                    .iter()
                    .all(|o| all(&self.seen, *o).iter().any(|r| r["at"].as_i64() == Some(*at)))
            }) {
                return;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no read after {since} holds {first:?} and {others:?}; reads at {reads:?}");
            }
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    /// The devices of the inventory now, by id.
    async fn devices(&mut self) -> HashMap<String, Value> {
        let inv = self.ok("inventory.snapshot", json!({})).await;
        inv["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| (d["device"].as_str().unwrap().to_owned(), d.clone()))
            .collect()
    }
}

fn start(dir: &Path) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "solar");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: [
            "--every-ms",
            "200",
            "--totals-ms",
            "400",
            "--stale-ms",
            "1500",
            "--retry-ms",
            "100",
            "--settle-ms",
            "0",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    };
    (endpoint, tokio::spawn(homesm_solar::run(args)))
}

async fn begin(endpoint: &str) -> Core {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "solar");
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
    let dir = std::env::temp_dir().join(format!("homesm-solar-e2e-{what}-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What the module keeps in its private folder.
fn private(dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join("data/private/powerwalls.json")).unwrap()).unwrap()
}

fn stored(dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join("data/sources.json")).unwrap()).unwrap()
}

/// The id of the source added last.
fn last_id(dir: &Path) -> String {
    let s = stored(dir);
    let all = s["sources"].as_array().unwrap();
    all[all.len() - 1]["id"].as_str().unwrap().to_owned()
}

/// Ends a form with an address, waits for the read's end.
async fn submit(core: &mut Core, flow: &Value, input: Value) -> Value {
    let s = core.step(flow, input).await;
    assert_eq!(s["kind"], "progress", "{s}");
    core.moved(flow).await
}

#[tokio::test(flavor = "current_thread")]
async fn a_sunspec_inverter_with_its_meter_and_battery() {
    let regs: Shared = Arc::default();
    sunspec(&regs, 1, true, true);
    sunspec(&regs, 2, true, false);
    let (port, fake) = modbus(regs.clone()).await;
    let dir = temp("sunspec");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    let (flow, s) = core.add("sunspec").await;
    assert_eq!(s["kind"], "form", "{s}");
    assert!(s["form"]["properties"]["unit"].is_object(), "{s}");
    // An address where nothing answers is asked again, saying so.
    let closed = free_port().await;
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{closed}"), "unit": 1}),
    )
    .await;
    assert_eq!(s["kind"], "form", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .starts_with("Nothing answers at 127.0.0.1:"),
        "{s}"
    );
    // A unit without a SunSpec map: something else answered.
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{port}"), "unit": 9}),
    )
    .await;
    assert_eq!(s["kind"], "form", "{s}");
    assert!(s["text"].as_str().unwrap().contains("no SunSpec map"), "{s}");
    // The MPPT model's header (after SunS, common 2 + 66, inverter 2 + 50)
    // answered "busy" once while the map is walked: asked again in place,
    // the map is walked whole, not cut there.
    fault(&regs, 1, 40122, 6, 1);
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{port}"), "unit": "1"}),
    )
    .await;
    assert!(faults_done(&regs).await > 0);
    assert_eq!(s["kind"], "done", "{s}");
    let text = s["text"].as_str().unwrap();
    assert!(
        text.starts_with("Fronius Symo GEN24 10.0, the SunSpec device at 127.0.0.1:"),
        "{text}"
    );
    assert!(
        // A SunSpec meter's place is not told: a meter, not the grid's. The
        // hybrid is one device, its battery a part of it.
        text.contains("its meter and its hybrid inverter with its panels, its battery and 2 strings"),
        "{text}"
    );

    let id = last_id(&dir);
    let (inv, meter) = (format!("solar_{id}_inverter"), format!("solar_{id}_meter"));
    core.device_is(&inv, "online").await;
    let d = core.devices().await;
    assert!(!d.contains_key(&format!("solar_{id}_battery")), "{d:?}");
    assert_eq!(d[&inv]["kind"], "solar_inverter");
    assert_eq!(d[&inv]["identifiers"][0]["value"], "34119102");
    let parts: Vec<(&str, &str)> = d[&inv]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["part"].as_str().unwrap(), p["kind"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(
        parts,
        [
            ("solar", "solar_inverter"),
            ("battery", "home_battery"),
            ("ac", ""),
            ("pv1", ""),
            ("pv2", "")
        ]
    );
    assert_eq!(d[&inv]["parts"][3]["label"], "PV1");
    assert_eq!(d[&meter]["kind"], "power_meter");
    // By day, in HomeSM's signs: producing, returning, charging.
    // With its battery, the inverter is its PV modules' DC side, not its
    // AC output, which is a reading.
    core.reading(&inv, "solar", "power", |d| d == -1234.0).await;
    // A string is a reading of what it gives.
    assert_eq!(d[&inv]["parts"][4]["capabilities"][0]["capability"], "reading");
    core.reading(&inv, "pv2", "power", |d| d == 584.0).await;
    core.reading(&inv, "solar", "exported", |d| d == 9_000_000.0)
        .await;
    core.reading(&inv, "ac", "energy_total", |d| d == 12_345_678.0)
        .await;
    core.reading(&meter, "main", "power", |d| d == -2500.0).await;
    core.reading(&meter, "main", "imported", |d| d == 8_123_456.0)
        .await;
    core.reading(&inv, "battery", "power", |d| d == 1500.0).await;
    core.reading(&inv, "battery", "state", |d| d == "charging").await;
    core.reading(&inv, "battery", "level", |d| d == 65.0).await;
    core.reading(&inv, "battery", "capacity", |d| d == 9_728.0).await;

    // At night: drawing, nothing produced, discharging.
    sunspec(&regs, 1, false, true);
    core.reading(&meter, "main", "power", |d| d == 820.0).await;
    core.reading(&inv, "solar", "power", |d| d == 0.0).await;
    core.reading(&inv, "battery", "power", |d| d == -700.0).await;
    core.reading(&inv, "battery", "state", |d| d == "discharging")
        .await;

    // A second inverter behind the same address, by its unit id.
    let (flow, _) = core.add("sunspec").await;
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{port}"), "unit": 2}),
    )
    .await;
    assert_eq!(s["kind"], "done", "{s}");
    let second = format!("solar_{}_inverter", last_id(&dir));
    core.reading(&second, "main", "power", |d| d == -1234.5).await;
    // A unit whose map has no end mark: it ends where the registers do.
    sunspec(&regs, 3, true, false);
    {
        let mut r = lock(&regs);
        // SunS (2), common (2 + 66), inverter (2 + 50): the end mark's place.
        r.map.remove(&(3, HOLDING, 40122));
        r.map.remove(&(3, HOLDING, 40123));
    }
    let (flow, _) = core.add("sunspec").await;
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{port}"), "unit": 3}),
    )
    .await;
    assert_eq!(s["kind"], "done", "{s}");
    let third = format!("solar_{}_inverter", last_id(&dir));
    core.reading(&third, "main", "power", |d| d == -1234.5).await;
    core.ok("device.remove", json!({"device": third})).await;
    // The first unit again: here already.
    let (flow, _) = core.add("sunspec").await;
    let s = core
        .step(&flow, json!({"address": format!("127.0.0.1:{port}"), "unit": 1}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["title"].as_str().unwrap().contains("already"), "{s}");

    // The device stops answering: offline and said so; then back.
    lock(&regs).down = true;
    core.device_is(&inv, "offline").await;
    let h = core.wait("health.changed", |p| p["state"] == "degraded").await;
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains("The SunSpec device at 127.0.0.1:"),
        "{h}"
    );
    lock(&regs).down = false;
    core.device_is(&inv, "online").await;
    core.reading(&inv, "battery", "state", |d| d == "discharging")
        .await;
    core.wait("health.changed", |p| p["state"] == "ok").await;

    // Removed: the second unit's only device takes its source with it.
    core.ok("device.remove", json!({"device": second})).await;
    assert_eq!(stored(&dir)["sources"].as_array().unwrap().len(), 1);
    core.ok("device.remove", json!({"device": meter})).await;
    let s = stored(&dir);
    assert_eq!(s["sources"][0]["removed"], json!(["meter"]));

    // Kept over a restart: described the same, read again.
    stop(core, module).await;
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let d = core.devices().await;
    assert!(d.contains_key(&inv) && !d.contains_key(&meter));
    core.reading(&inv, "solar", "power", |d| d == 0.0).await;
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_fronius_with_its_meter_and_battery() {
    let state = Arc::new(Mutex::new(Web {
        routes: fronius_routes(),
        ..Default::default()
    }));
    let (port, fake) = web(state.clone()).await;
    // Something else on the network that answers HTTP.
    let other = Arc::new(Mutex::new(Web::default()));
    let (other_port, other_fake) = web(other).await;
    let dir = temp("fronius");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    let (flow, s) = core.add("fronius").await;
    assert_eq!(s["kind"], "form", "{s}");
    assert!(s["form"]["properties"]["unit"].is_null(), "{s}");
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{other_port}")}),
    )
    .await;
    assert_eq!(s["kind"], "form", "{s}");
    assert!(s["text"].as_str().unwrap().contains("not as a Fronius"), "{s}");
    let s = submit(&mut core, &flow, json!({"address": format!("127.0.0.1:{port}")})).await;
    assert_eq!(s["kind"], "done", "{s}");
    let text = s["text"].as_str().unwrap();
    assert!(text.starts_with("Fronius, the Fronius at 127.0.0.1:"), "{text}");
    // The GEN24 with its battery is a hybrid: one device, its battery and
    // its meter at the feed-in point parts of it.
    assert!(
        text.contains(": its hybrid inverter with its panels, its battery, its grid meter and 2 strings."),
        "{text}"
    );

    let id = last_id(&dir);
    let inv = format!("solar_{id}_inverter_1");
    // As recorded: drawing, the panels' power, the battery's charge.
    core.reading(&inv, "grid", "power", |d| d == 2274.9).await;
    core.reading(&inv, "grid", "imported", |d| d == 1_247_204.0).await;
    core.reading(&inv, "grid", "exported", |d| d == 1_705_128.0).await;
    core.reading(&inv, "solar", "power", |d| d == -216.4).await;
    core.reading(&inv, "pv1", "power", |d| d == 166.0).await;
    core.reading(&inv, "battery", "capacity", |d| d == 16_588.0).await;
    core.reading(&inv, "battery", "mode", |d| d == "suspended").await;
    // Its total counts the discharge: a reading of its AC output.
    core.reading(&inv, "ac", "energy_total", |d| d == 7_512_794.0)
        .await;
    let d = core.devices().await;
    assert!(
        !d.contains_key(&format!("solar_{id}_meter")) && !d.contains_key(&format!("solar_{id}_battery")),
        "{d:?}"
    );
    assert_eq!(d[&inv]["kind"], "solar_inverter");
    assert_eq!(d[&inv]["identifiers"][0]["value"], "12345678");
    let parts: Vec<(&str, &str)> = d[&inv]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["part"].as_str().unwrap(), p["kind"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(
        parts,
        [
            ("solar", "solar_inverter"),
            ("battery", "home_battery"),
            ("grid", "grid_meter"),
            ("ac", ""),
            ("pv1", ""),
            ("pv2", "")
        ]
    );
    // The GEN24 has the battery: its total counts the discharge, so its
    // panels have no energy meter.
    assert!(
        !d[&inv]["parts"][0].to_string().contains("energy_meter"),
        "{}",
        d[&inv]
    );

    // At night, built from the recorded answer: drawing, discharging.
    let mut night: Value = serde_json::from_str(fixture!("fronius/gen24_storage_powerflow.json")).unwrap();
    let site = &mut night["Body"]["Data"]["Site"];
    site["P_PV"] = Value::Null;
    site["P_Akku"] = 650.4.into();
    site["P_Grid"] = 310.2.into();
    night["Body"]["Data"]["Inverters"]["1"]["SOC"] = 38.0.into();
    night["Body"]["Data"]["Inverters"]["1"]["Battery_Mode"] = "normal".into();
    lock(&state).routes.insert(
        "/solar_api/v1/GetPowerFlowRealtimeData.fcgi".into(),
        night.to_string(),
    );
    core.reading(&inv, "battery", "power", |d| d == -650.4).await;
    core.reading(&inv, "battery", "state", |d| d == "discharging")
        .await;
    core.reading(&inv, "battery", "level", |d| d == 38.0).await;
    core.reading(&inv, "solar", "power", |d| d == 0.0).await;

    // The inverter asleep: its power flow has the site and no inverter. The
    // hybrid stays one device: the meter is still its grid.
    let asleep = json!({
        "Body": {"Data": {"Site": {"Meter_Location": "grid", "Mode": "meter", "P_Grid": 250.5,
                                   "P_PV": null, "P_Akku": null}, "Inverters": {}}},
        "Head": {"Status": {"Code": 0}}
    });
    lock(&state).routes.insert(
        "/solar_api/v1/GetPowerFlowRealtimeData.fcgi".into(),
        asleep.to_string(),
    );
    core.reading(&inv, "grid", "power", |d| d == 250.5).await;
    let d = core.devices().await;
    assert!(
        !d.contains_key(&format!("solar_{id}_meter")) && !d.contains_key(&format!("solar_{id}_battery")),
        "{d:?}"
    );
    let parts: Vec<&str> = d[&inv]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert!(parts.starts_with(&["solar", "battery", "grid"]), "{parts:?}");

    // A server error, then an empty answer: each a missed read, not a
    // device that is no Fronius, so nothing goes offline at once.
    let from = core.seen.len();
    for (status, body) in [(503, "busy"), (200, "")] {
        lock(&state).fail = Some((status, body.to_owned(), 1));
        while lock(&state).fail.as_ref().is_some_and(|f| f.2 > 0) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        core.reading(&inv, "grid", "power", |d| d == 250.5).await;
    }
    assert!(
        !core.seen[from..].iter().any(|(m, p)| (m == "inventory.changed"
            && p["updated"]
                .as_array()
                .is_some_and(|u| u.iter().any(|d| d["availability"] == "offline")))
            || (m == "health.changed" && p["state"] == "degraded")),
        "{:?}",
        &core.seen[from..]
    );

    // It stops answering.
    lock(&state).down = true;
    core.device_is(&inv, "offline").await;
    let h = core.wait("health.changed", |p| p["state"] == "degraded").await;
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains("The Fronius at 127.0.0.1:"),
        "{h}"
    );
    stop(core, module).await;
    fake.abort();
    other_fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_powerwall_signs_in_and_its_certificate_is_kept() {
    let state = Arc::new(Mutex::new(Wall {
        identity: Identity::new(),
        logins: 0,
        password: PASSWORD.into(),
        signed_in: false,
    }));
    let first = lock(&state).identity.sha256();
    let (port, fake) = wall(state.clone()).await;
    let dir = temp("tesla");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    // A Powerwall 3 is said to have no local API.
    let (_, s) = core.add("powerwall3").await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(s["text"].as_str().unwrap().contains("no local API"), "{s}");

    let (flow, s) = core.add("tesla").await;
    assert_eq!(s["kind"], "form", "{s}");
    assert_eq!(s["form"]["properties"]["password"]["format"], "password");
    // A form without the password is asked again.
    let s = core
        .step(&flow, json!({"address": format!("127.0.0.1:{port}")}))
        .await;
    assert_eq!(s["kind"], "form", "{s}");
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{port}"), "password": "not-the-word"}),
    )
    .await;
    assert_eq!(s["kind"], "form", "{s}");
    assert!(
        s["text"].as_str().unwrap().contains("refused the password"),
        "{s}"
    );
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{port}"), "password": PASSWORD}),
    )
    .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains(": its Powerwall with its grid meter, its panels and its battery."),
        "{s}"
    );

    let id = last_id(&dir);
    // One device, its site, solar and battery parts of it.
    let bat = format!("solar_{id}_powerwall");
    core.reading(&bat, "grid", "power", |d| d == 72.0).await;
    core.reading(&bat, "solar", "power", |d| d == -1144.0).await;
    core.reading(&bat, "battery", "power", |d| d == 60.0).await;
    core.reading(&bat, "battery", "level", |d| d == 39.0).await;
    core.reading(&bat, "battery", "reserve", |d| d == 26.0).await;
    core.reading(&bat, "battery", "mode", |d| d == "autonomous").await;
    core.reading(&bat, "battery", "capacity", |d| d == 13_358.0).await;
    core.reading(&bat, "battery", "imported", |d| d == 642_500.0)
        .await;
    let d = core.devices().await;
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[&bat]["model"], "Backup Gateway 2");
    assert_eq!(d[&bat]["kind"], "solar_inverter");
    assert_eq!(d[&bat]["suggested_name"], "Powerwall");
    assert_eq!(d[&bat]["identifiers"][0]["value"], "1232100-00-E--TG1210000000XY");
    let parts: Vec<(&str, &str)> = d[&bat]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["part"].as_str().unwrap(), p["kind"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(
        parts,
        [
            ("grid", "grid_meter"),
            ("solar", "solar_inverter"),
            ("battery", "home_battery")
        ]
    );

    // The password and the certificate's SHA-256 are kept in the module's
    // private folder, readable by its user alone; sources.json holds no
    // secret, and a backup holds neither.
    let p = private(&dir);
    assert_eq!(p["sources"][&id]["certificate"], first.as_str());
    assert_eq!(p["sources"][&id]["password"], PASSWORD);
    let text = std::fs::read_to_string(dir.join("data/sources.json")).unwrap();
    assert!(
        !text.contains(PASSWORD) && !text.contains(&first) && !text.contains("password"),
        "{text}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &str| std::fs::metadata(dir.join(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode("data/private"), 0o700);
        assert_eq!(mode("data/private/powerwalls.json"), 0o600);
    }
    let folder = dir.join("backup");
    core.ok("backup", json!({"folder": folder.to_string_lossy()}))
        .await;
    let mut stack = vec![folder.clone()];
    let mut copied = 0;
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                copied += 1;
                let bytes = std::fs::read(e.path()).unwrap();
                let text = String::from_utf8_lossy(&bytes);
                assert!(!text.contains(PASSWORD), "{}", e.path().display());
            }
        }
    }
    assert!(copied > 0 && !folder.join("private").exists());
    // Signed in once, not at every read.
    let logins = lock(&state).logins;
    assert!(logins <= 3, "{logins}");

    // The password changed in the gateway: refused at once and said so,
    // with how to set it again; added once more, it is set again.
    {
        let mut w = lock(&state);
        w.password = "another-made-up-word".into();
        w.signed_in = false;
    }
    core.device_is(&bat, "offline").await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("refused the password"))
        })
        .await;
    assert!(h["detail"].as_str().unwrap().contains("added once more"), "{h}");
    let (flow, _) = core.add("tesla").await;
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{port}"), "password": "another-made-up-word"}),
    )
    .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["title"].as_str().unwrap().contains("set again"), "{s}");
    core.device_is(&bat, "online").await;
    assert_eq!(private(&dir)["sources"][&id]["password"], "another-made-up-word");
    assert_eq!(private(&dir)["sources"][&id]["certificate"], first.as_str());
    assert_eq!(stored(&dir)["sources"].as_array().unwrap().len(), 1);

    // Restored from a backup, without the private folder: the Powerwall is
    // not signed in with no password, health asks for it, and adding it once
    // more sets it again.
    stop(core, module).await;
    std::fs::remove_dir_all(dir.join("data/private")).unwrap();
    let logins = lock(&state).logins;
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("no password kept"))
        })
        .await;
    assert!(h["detail"].as_str().unwrap().contains("added once more"), "{h}");
    core.device_is(&bat, "offline").await;
    assert_eq!(lock(&state).logins, logins);
    let (flow, _) = core.add("tesla").await;
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{port}"), "password": "another-made-up-word"}),
    )
    .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["title"].as_str().unwrap().contains("set again"), "{s}");
    core.device_is(&bat, "online").await;
    assert_eq!(private(&dir)["sources"][&id]["certificate"], first.as_str());

    // The gateway shows another certificate: refused, and said so.
    lock(&state).identity = Identity::new();
    core.device_is(&bat, "offline").await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("another certificate"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_huawei_and_a_sungrow_over_modbus() {
    let hw: Shared = Arc::default();
    huawei(&hw);
    let (hw_port, hw_fake) = modbus(hw.clone()).await;
    let sg: Shared = Arc::default();
    sungrow(&sg, true);
    let (sg_port, sg_fake) = modbus(sg.clone()).await;
    let dir = temp("modbus");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    // Huawei through its dongle: the way in first.
    let (flow, s) = core.add("huawei").await;
    assert_eq!(s["kind"], "choice", "{s}");
    let s = core.step(&flow, json!({"choice": "inverter"})).await;
    assert_eq!(s["kind"], "form", "{s}");
    assert_eq!(s["form"]["properties"]["unit"]["default"], 0);
    assert!(
        s["form"]["properties"]["address"]["description"]
            .as_str()
            .unwrap()
            .contains("6607")
    );
    let (flow, _) = core.add("huawei").await;
    let s = core.step(&flow, json!({"choice": "dongle"})).await;
    assert_eq!(s["form"]["properties"]["unit"]["default"], 1);
    // At the set-up no inverter answering behind the dongle (exception 11)
    // brings the form back, saying so.
    fault(&hw, 1, 30000, 11, 1);
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{hw_port}"), "unit": 1}),
    )
    .await;
    assert_eq!(s["kind"], "form", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("no inverter answers behind it"),
        "{s}"
    );
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{hw_port}"), "unit": 1}),
    )
    .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(
        s["text"].as_str().unwrap().starts_with("Huawei SUN2000-10KTL-M1"),
        "{s}"
    );
    assert!(s["text"].as_str().unwrap().contains("every 10 seconds"), "{s}");
    // A hybrid: one device, its battery and its power meter parts of it.
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains(": its hybrid inverter with its panels, its battery, its grid meter and 2 strings."),
        "{s}"
    );
    let id = last_id(&dir);
    let inv = format!("solar_{id}_inverter");
    core.reading(&inv, "solar", "power", |d| d == -5230.0).await;
    core.reading(&inv, "pv1", "power", |d| d == 2660.0).await;
    core.reading(&inv, "solar", "exported", |d| d == 12_345_670.0)
        .await;
    core.reading(&inv, "ac", "energy_total", |d| d == 13_000_000.0)
        .await;
    core.reading(&inv, "grid", "power", |d| d == -2000.0).await;
    core.reading(&inv, "grid", "exported", |d| d == 5_310_200.0).await;
    core.reading(&inv, "battery", "power", |d| d == 1200.0).await;
    core.reading(&inv, "battery", "level", |d| d == 56.0).await;
    core.reading(&inv, "battery", "reserve", |d| d == 15.0).await;
    core.reading(&inv, "battery", "mode", |d| d == "Maximise self-consumption")
        .await;
    let d = core.devices().await;
    assert_eq!(d[&inv]["identifiers"][0]["value"], "HV2150012345");
    assert!(
        !d.contains_key(&format!("solar_{id}_meter")) && !d.contains_key(&format!("solar_{id}_battery")),
        "{d:?}"
    );
    let parts: Vec<(&str, &str)> = d[&inv]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["part"].as_str().unwrap(), p["kind"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(
        parts,
        [
            ("solar", "solar_inverter"),
            ("battery", "home_battery"),
            ("grid", "grid_meter"),
            ("ac", ""),
            ("pv1", ""),
            ("pv2", "")
        ]
    );
    // The meter's block, then the battery's, answered "busy" once: asked
    // again in place; the meter's and the battery's power keep coming and
    // nothing goes offline, over the same connection.
    let before = lock(&hw).connections;
    for addr in [37100, 37758] {
        fault(&hw, 1, addr, 6, 1);
        let since = faults_done(&hw).await;
        // The very read the fault falls in still carries the meter's and
        // the battery's power.
        let from = core.seen.len();
        core.same_read(
            since,
            (&inv, "solar", "power"),
            &[(&inv, "grid", "power"), (&inv, "battery", "power")],
        )
        .await;
        assert!(
            !core.seen[from..].iter().any(|(m, p)| m == "inventory.changed"
                && p["updated"]
                    .as_array()
                    .is_some_and(|u| u.iter().any(|d| d["availability"] == "offline"))),
            "{:?}",
            &core.seen[from..]
        );
    }
    assert_eq!(lock(&hw).connections, before);
    // Busy past its retries: a missed read, the meter and battery kept, and
    // the connection the address's sources share stays open.
    fault(&hw, 1, 37100, 6, 4);
    let since = faults_done(&hw).await;
    core.same_read(
        since,
        (&inv, "solar", "power"),
        &[(&inv, "grid", "power"), (&inv, "battery", "power")],
    )
    .await;
    assert_eq!(lock(&hw).connections, before);

    // Sungrow at its LAN port.
    let (flow, _) = core.add("sungrow").await;
    let s = core.step(&flow, json!({"choice": "lan"})).await;
    assert_eq!(s["kind"], "form", "{s}");
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{sg_port}"), "unit": 1}),
    )
    .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["text"].as_str().unwrap().starts_with("Sungrow SH10RT"), "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains(": its hybrid inverter with its panels, its battery and its grid meter."),
        "{s}"
    );
    let id = last_id(&dir);
    let sinv = format!("solar_{id}_inverter");
    core.reading(&sinv, "solar", "power", |d| d == -6400.0).await;
    core.reading(&sinv, "grid", "power", |d| d == -2100.0).await;
    core.reading(&sinv, "grid", "imported", |d| d == 8_123_400.0)
        .await;
    core.reading(&sinv, "battery", "power", |d| d == 1800.0).await;
    core.reading(&sinv, "battery", "capacity", |d| d == 9_600.0).await;
    core.reading(&sinv, "battery", "mode", |d| d == "Self-consumption")
        .await;
    let d = core.devices().await;
    assert!(
        !d.contains_key(&format!("solar_{id}_meter")) && !d.contains_key(&format!("solar_{id}_battery")),
        "{d:?}"
    );
    let parts: Vec<(&str, &str)> = d[&sinv]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["part"].as_str().unwrap(), p["kind"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(
        parts,
        [
            ("solar", "solar_inverter"),
            ("battery", "home_battery"),
            ("grid", "grid_meter")
        ]
    );
    // The capacity's register (5639) answered "busy" once, with the totals:
    // asked again in place, the meter's and battery's power keep coming.
    let before = lock(&sg).connections;
    // The capacity changes as the fault is pinned: the totals' read the
    // fault falls in still sends it, with the meter's and battery's power.
    fault(&sg, 1, 5638, 6, 1);
    set(&sg, 1, INPUT, 5638, &[1000]);
    let since = faults_done(&sg).await;
    let from = core.seen.len();
    core.same_read(
        since,
        (&sinv, "solar", "power"),
        &[
            (&sinv, "grid", "power"),
            (&sinv, "battery", "power"),
            (&sinv, "battery", "capacity"),
        ],
    )
    .await;
    assert!(
        !core.seen[from..].iter().any(|(m, p)| m == "inventory.changed"
            && p["updated"]
                .as_array()
                .is_some_and(|u| u.iter().any(|d| d["availability"] == "offline"))),
        "{:?}",
        &core.seen[from..]
    );
    assert_eq!(lock(&sg).connections, before);
    // At night.
    sungrow(&sg, false);
    core.reading(&sinv, "grid", "power", |d| d == 750.0).await;
    core.reading(&sinv, "battery", "power", |d| d == -500.0).await;
    core.reading(&sinv, "battery", "state", |d| d == "discharging")
        .await;
    // The battery empty and idle, and no capacity register: still the
    // hybrid's battery, never a meter device of its own.
    {
        let mut r = lock(&sg);
        // Registers asked one lower: 5639, 13001 (the bits), 13022, 13023.
        r.map.remove(&(1, INPUT, 5638));
        r.map.insert((1, INPUT, 13000), 0);
        r.map.insert((1, INPUT, 13021), 0);
        r.map.insert((1, INPUT, 13022), 0);
    }
    let sid = sinv
        .trim_start_matches("solar_")
        .trim_end_matches("_inverter")
        .to_owned();
    core.reading(&sinv, "battery", "level", |d| d == 0.0).await;
    core.reading(&sinv, "grid", "power", |d| d == 750.0).await;
    let d = core.devices().await;
    assert!(!d.contains_key(&format!("solar_{sid}_meter")), "{d:?}");
    // A source read before: after a restart, no inverter answering behind
    // the dongle (11) twice is two missed reads, not offline at once.
    stop(core, module).await;
    fault(&hw, 1, 32064, 11, 2);
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    // Once the first 11 is answered: neither offline nor said so.
    while lock(&hw).fault.is_some_and(|f| f.3 > 1) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let now = core.devices().await[&inv]["availability"].clone();
    assert_ne!(now, "offline");
    let h = core.ok("health", json!({})).await;
    assert!(!h.to_string().contains("no inverter answers behind it"), "{h}");
    core.reading(&inv, "solar", "power", |d| d == -5230.0).await;
    assert!(lock(&hw).fault.is_some_and(|f| f.3 == 0));
    let from = 0;
    assert!(
        !core.seen[from..].iter().any(|(m, p)| m == "inventory.changed"
            && p["updated"]
                .as_array()
                .is_some_and(|u| u.iter().any(|d| d["availability"] == "offline"))),
        "{:?}",
        &core.seen[from..]
    );
    stop(core, module).await;
    hw_fake.abort();
    sg_fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Huawei inverter added before its battery was there: the inverter and
/// its meter each a device. After a restart its battery answers: the
/// inverter is a hybrid, the meter its grid. The meter's device goes
/// offline, is not said to be online after a silence, health says it can
/// be removed and its role moved, and the next start no longer announces
/// it.
#[tokio::test(flavor = "current_thread")]
async fn an_inverter_turned_hybrid_leaves_its_meter_offline() {
    let hw: Shared = Arc::default();
    huawei(&hw);
    // No battery: no rated capacity.
    set(&hw, 1, HOLDING, 37758, &[0, 0]);
    let (port, fake) = modbus(hw.clone()).await;
    let dir = temp("absorbed");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let (flow, _) = core.add("huawei").await;
    core.step(&flow, json!({"choice": "dongle"})).await;
    let s = submit(
        &mut core,
        &flow,
        json!({"address": format!("127.0.0.1:{port}"), "unit": 1}),
    )
    .await;
    assert_eq!(s["kind"], "done", "{s}");
    let id = last_id(&dir);
    let (inv, meter) = (format!("solar_{id}_inverter"), format!("solar_{id}_meter"));
    core.reading(&meter, "main", "power", |d| d == -2000.0).await;
    stop(core, module).await;

    // The battery is there now; the module starts again.
    huawei(&hw);
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    core.reading(&inv, "battery", "power", |d| d == 1200.0).await;
    core.reading(&inv, "grid", "power", |d| d == -2000.0).await;
    core.device_is(&meter, "offline").await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"].as_str().is_some_and(|d| d.contains("can be removed"))
        })
        .await;
    assert!(
        h["detail"].as_str().unwrap().contains("/energy/roles/replace"),
        "{h}"
    );
    // A silence and back: the inverter online again, the meter not.
    lock(&hw).down = true;
    core.device_is(&inv, "offline").await;
    let from = core.seen.len();
    lock(&hw).down = false;
    core.device_is(&inv, "online").await;
    core.reading(&inv, "grid", "power", |d| d == -2000.0).await;
    assert!(
        !core.seen[from..].iter().any(|(m, p)| m == "inventory.changed"
            && ["updated", "added"]
                .iter()
                .any(|k| p[*k].as_array().is_some_and(|u| u
                    .iter()
                    .any(|d| d["device"] == meter.as_str() && d["availability"] == "online")))),
        "{:?}",
        &core.seen[from..]
    );
    assert!(
        !core.seen[from..].iter().any(|(m, p)| m == "values.changed"
            && p["readings"]
                .as_array()
                .is_some_and(|r| r.iter().any(|x| x["device"] == meter.as_str()))),
        "the meter's device still has readings"
    );
    stop(core, module).await;
    // The next start describes it offline only; it can be removed.
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let d = core.devices().await;
    assert_eq!(d[&meter]["availability"], "offline", "{d:?}");
    core.reading(&inv, "grid", "power", |d| d == -2000.0).await;
    assert!(
        !core.seen.iter().any(|(m, p)| m == "inventory.changed"
            && p["updated"].as_array().is_some_and(|u| u
                .iter()
                .any(|d| d["device"] == meter.as_str() && d["availability"] != "offline"))),
        "{:?}",
        core.seen
    );
    core.ok("device.remove", json!({"device": meter})).await;
    assert_eq!(stored(&dir)["sources"][0]["removed"], json!(["meter"]));
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
