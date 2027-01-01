//! What the module's end-to-end tests share: the module started in the
//! test with its own folder, a fake core that reads `stored`, and the
//! set-up conversation walked through.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::path::PathBuf;

use homesm_oauth::testing::{self, Core};
use serde_json::{Value, json};

pub struct Module {
    pub dir: PathBuf,
    pub endpoint: String,
    pub task: tokio::task::JoinHandle<std::io::Result<()>>,
}

/// Starts the module with `rest` arguments (the fakes' addresses).
pub fn start(rest: &[&str]) -> Module {
    start_in(testing::temp("calsync"), rest)
}

pub fn start_in(dir: PathBuf, rest: &[&str]) -> Module {
    let args = testing::args(&dir, "calsync", rest);
    let endpoint = args.endpoint.clone();
    let task = tokio::spawn(homesm_calsync::run(args));
    Module { dir, endpoint, task }
}

/// A core that says hello reading `stored`, takes the snapshots and
/// subscribes.
pub async fn core(endpoint: &str) -> (Core, Value) {
    let mut c = Core::connect(endpoint).await;
    let h = c
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": homesm_base::catalogue::VERSION, "reads": ["stored"]}),
        )
        .await;
    assert_eq!(h["module"]["id"], "calsync", "{h}");
    let inv = c.ok("inventory.snapshot", json!({})).await;
    let values = c.ok("values.snapshot", json!({})).await;
    c.ok("subscribe", json!({"from": values["cursor"]})).await;
    (c, inv)
}

/// The step after `input`, past progress steps.
pub async fn step(core: &mut Core, flow: &Value, input: Value) -> Value {
    let mut s = core.step(flow, input).await;
    while s["kind"] == "progress" {
        s = core.moved(flow).await;
    }
    s
}

/// A device added (`inventory.changed`), its id.
pub async fn added_device(core: &mut Core) -> String {
    let inv = core
        .wait("inventory.changed", |p| {
            p["added"].as_array().is_some_and(|a| !a.is_empty())
                || p["updated"].as_array().is_some_and(|a| !a.is_empty())
        })
        .await;
    let list = if inv["added"].as_array().is_some_and(|a| !a.is_empty()) {
        &inv["added"]
    } else {
        &inv["updated"]
    };
    list[0]["device"].as_str().unwrap().to_owned()
}

/// The next full set of a calendar's index, all its pages.
pub async fn full_horizon(core: &mut Core, device: &str) -> Vec<Value> {
    let first = core
        .wait("calendar.horizon", |p| {
            p["calendar"] == device && p["full"] == true
        })
        .await;
    let mut items: Vec<Value> = first["upsert"].as_array().cloned().unwrap_or_default();
    let mut more = first["more"] == true;
    while more {
        let next = core.wait("calendar.horizon", |p| p["calendar"] == device).await;
        items.extend(next["upsert"].as_array().cloned().unwrap_or_default());
        more = next["more"] == true;
    }
    items
}

/// A calendar write as a command: its op, and once accepted.
pub async fn write(core: &mut Core, device: &str, command: &str, args: Value) -> String {
    let op = format!("op_{}", homesm_base::ids::random(8).to_ascii_lowercase());
    core.ok(
        "command",
        json!({"op": op, "device": device, "part": "main", "capability": "calendar", "command": command,
               "args": args, "deadline_ms": 15000, "cause": {"by": "person", "id": "u_amy"}}),
    )
    .await;
    op
}

/// The refusal of a calendar write: its code and data.
pub async fn refused(core: &mut Core, device: &str, command: &str, args: Value) -> (i32, Value) {
    let op = format!("op_{}", homesm_base::ids::random(8).to_ascii_lowercase());
    match core
        .call(
            "command",
            json!({"op": op, "device": device, "part": "main", "capability": "calendar", "command": command,
                   "args": args, "deadline_ms": 15000, "cause": {"by": "person", "id": "u_amy"}}),
        )
        .await
    {
        Err(e) => (e.code, e.data.unwrap_or(Value::Null)),
        Ok(v) => panic!("{command} was taken: {v}"),
    }
}

pub fn find<'a>(items: &'a [Value], title: &str) -> Option<&'a Value> {
    items.iter().find(|o| o["title"] == title)
}
