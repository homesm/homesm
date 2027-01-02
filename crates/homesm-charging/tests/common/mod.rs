//! What the end-to-end tests share: the core's side of the module protocol,
//! and the module started on a data folder of its own.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

pub struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    pub seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
    /// Readings [`Core::reading`] gave already, by notification and place.
    used: HashSet<(usize, usize)>,
}

impl Core {
    pub async fn connect(endpoint: &str) -> Core {
        for _ in 0..100 {
            if let Ok(s) = connect(endpoint).await {
                return Core {
                    ws: ws_client(s).await.unwrap(),
                    next: 1,
                    seen: Vec::new(),
                    unread: VecDeque::new(),
                    used: HashSet::new(),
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

    /// The next notification of `method` that `pred` accepts, read or not
    /// yet read.
    pub async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> (usize, Value) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(pos) = self
                .unread
                .iter()
                .position(|&i| self.seen[i].0 == method && pred(&self.seen[i].1))
            {
                let i = self.unread.remove(pos).unwrap();
                return (i, self.seen[i].1.clone());
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no {method} as expected; seen {:#?}", self.seen);
            }
            let _ = tokio::time::timeout(Duration::from_secs(15), self.read()).await;
        }
    }

    /// The outcome of a command.
    pub async fn outcome(&mut self, op: &str) -> Value {
        self.wait("operation.updated", |p| p["op"] == op).await.1
    }

    /// The next reading of a value of a device that `pred` accepts.
    pub async fn reading(
        &mut self,
        device: &str,
        part: &str,
        value: &str,
        pred: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            for (i, (method, p)) in self.seen.iter().enumerate() {
                if method != "values.changed" {
                    continue;
                }
                for (j, r) in p["readings"].as_array().into_iter().flatten().enumerate() {
                    let ours = r["device"] == device && r["part"] == part && r["value"] == value;
                    if ours && !self.used.contains(&(i, j)) && pred(r) {
                        self.used.insert((i, j));
                        return r.clone();
                    }
                }
            }
            if tokio::time::Instant::now() > deadline {
                panic!(
                    "no reading of {device} {part} {value} as expected; seen {:#?}",
                    self.seen
                );
            }
            let _ = tokio::time::timeout(Duration::from_secs(15), self.read()).await;
        }
    }
}

/// A reading of `value` of a device's part in a notification or snapshot.
pub fn find<'a>(params: &'a Value, device: &str, part: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .rev()
        .find(|r| r["device"] == device && r["part"] == part && r["value"] == value)
}

pub fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("homesm-charging-{name}-{}", homesm_base::ids::random(8)))
}

/// A port no one listens on, to give the module.
pub fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

pub fn start(dir: &Path, rest: Vec<String>) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "charging");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    (endpoint, tokio::spawn(homesm_charging::run(args)))
}

pub async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "charging");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

pub async fn stop(mut core: Core, module: tokio::task::JoinHandle<std::io::Result<()>>) {
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

pub fn command(op: &str, device: &str, part: &str, capability: &str, command: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": part, "capability": capability, "command": command,
        "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
    })
}
