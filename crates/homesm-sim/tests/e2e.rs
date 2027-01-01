//! The sim module end to end: its runner on a temporary endpoint, and this
//! test as the core, speaking the module protocol.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

/// The core's side of one connection: requests with their answers, and the
/// notifications that arrived meanwhile.
struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    /// Every notification received, in order, as (method, params).
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
}

impl Core {
    async fn connect(endpoint: &str) -> Core {
        for _ in 0..100 {
            if let Ok(s) = connect(endpoint).await {
                let ws = ws_client(s).await.unwrap();
                return Core {
                    ws,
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
        let msg = tokio::time::timeout(Duration::from_secs(10), self.ws.next())
            .await
            .expect("a message within 10 s")
            .expect("the connection is open")
            .unwrap();
        let text = msg.into_text().unwrap();
        let m = Incoming::parse(text.as_str()).unwrap();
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

    /// The next unread notification that matches; returns its position in
    /// the order of arrival and its params.
    async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> (usize, Value) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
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
            let _ = tokio::time::timeout(Duration::from_secs(10), self.read()).await;
        }
    }
}

fn reading<'a>(params: &'a Value, device: &str, capability: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .find(|r| r["device"] == device && r["capability"] == capability && r["value"] == value)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-sim-e2e-{}", homesm_base::ids::random(8)))
}

fn start(dir: &Path) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "sim");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    };
    (endpoint, tokio::spawn(homesm_sim::run(args)))
}

async fn hello(core: &mut Core) -> Value {
    let hello = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(hello["protocol"], 1);
    hello
}

async fn subscribe(core: &mut Core) -> (Value, Value) {
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (inv, values)
}

fn command(op: &str, device: &str, capability: &str, command: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": "main", "capability": capability, "command": command,
        "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
    })
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_sets_up_a_demo_home_and_drives_it() {
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let mut core = Core::connect(&endpoint).await;

    let h = hello(&mut core).await;
    assert_eq!(h["module"]["id"], "sim");
    let flows: Vec<&str> = h["module"]["setup"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        flows,
        [
            "demo",
            "add",
            "event",
            "faults",
            "scale",
            "lines",
            "zigbee",
            "channel",
            "bluetooth",
            "bluetooth_add",
            "lan",
            "reconnect"
        ]
    );
    assert_eq!(h["module"]["connects"], json!(["zigbee", "bluetooth", "lan"]));

    // An empty home first.
    let (inv, values) = subscribe(&mut core).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);
    assert_eq!(values["readings"].as_array().unwrap().len(), 0);
    let health = core.ok("health", json!({})).await;
    assert_eq!(health["state"], "ok");

    // The demo home.
    let step = core.ok("setup.start", json!({"flow": "demo"})).await;
    assert_eq!(step["step"]["kind"], "done", "{step}");
    core.wait("inventory.changed", |p| {
        p["added"]
            .as_array()
            .is_some_and(|a| a.iter().any(|d| d["device"] == "kitchen_water_valve"))
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 29);
    // The radar follows three people, one part each.
    let radar = devices.iter().find(|d| d["device"] == "living_radar").unwrap();
    assert_eq!(radar["kind"], "motion_sensor");
    let parts: Vec<&str> = radar["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["main", "target_1", "target_2", "target_3"]);
    // Within seconds someone walks in: where they are, in the room in
    // front of the radar.
    let (_, walked) = core
        .wait("values.changed", |p| {
            p["readings"].as_array().is_some_and(|r| {
                r.iter().any(|r| {
                    r["device"] == "living_radar"
                        && r["part"] == "target_1"
                        && r["value"] == "y"
                        && r["data"].is_number()
                })
            })
        })
        .await;
    let y = walked["readings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["device"] == "living_radar" && r["value"] == "y")
        .unwrap()["data"]
        .as_f64()
        .unwrap();
    assert!((0.0..=6.0).contains(&y), "{y}");
    let lamp = devices.iter().find(|d| d["device"] == "hall_lamp").unwrap();
    assert_eq!(lamp["kind"], "light");
    assert_eq!(lamp["suggested_room"], "Hall");
    assert_eq!(lamp["parts"][0]["label"], "Hall lamp");
    let remote = devices.iter().find(|d| d["device"] == "bedside_remote").unwrap();
    assert_eq!(remote["parts"].as_array().unwrap().len(), 3);
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, "hall_lamp", "onoff", "on").unwrap()["data"],
        false
    );
    let t = reading(
        &values,
        "living_climate",
        "temperature_measurement",
        "temperature",
    )
    .unwrap();
    let t = t["data"].as_f64().unwrap();
    assert!((20.0..=23.0).contains(&t), "{t}");
    assert!(values["readings"].as_array().unwrap().len() >= 40);

    // A command: the new reading, then the outcome.
    let a = core
        .ok(
            "command",
            command("op_1", "hall_lamp", "onoff", "turn_on", json!({})),
        )
        .await;
    assert_eq!(a, json!({"op": "op_1", "accepted": true}));
    let (at_value, changed) = core
        .wait("values.changed", |p| {
            reading(p, "hall_lamp", "onoff", "on").is_some_and(|r| r["data"] == true)
        })
        .await;
    let r = reading(&changed, "hall_lamp", "onoff", "on").unwrap();
    assert_eq!(r["cause"]["id"], "p_owner");
    assert_eq!(r["quality"], "fresh");
    let (at_op, op) = core.wait("operation.updated", |p| p["op"] == "op_1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(op["evidence"].as_str().unwrap().contains("on"));
    assert!(at_value < at_op, "the reading comes before the outcome");

    // Refusals.
    let e = core
        .call(
            "command",
            command(
                "op_2",
                "hall_lamp",
                "color_temperature",
                "set_color_temperature",
                json!({"kelvin": 6000}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003, "{e}");
    let e = core
        .call(
            "command",
            command("op_3", "hall_lamp", "onoff", "explode", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    let e = core
        .call(
            "command",
            command("op_4", "nobody", "onoff", "turn_on", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);

    // A level with a fade, on the LED strip, and an effect.
    core.ok(
        "command",
        command(
            "op_5",
            "living_strip",
            "level",
            "set_level",
            json!({"level": 30, "transition": "PT1S"}),
        ),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_5").await;
    assert_eq!(op["state"], "confirmed");
    core.wait("values.changed", |p| {
        reading(p, "living_strip", "level", "level").is_some_and(|r| r["data"] == 30.0)
    })
    .await;
    core.ok(
        "command",
        command(
            "op_6",
            "living_strip",
            "light_effect",
            "set_effect",
            json!({"effect": "Rainbow", "speed": 80}),
        ),
    )
    .await;
    core.wait("values.changed", |p| {
        reading(p, "living_strip", "light_effect", "effect").is_some_and(|r| r["data"] == "Rainbow")
    })
    .await;

    // The add flow: a choice, a form, the device.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    assert_eq!(s["step"]["kind"], "choice");
    let flow = s["flow_id"].clone();
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"choice": "plug"}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "form", "{s}");
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"label": "Desk fan", "room": "Office"}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "done", "{s}");
    let (_, added) = core
        .wait("inventory.changed", |p| {
            p["added"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["device"] == "desk_fan"))
        })
        .await;
    assert_eq!(added["added"][0]["suggested_room"], "Office");

    // A button press through diagnostics.
    core.ok(
        "operation.start",
        json!({"op": "op_7", "kind": "diagnostics", "device": "bedside_remote",
               "options": {"action": "press", "part": "button_2", "event": "multi_pressed", "count": 2}}),
    )
    .await;
    let (_, ev) = core
        .wait("events", |p| p["events"][0]["event"] == "multi_pressed")
        .await;
    assert_eq!(ev["events"][0]["part"], "button_2");
    assert_eq!(ev["events"][0]["data"]["count"], 2.0);
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_7").await;
    assert_eq!(op["state"], "done");

    // The event flow: open the balcony door.
    let s = core.ok("setup.start", json!({"flow": "event"})).await;
    let flow = s["flow_id"].clone();
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"choice": "balcony_door"}}),
        )
        .await;
    assert!(
        s["step"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["title"] == "Open")
    );
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"choice": "set/contact/open/true"}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "done", "{s}");
    core.wait("values.changed", |p| {
        reading(p, "balcony_door", "contact", "open").is_some_and(|r| r["data"] == true)
    })
    .await;

    // A device goes offline: its values become unavailable, commands fail.
    core.ok(
        "operation.start",
        json!({"op": "op_8", "kind": "diagnostics", "device": "kitchen_lamp", "options": {"action": "offline"}}),
    )
    .await;
    core.wait("inventory.changed", |p| {
        p["updated"].as_array().is_some_and(|a| {
            a.iter()
                .any(|d| d["device"] == "kitchen_lamp" && d["availability"] == "offline")
        })
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, "kitchen_lamp", "onoff", "on").is_some_and(|r| r["quality"] == "unavailable")
    })
    .await;
    core.ok(
        "command",
        command("op_9", "kitchen_lamp", "onoff", "turn_on", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_9").await;
    assert_eq!(op["state"], "failed");

    // Backup and removal.
    let backup = dir.join("backup");
    let b = core
        .ok("backup", json!({"folder": backup.to_string_lossy()}))
        .await;
    let files: Vec<&str> = b["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"home.yaml") && files.contains(&"state.json"),
        "{files:?}"
    );
    assert!(backup.join("home.yaml").exists());
    core.ok("device.remove", json!({"device": "desk_fan"})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == "desk_fan")
        .await;

    core.ok("shutdown", json!({"reason": "restart"})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    // Started again: the same devices with the same ids, and the lamp
    // that was turned on is still on.
    let (endpoint, module) = start(&dir);
    let mut core = Core::connect(&endpoint).await;
    hello(&mut core).await;
    let (inv, values) = subscribe(&mut core).await;
    let ids: Vec<&str> = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 29, "{ids:?}");
    assert!(!ids.contains(&"desk_fan"));
    // What lasts across a restart never says where someone walked.
    let kept = std::fs::read_to_string(dir.join("data").join("state.json")).unwrap();
    assert!(
        kept.contains("living_radar") && kept.contains("target_position.field"),
        "{kept}"
    );
    for v in ["present", "x", "y", "speed"] {
        assert!(!kept.contains(&format!("\"target_position.{v}\"")), "{kept}");
    }
    assert_eq!(
        reading(&values, "hall_lamp", "onoff", "on").unwrap()["data"],
        true
    );
    assert_eq!(
        reading(&values, "living_strip", "light_effect", "effect").unwrap()["data"],
        "Rainbow"
    );
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn many_sensors_for_measurements() {
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let mut core = Core::connect(&endpoint).await;
    hello(&mut core).await;
    subscribe(&mut core).await;
    let s = core.ok("setup.start", json!({"flow": "scale"})).await;
    let flow = s["flow_id"].clone();
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"choice": "s500"}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "done", "{s}");
    // The kit sends the 500 devices as they come; the snapshot holds them
    // all once it has caught up.
    let mut n = 0;
    for _ in 0..100 {
        let inv = core.ok("inventory.snapshot", json!({})).await;
        n = inv["devices"].as_array().unwrap().len();
        if n == 500 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(n, 500);
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(values["readings"].as_array().unwrap().len(), 2000);

    // A burst of changes arrives in full batches.
    core.ok(
        "operation.start",
        json!({"op": "op_b", "kind": "diagnostics", "options": {"action": "burst", "count": 3000}}),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_b").await;
    assert_eq!(op["state"], "done");
    let sent: usize = core
        .seen
        .iter()
        .filter(|(m, _)| m == "values.changed")
        .map(|(_, p)| p["readings"].as_array().unwrap().len())
        .sum();
    assert!(sent >= 3000, "{sent}");
    assert!(!core.seen.iter().any(|(m, _)| m == "gap"));

    // Back to none.
    let s = core.ok("setup.start", json!({"flow": "scale"})).await;
    let flow = s["flow_id"].clone();
    core.ok(
        "setup.step",
        json!({"flow_id": flow, "input": {"choice": "none"}}),
    )
    .await;
    for _ in 0..100 {
        let inv = core.ok("inventory.snapshot", json!({})).await;
        n = inv["devices"].as_array().unwrap().len();
        if n == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(n, 0);
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_hand_written_home_and_its_answers() {
    let dir = temp();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(
        dir.join("data/home.yaml"),
        r#"format: 1
devices:
  - id: quiet_lamp
    type: dimmable_lamp
    answer: none
  - id: shy_lamp
    type: dimmable_lamp
    answer: sent
  - id: broken_lamp
    type: dimmable_lamp
    answer: failed
  - type: climate_sensor
    label: Cellar
    values:
      temperature_measurement.temperature: {step: {values: [10, 30], every_s: 1}, report_s: 0}
"#,
    )
    .unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = Core::connect(&endpoint).await;
    hello(&mut core).await;
    let (inv, _) = subscribe(&mut core).await;
    assert!(
        inv["devices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["device"] == "cellar")
    );
    // The id given to the sensor was written to the file.
    let text = std::fs::read_to_string(dir.join("data/home.yaml")).unwrap();
    assert!(text.contains("id: cellar"), "{text}");

    let mut c = command("op_s", "shy_lamp", "onoff", "turn_on", json!({}));
    core.ok("command", c.clone()).await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_s").await;
    assert_eq!(op["state"], "sent");
    c = command("op_f", "broken_lamp", "onoff", "turn_on", json!({}));
    core.ok("command", c).await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_f").await;
    assert_eq!(op["state"], "failed");
    let mut q = command("op_q", "quiet_lamp", "onoff", "turn_on", json!({}));
    q["deadline_ms"] = json!(300);
    core.ok("command", q).await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_q").await;
    assert_eq!(op["state"], "unknown");

    // The step behaviour moves between its values every second.
    core.wait("values.changed", |p| {
        reading(p, "cellar", "temperature_measurement", "temperature").is_some_and(|r| r["data"] == 30.0)
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, "cellar", "temperature_measurement", "temperature").is_some_and(|r| r["data"] == 10.0)
    })
    .await;
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn an_earlier_demo_home_is_completed_and_the_new_devices_answer() {
    let dir = temp();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    // Part of the demo home as it was first written, and two devices of
    // the person's own.
    std::fs::write(
        dir.join("data/home.yaml"),
        r#"format: 1
devices:
  - {id: hall_lamp, type: white_lamp, label: Hall lamp, room: Hall}
  - {id: kitchen_kettle, type: plug, label: Kettle, room: Kitchen, power_w: 2000}
  - {id: bedside_remote, type: remote, label: Bedside remote, room: Bedroom, buttons: 2}
  - {id: quick_alarm, type: alarm_panel, label: Quick alarm, exit_delay_s: 1}
  - {id: sticky_lock, type: door_lock, label: Sticky lock, jam_chance: 1, delay_ms: 50}
"#,
    )
    .unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = Core::connect(&endpoint).await;
    hello(&mut core).await;
    let (inv, _) = subscribe(&mut core).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 5);

    let s = core.ok("setup.start", json!({"flow": "demo"})).await;
    assert_eq!(s["step"]["title"], "The demo home is complete", "{s}");
    core.wait("inventory.changed", |p| {
        p["added"]
            .as_array()
            .is_some_and(|a| a.iter().any(|d| d["device"] == "kitchen_water_valve"))
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 31);
    let kind = |id: &str| {
        devices
            .iter()
            .find(|d| d["device"] == id)
            .map(|d| d["kind"].clone())
            .unwrap()
    };
    assert_eq!(kind("living_blind"), "blind");
    assert_eq!(kind("bedroom_radiator"), "radiator_valve");
    assert_eq!(kind("front_door_lock"), "lock");
    assert_eq!(kind("hall_smoke"), "smoke_sensor");
    assert_eq!(kind("alarm_panel"), "alarm");
    assert_eq!(kind("robot_vacuum"), "vacuum");

    // A blind reports that it moves, then where it is.
    let c = command("op_b", "living_blind", "window_covering", "close", json!({}));
    core.ok("command", c).await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_b").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    core.wait("values.changed", |p| {
        reading(p, "living_blind", "window_covering", "moving").is_some_and(|r| r["data"] == "closing")
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, "living_blind", "window_covering", "position")
            .is_some_and(|r| r["data"].as_f64().is_some_and(|x| x < 100.0 && x > 0.0))
    })
    .await;

    // A radiator valve has only some of a thermostat's modes.
    let c = command(
        "op_r",
        "bedroom_radiator",
        "thermostat",
        "set_mode",
        json!({"mode": "cool"}),
    );
    assert_eq!(core.call("command", c).await.unwrap_err().code, 1003);

    // An alarm arms after its exit delay, and goes off on request.
    let c = command(
        "op_a",
        "quick_alarm",
        "alarm_panel",
        "arm",
        json!({"mode": "armed_home"}),
    );
    core.ok("command", c).await;
    core.wait("values.changed", |p| {
        reading(p, "quick_alarm", "alarm_panel", "state").is_some_and(|r| r["data"] == "arming")
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, "quick_alarm", "alarm_panel", "state").is_some_and(|r| r["data"] == "armed_home")
    })
    .await;
    core.ok(
        "operation.start",
        json!({"op": "op_t", "kind": "diagnostics", "device": "quick_alarm", "options": {"action": "trigger"}}),
    )
    .await;
    let (_, ev) = core
        .wait("events", |p| p["events"][0]["event"] == "triggered")
        .await;
    assert_eq!(ev["events"][0]["capability"], "alarm_panel");

    // A lock that jams: the reading says so and the command failed.
    let c = command("op_l", "sticky_lock", "lock", "unlock", json!({}));
    core.ok("command", c).await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_l").await;
    assert_eq!(op["state"], "failed", "{op}");
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, "sticky_lock", "lock", "state").unwrap()["data"],
        "jammed"
    );

    // Smoke, from the event flow.
    let s = core.ok("setup.start", json!({"flow": "event"})).await;
    let flow = s["flow_id"].clone();
    core.ok(
        "setup.step",
        json!({"flow_id": flow, "input": {"choice": "hall_smoke"}}),
    )
    .await;
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"choice": "set/smoke/detected/true"}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "done", "{s}");
    core.wait("values.changed", |p| {
        reading(p, "hall_smoke", "smoke", "detected").is_some_and(|r| r["data"] == true)
    })
    .await;

    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn motion_asked_for_while_a_sensor_still_sees_motion_is_a_new_detection() {
    let dir = temp();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(
        dir.join("data/home.yaml"),
        "format: 1\ndevices:\n  - {id: pir, type: motion_sensor, label: Hall motion, room: Hall}\n",
    )
    .unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = Core::connect(&endpoint).await;
    hello(&mut core).await;
    subscribe(&mut core).await;
    let motion =
        |op: &str| json!({"op": op, "kind": "diagnostics", "device": "pir", "options": {"action": "motion"}});
    // Occupied, as after a random detection: it holds for at least 60 s.
    core.ok("operation.start", motion("op_m1")).await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_m1").await;
    assert_eq!(op["state"], "done", "{op}");
    let from = core.seen.len();
    core.ok("operation.start", motion("op_m2")).await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_m2").await;
    assert_eq!(op["state"], "done", "{op}");
    // The readings come before the operation's end: clear, then occupied.
    let occupied: Vec<Value> = core.seen[from..]
        .iter()
        .filter(|(m, _)| m == "values.changed")
        .flat_map(|(_, p)| p["readings"].as_array().cloned().unwrap_or_default())
        .filter(|r| r["device"] == "pir" && r["capability"] == "occupancy")
        .map(|r| r["data"].clone())
        .collect();
    assert!(
        occupied.windows(2).any(|w| w == [json!(false), json!(true)]),
        "{occupied:?}"
    );
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A `GET` of a picture's address: the answer's head, lowercased, and body.
async fn fetch_picture(address: &str) -> (String, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rest = address.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, path) = rest.split_once('/').unwrap();
    let host = format!("127.0.0.1:{port}");
    let mut s = tokio::net::TcpStream::connect(&host).await.unwrap();
    s.write_all(format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    (
        String::from_utf8_lossy(&out[..at]).to_ascii_lowercase(),
        out[at + 4..].to_vec(),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn cameras_and_doorbells_take_a_still_served_on_this_machine() {
    let dir = temp();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(
        dir.join("data/home.yaml"),
        r#"format: 1
devices:
  - {id: porch_cam, type: camera}
  - {id: front_door, type: doorbell}
  - {id: broken_cam, type: camera, answer: failed}
  - {id: lamp, type: dimmable_lamp}
"#,
    )
    .unwrap();
    let (endpoint, module) = start(&dir);
    let mut core = Core::connect(&endpoint).await;
    hello(&mut core).await;
    let (inv, _) = subscribe(&mut core).await;
    for id in ["porch_cam", "front_door"] {
        let d = inv["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["device"] == id)
            .unwrap();
        let main = d["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["part"] == "main")
            .unwrap();
        let cam = main["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["capability"] == "camera")
            .unwrap();
        assert_eq!(cam["features"], json!(["snapshot"]), "{id}: {cam}");
    }

    let mut pictures = Vec::new();
    for (op, id) in [("op_c", "porch_cam"), ("op_d", "front_door")] {
        core.ok("command", command(op, id, "camera", "snapshot", json!({})))
            .await;
        let (_, o) = core.wait("operation.updated", |p| p["op"] == op).await;
        assert_eq!(o["state"], "confirmed", "{o}");
        let a = o["result"]["picture"].as_str().unwrap().to_owned();
        let token = a
            .strip_prefix("http://127.0.0.1:")
            .and_then(|r| r.split_once("/p/"))
            .and_then(|(_, t)| t.strip_suffix(".jpg"))
            .unwrap();
        assert_eq!(token.len(), 32, "{a}");
        assert!(o["evidence"].as_str().unwrap().contains("took a picture"), "{o}");
        pictures.push(a);
    }
    for a in &pictures {
        let (head, body) = fetch_picture(a).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert!(head.contains("content-type: image/jpeg"), "{head}");
        assert!(head.contains("cache-control: no-store"), "{head}");
        assert!(body.starts_with(&[0xFF, 0xD8, 0xFF]) && body.ends_with(&[0xFF, 0xD9]));
        assert!(body.len() <= 4 * 1024);
    }

    // A camera that refuses takes no picture; a lamp has no camera.
    core.ok(
        "command",
        command("op_b", "broken_cam", "camera", "snapshot", json!({})),
    )
    .await;
    let (_, o) = core.wait("operation.updated", |p| p["op"] == "op_b").await;
    assert_eq!(o["state"], "failed", "{o}");
    assert!(o.get("result").is_none_or(Value::is_null), "{o}");
    let e = core
        .call(
            "command",
            command("op_l", "lamp", "camera", "snapshot", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002, "unsupported command: {e}");
    assert!(e.message.contains("camera"), "{e}");

    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
