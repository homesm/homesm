//! The Broadlink module end to end, against fake remotes on local UDP ports
//! (`fake/`): an RM4 pro with its cable sensor and radio, an RM mini 3, and
//! an RM mini 3 locked in the Broadlink app. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fake;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use fake::State;

const PRO: &str = "broadlink_34ea34c43f31";
const MINI: &str = "broadlink_34ea34b43b5a";
const LOCKED: &str = "broadlink_34ea34b61d2e";
/// A Samsung TV's button as an RM learned it, recorded in Home Assistant's
/// tests of its Broadlink integration.
const SAMSUNG: &str = "JgBGAJKVETkRORA6ERQRFBEUERQRFBE5ETkQOhAVEBUQFREUEBUQOhEUERQRORE5EBURFBA6EBUQOhE5EBUQFRA6EDoRFBEADQUAAA==";

// ---------------------------------------------------------------- the core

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

    /// What was seen so far is not waited for again.
    fn clear(&mut self) {
        self.unread.clear();
    }

    async fn moved(&mut self, flow: &Value) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == *flow).await["step"].clone()
    }

    async fn start(&mut self, flow: &str) -> (Value, Value) {
        let s = self.ok("setup.start", json!({"flow": flow})).await;
        (s["flow_id"].clone(), s["step"].clone())
    }

    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// The `add` conversation by address; the step it ends with.
    async fn add(&mut self, address: SocketAddr) -> Value {
        let (flow, _) = self.start("add").await;
        let pick = self.moved(&flow).await;
        assert_eq!(pick["kind"], "choice", "{pick}");
        let form = self.step(&flow, json!({"choice": "address"})).await;
        assert_eq!(form["kind"], "form", "{form}");
        let s = self.step(&flow, json!({"address": address.to_string()})).await;
        assert_eq!(s["kind"], "progress", "{s}");
        self.moved(&flow).await
    }

    async fn send(
        &mut self,
        op: &str,
        device: &str,
        part: &str,
        cap: &str,
        args: Value,
    ) -> Result<Value, RpcError> {
        self.call(
            "command",
            json!({"op": op, "device": device, "part": part, "capability": cap, "command": "send",
                "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_1"}}),
        )
        .await
    }
}

fn reading<'a>(params: &'a Value, device: &str, part: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .rfind(|r| r["device"] == device && r["part"] == part && r["value"] == value)
}

fn updated<'a>(p: &'a Value, device: &str) -> Option<&'a Value> {
    p["updated"].as_array()?.iter().find(|d| d["device"] == device)
}

fn added(p: &Value, pred: impl Fn(&Value) -> bool) -> Option<&Value> {
    p["added"].as_array()?.iter().find(|d| pred(d))
}

fn start(dir: &Path, search: &[SocketAddr]) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "broadlink");
    let search: Vec<String> = search.iter().map(SocketAddr::to_string).collect();
    let rest = [
        "--search",
        &search.join(","),
        "--discovery-ms",
        "400",
        "--interval-ms",
        "300",
        "--answer-ms",
        "200",
        "--poll-ms",
        "100",
        "--learn-ms",
        "3000",
        "--lost-ms",
        "0",
    ];
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: rest.iter().map(|s| s.to_string()).collect(),
    };
    (endpoint, tokio::spawn(homesm_broadlink::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "broadlink");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-broadlink-e2e-{}", homesm_base::ids::random(8)))
}

/// A Pronto code of an NEC frame, at 38 kHz.
fn pronto(address: u16, command: u16) -> String {
    let unit = 109.0 * 0.241246;
    let mut words = vec![0u32, 109, 34, 0];
    for d in fake::nec(address, command) {
        words.push((f64::from(d) / unit).round() as u32);
    }
    words.push(1500);
    words
        .iter()
        .map(|w| format!("{w:04X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_remotes_and_learns_and_sends_buttons() {
    let (pro_socket, pro_at) = fake::port().await;
    let (mini_socket, mini_at) = fake::port().await;
    let (locked_socket, locked_at) = fake::port().await;
    // Where the RM mini 3 answers after it moved.
    let (moved_socket, moved_at) = fake::port().await;

    let pro = Arc::new(Mutex::new(State::rm4_pro()));
    // A 433.92 MHz remote: 24 bits, three times, with a pause between.
    let mut rf = Vec::new();
    for _ in 0..3 {
        for i in 0..24 {
            rf.extend(if 0x5a3c81u32 >> i & 1 == 1 {
                [1100, 380]
            } else {
                [380, 1100]
            });
        }
        rf.extend([380, 11_000]);
    }
    pro.lock().unwrap().rf_code = fake::code(0xb2, 0, &rf);
    let mini = Arc::new(Mutex::new(State::rm_mini3(
        [0x34, 0xea, 0x34, 0xb4, 0x3b, 0x5a],
        "",
    )));
    let mut learned = fake::nec(0xFB04, 0xF708);
    learned.push(101_715);
    mini.lock().unwrap().ir_code = fake::code(0x26, 0, &learned);
    let locked = Arc::new(Mutex::new(State::rm_mini3(
        [0x34, 0xea, 0x34, 0xb6, 0x1d, 0x2e],
        "Bedroom",
    )));
    locked.lock().unwrap().locked = true;
    let pro_task = fake::serve(pro_socket, pro.clone());
    let mini_task = fake::serve(mini_socket, mini.clone());
    let locked_task = fake::serve(locked_socket, locked.clone());

    let dir = temp();
    let search = [pro_at, mini_at, locked_at, moved_at];
    let (endpoint, module) = start(&dir, &search);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");

    // ------------------------------------------------ found by the search
    let (flow, s) = core.start("add").await;
    assert_eq!(s["kind"], "progress");
    let pick = core.moved(&flow).await;
    assert_eq!(pick["kind"], "choice", "{pick}");
    assert!(
        pick["text"]
            .as_str()
            .unwrap()
            .starts_with("3 Broadlink remotes answered."),
        "{pick}"
    );
    let choices = pick["choices"].as_array().unwrap();
    let entry = |id: &str| choices.iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(entry(PRO)["title"], "Garage");
    assert_eq!(entry(PRO)["text"], "RM4 pro, 127.0.0.1");
    assert_eq!(entry(MINI)["title"], "RM mini 3");
    assert!(
        entry(LOCKED)["text"]
            .as_str()
            .unwrap()
            .contains("locked in the Broadlink app")
    );
    assert_eq!(choices.last().unwrap()["id"], "address");
    let s = core.step(&flow, json!({"choice": PRO})).await;
    assert_eq!(s["kind"], "progress", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Garage (RM4 pro)");
    let text = s["text"].as_str().unwrap();
    assert!(text.contains("433 and 315 MHz radio"), "{text}");
    assert!(
        text.contains("temperature and humidity are read every 60 seconds"),
        "{text}"
    );
    let a = core
        .wait("inventory.changed", |p| {
            added(p, |d| d["device"] == PRO).is_some()
        })
        .await;
    let dev = added(&a, |d| d["device"] == PRO).unwrap();
    assert_eq!(dev["maker"], "Broadlink");
    assert_eq!(dev["model"], "RM4 pro");
    assert_eq!(dev["model_id"], "0x6026");
    assert_eq!(dev["identifiers"][0]["value"], "34:ea:34:c4:3f:31");
    assert_eq!(dev["parts"][0]["label"], "Garage");

    // ------------------------------------------------ temperature and humidity
    // The cable sensor shows itself: its part appears, then its readings.
    core.wait("inventory.changed", |p| {
        updated(p, PRO).is_some_and(|d| d["parts"].as_array().is_some_and(|ps| ps.len() == 2))
    })
    .await;
    let v = core
        .wait("values.changed", |p| {
            reading(p, PRO, "sensor", "humidity").is_some()
        })
        .await;
    assert_eq!(reading(&v, PRO, "sensor", "humidity").unwrap()["data"], 45.3);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, PRO, "sensor", "temperature").unwrap()["data"],
        21.5
    );
    assert_eq!(
        reading(&values, PRO, "main", "address").unwrap()["data"],
        "127.0.0.1"
    );
    assert_eq!(reading(&values, PRO, "main", "medium").unwrap()["data"], "wifi");
    // Read again on its timer.
    pro.lock().unwrap().sensors = vec![22, 0, 50, 5];
    core.wait("values.changed", |p| {
        reading(p, PRO, "sensor", "temperature").is_some_and(|r| r["data"] == 22.0)
    })
    .await;
    // The cable unplugged: unavailable, the part kept.
    pro.lock().unwrap().sensors = vec![0, 0, 0, 0];
    core.wait("values.changed", |p| {
        reading(p, PRO, "sensor", "humidity").is_some_and(|r| r["quality"] == "unavailable")
    })
    .await;
    pro.lock().unwrap().sensors = vec![21, 50, 45, 30];
    {
        let st = pro.lock().unwrap();
        assert!(st.heartbeats >= 1, "the heartbeat goes with each read");
        assert!(st.requests.contains(&0x24));
    }

    // ------------------------------------------------ added by address, and locked
    let s = core.add(mini_at).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added RM mini 3");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("It learns infrared buttons."),
        "{s}"
    );
    core.wait("inventory.changed", |p| {
        updated(p, MINI).is_some_and(|d| d["availability"] == "online")
    })
    .await;
    let s = core.add(locked_at).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert_eq!(s["title"], "The remote is locked");
    assert!(
        s["text"].as_str().unwrap().contains("turn off “Lock device”"),
        "{s}"
    );

    // ------------------------------------------------ an infrared button
    let (flow, s) = core.start("learn").await;
    assert_eq!(s["title"], "What does the remote control?", "{s}");
    let s = core.step(&flow, json!({"choice": "tv"})).await;
    assert_eq!(s["kind"], "form", "{s}");
    let s = core.step(&flow, json!({"name": "Living room TV"})).await;
    assert_eq!(s["title"], "Which Broadlink sends it?", "{s}");
    let s = core.step(&flow, json!({"choice": MINI})).await;
    // An RM mini 3 has no radio: no question of infrared or radio.
    assert_eq!(s["title"], "Which button?", "{s}");
    let s = core.step(&flow, json!({"label": "Power"})).await;
    assert_eq!(s["kind"], "progress", "{s}");
    assert_eq!(s["title"], "Press Power on the remote");
    let s = core.moved(&flow).await;
    assert_eq!(s["title"], "Learned Power", "{s}");
    assert_eq!(s["text"], "It is an NEC code (address 4, command 8).");
    assert!(mini.lock().unwrap().requests.contains(&0x03));
    let a = core
        .wait("inventory.changed", |p| {
            added(p, |d| d["model"] == "Infrared remote").is_some()
        })
        .await;
    let tv = added(&a, |d| d["model"] == "Infrared remote").unwrap().clone();
    let tv_id = tv["device"].as_str().unwrap().to_owned();
    let power = tv["parts"][0]["part"].as_str().unwrap().to_owned();
    assert_eq!(tv["kind"], "tv");
    assert_eq!(tv["via"], MINI);
    assert_eq!(tv["suggested_name"], "Living room TV");
    assert_eq!(tv["parts"][0]["label"], "Power");
    assert_eq!(tv["parts"][0]["capabilities"][0]["capability"], "infrared");
    let s = core.step(&flow, json!({"choice": "try"})).await;
    assert!(s["text"].as_str().unwrap().starts_with("Sent once."), "{s}");
    let s = core.step(&flow, json!({"choice": "done"})).await;
    assert_eq!(s["title"], "Living room TV is ready", "{s}");
    for _ in 0..40 {
        if !mini.lock().unwrap().sent.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    {
        let st = mini.lock().unwrap();
        let sent = st.sent.last().expect("the try was sent");
        assert_eq!((sent[0], sent[1]), (0x26, 0));
        assert_eq!(fake::nec_bits(sent), Some(0xF708_FB04));
    }

    // Sent by a command, twice: once with two frames.
    core.send("op_1", &tv_id, &power, "infrared", json!({"repeat": 2}))
        .await
        .unwrap();
    let o = core.wait("operation.updated", |p| p["op"] == "op_1").await;
    assert_eq!(o["state"], "sent", "{o}");
    assert_eq!(
        o["evidence"],
        "The RM mini 3 sent Power (2 times) by infrared; infrared gives no answer, so it is not confirmed."
    );
    {
        let st = mini.lock().unwrap();
        let sent = st.sent.last().unwrap();
        assert_eq!(sent[1], 1, "the repeat count");
        assert_eq!(fake::nec_bits(sent), Some(0xF708_FB04));
    }
    // Refused at once.
    assert_eq!(
        core.send("op_2", &tv_id, "b_none", "infrared", json!({}))
            .await
            .unwrap_err()
            .code,
        1001
    );
    assert_eq!(
        core.send("op_3", &tv_id, &power, "onoff", json!({}))
            .await
            .unwrap_err()
            .code,
        1002
    );
    assert_eq!(
        core.send("op_4", &tv_id, &power, "infrared", json!({"repeat": 21}))
            .await
            .unwrap_err()
            .code,
        1003
    );
    assert_eq!(
        core.send("op_5", PRO, "main", "infrared", json!({}))
            .await
            .unwrap_err()
            .code,
        1002
    );

    // ------------------------------------------------ codes given instead of pressed
    let (flow, s) = core.start("learn").await;
    assert_eq!(s["title"], "Which remote?", "{s}");
    let s = core.step(&flow, json!({"choice": tv_id})).await;
    assert!(
        s["text"].as_str().unwrap().contains("Learned so far: Power."),
        "{s}"
    );
    let s = core
        .step(&flow, json!({"label": "Mute", "code": pronto(0xFB04, 0xF609)}))
        .await;
    assert_eq!(s["title"], "Learned Mute", "{s}");
    assert_eq!(
        s["text"],
        "It is an NEC code (address 4, command 9) from the code given."
    );
    let s = core.step(&flow, json!({"choice": "another"})).await;
    let s2 = core
        .step(&flow, json!({"label": "Source", "code": SAMSUNG}))
        .await;
    assert_eq!(s["title"], "Which button?");
    assert_eq!(
        s2["text"], "It is a Samsung code (address 7, command 153) from the code given.",
        "{s2}"
    );
    let s = core.step(&flow, json!({"choice": "another"})).await;
    assert_eq!(s["kind"], "form");
    let s = core
        .step(&flow, json!({"label": "Bad", "code": "sgAEAAwMDAw="}))
        .await;
    assert!(
        s["text"].as_str().unwrap().contains("That is a radio code"),
        "{s}"
    );
    let s = core.step(&flow, json!({"label": "Power"})).await;
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .contains("There is a button Power already"),
        "{s}"
    );
    core.wait("inventory.changed", |p| {
        updated(p, &tv_id).is_some_and(|d| d["parts"].as_array().is_some_and(|ps| ps.len() == 3))
    })
    .await;

    // ------------------------------------------------ a radio button, with the sweep
    let (flow, s) = core.start("learn").await;
    assert_eq!(s["title"], "Which remote?");
    let s = core.step(&flow, json!({"choice": "new"})).await;
    assert_eq!(s["title"], "What does the remote control?");
    core.step(&flow, json!({"choice": "gate"})).await;
    core.step(&flow, json!({"name": "Garage gate"})).await;
    let s = core.step(&flow, json!({"choice": PRO})).await;
    assert_eq!(s["title"], "How does its remote send?", "{s}");
    let s = core.step(&flow, json!({"choice": "radio"})).await;
    assert!(
        s["form"]["properties"]["code"]["description"]
            .as_str()
            .unwrap()
            .contains("Broadlink radio code"),
        "{s}"
    );
    let s = core.step(&flow, json!({"label": "Open"})).await;
    assert_eq!(s["title"], "Hold Open down on the remote", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["title"], "Now press Open once", "{s}");
    assert_eq!(
        s["text"],
        "Found it at 433.92 MHz. Let go of the button, then press it once, briefly."
    );
    let s = core.moved(&flow).await;
    assert_eq!(s["title"], "Learned Open", "{s}");
    assert_eq!(
        s["text"],
        format!(
            "It is a 433.92 MHz radio code of {} timings; it is sent as it was learned.",
            rf.len()
        )
    );
    {
        let st = pro.lock().unwrap();
        assert_eq!(st.find_frequency.as_deref(), Some(&433_920u32.to_le_bytes()[..]));
        let r = &st.requests;
        let at = |q: u32| r.iter().position(|x| *x == q).unwrap();
        assert!(
            at(0x19) < at(0x1a) && at(0x1a) < at(0x1b),
            "sweep, check, packet: {r:?}"
        );
    }
    let a = core
        .wait("inventory.changed", |p| {
            added(p, |d| d["model"] == "Radio remote").is_some()
        })
        .await;
    let gate = added(&a, |d| d["model"] == "Radio remote").unwrap().clone();
    let gate_id = gate["device"].as_str().unwrap().to_owned();
    let open = gate["parts"][0]["part"].as_str().unwrap().to_owned();
    assert_eq!(gate["kind"], "gate");
    assert_eq!(gate["via"], PRO);
    assert_eq!(gate["parts"][0]["capabilities"][0]["capability"], "radio_button");
    core.step(&flow, json!({"choice": "done"})).await;
    // An infrared command for it is not its capability.
    assert_eq!(
        core.send("op_6", &gate_id, &open, "infrared", json!({}))
            .await
            .unwrap_err()
            .code,
        1002
    );
    core.send("op_7", &gate_id, &open, "radio_button", json!({}))
        .await
        .unwrap();
    let o = core.wait("operation.updated", |p| p["op"] == "op_7").await;
    assert_eq!(o["state"], "sent", "{o}");
    assert!(
        o["evidence"].as_str().unwrap().contains("by 433.92 MHz radio"),
        "{o}"
    );
    {
        let st = pro.lock().unwrap();
        let sent = st.sent.last().unwrap();
        let taught = &st.rf_code;
        assert_eq!(sent[0], 0xb2);
        assert_eq!(sent[1], 0);
        let n = u16::from_le_bytes([taught[2], taught[3]]) as usize;
        assert_eq!(&sent[2..], &taught[2..4 + n], "the code as it was learned");
    }

    // ------------------------------------------------ forgetting a button
    let (flow, s) = core.start("forget").await;
    assert_eq!(s["title"], "Whose button?");
    let s = core.step(&flow, json!({"choice": tv_id})).await;
    let mute = s["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == "Mute")
        .unwrap()["id"]
        .clone();
    let s = core.step(&flow, json!({"choice": mute})).await;
    assert_eq!(s["title"], "Forgot Mute", "{s}");
    core.wait("inventory.changed", |p| {
        updated(p, &tv_id).is_some_and(|d| d["parts"].as_array().is_some_and(|ps| ps.len() == 2))
    })
    .await;

    // ------------------------------------------------ locked in the app later
    {
        let mut st = pro.lock().unwrap();
        st.restart();
        st.locked = true;
    }
    core.wait("inventory.changed", |p| {
        updated(p, PRO).is_some_and(|d| d["availability"] == "offline")
    })
    .await;
    core.wait("inventory.changed", |p| {
        updated(p, &gate_id).is_some_and(|d| d["availability"] == "offline")
    })
    .await;
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "degraded", "{h}");
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains("locked in the Broadlink app"),
        "{h}"
    );
    let e = core
        .send("op_8", &gate_id, &open, "radio_button", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1006);
    assert!(e.message.contains("locked"), "{e}");
    core.clear();
    pro.lock().unwrap().locked = false;
    core.wait("inventory.changed", |p| {
        updated(p, PRO).is_some_and(|d| d["availability"] == "online")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");

    // ------------------------------------------------ gone, and found again by its MAC
    mini_task.abort();
    let _ = mini_task.await;
    core.wait("inventory.changed", |p| {
        updated(p, MINI).is_some_and(|d| d["availability"] == "offline")
    })
    .await;
    core.wait("inventory.changed", |p| {
        updated(p, &tv_id).is_some_and(|d| d["availability"] == "offline")
    })
    .await;
    let e = core
        .send("op_9", &tv_id, &power, "infrared", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1006);
    core.clear();
    let moved_task = fake::serve(moved_socket, mini.clone());
    core.wait("inventory.changed", |p| {
        updated(p, MINI).is_some_and(|d| d["availability"] == "online")
    })
    .await;
    core.wait("inventory.changed", |p| {
        updated(p, &tv_id).is_some_and(|d| d["availability"] == "online")
    })
    .await;
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(text.contains(&moved_at.to_string()), "{text}");
    // The reconnect conversation finds it the same way.
    let s = core
        .ok("setup.start", json!({"flow": "reconnect", "device": tv_id}))
        .await;
    let flow = s["flow_id"].clone();
    assert_eq!(s["step"]["title"], "Looking for the RM mini 3", "{s}");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["device"], tv_id.as_str());
    let e = core
        .call(
            "setup.start",
            json!({"flow": "reconnect", "device": "rc_nothing"}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);

    // ------------------------------------------------ a restart, removal, backup
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let (endpoint, module) = start(&dir, &search);
    let (mut core, inv) = begin(&endpoint).await;
    let ids: Vec<&str> = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap())
        .collect();
    for id in [PRO, MINI, tv_id.as_str(), gate_id.as_str()] {
        assert!(ids.contains(&id), "{id} in {ids:?}");
    }
    let tv = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == tv_id)
        .unwrap();
    assert_eq!(tv["parts"].as_array().unwrap().len(), 2);
    // No name is kept: the core has it.
    assert!(tv.get("suggested_name").is_none(), "{tv}");
    let pro_dev = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == PRO)
        .unwrap();
    assert_eq!(
        pro_dev["parts"].as_array().unwrap().len(),
        2,
        "the sensor is remembered"
    );
    // Online once its Broadlink answers, maybe before the snapshot.
    if tv["availability"] != "online" {
        core.wait("inventory.changed", |p| {
            updated(p, &tv_id).is_some_and(|d| d["availability"] == "online")
        })
        .await;
    }
    core.send("op_10", &tv_id, &power, "infrared", json!({}))
        .await
        .unwrap();
    let o = core.wait("operation.updated", |p| p["op"] == "op_10").await;
    assert_eq!(o["state"], "sent", "{o}");
    core.ok("device.remove", json!({"device": gate_id})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == gate_id.as_str())
        .await;
    core.ok("device.remove", json!({"device": PRO})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == PRO).await;
    let text = std::fs::read_to_string(dir.join("data/buttons.json")).unwrap();
    assert!(!text.contains(&gate_id) && text.contains(&tv_id));
    let b = core
        .ok("backup", json!({"folder": dir.join("backup").to_string_lossy()}))
        .await;
    let files: Vec<&str> = b["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"devices.json") && files.contains(&"buttons.json"),
        "{files:?}"
    );
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    pro_task.abort();
    moved_task.abort();
    locked_task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn learning_that_hears_nothing_says_so() {
    let (socket, at) = fake::port().await;
    let mini = Arc::new(Mutex::new(State::rm_mini3(
        [0x34, 0xea, 0x34, 0x01, 0x02, 0x03],
        "Den",
    )));
    // It never learns anything.
    mini.lock().unwrap().polls = 1000;
    let task = fake::serve(socket, mini.clone());
    let dir = temp();
    let (endpoint, module) = start(&dir, &[at]);
    let (mut core, _) = begin(&endpoint).await;
    let s = core.add(at).await;
    assert_eq!(s["title"], "Added Den (RM mini 3)", "{s}");
    core.wait("inventory.changed", |p| {
        updated(p, "broadlink_34ea34010203").is_some_and(|d| d["availability"] == "online")
    })
    .await;
    let (flow, _) = core.start("learn").await;
    core.step(&flow, json!({"choice": "fan"})).await;
    let s = core.step(&flow, json!({"name": "Fan"})).await;
    assert_eq!(s["title"], "Which button?", "one Broadlink: not asked which");
    let s = core.step(&flow, json!({"label": "Speed"})).await;
    assert_eq!(s["kind"], "progress");
    let s = core.moved(&flow).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert_eq!(s["title"], "Nothing was heard");
    assert!(
        s["text"]
            .as_str()
            .unwrap()
            .starts_with("In 3 seconds the RM mini 3 “Den” heard no press."),
        "{s}"
    );
    // From the error, back to the question.
    let s = core.step(&flow, json!({})).await;
    assert_eq!(s["title"], "Which button?", "{s}");
    // Nothing was kept.
    let inv = core.ok("inventory.snapshot", json!({})).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 1);
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
