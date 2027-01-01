//! Fakes of Tuya on this machine, written apart from the module's own
//! code: the device-sharing API (plain HTTP; the requests' signatures
//! checked and their bodies opened as Tuya's SDK makes them), the push
//! service (MQTT 3.1.1, plain TCP), and devices that speak the local
//! protocol 3.3, 3.4 and 3.5 as published.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::hmac;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use homesm_mqtt::{ConnAck, Packet, Properties, Publish, QoS, SubAck, Version, decode, encode, frame_len};
use md5::{Digest, Md5};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;

// ---------------------------------------------------------------- crypto, written again

fn hexs(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
pub fn hmac256(key: &[u8], data: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data)
        .as_ref()
        .to_vec()
}
fn gcm_seal(key: &[u8], iv: &[u8], aad: &[u8], data: &[u8]) -> Vec<u8> {
    let k = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, key).unwrap());
    let mut b = data.to_vec();
    k.seal_in_place_append_tag(
        Nonce::try_assume_unique_for_key(iv).unwrap(),
        Aad::from(aad),
        &mut b,
    )
    .unwrap();
    b
}
fn gcm_open(key: &[u8], iv: &[u8], aad: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let k = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, key).ok()?);
    let mut b = data.to_vec();
    let n = k
        .open_in_place(Nonce::try_assume_unique_for_key(iv).ok()?, Aad::from(aad), &mut b)
        .ok()?
        .len();
    b.truncate(n);
    Some(b)
}
fn ecb(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let c = Aes128::new(&(*key).into());
    let pad = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.extend(std::iter::repeat_n(pad as u8, pad));
    for b in out.as_chunks_mut::<16>().0 {
        c.encrypt_block(b.into());
    }
    out
}
fn unecb(key: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return None;
    }
    let c = Aes128::new(&(*key).into());
    let mut out = data.to_vec();
    for b in out.as_chunks_mut::<16>().0 {
        c.decrypt_block(b.into());
    }
    let p = *out.last()? as usize;
    if p == 0 || p > 16 {
        return None;
    }
    out.truncate(out.len() - p);
    Some(out)
}
fn crc(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

// ---------------------------------------------------------------- the device-sharing API

#[derive(Default)]
pub struct ApiState {
    pub client_id: String,
    pub schema: String,
    pub scanned: bool,
    pub qr: u32,
    /// Access token → refresh token.
    pub tokens: BTreeMap<String, String>,
    pub expire_s: i64,
    pub port: u16,
    pub mqtt_port: u16,
    /// (method, path) of every request.
    pub log: Vec<(String, String)>,
    pub commands: Vec<(String, Value)>,
    pub devices: Vec<Value>,
    pub specs: BTreeMap<String, Value>,
    pub relations: BTreeMap<String, Value>,
    pub bad_signatures: u32,
    pub signed_out: bool,
    /// Commands also make the "device" report through the push service.
    pub report: Option<mpsc::UnboundedSender<(String, Value)>>,
}

pub struct Api {
    pub state: Arc<Mutex<ApiState>>,
    pub port: u16,
}

impl Api {
    pub async fn start(mut st: ApiState) -> Api {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        st.port = port;
        let state = Arc::new(Mutex::new(st));
        let s = state.clone();
        tokio::spawn(async move {
            while let Ok((c, _)) = l.accept().await {
                tokio::spawn(serve(c, s.clone()));
            }
        });
        Api { state, port }
    }
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    pub fn count(&self, path_part: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .log
            .iter()
            .filter(|(_, p)| p.contains(path_part))
            .count()
    }
}

async fn serve(mut c: TcpStream, st: Arc<Mutex<ApiState>>) {
    let mut buf = Vec::new();
    loop {
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            let mut chunk = [0u8; 4096];
            match c.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let mut lines = head.split("\r\n");
        let first: Vec<&str> = lines.next().unwrap().split(' ').collect();
        let (method, target) = (first[0].to_owned(), first[1].to_owned());
        let mut headers = BTreeMap::new();
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        let len: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        while buf.len() < head_end + 4 + len {
            let mut chunk = [0u8; 4096];
            match c.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let body = buf[head_end + 4..head_end + 4 + len].to_vec();
        buf.drain(..head_end + 4 + len);
        let answer = handle(&st, &method, &target, &headers, &body);
        let text = answer.to_string();
        let res = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            text.len(),
            text
        );
        if c.write_all(res.as_bytes()).await.is_err() {
            return;
        }
    }
}

fn query(target: &str) -> BTreeMap<String, String> {
    let mut q = BTreeMap::new();
    if let Some((_, qs)) = target.split_once('?') {
        for kv in qs.split('&') {
            if let Some((k, v)) = kv.split_once('=') {
                q.insert(k.to_owned(), unpercent(v));
            }
        }
    }
    q
}

fn unpercent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn handle(
    st: &Arc<Mutex<ApiState>>,
    method: &str,
    target: &str,
    h: &BTreeMap<String, String>,
    body: &[u8],
) -> Value {
    let path = target.split('?').next().unwrap().to_owned();
    let q = query(target);
    let mut s = st.lock().unwrap();
    s.log.push((method.to_owned(), path.clone()));
    // Signing in: plain JSON.
    if path == "/v1.0/m/life/home-assistant/qrcode/tokens" && method == "POST" {
        if q.get("clientid") != Some(&s.client_id) || q.get("schema") != Some(&s.schema) {
            return json!({"success": false, "code": "1106", "msg": "permission deny"});
        }
        s.qr += 1;
        return json!({"success": true, "t": now(), "result": {"qrcode": format!("QR{}", s.qr)}});
    }
    if let Some(token) = path.strip_prefix("/v1.0/m/life/home-assistant/qrcode/tokens/") {
        if !s.scanned || token != format!("QR{}", s.qr) {
            return json!({"success": false, "code": "2108", "msg": "not scanned yet"});
        }
        s.tokens.insert("AT1".into(), "RT1".into());
        return json!({"success": true, "t": now(), "result": {
            "uid": "u1", "access_token": "AT1", "refresh_token": "RT1", "expire_time": s.expire_s,
            "endpoint": format!("http://127.0.0.1:{}", s.port), "terminal_id": "term1", "username": "person@example.com"
        }});
    }
    // Every other request: signed and encrypted.
    let access = h.get("x-token").cloned().unwrap_or_default();
    let Some(refresh) = s.tokens.get(&access).cloned() else {
        return json!({"success": false, "code": "1010", "msg": "token invalid"});
    };
    let rid = h.get("x-requestid").cloned().unwrap_or_default();
    let hash_key = hexs(&Md5::digest(format!("{rid}{refresh}").as_bytes()));
    let secret = hexs(&hmac256(rid.as_bytes(), hash_key.as_bytes()))[..16].to_owned();
    let qenc = q.get("encdata").cloned().unwrap_or_default();
    let benc = if body.is_empty() {
        String::new()
    } else {
        serde_json::from_slice::<Value>(body).unwrap()["encdata"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let mut signed = String::new();
    for k in ["X-appKey", "X-requestId", "X-sid", "X-time", "X-token"] {
        let v = h.get(&k.to_ascii_lowercase()).cloned().unwrap_or_default();
        if !v.is_empty() {
            if !signed.is_empty() {
                signed.push_str("||");
            }
            signed.push_str(&format!("{k}={v}"));
        }
    }
    signed.push_str(&qenc);
    signed.push_str(&benc);
    if hexs(&hmac256(hash_key.as_bytes(), signed.as_bytes())) != h.get("x-sign").cloned().unwrap_or_default()
        || h.get("x-appkey") != Some(&s.client_id)
    {
        s.bad_signatures += 1;
        return json!({"success": false, "code": "1004", "msg": "sign invalid"});
    }
    let open = |e: &str| -> Value {
        if e.is_empty() {
            return Value::Null;
        }
        let nonce = B64.decode(&e[..16]).unwrap();
        let ct = B64.decode(&e[16..]).unwrap();
        serde_json::from_slice(&gcm_open(secret.as_bytes(), &nonce, &[], &ct).unwrap()).unwrap()
    };
    let params = open(&qenc);
    let body = open(&benc);
    let result: Value = if let Some(rt) = path.strip_prefix("/v1.0/m/token/").filter(|p| !p.contains('/')) {
        assert_eq!(rt, refresh, "the refresh token in the path");
        let n = s.tokens.len() + 1;
        let (a, r) = (format!("AT{n}"), format!("RT{n}"));
        s.tokens.insert(a.clone(), r.clone());
        json!({"accessToken": a, "refreshToken": r, "expireTime": 7200, "uid": "u1"})
    } else if path == "/v1.0/m/life/users/homes" {
        json!([{"ownerId": "h1", "name": "Home"}])
    } else if path == "/v1.0/m/life/ha/home/devices" {
        assert_eq!(params["homeId"], "h1");
        Value::Array(s.devices.clone())
    } else if path == "/v1.0/m/life/ha/devices/detail" {
        let ids: Vec<&str> = params["devIds"].as_str().unwrap().split(',').collect();
        Value::Array(
            s.devices
                .iter()
                .filter(|d| ids.contains(&d["id"].as_str().unwrap()))
                .cloned()
                .collect(),
        )
    } else if let Some(id) = path
        .strip_prefix("/v1.1/m/life/")
        .and_then(|p| p.strip_suffix("/specifications"))
    {
        s.specs
            .get(id)
            .cloned()
            .unwrap_or(json!({"functions": [], "status": []}))
    } else if let Some(id) = path
        .strip_prefix("/v1.0/m/life/devices/")
        .and_then(|p| p.strip_suffix("/status"))
    {
        s.relations
            .get(id)
            .cloned()
            .unwrap_or(json!({"dpStatusRelationDTOS": []}))
    } else if path.ends_with("/code/custom-type") {
        json!(false)
    } else if path.ends_with("/dp-report-types") {
        json!([{"dp_code": "add_ele", "report_type": "sum"}])
    } else if let Some(id) = path
        .strip_prefix("/v1.1/m/thing/")
        .and_then(|p| p.strip_suffix("/commands"))
    {
        for c in body["commands"].as_array().unwrap() {
            s.commands.push((id.to_owned(), c.clone()));
        }
        if let Some(tx) = &s.report {
            let _ = tx.send((id.to_owned(), body["commands"].clone()));
        }
        json!(true)
    } else if path == "/v1.0/m/life/ha/access/config" {
        assert!(body["linkId"].as_str().unwrap().starts_with("homesm."));
        json!({"url": format!("tcp://127.0.0.1:{}", s.mqtt_port), "clientId": "mqtt-client-1", "username": "mqtt-user",
               "password": "mqtt-pass", "expireTime": 7200,
               "topic": {"ownerId": {"sub": "cloud/token/in/{ownerId}"}, "devId": {"sub": "cloud/token/in/{devId}"}}})
    } else if path == "/v1.0/m/token/terminal/expire" {
        assert_eq!(body["terminalId"], "term1");
        s.signed_out = true;
        json!(true)
    } else {
        return json!({"success": false, "code": "404", "msg": format!("no {path}")});
    };
    let nonce = *b"0123456789ab";
    let mut raw = nonce.to_vec();
    raw.extend(gcm_seal(
        secret.as_bytes(),
        &nonce,
        &[],
        result.to_string().as_bytes(),
    ));
    json!({"success": true, "t": now(), "result": B64.encode(raw)})
}

// ---------------------------------------------------------------- the push service

/// A connected client's queue: a message to send, or `None` to close it.
pub type Client = mpsc::UnboundedSender<Option<(String, Vec<u8>)>>;

#[derive(Default)]
pub struct BrokerState {
    pub logins: Vec<(String, String, String)>,
    pub topics: Vec<String>,
    pub clients: Vec<Client>,
}

pub struct Broker {
    pub state: Arc<Mutex<BrokerState>>,
    pub port: u16,
}

impl Broker {
    pub async fn start() -> Broker {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(BrokerState::default()));
        let s = state.clone();
        tokio::spawn(async move {
            while let Ok((c, _)) = l.accept().await {
                tokio::spawn(broker_client(c, s.clone()));
            }
        });
        Broker { state, port }
    }
    /// Sends a message to every client subscribed to the topic.
    pub fn publish(&self, topic: &str, payload: Value) {
        let s = self.state.lock().unwrap();
        for c in &s.clients {
            let _ = c.send(Some((topic.to_owned(), payload.to_string().into_bytes())));
        }
    }
    pub fn topics(&self) -> Vec<String> {
        self.state.lock().unwrap().topics.clone()
    }
    /// Closes every client's connection.
    pub fn drop_clients(&self) {
        for c in self.state.lock().unwrap().clients.drain(..) {
            let _ = c.send(None);
        }
    }
}

async fn broker_client(mut c: TcpStream, st: Arc<Mutex<BrokerState>>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Option<(String, Vec<u8>)>>();
    let mut buf: Vec<u8> = Vec::new();
    let mut subscribed: Vec<String> = Vec::new();
    let v = Some(Version::V311);
    loop {
        let mut chunk = [0u8; 4096];
        tokio::select! {
            r = c.read(&mut chunk) => {
                let n = match r { Ok(0) | Err(_) => return, Ok(n) => n };
                buf.extend_from_slice(&chunk[..n]);
                loop {
                    let n = match frame_len(&buf, 1 << 20) {
                        Ok(Some(n)) if n <= buf.len() => n,
                        _ => break,
                    };
                    let mut out = Vec::new();
                    let first = buf[0] >> 4;
                    // CONNECT is read without a version; the rest as 3.1.1.
                    let p = decode(&buf[..n], if first == 1 { None } else { v }).unwrap();
                    match p {
                        Packet::Connect(cn) => {
                            let user = cn.username.unwrap_or_default().to_owned();
                            let pass = String::from_utf8_lossy(cn.password.unwrap_or_default()).into_owned();
                            let ok = user == "mqtt-user" && pass == "mqtt-pass";
                            st.lock().unwrap().logins.push((cn.client_id.to_owned(), user, pass));
                            let code = if ok { 0 } else { 4 };
                            let ack = ConnAck { session_present: false, code, properties: Properties::default() };
                            encode(&Packet::ConnAck(ack), Version::V311, &mut out).unwrap();
                            if ok {
                                st.lock().unwrap().clients.push(tx.clone());
                            }
                        }
                        Packet::Subscribe(s) => {
                            let codes = vec![0u8; s.filters.len()];
                            for f in &s.filters {
                                subscribed.push(f.filter.to_owned());
                                st.lock().unwrap().topics.push(f.filter.to_owned());
                            }
                            let ack = SubAck { packet_id: s.packet_id, properties: Properties::default(), codes: &codes };
                            encode(&Packet::SubAck(ack), Version::V311, &mut out).unwrap();
                        }
                        Packet::PingReq => encode(&Packet::PingResp, Version::V311, &mut out).unwrap(),
                        Packet::Disconnect(_) => return,
                        _ => {}
                    }
                    buf.drain(..n);
                    if !out.is_empty() && c.write_all(&out).await.is_err() {
                        return;
                    }
                }
            }
            m = rx.recv() => {
                let Some(Some((topic, payload))) = m else { return };
                if subscribed.contains(&topic) {
                    let mut out = Vec::new();
                    let p = Publish {
                        dup: false,
                        qos: QoS::AtMostOnce,
                        retain: false,
                        topic: &topic,
                        packet_id: 0,
                        properties: Properties::default(),
                        payload: &payload,
                    };
                    encode(&Packet::Publish(p), Version::V311, &mut out).unwrap();
                    if c.write_all(&out).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- devices at home

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum V {
    V33,
    V34,
    V35,
}

impl V {
    fn s(self) -> &'static str {
        match self {
            V::V33 => "3.3",
            V::V34 => "3.4",
            V::V35 => "3.5",
        }
    }
}

pub struct DeviceState {
    pub dps: serde_json::Map<String, Value>,
    /// Every command the device took: its command number and JSON.
    pub got: Vec<(u32, Value)>,
    pub heartbeats: u32,
    pub connections: u32,
    pub push: Vec<mpsc::UnboundedSender<serde_json::Map<String, Value>>>,
}

pub struct Device {
    pub id: String,
    pub ip: String,
    pub version: V,
    pub key: [u8; 16],
    pub state: Arc<Mutex<DeviceState>>,
    pub task: tokio::task::JoinHandle<()>,
}

fn be(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes(b[i..i + 4].try_into().unwrap())
}

/// A frame from the device to the client: with a return code.
fn dev_frame(v: V, key: &[u8; 16], seq: u32, cmd: u32, payload: &[u8], header: bool) -> Vec<u8> {
    let mut plain = Vec::new();
    if header && v != V::V33 {
        plain.extend_from_slice(v.s().as_bytes());
        plain.extend([0u8; 12]);
    }
    plain.extend_from_slice(payload);
    match v {
        V::V35 => {
            let mut p = 0u32.to_be_bytes().to_vec();
            p.extend(plain);
            let len = 12 + p.len() + 16;
            let mut out = vec![0, 0, 0x66, 0x99, 0, 0];
            out.extend(seq.to_be_bytes());
            out.extend(cmd.to_be_bytes());
            out.extend((len as u32).to_be_bytes());
            let iv: [u8; 12] = rand_bytes();
            let ct = gcm_seal(key, &iv, &out[4..18], &p);
            out.extend(iv);
            out.extend(ct);
            out.extend([0, 0, 0x99, 0x66]);
            out
        }
        _ => {
            let body = if payload.is_empty() {
                Vec::new()
            } else if v == V::V33 {
                let mut b = Vec::new();
                if header {
                    b.extend_from_slice(b"3.3");
                    b.extend([0u8; 12]);
                }
                b.extend(ecb(key, &plain));
                b
            } else {
                ecb(key, &plain)
            };
            let check = if v == V::V34 { 32 } else { 4 };
            let len = 4 + body.len() + check + 4;
            let mut out = vec![0, 0, 0x55, 0xaa];
            out.extend(seq.to_be_bytes());
            out.extend(cmd.to_be_bytes());
            out.extend((len as u32).to_be_bytes());
            out.extend(0u32.to_be_bytes());
            out.extend(body);
            if v == V::V34 {
                let h = hmac256(key, &out);
                out.extend(h);
            } else {
                let c = crc(&out);
                out.extend(c.to_be_bytes());
            }
            out.extend([0, 0, 0xaa, 0x55]);
            out
        }
    }
}

fn rand_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom_fill(&mut b);
    b
}

/// A different IV for every frame (a counter is enough for a fake).
fn getrandom_fill(b: &mut [u8]) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_be_bytes();
    for (i, x) in b.iter_mut().enumerate() {
        *x = n[i % 8] ^ (i as u8);
    }
}

/// Reads one frame from the client (no return code): its sequence number,
/// command and plain payload.
fn client_frame(v: V, key: &[u8; 16], f: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    match v {
        V::V35 => {
            let total = 18 + be(f, 14) as usize + 4;
            let plain = gcm_open(key, &f[18..30], &f[4..18], &f[30..total - 4])?;
            let p = if plain.starts_with(b"3.5") {
                plain[15..].to_vec()
            } else {
                plain
            };
            Some((be(f, 6), be(f, 10), p))
        }
        _ => {
            let total = 16 + be(f, 12) as usize;
            let check = if v == V::V34 { 32 } else { 4 };
            let body = &f[16..total - 4 - check];
            if v == V::V34 {
                assert_eq!(
                    hmac256(key, &f[..total - 4 - check]),
                    f[total - 4 - check..total - 4].to_vec(),
                    "the client's HMAC"
                );
                let p = unecb(key, body)?;
                Some((
                    be(f, 4),
                    be(f, 8),
                    if p.starts_with(b"3.4") {
                        p[15..].to_vec()
                    } else {
                        p
                    },
                ))
            } else {
                assert_eq!(crc(&f[..total - 8]), be(f, total - 8), "the client's CRC");
                let enc = if body.starts_with(b"3.3") {
                    &body[15..]
                } else {
                    body
                };
                Some((be(f, 4), be(f, 8), unecb(key, enc)?))
            }
        }
    }
}

fn frame_total(f: &[u8]) -> Option<usize> {
    if f.len() < 18 {
        return None;
    }
    if f[..4] == [0, 0, 0x66, 0x99] {
        Some(18 + be(f, 14) as usize + 4)
    } else {
        Some(16 + be(f, 12) as usize)
    }
}

impl Device {
    /// A device listening on `ip:port`.
    pub async fn start(id: &str, ip: &str, port: u16, version: V, key: [u8; 16], dps: Value) -> Device {
        let l = TcpListener::bind((ip, port)).await.unwrap();
        let state = Arc::new(Mutex::new(DeviceState {
            dps: dps.as_object().unwrap().clone(),
            got: Vec::new(),
            heartbeats: 0,
            connections: 0,
            push: Vec::new(),
        }));
        let s = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((c, _)) = l.accept().await {
                tokio::spawn(device_conn(c, version, key, s.clone()));
            }
        });
        Device {
            id: id.to_owned(),
            ip: ip.to_owned(),
            version,
            key,
            state,
            task,
        }
    }

    /// The device sends values by itself, as when its button is pressed.
    pub fn push(&self, dps: Value) {
        let s = self.state.lock().unwrap();
        for p in &s.push {
            let _ = p.send(dps.as_object().unwrap().clone());
        }
    }

    /// Its broadcast: 55AA with ECB (3.3, 3.4) or 6699 with GCM (3.5), the
    /// well-known key.
    pub fn broadcast(&self) -> Vec<u8> {
        let key: [u8; 16] = Md5::digest(b"yGAdlopoPVldABfn").into();
        let j = json!({"ip": self.ip, "gwId": self.id, "active": 2, "ability": 0, "mode": 0, "encrypt": true,
                       "productKey": "keyabc", "version": self.version.s()})
        .to_string();
        match self.version {
            V::V35 => dev_frame(V::V35, &key, 0, 0x23, j.as_bytes(), false),
            _ => dev_frame(V::V33, &key, 0, 0x13, j.as_bytes(), false),
        }
    }

    pub async fn announce(&self, port: u16) {
        let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        s.send_to(&self.broadcast(), ("127.0.0.1", port)).await.unwrap();
    }

    pub fn stop(&self) {
        self.task.abort();
        self.state.lock().unwrap().push.clear();
    }
}

async fn device_conn(mut c: TcpStream, v: V, local_key: [u8; 16], st: Arc<Mutex<DeviceState>>) {
    st.lock().unwrap().connections += 1;
    let (ptx, mut prx) = mpsc::unbounded_channel();
    st.lock().unwrap().push.push(ptx);
    let mut buf = Vec::new();
    let mut key = local_key;
    let mut seq = 100u32;
    let mut my_nonce = [0u8; 16];
    let mut their_nonce = [0u8; 16];
    loop {
        // Whole frames first.
        while let Some(total) = frame_total(&buf).filter(|t| buf.len() >= *t) {
            let f: Vec<u8> = buf.drain(..total).collect();
            let Some((s, cmd, payload)) = client_frame(v, &key, &f) else {
                return;
            };
            let reply_seq = if v == V::V35 {
                seq += 1;
                seq
            } else {
                s
            };
            let out: Vec<u8> = match cmd {
                0x03 => {
                    their_nonce.copy_from_slice(&payload[..16]);
                    my_nonce = *b"fedcba9876543210";
                    let mut p = my_nonce.to_vec();
                    p.extend(hmac256(&local_key, &their_nonce));
                    dev_frame(v, &local_key, reply_seq, 0x04, &p, false)
                }
                0x05 => {
                    assert_eq!(
                        payload,
                        hmac256(&local_key, &my_nonce),
                        "the client's HMAC of the device's nonce"
                    );
                    let mut x = [0u8; 16];
                    for i in 0..16 {
                        x[i] = their_nonce[i] ^ my_nonce[i];
                    }
                    key = match v {
                        V::V34 => {
                            let c = Aes128::new(&local_key.into());
                            let mut b = x;
                            c.encrypt_block((&mut b).into());
                            b
                        }
                        _ => gcm_seal(&local_key, &their_nonce[..12], &[], &x)[..16]
                            .try_into()
                            .unwrap(),
                    };
                    continue;
                }
                0x09 => {
                    st.lock().unwrap().heartbeats += 1;
                    dev_frame(v, &key, reply_seq, 0x09, b"", false)
                }
                0x0a | 0x10 => {
                    let j: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
                    st.lock().unwrap().got.push((cmd, j));
                    let dps = st.lock().unwrap().dps.clone();
                    let body = json!({"devId": "x", "dps": dps}).to_string();
                    dev_frame(v, &key, reply_seq, cmd, body.as_bytes(), false)
                }
                0x07 | 0x0d => {
                    let j: Value = serde_json::from_slice(&payload).unwrap();
                    let set = j
                        .get("dps")
                        .or_else(|| j["data"].get("dps"))
                        .unwrap()
                        .as_object()
                        .unwrap()
                        .clone();
                    {
                        let mut s = st.lock().unwrap();
                        s.got.push((cmd, j.clone()));
                        for (k, val) in &set {
                            s.dps.insert(k.clone(), val.clone());
                        }
                    }
                    let mut out = dev_frame(v, &key, reply_seq, cmd, b"", false);
                    let status = status_json(v, &set);
                    seq += 1;
                    out.extend(dev_frame(
                        v,
                        &key,
                        if v == V::V35 { seq } else { 0 },
                        0x08,
                        status.as_bytes(),
                        true,
                    ));
                    out
                }
                _ => continue,
            };
            if c.write_all(&out).await.is_err() {
                return;
            }
        }
        let mut chunk = [0u8; 4096];
        tokio::select! {
            r = c.read(&mut chunk) => match r {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            },
            p = prx.recv() => {
                let Some(dps) = p else { return };
                {
                    let mut s = st.lock().unwrap();
                    for (k, val) in &dps {
                        s.dps.insert(k.clone(), val.clone());
                    }
                }
                seq += 1;
                let f = dev_frame(v, &key, seq, 0x08, status_json(v, &dps).as_bytes(), true);
                if c.write_all(&f).await.is_err() {
                    return;
                }
            }
        }
    }
}

fn status_json(v: V, dps: &serde_json::Map<String, Value>) -> String {
    match v {
        V::V33 => json!({"devId": "x", "dps": dps, "t": now() / 1000}).to_string(),
        _ => json!({"protocol": 4, "t": now() / 1000, "data": {"dps": dps}}).to_string(),
    }
}

/// A free UDP port on this machine.
pub fn free_udp_port() -> u16 {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    s.local_addr().unwrap().port()
}

/// A free TCP port on 127.0.0.2, 127.0.0.3 and 127.0.0.4 at once.
pub async fn free_device_port() -> u16 {
    loop {
        let l = TcpListener::bind("127.0.0.2:0").await.unwrap();
        let p = l.local_addr().unwrap().port();
        drop(l);
        let ok = ["127.0.0.3", "127.0.0.4"]
            .iter()
            .all(|ip| std::net::TcpListener::bind((*ip, p)).is_ok());
        if ok {
            return p;
        }
    }
}

pub fn addr(ip: &str, port: u16) -> SocketAddr {
    format!("{ip}:{port}").parse().unwrap()
}
