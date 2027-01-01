//! The UPnP module end to end against fake devices on this machine: two
//! Sonos speakers in one group with a sub that belongs to one of them, a
//! DLNA renderer, and a router. Each fake answers SSDP searches, serves its
//! description, answers SOAP actions and sends GENA changes the way the
//! UPnP specifications and Sonos's published behaviour describe. This test
//! is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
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

// ---------------------------------------------------------------- the core

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
    readings: Vec<Value>,
    from: usize,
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
                    readings: Vec::new(),
                    from: 0,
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
            if method == "values.changed" {
                self.readings
                    .extend(params["readings"].as_array().cloned().unwrap_or_default());
            }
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

    /// Readings after this one are what the next waits look at.
    fn mark(&mut self) {
        self.from = self.readings.len();
    }

    /// The first reading since the mark of `device`'s `capability.value` that `pred` accepts.
    async fn reading(&mut self, device: &str, value: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let (cap, value) = value.split_once('.').unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(r) = self.readings[self.from..].iter().find(|r| {
                r["device"] == device && r["capability"] == cap && r["value"] == value && pred(&r["data"])
            }) {
                return r.clone();
            }
            if tokio::time::Instant::now() > deadline {
                panic!(
                    "no reading {device} {cap}.{value} as expected; seen {:#?}",
                    &self.readings[self.from..]
                );
            }
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    async fn command(
        &mut self,
        op: &str,
        device: &str,
        cap: &str,
        command: &str,
        args: Value,
    ) -> Result<Value, RpcError> {
        self.call(
            "command",
            json!({
                "op": op, "device": device, "part": "main", "capability": cap, "command": command,
                "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
            }),
        )
        .await
    }

    async fn outcome(&mut self, op: &str) -> Value {
        self.wait("operation.updated", |p| p["op"] == op).await
    }
}

// ---------------------------------------------------------------- fake devices

const KITCHEN: &str = "RINCON_48A6B8C3D2E101400";
const LIVING: &str = "RINCON_000E58A0B1C201400";
const SUB: &str = "RINCON_5CAAFD0E0F1001400";
const TV_UDN: &str = "uuid:3f2a6c1e-0d4b-4c1a-9a7e-1b2c3d4e5f60";

struct Sub {
    sid: String,
    callback: String,
    service: &'static str,
    seq: u32,
}

struct State {
    transport: String,
    uri: String,
    title: String,
    artist: String,
    actions: String,
    volume: i64,
    mute: bool,
    conn: String,
    ip: String,
    started: std::time::Instant,
    subs: Vec<Sub>,
    calls: Vec<String>,
    grant: u64,
    forget: bool,
    refuse: Vec<(&'static str, u32)>,
    next_sid: u32,
    first_read: Option<std::time::Instant>,
}

struct Fake {
    desc: Mutex<String>,
    zgs: Mutex<String>,
    state: Mutex<State>,
}

type F = Arc<Fake>;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The value of `<name>…</name>` in a SOAP request.
fn soap_arg(body: &str, name: &str) -> String {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let Some(a) = body.find(&open) else {
        return String::new();
    };
    let rest = &body[a + open.len()..];
    let b = rest.find(&close).unwrap_or(rest.len());
    rest[..b]
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

const RENDERER_DESC: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0"><specVersion><major>1</major><minor>0</minor></specVersion>
<device><deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType><friendlyName>Living Room TV</friendlyName>
<manufacturer>Example</manufacturer><modelName>Example TV 55</modelName><modelNumber>ET55</modelNumber>
<UDN>uuid:3f2a6c1e-0d4b-4c1a-9a7e-1b2c3d4e5f60</UDN><serviceList>
<service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><serviceId>urn:upnp-org:serviceId:AVTransport</serviceId>
<controlURL>/upnp/control/AVTransport1</controlURL><eventSubURL>/upnp/event/AVTransport1</eventSubURL><SCPDURL>/scpd/avt.xml</SCPDURL></service>
<service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><serviceId>urn:upnp-org:serviceId:RenderingControl</serviceId>
<controlURL>/upnp/control/RenderingControl1</controlURL><eventSubURL>/upnp/event/RenderingControl1</eventSubURL><SCPDURL>/scpd/rc.xml</SCPDURL></service>
</serviceList></device></root>"#;

/// AVTransport without Next and Previous.
const AVT_SCPD: &str = r#"<?xml version="1.0"?><scpd xmlns="urn:schemas-upnp-org:service-1-0"><actionList>
<action><name>SetAVTransportURI</name></action><action><name>GetMediaInfo</name></action><action><name>GetTransportInfo</name></action>
<action><name>GetPositionInfo</name></action><action><name>Stop</name></action><action><name>Play</name></action><action><name>Pause</name></action>
</actionList><serviceStateTable><stateVariable sendEvents="yes"><name>LastChange</name><dataType>string</dataType></stateVariable></serviceStateTable></scpd>"#;

/// RenderingControl with a volume from 0 to 60.
const RC_SCPD: &str = r#"<?xml version="1.0"?><scpd xmlns="urn:schemas-upnp-org:service-1-0"><actionList>
<action><name>GetVolume</name></action><action><name>SetVolume</name></action><action><name>GetMute</name></action><action><name>SetMute</name></action>
</actionList><serviceStateTable><stateVariable sendEvents="no"><name>Volume</name><dataType>ui2</dataType>
<allowedValueRange><minimum>0</minimum><maximum>60</maximum><step>1</step></allowedValueRange></stateVariable></serviceStateTable></scpd>"#;

impl Fake {
    fn new(desc: String) -> F {
        Arc::new(Fake {
            desc: Mutex::new(desc),
            zgs: Mutex::new(String::new()),
            state: Mutex::new(State {
                transport: "STOPPED".into(),
                uri: String::new(),
                title: String::new(),
                artist: String::new(),
                actions: "Set, Stop, Pause, Play, Next, Previous".into(),
                volume: 20,
                mute: false,
                conn: "Connected".into(),
                ip: "203.0.113.7".into(),
                started: std::time::Instant::now(),
                subs: Vec::new(),
                calls: Vec::new(),
                grant: 1800,
                forget: false,
                refuse: Vec::new(),
                next_sid: 1,
                first_read: None,
            }),
        })
    }

    fn sonos(rincon: &str, room: &str) -> F {
        let d = include_str!("data/sonos-one.xml")
            .replace("RINCON_48A6B8C3D2E101400", rincon)
            .replace(
                "<roomName>Kitchen</roomName>",
                &format!("<roomName>{room}</roomName>"),
            )
            .replace("<MACAddress>48:A6:B8:C3:D2:E1</MACAddress>", "");
        Fake::new(d)
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn calls(&self) -> Vec<String> {
        self.st().calls.clone()
    }

    async fn listen(self: &F) -> u16 {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = l.local_addr().unwrap().port();
        let f = self.clone();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let f = f.clone();
                tokio::spawn(async move { f.serve(s, port).await });
            }
        });
        port
    }

    async fn serve(self: F, mut s: TcpStream, port: u16) {
        let Some((head, body)) = read_request(&mut s).await else {
            return;
        };
        let mut lines = head.lines();
        let first = lines.next().unwrap_or("").to_owned();
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_owned();
        let path = parts.next().unwrap_or("").to_owned();
        let headers: HashMap<String, String> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            .collect();
        let mut after: Option<&'static str> = None;
        let (status, extra, out) = match method.as_str() {
            "GET" => match path.as_str() {
                "/desc.xml" | "/xml/device_description.xml" | "/igddesc.xml" => {
                    (200, Vec::new(), self.desc.lock().unwrap().clone())
                }
                "/scpd/avt.xml" => (200, Vec::new(), AVT_SCPD.to_owned()),
                "/scpd/rc.xml" => (200, Vec::new(), RC_SCPD.to_owned()),
                _ => (404, Vec::new(), String::new()),
            },
            "POST" => {
                let action = headers.get("soapaction").cloned().unwrap_or_default();
                let action = action.trim_matches('"').to_owned();
                let (service, name) = action.split_once('#').unwrap_or(("", ""));
                let (status, out, notify) = self.soap(service, name, &body);
                after = notify;
                (status, Vec::new(), out)
            }
            "SUBSCRIBE" => {
                let mut st = self.st();
                let grant = st.grant;
                if let Some(sid) = headers.get("sid") {
                    st.calls.push("RENEW".into());
                    if st.forget || !st.subs.iter().any(|s| &s.sid == sid) {
                        (412, Vec::new(), String::new())
                    } else {
                        (
                            200,
                            vec![("SID", sid.clone()), ("TIMEOUT", format!("Second-{grant}"))],
                            String::new(),
                        )
                    }
                } else {
                    let callback = headers
                        .get("callback")
                        .cloned()
                        .unwrap_or_default()
                        .trim_matches(|c| c == '<' || c == '>')
                        .to_owned();
                    let service = service_of(&path);
                    let sid = format!("uuid:sub-{}", st.next_sid);
                    st.next_sid += 1;
                    st.forget = false;
                    st.calls.push(format!("SUBSCRIBE {service} :{port}"));
                    st.subs.push(Sub {
                        sid: sid.clone(),
                        callback,
                        service,
                        seq: 0,
                    });
                    after = Some(service);
                    (
                        200,
                        vec![("SID", sid), ("TIMEOUT", format!("Second-{grant}"))],
                        String::new(),
                    )
                }
            }
            "UNSUBSCRIBE" => {
                let mut st = self.st();
                st.calls.push("UNSUBSCRIBE".into());
                let sid = headers.get("sid").cloned().unwrap_or_default();
                st.subs.retain(|s| s.sid != sid);
                (200, Vec::new(), String::new())
            }
            _ => (405, Vec::new(), String::new()),
        };
        let mut resp = format!(
            "HTTP/1.1 {status} X\r\nCONTENT-TYPE: text/xml; charset=\"utf-8\"\r\nCONTENT-LENGTH: {}\r\nCONNECTION: close\r\n",
            out.len()
        );
        for (k, v) in extra {
            resp.push_str(&format!("{k}: {v}\r\n"));
        }
        resp.push_str("\r\n");
        resp.push_str(&out);
        let _ = s.write_all(resp.as_bytes()).await;
        let _ = s.shutdown().await;
        if let Some(service) = after {
            // A device sends its changes shortly after it answers.
            tokio::time::sleep(Duration::from_millis(30)).await;
            self.notify(service).await;
        }
    }

    fn soap(&self, service: &str, action: &str, body: &str) -> (u16, String, Option<&'static str>) {
        let mut st = self.st();
        st.calls.push(match action {
            "SetAVTransportURI" => format!("SetAVTransportURI {}", soap_arg(body, "CurrentURI")),
            "SetVolume" => format!("SetVolume {}", soap_arg(body, "DesiredVolume")),
            "SetMute" => format!("SetMute {}", soap_arg(body, "DesiredMute")),
            a => a.to_owned(),
        });
        if let Some((_, code)) = st.refuse.iter().find(|(a, _)| *a == action) {
            let fault = format!(
                "<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><s:Fault><faultcode>s:Client</faultcode>\
                 <faultstring>UPnPError</faultstring><detail><UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\"><errorCode>{code}</errorCode>\
                 <errorDescription>Transition not available</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"
            );
            return (500, fault, None);
        }
        let mut notify = None;
        let out: Vec<(&str, String)> = match action {
            "GetTransportInfo" => vec![
                ("CurrentTransportState", st.transport.clone()),
                ("CurrentTransportStatus", "OK".into()),
                ("CurrentSpeed", "1".into()),
            ],
            "GetMediaInfo" => vec![
                ("CurrentURI", st.uri.clone()),
                ("CurrentURIMetaData", String::new()),
            ],
            "GetPositionInfo" => vec![("Track", "1".into()), ("TrackMetaData", didl(&st))],
            "Play" | "Pause" | "Stop" => {
                st.transport = match action {
                    "Play" => "PLAYING",
                    "Pause" => "PAUSED_PLAYBACK",
                    _ => "STOPPED",
                }
                .into();
                notify = Some("AVTransport");
                Vec::new()
            }
            "Next" => {
                st.title = "Slow River".into();
                notify = Some("AVTransport");
                Vec::new()
            }
            "SetAVTransportURI" => {
                st.uri = soap_arg(body, "CurrentURI");
                st.title = "homesm".into();
                st.artist = String::new();
                Vec::new()
            }
            "GetVolume" => vec![("CurrentVolume", st.volume.to_string())],
            "SetVolume" => {
                st.volume = soap_arg(body, "DesiredVolume").parse().unwrap_or(0);
                notify = Some("RenderingControl");
                Vec::new()
            }
            "GetMute" => vec![("CurrentMute", if st.mute { "1" } else { "0" }.into())],
            "SetMute" => {
                st.mute = soap_arg(body, "DesiredMute") == "1";
                notify = Some("RenderingControl");
                Vec::new()
            }
            "GetZoneGroupState" => vec![("ZoneGroupState", self.zgs.lock().unwrap().clone())],
            "GetStatusInfo" => vec![
                ("NewConnectionStatus", st.conn.clone()),
                ("NewLastConnectionError", "ERROR_NONE".into()),
                ("NewUptime", "4711".into()),
            ],
            "GetExternalIPAddress" => vec![("NewExternalIPAddress", st.ip.clone())],
            // 1 MB/s received, from 1.5 MB below 2^32 at the first reading,
            // so that the counter wraps; 125 kB/s sent.
            "GetTotalBytesReceived" => {
                let since = st
                    .first_read
                    .get_or_insert_with(std::time::Instant::now)
                    .elapsed();
                let n = (u32::MAX as u64 - 1_500_000 + (since.as_secs_f64() * 1e6) as u64) % (1 << 32);
                vec![("NewTotalBytesReceived", n.to_string())]
            }
            "GetTotalBytesSent" => {
                let n = 10_000 + (st.started.elapsed().as_secs_f64() * 125_000.0) as u64;
                vec![("NewTotalBytesSent", n.to_string())]
            }
            _ => return (500, String::new(), None),
        };
        let args: String = out
            .iter()
            .map(|(k, v)| format!("<{k}>{}</{k}>", esc(v)))
            .collect();
        let body = format!(
            "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action}Response xmlns:u=\"{service}\">{args}\
             </u:{action}Response></s:Body></s:Envelope>"
        );
        (200, body, notify)
    }

    /// The change a subscriber of `service` gets.
    fn event(&self, service: &str) -> String {
        let st = self.st();
        let prop =
            |name: &str, value: &str| format!("<e:property><{name}>{}</{name}></e:property>", esc(value));
        let props = match service {
            "AVTransport" => {
                let lc = format!(
                    "<Event xmlns=\"urn:schemas-upnp-org:metadata-1-0/AVT/\"><InstanceID val=\"0\"><TransportState val=\"{}\"/>\
                     <AVTransportURI val=\"{}\"/><CurrentTrackMetaData val=\"{}\"/><CurrentTransportActions val=\"{}\"/></InstanceID></Event>",
                    st.transport,
                    esc(&st.uri),
                    esc(&didl(&st)),
                    st.actions
                );
                prop("LastChange", &lc)
            }
            "RenderingControl" => {
                let lc = format!(
                    "<Event xmlns=\"urn:schemas-upnp-org:metadata-1-0/RCS/\"><InstanceID val=\"0\"><Volume channel=\"Master\" val=\"{}\"/>\
                     <Volume channel=\"LF\" val=\"100\"/><Mute channel=\"Master\" val=\"{}\"/></InstanceID></Event>",
                    st.volume,
                    if st.mute { 1 } else { 0 }
                );
                prop("LastChange", &lc)
            }
            _ => prop("ConnectionStatus", &st.conn) + &prop("ExternalIPAddress", &st.ip),
        };
        format!(
            "<?xml version=\"1.0\"?><e:propertyset xmlns:e=\"urn:schemas-upnp-org:event-1-0\">{props}</e:propertyset>"
        )
    }

    /// Sends the current change of `service` to each of its subscribers.
    async fn notify(&self, service: &str) {
        let body = self.event(service);
        let targets: Vec<(String, String, u32)> = {
            let mut st = self.st();
            st.subs
                .iter_mut()
                .filter(|s| s.service == service)
                .map(|s| {
                    let seq = s.seq;
                    s.seq += 1;
                    (s.callback.clone(), s.sid.clone(), seq)
                })
                .collect()
        };
        for (callback, sid, seq) in targets {
            send_notify(&callback, &sid, seq, &body).await;
        }
    }
}

fn didl(st: &State) -> String {
    if st.title.is_empty() {
        return String::new();
    }
    format!(
        "<DIDL-Lite xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\" \
         xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\"><item id=\"-1\" parentID=\"-1\"><dc:title>{}</dc:title>\
         <dc:creator>{}</dc:creator><upnp:album>Blue Hour</upnp:album><upnp:albumArtURI>/getaa?s=1&amp;u=track</upnp:albumArtURI>\
         </item></DIDL-Lite>",
        esc(&st.title),
        esc(&st.artist)
    )
}

fn service_of(path: &str) -> &'static str {
    if path.contains("AVTransport") {
        "AVTransport"
    } else if path.contains("RenderingControl") {
        "RenderingControl"
    } else if path.contains("WANIPConn") {
        "WANIPConnection"
    } else {
        "other"
    }
}

/// A GENA change sent as a device sends it; the status of the answer.
async fn send_notify(callback: &str, sid: &str, seq: u32, body: &str) -> u16 {
    let rest = callback.strip_prefix("http://").unwrap();
    let (authority, path) = rest.split_at(rest.find('/').unwrap());
    let Ok(mut s) = TcpStream::connect(authority).await else {
        return 0;
    };
    let req = format!(
        "NOTIFY {path} HTTP/1.1\r\nHOST: {authority}\r\nCONTENT-TYPE: text/xml; charset=\"utf-8\"\r\nNT: upnp:event\r\n\
         NTS: upnp:propchange\r\nSID: {sid}\r\nSEQ: {seq}\r\nCONTENT-LENGTH: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 512];
    let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(0);
    String::from_utf8_lossy(&buf[..n])
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

async fn read_request(s: &mut TcpStream) -> Option<(String, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut chunk))
            .await
            .ok()?
            .ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let len: usize = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())?
        })
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some((head, String::from_utf8_lossy(&body).into_owned()))
}

/// Answers SSDP searches for the fakes: (search target, USN, location).
async fn ssdp_responder(entries: Arc<Mutex<Vec<(String, String, String)>>>) -> SocketAddr {
    let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = s.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];
        loop {
            let Ok((n, from)) = s.recv_from(&mut buf).await else {
                return;
            };
            let q = String::from_utf8_lossy(&buf[..n]).into_owned();
            let Some(st) = q
                .lines()
                .find_map(|l| l.strip_prefix("ST: ").map(|v| v.trim().to_owned()))
            else {
                continue;
            };
            let list = entries.lock().unwrap().clone();
            for (target, usn, location) in list {
                if target == st || st == "ssdp:all" {
                    let a = format!(
                        "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: {location}\r\nSERVER: Linux UPnP/1.0 Fake/1\r\n\
                         ST: {target}\r\nUSN: {usn}::{target}\r\n\r\n"
                    );
                    let _ = s.send_to(a.as_bytes(), from).await;
                }
            }
        }
    });
    addr
}

fn free_udp() -> u16 {
    std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn free_tcp() -> u16 {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

// ---------------------------------------------------------------- the module

struct Ports {
    ssdp_to: SocketAddr,
    ssdp: u16,
    events: u16,
}

fn start(dir: &Path, ports: &Ports) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "upnp");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: [
            "--discovery-ms",
            "600",
            "--ssdp-to",
            &ports.ssdp_to.to_string(),
            "--ssdp-port",
            &ports.ssdp.to_string(),
            "--events-port",
            &ports.events.to_string(),
            "--counters-ms",
            "1000",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    };
    (endpoint, tokio::spawn(homesm_upnp::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "upnp");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.readings
        .extend(values["readings"].as_array().cloned().unwrap_or_default());
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-upnp-e2e-{}", homesm_base::ids::random(8)))
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what} did not happen");
}

/// An SSDP announcement sent to the module's port 1900 stand-in.
async fn announce(port: u16, nts: &str, usn: &str, location: &str) {
    let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let m = format!(
        "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: {location}\r\n\
         NT: upnp:rootdevice\r\nNTS: {nts}\r\nUSN: {usn}::upnp:rootdevice\r\nBOOTID.UPNP.ORG: 7\r\n\r\n"
    );
    s.send_to(m.as_bytes(), (Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_speakers_a_player_and_a_router_and_uses_them() {
    // ------------------------------------------------ the home's devices
    let kitchen = Fake::sonos(KITCHEN, "Kitchen");
    let living = Fake::sonos(LIVING, "Living Room");
    let sub = Fake::sonos(SUB, "Living Room");
    let tv = Fake::new(RENDERER_DESC.into());
    let router = Fake::new(include_str!("data/igd-fritzbox.xml").into());
    let (kp, lp, sp, tp, rp) = (
        kitchen.listen().await,
        living.listen().await,
        sub.listen().await,
        tv.listen().await,
        router.listen().await,
    );
    let loc = |port: u16, path: &str| format!("http://127.0.0.1:{port}{path}");
    {
        let mut l = living.st();
        l.transport = "PLAYING".into();
        l.uri = format!("x-rincon-queue:{LIVING}#0");
        l.title = "Paper Boats".into();
        l.artist = "The Small Rooms".into();
        let mut k = kitchen.st();
        k.uri = format!("x-rincon:{LIVING}");
        k.transport = "PLAYING".into();
        k.volume = 25;
        let mut t = tv.st();
        t.volume = 30;
        t.refuse.push(("Pause", 701));
        t.grant = 10;
        router.st().grant = 10;
    }
    let zgs = format!(
        "<ZoneGroupState><ZoneGroups><ZoneGroup Coordinator=\"{LIVING}\" ID=\"{LIVING}:1\">\
         <ZoneGroupMember UUID=\"{LIVING}\" Location=\"{}\" ZoneName=\"Living Room\"><Satellite UUID=\"{SUB}\" Location=\"{}\" \
         ZoneName=\"Living Room\" Invisible=\"1\"/></ZoneGroupMember><ZoneGroupMember UUID=\"{KITCHEN}\" Location=\"{}\" \
         ZoneName=\"Kitchen\"/></ZoneGroup></ZoneGroups><VanishedDevices/></ZoneGroupState>",
        loc(lp, "/xml/device_description.xml"),
        loc(sp, "/xml/device_description.xml"),
        loc(kp, "/xml/device_description.xml"),
    );
    for f in [&kitchen, &living, &sub] {
        *f.zgs.lock().unwrap() = zgs.clone();
    }
    let zp = "urn:schemas-upnp-org:device:ZonePlayer:1";
    let entries = Arc::new(Mutex::new(vec![
        (
            zp.to_owned(),
            format!("uuid:{KITCHEN}"),
            loc(kp, "/xml/device_description.xml"),
        ),
        (
            zp.to_owned(),
            format!("uuid:{SUB}"),
            loc(sp, "/xml/device_description.xml"),
        ),
        (
            zp.to_owned(),
            format!("uuid:{LIVING}"),
            loc(lp, "/xml/device_description.xml"),
        ),
        (
            "urn:schemas-upnp-org:device:MediaRenderer:1".into(),
            TV_UDN.into(),
            loc(tp, "/desc.xml"),
        ),
        (
            "urn:schemas-upnp-org:device:InternetGatewayDevice:1".into(),
            "uuid:75802409-bccb-40e7-a19c-7f9a2e1c0b33".into(),
            loc(rp, "/igddesc.xml"),
        ),
    ]));
    let ports = Ports {
        ssdp_to: ssdp_responder(entries).await,
        ssdp: free_udp(),
        events: free_tcp(),
    };

    let dir = temp();
    let (endpoint, module) = start(&dir, &ports);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0));
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");

    // ------------------------------------------------ adding them
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "progress");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    let choices = up["step"]["choices"].as_array().unwrap().clone();
    let titles: Vec<&str> = choices.iter().map(|c| c["title"].as_str().unwrap()).collect();
    assert_eq!(
        titles.len(),
        6,
        "four devices, all of them, an address; the sub is left out: {titles:?}"
    );
    for t in [
        "Kitchen",
        "Living Room",
        "Living Room TV",
        "FRITZ!Box 7590",
        "All 4 new ones",
        "Enter an address",
    ] {
        assert!(titles.contains(&t), "{t} in {titles:?}");
    }
    let step = core.step(&flow, json!({"choice": "all"})).await;
    assert_eq!(step["kind"], "done");
    assert_eq!(step["title"], "Added 4 devices");

    let mut devices: HashMap<String, Value> = HashMap::new();
    while devices.len() < 4 {
        let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
        for d in added["added"].as_array().unwrap() {
            devices.insert(d["device"].as_str().unwrap().to_owned(), d.clone());
        }
    }
    let k = &devices["sonos_48a6b8c3d2e1"];
    assert_eq!(k["kind"], "speaker");
    assert_eq!(k["maker"], "Sonos");
    assert_eq!(k["suggested_room"], "Kitchen");
    assert_eq!(k["parts"][0]["label"], "Kitchen");
    assert_eq!(
        k["identifiers"][0]["value"], "48:a6:b8:c3:d2:e1",
        "from the speaker's id"
    );
    assert_eq!(k["parts"][0]["capabilities"][0]["features"][0], "play_url");
    let tv_id = "upnp_3f2a6c1e0d4b4c1a9a7e1b2c3d4e5f60";
    let t = &devices[tv_id];
    assert_eq!(t["kind"], "media_player");
    assert_eq!(t["parts"][0]["label"], "Living Room TV");
    let router_id = "upnp_75802409bccb40e7a19c7f9a2e1c0b33";
    let r = &devices[router_id];
    assert_eq!(r["kind"], "router");
    assert_eq!(r["parts"][0]["capabilities"][1]["capability"], "data_rate");
    let (kid, lid) = ("sonos_48a6b8c3d2e1", "sonos_000e58a0b1c2");
    assert!(devices.contains_key(lid));

    // ------------------------------------------------ what they report
    core.reading(lid, "media_playback.title", |d| *d == "Paper Boats")
        .await;
    core.reading(lid, "media_playback.artist", |d| *d == "The Small Rooms")
        .await;
    core.reading(lid, "media_playback.album", |d| *d == "Blue Hour")
        .await;
    let art = core.reading(lid, "media_playback.art", |d| d.is_string()).await;
    assert_eq!(art["data"], format!("http://127.0.0.1:{lp}/getaa?s=1&u=track"));
    // The kitchen plays in the living room's group: what the group plays.
    core.reading(kid, "media_playback.title", |d| *d == "Paper Boats")
        .await;
    core.reading(kid, "media_playback.state", |d| *d == "playing")
        .await;
    core.reading(kid, "volume.volume", |d| *d == 25.0).await;
    core.reading(tv_id, "volume.volume", |d| *d == 50.0).await;
    core.reading(router_id, "internet_connection.state", |d| *d == "connected")
        .await;
    core.reading(router_id, "internet_connection.external_address", |d| {
        *d == "203.0.113.7"
    })
    .await;
    // The counters, read every second here: 8 Mbit/s received across the
    // 32-bit counter's wrap, 1 Mbit/s sent.
    let mut wraps = false;
    for _ in 0..4 {
        core.mark();
        let rx = core.reading(router_id, "data_rate.received", |_| true).await;
        let rate = rx["data"].as_f64().unwrap();
        assert!((7.0e6..9.0e6).contains(&rate), "{rx}");
        let tx = core.reading(router_id, "data_rate.sent", |_| true).await;
        let rate = tx["data"].as_f64().unwrap();
        assert!((0.8e6..1.2e6).contains(&rate), "{tx}");
        let since = router
            .st()
            .first_read
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        wraps |= since > 1.6;
    }
    assert!(wraps, "the received counter went past 2^32 while it was read");

    // ------------------------------------------------ commands
    core.mark();
    core.command("op1", lid, "media_playback", "pause", json!({}))
        .await
        .unwrap();
    let op = core.outcome("op1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The speaker reported paused.");
    let r = core
        .reading(lid, "media_playback.state", |d| *d == "paused")
        .await;
    assert_eq!(r["cause"]["id"], "p_owner", "{r}");
    // The kitchen's play goes to the group's coordinator.
    core.command("op2", kid, "media_playback", "play", json!({}))
        .await
        .unwrap();
    let op = core.outcome("op2").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(living.calls().contains(&"Play".to_owned()));
    assert!(!kitchen.calls().contains(&"Play".to_owned()));
    core.command("op3", kid, "volume", "set_volume", json!({"volume": 40}))
        .await
        .unwrap();
    let op = core.outcome("op3").await;
    assert_eq!(op["evidence"], "The speaker reported volume 40 %.", "{op}");
    assert!(kitchen.calls().contains(&"SetVolume 40".to_owned()));
    core.command("op4", kid, "volume", "mute", json!({"muted": true}))
        .await
        .unwrap();
    assert_eq!(
        core.outcome("op4").await["evidence"],
        "The speaker reported muted."
    );
    core.command("op5", lid, "media_playback", "next", json!({}))
        .await
        .unwrap();
    assert_eq!(
        core.outcome("op5").await["evidence"],
        "The speaker acknowledged it."
    );
    core.reading(kid, "media_playback.title", |d| *d == "Slow River")
        .await;
    // The TV: half its own scale, an address to play, a refused pause.
    core.command("op6", tv_id, "volume", "set_volume", json!({"volume": 50}))
        .await
        .unwrap();
    assert_eq!(core.outcome("op6").await["state"], "confirmed");
    assert!(tv.calls().contains(&"SetVolume 30".to_owned()));
    let url = "http://radio.example.org/live.mp3?x=1&y=2";
    core.command("op7", tv_id, "media_playback", "play_url", json!({"url": url}))
        .await
        .unwrap();
    let op = core.outcome("op7").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let calls = tv.calls();
    let set = calls
        .iter()
        .position(|c| c == &format!("SetAVTransportURI {url}"))
        .unwrap();
    assert_eq!(calls[set + 1], "Play");
    core.command("op8", tv_id, "media_playback", "pause", json!({}))
        .await
        .unwrap();
    let op = core.outcome("op8").await;
    assert_eq!(op["state"], "failed", "{op}");
    assert!(op["error"].as_str().unwrap().contains("701"), "{op}");
    // Refused at once.
    let e = core
        .command("op9", tv_id, "media_playback", "next", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002, "the TV has no Next");
    let e = core
        .command("op10", kid, "volume", "set_volume", json!({"volume": 101}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .command(
            "op11",
            kid,
            "media_playback",
            "play_url",
            json!({"url": "file:///etc/passwd"}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call(
            "command",
            json!({"op": "op12", "device": kid, "part": "main", "capability": "media_playback", "command": "play",
                   "deadline_ms": 0, "cause": {"by": "person", "id": "p_owner"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1005);
    let e = core
        .command("op13", "sonos_nothing", "media_playback", "play", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);
    let e = core
        .command("op14", router_id, "media_playback", "play", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // ------------------------------------------------ pushed changes and subscriptions
    core.mark();
    router.st().ip = "203.0.113.99".into();
    router.notify("WANIPConnection").await;
    core.reading(router_id, "internet_connection.external_address", |d| {
        *d == "203.0.113.99"
    })
    .await;
    // Granted 10 s, renewed after 5 s; a renewal the TV no longer knows
    // gives a new subscription.
    tv.st().forget = true;
    until("the router's renewal", || {
        router.calls().iter().any(|c| c == "RENEW")
    })
    .await;
    until("the TV's new subscriptions", || {
        tv.calls()
            .iter()
            .filter(|c| c.starts_with("SUBSCRIBE AVTransport"))
            .count()
            >= 2
    })
    .await;
    // A change for a token nobody has, or from the wrong subscription, is refused.
    let wrong = format!("http://127.0.0.1:{}/e/nothing", ports.events);
    assert_eq!(
        send_notify(&wrong, "uuid:x", 0, &tv.event("AVTransport")).await,
        412
    );

    // ------------------------------------------------ a device that moves and leaves
    let tp2 = tv.listen().await;
    core.mark();
    announce(ports.ssdp, "ssdp:alive", TV_UDN, &loc(tp2, "/desc.xml")).await;
    until("the TV followed to its new address", || {
        tv.calls()
            .iter()
            .any(|c| c == &format!("SUBSCRIBE AVTransport :{tp2}"))
    })
    .await;
    announce(
        ports.ssdp,
        "ssdp:byebye",
        "uuid:75802409-bccb-40e7-a19c-7f9a2e1c0b33",
        "",
    )
    .await;
    let gone = core
        .wait("inventory.changed", |p| {
            p["updated"][0]["device"] == router_id && p["updated"][0]["availability"] == "offline"
        })
        .await;
    assert!(gone.get("updated").is_some());
    announce(
        ports.ssdp,
        "ssdp:alive",
        "uuid:75802409-bccb-40e7-a19c-7f9a2e1c0b33",
        &loc(rp, "/igddesc.xml"),
    )
    .await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == router_id && p["updated"][0]["availability"] == "online"
    })
    .await;

    // ------------------------------------------------ backup, removal
    let b = dir.join("backup");
    std::fs::create_dir_all(&b).unwrap();
    core.ok("backup", json!({"folder": b})).await;
    assert!(b.join("devices.json").exists());
    core.ok("device.remove", json!({"device": kid})).await;
    let gone = core
        .wait("inventory.changed", |p| p.get("removed").is_some())
        .await;
    assert_eq!(gone["removed"][0], kid);
    until("the kitchen's subscriptions ended", || {
        kitchen.calls().iter().any(|c| c == "UNSUBSCRIBE")
    })
    .await;
    let e = core
        .command("op15", kid, "media_playback", "play", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);

    // ------------------------------------------------ started again
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(core);
    let (endpoint, module) = start(&dir, &ports);
    let (mut core, inv) = begin(&endpoint).await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 3);
    assert!(
        devices.iter().all(|d| d.get("suggested_room").is_none()),
        "{devices:?}"
    );
    let text = std::fs::read_to_string(dir.join("data").join("devices.json")).unwrap();
    assert!(
        text.contains(&format!(":{tp2}/desc.xml")),
        "the TV's new address is kept"
    );
    core.reading(lid, "media_playback.title", |d| *d == "Slow River")
        .await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- a receiver

const AVR_UDN: &str = "uuid:5f9ec1b3-ed59-1900-4530-0005cdd1a2b3";

/// A Denon AV receiver's control port, as Denon's protocol describes it:
/// it answers each query with its state and every change with the new
/// state, and here sends one change of its own (the volume, from its
/// remote) once a test asks.
struct Avr {
    lines: Mutex<Vec<String>>,
    push: tokio::sync::Notify,
}

impl Avr {
    async fn listen(self: &Arc<Avr>) -> u16 {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = l.local_addr().unwrap().port();
        let a = self.clone();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let a = a.clone();
                tokio::spawn(async move { a.serve(s).await });
            }
        });
        port
    }

    async fn serve(self: Arc<Avr>, s: TcpStream) {
        let (mut rd, mut wr) = s.into_split();
        let mut buf = Vec::new();
        let mut b = [0u8; 256];
        loop {
            tokio::select! {
                n = rd.read(&mut b) => {
                    let Ok(n) = n else { return };
                    if n == 0 { return; }
                    buf.extend_from_slice(&b[..n]);
                    while let Some(i) = buf.iter().position(|c| *c == b'\r') {
                        let line = String::from_utf8_lossy(&buf[..i]).into_owned();
                        buf.drain(..=i);
                        self.lines.lock().unwrap().push(line.clone());
                        let answer: Vec<&str> = match line.as_str() {
                            "PW?" => vec!["PWON"],
                            "ZM?" => vec!["ZMON"],
                            "MV?" => vec!["MV45", "MVMAX 80"],
                            "MU?" => vec!["MUOFF"],
                            "SI?" => vec!["SICD"],
                            "MS?" => vec!["MSSTEREO"],
                            "Z2?" => vec!["Z2OFF", "Z2TUNER", "Z230"],
                            "SSSOD ?" => vec!["SSSODCD USE", "SSSODTUNER USE", "SSSODSAT/CBL USE", "SSSODDVD DEL"],
                            "SSFUN ?" => vec!["SSFUNSAT/CBL Cable box", "SSFUNEND"],
                            "MSMOVIE" => vec!["MSDOLBY DIGITAL"],
                            // No zone 3; a command is answered with its state.
                            "Z3?" => vec![],
                            other => vec![other],
                        };
                        for a in answer {
                            let _ = wr.write_all(format!("{a}\r").as_bytes()).await;
                        }
                    }
                }
                _ = self.push.notified() => {
                    let _ = wr.write_all(b"MV40\r").await;
                }
            }
        }
    }
}

/// A command to any part, and its outcome.
async fn command_on(
    core: &mut Core,
    op: &str,
    device: &str,
    part: &str,
    cap: &str,
    command: &str,
    args: Value,
) -> Value {
    core.ok(
        "command",
        json!({
            "op": op, "device": device, "part": part, "capability": cap, "command": command,
            "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
        }),
    )
    .await;
    core.outcome(op).await
}

#[tokio::test(flavor = "current_thread")]
async fn a_denon_receiver_is_controlled_over_its_own_protocol() {
    let desc = RENDERER_DESC
        .replace(TV_UDN, AVR_UDN)
        .replace(
            "<friendlyName>Living Room TV</friendlyName>",
            "<friendlyName>Living room receiver</friendlyName>",
        )
        .replace(
            "<manufacturer>Example</manufacturer>",
            "<manufacturer>Denon</manufacturer>",
        )
        .replace(
            "<modelName>Example TV 55</modelName>",
            "<modelName>AVR-X2800H</modelName>",
        );
    let renderer = Fake::new(desc);
    let rp = renderer.listen().await;
    let avr = Arc::new(Avr {
        lines: Mutex::new(Vec::new()),
        push: tokio::sync::Notify::new(),
    });
    let ap = avr.listen().await;
    let entries = Arc::new(Mutex::new(vec![(
        "urn:schemas-upnp-org:device:MediaRenderer:1".to_owned(),
        AVR_UDN.to_owned(),
        format!("http://127.0.0.1:{rp}/desc.xml"),
    )]));
    let ports = Ports {
        ssdp_to: ssdp_responder(entries).await,
        ssdp: free_udp(),
        events: free_tcp(),
    };
    let dir = temp();
    let endpoint = endpoint_for(&dir.join("run"), "upnp");
    let rest = [
        "--discovery-ms",
        "600",
        "--ssdp-to",
        &ports.ssdp_to.to_string(),
        "--ssdp-port",
        &ports.ssdp.to_string(),
        "--events-port",
        &ports.events.to_string(),
        "--denon-port",
        &ap.to_string(),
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
    let module = tokio::spawn(homesm_upnp::run(args));
    let (mut core, _) = begin(&endpoint).await;

    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    let pick = up["step"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == "Living room receiver")
        .unwrap()["id"]
        .clone();
    let done = core.step(&flow, json!({"choice": pick})).await;
    assert_eq!(done["kind"], "done", "{done:#}");

    // Described again once its control port has answered: its zones and
    // inputs, the deleted DVD left out, the renamed input by its name.
    let id = "upnp_5f9ec1b3ed59190045300005cdd1a2b3";
    let has_input = |p: &Value| {
        ["added", "updated"].iter().any(|k| {
            p[*k].as_array().is_some_and(|ds| {
                ds.iter().any(|d| {
                    d["device"] == id
                        && d["parts"]
                            .as_array()
                            .is_some_and(|ps| ps.iter().any(|x| x["part"] == "input"))
                })
            })
        })
    };
    let inv = core.wait("inventory.changed", has_input).await;
    let dev = ["added", "updated"]
        .iter()
        .filter_map(|k| inv[*k].as_array())
        .flatten()
        .find(|d| d["device"] == id)
        .unwrap()
        .clone();
    assert_eq!(dev["maker"], "Denon");
    let part = |name: &str| {
        dev["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["part"] == name)
            .cloned()
    };
    let caps: Vec<String> = part("main").unwrap()["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap().to_owned())
        .collect();
    for c in ["onoff", "volume", "media_playback"] {
        assert!(caps.iter().any(|x| x == c), "{caps:?}");
    }
    let input = part("input").unwrap();
    assert_eq!(input["label"], "Input");
    assert_eq!(
        input["capabilities"][0]["limits"]["option"]["options"],
        json!(["CD", "Tuner", "Cable box"])
    );
    assert!(part("sound_mode").is_some());
    assert!(part("zone2").is_some() && part("zone2_input").is_some());
    assert!(part("zone3").is_none(), "no zone 3 answered");

    // Its state.
    core.reading(id, "onoff.on", |d| *d == true).await;
    core.reading(id, "volume.volume", |d| *d == 46.0).await;
    core.reading(id, "volume.muted", |d| *d == false).await;
    let r = core.reading(id, "choice.option", |d| *d == "Tuner").await;
    assert_eq!(r["part"], "zone2_input");
    core.reading(id, "choice.option", |d| *d == "Stereo").await;

    // Commands, each confirmed by the line the receiver answers.
    let o = command_on(
        &mut core,
        "op_in",
        id,
        "input",
        "choice",
        "choose",
        json!({"option": "Cable box"}),
    )
    .await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    let o = command_on(
        &mut core,
        "op_ms",
        id,
        "sound_mode",
        "choice",
        "choose",
        json!({"option": "Movie"}),
    )
    .await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    let o = command_on(
        &mut core,
        "op_mv",
        id,
        "main",
        "volume",
        "set_volume",
        json!({"volume": 51}),
    )
    .await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    core.reading(id, "volume.volume", |d| *d == 51.0).await;
    let o = command_on(&mut core, "op_z2", id, "zone2", "onoff", "turn_on", json!({})).await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    let o = command_on(
        &mut core,
        "op_z2i",
        id,
        "zone2_input",
        "choice",
        "choose",
        json!({"option": "Same as the main zone"}),
    )
    .await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    let o = command_on(&mut core, "op_off", id, "main", "onoff", "turn_off", json!({})).await;
    assert_eq!(o["state"], "confirmed", "{o:#}");
    core.reading(id, "onoff.on", |d| *d == false).await;
    // An option the receiver does not have is refused at once.
    let e = core
        .call(
            "command",
            json!({"op": "op_bad", "device": id, "part": "input", "capability": "choice", "command": "choose",
                   "args": {"option": "DVD"}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let sent: Vec<String> = avr.lines.lock().unwrap().clone();
    for l in ["SISAT/CBL", "MSMOVIE", "MV50", "Z2ON", "Z2SOURCE", "ZMOFF"] {
        assert!(sent.iter().any(|s| s == l), "{l} in {sent:?}");
    }

    // A change made at the receiver arrives by itself.
    core.mark();
    avr.push.notify_one();
    core.reading(id, "volume.volume", |d| *d == 41.0).await;

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- a media server

const NAS_UDN: &str = "uuid:4d696e69-444c-164e-9d41-b827eb1a2b3c";

const NAS_DESC: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0"><specVersion><major>1</major><minor>0</minor></specVersion>
<device><deviceType>urn:schemas-upnp-org:device:MediaServer:1</deviceType><friendlyName>NAS media</friendlyName>
<manufacturer>Justin Maggard</manufacturer><modelName>Windows Media Connect compatible (MiniDLNA)</modelName><modelNumber>1.3.3</modelNumber>
<UDN>uuid:4d696e69-444c-164e-9d41-b827eb1a2b3c</UDN><serviceList>
<service><serviceType>urn:schemas-upnp-org:service:ContentDirectory:1</serviceType><serviceId>urn:upnp-org:serviceId:ContentDirectory</serviceId>
<controlURL>/ctl/ContentDir</controlURL><eventSubURL>/evt/ContentDir</eventSubURL><SCPDURL>/ContentDir.xml</SCPDURL></service>
</serviceList></device></root>"#;

/// A MiniDLNA-like server: its description, and ContentDirectory's Browse
/// over a small library, answered as the UPnP ContentDirectory
/// specification describes (a DIDL-Lite document in `Result`, the counts
/// beside it, fault 701 for an object it does not have).
struct Nas {
    browsed: Mutex<Vec<(String, String, String)>>,
}

fn nas_folder(id: &str, port: u16) -> Option<Vec<String>> {
    let track = |id: &str, title: &str| {
        format!(
            "<item id=\"{id}\" parentID=\"1$4\" restricted=\"1\"><dc:title>{title}</dc:title><upnp:class>object.item.audioItem.musicTrack</upnp:class>\
             <dc:creator>The Small Rooms</dc:creator><upnp:album>Paper Boats</upnp:album>\
             <res duration=\"0:03:12.000\" protocolInfo=\"http-get:*:audio/mpeg:DLNA.ORG_PN=MP3\">http://127.0.0.1:{port}/MediaItems/{id}.mp3</res></item>"
        )
    };
    Some(match id {
        "0" => vec![
            "<container id=\"1\" parentID=\"0\" restricted=\"1\" childCount=\"1\"><dc:title>Music</dc:title><upnp:class>object.container.storageFolder</upnp:class></container>".into(),
            "<container id=\"3\" parentID=\"0\" restricted=\"1\" childCount=\"0\"><dc:title>Pictures</dc:title><upnp:class>object.container.storageFolder</upnp:class></container>".into(),
        ],
        "1" => vec!["<container id=\"1$4\" parentID=\"1\" restricted=\"1\" childCount=\"3\"><dc:title>Paper Boats</dc:title><upnp:class>object.container.album.musicAlbum</upnp:class></container>".into()],
        "1$4" => vec![track("t1", "Harbour"), track("t2", "Lanterns"), track("t3", "Slow River")],
        "3" => vec![],
        _ => return None,
    })
}

impl Nas {
    async fn listen(self: &Arc<Nas>) -> u16 {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = l.local_addr().unwrap().port();
        let n = self.clone();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let n = n.clone();
                tokio::spawn(async move { n.serve(s, port).await });
            }
        });
        port
    }

    async fn serve(self: Arc<Nas>, mut s: TcpStream, port: u16) {
        let Some((head, body)) = read_request(&mut s).await else {
            return;
        };
        let first = head.lines().next().unwrap_or("").to_owned();
        let (status, out) = if first.starts_with("GET /desc.xml") {
            ("200 OK", NAS_DESC.to_owned())
        } else if first.starts_with("POST /ctl/ContentDir") {
            let id = soap_arg(&body, "ObjectID");
            let start: usize = soap_arg(&body, "StartingIndex").parse().unwrap_or(0);
            let count: usize = soap_arg(&body, "RequestedCount").parse().unwrap_or(0);
            self.browsed.lock().unwrap().push((
                id.clone(),
                soap_arg(&body, "BrowseFlag"),
                soap_arg(&body, "RequestedCount"),
            ));
            match nas_folder(&id, port) {
                Some(all) => {
                    let page: Vec<String> = all.iter().skip(start).take(if count == 0 { usize::MAX } else { count }).cloned().collect();
                    let didl = format!(
                        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
                         xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\">{}</DIDL-Lite>",
                        page.join("")
                    );
                    (
                        "200 OK",
                        format!(
                            "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
                             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:BrowseResponse \
                             xmlns:u=\"urn:schemas-upnp-org:service:ContentDirectory:1\"><Result>{}</Result><NumberReturned>{}</NumberReturned>\
                             <TotalMatches>{}</TotalMatches><UpdateID>7</UpdateID></u:BrowseResponse></s:Body></s:Envelope>",
                            esc(&didl),
                            page.len(),
                            all.len()
                        ),
                    )
                }
                None => (
                    "500 Internal Server Error",
                    "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><s:Fault>\
                     <faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail><UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\">\
                     <errorCode>701</errorCode><errorDescription>No such object</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"
                        .to_owned(),
                ),
            }
        } else {
            ("404 Not Found", String::new())
        };
        let r = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/xml; charset=\"utf-8\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
            out.len()
        );
        let _ = s.write_all(r.as_bytes()).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_media_server_is_browsed() {
    let nas = Arc::new(Nas {
        browsed: Mutex::new(Vec::new()),
    });
    let np = nas.listen().await;
    let entries = Arc::new(Mutex::new(vec![(
        "urn:schemas-upnp-org:device:MediaServer:1".to_owned(),
        NAS_UDN.to_owned(),
        format!("http://127.0.0.1:{np}/desc.xml"),
    )]));
    let ports = Ports {
        ssdp_to: ssdp_responder(entries).await,
        ssdp: free_udp(),
        events: free_tcp(),
    };
    let dir = temp();
    let (endpoint, module) = start(&dir, &ports);
    let mut core = Core::connect(&endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert!(
        h["module"]["offers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o == "library"),
        "{h:#}"
    );
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;

    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    let c = up["step"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == "NAS media")
        .unwrap()
        .clone();
    assert!(c["text"].as_str().unwrap().contains("Media server"), "{c:#}");
    let done = core.step(&flow, json!({"choice": c["id"]})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    let id = "upnp_4d696e69444c164e9d41b827eb1a2b3c";
    let inv = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == id)
        .await;
    let dev = &inv["added"][0];
    assert_eq!(dev["kind"], "media_server");
    assert_eq!(dev["parts"][0]["capabilities"][0]["capability"], "media_library");
    core.reading(id, "media_library.items", |d| *d == 2.0).await;

    // The top folder, a folder in it, a page of an album, the next page.
    let top = core
        .ok("library.browse", json!({"device": id, "part": "main"}))
        .await;
    assert_eq!(top["container"], "0");
    assert_eq!(top["total"], 2);
    assert_eq!(
        top["items"][0],
        json!({"id": "1", "title": "Music", "folder": true, "count": 1})
    );
    let music = core
        .ok(
            "library.browse",
            json!({"device": id, "part": "main", "container": "1"}),
        )
        .await;
    assert_eq!(music["items"][0]["id"], "1$4");
    let album = core
        .ok(
            "library.browse",
            json!({"device": id, "part": "main", "container": "1$4", "start": 0, "count": 2}),
        )
        .await;
    assert_eq!(album["total"], 3);
    assert_eq!(album["items"].as_array().unwrap().len(), 2);
    let t = &album["items"][0];
    assert_eq!(t["title"], "Harbour");
    assert_eq!(t["kind"], "audio");
    assert_eq!(t["url"], format!("http://127.0.0.1:{np}/MediaItems/t1.mp3"));
    assert_eq!(t["mime"], "audio/mpeg");
    assert_eq!(t["duration_s"], 192.0);
    assert_eq!(t["artist"], "The Small Rooms");
    let rest = core
        .ok(
            "library.browse",
            json!({"device": id, "part": "main", "container": "1$4", "start": 2, "count": 2}),
        )
        .await;
    assert_eq!(rest["start"], 2);
    assert_eq!(rest["items"][0]["title"], "Slow River");
    let empty = core
        .ok(
            "library.browse",
            json!({"device": id, "part": "main", "container": "3"}),
        )
        .await;
    assert_eq!(empty["items"], json!([]));
    let asked = nas.browsed.lock().unwrap().clone();
    assert!(
        asked.iter().all(|(_, flag, _)| flag == "BrowseDirectChildren"),
        "{asked:?}"
    );
    assert!(
        asked.iter().any(|(id, _, count)| id == "1$4" && count == "2"),
        "{asked:?}"
    );

    // What it does not have.
    let e = core
        .call(
            "library.browse",
            json!({"device": id, "part": "main", "container": "9$9"}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003, "{e:?}");
    let e = core
        .call("library.browse", json!({"device": id, "part": "other"}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);
    let e = core
        .call("library.browse", json!({"device": "upnp_none", "part": "main"}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);
    let e = core
        .command("op_x", id, "media_playback", "play", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
