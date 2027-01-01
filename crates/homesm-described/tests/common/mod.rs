//! What the end-to-end tests share: the module started on a temporary
//! endpoint, and a client that acts as the core.

#![allow(dead_code)]
// Test code may unwrap and panic (clippy.toml); clippy does not see the
// helpers of an integration test as tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

/// A step's table, a line per row: the cells in the columns' order joined
/// by " | ", an empty cell as "-", a number with its unit's id, a status with
/// its text, a duration as "time" (it varies from run to run).
pub fn rows(step: &Value) -> Vec<String> {
    let ids: Vec<&str> = step["table"]["columns"]
        .as_array()
        .map(|c| c.iter().filter_map(|c| c["id"].as_str()).collect())
        .unwrap_or_default();
    let cell = |c: &Value| match (c["kind"].as_str(), c["text"].as_str()) {
        (Some("text"), Some(t)) => t.to_owned(),
        (Some("number"), _) => match c["unit"].as_str() {
            Some(u) => format!("{} {u}", c["number"]),
            None => c["number"].to_string(),
        },
        (Some("duration"), _) => "time".into(),
        (Some("status"), Some(t)) => format!("{}: {t}", c["status"].as_str().unwrap()),
        (Some("status"), None) => c["status"].as_str().unwrap().to_owned(),
        _ => "-".into(),
    };
    step["table"]["rows"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    ids.iter()
                        .map(|id| cell(&row[*id]))
                        .collect::<Vec<_>>()
                        .join(" | ")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether one of a step's rows starts with `want`.
pub fn has_row(step: &Value, want: &str) -> bool {
    rows(step).iter().any(|r| r.starts_with(want))
}

/// A port of this machine where nobody listens, for as long as the socket
/// it answers is kept: the socket holds the port bound and never listens,
/// so a connection there is refused and no other test is given the port.
pub fn closed_port() -> (tokio::net::TcpSocket, u16) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    (socket, port)
}

pub fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("described-{name}-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(dir.join("data/descriptions")).unwrap();
    dir
}

/// A description without its entries of `match`: the tests of a way of
/// reaching a device add it by its address, with no search of the network
/// first (which the module's own tests cover, `src/find.rs` and `finding`).
pub fn without_match(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in text.lines() {
        if line == "match:" {
            skipping = true;
            continue;
        }
        if skipping && line.starts_with("  - ") {
            continue;
        }
        skipping = false;
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Puts a description into the module's folder before it starts.
pub fn describe(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join("data/descriptions").join(file), text).unwrap();
}

pub struct Module {
    pub task: JoinHandle<std::io::Result<()>>,
}

/// Starts the module with `dir/data` and connects to it as the core.
pub async fn start(dir: &Path) -> (Module, Core) {
    start_with(dir, Vec::new()).await
}

/// The module with options of its own, as the core passes them (`--mqtt`).
pub async fn start_with(dir: &Path, rest: Vec<String>) -> (Module, Core) {
    let endpoint = endpoint_for(&dir.join("run"), "described");
    let args = homesm_modkit::Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    let task = tokio::spawn(homesm_described::run(args));
    let mut stream = None;
    for _ in 0..100 {
        match connect(&endpoint).await {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    let ws = ws_client(stream.expect("the module listens")).await.unwrap();
    (
        Module { task },
        Core {
            ws,
            next: 1,
            notes: VecDeque::new(),
            readings: VecDeque::new(),
        },
    )
}

/// The core's side of the connection.
pub struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    /// Notifications other than readings, as they came.
    notes: VecDeque<Value>,
    /// Every reading, one by one, as they came.
    readings: VecDeque<Value>,
}

impl Core {
    /// The next message that is not a batch of readings; readings are
    /// kept apart.
    async fn read(&mut self, wait: Duration) -> Option<Value> {
        let until = tokio::time::Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, self.ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => {
                    let m: Value = serde_json::from_str(t.as_str()).unwrap();
                    if m["method"] == "values.changed" {
                        self.readings
                            .extend(m["params"]["readings"].as_array().unwrap().iter().cloned());
                        continue;
                    }
                    return Some(m);
                }
                Ok(Some(Ok(_))) => continue,
                _ => return None,
            }
        }
    }

    /// Forgets the readings received so far.
    pub fn forget_readings(&mut self) {
        self.readings.clear();
    }

    /// A request and its answer: `Ok(result)` or `Err(error)`.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.next;
        self.next += 1;
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.ws.send(Message::text(msg.to_string())).await.unwrap();
        loop {
            let m = self
                .read(Duration::from_secs(10))
                .await
                .unwrap_or_else(|| panic!("no answer to {method}"));
            if m["id"] == json!(id) {
                if let Some(e) = m.get("error") {
                    return Err(e.clone());
                }
                return Ok(m["result"].clone());
            }
            if m.get("method").is_some() {
                self.notes.push_back(m);
            }
        }
    }

    pub async fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .await
            .unwrap_or_else(|e| panic!("{method} failed: {e}"))
    }

    /// The first notification for which `pred` holds, within `wait`;
    /// the others before it are dropped.
    pub async fn wait_for(&mut self, what: &str, wait: Duration, pred: impl Fn(&Value) -> bool) -> Value {
        let until = tokio::time::Instant::now() + wait;
        while let Some(n) = self.notes.pop_front() {
            if pred(&n) {
                return n;
            }
        }
        loop {
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            let n = self
                .read(left)
                .await
                .unwrap_or_else(|| panic!("no notification: {what}"));
            if pred(&n) {
                return n;
            }
        }
    }

    /// The next notification within `wait`, or none.
    pub async fn next_note(&mut self, wait: Duration) -> Option<Value> {
        match self.notes.pop_front() {
            Some(n) => Some(n),
            None => self.read(wait).await,
        }
    }

    /// The oldest reading of `value` on `device` not taken yet, waiting for
    /// one if there is none.
    pub async fn reading(&mut self, device: &str, value: &str, wait: Duration) -> Value {
        let until = tokio::time::Instant::now() + wait;
        loop {
            let at = self
                .readings
                .iter()
                .position(|r| r["device"] == device && r["value"] == value);
            if let Some(at) = at {
                return self.readings.remove(at).unwrap();
            }
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            assert!(!left.is_zero(), "no reading of {value}");
            // Readings are kept apart by `read`; other messages are kept too.
            if let Some(n) = self.read(left.min(Duration::from_millis(200))).await {
                self.notes.push_back(n);
            }
        }
    }

    /// The outcome of the command `op`.
    pub async fn outcome(&mut self, op: &str, wait: Duration) -> Value {
        let n = self
            .wait_for(&format!("the outcome of {op}"), wait, |n| {
                n["method"] == "operation.updated" && n["params"]["op"] == op
            })
            .await;
        n["params"].clone()
    }

    /// `hello`, both snapshots and `subscribe`, as the core starts a
    /// connection. Returns the inventory.
    pub async fn open(&mut self) -> Value {
        let hello = self
            .ok(
                "hello",
                json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
            )
            .await;
        assert_eq!(hello["module"]["id"], "described");
        assert_eq!(hello["module"]["setup"][0]["id"], "add");
        assert_eq!(hello["module"]["setup"][1]["id"], "broker");
        let inventory = self.ok("inventory.snapshot", json!({})).await;
        let values = self.ok("values.snapshot", json!({})).await;
        self.ok("subscribe", json!({"from": values["cursor"]})).await;
        inventory
    }

    pub async fn command(
        &mut self,
        op: &str,
        device: &str,
        part: &str,
        cap: &str,
        cmd: &str,
        args: Value,
    ) -> Result<Value, Value> {
        self.call(
            "command",
            json!({
                "op": op, "device": device, "part": part, "capability": cap, "command": cmd,
                "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_test"}
            }),
        )
        .await
    }

    /// Runs the `add` flow for a description with these settings, and
    /// returns the last step.
    pub async fn add(&mut self, description: &str, settings: Value) -> (String, Value) {
        let first = self.ok("setup.start", json!({"flow": "add"})).await;
        assert_eq!(first["step"]["kind"], "choice");
        let flow = first["flow_id"].as_str().unwrap().to_owned();
        let form = self
            .ok(
                "setup.step",
                json!({"flow_id": flow, "input": {"choice": description}}),
            )
            .await;
        assert_eq!(form["step"]["kind"], "form", "{form}");
        let last = self
            .ok("setup.step", json!({"flow_id": flow, "input": settings}))
            .await;
        (flow, last["step"].clone())
    }

    /// The device the module added last, from `inventory.changed`.
    pub async fn added(&mut self, wait: Duration) -> Value {
        let n = self
            .wait_for("a device added", wait, |n| {
                n["method"] == "inventory.changed" && n["params"].get("added").is_some()
            })
            .await;
        n["params"]["added"][0].clone()
    }

    /// Answers a step of a conversation and returns the next step.
    pub async fn step(&mut self, flow: &str, input: Value) -> Value {
        let s = self
            .ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await;
        s["step"].clone()
    }

    /// Answers a step and returns the step it settles on: a `progress`
    /// step's outcome follows as `setup.updated` (Reconnect asks a device
    /// once its pace lets it).
    pub async fn settled(&mut self, flow: &str, input: Value) -> Value {
        let step = self.step(flow, input).await;
        if step["kind"] != "progress" {
            return step;
        }
        let updated = self
            .wait_for("the step after progress", Duration::from_secs(15), |n| {
                n["method"] == "setup.updated" && n["params"]["flow_id"] == json!(flow)
            })
            .await;
        updated["params"]["step"].clone()
    }

    /// Starts the `describe` conversation and opens `what` (a description's
    /// id, `new`, or `file:<name>`). Returns the flow and the form with the
    /// document.
    pub async fn describe(&mut self, what: &str) -> (String, Value) {
        let first = self.ok("setup.start", json!({"flow": "describe"})).await;
        assert_eq!(first["step"]["kind"], "choice", "{first}");
        let flow = first["flow_id"].as_str().unwrap().to_owned();
        let form = self.step(&flow, json!({"choice": what})).await;
        assert_eq!(form["kind"], "form", "{form}");
        (flow, form)
    }

    /// Checks `document` in an open `describe` conversation, chooses to try
    /// it, and answers its settings: the report.
    pub async fn try_document(&mut self, flow: &str, document: &str, settings: Value) -> Value {
        let checked = self.step(flow, json!({"document": document})).await;
        assert_eq!(checked["title"], "The description is correct", "{checked}");
        let form = self.step(flow, json!({"choice": "try"})).await;
        assert_eq!(form["kind"], "form", "{form}");
        let report = self.step(flow, settings).await;
        assert_eq!(report["kind"], "choice", "{report}");
        report
    }

    pub async fn shutdown(mut self, module: Module) {
        let _ = self.call("shutdown", json!({"reason": "stop"})).await;
        let r = tokio::time::timeout(Duration::from_secs(10), module.task)
            .await
            .expect("the module stops");
        r.unwrap().unwrap();
    }
}
