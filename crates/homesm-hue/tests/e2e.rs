//! The Hue module end to end against fake bridges on local ports (HTTPS
//! with test certificates, the API and the event stream as published). This
//! test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fake;

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_hue::Trust;
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use fake::Fake;

const ROOT: &[u8] = include_bytes!("certs/root.der");
const INTERMEDIATE: &[u8] = include_bytes!("certs/intermediate.der");
const A: &[u8] = include_bytes!("certs/bridge-a.der");
const A_KEY: &[u8] = include_bytes!("certs/bridge-a.key.der");
const B: &[u8] = include_bytes!("certs/bridge-b.der");
const B_KEY: &[u8] = include_bytes!("certs/bridge-b.key.der");
const C: &[u8] = include_bytes!("certs/bridge-c.der");
const C_KEY: &[u8] = include_bytes!("certs/bridge-c.key.der");
const WRONG: &[u8] = include_bytes!("certs/bridge-wrong.der");
const WRONG_KEY: &[u8] = include_bytes!("certs/bridge-wrong.key.der");

const ID_A: &str = "001788fffe1a2b3c";
const ID_B: &str = "001788fffe4d5e6f";
const ID_C: &str = "001788fffe7a8b9c";

fn u(n: u64) -> String {
    format!("aaaaaaaa-0000-4000-8000-{n:012}")
}
fn dev(n: u64) -> String {
    format!("hue_{}", u(n))
}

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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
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

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// The next step a progress step leads to.
    async fn updated(&mut self, flow: &str) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == flow).await["step"].clone()
    }

    /// Waits until these devices were announced; returns their last
    /// descriptions.
    async fn devices(&mut self, ids: &[String]) -> Vec<Value> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let mut found: Vec<Value> = Vec::new();
            for id in ids {
                let last = self.seen.iter().rev().find_map(|(m, p)| {
                    if m != "inventory.changed" {
                        return None;
                    }
                    ["added", "updated"]
                        .iter()
                        .filter_map(|k| p[*k].as_array())
                        .flatten()
                        .find(|d| d["device"] == id.as_str())
                        .cloned()
                });
                if let Some(d) = last {
                    found.push(d);
                }
            }
            if found.len() == ids.len() {
                return found;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("not every device appeared: {:?}", ids);
            }
            let _ = tokio::time::timeout(Duration::from_secs(15), self.read()).await;
        }
    }

    /// A reading's data from `values.snapshot`.
    async fn value(&mut self, device: &str, part: &str, capability: &str, value: &str) -> Value {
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
            .map(|r| r["data"].clone())
            .unwrap_or(Value::Null)
    }

    /// Asks for the module's health until `pred` holds.
    async fn health_until(&mut self, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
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

    /// Sends a command and waits for its final outcome.
    async fn command(
        &mut self,
        op: &str,
        device: &str,
        part: &str,
        cap: &str,
        cmd: &str,
        args: Value,
    ) -> Value {
        self.ok("command", command(op, device, part, cap, cmd, args, 3000))
            .await;
        self.wait("operation.updated", |p| p["op"] == op).await
    }
}

fn command(op: &str, device: &str, part: &str, cap: &str, cmd: &str, args: Value, deadline: u64) -> Value {
    json!({
        "op": op, "device": device, "part": part, "capability": cap, "command": cmd,
        "args": args, "deadline_ms": deadline, "cause": {"by": "person", "id": "p_owner"}
    })
}

fn start(dir: &Path) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "hue");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec!["--discovery-ms".into(), "200".into()],
    };
    let trust = Trust::with_roots(&[ROOT.to_vec()]);
    (endpoint, tokio::spawn(homesm_hue::run_with(args, trust)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "hue");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-hue-e2e-{}", homesm_base::ids::random(8)))
}

/// Pairs the bridge at `host` through the `add` flow, pressing its button
/// only after the first try.
async fn pair(core: &mut Core, bridge: &Fake) -> Value {
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "progress");
    let step = core.updated(&flow).await;
    assert_eq!(step["kind"], "choice", "{step}");
    let step = core.step(&flow, json!({"choice": "address"})).await;
    assert_eq!(step["kind"], "form");
    let step = core.step(&flow, json!({"address": bridge.host()})).await;
    assert_eq!(step["kind"], "progress");
    let step = core.updated(&flow).await;
    assert_eq!(step["title"], "Press the button on the bridge", "{step}");
    let step = core.step(&flow, json!({"choice": "pair"})).await;
    assert_eq!(step["title"], "Pairing");
    let step = core.updated(&flow).await;
    assert!(
        step["text"].as_str().unwrap().contains("was not pressed"),
        "{step}"
    );
    bridge.press();
    core.step(&flow, json!({"choice": "pair"})).await;
    let step = core.updated(&flow).await;
    assert_eq!(step["kind"], "done", "{step}");
    step
}

fn caps(part: &Value) -> Vec<String> {
    part["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap().to_owned())
        .collect()
}

fn part<'a>(d: &'a Value, id: &str) -> &'a Value {
    d["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["part"] == id)
        .unwrap_or_else(|| panic!("no part {id} in {d}"))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_pairs_a_bridge_and_uses_its_devices() {
    let dir = temp();
    let bridge = Fake::start(&[A], A_KEY, ID_A, fake::home()).await;
    let wrong = Fake::start(&[WRONG], WRONG_KEY, ID_A, fake::home()).await;
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0));
    assert_eq!(core.ok("health", json!({})).await["state"], "ok");

    // A bridge whose certificate names another bridge is not taken.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.updated(&flow).await;
    core.step(&flow, json!({"choice": "address"})).await;
    core.step(&flow, json!({"address": wrong.host()})).await;
    let step = core.updated(&flow).await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(
        step["text"].as_str().unwrap().contains("names not-a-hue-bridge"),
        "{step}"
    );
    assert!(wrong.log().is_empty(), "nothing was asked of it");

    // Pairing: the button not pressed, then pressed.
    pair(&mut core, &bridge).await;
    let posts: Vec<_> = bridge.log().into_iter().filter(|(m, _, _)| m == "POST").collect();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0].2["devicetype"], "homesm#home");

    // The devices.
    let ids: Vec<String> = [2, 3, 4, 5, 6, 7, 8, 1001, 1002]
        .iter()
        .map(|n| dev(*n))
        .collect();
    let devices = core.devices(&ids).await;
    let ceiling = &devices[0];
    assert_eq!(ceiling["kind"], "light");
    assert_eq!(ceiling["suggested_room"], "Living room");
    assert_eq!(ceiling["identifiers"][0]["scheme"], "zigbee_ieee");
    assert_eq!(ceiling["model"], "Hue color lamp");
    let main = part(ceiling, "main");
    assert_eq!(main["label"], "Living room ceiling");
    assert_eq!(
        caps(main),
        [
            "onoff",
            "level",
            "color",
            "color_temperature",
            "light_effect",
            "identify"
        ]
    );
    let ct = &main["capabilities"][3]["limits"]["kelvin"];
    assert_eq!(
        (ct["min"].as_f64(), ct["max"].as_f64()),
        (Some(2000.0), Some(6536.0))
    );
    assert_eq!(devices[2]["kind"], "plug");
    assert_eq!(caps(part(&devices[2], "main")), ["onoff", "identify"]);
    assert_eq!(devices[3]["kind"], "motion_sensor");
    assert_eq!(
        caps(part(&devices[3], "main")),
        [
            "occupancy",
            "temperature_measurement",
            "illuminance_measurement",
            "battery"
        ]
    );
    assert_eq!(devices[4]["kind"], "contact_sensor");
    assert_eq!(devices[5]["kind"], "remote");
    for p in ["on_off", "up", "down", "hue"] {
        assert_eq!(caps(part(&devices[5], p)), ["button"]);
    }
    let tap = &devices[6];
    assert_eq!(
        part(tap, "button_1")["capabilities"][0]["features"],
        json!(["multi_press", "long_press"])
    );
    part(tap, "turn_right");
    part(tap, "turn_left");
    let room = &devices[7];
    assert_eq!(room["model"], "Hue room");
    assert_eq!(room["suggested_room"], "Living room");
    assert_eq!(
        part(room, "main")["capabilities"][2]["limits"]["current"]["options"],
        json!(["Read", "Relax"])
    );
    assert!(devices[8].get("suggested_room").is_none(), "a zone is not a room");

    // Readings, in the catalogue's units.
    assert_eq!(
        core.value(&dev(5), "main", "temperature_measurement", "temperature")
            .await,
        21.5
    );
    assert_eq!(
        core.value(&dev(5), "main", "illuminance_measurement", "illuminance")
            .await,
        63.0
    );
    assert_eq!(core.value(&dev(5), "main", "occupancy", "occupied").await, false);
    assert_eq!(core.value(&dev(6), "main", "contact", "open").await, false);
    assert_eq!(core.value(&dev(7), "main", "battery", "low").await, true);
    assert_eq!(
        core.value(&dev(3), "main", "color_temperature", "kelvin").await,
        2732.0
    );
    assert_eq!(
        core.value(&dev(1002), "main", "stored_scenes", "current").await,
        "Night"
    );
    let h = core
        .health_until(|h| h["networks"][0]["state"] == "running")
        .await;
    assert_eq!(h["networks"][0]["id"], format!("hue_bridge_{ID_A}"));

    // Commands, confirmed by what the bridge reports on its stream.
    let op = core
        .command(
            "op1",
            &dev(2),
            "main",
            "level",
            "set_level",
            json!({"level": 40, "transition": "PT2S"}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The bridge reported on, level 40 %.");
    let put = bridge.log().into_iter().rfind(|(m, _, _)| m == "PUT").unwrap();
    assert_eq!(put.1, format!("/clip/v2/resource/light/{}", u(102)));
    assert_eq!(
        put.2,
        json!({"on": {"on": true}, "dimming": {"brightness": 40.0}, "dynamics": {"duration": 2000}})
    );
    assert_eq!(core.value(&dev(2), "main", "level", "level").await, 40.0);
    // Already on: the bridge reports nothing new, and its state confirms.
    let op = core
        .command("op2", &dev(2), "main", "onoff", "turn_on", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let op = core
        .command(
            "op3",
            &dev(2),
            "main",
            "color",
            "set_color",
            json!({"color": {"rgb": "#ff0000"}}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(
        op["evidence"]
            .as_str()
            .unwrap()
            .contains("colour x 0.640, y 0.330"),
        "{op}"
    );
    let op = core
        .command(
            "op4",
            &dev(3),
            "main",
            "color_temperature",
            "set_color_temperature",
            json!({"kelvin": 2700}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The bridge reported 2703 K.");
    let op = core
        .command(
            "op5",
            &dev(2),
            "main",
            "light_effect",
            "set_effect",
            json!({"effect": "candle"}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let op = core
        .command(
            "op6",
            &dev(1001),
            "main",
            "stored_scenes",
            "recall",
            json!({"scene": "Relax"}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The bridge reported Relax active.");
    assert_eq!(
        core.value(&dev(1001), "main", "stored_scenes", "current").await,
        "Relax"
    );
    let op = core
        .command("op7", &dev(1001), "main", "onoff", "turn_off", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let op = core
        .command("op8", &dev(2), "main", "identify", "identify", json!({}))
        .await;
    assert_eq!(op["state"], "sent", "{op}");

    // Refused at once, and never sent.
    let sent = bridge.log().len();
    let e = core
        .call(
            "command",
            command(
                "x1",
                &dev(3),
                "main",
                "color_temperature",
                "set_color_temperature",
                json!({"kelvin": 9000}),
                3000,
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call(
            "command",
            command(
                "x2",
                &dev(4),
                "main",
                "level",
                "set_level",
                json!({"level": 5}),
                3000,
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    let e = core
        .call(
            "command",
            command("x3", &dev(2), "main", "onoff", "turn_on", json!({}), 0),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1005);
    let e = core
        .call(
            "command",
            command("x4", "hue_nothing", "main", "onoff", "turn_on", json!({}), 3000),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);
    assert_eq!(bridge.log().len(), sent);

    // A bridge that refuses, and one that takes a command but never reports.
    bridge.set(|s| s.refuse = true);
    let op = core
        .command("op9", &dev(4), "main", "onoff", "turn_off", json!({}))
        .await;
    assert_eq!(op["state"], "failed", "{op}");
    assert!(op["error"].as_str().unwrap().contains("invalid value"), "{op}");
    bridge.set(|s| {
        s.refuse = false;
        s.silent = true;
    });
    core.ok(
        "command",
        command("op10", &dev(4), "main", "onoff", "turn_off", json!({}), 800),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "op10").await;
    assert_eq!(op["state"], "sent", "{op}");
    bridge.set(|s| s.silent = false);

    // Pushed changes: buttons, the dial, motion, a light that drops off.
    let push = |items: Value| json!([{"creationtime": "2026-11-07T18:20:00Z", "id": "e9", "type": "update", "data": items}]);
    bridge.push(push(json!([{"id": u(802), "type": "button", "button": {"button_report": {"updated": "2026-11-07T18:20:00.000Z", "event": "short_release"}, "last_event": "short_release"}}])));
    let e = core.wait("events", |p| p["events"][0]["part"] == "up").await;
    assert_eq!(e["events"][0]["event"], "pressed");
    assert_eq!(e["events"][0]["device"], dev(7).as_str());
    bridge.push(push(json!([{"id": u(805), "type": "button", "button": {"button_report": {"updated": "2026-11-07T18:20:01.000Z", "event": "double_short_release"}}}])));
    let e = core
        .wait("events", |p| p["events"][0]["event"] == "multi_pressed")
        .await;
    assert_eq!(e["events"][0]["data"]["count"].as_f64(), Some(2.0));
    bridge.push(push(json!([{"id": u(908), "type": "relative_rotary", "relative_rotary": {"rotary_report": {"updated": "2026-11-07T18:20:02.000Z", "action": "repeat", "rotation": {"direction": "counter_clock_wise", "steps": 15, "duration": 200}}}}])));
    let e = core
        .wait("events", |p| p["events"][0]["part"] == "turn_left")
        .await;
    assert_eq!(e["events"][0]["event"], "pressed");
    bridge.push(push(json!([{"id": u(305), "type": "motion", "motion": {"motion": true, "motion_valid": true, "motion_report": {"changed": "2026-11-07T18:20:03.000Z", "motion": true}}}])));
    core.wait("values.changed", |p| {
        p["readings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["capability"] == "occupancy" && r["data"] == true)
    })
    .await;
    bridge.push(push(
        json!([{"id": u(203), "type": "zigbee_connectivity", "status": "connectivity_issue"}]),
    ));
    let up = core
        .wait("inventory.changed", |p| {
            p["updated"][0]["device"] == dev(3).as_str()
        })
        .await;
    assert_eq!(up["updated"][0]["availability"], "offline");

    // A device removed on the bridge leaves.
    core.ok("device.remove", json!({"device": dev(4)})).await;
    let gone = core
        .wait("inventory.changed", |p| p.get("removed").is_some())
        .await;
    assert_eq!(gone["removed"][0], dev(4).as_str());
    let e = core
        .call("device.remove", json!({"device": dev(1001)}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002, "rooms are changed in the Hue app");

    // The bridge drops its stream: devices go offline, and come back.
    let opened = bridge.state.lock().unwrap().opened;
    bridge.drop_streams();
    let off = core
        .wait("inventory.changed", |p| {
            p["updated"][0]["device"] == dev(2).as_str() && p["updated"][0]["availability"] == "offline"
        })
        .await;
    assert_eq!(off["updated"][0]["availability"], "offline");
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == dev(2).as_str() && p["updated"][0]["availability"] == "online"
    })
    .await;
    assert_eq!(bridge.state.lock().unwrap().opened, opened + 1);

    // A backup holds both files; the key is not in the list of bridges.
    let b = dir.join("backup");
    std::fs::create_dir_all(&b).unwrap();
    core.ok("backup", json!({"folder": b})).await;
    let bridges = std::fs::read_to_string(b.join("bridges.json")).unwrap();
    assert!(
        bridges.contains(ID_A) && !bridges.contains(fake::KEY),
        "{bridges}"
    );
    assert!(
        std::fs::read_to_string(b.join("secrets.json"))
            .unwrap()
            .contains(fake::KEY)
    );

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn bridges_that_sign_their_own_certificate_are_pinned_and_come_back_after_a_restart() {
    let dir = temp();
    let small = |id: u64| {
        fake::home()
            .into_iter()
            .filter(|r| r["id"] == u(id).as_str() || r["owner"]["rid"] == u(id).as_str())
            .collect::<Vec<_>>()
    };
    let b = Fake::start(&[B], B_KEY, ID_B, small(3)).await;
    let c = Fake::start(&[C, INTERMEDIATE], C_KEY, ID_C, small(2)).await;
    let (endpoint, module) = start(&dir);
    let (mut core, _) = begin(&endpoint).await;
    pair(&mut core, &b).await;
    pair(&mut core, &c).await;
    core.devices(&[dev(3), dev(2)]).await;
    let kept: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("data").join("bridges.json")).unwrap())
            .unwrap();
    let find = |id: &str| {
        kept["bridges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .cloned()
            .unwrap()
    };
    assert_eq!(
        find(ID_B)["pin"].as_str().map(str::len),
        Some(64),
        "its own certificate is pinned"
    );
    assert!(
        find(ID_C).get("pin").is_none(),
        "a certificate signed through the intermediate is not"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data").join("secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(core);

    // After a restart both connect with their kept keys, without pairing.
    let (endpoint, module) = start(&dir);
    let (mut core, _) = begin(&endpoint).await;
    core.devices(&[dev(3), dev(2)]).await;
    let h = core
        .health_until(|h| {
            h["networks"]
                .as_array()
                .is_some_and(|n| n.len() == 2 && n.iter().all(|n| n["state"] == "running"))
        })
        .await;
    assert_eq!(h["state"], "ok", "{h}");
    let posts = b.log().iter().filter(|(m, _, _)| m == "POST").count();
    assert_eq!(posts, 2, "no new pairing");

    // B comes back with another certificate: it is refused, and the module
    // says to pair it again.
    let port = b.port;
    drop(b);
    let other = Fake::start_on(port, &[WRONG], WRONG_KEY, ID_B, small(3)).await;
    let h = core
        .health_until(|h| {
            h["networks"].as_array().is_some_and(|n| {
                n.iter().any(|n| {
                    n["detail"]
                        .as_str()
                        .is_some_and(|d| d.contains("certificate names another bridge"))
                })
            })
        })
        .await;
    assert_eq!(h["state"], "degraded", "{h}");
    assert!(h["detail"].as_str().unwrap().contains("paired again"), "{h}");
    assert!(other.log().is_empty(), "nothing was sent to it");
    let names: BTreeSet<String> = core.ok("inventory.snapshot", json!({})).await["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&dev(2)) && names.contains(&dev(3)), "{names:?}");

    // Forgetting a bridge takes its devices along.
    let s = core.ok("setup.start", json!({"flow": "forget"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.step(&flow, json!({"choice": ID_C})).await;
    assert_eq!(step["kind"], "done", "{step}");
    let gone = core
        .wait("inventory.changed", |p| p.get("removed").is_some())
        .await;
    assert_eq!(gone["removed"][0], dev(2).as_str());
    let kept = std::fs::read_to_string(dir.join("data").join("secrets.json")).unwrap();
    assert!(!kept.contains(ID_C), "{kept}");

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
