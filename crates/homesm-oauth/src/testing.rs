//! For the cloud modules' end-to-end tests (feature `testing`): a fake HTTP
//! server on this machine whose answers each test writes from the maker's
//! published interface, and a fake core that speaks the module protocol to
//! the module under test. Nothing here is built into HomeSM itself.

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
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

// ------------------------------------------------------------- the fake

/// A request the fake received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    /// The path and the query.
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    /// A query parameter.
    pub fn query(&self, name: &str) -> Option<String> {
        let q = self.target.split_once('?').map(|(_, q)| q).unwrap_or_default();
        crate::parse_query(q)
            .into_iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }
    /// A field of a form body.
    pub fn form(&self, name: &str) -> Option<String> {
        crate::parse_query(std::str::from_utf8(&self.body).unwrap_or_default())
            .into_iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    /// `Authorization: Bearer <token>`'s token.
    pub fn bearer(&self) -> Option<&str> {
        self.header("authorization")?.strip_prefix("Bearer ")
    }
}

/// The fake's answer.
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// A body written as it comes (a stream of events), until the sender
    /// is dropped.
    pub stream: Option<mpsc::Receiver<Vec<u8>>>,
}

impl Answer {
    pub fn json(status: u16, v: Value) -> Answer {
        Answer::bytes(status, "application/json", v.to_string().into_bytes())
    }
    pub fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Answer {
        Answer {
            status,
            headers: vec![("Content-Type".into(), content_type.into())],
            body,
            stream: None,
        }
    }
    pub fn status(status: u16) -> Answer {
        Answer {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            stream: None,
        }
    }
    pub fn stream(content_type: &str, rx: mpsc::Receiver<Vec<u8>>) -> Answer {
        Answer {
            status: 200,
            headers: vec![("Content-Type".into(), content_type.into())],
            body: Vec::new(),
            stream: Some(rx),
        }
    }
    pub fn header(mut self, name: &str, value: &str) -> Answer {
        self.headers.push((name.into(), value.into()));
        self
    }
}

type Handler = Arc<dyn Fn(&Seen) -> Answer + Send + Sync>;

/// A fake HTTP/1.1 server on 127.0.0.1, one request per connection, as
/// HomeSM's client sends them.
pub struct Fake {
    pub url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    pub async fn start(handler: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> Fake {
        Fake::start_on("127.0.0.1:0", handler).await
    }

    pub async fn start_on(addr: &str, handler: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> Fake {
        let listener = TcpListener::bind(addr).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let handler: Handler = Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                tokio::spawn(serve(s, log.clone(), handler.clone()));
            }
        });
        Fake { url, seen }
    }

    /// Every request so far.
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    /// How many requests went to paths that start with `prefix`.
    pub fn count(&self, prefix: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.path().starts_with(prefix))
            .count()
    }

    /// The last request to a path that starts with `prefix`.
    pub fn last(&self, prefix: &str) -> Option<Seen> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|s| s.path().starts_with(prefix))
            .cloned()
    }

    /// Waits up to 10 s for `n` requests to paths that start with `prefix`.
    pub async fn wait_count(&self, prefix: &str, n: usize) {
        for _ in 0..200 {
            if self.count(prefix) >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "{} requests to {prefix}, not {n}; seen {:#?}",
            self.count(prefix),
            self.seen()
        );
    }
}

async fn serve(mut s: TcpStream, seen: Arc<Mutex<Vec<Seen>>>, handler: Handler) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split(' ');
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let len = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    let req = Seen {
        method,
        target,
        headers,
        body,
    };
    seen.lock().unwrap().push(req.clone());
    let answer = handler(&req);
    let mut out = format!("HTTP/1.1 {} X\r\nConnection: close\r\n", answer.status);
    for (n, v) in &answer.headers {
        out.push_str(&format!("{n}: {v}\r\n"));
    }
    match answer.stream {
        None => {
            out.push_str(&format!("Content-Length: {}\r\n\r\n", answer.body.len()));
            let mut bytes = out.into_bytes();
            bytes.extend_from_slice(&answer.body);
            let _ = s.write_all(&bytes).await;
        }
        Some(mut rx) => {
            out.push_str("Transfer-Encoding: chunked\r\n\r\n");
            if s.write_all(out.as_bytes()).await.is_err() {
                return;
            }
            while let Some(b) = rx.recv().await {
                let mut c = format!("{:x}\r\n", b.len()).into_bytes();
                c.extend_from_slice(&b);
                c.extend_from_slice(b"\r\n");
                if s.write_all(&c).await.is_err() || s.flush().await.is_err() {
                    return;
                }
            }
            let _ = s.write_all(b"0\r\n\r\n").await;
        }
    }
    let _ = s.shutdown().await;
}

// ------------------------------------------------------------- the core

/// The core's side of the module protocol, for a test.
pub struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
}

impl Core {
    pub async fn connect(endpoint: &str) -> Core {
        for _ in 0..200 {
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

    /// Connects, says hello, takes the snapshots and subscribes; gives the
    /// inventory.
    pub async fn begin(endpoint: &str, module: &str) -> (Core, Value) {
        let mut core = Core::connect(endpoint).await;
        let h = core
            .ok(
                "hello",
                json!({"core_version": "0.1.0", "protocols": [1], "catalogue": homesm_base::catalogue::VERSION}),
            )
            .await;
        assert_eq!(h["module"]["id"], module, "{h}");
        let inv = core.ok("inventory.snapshot", json!({})).await;
        let values = core.ok("values.snapshot", json!({})).await;
        core.ok("subscribe", json!({"from": values["cursor"]})).await;
        (core, inv)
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

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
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

    pub async fn ok(&mut self, method: &str, params: Value) -> Value {
        match self.call(method, params).await {
            Ok(v) => v,
            Err(e) => panic!("{method}: {e}"),
        }
    }

    /// The next notification `method` (not taken before) for which `pred`
    /// holds, within 20 s.
    pub async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> Value {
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

    /// Reads what arrives for `ms` milliseconds.
    pub async fn settle(&mut self, ms: u64) {
        let end = tokio::time::Instant::now() + Duration::from_millis(ms);
        while tokio::time::Instant::now() < end {
            let _ = tokio::time::timeout_at(end, self.read()).await;
        }
    }

    /// Every notification `method` seen so far.
    pub fn seen(&self, method: &str) -> Vec<Value> {
        self.seen
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }

    /// The next step a conversation moved to by itself (`setup.updated`).
    pub async fn moved(&mut self, flow: &Value) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == *flow).await["step"].clone()
    }

    pub async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// The step after `input`, waiting for it when the module first answers
    /// with a progress step.
    pub async fn step_through(&mut self, flow: &Value, input: Value) -> Value {
        let s = self.step(flow, input).await;
        if s["kind"] == "progress" {
            self.moved(flow).await
        } else {
            s
        }
    }

    /// Starts a conversation: its id and its first step (past a progress
    /// step).
    pub async fn start_flow(&mut self, flow: &str) -> (Value, Value) {
        let s = self.ok("setup.start", json!({"flow": flow})).await;
        let id = s["flow_id"].clone();
        let step = if s["step"]["kind"] == "progress" {
            self.moved(&id).await
        } else {
            s["step"].clone()
        };
        (id, step)
    }

    /// Sends a command and waits for its outcome: the `operation.updated`
    /// with a final state.
    pub async fn command(
        &mut self,
        device: &str,
        part: &str,
        capability: &str,
        command: &str,
        args: Value,
    ) -> Value {
        let op = format!("op_{}", homesm_base::ids::random(8));
        self.ok(
            "command",
            json!({
                "op": op, "device": device, "part": part, "capability": capability,
                "command": command, "args": args,
                "deadline_ms": 15_000, "cause": {"by": "person", "id": "u_test"}
            }),
        )
        .await;
        self.wait("operation.updated", |p| {
            p["op"] == op.as_str()
                && ["confirmed", "sent", "failed", "unknown"].contains(&p["state"].as_str().unwrap_or(""))
        })
        .await
    }

    /// The same, expecting a refusal: its error code.
    pub async fn refused(
        &mut self,
        device: &str,
        part: &str,
        capability: &str,
        command: &str,
        args: Value,
    ) -> i32 {
        let r = self
            .call(
                "command",
                json!({
                    "op": format!("op_{}", homesm_base::ids::random(8)), "device": device, "part": part,
                    "capability": capability, "command": command, "args": args,
                    "deadline_ms": 15_000, "cause": {"by": "person", "id": "u_test"}
                }),
            )
            .await;
        match r {
            Err(e) => e.code,
            Ok(v) => panic!("{command} was accepted: {v}"),
        }
    }
}

/// The newest reading of `device`'s `part` and `value` in a `values.changed`:
/// on a busy machine one holds several.
pub fn reading<'a>(params: &'a Value, device: &str, part: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .rfind(|r| r["device"] == device && r["part"] == part && r["value"] == value)
}

/// A new folder for one test.
pub fn temp(module: &str) -> PathBuf {
    std::env::temp_dir().join(format!("homesm-{module}-e2e-{}", homesm_base::ids::random(8)))
}

/// The arguments a core gives the module `module`, its endpoint under `dir`.
pub fn args(dir: &Path, module: &str, rest: &[&str]) -> Args {
    Args {
        endpoint: endpoint_for(&dir.join("run"), module),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: rest.iter().map(|s| s.to_string()).collect(),
    }
}
