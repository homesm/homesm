//! The P1 module end to end, against fakes on local ports: a network
//! bridge that passes a DSMR 5 meter's telegrams on over TCP, a HomeWizard
//! P1 meter answering its local API v1 and another its API v2 (HTTPS, a
//! token made when its button is pressed) as HomeWizard documents them, and
//! on Unix a meter on a cable, a pseudo-terminal that sends DSMR 2.2
//! telegrams. This test is the core.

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
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap()
}

// ---------------------------------------------------------------- telegrams

/// The meter's equipment id in the telegrams, as DSMR sends it: the hex of
/// "K8EG004046395507".
const EQUIPMENT: &str = "4B384547303034303436333935353037";

/// The DSMR 5 telegram the dsmr_parser project's tests publish, with its
/// equipment id, its import register on tariff 2 and its power set by the
/// test.
fn dsmr5(equipment: &str, imported_t2: u32, power_w: u32) -> Vec<u8> {
    let text = format!(
        "/ISk5\\2MT382-1000\r\n\r\n1-3:0.2.8(50)\r\n0-0:1.0.0(170102192002W)\r\n\
         0-0:96.1.1({equipment})\r\n1-0:1.8.1(000004.426*kWh)\r\n\
         1-0:1.8.2({:010.3}*kWh)\r\n1-0:2.8.1(000002.444*kWh)\r\n1-0:2.8.2(000000.000*kWh)\r\n\
         0-0:96.14.0(0002)\r\n1-0:1.7.0({:06.3}*kW)\r\n1-0:2.7.0(00.000*kW)\r\n\
         1-0:32.7.0(0230.0*V)\r\n1-0:31.7.0(0.48*A)\r\n1-0:21.7.0({:06.3}*kW)\r\n1-0:22.7.0(00.000*kW)\r\n\
         0-1:24.1.0(003)\r\n0-1:96.1.0(3232323241424344313233343536373839)\r\n\
         0-1:24.2.1(170102161005W)(00000.107*m3)\r\n!",
        f64::from(imported_t2) / 1000.0,
        f64::from(power_w) / 1000.0,
        f64::from(power_w) / 1000.0,
    );
    let crc = crc16(text.as_bytes());
    format!("{text}{crc:04X}\r\n").into_bytes()
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// The DSMR 2.2 telegram the dsmr_parser project's tests publish.
const DSMR22: &str = "/ISk5\\2MT382-1004\r\n\r\n0-0:96.1.1(00000000000000)\r\n1-0:1.8.1(00001.001*kWh)\r\n\
1-0:1.8.2(00001.001*kWh)\r\n1-0:2.8.1(00001.001*kWh)\r\n1-0:2.8.2(00001.001*kWh)\r\n0-0:96.14.0(0001)\r\n\
1-0:1.7.0(0001.01*kW)\r\n1-0:2.7.0(0000.00*kW)\r\n0-0:17.0.0(0999.00*kW)\r\n0-0:96.3.10(1)\r\n0-0:96.13.1()\r\n\
0-0:96.13.0()\r\n0-1:24.1.0(3)\r\n0-1:96.1.0(000000000000)\r\n0-1:24.3.0(161107190000)(00)(60)(1)(0-1:24.2.1)(m3)\r\n\
(00001.001)\r\n0-1:24.4.0(1)\r\n!\r\n";

// ---------------------------------------------------------------- a bridge

#[derive(Default)]
struct Bridge {
    /// What the next connection is sent, a telegram every 100 ms: the
    /// meter's equipment id when another than [`EQUIPMENT`].
    equipment: Option<String>,
    imported: u32,
    power: u32,
    /// Send one telegram with a CRC that fails.
    bad: bool,
    /// Accept connections and send nothing.
    quiet: bool,
    connections: u32,
}

async fn bridge(state: Arc<Mutex<Bridge>>) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            lock(&state).connections += 1;
            let state = state.clone();
            tokio::spawn(async move {
                loop {
                    let t = {
                        let mut b = lock(&state);
                        if b.quiet {
                            None
                        } else {
                            let equipment = b.equipment.clone().unwrap_or_else(|| EQUIPMENT.to_owned());
                            let mut t = dsmr5(&equipment, b.imported, b.power);
                            if std::mem::take(&mut b.bad) {
                                let n = t.len();
                                t[n - 3] = if t[n - 3] == b'0' { b'1' } else { b'0' };
                            }
                            Some(t)
                        }
                    };
                    if let Some(t) = t
                        && s.write_all(&t).await.is_err()
                    {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            });
        }
    });
    (port, task)
}

// ---------------------------------------------------------------- a HomeWizard P1 meter

async fn read_req<S: AsyncRead + Unpin>(s: &mut S, first: u8) -> Option<String> {
    let mut buf = vec![first];
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") && buf.len() < 16384 {
        if s.read(&mut byte).await.ok()? == 0 {
            return None;
        }
        buf.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    head.lines().next()?.split_whitespace().nth(1).map(str::to_owned)
}

async fn answer<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, api: Arc<Mutex<bool>>, serial: &str) {
    // A TLS handshake (API v2 asked first) is answered in plain HTTP, as a
    // meter of API v1 alone answers on its port.
    let mut first = [0u8; 1];
    if s.read(&mut first).await.ok() != Some(1) {
        return;
    }
    if first[0] == 0x16 {
        let _ = s
            .write_all(
                b"HTTP/1.1 400 Bad Request
Content-Length: 0
Connection: close

",
            )
            .await;
        let _ = s.shutdown().await;
        return;
    }
    let Some(path) = read_req(&mut s, first[0]).await else {
        return;
    };
    let (status, body) = match path.as_str() {
        "/api" => (
            200,
            json!({"product_type": "HWE-P1", "product_name": "P1 Meter", "serial": serial,
                   "firmware_version": "5.18", "api_version": "v1"}),
        ),
        "/api/v1/data" if !*lock(&api) => (
            403,
            json!({"error": {"id": 202, "description": "API not enabled"}}),
        ),
        "/api/v1/data" => (200, homewizard_data()),
        _ => (404, json!({})),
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

/// HomeWizard's documented answer of a three-phase meter with gas and water.
fn homewizard_data() -> Value {
    json!({
       "wifi_ssid": "My Wi-Fi", "wifi_strength": 100, "smr_version": 50,
       "meter_model": "ISKRA  2M550T-101", "unique_id": "00112233445566778899AABBCCDDEEFF",
       "active_tariff": 2, "total_power_import_kwh": 13779.338,
       "total_power_import_t1_kwh": 10830.511, "total_power_import_t2_kwh": 2948.827,
       "total_power_export_kwh": 0, "total_power_export_t1_kwh": 0, "total_power_export_t2_kwh": 0,
       "active_power_w": -543, "active_power_l1_w": -676, "active_power_l2_w": 133, "active_power_l3_w": 0,
       "active_current_l1_a": -4, "active_current_l2_a": 2, "active_current_l3_a": 0,
       "total_gas_m3": 2569.646, "gas_timestamp": 210606140010u64,
       "gas_unique_id": "FFEEDDCCBBAA99887766554433221100",
       "active_power_average_w": 123.000, "montly_power_peak_w": 1111.000,
       "montly_power_peak_timestamp": 230101080010u64,
       "external": [
          {"unique_id": "FFEEDDCCBBAA99887766554433221100", "type": "gas_meter",
           "timestamp": 210606140010u64, "value": 2569.646, "unit": "m3"},
          {"unique_id": "ABCDEF0123456789ABCDEF0123456789", "type": "water_meter",
           "timestamp": 210606140015u64, "value": 123.456, "unit": "m3"}
       ]
    })
}

async fn homewizard(api: Arc<Mutex<bool>>) -> (u16, JoinHandle<()>) {
    homewizard_as(api, "3c39e7aabbcc").await
}

/// A P1 meter with API v1 alone, of the serial given.
async fn homewizard_as(api: Arc<Mutex<bool>>, serial: &'static str) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(answer(s, api.clone(), serial));
        }
    });
    (port, task)
}

// ---------------------------------------------------------------- HomeWizard's API v2

/// What a P1 meter with API v2 does.
#[derive(Default)]
struct V2 {
    /// Its serial, the reader's own; empty: `5c2fafaabbcc`.
    serial: String,
    /// The smart meter's power it tells; none: the documented -543 W.
    power: Option<f64>,
    /// `GET /api` answers 500.
    broken: bool,
    /// `GET /api` answers without a token, as some firmware does.
    open_info: bool,
    /// Its button was pressed: the next `POST /api/user` makes a token.
    pressed: bool,
    /// The token it takes; none before one is made.
    token: Option<String>,
    /// `POST /api/user` asked, as many times, and the names it was asked
    /// with.
    asked: u32,
    names: Vec<String>,
}

impl V2 {
    fn of(serial: &str, power: f64) -> Arc<Mutex<V2>> {
        Arc::new(Mutex::new(V2 {
            serial: serial.to_owned(),
            power: Some(power),
            ..V2::default()
        }))
    }
}

/// The token the fake makes: 32 hexadecimal digits, as HomeWizard's are.
const TOKEN: &str = "2A7C4E1B9F306D85A1C2E3F405B6C7D8";

/// A certificate the meter makes itself, and its key.
fn identity() -> (Vec<u8>, Vec<u8>) {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let params = rcgen::CertificateParams::new(vec!["appliance/p1dongle/5c2fafaabbcc".to_owned()]).unwrap();
    let cert = params.self_signed(&key).unwrap();
    (cert.der().to_vec(), key.serialize_der())
}

/// A request's method, path, headers (names in small letters) and body.
async fn read_full<S: AsyncRead + Unpin>(
    s: &mut S,
) -> Option<(String, String, Vec<(String, String)>, String)> {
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
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let n: usize = headers
        .iter()
        .find(|h| h.0 == "content-length")
        .and_then(|h| h.1.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; n];
    s.read_exact(&mut body).await.ok()?;
    Some((method, path, headers, String::from_utf8_lossy(&body).to_string()))
}

/// API v2's documented answer of a three-phase meter with gas and water,
/// its `unique_id`s ids of this test's own.
fn homewizard_v2_data(power: Option<f64>) -> Value {
    let mut v = json!({
       "protocol_version": 50, "meter_model": "ISKRA  2M550T-101",
       "unique_id": "4530303331303032333435363738393331", "timestamp": "2024-06-28T14:12:34",
       "tariff": 2, "energy_import_kwh": 13779.338, "energy_import_t1_kwh": 10830.511,
       "energy_import_t2_kwh": 2948.827, "energy_export_kwh": 0, "energy_export_t1_kwh": 0,
       "energy_export_t2_kwh": 0, "power_w": -543, "power_l1_w": -676, "power_l2_w": 133, "power_l3_w": 0,
       "current_a": 6, "current_l1_a": -4, "current_l2_a": 2, "current_l3_a": 0,
       "any_power_fail_count": 4, "long_power_fail_count": 5,
       "average_power_15m_w": 123.000, "monthly_power_peak_w": 1111.000,
       "monthly_power_peak_timestamp": "2024-06-04T10:11:22",
       "external": [
          {"unique_id": "4730303331303032333435363738393031", "type": "gas_meter",
           "timestamp": "2024-06-28T14:00:00", "value": 2569.646, "unit": "m3"},
          {"unique_id": "5730303731303032333435363738393031", "type": "water_meter",
           "timestamp": "2024-06-28T14:05:00", "value": 123.456, "unit": "m3"}
       ]
    });
    if let Some(w) = power {
        v["power_w"] = json!(w);
    }
    v
}

async fn answer_v2<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, state: Arc<Mutex<V2>>) {
    let Some((method, path, headers, body)) = read_full(&mut s).await else {
        return;
    };
    let header = |n: &str| headers.iter().find(|h| h.0 == n).map(|h| h.1.clone());
    let (token, serial, power, broken, open_info) = {
        let st = lock(&state);
        let serial = if st.serial.is_empty() {
            "5c2fafaabbcc".to_owned()
        } else {
            st.serial.clone()
        };
        (st.token.clone(), serial, st.power, st.broken, st.open_info)
    };
    let authorised = token.is_some_and(|t| header("authorization") == Some(format!("Bearer {t}")));
    let (status, answer) = if header("x-api-version").as_deref() != Some("2") {
        (400, json!({"error": "request:api-version-not-supported"}))
    } else {
        match (method.as_str(), path.as_str()) {
            ("POST", "/api/user") => {
                let mut st = lock(&state);
                st.asked += 1;
                // "local/" and 1 to 40 characters, as HomeWizard's pages say.
                let name = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|b| b["name"].as_str().map(str::to_owned))
                    .filter(|n| {
                        n.strip_prefix("local/")
                            .is_some_and(|r| (1..=40).contains(&r.len()))
                    });
                match name {
                    None => (400, json!({"error": "user:name-invalid"})),
                    Some(n) => {
                        st.names.push(n.clone());
                        if std::mem::take(&mut st.pressed) {
                            st.token = Some(TOKEN.to_owned());
                            (200, json!({"token": TOKEN, "name": n}))
                        } else {
                            (403, json!({"error": "user:creation-not-enabled"}))
                        }
                    }
                }
            }
            ("GET", "/api") if broken => (500, json!({"error": "request:internal-server-error"})),
            // What it is, as its measurement, only with the token.
            ("GET", path) if !authorised && !(open_info && path == "/api") => {
                (401, json!({"error": "user:unauthorized"}))
            }
            ("GET", "/api") => (
                200,
                json!({"product_name": "P1 Meter", "product_type": "HWE-P1", "serial": serial,
                       "firmware_version": "6.00", "api_version": "2.0.0"}),
            ),
            ("GET", "/api/measurement") => (200, homewizard_v2_data(power)),
            _ => (404, json!({})),
        }
    };
    let answer = answer.to_string();
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        answer.len()
    );
    let _ = s.write_all(head.as_bytes()).await;
    let _ = s.write_all(answer.as_bytes()).await;
    let _ = s.shutdown().await;
}

/// A P1 meter with API v2 on a local port (0: any), showing `cert`.
async fn homewizard_v2(
    port: u16,
    state: Arc<Mutex<V2>>,
    (cert, key): (Vec<u8>, Vec<u8>),
) -> (u16, JoinHandle<()>) {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let config = homesm_tls::Link::Outside
        .server()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
        )
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    // A port given again right after it was closed may take a moment.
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
    let task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let (acceptor, state) = (acceptor.clone(), state.clone());
            tokio::spawn(async move {
                if let Ok(tls) = acceptor.accept(tcp).await {
                    answer_v2(tls, state).await;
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
    async fn reading(&mut self, part: &str, value: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let p = self
            .wait("values.changed", |p| {
                reading(p, part, value).is_some_and(|r| pred(&r["data"]))
            })
            .await;
        reading(&p, part, value).unwrap().clone()
    }

    async fn availability(&mut self, a: &str) {
        self.wait("inventory.changed", |p| {
            p["updated"]
                .as_array()
                .is_some_and(|u| u.iter().any(|d| d["availability"] == a))
        })
        .await;
    }

    /// Waits until a device is said to be `a`: by the inventory as it is
    /// now, or by a change after it (a change made before the core
    /// subscribed is only in the inventory).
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
            p["updated"]
                .as_array()
                .is_some_and(|u| u.iter().any(|d| d["device"] == id && d["availability"] == a))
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

    /// "Add a smart meter (P1)" up to its first choice.
    async fn add(&mut self) -> Value {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        assert_eq!(s["step"]["kind"], "choice", "{s}");
        let ids: Vec<&str> = s["step"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["usb", "bridge", "homewizard"]);
        s["flow_id"].clone()
    }

    /// The first readings of a meter: those of the message that carries its energy drawn.
    /// Looked for in every message read so far, as another wait may have
    /// taken the same message for a reading of its own.
    async fn first(&mut self) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some((_, p)) = self
                .seen
                .iter()
                .find(|(m, p)| m == "values.changed" && reading(p, "grid", "imported").is_some())
            {
                return p.clone();
            }
            assert!(tokio::time::Instant::now() < deadline, "no energy drawn came");
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    /// The device as the last inventory message described it.
    async fn device(&mut self) -> Value {
        let p = self
            .wait("inventory.changed", |p| {
                p["added"].as_array().is_some_and(|a| !a.is_empty())
                    || p["updated"]
                        .as_array()
                        .is_some_and(|u| u.iter().any(|d| d["parts"].is_array()))
            })
            .await;
        let list = if p["added"].as_array().is_some_and(|a| !a.is_empty()) {
            &p["added"]
        } else {
            &p["updated"]
        };
        list[0].clone()
    }
}

/// A value of a message of readings.
fn data(params: &Value, part: &str, value: &str) -> f64 {
    reading(params, part, value)
        .and_then(|r| r["data"].as_f64())
        .unwrap_or_else(|| panic!("no {part} {value} in {params}"))
}

fn reading<'a>(params: &'a Value, part: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .rev()
        .find(|r| r["part"] == part && r["value"] == value)
}

fn start(dir: &Path) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "p1");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: [
            "--discovery-ms",
            "200",
            "--listen-ms",
            "1500",
            "--stale-ms",
            "1200",
            "--retry-ms",
            "100",
            "--button-ms",
            "4000",
            "--dev",
            dir.join("dev").to_str().unwrap(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    };
    (endpoint, tokio::spawn(homesm_p1::run(args)))
}

async fn begin(endpoint: &str) -> Core {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "p1");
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
    let dir = std::env::temp_dir().join(format!("homesm-p1-e2e-{what}-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(dir.join("dev")).unwrap();
    dir
}

fn parts(dev: &Value) -> Vec<String> {
    dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap().to_owned())
        .collect()
}

fn stored(dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join("data/meters.json")).unwrap()).unwrap()
}

/// Every file under a folder, with what it holds.
fn files_in(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap_or_default()).to_string();
                out.push((p, text));
            }
        }
    }
    out
}

impl Core {
    /// Asks for the HomeWizard P1 meter at a local port by its address,
    /// pressing its button whenever the set-up asks for it: the step it
    /// ends with.
    async fn add_by_address(&mut self, port: u16, v2: Option<&Arc<Mutex<V2>>>) -> Value {
        let flow = self.add().await;
        self.step(&flow, json!({"choice": "homewizard"})).await;
        self.moved(&flow).await;
        self.step(&flow, json!({"choice": "address"})).await;
        let s = self
            .step(&flow, json!({"address": format!("127.0.0.1:{port}")}))
            .await;
        assert_eq!(s["kind"], "progress", "{s}");
        loop {
            let s = self.moved(&flow).await;
            if s["title"] == "Press the button on the P1 meter" {
                let v2 = v2.expect("a meter of API v2");
                lock(v2).pressed = true;
                continue;
            }
            return s;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_meter_behind_a_bridge_is_added_read_and_followed() {
    let state = Arc::new(Mutex::new(Bridge {
        imported: 2399,
        power: 244,
        ..Default::default()
    }));
    let (port, fake) = bridge(state.clone()).await;
    let dir = temp("bridge");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    let flow = core.add().await;
    let s = core.step(&flow, json!({"choice": "bridge"})).await;
    assert_eq!(s["kind"], "form", "{s}");
    // An address without its port is asked again.
    let s = core.step(&flow, json!({"address": "127.0.0.1"})).await;
    assert!(s["text"].as_str().unwrap().contains("port"), "{s}");
    let s = core
        .step(&flow, json!({"address": format!("127.0.0.1:{port}")}))
        .await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    let text = s["text"].as_str().unwrap();
    assert!(
        text.starts_with("Iskra MT382-1000 (DSMR 5.0) on 127.0.0.1:"),
        "{text}"
    );
    assert!(text.contains("the gas meter on its channel 1"), "{text}");

    let dev = core.device().await;
    assert_eq!(dev["kind"], "grid_meter");
    assert_eq!(parts(&dev), ["grid", "l1", "gas"]);
    assert_eq!(dev["identifiers"][0]["value"], "K8EG004046395507");
    let id = dev["device"].as_str().unwrap().to_owned();
    // The telegram heard is the first: what it says goes out at once (the
    // module kit sends the first reading alone, the others together).
    let w = core.reading("grid", "power", |d| d == 244.0).await;
    assert_eq!(w["device"], id.as_str());
    let p = core.first().await;
    assert_eq!(data(&p, "grid", "imported"), 6825.0);
    assert_eq!(data(&p, "grid", "exported"), 2444.0);
    assert_eq!(data(&p, "gas", "volume"), 107.0);

    // Power with every telegram, a register as it counts.
    lock(&state).power = 1500;
    core.reading("l1", "power", |d| d == 1500.0).await;
    lock(&state).imported = 2400;
    core.reading("grid", "imported", |d| d == 6826.0).await;

    // The grid operator replaces the meter: the same device is described
    // again with the new meter's serial, which is how the core is told of
    // a replaced meter, and the new meter's registers go out at once.
    lock(&state).equipment = Some("4B384547303034303436333935353038".into());
    let serial_is = |p: &Value, serial: &str| {
        p["updated"].as_array().is_some_and(|u| {
            u.iter()
                .any(|d| d["identifiers"][0]["value"] == serial && d["parts"].is_array())
        })
    };
    let p = core
        .wait("inventory.changed", |p| serial_is(p, "K8EG004046395508"))
        .await;
    let dev = &p["updated"][0];
    assert_eq!(dev["device"], id.as_str());
    assert_eq!(dev["identifiers"][0]["scheme"], "serial");
    assert_eq!(parts(dev), ["grid", "l1", "gas"]);
    core.reading("grid", "imported", |d| d == 6826.0).await;
    lock(&state).equipment = None;
    core.wait("inventory.changed", |p| serial_is(p, "K8EG004046395507"))
        .await;

    // A telegram whose CRC fails is dropped and counted in the health.
    lock(&state).bad = true;
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("failed its checksum"))
        })
        .await;
    assert_eq!(h["state"], "ok", "{h}");
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains(&format!("1 telegram from 127.0.0.1:{port}")),
        "{h}"
    );

    // The bridge goes quiet: the meter cannot be read, then is again.
    lock(&state).quiet = true;
    core.availability("offline").await;
    let h = core.wait("health.changed", |p| p["state"] == "degraded").await;
    assert!(h["detail"].as_str().unwrap().contains("no telegram came"), "{h}");
    lock(&state).quiet = false;
    core.availability("online").await;
    // What counts goes out again once it is back.
    core.reading("grid", "imported", |d| d == 6826.0).await;
    core.wait("health.changed", |p| p["state"] == "ok").await;

    let file = stored(&dir);
    assert_eq!(file["meters"][0]["link"]["kind"], "bridge");
    assert_eq!(file["meters"][0]["seen"]["protocol"], "DSMR 5.0");

    // The same bridge again is said to be here.
    let flow = core.add().await;
    core.step(&flow, json!({"choice": "bridge"})).await;
    let s = core
        .step(&flow, json!({"address": format!("127.0.0.1:{port}")}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["title"].as_str().unwrap().contains("already"), "{s}");

    // The same meter through another address of the bridge: its equipment
    // id says it is here, and no second device is added.
    let flow = core.add().await;
    core.step(&flow, json!({"choice": "bridge"})).await;
    let s = core
        .step(&flow, json!({"address": format!("localhost:{port}")}))
        .await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["title"].as_str().unwrap().contains("already"), "{s}");
    assert!(
        s["text"].as_str().unwrap().contains(&format!("127.0.0.1:{port}")),
        "{s}"
    );
    assert_eq!(stored(&dir)["meters"].as_array().unwrap().len(), 1);

    core.ok("device.remove", json!({"device": id})).await;
    assert!(stored(&dir)["meters"].as_array().unwrap().is_empty());
    stop(core, module).await;

    // A bridge that sends nothing is said so.
    lock(&state).quiet = true;
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let flow = core.add().await;
    core.step(&flow, json!({"choice": "bridge"})).await;
    core.step(&flow, json!({"address": format!("127.0.0.1:{port}")}))
        .await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("Nothing came from the bridge"),
        "{s}"
    );
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_homewizard_p1_meter_says_when_its_api_is_off() {
    let api = Arc::new(Mutex::new(false));
    let (port, fake) = homewizard(api.clone()).await;
    let dir = temp("homewizard");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    let flow = core.add().await;
    let s = core.step(&flow, json!({"choice": "homewizard"})).await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "choice", "{s}");
    let s = core.step(&flow, json!({"choice": "address"})).await;
    assert_eq!(s["kind"], "form", "{s}");
    let s = core
        .step(&flow, json!({"address": format!("127.0.0.1:{port}")}))
        .await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(s["text"].as_str().unwrap().contains("turn on Local API"), "{s}");

    *lock(&api) = true;
    let flow = core.add().await;
    core.step(&flow, json!({"choice": "homewizard"})).await;
    core.moved(&flow).await;
    core.step(&flow, json!({"choice": "address"})).await;
    core.step(&flow, json!({"address": format!("127.0.0.1:{port}")}))
        .await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("ISKRA 2M550T-101 (DSMR 5.0)"),
        "{s}"
    );

    let dev = core.device().await;
    assert_eq!(
        parts(&dev),
        ["grid", "l1", "l2", "l3", "gas", "water", "demand", "peak"]
    );
    core.reading("grid", "power", |d| d == -543.0).await;
    let p = core.first().await;
    assert_eq!(data(&p, "grid", "imported"), 13_779_338.0);
    assert_eq!(data(&p, "l1", "current"), 4.0);
    assert_eq!(data(&p, "demand", "power"), 123.0);
    assert_eq!(data(&p, "gas", "volume"), 2_569_646.0);
    let gas = reading(&p, "gas", "volume").unwrap().clone();
    // At the time the gas meter read it: 6 June 2021, 14:00:10 summer time.
    assert_eq!(gas["at"], 1_622_980_810_000i64);
    assert_eq!(data(&p, "water", "volume"), 123_456.0);
    // Asked every second: the power comes again.
    let n = core
        .seen
        .iter()
        .filter(|(m, p)| m == "values.changed" && reading(p, "grid", "power").is_some())
        .count();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while core
        .seen
        .iter()
        .filter(|(m, p)| m == "values.changed" && reading(p, "grid", "power").is_some())
        .count()
        < n + 2
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the meter was not asked again"
        );
        let _ = tokio::time::timeout(Duration::from_secs(2), core.read()).await;
    }
    let file = stored(&dir);
    assert_eq!(file["meters"][0]["link"]["kind"], "homewizard");
    assert_eq!(file["meters"][0]["link"]["serial"], "3c39e7aabbcc");

    // Its API turned off again: the meter cannot be read, and the health says why.
    *lock(&api) = false;
    let h = core
        .wait("health.changed", |p| {
            p["detail"].as_str().is_some_and(|d| d.contains("Local API"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    core.availability("offline").await;
    stop(core, module).await;

    // The hub starts again with the API still off: the meter is offline
    // from the start, never left unknown.
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let id = file["meters"][0]["id"].as_str().unwrap().to_owned();
    core.device_is(&id, "offline").await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"].as_str().is_some_and(|d| d.contains("Local API"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A HomeWizard P1 meter by its API v2: the person asked to press its
/// button, its token and its certificate kept, read with the token; the
/// token refused and another certificate shown both said so, the meter
/// offline; the button not pressed said so.
#[tokio::test(flavor = "current_thread")]
async fn a_homewizard_p1_meter_is_read_by_its_api_v2() {
    let state = Arc::new(Mutex::new(V2::default()));
    let (port, fake) = homewizard_v2(0, state.clone(), identity()).await;
    let dir = temp("homewizard-v2");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    let flow = core.add().await;
    core.step(&flow, json!({"choice": "homewizard"})).await;
    core.moved(&flow).await;
    core.step(&flow, json!({"choice": "address"})).await;
    let s = core
        .step(&flow, json!({"address": format!("127.0.0.1:{port}")}))
        .await;
    assert_eq!(s["kind"], "progress", "{s}");
    // Its button, asked for; nothing made until it is pressed.
    let s = core.moved(&flow).await;
    assert_eq!(s["title"], "Press the button on the P1 meter", "{s}");
    assert!(s["text"].as_str().unwrap().contains("4 seconds"), "{s}");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(lock(&state).asked >= 1);
    assert!(lock(&state).token.is_none());
    lock(&state).pressed = true;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("ISKRA 2M550T-101 (DSMR 5.0) on the HomeWizard P1 meter at 127.0.0.1:"),
        "{s}"
    );

    let dev = core.device().await;
    assert_eq!(dev["kind"], "grid_meter");
    assert_eq!(dev["identifiers"][0]["value"], "E0031002345678931");
    assert_eq!(
        parts(&dev),
        ["grid", "l1", "l2", "l3", "gas", "water", "demand", "peak"]
    );
    core.reading("grid", "power", |d| d == -543.0).await;
    let p = core.first().await;
    assert_eq!(data(&p, "grid", "imported"), 13_779_338.0);
    assert_eq!(data(&p, "peak", "power"), 1111.0);
    assert_eq!(data(&p, "gas", "volume"), 2_569_646.0);
    // At the time the gas meter read it: 28 June 2024, 14:00 summer time.
    assert_eq!(reading(&p, "gas", "volume").unwrap()["at"], 1_719_576_000_000i64);
    let file = stored(&dir);
    let link = &file["meters"][0]["link"];
    assert_eq!(link["kind"], "homewizard");
    assert_eq!(link["serial"], "5c2fafaabbcc");
    assert_eq!(link["v2"], true);
    assert_eq!(link["certificate"].as_str().unwrap().len(), 64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/meters.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Its token refused (the meter reset): said so, offline. What came
    // before is passed over, so that each wait hears what follows.
    core.unread.clear();
    lock(&state).token = Some("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF".into());
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("does not take HomeSM's key"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    core.availability("offline").await;
    core.unread.clear();
    lock(&state).token = Some(TOKEN.to_owned());
    core.availability("online").await;
    core.wait("health.changed", |p| p["state"] == "ok").await;
    core.unread.clear();

    // Another certificate at its address: not read, said so.
    fake.abort();
    let _ = fake.await;
    let (_, fake) = homewizard_v2(port, state.clone(), identity()).await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("another certificate"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    core.availability("offline").await;

    // The button not pressed in time: said so.
    let flow = core.add().await;
    core.step(&flow, json!({"choice": "homewizard"})).await;
    core.moved(&flow).await;
    core.step(&flow, json!({"choice": "address"})).await;
    core.step(&flow, json!({"address": format!("127.0.0.1:{port}")}))
        .await;
    let s = core.moved(&flow).await;
    assert_eq!(s["title"], "Press the button on the P1 meter", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        s["text"].as_str().unwrap().contains("was not pressed in time"),
        "{s}"
    );
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// API v2's token is kept in `private/`, in no backup, readable by the
/// module's user alone; `meters.json` keeps the certificate and that the
/// meter has a token. Restored without its token, the meter is refused,
/// its health asking for a press of its button.
#[tokio::test(flavor = "current_thread")]
async fn a_v2_token_is_kept_in_private_and_in_no_backup() {
    let state = Arc::new(Mutex::new(V2::default()));
    let (port, fake) = homewizard_v2(0, state.clone(), identity()).await;
    let dir = temp("v2-private");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let s = core.add_by_address(port, Some(&state)).await;
    assert_eq!(s["kind"], "done", "{s}");
    core.reading("grid", "power", |d| d == -543.0).await;
    let text = std::fs::read_to_string(dir.join("data/meters.json")).unwrap();
    assert!(!text.contains(TOKEN), "{text}");
    let link = &stored(&dir)["meters"][0]["link"];
    assert_eq!(link["v2"], true, "{link}");
    assert_eq!(link["certificate"].as_str().unwrap().len(), 64, "{link}");
    let private = dir.join("data/private");
    let kept = files_in(&private);
    assert!(kept.iter().any(|(_, t)| t.contains(TOKEN)), "{kept:?}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&private), 0o700);
        for (f, _) in &kept {
            assert_eq!(mode(f), 0o600, "{f:?}");
        }
    }
    // A backup holds no token.
    let folder = dir.join("backup");
    core.ok("backup", json!({"folder": folder.to_string_lossy()}))
        .await;
    let copied = files_in(&folder);
    assert!(
        copied.iter().any(|(f, _)| f.ends_with("meters.json")),
        "{copied:?}"
    );
    assert!(copied.iter().all(|(_, t)| !t.contains(TOKEN)), "{copied:?}");
    stop(core, module).await;

    // Restored without its token: refused, its health asks for its button.
    std::fs::remove_dir_all(&private).unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let id = stored(&dir)["meters"][0]["id"].as_str().unwrap().to_owned();
    core.device_is(&id, "offline").await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("press its button"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A new HomeWizard P1 meter on the same smart meter (its own serial, the
/// smart meter's `unique_id`) takes the old one's place: the same device,
/// read from the new one.
#[tokio::test(flavor = "current_thread")]
async fn a_new_homewizard_reader_on_the_same_meter_takes_its_place() {
    let old = V2::of("5c2fafaabbcc", -543.0);
    let new = V2::of("5c2fafaa0002", -100.0);
    let (old_port, old_fake) = homewizard_v2(0, old.clone(), identity()).await;
    let (new_port, new_fake) = homewizard_v2(0, new.clone(), identity()).await;
    let dir = temp("v2-replaced");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    assert_eq!(core.add_by_address(old_port, Some(&old)).await["kind"], "done");
    let id = stored(&dir)["meters"][0]["id"].as_str().unwrap().to_owned();
    core.reading("grid", "power", |d| d == -543.0).await;
    old_fake.abort();
    let s = core.add_by_address(new_port, Some(&new)).await;
    assert_eq!(s["kind"], "done", "{s}");
    let file = stored(&dir);
    assert_eq!(file["meters"].as_array().unwrap().len(), 1, "{file}");
    assert_eq!(file["meters"][0]["id"], id.as_str());
    assert_eq!(file["meters"][0]["link"]["serial"], "5c2fafaa0002", "{file}");
    assert_eq!(file["meters"][0]["link"]["port"], new_port, "{file}");
    let r = core.reading("grid", "power", |d| d == -100.0).await;
    assert_eq!(r["device"], id.as_str());
    stop(core, module).await;
    new_fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A meter whose API v2 fails is told so, and why, and not asked by v1
/// instead.
#[tokio::test(flavor = "current_thread")]
async fn api_v2_that_fails_is_said_and_not_asked_by_v1() {
    let broken = Arc::new(Mutex::new(V2 {
        broken: true,
        ..V2::default()
    }));
    let (broken_port, broken_fake) = homewizard_v2(0, broken.clone(), identity()).await;
    let dir = temp("v2-fails");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let s = core.add_by_address(broken_port, Some(&broken)).await;
    assert_eq!(s["kind"], "error", "{s}");
    let text = s["text"].as_str().unwrap();
    assert!(text.contains("API v2") && text.contains("answered 500"), "{s}");
    broken_fake.abort();
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A meter read by API v2 is never taken over by v1: the same serial at an
/// address of v1 leaves it as it is.
#[tokio::test(flavor = "current_thread")]
async fn a_v2_meter_is_never_taken_over_by_v1() {
    let dir = temp("v2-not-v1");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let state = V2::of("5c2fafaabbcc", -543.0);
    let (port, fake) = homewizard_v2(0, state.clone(), identity()).await;
    assert_eq!(core.add_by_address(port, Some(&state)).await["kind"], "done");
    let (v1_port, v1_fake) = homewizard_as(Arc::new(Mutex::new(true)), "5c2fafaabbcc").await;
    let s = core.add_by_address(v1_port, None).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["title"].as_str().unwrap().contains("already"), "{s}");
    let link = &stored(&dir)["meters"][0]["link"];
    assert_eq!(link["port"], port, "{link}");
    assert_eq!(link["certificate"].as_str().map(str::len), Some(64), "{link}");
    stop(core, module).await;
    fake.abort();
    v1_fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A meter added by API v2 and added again is known by its certificate
/// and asked with its kept token: no press of its button.
#[tokio::test(flavor = "current_thread")]
async fn a_v2_meter_added_again_needs_no_press() {
    let state = Arc::new(Mutex::new(V2::default()));
    let (port, fake) = homewizard_v2(0, state.clone(), identity()).await;
    let dir = temp("v2-again");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    assert_eq!(core.add_by_address(port, Some(&state)).await["kind"], "done");
    let asked = lock(&state).asked;
    let s = core.add_by_address(port, None).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["title"].as_str().unwrap().contains("already"), "{s}");
    assert_eq!(lock(&state).asked, asked);
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A meter added again whose kept token it no longer takes (its tokens
/// were cleared) is asked to have its button pressed, though its `GET /api`
/// answers without any token: the kept token is tried on its measurement.
#[tokio::test(flavor = "current_thread")]
async fn a_kept_token_the_meter_no_longer_takes_asks_for_the_button() {
    let state = Arc::new(Mutex::new(V2 {
        open_info: true,
        ..V2::default()
    }));
    let (port, fake) = homewizard_v2(0, state.clone(), identity()).await;
    let dir = temp("v2-stale");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    assert_eq!(core.add_by_address(port, Some(&state)).await["kind"], "done");
    // The meter's tokens cleared: the kept one is refused.
    lock(&state).token = Some("0".repeat(32));
    let asked = lock(&state).asked;
    let s = core.add_by_address(port, Some(&state)).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(lock(&state).asked > asked);
    assert_eq!(lock(&state).token.as_deref(), Some(TOKEN));
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Each installation asks for its token by a name of its own,
/// `local/homesm-` and 8 letters and digits made once and kept, so that
/// one's pairing never cancels another's token.
#[tokio::test(flavor = "current_thread")]
async fn each_installation_names_its_own_token() {
    let state = Arc::new(Mutex::new(V2::default()));
    let (port, fake) = homewizard_v2(0, state.clone(), identity()).await;
    let named = |n: &str| {
        n.strip_prefix("local/homesm-")
            .is_some_and(|r| r.len() == 8 && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    };
    let dir = temp("v2-names");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    assert_eq!(core.add_by_address(port, Some(&state)).await["kind"], "done");
    let first = lock(&state).names.last().cloned().unwrap();
    assert!(named(&first), "{first}");
    let id = stored(&dir)["meters"][0]["id"].as_str().unwrap().to_owned();
    core.ok("device.remove", json!({"device": id})).await;
    stop(core, module).await;
    // Kept across a restart.
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    assert_eq!(core.add_by_address(port, Some(&state)).await["kind"], "done");
    assert_eq!(lock(&state).names.last(), Some(&first));
    stop(core, module).await;
    // Another installation: a name of its own.
    let other = temp("v2-names-other");
    let (endpoint, module) = start(&other);
    let mut core = begin(&endpoint).await;
    assert_eq!(core.add_by_address(port, Some(&state)).await["kind"], "done");
    let second = lock(&state).names.last().cloned().unwrap();
    assert!(named(&second) && second != first, "{second} {first}");
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&other);
}

/// A token file that cannot be read is never written over: the health says
/// so, and a meter of API v2 is not added, the set-up saying why, its
/// button never asked for.
#[tokio::test(flavor = "current_thread")]
async fn an_unreadable_token_file_is_never_written_over() {
    let state = Arc::new(Mutex::new(V2::default()));
    let (port, fake) = homewizard_v2(0, state.clone(), identity()).await;
    let dir = temp("v2-unreadable");
    std::fs::create_dir_all(dir.join("data/private")).unwrap();
    let kept = dir.join("data/private/homewizard.json");
    std::fs::write(&kept, "{ not json").unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("homewizard.json"))
        })
        .await;
    assert_eq!(h["state"], "degraded", "{h}");
    let s = core.add_by_address(port, Some(&state)).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(s["text"].as_str().unwrap().contains("cannot keep"), "{s}");
    assert_eq!(lock(&state).asked, 0);
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{ not json");
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A token that could not be kept is said in the set-up's last step and in
/// the health.
#[tokio::test(flavor = "current_thread")]
async fn a_token_that_could_not_be_kept_is_said() {
    let state = Arc::new(Mutex::new(V2::default()));
    let (port, fake) = homewizard_v2(0, state.clone(), identity()).await;
    let dir = temp("v2-unkept");
    // A folder where the new file goes: the write fails.
    std::fs::create_dir_all(dir.join("data/private/homewizard.json.tmp/inside")).unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let s = core.add_by_address(port, Some(&state)).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["text"].as_str().unwrap().contains("could not keep"), "{s}");
    let h = core
        .wait("health.changed", |p| {
            p["detail"].as_str().is_some_and(|d| d.contains("could not keep"))
        })
        .await;
    assert_eq!(h["state"], "degraded", "{h}");
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A meter that cannot be read from the module's start (the hub started
/// while the bridge sends nothing, the cable is out): offline, not left
/// unknown, so that it reads "cannot be reached" and rules hear of it; and
/// online with its first telegram.
#[tokio::test(flavor = "current_thread")]
async fn a_meter_that_cannot_be_read_from_the_start_is_offline() {
    let state = Arc::new(Mutex::new(Bridge {
        imported: 2399,
        power: 244,
        quiet: true,
        ..Default::default()
    }));
    let (port, fake) = bridge(state.clone()).await;
    let dir = temp("unread");
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(
        dir.join("data/meters.json"),
        json!({"format": 1, "meters": [{"id": "p1_kept",
            "link": {"kind": "bridge", "host": "127.0.0.1", "port": port}}]})
        .to_string(),
    )
    .unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    core.device_is("p1_kept", "offline").await;
    let h = core.wait("health.changed", |p| p["state"] == "degraded").await;
    assert!(h["detail"].as_str().unwrap().contains("no telegram came"), "{h}");

    lock(&state).quiet = false;
    core.device_is("p1_kept", "online").await;
    assert_eq!(data(&core.first().await, "grid", "imported"), 6825.0);
    core.wait("health.changed", |p| p["state"] == "ok").await;
    stop(core, module).await;
    fake.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A meter on a cable: a pseudo-terminal whose other end sends DSMR 2.2
/// telegrams every 200 ms, picked from the list of ports by its stable name.
/// It is read at 115,200 baud 8N1: a pseudo-terminal passes bytes whatever
/// the framing, and Linux, which keeps a pseudo-terminal at 8 bits without
/// parity, refuses 7E1 when the port is opened a second time (the set-up
/// listens, then the module reads), as no cable adapter does; 7E1 is
/// checked on the port's attributes in `homesm-serial`.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn a_meter_on_a_cable_is_found_by_its_port() {
    use std::io::Write;
    let pty = nix::pty::openpty(None, None).unwrap();
    let path = nix::unistd::ttyname(&pty.slave).unwrap();
    // The cable's end is held by no program but the module: a port another
    // holds is never opened.
    drop(pty.slave);
    // Written without blocking: what the port does not take while no one reads it is lost, as on a cable.
    {
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        let flags = OFlag::from_bits_truncate(fcntl(&pty.master, FcntlArg::F_GETFL).unwrap());
        fcntl(&pty.master, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK)).unwrap();
    }
    let mut master = std::fs::File::from(pty.master);
    let running = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let r = running.clone();
    let writer = std::thread::spawn(move || {
        while r.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = master.write_all(DSMR22.as_bytes());
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    let dir = temp("cable");
    // A port the list offers, with a stable name.
    std::fs::create_dir_all(dir.join("dev/serial/by-id")).unwrap();
    std::os::unix::fs::symlink(
        &path,
        dir.join("dev/serial/by-id/usb-FTDI_FT232R_USB_UART_P1CABLE-if00-port0"),
    )
    .unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    let flow = core.add().await;
    let s = core.step(&flow, json!({"choice": "usb"})).await;
    assert_eq!(s["kind"], "choice", "{s}");
    let choices = s["choices"].as_array().unwrap();
    assert_eq!(choices[0]["title"], "FTDI FT232R USB UART P1CABLE", "{s}");
    let s = core.step(&flow, json!({"choice": "p0"})).await;
    assert_eq!(s["kind"], "choice", "{s}");
    let s = core.step(&flow, json!({"choice": "dsmr5"})).await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    let text = s["text"].as_str().unwrap();
    assert!(text.contains("(DSMR) on "), "{text}");
    assert!(text.contains("at 115,200 baud, 8N1"), "{text}");

    let dev = core.device().await;
    assert_eq!(parts(&dev), ["grid", "gas"]);
    assert_eq!(dev["identifiers"][0]["scheme"], "vendor");
    core.reading("grid", "power", |d| d == 1010.0).await;
    let p = core.first().await;
    assert_eq!(data(&p, "grid", "exported"), 2002.0);
    assert_eq!(data(&p, "gas", "volume"), 1001.0);
    let file = stored(&dir);
    assert_eq!(file["meters"][0]["link"]["kind"], "serial");
    assert_eq!(file["meters"][0]["link"]["framing"], "8N1");
    assert_eq!(file["meters"][0]["link"]["baud"], 115_200);

    // The list says the port is the meter's.
    let flow = core.add().await;
    let s = core.step(&flow, json!({"choice": "usb"})).await;
    let text = s["choices"][0]["text"].as_str().unwrap();
    assert!(text.ends_with(", already added"), "{s}");
    // The same port by the device's own name is the same meter: said to be
    // here, and not listened to.
    let s = core.step(&flow, json!({"choice": "path"})).await;
    assert_eq!(s["kind"], "form", "{s}");
    let s = core.step(&flow, json!({"path": path.to_str().unwrap()})).await;
    assert_eq!(s["kind"], "choice", "{s}");
    let s = core.step(&flow, json!({"choice": "auto"})).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["title"].as_str().unwrap().contains("already"), "{s}");
    assert!(s["text"].as_str().unwrap().contains("by-id"), "{s}");
    assert_eq!(stored(&dir)["meters"].as_array().unwrap().len(), 1);

    stop(core, module).await;
    running.store(false, std::sync::atomic::Ordering::Relaxed);
    let _ = writer.join();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A port another program holds, such as a Zigbee or Z-Wave stick a module
/// reads (here this test holds a pseudo-terminal's end): marked in the
/// list, never opened by the set-up, whether picked or typed, nor by a
/// meter's connection; its settings stay as they were.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn a_port_another_program_holds_is_never_opened() {
    use nix::sys::termios;
    let pty = nix::pty::openpty(None, None).unwrap();
    let path = nix::unistd::ttyname(&pty.slave).unwrap();
    let speed = || termios::cfgetospeed(&termios::tcgetattr(&pty.slave).unwrap());
    let before = speed();
    let dir = temp("held");
    std::fs::create_dir_all(dir.join("dev/serial/by-id")).unwrap();
    std::os::unix::fs::symlink(&path, dir.join("dev/serial/by-id/usb-0658_0200-if00")).unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;

    let flow = core.add().await;
    let s = core.step(&flow, json!({"choice": "usb"})).await;
    let text = s["choices"][0]["text"].as_str().unwrap();
    assert!(text.ends_with(", in use by another program"), "{s}");
    let s = core.step(&flow, json!({"choice": "p0"})).await;
    assert_eq!(s["kind"], "choice", "{s}");
    let s = core.step(&flow, json!({"choice": "auto"})).await;
    assert_eq!(s["kind"], "choice", "{s}");
    assert_eq!(s["title"], "Which port is the cable on?", "{s}");
    assert!(
        s["text"].as_str().unwrap().starts_with("Another program holds"),
        "{s}"
    );
    // Typed by the device's own name: the same.
    core.step(&flow, json!({"choice": "path"})).await;
    core.step(&flow, json!({"path": path.to_str().unwrap()})).await;
    let s = core.step(&flow, json!({"choice": "dsmr2"})).await;
    assert_eq!(s["kind"], "choice", "{s}");
    assert!(
        s["text"].as_str().unwrap().starts_with("Another program holds"),
        "{s}"
    );
    assert_eq!(speed(), before);
    stop(core, module).await;

    // A meter kept on that port: its connection does not open it either.
    std::fs::write(
        dir.join("data/meters.json"),
        json!({"format": 1, "meters": [{"id": "p1_held", "link": {"kind": "serial",
            "port": path.to_str().unwrap(), "baud": 9_600, "framing": "7E1"}}]})
        .to_string(),
    )
    .unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let h = core.wait("health.changed", |p| p["state"] == "degraded").await;
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains(&format!("another program holds {} for itself", path.display())),
        "{h}"
    );
    core.device_is("p1_held", "offline").await;
    assert_eq!(speed(), before);
    stop(core, module).await;
    drop(pty);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn a_port_that_is_not_there_is_said_plainly() {
    let dir = temp("noport");
    let (endpoint, module) = start(&dir);
    let mut core = begin(&endpoint).await;
    let flow = core.add().await;
    let s = core.step(&flow, json!({"choice": "usb"})).await;
    assert!(
        s["text"].as_str().unwrap().contains("No serial port was found"),
        "{s}"
    );
    let s = core.step(&flow, json!({"choice": "path"})).await;
    assert_eq!(s["kind"], "form", "{s}");
    let s = core.step(&flow, json!({"path": "ttyUSB0"})).await;
    assert_eq!(s["kind"], "form", "{s}");
    let gone = dir.join("dev/ttyUSB7");
    let s = core.step(&flow, json!({"path": gone.to_str().unwrap()})).await;
    assert_eq!(s["kind"], "choice", "{s}");
    core.step(&flow, json!({"choice": "auto"})).await;
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "error", "{s}");
    let words = s["text"].as_str().unwrap();
    assert!(words.contains("ttyUSB7"), "{words}");
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
