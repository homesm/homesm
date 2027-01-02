//! Fake cameras on this machine, each answering as the published
//! descriptions say: an ONVIF camera (device, media and event services,
//! with WS-UsernameToken or HTTP digest authentication, and a pull point
//! held open until an event comes), a Reolink camera's JSON API over HTTP
//! or HTTPS beside its ONVIF services, a WS-Discovery responder, and a
//! camera that gives a still picture at an address (HTTP digest, HTTP
//! Basic or none; HTTP or HTTPS) beside a stream's port. Each records what
//! it was sent; the tests read and change their state.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use md5::{Digest as _, Md5};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Value, json};
use sha1::Sha1;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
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
}

pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn ok(content_type: &str, body: String) -> Resp {
        Resp {
            status: 200,
            headers: vec![("Content-Type".into(), content_type.into())],
            body: body.into_bytes(),
        }
    }
    pub fn status(status: u16, body: &str) -> Resp {
        Resp {
            status,
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: body.as_bytes().to_vec(),
        }
    }
    pub fn jpeg() -> Resp {
        Resp {
            status: 200,
            headers: vec![("Content-Type".into(), "image/jpeg".into())],
            body: JPEG.to_vec(),
        }
    }
}

/// The still picture every fake camera takes: a JPEG's markers around bytes
/// that are no text.
pub const JPEG: &[u8] = &[
    0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x80, 0x81, 0xFE, 0xFF, 0xD9,
];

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
    if !parts.next().is_some_and(|v| v.starts_with("HTTP/1.")) {
        return None;
    }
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
    let reason = match r.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Error",
    };
    let mut out = format!("HTTP/1.1 {} {reason}\r\n", r.status);
    for (k, v) in &r.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        r.body.len()
    ));
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(&r.body);
    let _ = s.write_all(&bytes).await;
    let _ = s.shutdown().await;
}

type Handler = Arc<
    dyn Fn(Req) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Resp>> + Send>> + Send + Sync,
>;

/// Serves one request per connection on `listener`, through TLS when an
/// acceptor is given. A handler that answers `None` drops the connection.
fn serve(listener: TcpListener, tls: Option<TlsAcceptor>, handler: Handler) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let h = handler.clone();
            let tls = tls.clone();
            tokio::spawn(async move {
                match tls {
                    Some(acc) => {
                        let Ok(mut s) = acc.accept(tcp).await else { return };
                        if let Some(req) = read_req(&mut s).await
                            && let Some(r) = h(req).await
                        {
                            write_resp(&mut s, r).await;
                        }
                    }
                    None => {
                        let mut s = tcp;
                        match read_req(&mut s).await {
                            Some(req) => {
                                if let Some(r) = h(req).await {
                                    write_resp(&mut s, r).await;
                                }
                            }
                            // Not HTTP (a TLS handshake): as an HTTP server answers.
                            None => write_resp(&mut s, Resp::status(400, "bad request")).await,
                        }
                    }
                }
            });
        }
    })
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let i = s.find(a)? + a.len();
    let j = s[i..].find(b)? + i;
    Some(&s[i..j])
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ---------------------------------------------------------------- ONVIF

#[derive(Debug, Clone)]
pub struct OnvifState {
    pub user: String,
    pub password: String,
    /// Refuses UsernameTokens and wants HTTP digest authentication.
    pub http_digest: bool,
    /// Offers Media2 besides Media.
    pub media2: bool,
    /// Its services, as it names them: on another host than its own.
    pub named_host: String,
    pub topics: Vec<&'static str>,
    pub initial: Vec<(&'static str, &'static str, bool)>,
    pub queue: VecDeque<(&'static str, &'static str, bool)>,
    pub maker: String,
    pub model: String,
    pub serial: String,
    pub mac: String,
    pub streams: Vec<String>,
    /// Answers nothing: connections are dropped.
    pub down: bool,
    pub subscriptions: usize,
    pub pulls: usize,
    pub renewals: usize,
    pub unsubscribed: usize,
    pub refused: usize,
    pub tokens_seen: usize,
    pub digests_seen: usize,
    /// Still pictures taken from its snapshot address.
    pub snapshots: usize,
    /// How long a pull is held when nothing happens.
    pub hold: Duration,
}

impl OnvifState {
    pub fn new(maker: &str, model: &str, mac: &str) -> OnvifState {
        OnvifState {
            user: "admin".into(),
            password: "secret".into(),
            http_digest: false,
            media2: false,
            named_host: "10.9.9.9".into(),
            topics: vec!["tns1:RuleEngine/CellMotionDetector/Motion"],
            initial: vec![("tns1:RuleEngine/CellMotionDetector/Motion", "IsMotion", false)],
            queue: VecDeque::new(),
            maker: maker.into(),
            model: model.into(),
            serial: "SN0001".into(),
            mac: mac.into(),
            streams: vec![
                "rtsp://10.9.9.9:554/main".into(),
                "rtsp://10.9.9.9:554/sub".into(),
            ],
            down: false,
            subscriptions: 0,
            pulls: 0,
            renewals: 0,
            unsubscribed: 0,
            refused: 0,
            tokens_seen: 0,
            digests_seen: 0,
            snapshots: 0,
            hold: Duration::from_secs(2),
        }
    }
}

pub struct Onvif {
    pub port: u16,
    pub state: Arc<Mutex<OnvifState>>,
    pub events: Arc<Notify>,
    task: JoinHandle<()>,
}

impl Drop for Onvif {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn envelope(body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><env:Envelope xmlns:env=\"http://www.w3.org/2003/05/soap-envelope\" \
         xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:trt=\"http://www.onvif.org/ver10/media/wsdl\" \
         xmlns:tr2=\"http://www.onvif.org/ver20/media/wsdl\" xmlns:tev=\"http://www.onvif.org/ver10/events/wsdl\" \
         xmlns:tt=\"http://www.onvif.org/ver10/schema\" xmlns:wsnt=\"http://docs.oasis-open.org/wsn/b-2\" \
         xmlns:wsa=\"http://www.w3.org/2005/08/addressing\" xmlns:wstop=\"http://docs.oasis-open.org/wsn/t-1\" \
         xmlns:tns1=\"http://www.onvif.org/ver10/topics\"><env:Body>{body}</env:Body></env:Envelope>"
    )
}

fn soap_ok(body: &str) -> Option<Resp> {
    Some(Resp::ok("application/soap+xml; charset=utf-8", envelope(body)))
}

fn not_authorized() -> Option<Resp> {
    Some(Resp {
        status: 400,
        headers: vec![("Content-Type".into(), "application/soap+xml".into())],
        body: envelope(
            "<env:Fault><env:Code><env:Value>env:Sender</env:Value><env:Subcode><env:Value>ter:NotAuthorized</env:Value>\
             </env:Subcode></env:Code><env:Reason><env:Text xml:lang=\"en\">Sender not Authorized</env:Text></env:Reason></env:Fault>",
        )
        .into_bytes(),
    })
}

fn utc(ms: i64) -> String {
    homesm_base::time::format_rfc3339(ms)
}

/// Whether the UsernameToken in `body` is right for the account.
fn token_ok(body: &str, user: &str, password: &str) -> bool {
    let (Some(u), Some(p), Some(n), Some(c)) = (
        between(body, "<wsse:Username>", "</wsse:Username>"),
        between(body, "#PasswordDigest\">", "</wsse:Password>"),
        between(body, "#Base64Binary\">", "</wsse:Nonce>"),
        between(body, "<wsu:Created>", "</wsu:Created>"),
    ) else {
        return false;
    };
    let Ok(nonce) = base64::engine::general_purpose::STANDARD.decode(n) else {
        return false;
    };
    let mut h = Sha1::new();
    h.update(&nonce);
    h.update(c.as_bytes());
    h.update(password.as_bytes());
    let want = base64::engine::general_purpose::STANDARD.encode(h.finalize());
    // The time is the camera's, within a minute.
    let fresh =
        homesm_base::time::parse_rfc3339(c).is_some_and(|t| (t - homesm_base::time::now_ms()).abs() < 60_000);
    u == user && p == want && fresh
}

const REALM: &str = "IP Camera(D1234)";
const NONCE: &str = "4e6f6e63652d6f662d7468652d66616b65";

/// Whether the HTTP digest answer in `auth` is right for the account.
fn digest_ok(auth: &str, method: &str, user: &str, password: &str) -> bool {
    let field = |k: &str| {
        between(auth, &format!("{k}=\""), "\"")
            .map(str::to_owned)
            .or_else(|| between(&format!("{auth},"), &format!("{k}="), ",").map(|s| s.trim().to_owned()))
    };
    let (Some(u), Some(uri), Some(resp), Some(nc), Some(cnonce)) = (
        field("username"),
        field("uri"),
        field("response"),
        field("nc"),
        field("cnonce"),
    ) else {
        return false;
    };
    let md5 = |s: String| hex(&Md5::digest(s.as_bytes()));
    let ha1 = md5(format!("{user}:{REALM}:{password}"));
    let ha2 = md5(format!("{method}:{uri}"));
    let want = md5(format!("{ha1}:{NONCE}:{nc}:{cnonce}:auth:{ha2}"));
    u == user && resp == want && field("realm").as_deref() == Some(REALM)
}

fn challenge() -> Option<Resp> {
    Some(Resp {
        status: 401,
        headers: vec![(
            "WWW-Authenticate".into(),
            format!("Digest realm=\"{REALM}\", qop=\"auth\", nonce=\"{NONCE}\", algorithm=MD5"),
        )],
        body: Vec::new(),
    })
}

fn notification(topic: &str, item: &str, value: bool, op: &str) -> String {
    format!(
        "<wsnt:NotificationMessage><wsnt:Topic Dialect=\"http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet\">{topic}</wsnt:Topic>\
         <wsnt:Message><tt:Message UtcTime=\"{}\" PropertyOperation=\"{op}\"><tt:Source><tt:SimpleItem Name=\"Source\" Value=\"000\"/></tt:Source>\
         <tt:Data><tt:SimpleItem Name=\"{item}\" Value=\"{value}\"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage>",
        utc(homesm_base::time::now_ms())
    )
}

async fn onvif_answer(req: Req, st: Arc<Mutex<OnvifState>>, events: Arc<Notify>, port: u16) -> Option<Resp> {
    let s = lock(&st).clone();
    if s.down {
        return None;
    }
    let b = req.body.as_str();
    let svc = |path: &str| format!("http://{}:{port}{path}", s.named_host);
    // Its pictures always want HTTP digest authentication, as cameras do.
    if req.method == "GET" && req.path == "/onvif/snapshot.jpg?channel=1&size=main" {
        return match req.header("authorization") {
            Some(a) if digest_ok(a, "GET", &s.user, &s.password) => {
                lock(&st).snapshots += 1;
                Some(Resp::jpeg())
            }
            _ => challenge(),
        };
    }
    if b.contains("<GetSystemDateAndTime") {
        let now = homesm_base::time::now_ms();
        let c = homesm_base::time::Civil::from_ms(now, 0);
        return soap_ok(&format!(
            "<tds:GetSystemDateAndTimeResponse><tds:SystemDateAndTime><tt:DateTimeType>NTP</tt:DateTimeType>\
             <tt:UTCDateTime><tt:Time><tt:Hour>{}</tt:Hour><tt:Minute>{}</tt:Minute><tt:Second>{}</tt:Second></tt:Time>\
             <tt:Date><tt:Year>{}</tt:Year><tt:Month>{}</tt:Month><tt:Day>{}</tt:Day></tt:Date></tt:UTCDateTime>\
             </tds:SystemDateAndTime></tds:GetSystemDateAndTimeResponse>",
            c.hour, c.minute, c.second, c.year, c.month, c.day
        ));
    }
    // Every other call needs the account.
    if s.http_digest {
        match req.header("authorization") {
            Some(a) if digest_ok(a, &req.method, &s.user, &s.password) => lock(&st).digests_seen += 1,
            Some(_) => {
                lock(&st).refused += 1;
                return challenge();
            }
            None => return challenge(),
        }
    } else if token_ok(b, &s.user, &s.password) {
        lock(&st).tokens_seen += 1;
    } else {
        lock(&st).refused += 1;
        return not_authorized();
    }
    if b.contains("<GetServices") {
        let mut x = format!(
            "<tds:Service><tds:Namespace>http://www.onvif.org/ver10/device/wsdl</tds:Namespace><tds:XAddr>{}</tds:XAddr></tds:Service>\
             <tds:Service><tds:Namespace>http://www.onvif.org/ver10/media/wsdl</tds:Namespace><tds:XAddr>{}</tds:XAddr></tds:Service>\
             <tds:Service><tds:Namespace>http://www.onvif.org/ver10/events/wsdl</tds:Namespace><tds:XAddr>{}</tds:XAddr></tds:Service>",
            svc("/onvif/device_service"),
            svc("/onvif/media_service"),
            svc("/onvif/event_service")
        );
        if s.media2 {
            x.push_str(&format!(
                "<tds:Service><tds:Namespace>http://www.onvif.org/ver20/media/wsdl</tds:Namespace><tds:XAddr>{}</tds:XAddr></tds:Service>",
                svc("/onvif/media2_service")
            ));
        }
        return soap_ok(&format!("<tds:GetServicesResponse>{x}</tds:GetServicesResponse>"));
    }
    if b.contains("<GetDeviceInformation") {
        return soap_ok(&format!(
            "<tds:GetDeviceInformationResponse><tds:Manufacturer>{}</tds:Manufacturer><tds:Model>{}</tds:Model>\
             <tds:FirmwareVersion>V5.7.3 build 220112</tds:FirmwareVersion><tds:SerialNumber>{}</tds:SerialNumber>\
             <tds:HardwareId>88</tds:HardwareId></tds:GetDeviceInformationResponse>",
            s.maker, s.model, s.serial
        ));
    }
    if b.contains("<GetNetworkInterfaces") {
        return soap_ok(&format!(
            "<tds:GetNetworkInterfacesResponse><tds:NetworkInterfaces token=\"eth0\"><tt:Enabled>true</tt:Enabled>\
             <tt:Info><tt:Name>eth0</tt:Name><tt:HwAddress>{}</tt:HwAddress><tt:MTU>1500</tt:MTU></tt:Info>\
             </tds:NetworkInterfaces></tds:GetNetworkInterfacesResponse>",
            s.mac
        ));
    }
    if b.contains("<GetProfiles") {
        let p = if req.path.contains("media2") { "tr2" } else { "trt" };
        return soap_ok(&format!(
            "<{p}:GetProfilesResponse><{p}:Profiles token=\"Profile_1\" fixed=\"true\"><tt:Name>mainStream</tt:Name></{p}:Profiles>\
             <{p}:Profiles token=\"Profile_2\"><tt:Name>subStream</tt:Name></{p}:Profiles></{p}:GetProfilesResponse>"
        ));
    }
    if b.contains("<GetSnapshotUri") {
        assert!(
            b.contains("<ProfileToken>Profile_1</ProfileToken>"),
            "the main stream's"
        );
        let p = if req.path.contains("media2") { "tr2" } else { "trt" };
        let uri = svc("/onvif/snapshot.jpg?channel=1&amp;size=main");
        return soap_ok(&format!(
            "<{p}:GetSnapshotUriResponse><{p}:MediaUri><tt:Uri>{uri}</tt:Uri></{p}:MediaUri></{p}:GetSnapshotUriResponse>"
        ));
    }
    if b.contains("<GetStreamUri") {
        let i = usize::from(b.contains("Profile_2"));
        let uri = s.streams.get(i).cloned().unwrap_or_default();
        if req.path.contains("media2") {
            assert!(
                b.contains("<Protocol>RtspUnicast</Protocol>"),
                "Media2 asks for RtspUnicast"
            );
            return soap_ok(&format!(
                "<tr2:GetStreamUriResponse><tr2:Uri>{uri}</tr2:Uri></tr2:GetStreamUriResponse>"
            ));
        }
        assert!(b.contains("RTP-Unicast") && b.contains("<Protocol>RTSP</Protocol>"));
        return soap_ok(&format!(
            "<trt:GetStreamUriResponse><trt:MediaUri><tt:Uri>{uri}</tt:Uri><tt:InvalidAfterConnect>false</tt:InvalidAfterConnect>\
             </trt:MediaUri></trt:GetStreamUriResponse>"
        ));
    }
    if b.contains("<GetEventProperties") {
        let mut set = String::new();
        for t in &s.topics {
            let parts: Vec<&str> = t.trim_start_matches("tns1:").split('/').collect();
            let mut open = String::new();
            let mut close = String::new();
            for (i, p) in parts.iter().enumerate() {
                let name = if i == 0 {
                    format!("tns1:{p}")
                } else {
                    (*p).to_owned()
                };
                if i + 1 == parts.len() {
                    open.push_str(&format!(
                        "<{name} wstop:topic=\"true\"><tt:MessageDescription IsProperty=\"true\"/>"
                    ));
                } else {
                    open.push_str(&format!("<{name}>"));
                }
                close.insert_str(0, &format!("</{name}>"));
            }
            set.push_str(&open);
            set.push_str(&close);
        }
        return soap_ok(&format!(
            "<tev:GetEventPropertiesResponse><tev:TopicNamespaceLocation>http://www.onvif.org/onvif/ver10/topics/topicns.xml</tev:TopicNamespaceLocation>\
             <wsnt:FixedTopicSet>true</wsnt:FixedTopicSet><wstop:TopicSet>{set}</wstop:TopicSet></tev:GetEventPropertiesResponse>"
        ));
    }
    let now = homesm_base::time::now_ms();
    if b.contains("<CreatePullPointSubscription") {
        let n = {
            let mut g = lock(&st);
            g.subscriptions += 1;
            g.subscriptions
        };
        // The camera's clock is an hour ahead: only the difference counts.
        let cam = now + 3_600_000;
        return soap_ok(&format!(
            "<tev:CreatePullPointSubscriptionResponse><tev:SubscriptionReference><wsa:Address>{}</wsa:Address></tev:SubscriptionReference>\
             <wsnt:CurrentTime>{}</wsnt:CurrentTime><wsnt:TerminationTime>{}</wsnt:TerminationTime></tev:CreatePullPointSubscriptionResponse>",
            svc(&format!("/onvif/subscription?Idx={n}")),
            utc(cam),
            utc(cam + 600_000)
        ));
    }
    if req.path.starts_with("/onvif/subscription") {
        assert!(b.contains("<a:To"), "a pull point's calls are addressed");
        if b.contains("<PullMessages") {
            assert!(b.contains("<Timeout>PT60S</Timeout>") && b.contains("<MessageLimit>32</MessageLimit>"));
            let first = {
                let mut g = lock(&st);
                g.pulls += 1;
                g.pulls == 1
            };
            let mut msgs = String::new();
            if first {
                for (t, i, v) in &s.initial {
                    msgs.push_str(&notification(t, i, *v, "Initialized"));
                }
            }
            if msgs.is_empty() && lock(&st).queue.is_empty() {
                let _ = tokio::time::timeout(s.hold, events.notified()).await;
            }
            if lock(&st).down {
                return None;
            }
            while let Some((t, i, v)) = lock(&st).queue.pop_front() {
                msgs.push_str(&notification(t, i, v, "Changed"));
            }
            return soap_ok(&format!(
                "<tev:PullMessagesResponse><tev:CurrentTime>{}</tev:CurrentTime><tev:TerminationTime>{}</tev:TerminationTime>{msgs}</tev:PullMessagesResponse>",
                utc(now),
                utc(now + 600_000)
            ));
        }
        if b.contains("<Renew") {
            lock(&st).renewals += 1;
            return soap_ok(&format!(
                "<wsnt:RenewResponse><wsnt:TerminationTime>{}</wsnt:TerminationTime><wsnt:CurrentTime>{}</wsnt:CurrentTime></wsnt:RenewResponse>",
                utc(now + 600_000),
                utc(now)
            ));
        }
        if b.contains("<Unsubscribe") {
            lock(&st).unsubscribed += 1;
            return soap_ok("<wsnt:UnsubscribeResponse/>");
        }
    }
    Some(Resp::status(400, "unknown call"))
}

impl Onvif {
    pub async fn start(state: OnvifState) -> Onvif {
        Onvif::start_on(state, 0).await
    }

    pub async fn start_on(state: OnvifState, port: u16) -> Onvif {
        let l = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let port = l.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(state));
        let events = Arc::new(Notify::new());
        let (st, ev) = (state.clone(), events.clone());
        let handler: Handler = Arc::new(move |req| {
            let (st, ev) = (st.clone(), ev.clone());
            Box::pin(async move {
                if req.path.starts_with("/cgi-bin/") {
                    return Some(Resp::status(404, "not found"));
                }
                onvif_answer(req, st, ev, port).await
            })
        });
        let task = serve(l, None, handler);
        Onvif {
            port,
            state,
            events,
            task,
        }
    }

    /// The camera reports an event.
    pub fn push(&self, topic: &'static str, item: &'static str, value: bool) {
        lock(&self.state).queue.push_back((topic, item, value));
        self.events.notify_waiters();
    }

    pub fn device_service(&self) -> String {
        format!("http://127.0.0.1:{}/onvif/device_service", self.port)
    }
}

// ---------------------------------------------------------------- Reolink

#[derive(Debug, Clone)]
pub struct ReolinkState {
    pub user: String,
    pub password: String,
    pub model: String,
    pub name: String,
    pub mac: String,
    pub tokens: Vec<String>,
    pub logins: usize,
    pub logouts: usize,
    pub refused: usize,
    pub white_on: bool,
    pub bright: i64,
    pub siren_on: bool,
    pub siren_log: Vec<bool>,
    pub onvif_port: u16,
    pub onvif_on: bool,
    pub rtsp_on: bool,
    pub set_net_port: Option<Value>,
    pub people: bool,
    pub vehicle: bool,
    pub spotlight: bool,
    pub siren: bool,
    pub commands: Vec<String>,
    /// Still pictures taken (`Snap`).
    pub snaps: usize,
}

impl ReolinkState {
    pub fn new(onvif_port: u16) -> ReolinkState {
        ReolinkState {
            user: "admin".into(),
            password: "secret".into(),
            model: "RLC-811A".into(),
            name: "Drive".into(),
            mac: "EC:71:DB:12:34:56".into(),
            tokens: Vec::new(),
            logins: 0,
            logouts: 0,
            refused: 0,
            white_on: false,
            bright: 80,
            siren_on: false,
            siren_log: Vec::new(),
            onvif_port,
            onvif_on: true,
            rtsp_on: true,
            set_net_port: None,
            people: true,
            vehicle: true,
            spotlight: true,
            siren: true,
            commands: Vec::new(),
            snaps: 0,
        }
    }
}

pub struct Reolink {
    pub port: u16,
    pub state: Arc<Mutex<ReolinkState>>,
    task: JoinHandle<()>,
}

impl Drop for Reolink {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn reolink_answer(req: &Req, st: &Arc<Mutex<ReolinkState>>) -> Resp {
    let query = req.path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let q = |k: &str| {
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
            .unwrap_or("")
            .to_owned()
    };
    let Ok(Value::Array(cmds)) = serde_json::from_str::<Value>(&req.body) else {
        return Resp::status(400, "not JSON");
    };
    let mut g = lock(st);
    let first = cmds.first().and_then(|c| c["cmd"].as_str()).unwrap_or("");
    if first == "Login" {
        let u = &cmds[0]["param"]["User"];
        if u["userName"] == g.user.as_str() && u["password"] == g.password.as_str() {
            g.logins += 1;
            let t = format!("tok{}", g.logins);
            g.tokens.push(t.clone());
            let a = json!([{ "cmd": "Login", "code": 0, "value": { "Token": { "leaseTime": 3600, "name": t } } }]);
            return Resp::ok("application/json", a.to_string());
        }
        g.refused += 1;
        let a = json!([{ "cmd": "Login", "code": 1, "error": { "detail": "login failed", "rspCode": -7 } }]);
        return Resp::ok("application/json", a.to_string());
    }
    let token = q("token");
    if !g.tokens.contains(&token) {
        // As Reolink's cameras answer an unknown token.
        return Resp::ok(
            "text/html",
            "[ { \"cmd\" : \"Unknown\", \"code\" : 1, \"error\" : { \"detail\" : \"please login first\", \"rspCode\" : -6 } } ]".into(),
        );
    }
    let mut out = Vec::new();
    for c in &cmds {
        let cmd = c["cmd"].as_str().unwrap_or("").to_owned();
        g.commands.push(cmd.clone());
        let p = &c["param"];
        let ok = |v: Value| json!({ "cmd": cmd, "code": 0, "value": v });
        let set_ok = || json!({ "cmd": cmd, "code": 0, "value": { "rspCode": 200 } });
        let refuse = || json!({ "cmd": cmd, "code": 1, "error": { "detail": "not support", "rspCode": -9 } });
        out.push(match cmd.as_str() {
            "Logout" => {
                g.logouts += 1;
                g.tokens.retain(|t| *t != token);
                set_ok()
            }
            "GetDevInfo" => ok(json!({ "DevInfo": { "model": g.model, "name": g.name, "serial": "00000000123456",
                "firmVer": "v3.1.0.2368_23062508", "hardVer": "IPC_523128M8MP", "channelNum": 1, "type": "IPC", "exactType": "IPC" } })),
            "GetLocalLink" => ok(json!({ "LocalLink": { "mac": g.mac, "type": "DHCP" } })),
            "GetNetPort" => ok(json!({ "NetPort": { "httpPort": 80, "httpsPort": 443, "mediaPort": 9000,
                "onvifPort": g.onvif_port, "rtmpPort": 1935, "rtspPort": 554,
                "onvifEnable": u8::from(g.onvif_on), "rtspEnable": u8::from(g.rtsp_on), "rtmpEnable": 0 } })),
            "SetNetPort" => {
                let np = p["NetPort"].clone();
                g.onvif_on = np["onvifEnable"] == 1;
                g.rtsp_on = np["rtspEnable"] == 1;
                g.set_net_port = Some(np);
                set_ok()
            }
            "GetAbility" => {
                let mut chn = json!({ "mainEncType": { "ver": 0 } });
                if g.spotlight {
                    chn["floodLight"] = json!({ "ver": 1 });
                }
                if g.siren {
                    chn["supportAudioAlarm"] = json!({ "ver": 1 });
                }
                ok(json!({ "Ability": { "rtsp": { "ver": 2 }, "abilityChn": [chn] } }))
            }
            "GetMdState" => ok(json!({ "state": 0 })),
            "GetAiState" => ok(json!({ "channel": 0,
                "people": { "alarm_state": 0, "support": u8::from(g.people) },
                "vehicle": { "alarm_state": 0, "support": u8::from(g.vehicle) },
                "dog_cat": { "alarm_state": 0, "support": 0 },
                "face": { "alarm_state": 0, "support": 0 } })),
            // This firmware has no GetEvents.
            "GetEvents" => refuse(),
            "GetWhiteLed" if g.spotlight => ok(json!({ "WhiteLed": { "channel": 0, "state": u8::from(g.white_on), "bright": g.bright, "mode": 1 } })),
            "SetWhiteLed" if g.spotlight => {
                let w = &p["WhiteLed"];
                g.white_on = w["state"] == 1;
                if let Some(b) = w["bright"].as_i64() {
                    g.bright = b;
                }
                set_ok()
            }
            "AudioAlarmPlay" if g.siren => {
                assert_eq!(p["alarm_mode"], "manul");
                g.siren_on = p["manual_switch"] == 1;
                let on = g.siren_on;
                g.siren_log.push(on);
                set_ok()
            }
            _ => refuse(),
        });
    }
    Resp::ok("application/json", Value::Array(out).to_string())
}

/// `Snap`: the picture for a known token, else Reolink's answer to an
/// unknown one.
fn reolink_snap(req: &Req, st: &Arc<Mutex<ReolinkState>>) -> Resp {
    let token = req
        .path
        .split('&')
        .find_map(|kv| kv.strip_prefix("token="))
        .unwrap_or("")
        .to_owned();
    let mut g = lock(st);
    if !g.tokens.contains(&token) {
        return Resp::ok(
            "text/html",
            "[ { \"cmd\" : \"Snap\", \"code\" : 1, \"error\" : { \"detail\" : \"please login first\", \"rspCode\" : -6 } } ]".into(),
        );
    }
    g.snaps += 1;
    Resp::jpeg()
}

impl Reolink {
    /// A Reolink camera's API on its own port, plain HTTP or HTTPS with
    /// `tls`.
    pub async fn start(state: ReolinkState, tls: Option<TlsAcceptor>) -> Reolink {
        Reolink::start_on(state, tls, 0).await
    }

    pub async fn start_on(state: ReolinkState, tls: Option<TlsAcceptor>, port: u16) -> Reolink {
        let l = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let port = l.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(state));
        let st = state.clone();
        let handler: Handler = Arc::new(move |req| {
            let st = st.clone();
            Box::pin(async move {
                if req.method == "GET" && req.path.starts_with("/cgi-bin/api.cgi?cmd=Snap&channel=0&rs=") {
                    return Some(reolink_snap(&req, &st));
                }
                if req.method != "POST" || !req.path.starts_with("/cgi-bin/api.cgi?") {
                    return Some(Resp::status(404, "not found"));
                }
                Some(reolink_answer(&req, &st))
            })
        });
        let task = serve(l, tls, handler);
        Reolink { port, state, task }
    }
}

/// A TLS acceptor with a certificate made for the test.
pub fn acceptor(name: &str) -> (TlsAcceptor, String) {
    let id = homesm_tv::identity::generate(name).unwrap();
    let config = homesm_tls::Link::Outside
        .server()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(id.cert.clone())],
            PrivateKeyDer::Pkcs8(id.key.clone().into()),
        )
        .unwrap();
    let pin = hex(&<sha2::Sha256 as sha2::Digest>::digest(&id.cert));
    (TlsAcceptor::from(Arc::new(config)), pin)
}

// ---------------------------------------------------------------- WS-Discovery

/// Answers every probe with a `ProbeMatches` for each of `devices` (its
/// device service, its name, its hardware). Returns its port.
pub async fn discovery(devices: Vec<(String, &'static str, &'static str)>) -> (u16, Arc<Mutex<usize>>) {
    let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = s.local_addr().unwrap().port();
    let probes = Arc::new(Mutex::new(0usize));
    let seen = probes.clone();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 8192];
        loop {
            let Ok((n, from)) = s.recv_from(&mut buf).await else {
                return;
            };
            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
            if !text.contains("/discovery/Probe</w:Action>") {
                continue;
            }
            *lock(&seen) += 1;
            let id = between(&text, "<w:MessageID>", "</w:MessageID>")
                .unwrap_or("")
                .to_owned();
            for (i, (xaddr, name, hw)) in devices.iter().enumerate() {
                let answer = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><SOAP-ENV:Envelope xmlns:SOAP-ENV=\"http://www.w3.org/2003/05/soap-envelope\" \
                     xmlns:wsa=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" xmlns:d=\"http://schemas.xmlsoap.org/ws/2005/04/discovery\">\
                     <SOAP-ENV:Header><wsa:MessageID>uuid:answer-{i}</wsa:MessageID><wsa:RelatesTo>{id}</wsa:RelatesTo>\
                     <wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/ProbeMatches</wsa:Action></SOAP-ENV:Header>\
                     <SOAP-ENV:Body><d:ProbeMatches><d:ProbeMatch><wsa:EndpointReference><wsa:Address>urn:uuid:fake-{i}</wsa:Address></wsa:EndpointReference>\
                     <d:Types>dn:NetworkVideoTransmitter</d:Types><d:Scopes>onvif://www.onvif.org/type/video_encoder \
                     onvif://www.onvif.org/name/{name} onvif://www.onvif.org/hardware/{hw}</d:Scopes><d:XAddrs>{xaddr}</d:XAddrs>\
                     <d:MetadataVersion>1</d:MetadataVersion></d:ProbeMatch></d:ProbeMatches></SOAP-ENV:Body></SOAP-ENV:Envelope>"
                );
                let _ = s.send_to(answer.as_bytes(), from).await;
            }
        }
    });
    (port, probes)
}

// ---------------------------------------------------------------- A camera by its address

/// What a camera that gives its still picture at an address records.
#[derive(Debug, Clone)]
pub struct StillState {
    pub user: String,
    pub password: String,
    /// Pictures given.
    pub pictures: usize,
    /// Answers with a wrong login.
    pub refused: usize,
    pub digests_seen: usize,
    pub basic_seen: usize,
}

impl StillState {
    pub fn new() -> StillState {
        StillState {
            user: "admin".into(),
            password: "secret".into(),
            pictures: 0,
            refused: 0,
            digests_seen: 0,
            basic_seen: 0,
        }
    }
}

/// A camera that gives a still picture at addresses of its own, as cheap
/// cameras' web servers do: `/cgi-bin/snapshot.cgi?channel=1` with HTTP
/// digest authentication (MD5, `qop=auth`), `/basic.jpg` with HTTP Basic,
/// `/open.jpg` without a login; and `/index.html` (a web page),
/// `/still.png` (a PNG) and `/video.mjpg` (an MJPEG stream) that are no
/// JPEG. Anything else is 404.
pub struct Still {
    pub port: u16,
    pub state: Arc<Mutex<StillState>>,
    task: JoinHandle<()>,
}

impl Drop for Still {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A PNG's signature and the start of its header.
pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

fn still_answer(req: &Req, st: &Arc<Mutex<StillState>>) -> Resp {
    let mut s = lock(st);
    let auth = req.header("Authorization").unwrap_or("").to_owned();
    if req.method != "GET" {
        return Resp::status(404, "not found");
    }
    match req.path.as_str() {
        "/cgi-bin/snapshot.cgi?channel=1" => {
            if auth.starts_with("Digest ") {
                s.digests_seen += 1;
                if digest_ok(&auth, "GET", &s.user, &s.password) {
                    s.pictures += 1;
                    return Resp::jpeg();
                }
                s.refused += 1;
            }
            challenge().unwrap()
        }
        "/basic.jpg" => {
            if auth.starts_with("Basic ") {
                s.basic_seen += 1;
                let want =
                    base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", s.user, s.password));
                if auth == format!("Basic {want}") {
                    s.pictures += 1;
                    return Resp::jpeg();
                }
                s.refused += 1;
            }
            Resp {
                status: 401,
                headers: vec![("WWW-Authenticate".into(), "Basic realm=\"IP Camera\"".into())],
                body: Vec::new(),
            }
        }
        "/open.jpg" => {
            s.pictures += 1;
            Resp::jpeg()
        }
        "/index.html" => Resp::ok(
            "text/html",
            "<!DOCTYPE html><html><body>Live view</body></html>".into(),
        ),
        "/still.png" => Resp {
            status: 200,
            headers: vec![("Content-Type".into(), "image/png".into())],
            body: PNG.to_vec(),
        },
        "/video.mjpg" => {
            let mut body = b"--frame\r\nContent-Type: image/jpeg\r\n\r\n".to_vec();
            body.extend_from_slice(JPEG);
            Resp {
                status: 200,
                headers: vec![(
                    "Content-Type".into(),
                    "multipart/x-mixed-replace; boundary=frame".into(),
                )],
                body,
            }
        }
        _ => Resp::status(404, "not found"),
    }
}

impl Still {
    /// The camera's web server on its own port, plain HTTP or HTTPS with
    /// `tls`.
    pub async fn start(tls: Option<TlsAcceptor>) -> Still {
        Still::start_on(StillState::new(), tls, 0).await
    }

    pub async fn start_on(state: StillState, tls: Option<TlsAcceptor>, port: u16) -> Still {
        // The listener of a camera just dropped goes when its task is
        // dropped, at the runtime's next turn.
        let mut tries = 0;
        let l = loop {
            match TcpListener::bind(("127.0.0.1", port)).await {
                Ok(l) => break l,
                Err(_) if tries < 40 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(e) => panic!("port {port}: {e}"),
            }
        };
        let port = l.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(state));
        let st = state.clone();
        let handler: Handler = Arc::new(move |req| {
            let st = st.clone();
            Box::pin(async move { Some(still_answer(&req, &st)) })
        });
        let task = serve(l, tls, handler);
        Still { port, state, task }
    }
}

/// A stream's port: it accepts connections, and counts them and the bytes
/// sent on them (the module's check sends none).
pub struct StreamPort {
    pub port: u16,
    /// Connections accepted, and bytes read from them.
    pub seen: Arc<Mutex<(usize, usize)>>,
    task: JoinHandle<()>,
}

impl Drop for StreamPort {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl StreamPort {
    pub async fn start() -> StreamPort {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new((0usize, 0usize)));
        let s2 = seen.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut tcp, _)) = l.accept().await else {
                    return;
                };
                lock(&s2).0 += 1;
                let s3 = s2.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let _ = tokio::time::timeout(Duration::from_secs(5), tcp.read_to_end(&mut buf)).await;
                    lock(&s3).1 += buf.len();
                });
            }
        });
        StreamPort { port, seen, task }
    }
}
