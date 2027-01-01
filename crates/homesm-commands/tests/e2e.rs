//! The commands module through the module protocol, as the core uses it:
//! a command added and run with a rule's input in an argument (no shell
//! reads it), one that fails and one past its time limit; a sensor read on
//! its timer from a program's JSON; a switch whose state a program prints;
//! and what is kept.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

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

    /// A set-up conversation answered with one form; its device's id.
    async fn add(&mut self, flow: &str, input: Value) -> String {
        let s = self.ok("setup.start", json!({"flow": flow})).await;
        assert_eq!(s["step"]["kind"], "form", "{s}");
        let done = self
            .ok("setup.step", json!({"flow_id": s["flow_id"], "input": input}))
            .await;
        assert_eq!(done["step"]["kind"], "done", "{done}");
        let added = self.wait("inventory.changed", |p| p.get("added").is_some()).await;
        added["added"][0]["device"].as_str().unwrap().to_owned()
    }

    async fn run(&mut self, device: &str, op: &str, capability: &str, command: &str, args: Value) -> Value {
        self.ok(
            "command",
            json!({"op": op, "device": device, "part": "main", "capability": capability, "command": command,
                   "args": args, "deadline_ms": 10000, "cause": {"by": "rule", "id": "test"}}),
        )
        .await;
        let op = op.to_owned();
        self.wait("operation.updated", move |p| {
            p["op"] == json!(op) && matches!(p["state"].as_str(), Some("confirmed" | "failed"))
        })
        .await
    }

    async fn reading(&mut self, device: &str, capability: &str, value: &str) -> Value {
        let (d, c, v) = (device.to_owned(), capability.to_owned(), value.to_owned());
        let p = self
            .wait("values.changed", move |p| {
                p["readings"].as_array().is_some_and(|r| {
                    r.iter().any(|x| {
                        x["device"] == json!(d) && x["capability"] == json!(c) && x["value"] == json!(v)
                    })
                })
            })
            .await;
        p["readings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["device"] == json!(device) && x["value"] == json!(value))
            .unwrap()["data"]
            .clone()
    }
}

fn start(dir: &Path) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "commands");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    };
    (endpoint, tokio::spawn(homesm_commands::run(args)))
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-commands-e2e-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn commands_sensors_and_switches_run_as_the_core_asks() {
    let dir = temp();
    std::fs::create_dir_all(&dir).unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = Core::connect(&endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "commands");
    let flows: Vec<&str> = h["module"]["setup"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert_eq!(flows, ["command", "sensor", "switch"]);
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;

    // A program that is not given by its full path is refused at set-up.
    let s = core.ok("setup.start", json!({"flow": "command"})).await;
    let again = core
        .ok(
            "setup.step",
            json!({"flow_id": s["flow_id"], "input": {"name": "Echo", "line": "echo hi"}}),
        )
        .await;
    assert_eq!(again["step"]["kind"], "form", "{again}");
    assert!(
        again["step"]["text"].as_str().unwrap().contains("full path"),
        "{again}"
    );

    // A command with a rule's input in an argument: what a shell would read stays text.
    let echo = core
        .add(
            "command",
            json!({"name": "Echo", "line": "/bin/echo got: {input}"}),
        )
        .await;
    let up = core
        .run(
            &echo,
            "op_1",
            "command_line",
            "run",
            json!({"input": "$(id); rm -rf / | x"}),
        )
        .await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert_eq!(up["result"]["output"], "got: $(id); rm -rf / | x\n");
    assert!(
        up["evidence"].as_str().unwrap().starts_with("echo exited 0"),
        "{up}"
    );
    // A failing program, and one past its limit.
    let fail = core
        .add("command", json!({"name": "False", "line": "/bin/false"}))
        .await;
    let up = core.run(&fail, "op_2", "command_line", "run", json!({})).await;
    assert_eq!(up["state"], "failed");
    assert!(up["error"].as_str().unwrap().contains("exited 1"), "{up}");
    let slow = core
        .add(
            "command",
            json!({"name": "Slow", "line": "/bin/sleep 5", "time_limit": 1}),
        )
        .await;
    let up = core.run(&slow, "op_3", "command_line", "run", json!({})).await;
    assert_eq!(up["state"], "failed");
    assert!(up["error"].as_str().unwrap().contains("ran past its 1 s"), "{up}");
    // An input where the command takes none is refused.
    let r = core
        .call(
            "command",
            json!({"op": "op_4", "device": fail, "part": "main", "capability": "command_line", "command": "run",
                   "args": {"input": "x"}, "deadline_ms": 10000, "cause": {"by": "rule", "id": "test"}}),
        )
        .await;
    assert!(r.is_err());

    // A sensor read from a program's JSON, on its timer (and now).
    let script = dir.join("temp.sh");
    std::fs::write(&script, "#!/bin/sh\necho '{\"disk\": {\"temperature\": 38.5}}'\n").unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let sensor = core
        .add(
            "sensor",
            json!({"name": "Disk", "line": script.to_string_lossy(), "measures": "temperature", "field": "disk.temperature", "every": 10}),
        )
        .await;
    assert_eq!(
        core.reading(&sensor, "temperature_measurement", "temperature")
            .await,
        json!(38.5)
    );

    // A switch: on and off are programs; its state is what a program prints.
    let flag = dir.join("flag");
    let on = dir.join("on.sh");
    let off = dir.join("off.sh");
    let state = dir.join("state.sh");
    for (p, body) in [
        (&on, format!("#!/bin/sh\necho on > {}\n", flag.display())),
        (&off, format!("#!/bin/sh\necho off > {}\n", flag.display())),
        (
            &state,
            format!("#!/bin/sh\ncat {} 2>/dev/null || echo off\n", flag.display()),
        ),
    ] {
        std::fs::write(p, body).unwrap();
        std::fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let sw = core
        .add(
            "switch",
            json!({"name": "Fan", "on": on.to_string_lossy(), "off": off.to_string_lossy(), "state": state.to_string_lossy(), "every": 10}),
        )
        .await;
    assert_eq!(core.reading(&sw, "onoff", "on").await, json!(false));
    let up = core.run(&sw, "op_5", "onoff", "turn_on", json!({})).await;
    assert_eq!(up["state"], "confirmed", "{up}");
    assert_eq!(core.reading(&sw, "onoff", "on").await, json!(true));
    assert_eq!(std::fs::read_to_string(&flag).unwrap().trim(), "on");

    // What is kept: the programs and limits, no names.
    let kept = std::fs::read_to_string(dir.join("data/commands.json")).unwrap();
    assert!(kept.contains("/bin/echo") && !kept.contains("Echo"), "{kept}");
    core.ok("device.remove", json!({"device": echo})).await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
