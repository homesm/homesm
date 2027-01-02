//! The TP-Link module end to end, against fake devices on local ports:
//! a Kasa plug with an energy meter and a Kasa power strip on the legacy
//! protocol (TCP, the XOR cipher; the plug also answers the legacy
//! discovery), a Tapo bulb on KLAP (and answering TP-Link's discovery on
//! port 20002), and a Tapo plug with an energy meter on the secure
//! passthrough. They are written from the protocols' descriptions, with
//! the HS110's recorded answer from Home Assistant's tests. This test is
//! the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use rsa::pkcs8::DecodePublicKey;
use rsa::{Pkcs1v15Encrypt, PublicKey};
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const EMAIL: &str = "person@example.com";
const PASSWORD: &str = "not-a-real-password";
const WRONG: &str = "another-password";
const PLUG: &str = "tplink_aabbccddeeff";
const STRIP: &str = "tplink_b0a7b9000001";
const BULB: &str = "tplink_aabbcc000030";
const TAPO_PLUG: &str = "tplink_aabbcc000010";

// ------------------------------------------------------------ the ciphers

fn xor(plain: &[u8]) -> Vec<u8> {
    let mut k = 171u8;
    plain
        .iter()
        .map(|b| {
            k ^= b;
            k
        })
        .collect()
}

fn unxor(data: &[u8]) -> Vec<u8> {
    let mut k = 171u8;
    data.iter()
        .map(|&c| {
            let b = k ^ c;
            k = c;
            b
        })
        .collect()
}

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

fn sha1(data: &[u8]) -> [u8; 20] {
    Sha1::digest(data).into()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn cbc(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let c = Aes128::new(&(*key).into());
    let pad = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.extend(std::iter::repeat_n(pad as u8, pad));
    let mut prev = *iv;
    for b in out.as_chunks_mut::<16>().0 {
        for (x, p) in b.iter_mut().zip(prev) {
            *x ^= p;
        }
        c.encrypt_block(b.into());
        prev = *b;
    }
    out
}

fn uncbc(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let c = Aes128::new(&(*key).into());
    let mut out = data.to_vec();
    let mut prev = *iv;
    for b in out.as_chunks_mut::<16>().0 {
        let this = *b;
        c.decrypt_block(b.into());
        for (x, p) in b.iter_mut().zip(prev) {
            *x ^= p;
        }
        prev = this;
    }
    let pad = *out.last().unwrap() as usize;
    out.truncate(out.len() - pad);
    out
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    homesm_base::ids::fill(&mut b).unwrap();
    b
}

// ------------------------------------------------------------ Kasa on the legacy protocol

/// What a fake Kasa device is and shows.
struct Kasa {
    sysinfo: Value,
    meter: Option<Value>,
    outlet_meters: Vec<Value>,
    /// Requests answered.
    asked: usize,
}

fn kasa_answer(k: &mut Kasa, req: &Value) -> Value {
    k.asked += 1;
    let child = req["context"]["child_ids"][0].as_str().map(str::to_owned);
    let index = child.as_ref().and_then(|id| {
        k.sysinfo["children"]
            .as_array()?
            .iter()
            .position(|c| c["id"].as_str() == Some(id))
    });
    let mut out = serde_json::Map::new();
    for (module, methods) in req.as_object().unwrap() {
        if module == "context" {
            continue;
        }
        let mut m = serde_json::Map::new();
        for (method, params) in methods.as_object().unwrap() {
            let a = match (module.as_str(), method.as_str()) {
                ("system", "get_sysinfo") => k.sysinfo.clone(),
                ("system", "set_relay_state") => {
                    let state = params["state"].clone();
                    match index {
                        Some(i) => k.sysinfo["children"][i]["state"] = state,
                        None => k.sysinfo["relay_state"] = state,
                    }
                    json!({"err_code": 0})
                }
                ("emeter", "get_realtime") => match (index, &k.meter) {
                    (Some(i), _) if !k.outlet_meters.is_empty() => k.outlet_meters[i].clone(),
                    (None, Some(m)) => m.clone(),
                    _ => json!({"err_code": -1, "err_msg": "module not support"}),
                },
                _ => json!({"err_code": -2, "err_msg": "member not support"}),
            };
            m.insert(method.clone(), a);
        }
        out.insert(module.clone(), Value::Object(m));
    }
    Value::Object(out)
}

async fn kasa_tcp(mut s: TcpStream, k: Arc<Mutex<Kasa>>) {
    let mut len = [0u8; 4];
    if s.read_exact(&mut len).await.is_err() {
        return;
    }
    let n = u32::from_be_bytes(len) as usize;
    if n > 65536 {
        return;
    }
    let mut body = vec![0u8; n];
    if s.read_exact(&mut body).await.is_err() {
        return;
    }
    let Ok(req) = serde_json::from_slice::<Value>(&unxor(&body)) else {
        return;
    };
    let answer = kasa_answer(&mut k.lock().unwrap(), &req).to_string();
    let mut out = (answer.len() as u32).to_be_bytes().to_vec();
    out.extend(xor(answer.as_bytes()));
    let _ = s.write_all(&out).await;
    let _ = s.shutdown().await;
}

/// A fake Kasa device on TCP `port` (0: any), answering the legacy
/// discovery on UDP at the same port.
async fn kasa(port: u16, k: Arc<Mutex<Kasa>>) -> (u16, JoinHandle<()>) {
    let mut bound = None;
    for _ in 0..40 {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)).await {
            let p = l.local_addr().unwrap().port();
            if let Ok(u) = UdpSocket::bind(("127.0.0.1", p)).await {
                bound = Some((l, u, p));
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (listener, udp, port) = bound.unwrap();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        loop {
            tokio::select! {
                a = listener.accept() => match a {
                    Ok((s, _)) => drop(tokio::spawn(kasa_tcp(s, k.clone()))),
                    Err(_) => return,
                },
                r = udp.recv_from(&mut buf) => {
                    let Ok((n, from)) = r else { return };
                    let Ok(req) = serde_json::from_slice::<Value>(&unxor(&buf[..n])) else {
                        continue;
                    };
                    let a = kasa_answer(&mut k.lock().unwrap(), &req).to_string();
                    let _ = udp.send_to(&xor(a.as_bytes()), from).await;
                }
            }
        }
    });
    (port, task)
}

fn hs110() -> Arc<Mutex<Kasa>> {
    let v: Value = serde_json::from_str(include_str!("fixtures/hs110.json")).unwrap();
    Arc::new(Mutex::new(Kasa {
        sysinfo: v["system"]["get_sysinfo"].clone(),
        meter: Some(v["emeter"]["get_realtime"].clone()),
        outlet_meters: Vec::new(),
        asked: 0,
    }))
}

fn hs300() -> Arc<Mutex<Kasa>> {
    let v: Value = serde_json::from_str(include_str!("fixtures/hs300.json")).unwrap();
    let meters = (0..6)
        .map(|i| {
            json!({"voltage_mv": 120100, "current_ma": 100 * i, "power_mw": 10_500 * i, "total_wh": 1000 + i, "err_code": 0})
        })
        .collect();
    Arc::new(Mutex::new(Kasa {
        sysinfo: v["system"]["get_sysinfo"].clone(),
        meter: None,
        outlet_meters: meters,
        asked: 0,
    }))
}

// ------------------------------------------------------------ HTTP for KLAP and the passthrough

struct HttpRequest {
    path: String,
    cookie: Option<String>,
    body: Vec<u8>,
}

struct HttpAnswer {
    status: u16,
    cookie: Option<String>,
    body: Vec<u8>,
}

fn answer(status: u16, body: Vec<u8>) -> HttpAnswer {
    HttpAnswer {
        status,
        cookie: None,
        body,
    }
}

async fn read_http(s: &mut TcpStream) -> Option<HttpRequest> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") && buf.len() < 8192 {
        if s.read(&mut byte).await.ok()? == 0 {
            return None;
        }
        buf.push(byte[0]);
        // Anything but HTTP (the legacy protocol's length) is closed at once.
        if buf.len() == 4 && &buf[..] != b"POST" {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let path = head.split_whitespace().nth(1)?.to_owned();
    let header = |name: &str| {
        head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
        })
    };
    let len: usize = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).await.ok()?;
    Some(HttpRequest {
        path,
        cookie: header("cookie"),
        body,
    })
}

/// A fake device's web server on `port` (0: any).
async fn http<F>(port: u16, handler: F) -> (u16, JoinHandle<()>)
where
    F: Fn(HttpRequest) -> HttpAnswer + Send + Sync + 'static,
{
    let mut listener = TcpListener::bind(("127.0.0.1", port)).await;
    for _ in 0..40 {
        if listener.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        listener = TcpListener::bind(("127.0.0.1", port)).await;
    }
    let listener = listener.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let handler = handler.clone();
            tokio::spawn(async move {
                let Some(req) = read_http(&mut s).await else {
                    return;
                };
                let a = handler(req);
                let mut head = format!(
                    "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                    a.status,
                    a.body.len()
                );
                if let Some(c) = a.cookie {
                    head.push_str(&format!("Set-Cookie: {c}\r\n"));
                }
                head.push_str("\r\n");
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&a.body).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (port, task)
}

/// What a fake Tapo device is and shows; its answers to Tapo's JSON.
struct Tapo {
    info: Value,
    energy: Option<Value>,
    asked: Vec<String>,
}

fn tapo_answer(t: &mut Tapo, req: &Value) -> Value {
    let method = req["method"].as_str().unwrap_or_default().to_owned();
    t.asked.push(method.clone());
    match method.as_str() {
        "get_device_info" => json!({"error_code": 0, "result": t.info}),
        "get_energy_usage" => match &t.energy {
            Some(e) => json!({"error_code": 0, "result": e}),
            None => json!({"error_code": -1}),
        },
        "set_device_info" => {
            for (k, v) in req["params"].as_object().unwrap() {
                t.info[k] = v.clone();
            }
            json!({"error_code": 0})
        }
        _ => json!({"error_code": -1}),
    }
}

fn b64(s: &str) -> String {
    STANDARD.encode(s)
}

fn l530() -> Arc<Mutex<Tapo>> {
    Arc::new(Mutex::new(Tapo {
        info: json!({
            "device_id": "802D1A", "fw_ver": "1.1.0 Build 230823 Rel.183140", "hw_ver": "3.0",
            "type": "SMART.TAPOBULB", "model": "L530", "mac": "AA-BB-CC-00-00-30",
            "nickname": b64("Desk lamp"), "device_on": true, "brightness": 40,
            "hue": 0, "saturation": 100, "color_temp": 2700, "color_temp_range": [2500, 6500],
            "rssi": -51, "signal_level": 3
        }),
        energy: None,
        asked: Vec::new(),
    }))
}

fn p110() -> Arc<Mutex<Tapo>> {
    Arc::new(Mutex::new(Tapo {
        info: json!({
            "device_id": "802E2B", "fw_ver": "1.0.16 Build 220624 Rel.175509", "hw_ver": "1.0",
            "type": "SMART.TAPOPLUG", "model": "P110", "mac": "AA-BB-CC-00-00-10",
            "nickname": b64("Washing machine"), "device_on": false, "rssi": -60, "signal_level": 2
        }),
        energy: Some(json!({
            "today_runtime": 10, "month_runtime": 100, "today_energy": 20, "month_energy": 4321,
            "local_time": "2026-11-10 20:00:00", "current_power": 12345
        })),
        asked: Vec::new(),
    }))
}

/// The account's hash in KLAP's Tapo form.
fn klap_hash(user: &str, password: &str) -> [u8; 32] {
    sha256(&[&sha1(user.as_bytes()), &sha1(password.as_bytes())])
}

struct KlapSession {
    local: Vec<u8>,
    remote: [u8; 16],
    ready: bool,
}

/// A fake Tapo device on KLAP, holding the account `EMAIL`/`PASSWORD`.
fn klap_device(t: Arc<Mutex<Tapo>>) -> impl Fn(HttpRequest) -> HttpAnswer + Send + Sync + 'static {
    let sessions: Arc<Mutex<HashMap<String, KlapSession>>> = Arc::new(Mutex::new(HashMap::new()));
    let hash = klap_hash(EMAIL, PASSWORD);
    move |req: HttpRequest| {
        let mut sessions = sessions.lock().unwrap();
        let cookie = req.cookie.clone().unwrap_or_default();
        let path = req.path.as_str();
        if path == "/app/handshake1" && req.body.len() == 16 {
            let remote: [u8; 16] = random();
            let id = format!("K{}", hex(&random::<4>()));
            let mut body = remote.to_vec();
            body.extend(sha256(&[&req.body, &remote, &hash]));
            sessions.insert(
                format!("TP_SESSIONID={id}"),
                KlapSession {
                    local: req.body,
                    remote,
                    ready: false,
                },
            );
            return HttpAnswer {
                status: 200,
                cookie: Some(format!("TP_SESSIONID={id};TIMEOUT=86400")),
                body,
            };
        }
        let Some(s) = sessions.get_mut(&cookie) else {
            return answer(403, Vec::new());
        };
        if path == "/app/handshake2" {
            if req.body == sha256(&[&s.remote, &s.local, &hash]) {
                s.ready = true;
                return answer(200, Vec::new());
            }
            return answer(403, Vec::new());
        }
        let Some(seq) = path
            .strip_prefix("/app/request?seq=")
            .and_then(|n| n.parse::<i32>().ok())
        else {
            return answer(404, Vec::new());
        };
        if !s.ready || req.body.len() < 48 {
            return answer(403, Vec::new());
        }
        let mix = |label: &[u8]| sha256(&[label, &s.local, &s.remote, &hash]);
        let key: [u8; 16] = mix(b"lsk")[..16].try_into().unwrap();
        let sign = mix(b"ldk")[..28].to_vec();
        let mut iv = [0u8; 16];
        iv[..12].copy_from_slice(&mix(b"iv")[..12]);
        iv[12..].copy_from_slice(&seq.to_be_bytes());
        let (sig, ct) = req.body.split_at(32);
        assert_eq!(
            sha256(&[&sign, &seq.to_be_bytes(), ct]),
            sig,
            "the request's signature"
        );
        let request: Value = serde_json::from_slice(&uncbc(&key, &iv, ct)).unwrap();
        let reply = tapo_answer(&mut t.lock().unwrap(), &request).to_string();
        let ct = cbc(&key, &iv, reply.as_bytes());
        let mut body = sha256(&[&sign, &seq.to_be_bytes(), &ct]).to_vec();
        body.extend(ct);
        answer(200, body)
    }
}

struct PtSession {
    key: [u8; 16],
    iv: [u8; 16],
    token: Option<String>,
}

/// A fake Tapo device on the secure passthrough, holding the account
/// `EMAIL`/`PASSWORD`.
fn passthrough_device(t: Arc<Mutex<Tapo>>) -> impl Fn(HttpRequest) -> HttpAnswer + Send + Sync + 'static {
    let sessions: Arc<Mutex<HashMap<String, PtSession>>> = Arc::new(Mutex::new(HashMap::new()));
    move |req: HttpRequest| {
        if req.path.starts_with("/app/") {
            return answer(404, Vec::new());
        }
        let Ok(outer) = serde_json::from_slice::<Value>(&req.body) else {
            return answer(400, Vec::new());
        };
        let mut sessions = sessions.lock().unwrap();
        match outer["method"].as_str() {
            Some("handshake") => {
                let pem = outer["params"]["key"].as_str().unwrap();
                let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
                let public = PublicKey::from_public_key_der(&STANDARD.decode(body).unwrap()).unwrap();
                let secret: [u8; 32] = random();
                let sealed = public
                    .encrypt(
                        &mut rsa::rand_core::UnwrapErr(getrandom::SysRng),
                        Pkcs1v15Encrypt,
                        &secret,
                    )
                    .unwrap();
                let id = format!("P{}", hex(&random::<4>()));
                sessions.insert(
                    format!("TP_SESSIONID={id}"),
                    PtSession {
                        key: secret[..16].try_into().unwrap(),
                        iv: secret[16..].try_into().unwrap(),
                        token: None,
                    },
                );
                HttpAnswer {
                    status: 200,
                    cookie: Some(format!("TP_SESSIONID={id};TIMEOUT=1440")),
                    body: json!({"error_code": 0, "result": {"key": STANDARD.encode(sealed)}})
                        .to_string()
                        .into_bytes(),
                }
            }
            Some("securePassthrough") => {
                let Some(s) = sessions.get_mut(&req.cookie.unwrap_or_default()) else {
                    return answer(200, json!({"error_code": 9999}).to_string().into_bytes());
                };
                let ct = STANDARD
                    .decode(outer["params"]["request"].as_str().unwrap())
                    .unwrap();
                let inner: Value = serde_json::from_slice(&uncbc(&s.key, &s.iv, &ct)).unwrap();
                let reply = if inner["method"] == "login_device" {
                    let user = STANDARD.encode(hex(&sha1(EMAIL.as_bytes())));
                    if inner["params"]["username"] == user.as_str()
                        && inner["params"]["password"] == b64(PASSWORD).as_str()
                    {
                        let token = hex(&random::<8>());
                        s.token = Some(token.clone());
                        json!({"error_code": 0, "result": {"token": token}})
                    } else {
                        json!({"error_code": -1501})
                    }
                } else if s
                    .token
                    .as_ref()
                    .is_some_and(|tk| req.path == format!("/app?token={tk}"))
                {
                    tapo_answer(&mut t.lock().unwrap(), &inner)
                } else {
                    json!({"error_code": 9999})
                };
                let sealed = STANDARD.encode(cbc(&s.key, &s.iv, reply.to_string().as_bytes()));
                answer(
                    200,
                    json!({"error_code": 0, "result": {"response": sealed}})
                        .to_string()
                        .into_bytes(),
                )
            }
            _ => answer(200, json!({"error_code": -1003}).to_string().into_bytes()),
        }
    }
}

/// The CRC-32 zlib computes.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A fake answer to TP-Link's discovery on port 20002 for the bulb on KLAP
/// at `http_port`. It checks the probe's header and CRC first.
async fn tdp(http_port: u16, probes: Arc<Mutex<usize>>) -> (u16, JoinHandle<()>) {
    let udp = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    let port = udp.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok((n, from)) = udp.recv_from(&mut buf).await {
            let p = &buf[..n];
            if n < 16 || p[0] != 2 || p[2..4] != [0, 1] || p[6] != 17 {
                continue;
            }
            let mut check = p.to_vec();
            check[12..16].copy_from_slice(&0x5A6B_7C8Du32.to_be_bytes());
            if crc32(&check).to_be_bytes() != p[12..16] {
                continue;
            }
            let v: Value = serde_json::from_slice(&p[16..]).unwrap();
            assert!(
                v["params"]["rsa_key"]
                    .as_str()
                    .unwrap()
                    .contains("BEGIN PUBLIC KEY")
            );
            *probes.lock().unwrap() += 1;
            let mut out = vec![2, 0, 0, 1, 0, 0, 17, 0, 0, 0, 0, 1, 0, 0, 0, 0];
            out.extend(
                json!({"error_code": 0, "result": {
                    "device_id": "802D1A", "device_type": "SMART.TAPOBULB", "device_model": "L530E(EU)",
                    "ip": "127.0.0.1", "mac": "AA-BB-CC-00-00-30", "factory_default": false,
                    "mgt_encrypt_schm": {"is_support_https": false, "encrypt_type": "KLAP", "http_port": http_port, "lv": 2}
                }})
                .to_string()
                .into_bytes(),
            );
            let _ = udp.send_to(&out, from).await;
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
        let msg = tokio::time::timeout(Duration::from_secs(20), self.ws.next())
            .await
            .expect("a message within 20 s")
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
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
            let _ = tokio::time::timeout(Duration::from_secs(25), self.read()).await;
        }
    }

    async fn moved(&mut self, flow: &Value) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == *flow).await["step"].clone()
    }

    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// Starts `add` and waits for the list of what answered.
    async fn search(&mut self) -> (Value, Value) {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        assert_eq!(s["step"]["kind"], "progress", "{s}");
        let flow = s["flow_id"].clone();
        let pick = self.moved(&flow).await;
        assert_eq!(pick["kind"], "choice", "{pick}");
        (flow, pick)
    }

    /// Answers a step whose outcome comes as `setup.updated`.
    async fn answer(&mut self, flow: &Value, input: Value) -> Value {
        let s = self.step(flow, input).await;
        assert_eq!(s["kind"], "progress", "{s}");
        self.moved(flow).await
    }

    /// The `add` conversation by address; returns the step it ends with.
    async fn add(&mut self, address: &str) -> (Value, Value) {
        let (flow, _) = self.search().await;
        let form = self.step(&flow, json!({"choice": "address"})).await;
        assert_eq!(form["kind"], "form", "{form}");
        let end = self.answer(&flow, json!({"address": address})).await;
        (flow, end)
    }

    async fn command(
        &mut self,
        op: &str,
        device: &str,
        part: &str,
        cap: &str,
        cmd: &str,
        args: Value,
    ) -> Value {
        self.ok(
            "command",
            json!({"op": op, "device": device, "part": part, "capability": cap, "command": cmd,
                "args": args, "deadline_ms": 8000, "cause": {"by": "person", "id": "p"}}),
        )
        .await;
        self.wait("operation.updated", |p| p["op"] == op).await
    }

    async fn value(&mut self, device: &str, part: &str, value: &str) -> Value {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let v = self.ok("values.snapshot", json!({})).await;
        reading(&v, device, part, value)
            .unwrap_or_else(|| panic!("no {device} {part} {value} in {v:#}"))["data"]
            .clone()
    }
}

fn reading<'a>(params: &'a Value, device: &str, part: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .find(|r| r["device"] == device && r["part"] == part && r["value"] == value)
}

fn choice<'a>(step: &'a Value, title: &str) -> &'a Value {
    step["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == title)
        .unwrap_or_else(|| panic!("no {title} in {step:#}"))
}

fn start(dir: &Path, extra: &[String]) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "tplink");
    let mut rest: Vec<String> = [
        "--discovery-ms",
        "400",
        "--interval-ms",
        "400",
        "--search-to",
        "127.0.0.1",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    rest.extend_from_slice(extra);
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    (endpoint, tokio::spawn(homesm_tplink::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "tplink");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

async fn stop(mut core: Core, module: JoinHandle<std::io::Result<()>>) {
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-tplink-e2e-{}", homesm_base::ids::random(8)))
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
async fn a_search_finds_a_kasa_plug_and_a_tapo_bulb_that_needs_the_account() {
    let plug = hs110();
    let (plug_port, plug_task) = kasa(0, plug.clone()).await;
    let bulb = l530();
    let (bulb_port, bulb_task) = http(0, klap_device(bulb.clone())).await;
    let probes = Arc::new(Mutex::new(0));
    let (tdp_port, tdp_task) = tdp(bulb_port, probes.clone()).await;
    let dir = temp();
    let extra = [
        "--search-legacy-port".to_owned(),
        plug_port.to_string(),
        "--search-port".to_owned(),
        tdp_port.to_string(),
    ];
    let (endpoint, module) = start(&dir, &extra);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

    // ------------------------------------------------ the search
    let (flow, pick) = core.search().await;
    assert_eq!(
        *probes.lock().unwrap(),
        1,
        "one probe on port 20002, its CRC right"
    );
    assert_eq!(pick["choices"].as_array().unwrap().len(), 3, "{pick:#}");
    assert!(
        choice(&pick, "Tapo L530E")["text"]
            .as_str()
            .unwrap()
            .contains("may ask for your TP-Link account")
    );
    let id = choice(&pick, "some plug")["id"].clone();
    let end = core.answer(&flow, json!({"choice": id})).await;
    assert_eq!(end["kind"], "done", "{end}");
    assert_eq!(end["title"], "Added some plug");
    assert!(
        end["text"].as_str().unwrap().contains("Kasa's legacy protocol"),
        "{end}"
    );
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == PLUG)
        .await;
    let dev = &added["added"][0];
    assert_eq!(dev["kind"], "plug");
    assert_eq!(dev["maker"], "TP-Link");
    assert_eq!(dev["model"], "Kasa HS110");
    assert_eq!(dev["model_id"], "HS110(EU)");
    assert_eq!(parts(dev), vec!["main", "device"]);
    assert_eq!(core.value(PLUG, "main", "on").await, true);
    assert_eq!(core.value(PLUG, "main", "power").await, 28.825);
    assert_eq!(core.value(PLUG, "main", "imported").await, 18313.0);
    assert_eq!(core.value(PLUG, "main", "voltage").await, 230.118);
    assert_eq!(core.value(PLUG, "device", "strength").await, -57.0);

    // ------------------------------------------------ a command, confirmed by the read after it
    let op = core
        .command("op_1", PLUG, "main", "onoff", "turn_off", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The device reported off.");
    assert_eq!(plug.lock().unwrap().sysinfo["relay_state"], 0);
    let e = core
        .call(
            "command",
            json!({"op": "op_2", "device": PLUG, "part": "main", "capability": "level", "command": "set_level",
                "args": {"level": 5}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002, "a plug has no level");
    // Switched at the device: seen at the next timed read.
    plug.lock().unwrap().sysinfo["relay_state"] = json!(1);
    core.wait("values.changed", |p| {
        reading(p, PLUG, "main", "on").is_some_and(|r| r["data"] == true)
    })
    .await;

    // ------------------------------------------------ the bulb on KLAP needs the account
    let (flow, pick) = core.search().await;
    assert!(
        choice(&pick, "some plug")["text"]
            .as_str()
            .unwrap()
            .contains("already added")
    );
    let id = choice(&pick, "Tapo L530E")["id"].clone();
    let form = core.answer(&flow, json!({"choice": id})).await;
    assert_eq!(form["kind"], "form", "{form}");
    assert!(
        form["text"]
            .as_str()
            .unwrap()
            .contains("linked to a TP-Link account"),
        "{form}"
    );
    assert_eq!(form["form"]["properties"]["password"]["format"], "password");
    // A wrong account is refused in plain words, and not kept.
    let again = core
        .answer(&flow, json!({"email": EMAIL, "password": WRONG}))
        .await;
    assert_eq!(again["kind"], "form", "{again}");
    assert!(
        again["text"]
            .as_str()
            .unwrap()
            .contains(&format!("did not accept the TP-Link account {EMAIL}")),
        "{again}"
    );
    assert!(!dir.join("data/account.json").exists());
    let end = core
        .answer(&flow, json!({"email": EMAIL, "password": PASSWORD}))
        .await;
    assert_eq!(end["kind"], "done", "{end}");
    assert_eq!(end["title"], "Added Desk lamp");
    assert!(end["text"].as_str().unwrap().contains("over KLAP"), "{end}");
    let account = std::fs::read_to_string(dir.join("data/account.json")).unwrap();
    assert!(account.contains(EMAIL));
    let devices = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(
        !devices.contains(PASSWORD) && !devices.contains(EMAIL),
        "{devices}"
    );
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == BULB)
        .await;
    let dev = &added["added"][0];
    assert_eq!(dev["kind"], "light");
    assert_eq!(dev["model"], "Tapo L530");
    let caps: Vec<&str> = dev["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    assert_eq!(caps, vec!["onoff", "level", "color", "color_temperature"]);
    assert_eq!(
        dev["parts"][0]["capabilities"][3]["limits"]["kelvin"],
        json!({"min": 2500.0, "max": 6500.0})
    );
    assert_eq!(dev["parts"][0]["label"], "Desk lamp");
    assert_eq!(core.value(BULB, "main", "kelvin").await, 2700.0);
    assert_eq!(core.value(BULB, "main", "level").await, 40.0);

    let op = core
        .command(
            "op_3",
            BULB,
            "main",
            "color",
            "set_color",
            json!({"color": {"hs": [240, 80]}}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    {
        let b = bulb.lock().unwrap();
        assert_eq!(
            (b.info["hue"].clone(), b.info["color_temp"].clone()),
            (json!(240), json!(0))
        );
    }
    assert_eq!(
        core.value(BULB, "main", "color").await,
        json!({"hs": [240.0, 80.0]})
    );
    let op = core
        .command("op_4", BULB, "main", "level", "set_level", json!({"level": 75}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let e = core
        .call(
            "command",
            json!({"op": "op_5", "device": BULB, "part": "main", "capability": "color_temperature",
                "command": "set_color_temperature", "args": {"kelvin": 9000}, "deadline_ms": 5000,
                "cause": {"by": "person", "id": "p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003, "beyond the bulb's own range");

    // ------------------------------------------------ the account changed in the app
    let s = core.ok("setup.start", json!({"flow": "account"})).await;
    let flow = s["flow_id"].clone();
    assert_eq!(s["step"]["form"]["properties"]["email"]["default"], EMAIL);
    let end = core.step(&flow, json!({"email": EMAIL, "password": WRONG})).await;
    assert_eq!(end["kind"], "done", "{end}");
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == BULB && p["updated"][0]["availability"] == "offline"
    })
    .await;
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "degraded", "{h}");
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains(&format!("{BULB} do not accept")),
        "{h}"
    );
    let account = std::fs::read_to_string(dir.join("data/account.json")).unwrap();
    assert!(account.contains(WRONG));
    // The plug on the legacy protocol needs no account and goes on.
    let op = core
        .command("op_6", PLUG, "main", "onoff", "toggle", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let s = core.ok("setup.start", json!({"flow": "account"})).await;
    let end = core
        .step(&s["flow_id"], json!({"email": EMAIL, "password": PASSWORD}))
        .await;
    assert_eq!(end["kind"], "done", "{end}");
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == BULB && p["updated"][0]["availability"] == "online"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");

    stop(core, module).await;
    plug_task.abort();
    bulb_task.abort();
    tdp_task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn devices_added_by_address_a_tapo_plug_on_the_passthrough_and_a_power_strip() {
    let tapo = p110();
    let (tapo_port, tapo_task) = http(0, passthrough_device(tapo.clone())).await;
    let strip = hs300();
    let (strip_port, strip_task) = kasa(0, strip.clone()).await;
    let dir = temp();
    // Searches find nothing here: their ports are closed.
    let extra = [
        "--search-legacy-port".to_owned(),
        "9".to_owned(),
        "--search-port".to_owned(),
        "9".to_owned(),
    ];
    let (endpoint, module) = start(&dir, &extra);
    let (mut core, _) = begin(&endpoint).await;

    // ------------------------------------------------ the passthrough without the account
    let (flow, form) = core.add(&format!("127.0.0.1:{tapo_port}")).await;
    assert_eq!(form["kind"], "form", "{form}");
    assert!(
        form["text"]
            .as_str()
            .unwrap()
            .contains("linked to a TP-Link account"),
        "{form}"
    );
    let again = core
        .answer(&flow, json!({"email": EMAIL, "password": WRONG}))
        .await;
    assert_eq!(again["kind"], "form", "{again}");
    assert!(
        again["text"].as_str().unwrap().contains("did not accept"),
        "{again}"
    );
    let end = core
        .answer(&flow, json!({"email": EMAIL, "password": PASSWORD}))
        .await;
    assert_eq!(end["kind"], "done", "{end}");
    assert_eq!(end["title"], "Added Washing machine");
    assert!(
        end["text"]
            .as_str()
            .unwrap()
            .contains("Tapo's secure passthrough"),
        "{end}"
    );
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == TAPO_PLUG)
        .await;
    assert_eq!(added["added"][0]["kind"], "plug");
    // Its task opens a session of its own: a handshake with a new RSA key.
    core.wait("values.changed", |p| {
        reading(p, TAPO_PLUG, "main", "power").is_some()
    })
    .await;
    assert_eq!(core.value(TAPO_PLUG, "main", "on").await, false);
    assert_eq!(core.value(TAPO_PLUG, "main", "power").await, 12.345);
    assert_eq!(core.value(TAPO_PLUG, "main", "imported").await, 4321.0);
    let op = core
        .command("op_1", TAPO_PLUG, "main", "onoff", "turn_on", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(tapo.lock().unwrap().info["device_on"], true);
    assert!(
        tapo.lock()
            .unwrap()
            .asked
            .contains(&"get_energy_usage".to_owned())
    );

    // ------------------------------------------------ a power strip, each outlet a part
    let (_, end) = core.add(&format!("127.0.0.1:{strip_port}")).await;
    assert_eq!(end["kind"], "done", "{end}");
    assert_eq!(end["title"], "Added TP-LINK_Power Strip_C3D4");
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == STRIP)
        .await;
    let dev = &added["added"][0];
    assert_eq!(
        parts(dev),
        vec![
            "outlet_1", "outlet_2", "outlet_3", "outlet_4", "outlet_5", "outlet_6", "device"
        ]
    );
    assert_eq!(dev["parts"][1]["label"], "Kettle");
    assert_eq!(dev["suggested_name"], "TP-LINK_Power Strip_C3D4");
    assert_eq!(dev["parts"][1]["kind"], "plug");
    core.wait("values.changed", |p| {
        reading(p, STRIP, "outlet_3", "power").is_some()
    })
    .await;
    assert_eq!(core.value(STRIP, "outlet_1", "on").await, true);
    assert_eq!(core.value(STRIP, "outlet_3", "power").await, 21.0);
    assert_eq!(core.value(STRIP, "outlet_3", "current").await, 0.2);
    assert_eq!(core.value(STRIP, "outlet_3", "imported").await, 1002.0);
    let op = core
        .command("op_2", STRIP, "outlet_2", "onoff", "turn_on", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(strip.lock().unwrap().sysinfo["children"][1]["state"], 1);
    assert_eq!(strip.lock().unwrap().sysinfo["children"][2]["state"], 0);
    // Added again: the same device, nothing new.
    let (_, end) = core.add(&format!("127.0.0.1:{strip_port}")).await;
    assert_eq!(end["title"], "TP-LINK_Power Strip_C3D4 is already here", "{end}");

    // ------------------------------------------------ switched off and on again
    strip_task.abort();
    let _ = strip_task.await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == STRIP && p["updated"][0]["availability"] == "offline"
    })
    .await;
    let (_, strip_task) = kasa(strip_port, strip.clone()).await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == STRIP && p["updated"][0]["availability"] == "online"
    })
    .await;

    // ------------------------------------------------ nothing at an address
    let (_, end) = core.add("127.0.0.1:9").await;
    assert_eq!(end["kind"], "error", "{end}");
    assert!(
        end["text"]
            .as_str()
            .unwrap()
            .starts_with("No Kasa or Tapo device could be added at 127.0.0.1"),
        "{end}"
    );

    // ------------------------------------------------ a restart, removal, backup
    stop(core, module).await;
    let asked = strip.lock().unwrap().asked;
    let (endpoint, module) = start(&dir, &extra);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 2);
    core.wait("values.changed", |p| {
        reading(p, TAPO_PLUG, "main", "power").is_some()
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, STRIP, "outlet_1", "on").is_some()
    })
    .await;
    assert!(strip.lock().unwrap().asked > asked);
    core.ok("device.remove", json!({"device": STRIP})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == STRIP).await;
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(!text.contains(STRIP) && text.contains(TAPO_PLUG));
    let b = core
        .ok("backup", json!({"folder": dir.join("backup").to_string_lossy()}))
        .await;
    let files: Vec<&str> = b["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"devices.json") && files.contains(&"account.json"),
        "{files:?}"
    );
    stop(core, module).await;
    tapo_task.abort();
    strip_task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
