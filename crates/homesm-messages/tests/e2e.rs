//! The messages module end to end, against fakes of every service on this
//! machine: Telegram's Bot API, Slack's Web API and Socket Mode, a Teams
//! workflow's webhook, a Matrix homeserver, a web address, and a mail
//! server with TLS and with STARTTLS (a certificate of a test root the
//! module is told to trust). This test is the core: it sets channels up,
//! sends messages as `messaging.send`, as a notification's fan-out does,
//! and reads the answers. Pictures come from a fake of a camera module's
//! address on this machine and are attached where the service takes them:
//! Telegram's `sendPhoto`, Matrix's media upload, a MIME part of an email,
//! ntfy's attachment and Pushover's.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as Ws;

const TG_TOKEN: &str = "123456789:AAE-goodtoken_0123456789abcdef";
const SLACK_BOT: &str = "xoxb-good-bot-token";
const SLACK_APP: &str = "xapp-good-app-token";
const MX_TOKEN: &str = "syt_good_matrix_token";
const SMTP_USER: &str = "home@example.org";
const SMTP_PASSWORD: &str = "mail-password-123";
const NTFY_TOKEN: &str = "tk_goodntfytoken0123456789abcd";
const NTFY_TOPIC: &str = "homesm_test_topic_7f3k";
const NTFY_REPLY: &str = "homesm_test_reply_9q2m";
const PO_TOKEN: &str = "azGDORePK8gMaC0QOYAMyEEuzJnyUi";
const PO_USER: &str = "uQiRzpo4DXghDmr9QzzfQu27cmVRsG";
const PO_RECEIPT: &str = "rcpt7bLkq2Vd9Xw4Hn8Ts3Gm6Fj1Za";

// ---------------------------------------------------------------- a picture

/// The picture a fake camera module serves: a JPEG's markers around bytes
/// that are no text.
const PICTURE: &[u8] = &[
    0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x80, 0xFE, 0xFF, 0xD9,
];

/// Serves [`PICTURE`] at one address on this machine, as the camera module
/// does, and answers 404 elsewhere.
async fn picture_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/p/q3vk7m2x9c4h8n1t.jpg", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let Some(req) = read_request(&mut s).await else {
                    return;
                };
                let answer = if req.path == "/p/q3vk7m2x9c4h8n1t.jpg" {
                    (
                        200,
                        vec![("Content-Type".into(), "image/jpeg".into())],
                        PICTURE.to_vec(),
                    )
                } else {
                    (404, vec![], Vec::new())
                };
                write_answer(&mut s, answer).await;
            });
        }
    });
    address
}

/// A part of a `multipart/form-data` body.
#[derive(Debug)]
struct FormPart {
    name: String,
    filename: Option<String>,
    content_type: Option<String>,
    data: Vec<u8>,
}

fn form_parts(req: &Seen) -> Vec<FormPart> {
    let ct = req.header("content-type").unwrap();
    let boundary = format!("--{}", ct.split_once("boundary=").unwrap().1);
    let b = &req.body;
    let mut starts: Vec<usize> = Vec::new();
    let mut i = 0;
    while let Some(at) = b[i..]
        .windows(boundary.len())
        .position(|w| w == boundary.as_bytes())
    {
        starts.push(i + at);
        i += at + boundary.len();
    }
    let mut out = Vec::new();
    for w in starts.windows(2) {
        let part = &b[w[0] + boundary.len() + 2..w[1] - 2];
        let end = part.windows(4).position(|x| x == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&part[..end]).to_string();
        let quoted = |k: &str| {
            head.split(&format!("{k}=\""))
                .nth(1)
                .map(|r| r.split('"').next().unwrap().to_owned())
        };
        out.push(FormPart {
            name: quoted("name").unwrap(),
            filename: quoted("filename"),
            content_type: head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Type: "))
                .map(str::to_owned),
            data: part[end + 4..].to_vec(),
        });
    }
    assert!(
        b.ends_with(format!("{boundary}--\r\n").as_bytes()),
        "the form ends"
    );
    out
}

fn field(parts: &[FormPart], name: &str) -> String {
    let p = parts
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no field {name}"));
    String::from_utf8(p.data.clone()).unwrap()
}

/// A header's encoded words (RFC 2047, base64) read back.
fn decoded(h: &str) -> String {
    h.split(' ')
        .map(
            |w| match w.strip_prefix("=?UTF-8?B?").and_then(|r| r.strip_suffix("?=")) {
                Some(b) => String::from_utf8(BASE64_STANDARD.decode(b).unwrap()).unwrap(),
                None => w.to_owned(),
            },
        )
        .collect::<Vec<_>>()
        .join(if h.starts_with("=?") { "" } else { " " })
}

// ---------------------------------------------------------------- an HTTP fake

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
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

#[derive(Default)]
struct State {
    seen: Vec<Seen>,
    tg_updates: Vec<Value>,
    tg_next_update: i64,
    tg_next_message: i64,
    /// Telegram answers this text once with 429 (retry after 1 s).
    tg_busy_once: Option<String>,
    mx_events: Vec<Value>,
    mx_batch: i64,
    mx_next_event: i64,
    teams_fail_once: bool,
    /// The address of the fake Slack socket.
    socket: String,
    /// When Pushover's receipt was read, and the read that finds it
    /// acknowledged.
    po_reads: Vec<std::time::Instant>,
    po_ack_on_read: usize,
}

#[derive(Clone)]
struct Fake {
    url: String,
    state: Arc<Mutex<State>>,
}

type Answer = (u16, Vec<(String, String)>, Vec<u8>);

fn json_answer(status: u16, v: Value) -> Answer {
    (
        status,
        vec![("Content-Type".into(), "application/json".into())],
        serde_json::to_vec(&v).unwrap(),
    )
}

/// One HTTP/1.1 request: its head and a body of `Content-Length`.
async fn read_request(s: &mut tokio::net::TcpStream) -> Option<Seen> {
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

async fn write_answer(s: &mut tokio::net::TcpStream, (status, headers, body): Answer) {
    let mut out = format!("HTTP/1.1 {status} X\r\n");
    for (n, v) in headers {
        out.push_str(&format!("{n}: {v}\r\n"));
    }
    out.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let _ = s.write_all(out.as_bytes()).await;
    let _ = s.write_all(&body).await;
    let _ = s.shutdown().await;
}

impl Fake {
    async fn start() -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let fake = Fake {
            url,
            state: Arc::new(Mutex::new(State {
                tg_next_update: 100,
                tg_next_message: 500,
                mx_batch: 1,
                mx_next_event: 1,
                ..Default::default()
            })),
        };
        let f = fake.clone();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = listener.accept().await else {
                    return;
                };
                let f = f.clone();
                tokio::spawn(async move { f.serve(s).await });
            }
        });
        fake
    }

    async fn serve(&self, mut s: tokio::net::TcpStream) {
        let Some(req) = read_request(&mut s).await else {
            return;
        };
        self.state.lock().unwrap().seen.push(req.clone());
        let answer = self.answer(&req).await;
        write_answer(&mut s, answer).await;
    }

    async fn answer(&self, req: &Seen) -> Answer {
        let p = req.path.as_str();
        if let Some(rest) = p.strip_prefix("/bot") {
            let (token, method) = rest.split_once('/').unwrap_or_default();
            if token != TG_TOKEN {
                return json_answer(
                    401,
                    json!({"ok": false, "error_code": 401, "description": "Unauthorized"}),
                );
            }
            if method == "sendPhoto" {
                assert!(
                    req.header("content-type")
                        .unwrap()
                        .starts_with("multipart/form-data")
                );
                let mut st = self.state.lock().unwrap();
                st.tg_next_message += 1;
                return json_answer(
                    200,
                    json!({"ok": true, "result": {"message_id": st.tg_next_message, "photo": []}}),
                );
            }
            return self.telegram(method, &req.json()).await;
        }
        if let Some(method) = p.strip_prefix("/api/") {
            return self.slack(method, req);
        }
        if p == "/slack-hook" {
            return (200, vec![], b"ok".to_vec());
        }
        if p == "/teams-hook" {
            let fail = std::mem::take(&mut self.state.lock().unwrap().teams_fail_once);
            return if fail {
                (503, vec![], b"busy".to_vec())
            } else {
                (202, vec![], Vec::new())
            };
        }
        if p.starts_with("/hook") {
            return (204, vec![], Vec::new());
        }
        if p.starts_with("/svc/v1/") {
            // A web service of one's own: it says what it was sent, or 404.
            if p.starts_with("/svc/v1/missing") {
                return (404, vec![], b"{\"error\": \"no such room\"}".to_vec());
            }
            let said = json!({ "method": req.method, "path": p, "body": String::from_utf8_lossy(&req.body) });
            return (
                200,
                vec![("content-type".into(), "application/json".into())],
                said.to_string().into_bytes(),
            );
        }
        if p == "/.well-known/matrix/client" {
            return (404, vec![], Vec::new());
        }
        if p.starts_with("/_matrix/") {
            return self.matrix(req).await;
        }
        if let Some(rest) = p.strip_prefix("/1/") {
            return self.pushover(rest, req);
        }
        (404, Vec::new(), b"not here".to_vec())
    }

    /// Pushover's API: users/validate, messages, receipts.
    fn pushover(&self, path: &str, req: &Seen) -> Answer {
        let b = req.json();
        let bad_token = json_answer(
            400,
            json!({"token": "invalid", "errors": ["application token is invalid"], "status": 0, "request": "r0"}),
        );
        match path {
            "users/validate.json" => {
                if b["token"] != PO_TOKEN {
                    return bad_token;
                }
                if b["user"] != PO_USER {
                    return json_answer(
                        400,
                        json!({"user": "invalid", "errors": ["user key is invalid"], "status": 0, "request": "r1"}),
                    );
                }
                json_answer(
                    200,
                    json!({"status": 1, "group": 0, "devices": ["pixel7", "ipad"], "licenses": ["Android"], "request": "r2"}),
                )
            }
            "messages.json" => {
                if b["token"] != PO_TOKEN {
                    return bad_token;
                }
                if b["message"].as_str().unwrap_or_default().contains("refuse me") {
                    return json_answer(
                        400,
                        json!({"errors": ["user has exceeded their quota"], "status": 0, "request": "r3"}),
                    );
                }
                if b["priority"] == 2 {
                    return json_answer(200, json!({"status": 1, "request": "r4", "receipt": PO_RECEIPT}));
                }
                json_answer(200, json!({"status": 1, "request": "r5"}))
            }
            p if p.starts_with(&format!("receipts/{PO_RECEIPT}.json?token=")) => {
                if !p.ends_with(PO_TOKEN) {
                    return bad_token;
                }
                let mut st = self.state.lock().unwrap();
                st.po_reads.push(std::time::Instant::now());
                let ack = st.po_reads.len() >= st.po_ack_on_read;
                json_answer(
                    200,
                    json!({"status": 1, "acknowledged": i32::from(ack), "acknowledged_at": if ack { 1783342871 } else { 0 },
                        "acknowledged_by": if ack { PO_USER } else { "" }, "acknowledged_by_device": if ack { "pixel7" } else { "" },
                        "last_delivered_at": 1783342811, "expired": 0, "expires_at": 1783344611,
                        "called_back": 0, "called_back_at": 0, "request": "r6"}),
                )
            }
            _ => json_answer(404, json!({"errors": ["not found"], "status": 0})),
        }
    }

    async fn telegram(&self, method: &str, b: &Value) -> Answer {
        match method {
            "getMe" => json_answer(
                200,
                json!({"ok": true, "result": {"id": 123456789, "is_bot": true, "first_name": "Home", "username": "home_test_bot"}}),
            ),
            "getUpdates" => {
                let offset = b["offset"].as_i64().unwrap_or(0);
                for _ in 0..30 {
                    let found: Vec<Value> = {
                        let st = self.state.lock().unwrap();
                        st.tg_updates
                            .iter()
                            .filter(|u| u["update_id"].as_i64().unwrap() >= offset)
                            .cloned()
                            .collect()
                    };
                    if !found.is_empty() {
                        return json_answer(200, json!({"ok": true, "result": found}));
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                json_answer(200, json!({"ok": true, "result": []}))
            }
            "sendMessage" => {
                let mut st = self.state.lock().unwrap();
                let text = b["text"].as_str().unwrap_or_default();
                if st.tg_busy_once.as_deref().is_some_and(|t| text.contains(t)) {
                    st.tg_busy_once = None;
                    return json_answer(
                        429,
                        json!({"ok": false, "error_code": 429,
                        "description": "Too Many Requests: retry after 1", "parameters": {"retry_after": 1}}),
                    );
                }
                if text.contains("refuse me") {
                    return json_answer(
                        400,
                        json!({"ok": false, "error_code": 400, "description": "Bad Request: chat not found"}),
                    );
                }
                st.tg_next_message += 1;
                json_answer(
                    200,
                    json!({"ok": true, "result": {"message_id": st.tg_next_message, "chat": {"id": b["chat_id"]}, "text": text}}),
                )
            }
            "answerCallbackQuery" | "editMessageReplyMarkup" => {
                json_answer(200, json!({"ok": true, "result": true}))
            }
            _ => json_answer(
                404,
                json!({"ok": false, "error_code": 404, "description": "Not Found"}),
            ),
        }
    }

    fn slack(&self, method: &str, req: &Seen) -> Answer {
        let auth = req.header("authorization").unwrap_or_default();
        match method {
            "auth.test" if auth == format!("Bearer {SLACK_BOT}") => json_answer(
                200,
                json!({"ok": true, "team": "Brown home", "user": "homesm", "team_id": "T1"}),
            ),
            "apps.connections.open" if auth == format!("Bearer {SLACK_APP}") => {
                let url = self.state.lock().unwrap().socket.clone();
                json_answer(200, json!({"ok": true, "url": url}))
            }
            "chat.postMessage" if auth == format!("Bearer {SLACK_BOT}") => json_answer(
                200,
                json!({"ok": true, "channel": "C0HOME", "ts": "1783342811.000100"}),
            ),
            "chat.update" if auth == format!("Bearer {SLACK_BOT}") => json_answer(200, json!({"ok": true})),
            _ => json_answer(200, json!({"ok": false, "error": "invalid_auth"})),
        }
    }

    async fn matrix(&self, req: &Seen) -> Answer {
        if req.header("authorization") != Some(&format!("Bearer {MX_TOKEN}")) {
            return json_answer(
                401,
                json!({"errcode": "M_UNKNOWN_TOKEN", "error": "Invalid access token"}),
            );
        }
        let p = req.path.as_str();
        if p == "/_matrix/media/v3/upload?filename=picture.jpg" {
            assert_eq!(req.header("content-type"), Some("image/jpeg"));
            return json_answer(200, json!({"content_uri": "mxc://fake.test/pic1"}));
        }
        if p == "/_matrix/client/v3/account/whoami" {
            return json_answer(200, json!({"user_id": "@homesm:fake.test"}));
        }
        if let Some(room) = p.strip_prefix("/_matrix/client/v3/join/") {
            let id = if room.contains("secret") {
                "!secret:fake.test"
            } else {
                "!home:fake.test"
            };
            return json_answer(200, json!({"room_id": id}));
        }
        if p.contains("/state/m.room.encryption/") {
            return if p.contains("secret") {
                json_answer(200, json!({"algorithm": "m.megolm.v1.aes-sha2"}))
            } else {
                json_answer(
                    404,
                    json!({"errcode": "M_NOT_FOUND", "error": "Event not found."}),
                )
            };
        }
        if p.contains("/state/m.room.name/") {
            return json_answer(200, json!({"name": "Home"}));
        }
        if p.contains("/send/m.room.message/") {
            let mut st = self.state.lock().unwrap();
            st.mx_next_event += 1;
            return json_answer(200, json!({"event_id": format!("$e{}", st.mx_next_event)}));
        }
        if p.starts_with("/_matrix/client/v3/sync") {
            let since = p.contains("since=");
            for _ in 0..if since { 30 } else { 1 } {
                let ready = {
                    let mut st = self.state.lock().unwrap();
                    if !since || !st.mx_events.is_empty() {
                        let events: Vec<Value> = if since {
                            std::mem::take(&mut st.mx_events)
                        } else {
                            Vec::new()
                        };
                        st.mx_batch += 1;
                        let batch = format!("s{}", st.mx_batch);
                        Some(json!({"next_batch": batch,
                            "rooms": {"join": {"!home:fake.test": {"timeline": {"events": events}}}}}))
                    } else {
                        None
                    }
                };
                if let Some(v) = ready {
                    return json_answer(200, v);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let mut st = self.state.lock().unwrap();
            st.mx_batch += 1;
            return json_answer(200, json!({"next_batch": format!("s{}", st.mx_batch)}));
        }
        json_answer(
            404,
            json!({"errcode": "M_UNRECOGNIZED", "error": "Unrecognized request"}),
        )
    }

    fn requests(&self, prefix: &str) -> Vec<Seen> {
        self.state
            .lock()
            .unwrap()
            .seen
            .iter()
            .filter(|s| s.path.starts_with(prefix))
            .cloned()
            .collect()
    }

    async fn wait_for(&self, prefix: &str, n: usize) -> Vec<Seen> {
        for _ in 0..300 {
            let r = self.requests(prefix);
            if r.len() >= n {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let all: Vec<String> = self
            .requests("")
            .iter()
            .map(|s| format!("{} {}", s.method, s.path))
            .collect();
        panic!("fewer than {n} requests for {prefix}: {all:#?}");
    }

    fn telegram_update(&self, mut u: Value) {
        let mut st = self.state.lock().unwrap();
        st.tg_next_update += 1;
        u["update_id"] = json!(st.tg_next_update);
        st.tg_updates.push(u);
    }
}

// ---------------------------------------------------------------- Slack's socket

/// A Socket Mode server: says hello, passes on what the test sends, and
/// keeps every acknowledgement.
async fn slack_socket() -> (String, mpsc::Sender<Value>, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/link/?ticket=t1", listener.local_addr().unwrap());
    let (tx, mut rx) = mpsc::channel::<Value>(8);
    let acks = Arc::new(Mutex::new(Vec::new()));
    let acks2 = acks.clone();
    tokio::spawn(async move {
        let Ok((s, _)) = listener.accept().await else {
            return;
        };
        let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
        ws.send(Ws::text(
            json!({"type": "hello", "num_connections": 1}).to_string(),
        ))
        .await
        .unwrap();
        loop {
            tokio::select! {
                Some(v) = rx.recv() => { ws.send(Ws::text(v.to_string())).await.unwrap(); }
                m = ws.next() => match m {
                    Some(Ok(Ws::Text(t))) => acks2.lock().unwrap().push(serde_json::from_str(t.as_str()).unwrap()),
                    Some(Ok(_)) => {}
                    _ => return,
                },
            }
        }
    });
    (url, tx, acks)
}

// ---------------------------------------------------------------- an ntfy server

/// An ntfy server as docs.ntfy.sh describes it: JSON published to the root
/// and plain text to a topic, both kept for `since=`; the JSON stream of
/// topics (chunked, an `open` event, a keepalive every second here); a
/// poll. The topic and reading the reply topic need the access token;
/// anyone may write to the reply topic, as the app's answers come without
/// a login.
#[derive(Clone)]
struct NtfyFake {
    url: String,
    state: Arc<Mutex<NtfyState>>,
}

#[derive(Default)]
struct NtfyState {
    seen: Vec<Seen>,
    messages: Vec<Value>,
    next: u64,
    /// Raised to close every open stream.
    epoch: u64,
}

fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

impl NtfyFake {
    async fn start() -> NtfyFake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake = NtfyFake {
            url: format!("http://{}", listener.local_addr().unwrap()),
            state: Arc::new(Mutex::new(NtfyState::default())),
        };
        let f = fake.clone();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = listener.accept().await else {
                    return;
                };
                let f = f.clone();
                tokio::spawn(async move { f.serve(s).await });
            }
        });
        fake
    }

    fn keep(&self, topic: &str, message: &str, extra: Value) -> Value {
        let mut st = self.state.lock().unwrap();
        st.next += 1;
        let mut m = json!({"id": format!("m{}", st.next), "time": now_s(), "expires": now_s() + 43200,
            "event": "message", "topic": topic, "message": message});
        if let Value::Object(o) = extra {
            for (k, v) in o {
                m[k] = v;
            }
        }
        st.messages.push(m.clone());
        m
    }

    async fn serve(&self, mut s: tokio::net::TcpStream) {
        let Some(req) = read_request(&mut s).await else {
            return;
        };
        self.state.lock().unwrap().seen.push(req.clone());
        let authed = req.header("authorization") == Some(&format!("Bearer {NTFY_TOKEN}"));
        let forbidden = json_answer(
            403,
            json!({"code": 40301, "http": 403, "error": "forbidden", "link": "https://ntfy.sh/docs/publish/#authentication"}),
        );
        let (path, query) = req.path.split_once('?').unwrap_or((&req.path, ""));
        if req.method == "POST" && path == "/" {
            let b = req.json();
            let topic = b["topic"].as_str().unwrap_or_default().to_owned();
            if topic != NTFY_TOPIC || !authed {
                return write_answer(&mut s, forbidden).await;
            }
            let mut extra = b.clone();
            extra.as_object_mut().unwrap().remove("topic");
            let m = self.keep(&topic, b["message"].as_str().unwrap_or("triggered"), extra);
            return write_answer(&mut s, json_answer(200, m)).await;
        }
        if req.method == "PUT" && path == format!("/{NTFY_TOPIC}") && req.header("x-filename").is_some() {
            if !authed {
                return write_answer(&mut s, forbidden).await;
            }
            let message = decoded(req.header("x-message").unwrap_or("triggered"));
            let m = self.keep(
                NTFY_TOPIC,
                &message,
                json!({"attachment": {"name": req.header("x-filename"), "type": "image/jpeg", "size": req.body.len()}}),
            );
            return write_answer(&mut s, json_answer(200, m)).await;
        }
        if req.method == "POST" && path == format!("/{NTFY_REPLY}") {
            let m = self.keep(NTFY_REPLY, &String::from_utf8_lossy(&req.body), json!({}));
            return write_answer(&mut s, json_answer(200, m)).await;
        }
        let Some(topics) = path.strip_prefix('/').and_then(|p| p.strip_suffix("/json")) else {
            return write_answer(
                &mut s,
                json_answer(
                    404,
                    json!({"code": 40401, "http": 404, "error": "page not found"}),
                ),
            )
            .await;
        };
        let topics: Vec<String> = topics.split(',').map(str::to_owned).collect();
        if !authed || topics.iter().any(|t| t != NTFY_REPLY) {
            return write_answer(&mut s, forbidden).await;
        }
        let ours = |m: &Value| topics.iter().any(|t| m["topic"] == json!(t));
        if query.contains("poll=1") {
            let last: Vec<u8> = {
                let st = self.state.lock().unwrap();
                st.messages
                    .iter()
                    .rev()
                    .find(|m| ours(m))
                    .map(|m| format!("{m}\n").into_bytes())
                    .unwrap_or_default()
            };
            return write_answer(&mut s, (200, vec![], last)).await;
        }
        let since: Option<i64> = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("since="))
            .and_then(|v| v.parse().ok());
        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson; charset=utf-8\r\nTransfer-Encoding: chunked\r\n\r\n";
        if s.write_all(head.as_bytes()).await.is_err() {
            return;
        }
        let chunk = |v: &Value| {
            let line = format!("{v}\n");
            format!("{:x}\r\n{line}\r\n", line.len())
        };
        let open = json!({"id": "o1", "time": now_s(), "event": "open", "topic": topics.join(",")});
        let (epoch, mut sent) = {
            let st = self.state.lock().unwrap();
            (st.epoch, st.messages.len())
        };
        let mut out = chunk(&open);
        if let Some(t) = since {
            let st = self.state.lock().unwrap();
            for m in st
                .messages
                .iter()
                .filter(|m| ours(m) && m["time"].as_i64().unwrap() >= t)
            {
                out.push_str(&chunk(m));
            }
        }
        if s.write_all(out.as_bytes()).await.is_err() {
            return;
        }
        let mut ticks = 0u32;
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            ticks += 1;
            let (closed, new): (bool, Vec<Value>) = {
                let st = self.state.lock().unwrap();
                let new = st.messages[sent..].iter().filter(|m| ours(m)).cloned().collect();
                sent = st.messages.len();
                (st.epoch != epoch, new)
            };
            if closed {
                // The connection breaks without the end of the body.
                return;
            }
            let mut out = String::new();
            for m in &new {
                out.push_str(&chunk(m));
            }
            if ticks.is_multiple_of(10) {
                out.push_str(&chunk(
                    &json!({"id": "k", "time": now_s(), "event": "keepalive", "topic": topics.join(",")}),
                ));
            }
            if !out.is_empty() && s.write_all(out.as_bytes()).await.is_err() {
                return;
            }
        }
    }

    fn requests(&self, prefix: &str) -> Vec<Seen> {
        self.state
            .lock()
            .unwrap()
            .seen
            .iter()
            .filter(|s| s.path.starts_with(prefix))
            .cloned()
            .collect()
    }

    async fn wait_for(&self, prefix: &str, n: usize) -> Vec<Seen> {
        for _ in 0..300 {
            let r = self.requests(prefix);
            if r.len() >= n {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("fewer than {n} requests for {prefix}");
    }

    /// Taps a button, as the ntfy app does: its action's request, without
    /// a login.
    async fn tap(&self, action: &Value) {
        assert_eq!(action["action"], "http");
        let client = homesm_modkit::https::Client::new(Vec::new());
        let req = homesm_modkit::https::Request::post(action["url"].as_str().unwrap(), 4096)
            .body("text/plain", action["body"].as_str().unwrap().as_bytes().to_vec());
        let r = client.send(&req).await.unwrap();
        assert_eq!(r.status, 200);
    }
}

// ---------------------------------------------------------------- a mail server

#[derive(Debug, Default, Clone)]
struct Mail {
    dialog: Vec<String>,
    data: String,
}

/// A submission server with TLS from the start, or with STARTTLS; it
/// takes one login and keeps what it was sent.
async fn mail_server(starttls: bool) -> (u16, Arc<Mutex<Vec<Mail>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mails = Arc::new(Mutex::new(Vec::new()));
    let m2 = mails.clone();
    let cert = rustls::pki_types::CertificateDer::from(include_bytes!("certs/server.der").to_vec());
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(include_bytes!("certs/server.key.der").to_vec().into());
    let config = homesm_tls::Link::Outside
        .server()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                return;
            };
            let (acceptor, mails) = (acceptor.clone(), m2.clone());
            tokio::spawn(async move {
                let mut mail = Mail::default();
                if starttls {
                    let mut io = BufReader::new(s);
                    io.write_all(b"220 fake.test ESMTP\r\n").await.unwrap();
                    loop {
                        let line = read_line(&mut io).await;
                        mail.dialog.push(line.clone());
                        if line.starts_with("EHLO") {
                            io.write_all(b"250-fake.test\r\n250-STARTTLS\r\n250 8BITMIME\r\n")
                                .await
                                .unwrap();
                        } else if line == "STARTTLS" {
                            io.write_all(b"220 go ahead\r\n").await.unwrap();
                            break;
                        } else {
                            io.write_all(b"530 STARTTLS first\r\n").await.unwrap();
                        }
                    }
                    let tls = acceptor.accept(io.into_inner()).await.unwrap();
                    smtp_after_tls(BufReader::new(tls), &mut mail, false).await;
                } else {
                    let tls = acceptor.accept(s).await.unwrap();
                    smtp_after_tls(BufReader::new(tls), &mut mail, true).await;
                }
                mails.lock().unwrap().push(mail);
            });
        }
    });
    (port, mails)
}

async fn read_line<S: AsyncRead + Unpin>(io: &mut BufReader<S>) -> String {
    let mut l = String::new();
    let _ = io.read_line(&mut l).await;
    l.trim_end().to_owned()
}

async fn smtp_after_tls<S: AsyncRead + AsyncWrite + Unpin>(
    mut io: BufReader<S>,
    mail: &mut Mail,
    greet: bool,
) {
    if greet {
        io.write_all(b"220 fake.test ESMTP\r\n").await.unwrap();
    }
    loop {
        let line = read_line(&mut io).await;
        if line.is_empty() {
            return;
        }
        mail.dialog.push(line.clone());
        let reply: &[u8] = if line.starts_with("EHLO") {
            b"250-fake.test\r\n250-AUTH LOGIN PLAIN\r\n250 8BITMIME\r\n"
        } else if let Some(t) = line.strip_prefix("AUTH PLAIN ") {
            let plain = String::from_utf8(BASE64_STANDARD.decode(t).unwrap()).unwrap();
            if plain == format!("\0{SMTP_USER}\0{SMTP_PASSWORD}") {
                b"235 2.7.0 Authentication successful\r\n"
            } else {
                b"535 5.7.8 Authentication credentials invalid\r\n"
            }
        } else if line.starts_with("MAIL FROM:") || line.starts_with("RCPT TO:") {
            b"250 OK\r\n"
        } else if line == "DATA" {
            io.write_all(b"354 go on\r\n").await.unwrap();
            loop {
                let l = read_line(&mut io).await;
                if l == "." {
                    break;
                }
                mail.data.push_str(&l);
                mail.data.push('\n');
            }
            b"250 2.0.0 queued as 1\r\n"
        } else if line == "QUIT" {
            io.write_all(b"221 bye\r\n").await.unwrap();
            return;
        } else {
            b"502 no\r\n"
        };
        io.write_all(reply).await.unwrap();
    }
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
            .send(Ws::text(rpc::request(id, method, &params)))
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
            let _ = tokio::time::timeout(Duration::from_secs(15), self.read()).await;
        }
    }

    /// Nothing of this kind arrives for a while.
    async fn none(&mut self, method: &str, pred: impl Fn(&Value) -> bool, for_ms: u64) {
        let until = tokio::time::Instant::now() + Duration::from_millis(for_ms);
        while tokio::time::Instant::now() < until {
            let _ = tokio::time::timeout(Duration::from_millis(100), self.read()).await;
        }
        assert!(
            !self
                .unread
                .iter()
                .any(|&i| self.seen[i].0 == method && pred(&self.seen[i].1)),
            "an unexpected {method}: {:#?}",
            self.seen
        );
    }

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// Runs a set-up to its end: the first form's answer, then the step
    /// that comes by itself after the check.
    async fn set_up(&mut self, flow: &str, choice: Option<&str>, input: Value) -> (String, Value) {
        let s = self.ok("setup.start", json!({"flow": flow})).await;
        let id = s["flow_id"].as_str().unwrap().to_owned();
        if let Some(c) = choice {
            let step = self.step(&id, json!({"choice": c})).await;
            assert_eq!(step["kind"], "form", "{step}");
        }
        let step = self.step(&id, input).await;
        assert_eq!(step["kind"], "progress", "{step}");
        let fid = id.clone();
        let next = self
            .wait("setup.updated", move |p| p["flow_id"] == json!(fid))
            .await;
        (id, next["step"].clone())
    }

    async fn added(&mut self) -> Value {
        let added = self.wait("inventory.changed", |p| p.get("added").is_some()).await;
        added["added"][0].clone()
    }

    async fn send(&mut self, device: &str, op: &str, args: Value) -> Value {
        self.ok(
            "command",
            json!({"op": op, "device": device, "part": "main", "capability": "messaging", "command": "send",
                   "args": args, "deadline_ms": 30000, "cause": {"by": "rule", "id": "test"}}),
        )
        .await;
        let op = op.to_owned();
        self.wait("operation.updated", move |p| {
            p["op"] == json!(op) && matches!(p["state"].as_str(), Some("confirmed" | "failed"))
        })
        .await
    }

    async fn answer(&mut self, device: &str) -> Value {
        let d = device.to_owned();
        let e = self
            .wait("events", move |p| {
                p["events"]
                    .as_array()
                    .is_some_and(|l| l.iter().any(|e| e["device"] == json!(d)))
            })
            .await;
        e["events"][0].clone()
    }
}

fn start(dir: &Path, rest: Vec<String>) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "messages");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    (endpoint, tokio::spawn(homesm_messages::run(args)))
}

async fn begin(endpoint: &str) -> Core {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "messages");
    let flows: Vec<&str> = h["module"]["setup"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        flows,
        [
            "telegram",
            "slack",
            "teams",
            "matrix",
            "email",
            "webhook",
            "web_service",
            "ntfy",
            "pushover"
        ]
    );
    core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    core
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-messages-e2e-{}", homesm_base::ids::random(8)))
}

fn read_file(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join("data").join(name)).unwrap_or_default()
}

// ---------------------------------------------------------------- the tests

#[tokio::test(flavor = "current_thread")]
async fn telegram_a_notification_with_buttons_and_its_answers() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, Vec::new());
    let mut core = begin(&endpoint).await;

    // A token that is not one is asked for again; a refused one ends in an error.
    let s = core.ok("setup.start", json!({"flow": "telegram"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["form"]["order"], json!(["name", "token", "api"]));
    let step = core
        .step(
            &flow,
            json!({"name": "Family", "token": "nonsense", "api": fake.url}),
        )
        .await;
    assert_eq!(step["kind"], "form");
    assert!(step["text"].as_str().unwrap().contains("BotFather"), "{step}");
    assert!(
        step["form"]["properties"]["token"].get("default").is_none(),
        "a secret is never given back"
    );
    let step = core
        .step(
            &flow,
            json!({"name": "Family", "token": "999:AAE-wrongtoken_0123456789ab", "api": fake.url}),
        )
        .await;
    assert_eq!(step["kind"], "progress");
    let f2 = flow.clone();
    let up = core
        .wait("setup.updated", move |p| p["flow_id"] == json!(f2))
        .await;
    assert_eq!(up["step"]["kind"], "error", "{up}");
    assert!(up["step"]["text"].as_str().unwrap().contains("did not accept"));

    // The right token: the bot is found, then /start from the chat.
    let step = core.step(&flow, json!({})).await;
    assert_eq!(step["kind"], "form", "an error step goes back to the form");
    let step = core
        .step(
            &flow,
            json!({"name": "Family", "token": TG_TOKEN, "api": fake.url}),
        )
        .await;
    assert_eq!(step["kind"], "progress");
    let f2 = flow.clone();
    let up = core
        .wait("setup.updated", move |p| p["flow_id"] == json!(f2))
        .await;
    assert_eq!(up["step"]["kind"], "progress");
    assert!(
        up["step"]["text"].as_str().unwrap().contains("@home_test_bot"),
        "{up}"
    );
    fake.wait_for("/bot", 2).await;
    fake.telegram_update(json!({"message": {"message_id": 1, "from": {"id": 7, "is_bot": false, "first_name": "Amy"},
        "chat": {"id": -1001, "type": "supergroup", "title": "Brown family"}, "text": "/start@home_test_bot"}}));
    let f2 = flow.clone();
    let up = core
        .wait("setup.updated", move |p| {
            p["flow_id"] == json!(f2) && p["step"]["kind"] == "done"
        })
        .await;
    assert!(
        up["step"]["text"].as_str().unwrap().contains("Brown family"),
        "{up}"
    );
    let dev = core.added().await;
    let tg = dev["device"].as_str().unwrap().to_owned();
    assert!(tg.starts_with("telegram_"));
    assert_eq!(dev["kind"], "message_channel");
    assert_eq!(dev["maker"], "Telegram");
    assert_eq!(dev["suggested_name"], "Family");
    assert_eq!(dev["parts"][0]["capabilities"][0]["capability"], "messaging");
    assert_eq!(
        dev["parts"][0]["capabilities"][0]["features"],
        json!(["buttons", "replies", "commands", "pictures"])
    );
    let welcome = fake.wait_for(&format!("/bot{TG_TOKEN}/sendMessage"), 1).await;
    assert_eq!(welcome[0].json()["chat_id"], -1001);

    // A notification as the core sends it: title, text, buttons, its id.
    let up = core
        .send(&tg, "op_1", json!({"title": "The washing is done", "text": "Hang it out <now>.",
            "importance": "high", "button_1": "Done", "button_2": "Remind me later", "reference": "n_x7c1m0q2ab"}))
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert_eq!(up["evidence"], "Telegram took the message");
    let sent = fake.requests(&format!("/bot{TG_TOKEN}/sendMessage"));
    let b = sent.last().unwrap().json();
    assert_eq!(b["parse_mode"], "HTML");
    assert_eq!(
        b["text"],
        "<b>\u{26a0}\u{fe0f} The washing is done</b>\nHang it out &lt;now&gt;."
    );
    let keys = &b["reply_markup"]["inline_keyboard"];
    assert_eq!(
        keys[0][0],
        json!({"text": "Done", "callback_data": "1|n_x7c1m0q2ab"})
    );
    assert_eq!(keys[1][0]["callback_data"], "2|n_x7c1m0q2ab");
    let message_id = 502;

    // Bo presses the second button: the answer, once.
    let press = |by: &str| {
        json!({"callback_query": {"id": format!("q-{by}"), "from": {"id": 8, "first_name": by, "username": by.to_lowercase()},
            "message": {"message_id": message_id, "chat": {"id": -1001}}, "data": "2|n_x7c1m0q2ab"}})
    };
    fake.telegram_update(press("Bo"));
    let e = core.answer(&tg).await;
    assert_eq!(
        (e["capability"].as_str(), e["event"].as_str()),
        (Some("messaging"), Some("answered"))
    );
    assert_eq!(
        e["data"],
        json!({"button": 2.0, "text": "Remind me later", "by": "Bo (@bo)", "reference": "n_x7c1m0q2ab"})
    );
    let acks = fake
        .wait_for(&format!("/bot{TG_TOKEN}/editMessageReplyMarkup"), 1)
        .await;
    assert_eq!(acks[0].json()["message_id"], message_id);
    assert_eq!(acks[0].json()["reply_markup"]["inline_keyboard"], json!([]));
    assert!(
        !fake
            .requests(&format!("/bot{TG_TOKEN}/answerCallbackQuery"))
            .is_empty()
    );
    fake.telegram_update(press("Cy"));
    core.none("events", |_| true, 800).await;

    // A command of the chat's own: its word, for the core to run.
    fake.telegram_update(
        json!({"message": {"message_id": 601, "from": {"id": 8, "is_bot": false, "first_name": "Bo"},
        "chat": {"id": -1001, "type": "group", "title": "Family"}, "text": "/Lights_off@home_bot"}}),
    );
    let e = core.answer(&tg).await;
    assert_eq!(
        (e["capability"].as_str(), e["event"].as_str()),
        (Some("messaging"), Some("command")),
        "{e}"
    );
    assert_eq!(e["data"], json!({"text": "lights_off", "by": "Bo"}));

    // A message in words, not a reply: it answers the last open message with buttons.
    core.send(
        &tg,
        "op_2",
        json!({"text": "Close the windows?", "button_1": "Yes", "button_2": "No", "reference": "windows"}),
    )
    .await;
    fake.telegram_update(
        json!({"message": {"message_id": 9, "from": {"id": 7, "is_bot": false, "first_name": "Amy"},
        "chat": {"id": -1001, "type": "supergroup", "title": "Brown family"}, "text": "no"}}),
    );
    let e = core.answer(&tg).await;
    assert_eq!(
        e["data"],
        json!({"button": 2.0, "text": "No", "by": "Amy", "reference": "windows"})
    );
    // Words that are no button count only as a reply.
    fake.telegram_update(
        json!({"message": {"message_id": 10, "from": {"id": 7, "is_bot": false, "first_name": "Amy"},
        "chat": {"id": -1001, "type": "supergroup", "title": "Brown family"}, "text": "what a day"}}),
    );
    core.none("events", |_| true, 800).await;

    // Too many requests: tried again after the second Telegram asks for.
    fake.state.lock().unwrap().tg_busy_once = Some("busy test".into());
    let t0 = std::time::Instant::now();
    let up = core
        .send(&tg, "op_3", json!({"text": "busy test", "importance": "low"}))
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert!(
        t0.elapsed() >= Duration::from_millis(900),
        "it waited as Telegram asked"
    );
    assert_eq!(
        fake.requests(&format!("/bot{TG_TOKEN}/sendMessage"))
            .last()
            .unwrap()
            .json()["disable_notification"],
        true
    );
    // Refused: not tried again, and the health says so.
    let up = core.send(&tg, "op_4", json!({"text": "refuse me"})).await;
    assert_eq!(up["state"], "failed");
    assert!(up["error"].as_str().unwrap().contains("chat not found"), "{up}");
    let h = core.wait("health.changed", |p| p["state"] == "degraded").await;
    assert!(h["detail"].as_str().unwrap().contains("chat not found"), "{h}");
    // A command that is not one.
    let e = core
        .call(
            "command",
            json!({"op": "op_5", "device": tg, "part": "main", "capability": "messaging", "command": "send",
            "args": {"text": ""}, "deadline_ms": 1000, "cause": {"by": "rule", "id": "test"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, homesm_protocol::code::INVALID_ARGUMENTS);

    // The token is a secret: only in secrets.json, readable by the module's user alone.
    let channels = read_file(&dir, "channels.json");
    assert!(
        channels.contains("Brown family") && !channels.contains("goodtoken"),
        "{channels}"
    );
    assert!(read_file(&dir, "secrets.json").contains(TG_TOKEN));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }
    // With a picture: one photo, the message its caption with the buttons.
    let picture = picture_server().await;
    let up = core
        .send(
            &tg,
            "op_p1",
            json!({"title": "Front door", "text": "Someone is at the front door.",
            "button_1": "Open", "reference": "n_door", "picture": picture}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert_eq!(up["evidence"], "Telegram took the message with its picture");
    let photo = fake.requests(&format!("/bot{TG_TOKEN}/sendPhoto")).pop().unwrap();
    let form = form_parts(&photo);
    assert_eq!(field(&form, "chat_id"), "-1001");
    assert_eq!(
        field(&form, "caption"),
        "<b>Front door</b>\nSomeone is at the front door."
    );
    assert_eq!(field(&form, "parse_mode"), "HTML");
    assert!(field(&form, "reply_markup").contains("1|n_door"));
    let file = form.iter().find(|p| p.name == "photo").unwrap();
    assert_eq!(file.filename.as_deref(), Some("picture.jpg"));
    assert_eq!(file.content_type.as_deref(), Some("image/jpeg"));
    assert_eq!(file.data, PICTURE);
    // Too long for a caption: the message, then the photo alone.
    let up = core
        .send(
            &tg,
            "op_p2",
            json!({"text": "x".repeat(1100), "picture": picture}),
        )
        .await;
    assert_eq!(
        up["evidence"],
        "Telegram took the message, and its picture after it"
    );
    let photo = fake.requests(&format!("/bot{TG_TOKEN}/sendPhoto")).pop().unwrap();
    assert!(form_parts(&photo).iter().all(|p| p.name != "caption"));
    // A picture that is gone: the message goes without it.
    let up = core
        .send(
            &tg,
            "op_p3",
            json!({"text": "No picture", "picture": picture.replace("/p/", "/p/gone")}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert_eq!(
        up["evidence"],
        "Telegram took the message, without its picture: the picture is no longer there (HTTP 404)"
    );
    // An address elsewhere is refused at once.
    let e = core
        .call(
            "command",
            json!({"op": "op_p4", "device": tg, "part": "main", "capability": "messaging", "command": "send",
                   "args": {"text": "x", "picture": "http://192.168.1.20/p/a.jpg"}, "deadline_ms": 30000,
                   "cause": {"by": "rule", "id": "test"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);

    for (_, p) in &core.seen {
        assert!(
            !p.to_string().contains("goodtoken"),
            "the token never reaches the core: {p}"
        );
    }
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
        files.contains(&"secrets.json") && files.contains(&"channels.json"),
        "{files:?}"
    );

    // Removed: gone, with its secret.
    core.ok("device.remove", json!({"device": tg})).await;
    core.wait("inventory.changed", |p| p.get("removed").is_some())
        .await;
    assert!(!read_file(&dir, "secrets.json").contains(TG_TOKEN));
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn slack_with_socket_mode_and_an_incoming_webhook() {
    let fake = Fake::start().await;
    let (socket, envelopes, acks) = slack_socket().await;
    fake.state.lock().unwrap().socket = socket;
    let dir = temp();
    let (endpoint, module) = start(&dir, vec!["--slack-url".into(), format!("{}/api", fake.url)]);
    let mut core = begin(&endpoint).await;

    let (_, done) = core
        .set_up(
            "slack",
            Some("app"),
            json!({"name": "Slack", "token": SLACK_BOT, "app_token": SLACK_APP, "channel": "#home"}),
        )
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let dev = core.added().await;
    let sl = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(dev["parts"][0]["capabilities"][0]["features"], json!(["buttons"]));
    assert!(
        dev["description"]
            .as_str()
            .unwrap()
            .contains("#home in the Slack workspace Brown home")
    );

    let up = core
        .send(&sl, "op_1", json!({"title": "Leak", "text": "Water <under> the sink", "button_1": "Seen", "reference": "n_leak"}))
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    let posts = fake.requests("/api/chat.postMessage");
    let b = posts.last().unwrap().json();
    assert_eq!(b["channel"], "C0HOME", "the channel's id from the first message");
    assert_eq!(b["blocks"][1]["text"]["text"], "Water &lt;under&gt; the sink");
    assert_eq!(b["blocks"][2]["elements"][0]["value"], "1|n_leak");

    // A press over Socket Mode: acknowledged, answered, the buttons replaced.
    envelopes
        .send(json!({"envelope_id": "env-1", "type": "interactive", "accepts_response_payload": false,
            "payload": {"type": "block_actions", "user": {"id": "U1", "username": "amy", "name": "amy"},
                "container": {"type": "message", "message_ts": "1783342811.000100", "channel_id": "C0HOME"},
                "channel": {"id": "C0HOME", "name": "home"}, "message": {"ts": "1783342811.000100", "blocks": b["blocks"]},
                "actions": [{"action_id": "answer_1", "block_id": "homesm_answer", "value": "1|n_leak", "type": "button",
                             "text": {"type": "plain_text", "text": "Seen"}}]}}))
        .await
        .unwrap();
    let e = core.answer(&sl).await;
    assert_eq!(
        e["data"],
        json!({"button": 1.0, "text": "Seen", "by": "amy", "reference": "n_leak"})
    );
    let upd = fake.wait_for("/api/chat.update", 1).await;
    let blocks = upd[0].json()["blocks"].clone();
    assert!(
        blocks.as_array().unwrap().iter().all(|b| b["type"] != "actions"),
        "{blocks}"
    );
    assert!(blocks.to_string().contains("Seen"));
    assert_eq!(
        acks.lock().unwrap().first(),
        Some(&json!({"envelope_id": "env-1"}))
    );

    // An incoming webhook: send only, the buttons written out.
    let (_, done) = core
        .set_up(
            "slack",
            Some("webhook"),
            json!({"name": "Slack hook", "url": format!("{}/slack-hook", fake.url)}),
        )
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let hook = core.added().await;
    assert!(
        hook["parts"][0]["capabilities"][0].get("features").is_none(),
        "{hook}"
    );
    let up = core
        .send(
            hook["device"].as_str().unwrap(),
            "op_2",
            json!({"text": "Door open", "button_1": "Close"}),
        )
        .await;
    assert_eq!(up["state"], "confirmed");
    let b = fake.requests("/slack-hook").last().unwrap().json();
    assert_eq!(b["blocks"][0]["text"]["text"], "Door open\n\n[Close]");
    assert!(!read_file(&dir, "channels.json").contains("xoxb"));
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn teams_matrix_and_a_web_request() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, Vec::new());
    let mut core = begin(&endpoint).await;

    // Teams: a card; a server error is tried again.
    let (_, done) = core
        .set_up(
            "teams",
            None,
            json!({"name": "Teams", "url": format!("{}/teams-hook", fake.url)}),
        )
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let teams = core.added().await["device"].as_str().unwrap().to_owned();
    fake.state.lock().unwrap().teams_fail_once = true;
    let up = core
        .send(
            &teams,
            "op_t",
            json!({"title": "Door", "text": "The door is open.", "importance": "high", "button_1": "Close"}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    let posts = fake.requests("/teams-hook");
    assert_eq!(posts.len(), 3, "the welcome, the failed try, the message");
    let card = &posts[2].json()["attachments"][0]["content"];
    assert_eq!(card["body"][0]["color"], "Attention");
    assert_eq!(card["body"][2]["text"], "[Close]");

    // Matrix: an encrypted room is refused; an open one takes messages, and a reply answers.
    let (_, failed) = core
        .set_up(
            "matrix",
            None,
            json!({"name": "Secret", "server": fake.url, "token": MX_TOKEN, "room": "#secret:fake.test"}),
        )
        .await;
    assert_eq!(failed["kind"], "error", "{failed}");
    assert!(failed["text"].as_str().unwrap().contains("end-to-end encryption"));
    let (_, done) = core
        .set_up(
            "matrix",
            None,
            json!({"name": "Element", "server": fake.url, "token": MX_TOKEN, "room": "#home:fake.test"}),
        )
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let mx = core.added().await["device"].as_str().unwrap().to_owned();
    let up = core
        .send(&mx, "op_m", json!({"title": "Washing", "text": "Done?", "button_1": "Yes", "button_2": "Later", "reference": "n_wash"}))
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    let sends: Vec<Seen> = fake
        .requests("/_matrix/client/v3/rooms/")
        .into_iter()
        .filter(|s| s.method == "PUT")
        .collect();
    assert!(
        sends
            .last()
            .unwrap()
            .path
            .contains("/rooms/%21home%3Afake.test/send/m.room.message/")
    );
    assert_eq!(
        sends.last().unwrap().json()["body"],
        "Washing\nDone?\n\n[1] Yes  [2] Later"
    );
    let event_id = format!("$e{}", fake.state.lock().unwrap().mx_next_event);
    fake.wait_for("/_matrix/client/v3/sync", 2).await;
    fake.state.lock().unwrap().mx_events.push(
        json!({"type": "m.room.message", "sender": "@amy:fake.test", "event_id": "$r1",
        "content": {"msgtype": "m.text", "body": "> <@homesm:fake.test> Done?\n\n2",
                    "m.relates_to": {"m.in_reply_to": {"event_id": event_id}}}}),
    );
    let e = core.answer(&mx).await;
    assert_eq!(
        e["data"],
        json!({"button": 2.0, "text": "Later", "by": "@amy:fake.test", "reference": "n_wash"})
    );

    // With a picture: the message, then the picture uploaded and sent as m.image.
    let picture = picture_server().await;
    let up = core
        .send(
            &mx,
            "op_mp",
            json!({"text": "Someone is at the door.", "picture": picture}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert_eq!(
        up["evidence"],
        "The homeserver took the message, and its picture after it"
    );
    let upload = fake.requests("/_matrix/media/v3/upload").pop().unwrap();
    assert_eq!(upload.body, PICTURE);
    let sends: Vec<Seen> = fake
        .requests("/_matrix/client/v3/rooms/")
        .into_iter()
        .filter(|s| s.method == "PUT")
        .collect();
    assert_eq!(sends[sends.len() - 2].json()["body"], "Someone is at the door.");
    assert_eq!(
        sends[sends.len() - 1].json(),
        json!({"msgtype": "m.image", "body": "picture.jpg", "url": "mxc://fake.test/pic1",
               "info": {"mimetype": "image/jpeg", "size": PICTURE.len()}})
    );

    // The room is encrypted later: messages are refused and the health says why.
    fake.state
        .lock()
        .unwrap()
        .mx_events
        .push(json!({"type": "m.room.encryption", "sender": "@amy:fake.test",
        "state_key": "", "event_id": "$c1", "content": {"algorithm": "m.megolm.v1.aes-sha2"}}));
    let h = core.wait("health.changed", |p| p["state"] == "degraded").await;
    assert!(h["detail"].as_str().unwrap().contains("encrypted"), "{h}");
    let up = core.send(&mx, "op_m2", json!({"text": "Hello"})).await;
    assert_eq!(up["state"], "failed");

    // A web request: JSON with the text in the field given, and a secret header.
    let (_, done) = core
        .set_up(
            "webhook",
            None,
            json!({"name": "Discord", "url": format!("{}/hook/abc", fake.url), "method": "post",
            "body": "json", "text_field": "content", "title_field": "", "header": "X-Tags: house",
            "secret_header": "Authorization: Bearer hook-secret", "max_length": 2000}),
        )
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let hook = core.added().await["device"].as_str().unwrap().to_owned();
    let up = core
        .send(
            &hook,
            "op_w",
            json!({"title": "Door", "text": "Open", "button_1": "OK"}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    let last = fake.requests("/hook/abc").last().unwrap().clone();
    assert_eq!(last.json(), json!({"content": "Door\nOpen\n\n[OK]"}));
    assert_eq!(last.header("authorization"), Some("Bearer hook-secret"));
    assert_eq!(last.header("x-tags"), Some("house"));

    // A web service for rules: its address and secret header kept here; a
    // rule's request names the method, the path, a header and the body.
    let (_, done) = core
        .set_up(
            "web_service",
            None,
            json!({"name": "Garden", "url": format!("{}/svc/v1/", fake.url), "secret_header": "Authorization: Bearer svc-secret"}),
        )
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let added = core.added().await;
    assert_eq!(added["kind"], "web_service", "{added}");
    let svc = added["device"].as_str().unwrap().to_owned();
    let ask = |op: &str, path: &str| {
        json!({"op": op, "device": svc, "part": "main", "capability": "web_request", "command": "request",
               "args": {"method": "post", "path": path, "body": "{\"t\": 21.5}", "content_type": "application/json", "headers": "X-Room: living"},
               "deadline_ms": 10000, "cause": {"by": "rule", "id": "report"}})
    };
    core.ok("command", ask("op_r", "/rooms/living?x=1")).await;
    let up = core
        .wait("operation.updated", |p| {
            p["op"] == json!("op_r") && p["state"] != json!("accepted")
        })
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    let seen = fake.requests("/svc/v1/rooms/living").last().unwrap().clone();
    assert_eq!(seen.header("authorization"), Some("Bearer svc-secret"));
    assert_eq!(seen.header("x-room"), Some("living"));
    assert_eq!(seen.json(), json!({"t": 21.5}));
    let body: Value = serde_json::from_str(up["result"]["body"].as_str().unwrap()).unwrap_or(Value::Null);
    assert_eq!(body["method"], "POST");
    assert_eq!(up["result"]["status"], 200.0);
    // A status that is not 2xx fails, with what the service said.
    core.ok("command", ask("op_m", "/missing")).await;
    let up = core
        .wait("operation.updated", |p| {
            p["op"] == json!("op_m") && p["state"] != json!("accepted")
        })
        .await;
    assert_eq!(up["state"], "failed", "{up}");
    assert!(up["error"].as_str().unwrap().contains("answered 404"), "{up}");
    // A message to a web service, or a request to a channel, is refused.
    let r = core
        .call(
            "command",
            json!({"op": "op_x", "device": svc, "part": "main", "capability": "messaging", "command": "send",
                   "args": {"text": "x"}, "deadline_ms": 10000, "cause": {"by": "rule", "id": "report"}}),
        )
        .await;
    assert!(r.is_err(), "{r:?}");
    let channels = read_file(&dir, "channels.json");
    assert!(
        !channels.contains("hook-secret")
            && !channels.contains("/hook/abc")
            && !channels.contains(MX_TOKEN)
            && !channels.contains("svc-secret")
            && !channels.contains("/svc/v1"),
        "{channels}"
    );
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn email_with_tls_and_with_starttls() {
    let (tls_port, tls_mails) = mail_server(false).await;
    let (start_port, start_mails) = mail_server(true).await;
    let dir = temp();
    std::fs::create_dir_all(&dir).unwrap();
    let ca = dir.join("root.der");
    std::fs::write(&ca, include_bytes!("certs/root.der")).unwrap();
    let (endpoint, module) = start(&dir, vec!["--ca-file".into(), ca.to_string_lossy().into_owned()]);
    let mut core = begin(&endpoint).await;
    let form = |port: u16, security: &str, password: &str| {
        json!({"name": "Email", "server": "localhost", "security": security, "port": port, "user": SMTP_USER,
               "password": password, "from": "home@example.org", "to": "amy@example.org, bo@example.org"})
    };

    // A wrong password is refused at set-up.
    let (_, failed) = core.set_up("email", None, form(tls_port, "tls", "wrong")).await;
    assert_eq!(failed["kind"], "error", "{failed}");
    assert!(
        failed["text"]
            .as_str()
            .unwrap()
            .contains("user name and password"),
        "{failed}"
    );

    // TLS from the start: the welcome, then a message.
    let (_, done) = core
        .set_up("email", None, form(tls_port, "tls", SMTP_PASSWORD))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let mail = core.added().await["device"].as_str().unwrap().to_owned();
    let up = core
        .send(&mail, "op_e", json!({"title": "Wäsche fertig", "text": "Bitte aufhängen.", "importance": "high", "button_1": "Ja"}))
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert_eq!(
        up["evidence"],
        "the mail server took the message for 2 recipients"
    );
    let m = tls_mails.lock().unwrap().last().unwrap().clone();
    assert!(
        m.dialog.iter().any(|l| l == "MAIL FROM:<home@example.org>"),
        "{m:?}"
    );
    assert!(m.dialog.iter().any(|l| l == "RCPT TO:<bo@example.org>"));
    assert!(m.data.contains("Subject: =?UTF-8?B?"), "{}", m.data);
    assert!(m.data.contains("Importance: high"));
    let body: String = m.data.split("\n\n").nth(1).unwrap().lines().collect();
    let plain = String::from_utf8(BASE64_STANDARD.decode(body).unwrap()).unwrap();
    assert!(plain.ends_with("Bitte aufhängen.\r\n\r\n[Ja]"), "{plain}");

    // With a picture: multipart/mixed, the text and then the JPEG in line.
    let picture = picture_server().await;
    let up = core
        .send(
            &mail,
            "op_ep",
            json!({"title": "Front door", "text": "Someone is at the door.", "picture": picture}),
        )
        .await;
    assert_eq!(
        up["evidence"],
        "the mail server took the message with its picture for 2 recipients"
    );
    let m = tls_mails.lock().unwrap().last().unwrap().clone();
    let boundary = m
        .data
        .split("Content-Type: multipart/mixed; boundary=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    let parts: Vec<&str> = m.data.split(&format!("--{boundary}")).collect();
    assert_eq!(parts.len(), 4, "the head, two parts, the end: {}", m.data);
    assert!(parts[1].contains("Content-Type: text/plain; charset=utf-8"));
    let text: String = parts[1].split("\n\n").nth(1).unwrap().lines().collect();
    assert_eq!(
        String::from_utf8(BASE64_STANDARD.decode(text).unwrap()).unwrap(),
        "Front door\r\nSomeone is at the door."
    );
    assert!(parts[2].contains("Content-Type: image/jpeg\nContent-Transfer-Encoding: base64\nContent-Disposition: inline; filename=\"picture.jpg\""));
    let jpeg: String = parts[2].split("\n\n").nth(1).unwrap().lines().collect();
    assert_eq!(BASE64_STANDARD.decode(jpeg).unwrap(), PICTURE);
    assert_eq!(parts[3], "--\n");

    // STARTTLS: nothing but EHLO and STARTTLS before TLS.
    let (_, done) = core
        .set_up("email", None, form(start_port, "starttls", SMTP_PASSWORD))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let m = start_mails.lock().unwrap().last().unwrap().clone();
    assert_eq!(&m.dialog[..2], ["EHLO [127.0.0.1]", "STARTTLS"]);
    assert!(m.dialog[2..].iter().any(|l| l.starts_with("AUTH PLAIN ")));
    assert!(!read_file(&dir, "channels.json").contains(SMTP_PASSWORD));
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn ntfy_a_button_answered_through_the_reply_topic() {
    let fake = NtfyFake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, Vec::new());
    let mut core = begin(&endpoint).await;
    let form = |token: &str| {
        json!({"name": "Phones", "server": fake.url, "topic": NTFY_TOPIC, "reply_topic": NTFY_REPLY,
               "access_token": token, "user": "", "password": "", "tags": "house"})
    };

    // The form offers long random topics, and a code that opens the topic.
    let s = core.ok("setup.start", json!({"flow": "ntfy"})).await;
    let props = &s["step"]["form"]["properties"];
    assert_eq!(props["server"]["default"], "https://ntfy.sh");
    assert!(props["topic"]["default"].as_str().unwrap().len() >= 31, "{props}");
    assert!(
        props["access_token"].get("default").is_none(),
        "a secret is never given back"
    );
    assert!(
        s["step"]["qr"]["text"]
            .as_str()
            .unwrap()
            .starts_with("https://ntfy.sh/homesm_")
    );

    // A token the server does not take: the first message does not go.
    let (_, failed) = core.set_up("ntfy", None, form("tk_wrong")).await;
    assert_eq!(failed["kind"], "error", "{failed}");
    assert!(failed["text"].as_str().unwrap().contains("forbidden"), "{failed}");

    // The right one: the welcome, the reply topic checked without the login and read with it.
    let (_, done) = core.set_up("ntfy", None, form(NTFY_TOKEN)).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert!(
        done["text"].as_str().unwrap().contains("answers come back"),
        "{done}"
    );
    let dev = core.added().await;
    let ch = dev["device"].as_str().unwrap().to_owned();
    assert!(ch.starts_with("ntfy_"));
    assert_eq!(dev["maker"], "ntfy");
    assert_eq!(
        dev["parts"][0]["capabilities"][0]["features"],
        json!(["buttons", "pictures"])
    );
    assert!(
        !dev.to_string().contains(NTFY_TOPIC),
        "the topic is a secret: {dev}"
    );
    let checks = fake.requests(&format!("/{NTFY_REPLY}"));
    assert!(
        checks
            .iter()
            .any(|r| r.method == "POST" && r.header("authorization").is_none()),
        "the reply topic takes an answer without the login"
    );

    // The stream of the reply topic is held open with the login.
    let streams = fake.wait_for(&format!("/{NTFY_REPLY}/json"), 2).await;
    let first = streams.iter().find(|r| !r.path.contains("poll=1")).unwrap();
    assert_eq!(
        first.path,
        format!("/{NTFY_REPLY}/json"),
        "the first opening asks for what comes from now on"
    );
    assert_eq!(
        first.header("authorization"),
        Some(format!("Bearer {NTFY_TOKEN}").as_str())
    );

    // A notification as the core sends it: its buttons are ntfy's actions.
    let up = core
        .send(
            &ch,
            "op_1",
            json!({"title": "The washing is done", "text": "Hang it out.", "importance": "high",
            "button_1": "Done", "button_2": "Remind me later", "reference": "n_wash"}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert_eq!(up["evidence"], "ntfy took the message");
    let m = fake
        .requests("/")
        .into_iter()
        .rev()
        .find(|r| r.path == "/")
        .unwrap()
        .json();
    assert_eq!(m["topic"], NTFY_TOPIC);
    assert_eq!(m["title"], "The washing is done");
    assert_eq!(m["message"], "Hang it out.");
    assert_eq!(m["priority"], 5);
    assert_eq!(m["tags"], json!(["warning", "house"]));
    let actions = m["actions"].as_array().unwrap().clone();
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[1]["url"], format!("{}/{NTFY_REPLY}", fake.url));
    assert_eq!(actions[1]["clear"], true);
    assert!(
        !m.to_string().contains(NTFY_TOKEN),
        "the login never goes in a message"
    );

    // The second button tapped on a phone: the answer comes back over the stream, once.
    fake.tap(&actions[1]).await;
    let e = core.answer(&ch).await;
    assert_eq!(
        e["data"],
        json!({"button": 2.0, "text": "Remind me later", "by": "ntfy", "reference": "n_wash"})
    );
    fake.tap(&actions[0]).await;
    core.none("events", |_| true, 800).await;

    // With a picture: the JPEG put to the topic, the message in headers,
    // the buttons in ntfy's simple format.
    let picture = picture_server().await;
    let up = core
        .send(
            &ch,
            "op_p",
            json!({"title": "Haustür", "text": "Jemand ist an der Tür.\nÖffnen?",
            "button_1": "Open, please", "reference": "n_door", "picture": picture}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert_eq!(up["evidence"], "ntfy took the message with its picture");
    let put = fake
        .requests(&format!("/{NTFY_TOPIC}"))
        .into_iter()
        .rfind(|r| r.method == "PUT")
        .unwrap();
    assert_eq!(put.body, PICTURE);
    assert_eq!(put.header("x-filename"), Some("picture.jpg"));
    assert_eq!(decoded(put.header("x-title").unwrap()), "Haustür");
    assert_eq!(
        decoded(put.header("x-message").unwrap()),
        "Jemand ist an der Tür.\nÖffnen?"
    );
    assert_eq!(put.header("x-priority"), Some("3"));
    assert_eq!(put.header("x-tags"), Some("house"));
    let a = put.header("x-actions").unwrap();
    assert!(
        a.starts_with(&format!(
            "http, \"Open, please\", {}/{NTFY_REPLY}, method=POST, body=",
            fake.url
        )) && a.ends_with("|1, clear=true"),
        "{a}"
    );

    // The stream breaks; an answer given meanwhile is read when it is opened again.
    let up = core
        .send(&ch, "op_2", json!({"text": "Close the windows?", "button_1": "Yes", "button_2": "No", "reference": "windows"}))
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    let m = fake
        .requests("/")
        .into_iter()
        .rev()
        .find(|r| r.path == "/")
        .unwrap()
        .json();
    assert_eq!(m["priority"], 3);
    let before = fake.requests(&format!("/{NTFY_REPLY}/json")).len();
    fake.state.lock().unwrap().epoch += 1;
    tokio::time::sleep(Duration::from_millis(300)).await;
    fake.tap(&m["actions"][0]).await;
    let t0 = std::time::Instant::now();
    let e = core.answer(&ch).await;
    assert_eq!(
        e["data"],
        json!({"button": 1.0, "text": "Yes", "by": "ntfy", "reference": "windows"})
    );
    assert!(
        t0.elapsed() >= Duration::from_millis(1500),
        "opened again after 2 s"
    );
    let again = fake.requests(&format!("/{NTFY_REPLY}/json"));
    assert_eq!(again.len(), before + 1);
    assert!(
        again.last().unwrap().path.contains("?since="),
        "{}",
        again.last().unwrap().path
    );

    // An answer that names no message of the channel is not one.
    fake.tap(
        &json!({"action": "http", "url": format!("{}/{NTFY_REPLY}", fake.url), "body": "AAAAAAAAAAAAAAAA|1"}),
    )
    .await;
    core.none("events", |_| true, 800).await;

    // The topics and the token are secrets: only in secrets.json, never sent to the core.
    let channels = read_file(&dir, "channels.json");
    assert!(
        channels.contains("\"service\": \"ntfy\"")
            && !channels.contains(NTFY_TOPIC)
            && !channels.contains(NTFY_REPLY),
        "{channels}"
    );
    let secrets = read_file(&dir, "secrets.json");
    assert!(secrets.contains(NTFY_TOKEN) && secrets.contains(NTFY_REPLY));
    for (_, p) in &core.seen {
        let p = p.to_string();
        assert!(
            !p.contains(NTFY_TOKEN) && !p.contains(NTFY_TOPIC) && !p.contains(NTFY_REPLY),
            "no secret reaches the core: {p}"
        );
    }
    core.ok("device.remove", json!({"device": ch})).await;
    assert!(!read_file(&dir, "secrets.json").contains(NTFY_TOKEN));
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn pushover_an_emergency_acknowledged() {
    let fake = Fake::start().await;
    fake.state.lock().unwrap().po_ack_on_read = 2;
    let dir = temp();
    let (endpoint, module) = start(&dir, vec!["--pushover-url".into(), format!("{}/1", fake.url)]);
    let mut core = begin(&endpoint).await;
    let form = |token: &str, important: &str| json!({"name": "Phones", "app_token": token, "user_key": PO_USER, "device": "", "important": important});

    // An application's token that is not Pushover's is refused at set-up.
    let (_, failed) = core
        .set_up(
            "pushover",
            None,
            form("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "emergency"),
        )
        .await;
    assert_eq!(failed["kind"], "error", "{failed}");
    assert!(
        failed["text"]
            .as_str()
            .unwrap()
            .contains("application token is invalid"),
        "{failed}"
    );

    let (_, done) = core.set_up("pushover", None, form(PO_TOKEN, "emergency")).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert!(done["text"].as_str().unwrap().contains("pixel7, ipad"), "{done}");
    let dev = core.added().await;
    let ch = dev["device"].as_str().unwrap().to_owned();
    assert!(ch.starts_with("pushover_"));
    assert_eq!(
        dev["parts"][0]["capabilities"][0]["features"],
        json!(["pictures"]),
        "{dev}"
    );
    let welcome = fake.wait_for("/1/messages.json", 1).await;
    assert_eq!(welcome[0].json()["priority"], 0);

    // An ordinary message: its buttons written out.
    let up = core
        .send(
            &ch,
            "op_1",
            json!({"text": "The washing is done.", "button_1": "Done", "button_2": "Later"}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    let b = fake.requests("/1/messages.json").last().unwrap().json();
    assert_eq!(b["message"], "The washing is done.\n\n[Done]  [Later]");
    assert_eq!(b["priority"], 0);

    // With a picture: attached as base64.
    let picture = picture_server().await;
    let up = core
        .send(
            &ch,
            "op_p",
            json!({"text": "Someone is at the door.", "picture": picture}),
        )
        .await;
    assert_eq!(
        up["evidence"], "Pushover took the message with its picture",
        "{up}"
    );
    let b = fake.requests("/1/messages.json").last().unwrap().json();
    assert_eq!(b["attachment_type"], "image/jpeg");
    assert_eq!(
        BASE64_STANDARD
            .decode(b["attachment_base64"].as_str().unwrap())
            .unwrap(),
        PICTURE
    );

    // An important one is an emergency, repeated until acknowledged.
    let sent_at = std::time::Instant::now();
    let up = core
        .send(
            &ch,
            "op_2",
            json!({"title": "Water", "text": "Water under the sink.", "importance": "high",
            "button_1": "Seen", "reference": "n_leak"}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert!(
        up["evidence"]
            .as_str()
            .unwrap()
            .contains("until it is acknowledged"),
        "{up}"
    );
    let b = fake.requests("/1/messages.json").last().unwrap().json();
    assert_eq!(
        (b["priority"].as_i64(), b["retry"].as_i64(), b["expire"].as_i64()),
        (Some(2), Some(60), Some(1800))
    );
    assert_eq!(b["title"], "\u{26a0}\u{fe0f} Water");

    // The receipt is read 5 s after, waiting still: no answer yet. Then 10 s
    // later, acknowledged: the answer.
    core.none("events", |_| true, 9000).await;
    assert_eq!(fake.state.lock().unwrap().po_reads.len(), 1);
    let e = core.answer(&ch).await;
    assert_eq!(
        e["data"],
        json!({"button": 1.0, "text": "Seen", "by": "pixel7", "reference": "n_leak"})
    );
    let reads = fake.state.lock().unwrap().po_reads.clone();
    assert_eq!(reads.len(), 2, "read until acknowledged, then no more");
    let first = reads[0].duration_since(sent_at);
    let gap = reads[1].duration_since(reads[0]);
    assert!(
        first >= Duration::from_millis(4500) && first < Duration::from_millis(8000),
        "{first:?}"
    );
    assert!(
        gap >= Duration::from_millis(9500) && gap < Duration::from_millis(12000),
        "{gap:?}"
    );
    let receipts = fake.requests("/1/receipts/");
    assert!(receipts[0].path.ends_with(&format!("?token={PO_TOKEN}")));
    core.none("events", |_| true, 1500).await;
    assert_eq!(fake.state.lock().unwrap().po_reads.len(), 2);

    // A refusal fails at once, with Pushover's words.
    let up = core.send(&ch, "op_3", json!({"text": "refuse me"})).await;
    assert_eq!(up["state"], "failed");
    assert!(
        up["error"].as_str().unwrap().contains("exceeded their quota"),
        "{up}"
    );

    let channels = read_file(&dir, "channels.json");
    assert!(
        channels.contains("\"service\": \"pushover\"")
            && !channels.contains(PO_TOKEN)
            && !channels.contains(PO_USER),
        "{channels}"
    );
    for (_, p) in &core.seen {
        let p = p.to_string();
        assert!(
            !p.contains(PO_TOKEN) && !p.contains(PO_USER),
            "no secret reaches the core: {p}"
        );
    }
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
