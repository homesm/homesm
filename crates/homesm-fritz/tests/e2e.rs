//! The FRITZ!Box module end to end, against a fake FRITZ!Box on a local
//! port that answers TR-064 (its description, SOAP actions signed with HTTP
//! digest authentication, the host list) and AHA-HTTP (the PBKDF2 sign-in,
//! the device list, its commands) as AVM's descriptions give them, with
//! Home Assistant's recorded answers (`tests/fixtures/README.md`). This test
//! is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use md5::{Digest, Md5};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const DESC: &str = include_str!("fixtures/tr64desc.xml");
const DEVICES: &str = include_str!("fixtures/devicelist.xml");
const USER: &str = "homesm";
/// AVM's example password, whose response to the fake's challenge is the
/// one AVM publishes.
const PASSWORD: &str = "1example!";
const CHALLENGE: &str = "2$10000$5A1711$2000$5A1722";
const RESPONSE: &str = "5A1722$1798a1672bca7c6463d6b245f82b53703b0f50813401b03e4045a5861e689adb";
const SID: &str = "9b8e2a9ab5e3e1a7";
const REALM: &str = "F!Box SOAP-Auth";
const BOX: &str = "fritz_box_1ced6f123411";
const PLUG: &str = "fritz_dect_087610114116";
const VALVE: &str = "fritz_dect_099950335548";
const REMOTE: &str = "fritz_dect_130960007307";
const BLIND: &str = "fritz_dect_142760503450_1";
const PRINTER: &str = "fritz_host_aabbcc001122";

// ------------------------------------------------------------ the fake box

struct Fritz {
    /// Answers nothing: switched off.
    down: bool,
    uptime: u64,
    guest: bool,
    plug_on: bool,
    tsoll: u32,
    blind: u32,
    press: i64,
    printer_active: bool,
    nonce: u32,
    /// What it was asked: `SOAPAction`s and AHA commands.
    asked: Vec<String>,
}

impl Fritz {
    fn devices(&self) -> String {
        DEVICES
            .replacen(
                "<switch><state>1</state>",
                &format!("<switch><state>{}</state>", u8::from(self.plug_on)),
                1,
            )
            .replacen(
                "<power>1673</power>",
                &format!("<power>{}</power>", if self.plug_on { 1673 } else { 0 }),
                1,
            )
            .replacen("<tsoll>44</tsoll>", &format!("<tsoll>{}</tsoll>", self.tsoll), 1)
            .replacen(
                "<levelpercentage>25</levelpercentage>",
                &format!("<levelpercentage>{}</levelpercentage>", self.blind),
                1,
            )
            .replacen(
                "<lastpressedtimestamp>1608557681</lastpressedtimestamp>",
                &format!("<lastpressedtimestamp>{}</lastpressedtimestamp>", self.press),
                1,
            )
    }

    fn hosts(&self) -> String {
        include_str!("fixtures/hostlist.xml").replacen(
            "<Active>1</Active><HostName>printer</HostName>",
            &format!(
                "<Active>{}</Active><HostName>printer</HostName>",
                u8::from(self.printer_active)
            ),
            1,
        )
    }
}

fn md5_hex(s: &str) -> String {
    Md5::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether an `Authorization` header answers the fake's challenge with
/// the right password.
fn authorised(h: &str, nonce: &str, method: &str) -> bool {
    let field = |k: &str| {
        h.trim_start_matches("Digest ")
            .split(", ")
            .find_map(|p| p.trim().strip_prefix(&format!("{k}=")))
            .map(|v| v.trim_matches('"').to_owned())
            .unwrap_or_default()
    };
    if field("nonce") != nonce || field("username") != USER {
        return false;
    }
    let ha1 = md5_hex(&format!("{USER}:{REALM}:{PASSWORD}"));
    let ha2 = md5_hex(&format!("{method}:{}", field("uri")));
    let want = md5_hex(&format!(
        "{ha1}:{nonce}:{}:{}:auth:{ha2}",
        field("nc"),
        field("cnonce")
    ));
    field("response") == want
}

struct Asked {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Asked {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn read_request(s: &mut TcpStream) -> Option<Asked> {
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
    let first = lines.next()?;
    let mut words = first.split_whitespace();
    let method = words.next()?.to_owned();
    let path = words.next()?.to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            Some((k.trim().to_owned(), v.trim().to_owned()))
        })
        .collect();
    let len: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).await.ok()?;
    Some(Asked {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    })
}

fn soap(service: &str, action: &str, args: &[(&str, String)]) -> String {
    let inner: String = args.iter().map(|(k, v)| format!("<{k}>{v}</{k}>")).collect();
    format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
         <u:{action}Response xmlns:u=\"{service}\">{inner}</u:{action}Response></s:Body></s:Envelope>"
    )
}

fn query<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    path.split_once('?')?
        .1
        .split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
}

/// The answer to one request: its status, extra headers and body.
fn answer(f: &mut Fritz, r: &Asked) -> (&'static str, String, String) {
    let ok = |b: String| ("200 OK", String::new(), b);
    let path = r.path.as_str();
    if path == "/tr64desc.xml" {
        return ok(DESC.to_owned());
    }
    if let Some(control) = path.strip_prefix("/upnp/control/") {
        let nonce = format!("{:08X}", f.nonce);
        let signed = r
            .header("authorization")
            .is_some_and(|h| authorised(h, &nonce, &r.method));
        if !signed {
            let challenge = format!(
                "WWW-Authenticate: Digest realm=\"{REALM}\", nonce=\"{nonce}\", algorithm=MD5, qop=\"auth\"\r\n"
            );
            return ("401 Unauthorized", challenge, String::new());
        }
        let action = r
            .header("soapaction")
            .unwrap_or_default()
            .trim_matches('"')
            .to_owned();
        f.asked.push(action.clone());
        let (service, name) = action.split_once('#').unwrap_or_default();
        return match (control, name) {
            ("deviceinfo", "GetInfo") => ok(soap(
                service,
                name,
                &[
                    ("NewManufacturerName", "AVM".into()),
                    ("NewModelName", "FRITZ!Box 7530 AX".into()),
                    ("NewSerialNumber", "1CED6F123411".into()),
                    ("NewSoftwareVersion", "256.07.29".into()),
                    ("NewUpTime", f.uptime.to_string()),
                ],
            )),
            ("wancommonifconfig1", "GetCommonLinkProperties") => ok(soap(
                service,
                name,
                &[
                    ("NewWANAccessType", "DSL".into()),
                    ("NewLayer1UpstreamMaxBitRate", "51805000".into()),
                    ("NewLayer1DownstreamMaxBitRate", "318557000".into()),
                    ("NewPhysicalLinkStatus", "Up".into()),
                ],
            )),
            ("wlanconfig3", "GetInfo") => ok(soap(
                service,
                name,
                &[("NewEnable", u8::from(f.guest).to_string()), ("NewSSID", "GuestWifi".into())],
            )),
            ("wlanconfig3", "SetEnable") => {
                f.guest = r.body.contains("<NewEnable>1</NewEnable>");
                ok(soap(service, name, &[]))
            }
            ("hosts", "X_AVM-DE_GetHostListPath") => ok(soap(
                service,
                name,
                &[("NewX_AVM-DE_HostListPath", "/devicehostlist.lua?sid=f4ad2c5e".into())],
            )),
            ("deviceconfig", "Reboot") => {
                f.uptime = 3;
                ok(soap(service, name, &[]))
            }
            _ => (
                "500 Internal Server Error",
                String::new(),
                "<s:Envelope xmlns:s=\"x\"><s:Body><s:Fault><detail><UPnPError><errorCode>401</errorCode><errorDescription>Invalid Action</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>".into(),
            ),
        };
    }
    if path.starts_with("/devicehostlist.lua") {
        return ok(f.hosts());
    }
    if path == "/login_sid.lua?version=2" {
        let sid = if r.method == "POST"
            && r.body
                .contains(&format!("response={}", RESPONSE.replace('$', "%24")))
        {
            SID
        } else {
            "0000000000000000"
        };
        let rights = if sid == SID {
            "<Rights><Name>Dial</Name><Access>2</Access><Name>HomeAuto</Name><Access>2</Access><Name>BoxAdmin</Name><Access>2</Access></Rights>"
        } else {
            "<Rights></Rights>"
        };
        return ok(format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><SessionInfo><SID>{sid}</SID><Challenge>{CHALLENGE}</Challenge><BlockTime>0</BlockTime>{rights}<Users><User last=\"1\">{USER}</User></Users></SessionInfo>"
        ));
    }
    if path.starts_with("/webservices/homeautoswitch.lua") {
        if query(path, "sid") != Some(SID) {
            return ("403 Forbidden", String::new(), String::new());
        }
        let cmd = query(path, "switchcmd").unwrap_or_default().to_owned();
        let ain = query(path, "ain").unwrap_or_default().replace("%20", " ");
        if cmd != "getdevicelistinfos" {
            f.asked.push(format!("{cmd} {ain}"));
        }
        let param = |k: &str| query(path, k).and_then(|v| v.parse::<u32>().ok());
        return match cmd.as_str() {
            "getdevicelistinfos" => ok(f.devices()),
            "setswitchon" => {
                f.plug_on = true;
                ok("1\n".into())
            }
            "setswitchoff" => {
                f.plug_on = false;
                ok("0\n".into())
            }
            "sethkrtsoll" => {
                f.tsoll = param("param").unwrap_or(0);
                ok(String::new())
            }
            "setblind" => {
                f.blind = if query(path, "target") == Some("close") {
                    100
                } else {
                    0
                };
                ok(String::new())
            }
            "setlevelpercentage" => {
                f.blind = param("level").unwrap_or(0);
                ok(String::new())
            }
            _ => ("400 Bad Request", String::new(), String::new()),
        };
    }
    ("404 Not Found", String::new(), String::new())
}

async fn serve(mut s: TcpStream, fritz: Arc<Mutex<Fritz>>) {
    let Some(r) = read_request(&mut s).await else {
        return;
    };
    let (status, extra, body) = {
        let mut f = fritz.lock().unwrap();
        if f.down {
            return;
        }
        answer(&mut f, &r)
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/xml; charset=\"utf-8\"\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes()).await;
    let _ = s.write_all(body.as_bytes()).await;
    let _ = s.shutdown().await;
}

async fn fake(fritz: Arc<Mutex<Fritz>>) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(serve(s, fritz.clone()));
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

    /// Waits for a value of a device to be `data` in the module's snapshot
    /// (readings arrive batched: one notification carries several).
    async fn value(&mut self, device: &str, part: &str, value: &str, data: Value) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let values = self.ok("values.snapshot", json!({})).await;
            if reading(&values, device, part, value).is_some_and(|r| r["data"] == data) {
                return;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("{device} {part} {value} is not {data}: {values:#}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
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

    /// The `add` conversation by address; returns the step it ends with.
    async fn add(&mut self, input: Value) -> Value {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        let flow = s["flow_id"].clone();
        let pick = self.moved(&flow).await;
        assert_eq!(pick["kind"], "choice", "{pick}");
        let form = self.step(&flow, json!({"choice": "address"})).await;
        assert_eq!(form["kind"], "form", "{form}");
        let s = self.step(&flow, input).await;
        assert_eq!(s["kind"], "progress", "{s}");
        self.moved(&flow).await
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
                "args": args, "deadline_ms": 8000, "cause": {"by": "person", "id": "p_owner"}}),
        )
        .await;
        self.wait("operation.updated", |p| p["op"] == op).await
    }
}

fn reading<'a>(params: &'a Value, device: &str, part: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .rfind(|r| r["device"] == device && r["part"] == part && r["value"] == value)
}

fn start(dir: &Path, port: u16) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "fritz");
    let rest = [
        "--discovery-ms",
        "0",
        "--tr-interval-ms",
        "400",
        "--aha-interval-ms",
        "300",
        "--away-ms",
        "1500",
        "--tr064-port",
        &port.to_string(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    (endpoint, tokio::spawn(homesm_fritz::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "fritz");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-fritz-e2e-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_a_fritz_box_and_uses_it() {
    let fritz = Arc::new(Mutex::new(Fritz {
        down: false,
        uptime: 2_518_179,
        guest: true,
        plug_on: true,
        tsoll: 44,
        blind: 25,
        press: 1_608_557_681,
        printer_active: true,
        nonce: 1,
        asked: Vec::new(),
    }));
    let (port, box_task) = fake(fritz.clone()).await;
    let dir = temp();
    let (endpoint, module) = start(&dir, port);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);
    let address = format!("127.0.0.1:{port}");

    // ------------------------------------------------ a wrong password
    let s = core
        .add(json!({"address": address, "user": USER, "password": "wrong"}))
        .await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("refused the user name or password"),
        "{s}"
    );

    // ------------------------------------------------ added
    let s = core
        .add(json!({"address": address, "user": USER, "password": PASSWORD}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added FRITZ!Box 7530 AX");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("FRITZ!SmartHome devices are read every 10 seconds"),
        "{s}"
    );
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == BOX)
        .await;
    let dev = &added["added"][0];
    assert_eq!(dev["kind"], "router");
    assert_eq!(dev["maker"], "AVM");
    let parts: Vec<&str> = dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["main", "guest_wifi"]);
    core.value(BOX, "main", "state", json!("up")).await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, BOX, "main", "download_rate").unwrap()["data"],
        318_557_000.0
    );
    assert_eq!(
        reading(&values, BOX, "main", "upload_rate").unwrap()["data"],
        51_805_000.0
    );
    assert!(reading(&values, BOX, "main", "since").is_some());
    assert_eq!(reading(&values, BOX, "guest_wifi", "on").unwrap()["data"], true);
    // UPnP's router view gives the traffic and the external address.
    assert!(reading(&values, BOX, "main", "received").is_none());

    // ------------------------------------------------ the smart home
    let plug = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == PLUG)
        .await;
    assert_eq!(plug["added"][0]["kind"], "plug");
    assert_eq!(plug["added"][0]["via"], BOX);
    core.value(PLUG, "main", "power", json!(1.673)).await;
    core.value(PLUG, "main", "imported", json!(5182.0)).await;
    core.value(VALVE, "main", "setpoint", json!(22.0)).await;
    core.value(BLIND, "main", "position", json!(75.0)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(reading(&values, PLUG, "main", "on").unwrap()["data"], true);
    assert_eq!(
        reading(&values, REMOTE, "main", "humidity").unwrap()["data"],
        43.0
    );
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let away = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == "fritz_dect_116570240192")
        .unwrap()
        .clone();
    assert_eq!(away["availability"], "offline", "a device not present");

    // ------------------------------------------------ the guest Wi-Fi
    let op = core
        .command("op_g", BOX, "guest_wifi", "onoff", "turn_off", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(!fritz.lock().unwrap().guest);

    // ------------------------------------------------ a plug, a valve, a blind
    let op = core
        .command("op_p", PLUG, "main", "onoff", "turn_off", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The FRITZ!Box reported it off.");
    core.value(PLUG, "main", "power", json!(0.0)).await;
    let op = core
        .command(
            "op_v",
            VALVE,
            "main",
            "thermostat",
            "set_setpoint",
            json!({"setpoint": 21.5}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(fritz.lock().unwrap().tsoll, 43);
    let op = core
        .command(
            "op_m",
            VALVE,
            "main",
            "thermostat",
            "set_mode",
            json!({"mode": "off"}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(fritz.lock().unwrap().tsoll, 253);
    let op = core
        .command(
            "op_b",
            BLIND,
            "main",
            "window_covering",
            "set_position",
            json!({"position": 40}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(fritz.lock().unwrap().blind, 60);
    let e = core
        .call(
            "command",
            json!({"op": "op_x", "device": PLUG, "part": "main", "capability": "level",
                "command": "set_level", "args": {"level": 3}, "deadline_ms": 5000,
                "cause": {"by": "person", "id": "p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    {
        let asked = &fritz.lock().unwrap().asked;
        assert!(
            asked.contains(&"setswitchoff 08761 0114116".to_owned()),
            "{asked:?}"
        );
        assert!(
            asked.contains(&"sethkrtsoll 09995 0335548".to_owned()),
            "{asked:?}"
        );
    }

    // ------------------------------------------------ a button pressed
    fritz.lock().unwrap().press = 1_608_557_900;
    let ev = core.wait("events", |p| p["events"][0]["device"] == REMOTE).await;
    assert_eq!(ev["events"][0]["part"], "button_1");
    assert_eq!(ev["events"][0]["event"], "pressed");

    // ------------------------------------------------ a host followed
    let s = core.ok("setup.start", json!({"flow": "follow"})).await;
    let flow = s["flow_id"].clone();
    assert_eq!(s["step"]["kind"], "progress", "{s}");
    let pick = core.moved(&flow).await;
    assert_eq!(pick["kind"], "choice", "{pick}");
    let titles: Vec<&str> = pick["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        ["printer", "server", "Enter a MAC address"],
        "the box itself is left out"
    );
    let done = core.step(&flow, json!({"choice": "aabbcc001122"})).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(done["title"], "Following printer");
    let host = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == PRINTER)
        .await;
    assert_eq!(host["added"][0]["kind"], "phone");
    core.value(PRINTER, "main", "present", json!(true)).await;
    fritz.lock().unwrap().printer_active = false;
    core.value(PRINTER, "main", "present", json!(false)).await;
    fritz.lock().unwrap().printer_active = true;
    core.value(PRINTER, "main", "present", json!(true)).await;

    // ------------------------------------------------ a restart
    let op = core
        .command("op_r", BOX, "main", "restart", "restart", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The FRITZ!Box started again.");

    // ------------------------------------------------ switched off and on again
    fritz.lock().unwrap().down = true;
    core.wait("inventory.changed", |p| {
        p["updated"].as_array().is_some_and(|u| {
            u.iter()
                .any(|d| d["device"] == BOX && d["availability"] == "offline")
        })
    })
    .await;
    fritz.lock().unwrap().down = false;
    core.wait("inventory.changed", |p| {
        p["updated"].as_array().is_some_and(|u| {
            u.iter()
                .any(|d| d["device"] == BOX && d["availability"] == "online")
        })
    })
    .await;

    // ------------------------------------------------ kept for the next start
    let stored = std::fs::read_to_string(dir.join("data").join("boxes.json")).unwrap();
    assert!(stored.contains("aabbcc001122") && stored.contains("08761 0114116"));

    // ------------------------------------------------ removed
    core.ok("device.remove", json!({"device": PLUG})).await;
    core.ok("device.remove", json!({"device": BOX})).await;
    core.wait("inventory.changed", |p| {
        p["removed"]
            .as_array()
            .is_some_and(|r| r.iter().any(|d| d == BOX))
    })
    .await;

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    box_task.abort();
    let _ = std::fs::remove_dir_all(dir);
}
