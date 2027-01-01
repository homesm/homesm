//! The whole program: a core started as it is installed with the simulated
//! module, whose home file has a Zigbee network with a plug on it. Through
//! the API: its map read (the radio and the plug, by their ids); the
//! network stopped (its plug offline, a command and a pairing
//! window refused, the change recorded), still stopped after the module
//! starts again, started (the plug back) and restarted; refused for a person
//! who may not turn modules on and off and for a network the module does not
//! report. A second home: a Zigbee network set up there is its own, unseen
//! and refused in the first home, stopped there by a person who configures
//! it, and shared with every home. Linux only, where the module host starts
//! modules as processes.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const PASSWORD: &str = "a long enough password";

/// The simulated home: one Zigbee network and a plug on it.
const HOME: &str = "format: 1
zigbee: {radio: smhub, channel: 20}
devices:
  - id: zb_plug
    type: plug
    label: Zigbee plug
    network: zigbee
";

async fn read_http(s: &mut TcpStream) -> (String, Vec<u8>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            let len: usize = head
                .lines()
                .find_map(|l| {
                    let (n, v) = l.split_once(':')?;
                    n.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse().ok())?
                })
                .unwrap_or(0);
            while buf.len() < i + 4 + len {
                match s.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            return (head, buf[i + 4..].to_vec());
        }
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return (String::from_utf8_lossy(&buf).to_string(), Vec::new()),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// The API as a signed-in browser uses it.
struct Api {
    port: u16,
    cookie: String,
}

impl Api {
    async fn call(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let req = format!(
            "{method} /api/v1{path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Requested-With: homesm\r\nCookie: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.port,
            self.cookie,
            body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let (head, body) = read_http(&mut s).await;
        let status = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        for l in head.lines() {
            if let Some(v) = l
                .strip_prefix("set-cookie: ")
                .or_else(|| l.strip_prefix("Set-Cookie: "))
            {
                self.cookie = v.split(';').next().unwrap_or_default().to_owned();
            }
        }
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.call(method, path, body).await;
        assert!((200..300).contains(&s), "{method} {path}: {s} {v}");
        v
    }

    /// Asks until `ok` holds for the answer, for up to 30 s.
    async fn until(&mut self, path: &str, ok: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let (_, v) = self.call("GET", path, None).await;
            if ok(&v) {
                return v;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "{path}: {v}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Asks the network to stop, start or restart and waits for the
    /// operation's end; the operation as it ended.
    async fn network(&mut self, verb: &str) -> Value {
        let (st, op) = self
            .call("POST", &format!("/modules/sim/networks/zigbee/{verb}"), None)
            .await;
        assert_eq!(st, 202, "{verb}: {op}");
        assert_eq!(op["kind"], format!("network_{verb}"), "{op}");
        let id = op["id"].as_str().unwrap().to_owned();
        let end = self
            .until(&format!("/operations/{id}"), |o| {
                o["state"] != "running" && o["state"] != "queued"
            })
            .await;
        assert_eq!(end["state"], "done", "{verb}: {end}");
        end
    }
}

struct Home {
    core: Child,
    dir: PathBuf,
    port: u16,
}

impl Home {
    fn start(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("homesm-networks-{name}-{}", std::process::id()));
        let sim = dir.join("modules").join("sim");
        std::fs::create_dir_all(&sim).unwrap();
        std::fs::write(sim.join("home.yaml"), HOME).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let core = Command::new(env!("CARGO_BIN_EXE_homesm"))
            .args(["core", "--data"])
            .arg(&dir)
            .args(["--listen", &format!("127.0.0.1:{port}")])
            .env_remove("XDG_RUNTIME_DIR")
            // A test reaches no service: it looks for no updates.
            .env("HOMESM_UPDATES", "")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Home { core, dir, port }
    }

    async fn ready(&self) -> Api {
        let start = Instant::now();
        while TcpStream::connect(("127.0.0.1", self.port)).await.is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the core did not start"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Api {
            port: self.port,
            cookie: String::new(),
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.core.kill();
        let _ = self.core.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn zigbee(module: &Value) -> Value {
    module["networks"]
        .as_array()
        .and_then(|n| n.iter().find(|n| n["id"] == "zigbee"))
        .cloned()
        .unwrap_or(Value::Null)
}

fn plug(devices: &Value) -> Value {
    devices
        .as_array()
        .and_then(|d| {
            d.iter()
                .find(|d| d["module"] == "sim" && d["network"] == "zigbee")
        })
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test(flavor = "current_thread")]
async fn a_network_is_stopped_kept_stopped_started_and_restarted() {
    let h = Home::start("stop");
    let mut amy = h.ready().await;
    amy.ok(
        "POST",
        "/system/setup",
        Some(json!({"home_name": "Our home", "time_zone": "Europe/London",
            "person": {"name": "Amy", "user": "amy", "password": PASSWORD}})),
    )
    .await;
    amy.ok(
        "POST",
        "/people",
        Some(json!({"name": "Bob", "user": "bob", "password": PASSWORD, "rights": {"home": "configure"}})),
    )
    .await;
    let mut bob = h.ready().await;
    bob.ok(
        "POST",
        "/session/sign-in",
        Some(json!({"user": "bob", "password": PASSWORD})),
    )
    .await;
    amy.ok("PATCH", "/modules/sim", Some(json!({"enabled": true})))
        .await;
    let m = amy
        .until("/modules/sim", |m| {
            m["state"] == "running" && zigbee(m)["state"] == "running"
        })
        .await;
    assert_eq!(zigbee(&m)["control"], true, "{m}");
    let devices = amy
        .until("/devices", |d| plug(d)["availability"] == "online")
        .await;
    let plug_id = plug(&devices)["id"].as_str().unwrap().to_owned();

    // The map: none read yet; Bob may not read it; read, it names the plug
    // by its id here and the radio by its own.
    assert_eq!(zigbee(&m)["map"], true, "{m}");
    let (st, e) = amy.call("GET", "/modules/sim/networks/zigbee/map", None).await;
    assert_eq!((st, e["error"]["code"].as_str()), (404, Some("not_found")), "{e}");
    let (st, e) = bob.call("POST", "/modules/sim/networks/zigbee/map", None).await;
    assert_eq!((st, e["error"]["code"].as_str()), (403, Some("forbidden")), "{e}");
    let end = amy.network("map").await;
    assert!(
        end["evidence"]
            .as_str()
            .is_some_and(|e| e.ends_with("router: 1.")),
        "{end}"
    );
    let map = amy.ok("GET", "/modules/sim/networks/zigbee/map", None).await;
    assert_eq!(map["hidden"], 0, "{map}");
    assert!(map["read_at"].as_str().is_some(), "{map}");
    let links = map["links"].as_array().unwrap();
    assert!(
        links.iter().any(|l| l["from"]["radio"] == "smhub"
            && l["to"]["device"] == plug_id.as_str()
            && l["relation"] == "child"),
        "{map}"
    );
    assert!(
        links.iter().any(|l| l["from"]["device"] == plug_id.as_str()
            && l["to"]["radio"] == "smhub"
            && l["lqi"].is_u64()),
        "{map}"
    );

    // Who may, and which network.
    let (st, e) = bob.call("POST", "/modules/sim/networks/zigbee/stop", None).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (403, Some("forbidden")),
        "configure for the home is not enough: {e}"
    );
    let (st, e) = amy.call("POST", "/modules/sim/networks/nowhere/stop", None).await;
    assert_eq!((st, e["error"]["code"].as_str()), (422, Some("invalid")), "{e}");

    // Stopped: the plug offline, a command and a pairing window refused.
    let end = amy.network("stop").await;
    assert!(end["evidence"].as_str().is_some(), "{end}");
    let m = amy
        .until("/modules/sim", |m| zigbee(m)["state"] == "stopped")
        .await;
    assert_eq!(zigbee(&m)["radios"][0]["state"], "stopped", "{m}");
    amy.until("/devices", |d| plug(d)["availability"] == "offline")
        .await;
    let (st, e) = amy
        .call(
            "POST",
            &format!("/devices/{plug_id}/command"),
            Some(json!({"part": "main", "capability": "onoff", "command": "turn_on"})),
        )
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (503, Some("device_unavailable")),
        "{e}"
    );
    let (st, e) = amy
        .call(
            "POST",
            "/modules/sim/pairing",
            Some(json!({"duration": "PT1M", "network": "zigbee"})),
        )
        .await;
    assert_eq!((st, e["error"]["code"].as_str()), (409, Some("conflict")), "{e}");
    let changes = amy.ok("GET", "/changes", None).await;
    let last = &changes["entries"][0];
    assert_eq!(
        (
            last["what"].as_str(),
            last["subject"]["kind"].as_str(),
            last["subject"]["id"].as_str(),
            last["undo"].as_str()
        ),
        (
            Some("network.stopped"),
            Some("network"),
            Some("sim/zigbee"),
            Some("not_possible")
        ),
        "{changes}"
    );
    // A stopped network's map is not read.
    let (st, e) = amy.call("POST", "/modules/sim/networks/zigbee/map", None).await;
    assert_eq!((st, e["error"]["code"].as_str()), (409, Some("conflict")), "{e}");
    // Stopping it again is done at once.
    amy.network("stop").await;

    // The module starts again: the network is still stopped.
    let before = amy.ok("GET", "/modules/sim", None).await["started"].clone();
    amy.ok("POST", "/modules/sim/restart", None).await;
    let m = amy
        .until("/modules/sim", |m| {
            m["started"] != before && m["state"] == "running" && zigbee(m)["state"] == "stopped"
        })
        .await;
    assert_eq!(zigbee(&m)["control"], true, "{m}");
    let devices = amy.ok("GET", "/devices", None).await;
    assert_eq!(plug(&devices)["availability"], "offline", "{devices}");

    // Started: running, the plug back and answering.
    amy.network("start").await;
    amy.until("/modules/sim", |m| zigbee(m)["state"] == "running")
        .await;
    amy.until("/devices", |d| plug(d)["availability"] == "online")
        .await;
    let (st, e) = amy
        .call(
            "POST",
            &format!("/devices/{plug_id}/command"),
            Some(json!({"part": "main", "capability": "onoff", "command": "turn_on"})),
        )
        .await;
    assert_eq!(st, 202, "{e}");
    let changes = amy.ok("GET", "/changes", None).await;
    assert_eq!(changes["entries"][0]["what"], "network.started", "{changes}");

    // Restarted: running again, the plug back; a restart is not recorded.
    amy.network("restart").await;
    amy.until("/modules/sim", |m| zigbee(m)["state"] == "running")
        .await;
    amy.until("/devices", |d| plug(d)["availability"] == "online")
        .await;
    let changes = amy.ok("GET", "/changes", None).await;
    assert_eq!(changes["entries"][0]["what"], "network.started", "{changes}");
}

fn network<'a>(module: &'a Value, id: &str) -> Option<&'a Value> {
    module["networks"].as_array()?.iter().find(|n| n["id"] == id)
}

#[tokio::test(flavor = "current_thread")]
async fn a_network_set_up_in_a_second_home_is_its_own() {
    let h = Home::start("homes");
    let mut amy = h.ready().await;
    amy.ok(
        "POST",
        "/system/setup",
        Some(json!({"home_name": "Our home", "time_zone": "Europe/London",
            "person": {"name": "Amy", "user": "amy", "password": PASSWORD}})),
    )
    .await;
    amy.ok(
        "POST",
        "/people",
        Some(json!({"name": "Bob", "user": "bob", "password": PASSWORD, "rights": {"home": "configure"}})),
    )
    .await;
    let mut bob = h.ready().await;
    bob.ok(
        "POST",
        "/session/sign-in",
        Some(json!({"user": "bob", "password": PASSWORD})),
    )
    .await;
    amy.ok("PATCH", "/modules/sim", Some(json!({"enabled": true})))
        .await;
    amy.until("/modules/sim", |m| {
        m["state"] == "running" && zigbee(m)["state"] == "running"
    })
    .await;
    let flat = amy
        .ok(
            "POST",
            "/installation/homes",
            Some(json!({"name": "Garden flat"})),
        )
        .await;
    let fid = flat["id"].as_str().unwrap().to_owned();
    let there = |p: &str| format!("/homes/{fid}/api{p}");

    // The flat sets up a network of its own, on another radio.
    let step = amy
        .ok(
            "POST",
            &there("/modules/sim/setup"),
            Some(json!({"flow": "zigbee"})),
        )
        .await;
    assert_eq!(step["step"]["kind"], "choice", "{step}");
    let flow = step["flow_id"].as_str().unwrap().to_owned();
    let end = amy
        .ok(
            "POST",
            &there(&format!("/setup/{flow}/step")),
            Some(json!({"input": {"choice": "ultima"}})),
        )
        .await;
    assert_eq!(end["step"]["kind"], "done", "{end}");
    let m = amy
        .until(&there("/modules/sim"), |m| {
            network(m, "zigbee2").is_some_and(|n| n["homes"] == json!([fid]))
        })
        .await;
    assert!(
        network(&m, "zigbee").is_some_and(|n| n.get("homes").is_none()),
        "{m}"
    );

    // The first home does not see it, and may not pair on it.
    let m = amy.ok("GET", "/modules/sim", None).await;
    assert!(network(&m, "zigbee2").is_none(), "{m}");
    assert!(network(&m, "zigbee").is_some(), "{m}");
    let (st, e) = amy
        .call(
            "POST",
            "/modules/sim/pairing",
            Some(json!({"duration": "PT1M", "network": "zigbee2"})),
        )
        .await;
    assert_eq!((st, e["error"]["field"].as_str()), (422, Some("/network")), "{e}");

    // Bob configures the flat: he stops and starts its own network, not the shared one.
    let (st, e) = bob.call("POST", "/modules/sim/networks/zigbee/stop", None).await;
    assert_eq!(st, 403, "{e}");
    for verb in ["stop", "start"] {
        let (st, op) = bob
            .call(
                "POST",
                &there(&format!("/modules/sim/networks/zigbee2/{verb}")),
                None,
            )
            .await;
        assert_eq!(st, 202, "{verb}: {op}");
        let id = op["id"].as_str().unwrap().to_owned();
        let end = bob
            .until(&there(&format!("/operations/{id}")), |o| {
                o["state"] != "running" && o["state"] != "queued"
            })
            .await;
        assert_eq!(end["state"], "done", "{verb}: {end}");
    }

    // Shared with every home: the first home sees it too.
    amy.ok(
        "PATCH",
        "/modules/sim/networks/zigbee2",
        Some(json!({"homes": null})),
    )
    .await;
    let m = amy.ok("GET", "/modules/sim", None).await;
    let shared = network(&m, "zigbee2").cloned().unwrap_or(Value::Null);
    assert!(shared.get("homes").is_none(), "{m}");
    assert_eq!(shared["devices_by_home"].as_array().map(Vec::len), Some(2), "{m}");

    // Each home's card counts its own devices, and leaves out a network that
    // has none of them.
    let zigbee_of = |list: &Value| {
        list["networks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == "zigbee")
            .cloned()
    };
    let devices = amy.ok("GET", "/devices", None).await;
    let own = devices
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["module"] == "sim" && d["network"] == "zigbee")
        .count();
    assert!(own > 0, "{devices}");
    let card = amy.ok("GET", "/system/summary", None).await;
    assert_eq!(zigbee_of(&card).unwrap()["devices"], own, "{card}");
    let card = amy.ok("GET", &there("/system/summary"), None).await;
    assert_eq!(zigbee_of(&card), None, "{card}");
    // Chosen for the flat too, it is named there with none of its devices.
    amy.ok(
        "PATCH",
        "/modules/sim/networks/zigbee",
        Some(json!({"homes": ["p_home", fid]})),
    )
    .await;
    let card = amy.ok("GET", &there("/system/summary"), None).await;
    assert_eq!(zigbee_of(&card).unwrap()["devices"], 0, "{card}");
}
