//! The InfluxDB export through the module protocol, as the core uses it,
//! against a fake core's API (its catalogue, devices, places, history and
//! event connection on one port) and a fake InfluxDB 2: an export set up and
//! its readings written as line protocol with names and rooms; an export
//! that was stopped catching up from the history, with its hours'
//! statistics, and the week before an hour that holds a share of a gap
//! written again; a database that is down and comes back; a home whose API is
//! lost and comes back; a refused token.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::result_large_err
)]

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
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{
    ErrorResponse, Request as WsRequest, Response as WsResponse,
};

const HOMESM_TOKEN: &str = "t_goodtoken";
const INFLUX_TOKEN: &str = "INFLUXTOKEN";
const HOUR: i64 = 3_600_000;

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

    async fn state(&mut self, device: &str, state: &str) {
        let (d, s) = (device.to_owned(), state.to_owned());
        self.wait("values.changed", move |p| {
            p["readings"].as_array().is_some_and(|r| {
                r.iter()
                    .any(|x| x["device"] == json!(d) && x["value"] == "state" && x["data"] == json!(s))
            })
        })
        .await;
    }

    async fn begin(endpoint: &str) -> Core {
        let mut core = Core::connect(endpoint).await;
        let h = core
            .ok(
                "hello",
                json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
            )
            .await;
        assert_eq!(h["module"]["id"], "influxdb");
        let values = core.ok("values.snapshot", json!({})).await;
        core.ok("subscribe", json!({"from": values["cursor"]})).await;
        core
    }
}

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Default)]
struct State {
    seen: Vec<Seen>,
    /// The database answers 503.
    down: bool,
    /// The fake core's API answers 503 (its catalogue aside) and its event
    /// connections close.
    core_down: bool,
    /// Readings the fake core sends as they change.
    live: Vec<tokio::sync::mpsc::UnboundedSender<Value>>,
    /// The home has an energy meter, `d_meter`, counting 10 Wh an hour, its
    /// hours with no flag.
    meter: bool,
}

#[derive(Clone)]
struct Fake {
    /// The fake core's address, as the core listens: `127.0.0.1:port`.
    core: String,
    influx: String,
    state: Arc<Mutex<State>>,
}

type Answer = (u16, Vec<u8>);

async fn read_request(s: &mut TcpStream) -> Option<Seen> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let method = first.next().unwrap_or_default().to_owned();
    let path = first.next().unwrap_or("/").to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let len: usize = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    Some(Seen {
        method,
        path,
        headers,
        body,
    })
}

async fn write_answer(s: &mut TcpStream, (status, body): Answer) {
    let out = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(out.as_bytes()).await;
    let _ = s.write_all(&body).await;
    let _ = s.shutdown().await;
}

fn json_answer(status: u16, v: Value) -> Answer {
    (status, serde_json::to_vec(&v).unwrap())
}

fn now_ms() -> i64 {
    homesm_base::time::now_ms()
}

fn at(ms: i64) -> String {
    homesm_base::time::format_rfc3339(ms)
}

impl Fake {
    async fn start() -> Fake {
        let core = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let influx = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake = Fake {
            core: core.local_addr().unwrap().to_string(),
            influx: format!("http://{}", influx.local_addr().unwrap()),
            state: Arc::new(Mutex::new(State::default())),
        };
        let f = fake.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = core.accept().await {
                let f = f.clone();
                tokio::spawn(async move { f.serve_core(s).await });
            }
        });
        let f = fake.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = influx.accept().await {
                let f = f.clone();
                tokio::spawn(async move {
                    let Some(req) = read_request(&mut s).await else {
                        return;
                    };
                    let answer = f.influx(&req);
                    f.state.lock().unwrap().seen.push(req);
                    write_answer(&mut s, answer).await;
                });
            }
        });
        fake
    }

    fn influx(&self, req: &Seen) -> Answer {
        if self.state.lock().unwrap().down {
            return json_answer(
                503,
                json!({"code": "unavailable", "message": "the database is starting"}),
            );
        }
        if req.method != "POST" || !req.path.starts_with("/api/v2/write?") {
            return json_answer(404, json!({"code": "not found", "message": "path not found"}));
        }
        if req.header("authorization") != Some(&format!("Token {INFLUX_TOKEN}")) {
            return json_answer(
                401,
                json!({"code": "unauthorized", "message": "unauthorized access"}),
            );
        }
        if !req.path.contains("org=home")
            || !req.path.contains("bucket=homesm")
            || !req.path.contains("precision=ms")
        {
            return json_answer(404, json!({"code": "not found", "message": "bucket not found"}));
        }
        (204, Vec::new())
    }

    /// What the database took: its lines.
    fn lines(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .seen
            .iter()
            .filter(|r| r.path.starts_with("/api/v2/write"))
            .flat_map(|r| {
                String::from_utf8_lossy(&r.body)
                    .lines()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    async fn written(&self, what: &str) -> Vec<String> {
        for _ in 0..200 {
            let l = self.lines();
            if l.iter().any(|x| x.contains(what)) {
                return l;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no line with {what}; written {:#?}", self.lines());
    }

    /// A reading the fake core sends on every event connection.
    fn change(&self, r: Value) {
        for tx in &self.state.lock().unwrap().live {
            let _ = tx.send(r.clone());
        }
    }

    async fn serve_core(&self, mut s: TcpStream) {
        let mut peek = [0u8; 32];
        let n = s.peek(&mut peek).await.unwrap_or(0);
        if peek[..n].starts_with(b"GET /ws/v1/events") {
            return self.events(s).await;
        }
        let Some(req) = read_request(&mut s).await else {
            return;
        };
        let answer = self.api(&req);
        self.state.lock().unwrap().seen.push(req);
        write_answer(&mut s, answer).await;
    }

    fn api(&self, req: &Seen) -> Answer {
        let path = req.path.strip_prefix("/api/v1").unwrap_or("");
        if path == "/catalogue" {
            return json_answer(
                200,
                json!({"version": "2026.11.0", "capabilities": [
                    {"id": "temperature_measurement", "values": [{"id": "temperature", "unit": "celsius", "statistics": "measurement"}]},
                    {"id": "onoff", "values": [{"id": "on"}]},
                    {"id": "energy_meter", "values": [{"id": "imported", "unit": "watt_hour", "statistics": "total"}]},
                    {"id": "data_export", "values": [{"id": "state"}, {"id": "written", "unit": "count"}]}
                ], "kinds": [], "units": {}}),
            );
        }
        if self.state.lock().unwrap().core_down {
            return json_answer(
                503,
                json!({"error": {"code": "unavailable", "message": "starting"}}),
            );
        }
        if req.header("authorization") != Some(&format!("Bearer {HOMESM_TOKEN}")) {
            return json_answer(
                401,
                json!({"error": {"code": "unauthorized", "message": "sign in"}}),
            );
        }
        if path == "/places" {
            return json_answer(
                200,
                json!([{"id": "p_home", "name": "Home", "type": "home"}, {"id": "p_living", "name": "Living room", "type": "room", "parent": "p_home"}]),
            );
        }
        let meter = self.state.lock().unwrap().meter;
        if path == "/devices" {
            let mut devices = json!([
                {"id": "d_hall", "name": "Hall climate", "place": "p_living", "kind": "climate_sensor", "module": "zigbee", "availability": "online", "parts": []},
                {"id": "d_lamp", "name": "Lamp", "kind": "light", "module": "zigbee", "availability": "online", "parts": []}
            ]);
            if meter {
                devices.as_array_mut().unwrap().push(json!(
                    {"id": "d_meter", "name": "Mains", "kind": "energy_meter", "module": "zigbee", "availability": "online", "parts": []}
                ));
            }
            return json_answer(200, devices);
        }
        if let Some(q) = path.strip_prefix("/history/samples?") {
            let p: std::collections::HashMap<&str, String> = q
                .split('&')
                .filter_map(|kv| kv.split_once('='))
                .map(|(k, v)| (k, v.replace("%3A", ":")))
                .collect();
            let from = homesm_base::time::parse_rfc3339(&p["from"]).unwrap();
            let to = homesm_base::time::parse_rfc3339(&p["to"]).unwrap();
            if let (true, "imported", "1h") = (meter, p["value"].as_str(), p["resolution"].as_str()) {
                let mut points = Vec::new();
                let mut t = from - from.rem_euclid(HOUR);
                while t < to {
                    points.push(json!([t, 10.0]));
                    t += HOUR;
                }
                return json_answer(
                    200,
                    json!({"unit": "watt_hour", "resolution": "1h", "points": points}),
                );
            }
            if p["value"] != "temperature" {
                return json_answer(
                    200,
                    json!({"unit": "", "resolution": p["resolution"], "points": []}),
                );
            }
            if p["resolution"] == "1h" {
                let mut points = Vec::new();
                let mut t = from - from.rem_euclid(HOUR);
                while t < to {
                    points.push(json!([t, 21.0, 20.0, 22.5]));
                    t += HOUR;
                }
                return json_answer(
                    200,
                    json!({"unit": "celsius", "resolution": "1h", "points": points}),
                );
            }
            // A reading every ten minutes.
            let points: Vec<Value> = (0..)
                .map(|i| from + 1 + i * 600_000)
                .take_while(|t| *t < to)
                .map(|t| json!([t, 19.25]))
                .collect();
            return json_answer(
                200,
                json!({"unit": "celsius", "resolution": "raw", "points": points}),
            );
        }
        json_answer(404, json!({"error": {"code": "not_found", "message": path}}))
    }

    async fn events(&self, s: TcpStream) {
        let check = |req: &WsRequest, res: WsResponse| -> Result<WsResponse, ErrorResponse> {
            let ok = req.headers().get("authorization").and_then(|v| v.to_str().ok())
                == Some(&format!("Bearer {HOMESM_TOKEN}"));
            if ok {
                Ok(res)
            } else {
                let mut e = ErrorResponse::new(None);
                *e.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED;
                Err(e)
            }
        };
        let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(s, check).await else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.state.lock().unwrap().live.push(tx);
        loop {
            tokio::select! {
                m = ws.next() => {
                    let Some(Ok(Message::Text(t))) = m else { return };
                    let cmd: Value = serde_json::from_str(t.as_str()).unwrap();
                    if cmd["op"] == "sub" && cmd["topics"][0] == "values:all" {
                        let now = now_ms();
                        let mut state = json!({"type": "state", "topic": "values:all", "data": [
                            {"device": "d_hall", "part": "main", "capability": "temperature_measurement", "value": "temperature",
                             "data": 21.5, "at": at(now - 5_000), "quality": "good"},
                            {"device": "d_lamp", "part": "main", "capability": "onoff", "value": "on",
                             "data": true, "at": at(now - 6_000), "quality": "good"}
                        ]});
                        if self.state.lock().unwrap().meter {
                            state["data"].as_array_mut().unwrap().push(json!(
                                {"device": "d_meter", "part": "main", "capability": "energy_meter", "value": "imported",
                                 "data": 12_345.0, "at": at(now - 7_000), "quality": "good"}
                            ));
                        }
                        if ws.send(Message::text(state.to_string())).await.is_err() { return }
                    }
                }
                r = rx.recv() => {
                    // The senders are dropped when the core goes down.
                    let Some(r) = r else { return };
                    let changed = json!({"type": "changed", "topic": "values:all", "data": [r]});
                    if ws.send(Message::text(changed.to_string())).await.is_err() { return }
                }
            }
        }
    }
}

fn start(dir: &Path, fake: &Fake) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "influxdb");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: [
            "--core-http",
            &fake.core,
            "--batch-wait-ms",
            "200",
            "--retry-ms",
            "300",
        ]
        .map(str::to_owned)
        .to_vec(),
    };
    (endpoint, tokio::spawn(homesm_influx::run(args)))
}

fn temp() -> PathBuf {
    let d = std::env::temp_dir().join(format!("homesm-influx-e2e-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn form(fake: &Fake, token: &str) -> Value {
    json!({"name": "Influx at home", "url": fake.influx, "version": "v2", "org": "home", "bucket": "homesm",
           "secret": INFLUX_TOKEN, "homesm_token": token, "capabilities": "temperature_measurement, onoff", "statistics": true})
}

#[tokio::test(flavor = "current_thread")]
async fn an_export_writes_readings_as_they_happen_and_waits_for_the_database() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let mut core = Core::begin(&endpoint).await;

    // The form says what it needs; a missing bucket is asked for again.
    let s = core.ok("setup.start", json!({"flow": "influxdb"})).await;
    assert_eq!(s["step"]["form"]["properties"]["secret"]["format"], "password");
    let mut no_bucket = form(&fake, HOMESM_TOKEN);
    no_bucket["bucket"] = json!("");
    let again = core
        .ok("setup.step", json!({"flow_id": s["flow_id"], "input": no_bucket}))
        .await;
    assert_eq!(again["step"]["kind"], "form", "{again}");
    let done = core
        .ok(
            "setup.step",
            json!({"flow_id": s["flow_id"], "input": form(&fake, HOMESM_TOKEN)}),
        )
        .await;
    assert_eq!(done["step"]["kind"], "done", "{done}");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let ex = added["added"][0]["device"].as_str().unwrap().to_owned();
    assert_eq!(added["added"][0]["kind"], "data_export", "{added}");
    assert!(!added.to_string().contains(INFLUX_TOKEN));

    // The current values first, with the device's name, its room and the unit.
    let lines = fake.written("value=21.5").await;
    let hall = lines.iter().find(|l| l.contains("value=21.5")).unwrap();
    assert!(
        hall.starts_with("homesm,device=d_hall,name=Hall\\ climate,part=main,capability=temperature_measurement,value_id=temperature,room=Living\\ room,unit=celsius value=21.5 "),
        "{hall}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("device=d_lamp") && l.contains(" state=true ")),
        "{lines:#?}"
    );
    core.state(&ex, "writing").await;

    // A change as it happens.
    fake.change(json!({"device": "d_hall", "part": "main", "capability": "temperature_measurement", "value": "temperature",
                       "data": 22.0, "at": at(now_ms()), "quality": "good"}));
    fake.written("value=22 ").await;

    // The database is down: the export waits, the health says why; then it writes what waited.
    fake.state.lock().unwrap().down = true;
    fake.change(json!({"device": "d_hall", "part": "main", "capability": "temperature_measurement", "value": "temperature",
                       "data": 22.75, "at": at(now_ms()), "quality": "good"}));
    core.state(&ex, "waiting").await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"].as_str().is_some_and(|d| d.contains("503"))
        })
        .await;
    assert!(
        h["detail"].as_str().unwrap().contains("the database is starting"),
        "{h}"
    );
    fake.state.lock().unwrap().down = false;
    fake.written("value=22.75").await;
    core.state(&ex, "writing").await;

    // A capability it does not send stays out.
    fake.change(
        json!({"device": "d_hall", "part": "main", "capability": "humidity_measurement", "value": "humidity",
                       "data": 45.0, "at": at(now_ms()), "quality": "good"}),
    );
    fake.change(json!({"device": "d_hall", "part": "main", "capability": "temperature_measurement", "value": "temperature",
                       "data": 23.5, "at": at(now_ms()), "quality": "good"}));
    let lines = fake.written("value=23.5").await;
    assert!(!lines.iter().any(|l| l.contains("humidity")), "{lines:#?}");

    // The secrets stay in the module's data folder.
    let kept = std::fs::read_to_string(dir.join("data/exports.json")).unwrap();
    assert!(kept.contains(INFLUX_TOKEN) && kept.contains(HOMESM_TOKEN));
    core.ok("device.remove", json!({"device": ex})).await;
    assert!(
        !std::fs::read_to_string(dir.join("data/exports.json"))
            .unwrap()
            .contains(INFLUX_TOKEN)
    );
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_stopped_export_catches_up_from_the_history_with_its_hours() {
    let fake = Fake::start().await;
    let dir = temp();
    // An export that has written up to two hours ago and its statistics up to four hours ago.
    let now = now_ms();
    let hour = now - now.rem_euclid(HOUR);
    std::fs::create_dir_all(dir.join("data")).unwrap();
    let export = json!({"format": 1, "exports": [{
        "id": "ex_abc123", "url": fake.influx, "version": "v2", "org": "home", "bucket": "homesm",
        "secret": INFLUX_TOKEN, "token": HOMESM_TOKEN, "statistics": true
    }]});
    std::fs::write(dir.join("data/exports.json"), export.to_string()).unwrap();
    let state = json!({"ex_abc123": {"written_to": now - 2 * HOUR, "hourly_to": hour - 4 * HOUR}});
    std::fs::write(dir.join("data/state.json"), state.to_string()).unwrap();
    let (endpoint, module) = start(&dir, &fake);
    let mut core = Core::begin(&endpoint).await;

    // The readings it missed, every ten minutes for two hours, from the history.
    let lines = fake.written("value=19.25").await;
    let _ = lines;
    let mut missed = 0;
    for _ in 0..100 {
        missed = fake.lines().iter().filter(|l| l.contains("value=19.25")).count();
        if missed >= 12 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!((12..=13).contains(&missed), "{missed}");
    let asked: Vec<String> = fake
        .state
        .lock()
        .unwrap()
        .seen
        .iter()
        .filter(|r| r.path.contains("resolution=raw"))
        .map(|r| r.path.clone())
        .collect();
    assert!(
        asked
            .iter()
            .all(|p| p.contains("device=d_hall") || p.contains("device=d_lamp")),
        "{asked:#?}"
    );

    // The four hours' statistics, one line each, at each hour's start.
    let lines = fake.written("homesm_hourly").await;
    let mut hours: Vec<String> = Vec::new();
    for _ in 0..100 {
        hours = fake
            .lines()
            .into_iter()
            .filter(|l| l.starts_with("homesm_hourly,"))
            .collect();
        if hours.len() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = lines;
    assert_eq!(hours.len(), 4, "{hours:#?}");
    assert!(hours[0].contains(" mean=21,min=20,max=22.5 "), "{}", hours[0]);
    assert!(
        hours.iter().any(|l| l.ends_with(&format!(" {}", hour - HOUR))),
        "{hours:#?}"
    );
    // It began before the core connected: its state is in the snapshot.
    let mut state = Value::Null;
    for _ in 0..100 {
        let snap = core.ok("values.snapshot", json!({})).await;
        state = snap["readings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["device"] == "ex_abc123" && r["value"] == "state")
            .map(|r| r["data"].clone())
            .unwrap_or(Value::Null);
        if state == "writing" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state, "writing");
    // How far it wrote is kept for the next start.
    let mut kept = Value::Null;
    for _ in 0..100 {
        kept = serde_json::from_str(&std::fs::read_to_string(dir.join("data/state.json")).unwrap()).unwrap();
        if kept["ex_abc123"]["hourly_to"] == json!(hour)
            && kept["ex_abc123"]["written_to"].as_i64().unwrap() >= now
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(kept["ex_abc123"]["hourly_to"], json!(hour), "{kept}");
    assert!(kept["ex_abc123"]["written_to"].as_i64().unwrap() >= now, "{kept}");
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A gap's energy is spread back over hours already written, up to 7
/// days, whether or not its hours are marked `spread` (an online plug's
/// quiet hours are not). After the module starts, what it wrote before is
/// not known: a total's hours are read from the week before the job's
/// first hour, in one read, and written over, though none has a flag, each
/// hour written before with the name its device had then (the meter was
/// "Meter" until two hours ago). A measurement's hours are read once.
#[tokio::test(flavor = "current_thread")]
async fn a_total_s_first_hours_after_a_start_write_the_week_before_them_again() {
    let fake = Fake::start().await;
    let now = now_ms();
    let hour = now - now.rem_euclid(HOUR);
    fake.state.lock().unwrap().meter = true;
    let dir = temp();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    let export = json!({"format": 1, "exports": [{
        "id": "ex_abc123", "url": fake.influx, "version": "v2", "org": "home", "bucket": "homesm",
        "secret": INFLUX_TOKEN, "token": HOMESM_TOKEN, "statistics": true
    }]});
    std::fs::write(dir.join("data/exports.json"), export.to_string()).unwrap();
    // Its hours were written up to two hours ago.
    let state = json!({"ex_abc123": {"written_to": now - 1_000, "hourly_to": hour - 2 * HOUR}});
    std::fs::write(dir.join("data/state.json"), state.to_string()).unwrap();
    let names = json!({"ex_abc123": {"d_meter": [
        {"from": i64::MIN, "name": "Meter"}, {"from": hour - 2 * HOUR, "name": "Mains"}
    ]}});
    std::fs::write(dir.join("data/names.json"), names.to_string()).unwrap();
    let (endpoint, module) = start(&dir, &fake);
    let mut core = Core::begin(&endpoint).await;
    let meter_hour = |t: i64| {
        let name = if t < hour - 2 * HOUR { "Meter" } else { "Mains" };
        format!(
            "homesm_hourly,device=d_meter,name={name},part=main,capability=energy_meter,value_id=imported,unit=watt_hour sum=10 {t}"
        )
    };
    // The two hours, and the week before them again.
    let week = hour - 2 * HOUR - 7 * 24 * HOUR;
    for t in [hour - HOUR, hour - 2 * HOUR, hour - 3 * HOUR, week] {
        let mut lines = Vec::new();
        for _ in 0..100 {
            lines = fake.lines();
            if lines.contains(&meter_hour(t)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(lines.contains(&meter_hour(t)), "{t}: {lines:#?}");
    }
    let asked: Vec<String> = fake
        .state
        .lock()
        .unwrap()
        .seen
        .iter()
        .filter(|r| r.path.contains("resolution=1h") && r.path.contains("device=d_meter"))
        .map(|r| r.path.clone())
        .collect();
    assert_eq!(asked.len(), 1, "{asked:#?}");
    assert!(
        asked[0].contains(&format!("from={}", at(week).replace(':', "%3A"))),
        "{asked:#?}"
    );
    // The temperature has no gap: its hours are read once.
    let temperature = fake
        .state
        .lock()
        .unwrap()
        .seen
        .iter()
        .filter(|r| r.path.contains("resolution=1h") && r.path.contains("device=d_hall"))
        .count();
    assert_eq!(temperature, 1);
    assert!(
        !fake.lines().iter().any(|l| l.contains("name=Mains")
            && l.starts_with("homesm_hourly,device=d_meter")
            && l.ends_with(&format!(" {}", hour - 3 * HOUR))),
        "{:#?}",
        fake.lines()
    );
    // The names it wrote with are kept: the meter's two, and the others'.
    let mut kept = Value::Null;
    for _ in 0..100 {
        kept = serde_json::from_str(&std::fs::read_to_string(dir.join("data/names.json")).unwrap()).unwrap();
        if kept["ex_abc123"]["d_hall"].is_array() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        kept["ex_abc123"]["d_meter"], names["ex_abc123"]["d_meter"],
        "{kept}"
    );
    assert_eq!(
        kept["ex_abc123"]["d_hall"],
        json!([{"from": i64::MIN, "name": "Hall climate", "room": "Living room"}]),
        "{kept}"
    );
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_lost_connection_to_the_home_shows_in_the_health_until_it_is_back() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let mut core = Core::begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "influxdb"})).await;
    let done = core
        .ok(
            "setup.step",
            json!({"flow_id": s["flow_id"], "input": form(&fake, HOMESM_TOKEN)}),
        )
        .await;
    assert_eq!(done["step"]["kind"], "done", "{done}");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let ex = added["added"][0]["device"].as_str().unwrap().to_owned();
    fake.written("value=21.5").await;
    core.state(&ex, "writing").await;

    // The home's API goes away: its event connection closes and it answers 503.
    {
        let mut st = fake.state.lock().unwrap();
        st.core_down = true;
        st.live.clear();
    }
    core.state(&ex, "waiting").await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"].as_str().is_some_and(|d| d.contains("503"))
        })
        .await;
    assert!(h["detail"].as_str().unwrap().contains("HomeSM's API"), "{h}");
    // What came before the problem is not what clears it.
    core.unread.clear();

    // It comes back: the export connects again and its problem is gone.
    fake.state.lock().unwrap().core_down = false;
    core.wait("health.changed", |p| p.get("detail").is_none_or(Value::is_null))
        .await;
    fake.change(json!({"device": "d_hall", "part": "main", "capability": "temperature_measurement", "value": "temperature",
                       "data": 24.25, "at": at(now_ms()), "quality": "good"}));
    fake.written("value=24.25").await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_token_shows_on_the_device_and_in_the_health() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let mut core = Core::begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "influxdb"})).await;
    let done = core
        .ok(
            "setup.step",
            json!({"flow_id": s["flow_id"], "input": form(&fake, "t_notatoken")}),
        )
        .await;
    assert_eq!(done["step"]["kind"], "done", "{done}");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let ex = added["added"][0]["device"].as_str().unwrap().to_owned();
    core.state(&ex, "refused").await;
    core.wait("health.changed", |p| {
        p["detail"]
            .as_str()
            .is_some_and(|d| d.contains("refused the export's token"))
    })
    .await;
    assert!(fake.lines().is_empty());
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a real InfluxDB holds, counted with its own query language.
async fn count_in(version: &str, url: &str, secret: &str, db: &str, measurement: &str, field: &str) -> u64 {
    use homesm_modkit::https::{Client, Request, encode_component};
    let client = Client::new(Vec::new());
    let req = match version {
        "v1" => {
            let q = format!("SELECT count(\"{field}\") FROM \"{measurement}\" WHERE \"device\" = 'd_hall'");
            let user = std::env::var("HOMESM_REAL_INFLUX_V1_USER").unwrap_or_default();
            let basic = base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("{user}:{secret}"),
            );
            Request::get(format!("{url}/query?db={db}&q={}", encode_component(&q)), 1 << 20)
                .header("authorization", format!("Basic {basic}"))
        }
        "v2" => {
            let flux = format!(
                "from(bucket: \"{db}\") |> range(start: -1d) |> filter(fn: (r) => r._measurement == \"{measurement}\" and r._field == \"{field}\" and r.device == \"d_hall\") |> count()"
            );
            Request::post(format!("{url}/api/v2/query?org=home"), 1 << 20)
                .header("authorization", format!("Token {secret}"))
                .body("application/vnd.flux", flux.into_bytes())
                .accept("application/csv")
        }
        _ => {
            let q = format!("SELECT count(\"{field}\") AS n FROM \"{measurement}\" WHERE device = 'd_hall'");
            Request::get(
                format!(
                    "{url}/api/v3/query_sql?db={db}&format=json&q={}",
                    encode_component(&q)
                ),
                1 << 20,
            )
            .header("authorization", format!("Bearer {secret}"))
        }
    };
    let Ok(r) = client.send(&req).await else { return 0 };
    let text = String::from_utf8_lossy(&r.body).to_string();
    match version {
        "v1" => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["results"][0]["series"][0]["values"][0][1].as_u64()),
        "v2" => {
            // Annotated CSV: a header row naming `_value`, then a row a table.
            let mut lines = text.lines().filter(|l| !l.trim().is_empty());
            let head: Vec<&str> = lines.next().unwrap_or("").split(',').collect();
            let col = head.iter().position(|h| h.trim() == "_value");
            col.map(|c| {
                lines
                    .filter_map(|l| l.split(',').nth(c)?.trim().parse::<u64>().ok())
                    .sum()
            })
        }
        _ => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v[0]["n"].as_u64()),
    }
    .unwrap_or(0)
}

/// A database for InfluxDB 1, a bucket in the organisation for InfluxDB 2;
/// InfluxDB 3 makes one when it is first written to.
async fn make_database(version: &str, url: &str, secret: &str, org: &str, db: &str) {
    use homesm_modkit::https::{Client, Request, encode_component};
    let client = Client::new(Vec::new());
    match version {
        "v1" => {
            let user = std::env::var("HOMESM_REAL_INFLUX_V1_USER").unwrap_or_default();
            let basic = base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("{user}:{secret}"),
            );
            let q = format!("CREATE DATABASE \"{db}\"");
            let r = client
                .send(
                    &Request::post(format!("{url}/query?q={}", encode_component(&q)), 1 << 16)
                        .header("authorization", format!("Basic {basic}")),
                )
                .await
                .unwrap();
            assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        }
        "v2" => {
            let auth = format!("Token {secret}");
            let r = client
                .send(
                    &Request::get(
                        format!("{url}/api/v2/orgs?org={}", encode_component(org)),
                        1 << 16,
                    )
                    .header("authorization", auth.clone()),
                )
                .await
                .unwrap();
            let id = r.json().unwrap()["orgs"][0]["id"].as_str().unwrap().to_owned();
            let r = client
                .send(
                    &Request::post(format!("{url}/api/v2/buckets"), 1 << 16)
                        .header("authorization", auth)
                        .json(&json!({"orgID": id, "name": db, "retentionRules": []})),
                )
                .await
                .unwrap();
            assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
        }
        _ => {}
    }
}

/// The export against the real InfluxDB 1, 2 and 3 whose addresses are set
/// (`HOMESM_REAL_INFLUX_V1_URL` with `_USER` and `_PASSWORD`, `_V2_URL`
/// with `_TOKEN`, `_ORG` and `_BUCKET`, `_V3_URL` with `_TOKEN`): an export
/// that was stopped catches up two hours of readings and four hours'
/// statistics from the history, and writes the current values, all of
/// which the database then holds.
#[tokio::test(flavor = "current_thread")]
#[ignore = "real InfluxDB servers, at the addresses HOMESM_REAL_INFLUX_* give"]
async fn the_real_influxdb_versions_take_the_lines() {
    let env = |k: &str| {
        std::env::var(format!("HOMESM_REAL_INFLUX_{k}"))
            .ok()
            .filter(|v| !v.is_empty())
    };
    let mut tried = 0;
    for version in ["v1", "v2", "v3"] {
        let tag = version.to_uppercase();
        let Some(url) = env(&format!("{tag}_URL")) else {
            eprintln!("{version}: no address, skipped");
            continue;
        };
        // A database (a bucket) of this run's own, so that what it holds is this run's.
        let db = format!("homesm_{}", homesm_base::ids::random(6));
        let (target, secret) = match version {
            "v1" => (
                json!({"version": "v1", "database": db, "user": env("V1_USER").unwrap_or_default()}),
                env("V1_PASSWORD").unwrap_or_default(),
            ),
            "v2" => (
                json!({"version": "v2", "org": env("V2_ORG").unwrap_or("home".into()), "bucket": db}),
                env("V2_TOKEN").unwrap_or_default(),
            ),
            _ => (
                json!({"version": "v3", "database": db}),
                env("V3_TOKEN").unwrap_or_default(),
            ),
        };
        make_database(
            version,
            &url,
            &secret,
            &env("V2_ORG").unwrap_or("home".into()),
            &db,
        )
        .await;
        tried += 1;
        let fake = Fake::start().await;
        let dir = temp();
        let now = now_ms();
        let hour = now - now.rem_euclid(HOUR);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let mut export = json!({"id": "ex_real01", "url": url, "secret": secret, "token": HOMESM_TOKEN, "statistics": true});
        for (k, v) in target.as_object().unwrap() {
            export[k] = v.clone();
        }
        std::fs::write(
            dir.join("data/exports.json"),
            json!({"format": 1, "exports": [export]}).to_string(),
        )
        .unwrap();
        let state = json!({"ex_real01": {"written_to": now - 2 * HOUR, "hourly_to": hour - 4 * HOUR}});
        std::fs::write(dir.join("data/state.json"), state.to_string()).unwrap();
        let (endpoint, module) = start(&dir, &fake);
        let mut core = Core::begin(&endpoint).await;
        let (mut readings, mut hours) = (0, 0);
        for _ in 0..60 {
            readings = count_in(version, &url, &secret, &db, "homesm", "value").await;
            hours = count_in(version, &url, &secret, &db, "homesm_hourly", "mean").await;
            if readings >= 13 && hours >= 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let snap = core.ok("values.snapshot", json!({})).await;
        let state = snap["readings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["device"] == "ex_real01" && r["value"] == "state")
            .map(|r| r["data"].clone())
            .unwrap_or(Value::Null);
        let health = core.ok("health", json!({})).await;
        eprintln!(
            "{version}: the database holds {readings} readings of the hall's temperature and {hours} hours' statistics; the export is {state}; health {}",
            health["state"]
        );
        assert!(readings >= 13, "{version}: {readings} readings; health {health}");
        assert_eq!(hours, 4, "{version}: {hours} hours; health {health}");
        core.ok("shutdown", json!({})).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
        let _ = std::fs::remove_dir_all(&dir);
    }
    if tried == 0 {
        eprintln!("no real InfluxDB given: skipped");
    }
}
