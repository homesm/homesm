//! The SMLIGHT module end to end against fake SLZB devices on local
//! addresses (SLZB-OS's API v3 and its WebSocket as published, with the
//! SLZB-Ultima3's recorded answers), a fake update server with SMLIGHT's
//! recorded lists, and a fake mDNS responder. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fake;

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_modkit::mdns::build;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use fake::{FakeSlzb, Responder, SlzbState, UpdateServer, lock};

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

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    async fn updated(&mut self, flow: &str) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == flow).await["step"].clone()
    }

    /// The last description of a device announced so far, waiting for one
    /// that `pred` accepts.
    async fn device(&mut self, id: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let inv = self.ok("inventory.snapshot", json!({})).await;
            if let Some(d) = inv["devices"]
                .as_array()
                .unwrap()
                .iter()
                .find(|d| d["device"] == id)
                .filter(|d| pred(d))
            {
                return d.clone();
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no device {id} as expected: {inv:#}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn reading(&mut self, device: &str, part: &str, capability: &str, value: &str) -> Value {
        let v = self.ok("values.snapshot", json!({})).await;
        v["readings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| {
                r["device"] == device
                    && r["part"] == part
                    && r["capability"] == capability
                    && r["value"] == value
            })
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// Waits until a value's data is `want`.
    async fn value_is(
        &mut self,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
        want: Value,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let r = self.reading(device, part, capability, value).await;
            if r["data"] == want {
                return r;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("{device} {part} {capability}.{value} is {r}, not {want}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn health_until(&mut self, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let h = self.ok("health", json!({})).await;
            if pred(&h) {
                return h;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("the health did not become as expected: {h}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn command(&mut self, op: &str, device: &str, part: &str, cap: &str, cmd: &str) -> Value {
        self.ok("command", command(op, device, part, cap, cmd, 15_000))
            .await;
        self.wait("operation.updated", |p| p["op"] == op && p["state"] != "running")
            .await
    }

    /// Waits for an operation's final state.
    async fn ended(&mut self, op: &str) -> Value {
        self.wait("operation.updated", |p| {
            p["op"] == op && !matches!(p["state"].as_str(), Some("running" | "queued"))
        })
        .await
    }
}

fn command(op: &str, device: &str, part: &str, cap: &str, cmd: &str, deadline: u64) -> Value {
    json!({
        "op": op, "device": device, "part": part, "capability": cap, "command": cmd,
        "deadline_ms": deadline, "cause": {"by": "person", "id": "p_owner"}
    })
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-smlight-e2e-{}", homesm_base::ids::random(8)))
}

fn start(dir: &Path, rest: Vec<String>) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(
        &dir.join("run"),
        &format!("smlight-{}", homesm_base::ids::random(4)),
    );
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    (endpoint, tokio::spawn(homesm_smlight::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "smlight");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn args(mdns: &str, updates: &str, extra: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = ["--discovery-ms", "300", "--mdns", mdns, "--updates", updates]
        .iter()
        .map(|s| s.to_string())
        .collect();
    v.extend(extra.iter().map(|s| s.to_string()));
    v
}

fn part<'a>(d: &'a Value, id: &str) -> &'a Value {
    d["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["part"] == id)
        .unwrap_or_else(|| panic!("no part {id} in {d}"))
}

fn caps(part: &Value) -> Vec<String> {
    part["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap().to_owned())
        .collect()
}

fn choice<'a>(step: &'a Value, id: &str) -> &'a Value {
    step["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no choice {id} in {step}"))
}

/// Adds the device at `host` by its address; returns the last step.
async fn add_by_address(core: &mut Core, host: &str) -> (String, Value) {
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "progress");
    let step = core.updated(&flow).await;
    assert_eq!(step["kind"], "choice", "{step}");
    let step = core.step(&flow, json!({"choice": "address"})).await;
    assert_eq!(step["kind"], "form");
    let step = core.step(&flow, json!({"address": host})).await;
    (flow, step)
}

/// A UDP address where nobody answers mDNS.
async fn silent() -> Responder {
    Responder::start(Vec::new()).await
}

#[tokio::test(flavor = "current_thread")]
async fn an_slzb06_with_one_radio_is_added_by_address_and_used() {
    let dir = temp();
    let mut lists = BTreeMap::new();
    lists.insert(
        "type=ESP".to_owned(),
        json!({"fw": [
            {"rev": "20261201", "ver": "v3.4.6", "notes": "<b>New</b> things &amp; fixes", "link": "https://updates.smlight.tech/fw/v3.4.6.bin"},
            {"rev": "20261130", "ver": "v3.4.6.dev2", "notes": "dev", "link": "https://updates.smlight.tech/fw/dev2.bin"},
            {"rev": "20261001", "ver": "v3.4.4", "notes": "old", "link": "https://updates.smlight.tech/fw/v3.4.4.bin"}
        ]}),
    );
    lists.insert(
        "type=ZB&format=slzb&device=1&idx=0&hw=2".to_owned(),
        json!([
            {"type": "0", "baud": 115200, "prod": true, "rev": "20250101", "notes": "Zigbee coordinator", "link": "https://updates.smlight.tech/zb/a.bin"},
            {"type": "1", "baud": 115200, "prod": true, "rev": "20260101", "notes": "router", "link": "https://updates.smlight.tech/zb/b.bin"},
            {"type": "0", "baud": 115200, "prod": false, "rev": "20260202", "notes": "dev", "link": "https://updates.smlight.tech/zb/c.bin"}
        ]),
    );
    let up = UpdateServer::start(lists).await;
    let dev = FakeSlzb::start("127.0.0.1", 0, SlzbState::slzb06("AA:BB:CC:00:00:06")).await;
    let mdns = silent().await;
    let (endpoint, module) = start(&dir, args(&mdns.addr.to_string(), &up.url(), &[]));
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0));
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok");

    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.updated(&flow).await;
    assert_eq!(
        step["text"],
        "No SLZB device answered on this network. No SMHUB was found."
    );
    assert_eq!(
        step["choices"].as_array().map(Vec::len),
        Some(1),
        "only the address: {step}"
    );
    let (flow, step) = add_by_address(&mut core, &dev.host()).await;
    assert_eq!(step["kind"], "progress", "{step}");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    let id = "slzb_aabbcc000006";
    assert_eq!(done["device"], id);

    // The device and its radio.
    let d = core.device(id, |d| d["availability"] == "online").await;
    assert_eq!(d["model"], "SLZB-06");
    assert_eq!(d["maker"], "SMLIGHT");
    assert_eq!(d["kind"], "computer");
    assert_eq!(d["versions"]["software"], "v3.4.5.dev1");
    assert_eq!(d["identifiers"][0]["value"], "aa:bb:cc:00:00:06");
    assert!(d["firmware"].is_object(), "{d}");
    assert_eq!(part(&d, "main")["label"], "SLZB-06");
    assert_eq!(part(&d, "leds")["label"], "LEDs");
    assert_eq!(part(&d, "night_mode")["label"], "LED night mode");
    let main_caps = caps(part(&d, "main"));
    for c in [
        "temperature_measurement",
        "memory",
        "storage",
        "uptime",
        "network_link",
        "internet_connection",
        "restart",
    ] {
        assert!(main_caps.iter().any(|x| x == c), "{c} in {main_caps:?}");
    }
    assert!(!main_caps.iter().any(|x| x == "signal"), "on Ethernet: no signal");
    let r = core
        .device(&format!("{id}_r1"), |d| d["availability"] == "online")
        .await;
    assert_eq!(r["model"], "CC2652P radio");
    assert_eq!(r["maker"], "Texas Instruments");
    assert_eq!(r["via"], id);
    assert_eq!(r["part_of"], id);
    assert_eq!(r["versions"]["software"], "20240710");
    assert_eq!(r["suggested_name"], "SLZB-06 radio 1");

    // What it reported, read once, and the internet it looked up when asked.
    core.value_is(id, "main", "temperature_measurement", "temperature", json!(44.5))
        .await;
    core.value_is(id, "main", "memory", "used", json!(110000.0)).await;
    core.value_is(id, "main", "network_link", "medium", json!("ethernet"))
        .await;
    core.value_is(id, "main", "network_link", "speed", json!(100_000_000.0))
        .await;
    core.value_is(id, "main", "internet_connection", "state", json!("connected"))
        .await;
    core.value_is(id, "leds", "onoff", "on", json!(true)).await;
    core.value_is(
        &format!("{id}_r1"),
        "main",
        "network_radio",
        "role",
        json!("zigbee_coordinator"),
    )
    .await;
    core.value_is(
        &format!("{id}_r1"),
        "main",
        "network_radio",
        "address",
        json!("tcp://127.0.0.1:6638"),
    )
    .await;
    let since = core.reading(id, "main", "uptime", "since").await;
    assert!(since["data"].as_str().unwrap().ends_with('Z'), "{since}");
    {
        let s = lock(&dev.state);
        for r in [
            "system",
            "network",
            "internet",
            "radios",
            "radioflash",
            "ota",
            "leds",
            "updates",
        ] {
            assert!(s.subs.iter().any(|x| x == r), "subscribed to {r}: {:?}", s.subs);
        }
        assert!(!s.subs.iter().any(|x| x == "lte"), "no LTE on an SLZB-06");
    }
    assert_eq!(dev.posted("/api/v3/internet/check"), vec![json!({})]);

    // A pushed change is merged and reported.
    dev.change("system", json!({"temp": 46.0, "uptimeMs": 610000}));
    core.value_is(id, "main", "temperature_measurement", "temperature", json!(46.0))
        .await;
    let since2 = core.reading(id, "main", "uptime", "since").await;
    assert_eq!(since["data"], since2["data"], "the same start");
    // On Wi-Fi it has a signal; back on the cable, none.
    dev.change(
        "network",
        json!({"mode": "wifi", "status": {"wifi": {"mode": "sta", "connected": true, "ip": "127.0.0.1", "rssi": -60}}}),
    );
    let d = core
        .device(id, |d| caps(part(d, "main")).iter().any(|c| c == "signal"))
        .await;
    assert_eq!(d["availability"], "online");
    core.value_is(id, "main", "signal", "strength", json!(-60.0))
        .await;
    dev.change("network", json!({"mode": "ethernet"}));
    core.device(id, |d| !caps(part(d, "main")).iter().any(|c| c == "signal"))
        .await;
    // While it looks the internet up, the last state stays.
    let changes = core
        .seen
        .iter()
        .filter(|(m, p)| m == "values.changed" && p.to_string().contains("internet_connection"))
        .count();
    dev.change("internet", json!({"state": "checking"}));
    dev.change("internet", json!({"state": "ok", "ageS": 0}));
    core.value_is(id, "main", "internet_connection", "state", json!("connected"))
        .await;
    core.wait("values.changed", |p| {
        p.to_string().contains("internet_connection")
    })
    .await;
    let connecting = core
        .seen
        .iter()
        .skip(changes)
        .any(|(m, p)| m == "values.changed" && p.to_string().contains("\"connecting\""));
    assert!(!connecting, "no connecting while it looks the internet up");

    // Commands.
    let o = core.command("o1", id, "leds", "onoff", "turn_off").await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(dev.posted("/api/v3/leds"), vec![json!({"disabled": true})]);
    core.value_is(id, "leds", "onoff", "on", json!(false)).await;
    let o = core.command("o2", id, "night_mode", "onoff", "toggle").await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(
        dev.posted("/api/v3/leds")[1],
        json!({"nightMode": {"enabled": true, "start": 22, "end": 7}})
    );
    let o = core
        .command("o3", &format!("{id}_r1"), "main", "restart", "restart")
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert!(
        o["evidence"].as_str().unwrap().contains("restarted radio 1"),
        "{o}"
    );
    assert_eq!(dev.posted("/api/v3/radios/1/restart"), vec![json!({})]);
    let e = core
        .call("command", command("o4", id, "leds", "level", "set_level", 1000))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // A check for updates: SLZB-OS and the radio, each list asked once. A
    // second check while it runs joins it.
    core.ok("firmware.check", json!({"op": "c1"})).await;
    core.ok(
        "firmware.check",
        json!({"op": "c2", "device": format!("{id}_r1")}),
    )
    .await;
    let c = core.ended("c1").await;
    assert_eq!(c["state"], "done", "{c}");
    assert!(c["evidence"].as_str().unwrap().contains("2 updates found"), "{c}");
    let c2 = core.ended("c2").await;
    assert_eq!(c2["state"], "done", "{c2}");
    let d = core.device(id, |d| d["firmware"]["update"].is_object()).await;
    assert_eq!(d["firmware"]["update"]["version"], "v3.4.6", "the newest release");
    assert_eq!(d["firmware"]["update"]["notes"], "New things & fixes");
    assert!(d["firmware"]["checked_at"].is_number());
    let r = core
        .device(&format!("{id}_r1"), |d| d["firmware"]["update"].is_object())
        .await;
    assert_eq!(r["firmware"]["update"]["version"], "20250101");
    let asked = lock(&up.asked).clone();
    assert_eq!(asked, vec!["type=ESP", "type=ZB&format=slzb&device=1&idx=0&hw=2"]);

    // An update of another version is refused; the radio's is installed.
    let e = core
        .call(
            "operation.start",
            json!({"op": "u0", "kind": "firmware_update", "device": format!("{id}_r1"), "options": {"version": "20990101"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    core.ok(
        "operation.start",
        json!({"op": "u1", "kind": "firmware_update", "device": format!("{id}_r1"), "options": {"version": "20250101"}}),
    )
    .await;
    let u = core.ended("u1").await;
    assert_eq!(u["state"], "done", "{u}");
    let flash = dev.posted("/api/v3/radios/1/flash");
    assert_eq!(
        flash,
        vec![
            json!({"url": "https://updates.smlight.tech/zb/a.bin", "version": 20250101, "mode": "coordinator",
                    "channel": "release", "baud": 115200, "eraseNvm": false})
        ]
    );
    let r = core
        .device(&format!("{id}_r1"), |d| d["versions"]["software"] == "20250101")
        .await;
    assert!(r["firmware"]["update"].is_null(), "{r}");
    assert!(r["firmware"]["updating"].is_null(), "{r}");

    // SLZB-OS: the device downloads it, writes it, restarts with it.
    core.ok(
        "operation.start",
        json!({"op": "u2", "kind": "firmware_update", "device": id, "options": {"version": "v3.4.6"}}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == "u2" && p["state"] == "running" && p["progress"].as_f64() > Some(0.0)
    })
    .await;
    let u = core.ended("u2").await;
    assert_eq!(u["state"], "done", "{u}");
    assert_eq!(
        dev.posted("/api/v3/ota/url"),
        vec![json!({"url": "https://updates.smlight.tech/fw/v3.4.6.bin"})]
    );
    let d = core.device(id, |d| d["versions"]["software"] == "v3.4.6").await;
    assert!(d["firmware"]["update"].is_null(), "{d}");

    // A restart is confirmed when the device is back with a later start.
    let o = core.command("o5", id, "main", "restart", "restart").await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert!(o["evidence"].as_str().unwrap().contains("started again"), "{o}");

    // Removed: the device and its radio go.
    core.ok("device.remove", json!({"device": id})).await;
    core.wait("inventory.changed", |p| {
        p["removed"].as_array().is_some_and(|r| r.iter().any(|x| x == id))
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0), "{inv}");
    let e = core
        .call("device.remove", json!({"device": id}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(dir);
}

/// A free port on 127.0.0.2, used on the other loopback addresses too.
async fn shared_port() -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.2:0").await.unwrap();
    l.local_addr().unwrap().port()
}

#[tokio::test(flavor = "current_thread")]
async fn the_ultima3_and_devices_too_old_are_found_on_the_network() {
    let dir = temp();
    let port = shared_port().await;
    let ultima = FakeSlzb::start("127.0.0.2", port, SlzbState::ultima3()).await;
    let old = FakeSlzb::start(
        "127.0.0.3",
        port,
        SlzbState::legacy(Some(json!({"Info": {"sw_version": "v2.7.6", "model": "SLZB-06M", "hostname": "slzb-06m", "MAC": "AA:BB:CC:00:00:03"}}))),
    )
    .await;
    let locked = FakeSlzb::start("127.0.0.4", port, SlzbState::legacy(None)).await;
    let ip = |n| IpAddr::V4(Ipv4Addr::new(127, 0, 0, n));
    let mdns = Responder::start(vec![
        (
            ip(2),
            build::answer(
                "_slzb-06._tcp.local",
                "SLZB-Ultima3",
                7638,
                &[
                    "mac=58:E6:C5:12:34:56",
                    "data_flow_control=software",
                    "baud_rate=460800",
                    "radio_type=znp",
                    "version=1.0",
                ],
                [127, 0, 0, 2],
            ),
        ),
        (
            ip(3),
            build::answer(
                "_slzb-06._tcp.local",
                "slzb-06m",
                6638,
                &["mac=AA:BB:CC:00:00:03"],
                [127, 0, 0, 3],
            ),
        ),
        (
            ip(4),
            build::answer(
                "_slzb-06._tcp.local",
                "slzb-old",
                6638,
                &["mac=AA:BB:CC:00:00:04"],
                [127, 0, 0, 4],
            ),
        ),
    ])
    .await;
    let up = UpdateServer::start(BTreeMap::new()).await;
    let (endpoint, module) = start(
        &dir,
        args(
            &mdns.addr.to_string(),
            &up.url(),
            &["--slzb-port", &port.to_string()],
        ),
    );
    let (mut core, _) = begin(&endpoint).await;

    // The search lists all three; the two too old cannot be chosen.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.updated(&flow).await;
    assert_eq!(step["kind"], "choice", "{step}");
    assert_eq!(step["text"], "3 devices answered. No SMHUB was found.");
    let u = choice(&step, "slzb_58e6c5123456");
    assert_eq!(u["title"], "SLZB-Ultima3");
    assert_eq!(u["text"], "SLZB-Ultima3 · 127.0.0.2 · SLZB-OS v3.4.5.dev1");
    assert!(u["firmware_required"].is_null());
    let o = choice(&step, "slzb_aabbcc000003");
    assert_eq!(o["title"], "slzb-06m");
    assert_eq!(
        o["firmware_required"],
        json!({"version": "v3.4.5.dev1", "installed": "v2.7.6"})
    );
    let l = choice(&step, "slzb_aabbcc000004");
    assert_eq!(
        l["firmware_required"],
        json!({"version": "v3.4.5.dev1"}),
        "its version is not known"
    );
    // Chosen anyway (a core that drops the field), it is refused with its name.
    let e = core.step(&flow, json!({"choice": "slzb_aabbcc000003"})).await;
    assert_eq!(e["kind"], "error", "{e}");
    assert_eq!(
        e["firmware_required"],
        json!({"version": "v3.4.5.dev1", "installed": "v2.7.6", "name": "slzb-06m", "model": "SLZB-06M"})
    );
    assert!(
        old.log().iter().all(|(m, _, _)| m == "GET"),
        "nothing but reading"
    );

    // The Ultima3.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.updated(&flow).await;
    let step = core.step(&flow, json!({"choice": "slzb_58e6c5123456"})).await;
    assert_eq!(step["kind"], "progress", "{step}");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    let id = "slzb_58e6c5123456";
    let d = core.device(id, |d| d["availability"] == "online").await;
    assert_eq!(d["model"], "SLZB-Ultima3");
    assert_eq!(d["versions"]["hardware"], "104");
    let r1 = core.device(&format!("{id}_r1"), |_| true).await;
    assert_eq!(r1["model"], "EFR32MG24 radio");
    assert_eq!(r1["maker"], "Silicon Labs");
    let r2 = core.device(&format!("{id}_r2"), |_| true).await;
    assert_eq!(r2["model"], "CC2674P10 radio");
    assert!(r2["versions"]["software"].is_null(), "{r2}");
    core.value_is(id, "main", "temperature_measurement", "temperature", json!(37.0))
        .await;
    core.value_is(id, "main", "network_link", "address", json!("192.168.1.62"))
        .await;
    core.value_is(
        &format!("{id}_r1"),
        "main",
        "network_radio",
        "role",
        json!("thread_radio"),
    )
    .await;
    core.value_is(
        &format!("{id}_r2"),
        "main",
        "network_radio",
        "in_use",
        json!(true),
    )
    .await;
    assert!(
        lock(&ultima.state).subs.iter().any(|s| s == "lte"),
        "the Ultima has LTE"
    );

    // A change of memory alone is merged with what was read.
    ultima.change("system", json!({"mem": {"ram": {"free": 100000}}}));
    core.value_is(id, "main", "memory", "used", json!(192_875.0))
        .await;
    // The device dropped messages: it is read again.
    let reads = ultima
        .log()
        .iter()
        .filter(|(_, p, _)| p == "/api/v3/system")
        .count();
    ultima.resync();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while ultima
        .log()
        .iter()
        .filter(|(_, p, _)| p == "/api/v3/system")
        .count()
        == reads
    {
        assert!(tokio::time::Instant::now() < deadline, "not read again");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // An older firmware put on it: shown, not used, until it is updated.
    lock(&ultima.state).legacy = Some(Some(
        json!({"Info": {"sw_version": "v3.3.0", "model": "SLZB-Ultima3", "MAC": "58:E6:C5:12:34:56"}}),
    ));
    ultima.drop_sockets();
    let d = core
        .device(id, |d| d["firmware_required"]["installed"] == "v3.3.0")
        .await;
    assert_eq!(d["firmware_required"]["version"], "v3.4.5.dev1");
    assert_eq!(d["availability"], "online", "it answers");
    let h = core.health_until(|h| h["state"] == "degraded").await;
    assert!(h["detail"].as_str().unwrap().contains("runs v3.3.0"), "{h}");
    let e = core
        .call("command", command("x1", id, "leds", "onoff", "turn_on", 1000))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1006);
    lock(&ultima.state).legacy = None;
    let d = core.device(id, |d| d["firmware_required"].is_null()).await;
    assert_eq!(d["availability"], "online");
    core.health_until(|h| h["state"] == "ok").await;

    // An old one typed in by its address gets the message with its name.
    let (_, step) = add_by_address(&mut core, &format!("127.0.0.3:{port}")).await;
    assert_eq!(step["kind"], "error", "{step}");
    assert_eq!(step["firmware_required"]["installed"], "v2.7.6");
    assert_eq!(step["firmware_required"]["name"], "slzb-06m");
    // An address where nothing answers gets the form again.
    let (_, step) = add_by_address(&mut core, "127.0.0.9:1").await;
    assert_eq!(step["kind"], "form", "{step}");
    assert_eq!(step["text"], "No SLZB device or SMHUB was found at this address.");
    drop(locked);

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_device_with_a_web_password_and_no_radio_signs_in_with_its_key() {
    let dir = temp();
    let mut st = SlzbState::u2l("AA:BB:CC:00:00:40");
    st.password = Some(("admin".into(), "secret".into()));
    let dev = FakeSlzb::start("127.0.0.1", 0, st).await;
    let mdns = silent().await;
    let up = UpdateServer::start(BTreeMap::new()).await;
    let a = args(&mdns.addr.to_string(), &up.url(), &[]);
    let (endpoint, module) = start(&dir, a.clone());
    let (mut core, _) = begin(&endpoint).await;

    let (flow, step) = add_by_address(&mut core, &dev.host()).await;
    assert_eq!(step["kind"], "form", "{step}");
    assert_eq!(step["form"]["properties"]["password"]["format"], "password");
    // A wrong password: one try, then the form again.
    let step = core
        .step(&flow, json!({"user": "admin", "password": "wrong"}))
        .await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(step["text"].as_str().unwrap().contains("refused"), "{step}");
    assert_eq!(lock(&dev.state).wrong_logins, 1);
    let step = core
        .step(&flow, json!({"user": "admin", "password": "secret"}))
        .await;
    assert_eq!(step["kind"], "progress", "{step}");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    let id = "slzb_aabbcc000040";
    let d = core.device(id, |d| d["availability"] == "online").await;
    assert_eq!(d["model"], "SLZB-U2L-Bridge");
    assert_eq!(d["parts"].as_array().unwrap().len(), 1, "no LEDs: {d}");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 1, "no radio: {inv}");
    core.value_is(id, "main", "network_link", "medium", json!("wifi"))
        .await;
    core.value_is(id, "main", "signal", "strength", json!(-58.0))
        .await;
    assert_eq!(
        lock(&dev.state).logins,
        1,
        "the sign-in of the form serves the connection"
    );

    // The file keeps the key, never the password.
    let file = std::fs::read_to_string(dir.join("data").join("devices.json")).unwrap();
    assert!(file.contains("\"ha1\""), "{file}");
    assert!(!file.contains("secret"), "{file}");

    // Started again, it signs in with the key.
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let (endpoint, module) = start(&dir, a);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(
        inv["devices"][0]["model"], "SLZB-U2L-Bridge",
        "described as last seen"
    );
    core.device(id, |d| d["availability"] == "online").await;
    assert_eq!(lock(&dev.state).logins, 2);

    // A new password on the device: its sign-in is refused and not tried again.
    lock(&dev.state).password = Some(("admin".into(), "changed".into()));
    lock(&dev.state).sessions.clear();
    dev.drop_sockets();
    let h = core
        .health_until(|h| {
            h["detail"]
                .as_str()
                .is_some_and(|d| d.contains("refused its sign-in"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    let wrong = lock(&dev.state).wrong_logins;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(lock(&dev.state).wrong_logins, wrong, "not tried again by itself");
    // The reconnect conversation asks for it.
    let s = core
        .ok("setup.start", json!({"flow": "reconnect", "device": id}))
        .await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.updated(&flow).await;
    assert_eq!(step["kind"], "form", "{step}");
    let step = core
        .step(&flow, json!({"user": "admin", "password": "changed"}))
        .await;
    assert_eq!(step["kind"], "progress", "{step}");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(done["device"], id);
    core.health_until(|h| h["state"] == "ok").await;

    // Removed: it signs out.
    core.ok("device.remove", json!({"device": id})).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while dev.posted("/api/v3/auth/logout").is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no sign-out");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_device_whose_sessions_are_taken_is_read_once_and_watched_later() {
    let dir = temp();
    let mut st = SlzbState::slzb06("AA:BB:CC:00:00:07");
    st.sessions_full = true;
    let dev = FakeSlzb::start("127.0.0.1", 0, st).await;
    let mdns = silent().await;
    let up = UpdateServer::start(BTreeMap::new()).await;
    let (endpoint, module) = start(&dir, args(&mdns.addr.to_string(), &up.url(), &[]));
    let (mut core, _) = begin(&endpoint).await;
    let (flow, _) = add_by_address(&mut core, &dev.host()).await;
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert!(
        done["text"].as_str().unwrap().contains("open in two places"),
        "{done}"
    );
    let id = "slzb_aabbcc000007";
    core.device(id, |d| d["availability"] == "online").await;
    let t = core
        .reading(id, "main", "temperature_measurement", "temperature")
        .await;
    assert_eq!(t["data"], json!(44.5));
    assert_eq!(t["quality"], "stale", "{t}");
    let h = core.health_until(|h| h["state"] == "degraded").await;
    assert!(
        h["detail"].as_str().unwrap().contains("open in two places"),
        "{h}"
    );
    // A tab closes: the module watches it.
    lock(&dev.state).sessions_full = false;
    core.health_until(|h| h["state"] == "ok").await;
    let t = core
        .reading(id, "main", "temperature_measurement", "temperature")
        .await;
    assert_eq!(t["quality"], "fresh", "{t}");

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn an_smhub_with_api_2_is_added_and_a_host_without_it_is_not() {
    use fake::hub::{FakeHub, HubState};
    let dir = temp();
    let port = shared_port().await;
    let (tls, pin) = fake::acceptor();
    let mut st = HubState::smhub1("5A:C6:A5:12:34:56", Some(("admin", "pw")));
    st.release = Some("1.0.3".into());
    // Radio 2 runs Zigbee firmware nobody holds: it may be updated.
    if let Some(r) = st.res.get_mut("radios").and_then(|r| r["radios"].as_array_mut()) {
        r[1]["firmware"] = json!({"mode": "zigbee_coordinator", "version": "20240101", "ieee": null});
    }
    st.firmware.insert(
        2,
        json!([{"version": "20250601", "notes": "<b>Faster</b>", "dev": false}, {"version": "20240101", "dev": false}]),
    );
    st.firmware
        .insert(1, json!([{"version": "20990101", "dev": false}]));
    let hub = FakeHub::start("127.0.0.5", port, Some(tls), st).await;
    let (tls_old, _) = fake::acceptor();
    let old = FakeHub::start("127.0.0.6", port, Some(tls_old), HubState::old()).await;
    let this = FakeHub::start("127.0.0.1", 0, None, HubState::smhub1("02:00:00:00:00:01", None)).await;
    let ip = |n| IpAddr::V4(Ipv4Addr::new(127, 0, 0, n));
    let mdns = Responder::start(vec![
        (
            ip(5),
            build::answer(
                "_esphomelib._tcp.local",
                "rtos-smhub-123456",
                6053,
                &[
                    "project_name=smlight.smhub",
                    "board=smhub",
                    "mac=5a:c6:a5:12:34:56",
                ],
                [192, 168, 1, 112],
            ),
        ),
        (
            ip(6),
            build::answer(
                "_esphomelib._tcp.local",
                "rtos-smhub-0ld0ne",
                6053,
                &["project_name=smlight.smhub"],
                [127, 0, 0, 7],
            ),
        ),
    ])
    .await;
    let up = UpdateServer::start(BTreeMap::new()).await;
    let a = args(
        &mdns.addr.to_string(),
        &up.url(),
        &["--smhub-port", &port.to_string(), "--this-hub", &this.host()],
    );
    let (endpoint, module) = start(&dir, a);
    let (mut core, _) = begin(&endpoint).await;

    // The search: this hub first, the other asks for sign-in, the old one is no SMHUB.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.updated(&flow).await;
    assert_eq!(step["kind"], "choice", "{step}");
    assert!(!step["text"].as_str().unwrap().contains("No SMHUB"), "{step}");
    let choices = step["choices"].as_array().unwrap();
    assert_eq!(choices.len(), 3, "this hub, the other, the address: {step}");
    assert_eq!(choices[0]["title"], "This hub");
    assert_eq!(choices[0]["id"], "smhub_020000000001");
    let other = &choices[1];
    assert_eq!(other["title"], "SMHUB");
    let text = other["text"].as_str().unwrap();
    assert!(text.contains("asks for sign-in"), "{other}");
    assert!(
        text.contains("127.0.0.5"),
        "asked where it answered from: {other}"
    );
    let other_id = other["id"].as_str().unwrap().to_owned();

    // Signed in with the name and password: one try per answer, a token kept.
    let step = core.step(&flow, json!({"choice": other_id})).await;
    assert_eq!(step["kind"], "form", "{step}");
    let step = core
        .step(&flow, json!({"user": "admin", "password": "wrong"}))
        .await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(step["text"].as_str().unwrap().contains("refused"), "{step}");
    let step = core.step(&flow, json!({"user": "admin", "password": "pw"})).await;
    assert_eq!(step["kind"], "progress", "{step}");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    let id = "smhub_5ac6a5123456";
    assert_eq!(done["device"], id);
    {
        let g = lock(&hub.state);
        assert_eq!(g.tokens.len(), 1);
        assert!(g.tokens[0].2.starts_with("HomeSM on "), "{:?}", g.tokens);
        assert!(g.sessions.is_empty(), "signed out again");
    }
    let file = std::fs::read_to_string(dir.join("data").join("devices.json")).unwrap();
    assert!(file.contains(&pin), "the certificate is pinned: {file}");
    assert!(file.contains("smhub_tok_1"), "{file}");
    assert!(!file.contains("\"pw\""), "{file}");

    // Online at once; its apps and services as their states arrive.
    let d = core
        .device(id, |d| {
            d["availability"] == "online"
                && d["parts"].as_array().is_some_and(|p| {
                    p.iter().any(|x| x["part"] == "app_zigbee2mqtt")
                        && p.iter().any(|x| x["part"] == "svc_smhub_broker")
                })
        })
        .await;
    assert_eq!(d["model"], "SMHUB Essential");
    assert_eq!(d["model_id"], "essential");
    assert_eq!(d["versions"]["software"], "1.0.2");
    for p in [
        "main",
        "storage_user",
        "app_tailscale",
        "app_zigbee2mqtt",
        "svc_smhub_broker",
    ] {
        part(&d, p);
    }
    let r1 = core.device(&format!("{id}_r1"), |_| true).await;
    assert_eq!(r1["model"], "CC2652P radio");
    core.value_is(id, "main", "network_link", "address", json!("192.168.1.72"))
        .await;
    core.value_is(id, "app_zigbee2mqtt", "program", "state", json!("stopped"))
        .await;
    core.value_is(id, "app_tailscale", "program", "state", json!("running"))
        .await;
    core.value_is(
        &format!("{id}_r1"),
        "main",
        "network_radio",
        "used_by",
        json!("homesm"),
    )
    .await;
    assert!(lock(&hub.state).subs.iter().any(|s| s == "metrics"));
    let cpu = core.reading(id, "main", "processor", "usage").await;
    assert!(cpu["data"].is_number(), "{cpu}");

    // An app is started.
    let o = core
        .command("h1", id, "app_zigbee2mqtt", "program", "start")
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(hub.posted("/api/v2/services/zigbee2mqtt/start").len(), 1);
    core.value_is(id, "app_zigbee2mqtt", "program", "state", json!("running"))
        .await;

    // Updates: the hub's own and radio 2's; radio 1 is HomeSM's own.
    core.ok("firmware.check", json!({"op": "hc"})).await;
    let c = core.ended("hc").await;
    assert_eq!(c["state"], "done", "{c}");
    assert!(c["evidence"].as_str().unwrap().contains("2 updates found"), "{c}");
    let d = core.device(id, |d| d["firmware"]["update"].is_object()).await;
    assert_eq!(d["firmware"]["update"]["version"], "1.0.3");
    assert_eq!(d["firmware"]["update"]["notes"], "Fixes Wi-Fi reconnects");
    let r2 = core
        .device(&format!("{id}_r2"), |d| d["firmware"]["update"].is_object())
        .await;
    assert_eq!(r2["firmware"]["update"]["version"], "20250601");
    let r1 = core.device(&format!("{id}_r1"), |_| true).await;
    assert!(r1["firmware"]["update"].is_null(), "HomeSM's own radio: {r1}");
    core.ok(
        "operation.start",
        json!({"op": "hu1", "kind": "firmware_update", "device": format!("{id}_r2"), "options": {"version": "20250601"}}),
    )
    .await;
    let u = core.ended("hu1").await;
    assert_eq!(u["state"], "done", "{u}");
    assert_eq!(
        hub.posted("/api/v2/radios/2/flash"),
        vec![json!({"mode": "zigbee_coordinator", "version": "20250601"})]
    );
    core.ok(
        "operation.start",
        json!({"op": "hu2", "kind": "firmware_update", "device": id, "options": {"version": "1.0.3"}}),
    )
    .await;
    let u = core.ended("hu2").await;
    assert_eq!(u["state"], "done", "{u}");
    assert_eq!(
        hub.posted("/api/v2/system/reboot").len(),
        1,
        "restarted to run it"
    );
    core.device(id, |d| d["versions"]["software"] == "1.0.3").await;

    // The hub shows another certificate: refused until a person trusts it.
    let state = hub.state.clone();
    hub.stop();
    drop(hub);
    let (tls2, pin2) = fake::acceptor();
    let hub2 = FakeHub::start_with("127.0.0.5", port, Some(tls2), state).await;
    let h = core
        .health_until(|h| {
            h["detail"]
                .as_str()
                .is_some_and(|d| d.contains("another certificate"))
        })
        .await;
    assert_eq!(h["state"], "degraded");
    let s = core
        .ok("setup.start", json!({"flow": "reconnect", "device": id}))
        .await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.updated(&flow).await;
    assert_eq!(step["kind"], "choice", "{step}");
    assert!(
        step["text"]
            .as_str()
            .unwrap()
            .contains("trust its new certificate"),
        "{step}"
    );
    let step = core.step(&flow, json!({"choice": "trust"})).await;
    assert_eq!(step["kind"], "progress", "{step}");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    let file = std::fs::read_to_string(dir.join("data").join("devices.json")).unwrap();
    assert!(file.contains(&pin2), "the new certificate is pinned");

    // A host of the hub's earlier software is not an SMHUB.
    let (_, step) = add_by_address(&mut core, &format!("127.0.0.6:{port}")).await;
    assert_eq!(step["kind"], "form", "{step}");
    assert_eq!(step["text"], "No SLZB device or SMHUB was found at this address.");
    drop(old);

    // This hub: open, without its machine's figures.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.updated(&flow).await;
    let again = choice(&step, id);
    assert!(
        again["text"].as_str().unwrap().contains("added already"),
        "{step}"
    );
    let step = core.step(&flow, json!({"choice": "smhub_020000000001"})).await;
    assert_eq!(step["kind"], "progress", "{step}");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    let d = core
        .device("smhub_020000000001", |d| d["availability"] == "online")
        .await;
    let parts = d["parts"].as_array().unwrap();
    assert!(parts.iter().all(|p| p["part"] != "storage_user"), "{d}");
    assert!(!caps(part(&d, "main")).iter().any(|c| c == "processor"));
    assert!(
        !lock(&this.state).subs.iter().any(|s| s == "metrics"),
        "no metrics on this hub"
    );
    let h = core.health_until(|h| h["state"] == "ok").await;
    assert_eq!(h["detail"], "2 SMHUBs watched.");

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(hub2);
    let _ = std::fs::remove_dir_all(dir);
}
