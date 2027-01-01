//! The hub module end to end with simulated infrared: learning gets a
//! made-up press 1.5 s after it starts listening, and sending waits as long
//! as sending would take. The light ring and the buzzer answer through a
//! fake of the hub's ESPHome firmware, the buttons through a pipe of key
//! events. This test is the core.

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
}

fn start(dir: &Path) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "hub");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec!["--fake-ir".into()],
    };
    (endpoint, tokio::spawn(homesm_hub::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "hub");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-hub-e2e-{}", homesm_base::ids::random(8)))
}

fn send(op: &str, device: &str, part: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": part, "capability": "infrared", "command": "send",
        "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
    })
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_teaches_the_hub_a_remote_and_sends_its_buttons() {
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0));
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");

    // A new remote: what it is, its name, the first button.
    let s = core.ok("setup.start", json!({"flow": "learn"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "choice");
    assert!(
        s["step"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "tv")
    );
    let step = core.step(&flow, json!({"choice": "tv"})).await;
    assert_eq!(step["kind"], "form");
    assert_eq!(step["form"]["properties"]["name"]["default"], "TV");
    let step = core.step(&flow, json!({"name": "Living room TV"})).await;
    assert_eq!(step["title"], "Which button?");
    let step = core.step(&flow, json!({"label": "Power"})).await;
    assert_eq!(step["kind"], "progress");
    assert_eq!(step["title"], "Press Power on the remote");
    assert!(
        step.get("progress").is_none(),
        "waiting has no percentage: {step}"
    );

    // The made-up remote presses; the button is learned and the device appears.
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(up["step"]["title"], "Learned Power", "{up}");
    assert!(
        up["step"]["text"]
            .as_str()
            .unwrap()
            .contains("NEC code (address 64, command 1)"),
        "{up}"
    );
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let dev = &added["added"][0];
    let id = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(dev["kind"], "tv");
    assert_eq!(dev["suggested_name"], "Living room TV");
    assert_eq!(dev["model"], "Infrared remote");
    assert_eq!(dev["parts"][0]["label"], "Power");
    assert_eq!(dev["parts"][0]["capabilities"][0]["capability"], "infrared");
    let power = dev["parts"][0]["part"].as_str().unwrap().to_owned();

    // A second button, from a Pronto code: a raw code of no common kind.
    let step = core.step(&flow, json!({"choice": "another"})).await;
    assert!(
        step["text"].as_str().unwrap().contains("Learned so far: Power."),
        "{step}"
    );
    let step = core.step(&flow, json!({"label": "power"})).await;
    assert!(step["text"].as_str().unwrap().contains("already"), "{step}");
    let mut words = vec!["0000".to_owned(), "006D".into(), "0020".into(), "0000".into()];
    for i in 0..32 {
        words.push("0010".into());
        words.push(if i % 3 == 0 { "0030".into() } else { "0010".into() });
    }
    let step = core
        .step(&flow, json!({"label": "Input", "pronto": words.join(" ")}))
        .await;
    assert_eq!(step["title"], "Learned Input", "{step}");
    assert!(
        step["text"].as_str().unwrap().contains("from the Pronto code"),
        "{step}"
    );
    let updated = core
        .wait("inventory.changed", |p| p.get("updated").is_some())
        .await;
    assert_eq!(updated["updated"][0]["parts"].as_array().map(Vec::len), Some(2));

    // Trying it, then done.
    let step = core.step(&flow, json!({"choice": "try"})).await;
    assert!(step["text"].as_str().unwrap().starts_with("Sent once."), "{step}");
    let step = core.step(&flow, json!({"choice": "done"})).await;
    assert_eq!(step["kind"], "done");
    assert_eq!(step["title"], "Living room TV is ready");

    // Commands: sent (infrared never confirms), refusals checked at once.
    core.ok("command", send("op1", &id, &power, json!({"repeat": 2})))
        .await;
    let op = core.wait("operation.updated", |p| p["op"] == "op1").await;
    assert_eq!(op["state"], "sent", "{op}");
    assert!(
        op["evidence"].as_str().unwrap().contains("Power (2 times)"),
        "{op}"
    );
    let e = core
        .call("command", send("op2", &id, &power, json!({"repeat": 0})))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call("command", send("op3", &id, "b_nothing", json!({})))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);
    let mut bad = send("op4", &id, &power, json!({}));
    bad["command"] = json!("learn");
    assert_eq!(core.call("command", bad).await.unwrap_err().code, 1002);
    let mut late = send("op5", &id, &power, json!({}));
    late["deadline_ms"] = json!(0);
    assert_eq!(core.call("command", late).await.unwrap_err().code, 1005);

    // Checking the receiver recognises a learned button? The made-up remote
    // sends a new code each time, so it says it is not one of them.
    let s = core.ok("setup.start", json!({"flow": "check"})).await;
    let check = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "progress");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == check.as_str())
        .await;
    assert_eq!(up["step"]["title"], "The hub saw a remote", "{up}");
    assert!(
        up["step"]["text"]
            .as_str()
            .unwrap()
            .contains("not one of the learned buttons"),
        "{up}"
    );

    // A backup holds the learned buttons.
    let b = dir.join("backup");
    std::fs::create_dir_all(&b).unwrap();
    core.ok("backup", json!({"folder": b})).await;
    assert!(b.join("infrared.json").exists());

    // Forgetting one button keeps the device; the last takes it along.
    let s = core.ok("setup.start", json!({"flow": "forget"})).await;
    let forget = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.step(&forget, json!({"choice": id})).await;
    assert_eq!(step["choices"].as_array().map(Vec::len), Some(3));
    let step = core.step(&forget, json!({"choice": power})).await;
    assert_eq!(step["title"], "Forgot Power");
    let s = core.ok("setup.start", json!({"flow": "forget"})).await;
    let forget = s["flow_id"].as_str().unwrap().to_owned();
    core.step(&forget, json!({"choice": id})).await;
    let step = core.step(&forget, json!({"choice": "all"})).await;
    assert_eq!(step["kind"], "done");
    let gone = core
        .wait("inventory.changed", |p| p.get("removed").is_some())
        .await;
    assert_eq!(gone["removed"][0], id.as_str());

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn learned_buttons_come_back_after_a_restart() {
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let (mut core, _) = begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "learn"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.step(&flow, json!({"choice": "air_conditioner"})).await;
    core.step(&flow, json!({"name": "Bedroom air conditioner"})).await;
    core.step(&flow, json!({"label": "Cool 22"})).await;
    core.wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(core);

    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["kind"], "air_conditioner");
    assert_eq!(devices[0]["parts"][0]["label"], "Cool 22");
    // The name went to the core once; the module does not keep it.
    assert!(devices[0].get("suggested_name").is_none(), "{}", devices[0]);
    let text = std::fs::read_to_string(dir.join("data").join("infrared.json")).unwrap();
    assert!(!text.contains("Bedroom"), "{text}");
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The hub's ESPHome firmware as the module sees it: the light AmbiLight
/// and the action play_rtttl, encrypted with the factory key.
fn firmware() -> homesm_esphome::fake::Setup {
    use homesm_esphome::fake::{Setup, key};
    use homesm_esphome::proto::{Writer, id};
    let arg = Writer::new().string(1, "song_str").uint(2, 3).finish();
    Setup {
        name: "rtos-smhub-123456".into(),
        friendly: "rtos-smhub".into(),
        mac: "5A:C6:A5:12:34:56".into(),
        key: Some(*b"TestingTRNGEncryptionKey12345678"),
        legacy: false,
        password: None,
        entities: vec![
            (
                id::LIST_LIGHT,
                Writer::new()
                    .fixed32(2, key::LAMP)
                    .string(3, "AmbiLight")
                    .string(11, "None")
                    .string(11, "Pulse")
                    .string(11, "Rainbow Effect")
                    .uint(12, 35)
                    .finish(),
            ),
            (
                id::LIST_SERVICE,
                Writer::new()
                    .string(1, "play_rtttl")
                    .fixed32(2, 77)
                    .bytes(3, &arg)
                    .finish(),
            ),
        ],
    }
}

fn command(op: &str, device: &str, part: &str, cap: &str, cmd: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": part, "capability": cap, "command": cmd,
        "args": args, "deadline_ms": 5000, "cause": {"by": "rule", "id": "r1"}
    })
}

/// The texts of the melodies the firmware was asked to play.
fn melodies(fw: &homesm_esphome::fake::Fake) -> Vec<String> {
    fw.received()
        .into_iter()
        .filter(|(t, _)| *t == homesm_esphome::proto::id::EXECUTE_SERVICE)
        .map(|(_, d)| String::from_utf8_lossy(&d).into_owned())
        .collect()
}

/// A device in an inventory change, added or updated.
fn changed<'a>(p: &'a Value, device: &str) -> Option<&'a Value> {
    ["added", "updated"]
        .iter()
        .filter_map(|k| p[*k].as_array())
        .flatten()
        .find(|d| d["device"] == device)
}

fn reading(p: &Value, value: &str, data: Value) -> bool {
    p["readings"]
        .as_array()
        .is_some_and(|r| r.iter().any(|r| r["value"] == value && r["data"] == data))
}

#[cfg(target_os = "linux")]
fn key_event(code: u16, value: i32) -> Vec<u8> {
    let mut e = vec![0u8; 16];
    e.extend(1u16.to_ne_bytes());
    e.extend(code.to_ne_bytes());
    e.extend(value.to_ne_bytes());
    e
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn the_light_ring_the_buzzer_and_the_buttons() {
    use std::io::Write;

    let fw = homesm_esphome::fake::Fake::start(firmware()).await;
    let dir = temp();
    std::fs::create_dir_all(&dir).unwrap();
    let keys = dir.join("keys");
    let made = std::process::Command::new("mkfifo").arg(&keys).status().unwrap();
    assert!(made.success());
    let endpoint = endpoint_for(&dir.join("run"), "hub");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec![
            "--fake-ir".into(),
            "--esphome".into(),
            fw.host(),
            "--buttons".into(),
            keys.display().to_string(),
        ],
    };
    let module = tokio::spawn(homesm_hub::run(args));
    let (mut core, inv) = begin(&endpoint).await;
    // Off until turned on: nothing of them is there or opened.
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0));
    assert!(fw.received().is_empty());

    // The key events come from a pipe; its writer waits for the module.
    let w = keys.clone();
    let writer = std::thread::spawn(move || std::fs::OpenOptions::new().write(true).open(&w).unwrap());

    // A short key and a wrong one are refused with the reason; then all
    // three go on with the factory key.
    let s = core.ok("setup.start", json!({"flow": "hardware"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "form");
    assert_eq!(s["step"]["form"]["properties"]["light"]["default"], false);
    let step = core.step(&flow, json!({"light": true, "key": "short"})).await;
    assert!(step["text"].as_str().unwrap().contains("44 characters"), "{step}");
    let wrong = json!({"light": true, "key": homesm_esphome::fake::KEY_BASE64});
    let step = core.step(&flow, wrong).await;
    assert!(
        step["text"].as_str().unwrap().contains("refused the key"),
        "{step}"
    );
    let all = json!({"light": true, "buzzer": true, "buttons": true, "key": ""});
    let step = core.step(&flow, all).await;
    assert_eq!(step["kind"], "done", "{step}");
    assert_eq!(step["title"], "The light ring, the buzzer and the buttons on");

    let p = core
        .wait("inventory.changed", |p| {
            changed(p, "light_ring").is_some_and(|d| d["availability"] == "online")
        })
        .await;
    assert_eq!(changed(&p, "light_ring").unwrap()["kind"], "light");
    core.wait("inventory.changed", |p| {
        changed(p, "buttons").is_some_and(|d| d["availability"] == "online")
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let devices = inv["devices"].as_array().unwrap();
    let ring = devices.iter().find(|d| d["device"] == "light_ring").unwrap();
    let caps = ring["parts"][0]["capabilities"].as_array().unwrap();
    let fx = caps.iter().find(|c| c["capability"] == "light_effect").unwrap();
    assert_eq!(fx["limits"]["effect"]["options"], json!(["Pulse", "Rainbow"]));
    let buzzer = devices.iter().find(|d| d["device"] == "buzzer").unwrap();
    assert_eq!(buzzer["kind"], "siren");
    assert_eq!(
        buzzer["parts"][0]["capabilities"][0]["features"],
        json!(["tones"])
    );
    let buttons = devices.iter().find(|d| d["device"] == "buttons").unwrap();
    assert_eq!(buttons["parts"].as_array().map(Vec::len), Some(2));
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");
    assert!(h["detail"].as_str().unwrap().contains("are ready"), "{h}");

    // The ring: confirmed by the state the firmware reports.
    let red = json!({"color": {"rgb": "#ff0000"}});
    core.ok(
        "command",
        command("l1", "light_ring", "ring", "color", "set_color", red),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "l1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(
        op["evidence"].as_str().unwrap().contains("colour #ff0000"),
        "{op}"
    );
    let rainbow = json!({"effect": "Rainbow"});
    core.ok(
        "command",
        command("l2", "light_ring", "ring", "light_effect", "set_effect", rainbow),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "l2").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(fw.state().effect, "Rainbow Effect");
    core.wait("values.changed", |p| reading(p, "effect", json!("Rainbow")))
        .await;
    // What the ring already shows is confirmed at once.
    core.ok(
        "command",
        command("l3", "light_ring", "ring", "onoff", "turn_on", json!({})),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "l3").await;
    assert!(op["evidence"].as_str().unwrap().contains("already"), "{op}");
    let disco = json!({"effect": "Disco"});
    let e = core
        .call(
            "command",
            command("l4", "light_ring", "ring", "light_effect", "set_effect", disco),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);

    // The buzzer: a chime goes out once; an alarm over and over for its time.
    let chime = json!({"tone": "chime"});
    core.ok(
        "command",
        command("b1", "buzzer", "buzzer", "siren", "start", chime),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "b1").await;
    assert_eq!(op["state"], "sent", "{op}");
    assert!(op["evidence"].as_str().unwrap().contains("Chime"), "{op}");
    core.wait("values.changed", |p| reading(p, "tone", json!("chime")))
        .await;
    let polka = json!({"tone": "polka"});
    let e = core
        .call(
            "command",
            command("b2", "buzzer", "buzzer", "siren", "start", polka),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let alarm = json!({"tone": "alarm", "duration": "PT2S"});
    core.ok(
        "command",
        command("b3", "buzzer", "buzzer", "siren", "start", alarm),
    )
    .await;
    // The alarm goes out once the chime has played, since the firmware
    // refuses a melody while it plays one; then again before its 2 s are
    // over.
    let op = core.wait("operation.updated", |p| p["op"] == "b3").await;
    assert_eq!(op["state"], "sent", "{op}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(melodies(&fw).len(), 2);
    tokio::time::sleep(Duration::from_millis(1700)).await;
    let m = melodies(&fw);
    assert!(m[0].contains("chime:d=4"), "{m:?}");
    assert_eq!(m.iter().filter(|x| x.contains("alarm:")).count(), 2, "{m:?}");
    // Stopped: nothing more goes out.
    core.ok(
        "command",
        command("b4", "buzzer", "buzzer", "siren", "stop", json!({})),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "b4").await;
    assert_eq!(op["state"], "sent");
    assert!(
        op["evidence"].as_str().unwrap().contains("Alarm sounds no more"),
        "{op}"
    );
    core.wait("values.changed", |p| reading(p, "active", json!(false)))
        .await;
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert_eq!(melodies(&fw).len(), 3);

    // The buttons: a short press, and a long one of the factory reset button.
    let mut f = writer.join().unwrap();
    f.write_all(&[key_event(141, 1), key_event(141, 0)].concat())
        .unwrap();
    let ev = core.wait("events", |p| p["events"][0]["part"] == "user").await;
    assert_eq!(ev["events"][0]["event"], "pressed", "{ev}");
    assert_eq!(ev["events"][0]["capability"], "button");
    f.write_all(&key_event(408, 1)).unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    f.write_all(&key_event(408, 0)).unwrap();
    let ev = core
        .wait("events", |p| {
            p["events"]
                .as_array()
                .is_some_and(|e| e.iter().any(|e| e["event"] == "long_pressed"))
        })
        .await;
    assert_eq!(ev["events"][0]["part"], "reset", "{ev}");

    // Removing the buzzer turns it off; then everything goes off.
    core.ok("device.remove", json!({"device": "buzzer"})).await;
    let gone = core
        .wait("inventory.changed", |p| p.get("removed").is_some())
        .await;
    assert_eq!(gone["removed"][0], "buzzer");
    let saved = std::fs::read_to_string(dir.join("data").join("hardware.json")).unwrap();
    assert!(saved.contains("\"buzzer\": false"), "{saved}");
    assert!(saved.contains("Rainbow Effect"), "{saved}");
    let s = core.ok("setup.start", json!({"flow": "hardware"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["form"]["properties"]["light"]["default"], true);
    let none = json!({"light": false, "buzzer": false, "buttons": false});
    let step = core.step(&flow, none).await;
    assert_eq!(step["title"], "Nothing turned on");
    core.wait("inventory.changed", |p| p["removed"][0] == "buttons")
        .await;

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
