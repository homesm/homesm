//! What every maker's end-to-end test shares: starting the module against
//! a fake, the steps of adding an account, waiting for values and
//! outcomes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use homesm_oauth::testing::{Core, args, reading, temp};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

pub struct Run {
    pub endpoint: String,
    pub module: JoinHandle<std::io::Result<()>>,
}

/// Starts the module with these arguments and the tests' short waits.
pub fn start(dir: &Path, rest: &[&str]) -> Run {
    let mut all: Vec<&str> = rest.to_vec();
    for (k, v) in [("--poll-ms", "400"), ("--confirm-ms", "100")] {
        if !rest.contains(&k) {
            all.extend([k, v]);
        }
    }
    let a = args(dir, "cars", &all);
    let endpoint = a.endpoint.clone();
    Run {
        endpoint,
        module: tokio::spawn(homesm_cars::run(a)),
    }
}

pub fn new_dir() -> PathBuf {
    temp("cars")
}

pub async fn stop(core: &mut Core, run: Run) {
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), run.module).await;
}

/// The state in a sign-in page's address.
pub fn state_of(url: &str) -> String {
    let q = url.split_once('?').map(|(_, q)| q).unwrap_or_default();
    homesm_oauth::parse_query(q)
        .into_iter()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v)
        .unwrap_or_default()
}

/// A query parameter of an address.
pub fn param(url: &str, name: &str) -> Option<String> {
    let q = url.split_once('?').map(|(_, q)| q).unwrap_or_default();
    homesm_oauth::parse_query(q)
        .into_iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v)
}

/// Starts `add` and chooses the maker: the flow and its next step.
pub async fn add(core: &mut Core, brand: &str) -> (Value, Value) {
    let (flow, step) = core.start_flow("add").await;
    assert_eq!(step["kind"], "choice", "{step}");
    assert!(
        step["choices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == brand),
        "{step}"
    );
    let step = core.step(&flow, json!({"choice": brand})).await;
    (flow, step)
}

/// Waits until the last reading of a car's vehicle value, in any
/// `values.changed` seen so far or still to come, is `want`.
pub async fn value(core: &mut Core, device: &str, value: &str, want: Value) {
    let last = |core: &Core| {
        core.seen("values.changed")
            .iter()
            .rev()
            .find_map(|p| reading(p, device, "main", value).map(|r| r["data"].clone()))
    };
    for _ in 0..200 {
        if last(core).as_ref() == Some(&want) {
            return;
        }
        core.settle(100).await;
    }
    panic!("{device} {value} is {:?}, not {want}", last(core));
}

/// The devices added so far, by id.
pub async fn added(core: &mut Core, n: usize) -> Vec<Value> {
    for _ in 0..200 {
        let all: Vec<Value> = core
            .seen("inventory.changed")
            .iter()
            .flat_map(|p| p["added"].as_array().cloned().unwrap_or_default())
            .collect();
        let mut ids: Vec<&str> = all.iter().filter_map(|d| d["device"].as_str()).collect();
        ids.sort();
        ids.dedup();
        if ids.len() >= n {
            return all;
        }
        core.settle(100).await;
    }
    panic!(
        "fewer than {n} devices added; seen {:#?}",
        core.seen("inventory.changed")
    );
}

/// Waits until `n` devices were removed in all.
pub async fn removed(core: &mut Core, n: usize) {
    for _ in 0..200 {
        let count: usize = core
            .seen("inventory.changed")
            .iter()
            .map(|p| p["removed"].as_array().map_or(0, Vec::len))
            .sum();
        if count >= n {
            return;
        }
        core.settle(100).await;
    }
    panic!(
        "fewer than {n} devices removed; seen {:#?}",
        core.seen("inventory.changed")
    );
}

/// The device as last added.
pub fn device<'a>(all: &'a [Value], id: &str) -> &'a Value {
    all.iter().rev().find(|d| d["device"] == id).unwrap()
}

/// Waits for a health whose detail contains `text`, among the health
/// messages not yet taken, received or still to come: a later one does not
/// hide it, and one message answers one wait only. With `None`, waits for
/// the health to be ok now: the last one received.
pub async fn health(core: &mut Core, text: Option<&str>) -> Value {
    if let Some(t) = text {
        return core
            .wait("health.changed", |h| {
                h["detail"].as_str().unwrap_or_default().contains(t)
            })
            .await;
    }
    for _ in 0..200 {
        if let Some(h) = core.seen("health.changed").last().filter(|h| h["state"] == "ok") {
            return h.clone();
        }
        core.settle(100).await;
    }
    panic!("no health with {text:?}; seen {:#?}", core.seen("health.changed"));
}

/// An outcome's state and its evidence or error.
pub fn op(o: &Value) -> (String, String) {
    (
        o["state"].as_str().unwrap_or_default().to_owned(),
        o["error"]
            .as_str()
            .or(o["evidence"].as_str())
            .unwrap_or_default()
            .to_owned(),
    )
}

/// The secrets file: there, readable by the module's user only.
pub fn secrets(dir: &Path) -> String {
    let p = dir.join("data/secrets.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::read_to_string(p).unwrap()
}

pub fn accounts(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("data/accounts.json")).unwrap()
}

/// Removes the only account (or the one whose title contains `which`).
pub async fn remove(core: &mut Core, which: &str) {
    let (flow, step) = core.start_flow("remove_account").await;
    assert_eq!(step["kind"], "choice", "{step}");
    let id = step["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"].as_str().unwrap_or_default().contains(which))
        .unwrap()["id"]
        .clone();
    let step = core.step(&flow, json!({"choice": id})).await;
    assert_eq!(step["kind"], "choice", "{step}");
    let step = core.step(&flow, json!({"choice": "remove"})).await;
    assert_eq!(step["kind"], "done", "{step}");
}
