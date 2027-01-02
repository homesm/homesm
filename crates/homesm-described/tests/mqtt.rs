//! End to end over MQTT: a tiny fake broker (MQTT 3.1.1: CONNECT,
//! SUBSCRIBE with `+` and `#`, UNSUBSCRIBE, PUBLISH at QoS 0, PINGREQ,
//! retained messages; a message is sent once for each subscription it
//! matches, as Mosquitto does) that also plays a Tasmota plug: what is
//! published to `cmnd/<x>/POWER` it answers on `stat/<x>/POWER`. The broker
//! is set and the built-in Tasmota sensor and a plug description from the
//! data folder are added through the set-up flows, and MQTT topics through
//! theirs.

// Test code may unwrap and panic (clippy.toml); clippy does not see the
// helpers of an integration test as tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpSocket;
use tokio::net::tcp::OwnedReadHalf;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

const S: Duration = Duration::from_secs(5);

const PLUG: &str = r#"
format: 1
id: test.plug_mqtt
maker: Test
model: MQTT plug
protocol: mqtt
kind: plug
settings:
  topic: {type: string, title: Device topic, pattern: "^[A-Za-z0-9_-]+$"}
connection:
  mqtt: {base_topic: "stat/{topic}"}
parts:
  - id: main
    capabilities:
      - capability: onoff
        values:
          "on": {mqtt: {topic: POWER, map: [{device: "ON", value: true}, {device: "OFF", value: false}]}}
        commands:
          turn_on: {mqtt: {topic: "/cmnd/{topic}/POWER", payload: "ON"}}
          turn_off: {mqtt: {topic: "/cmnd/{topic}/POWER", payload: "OFF"}}
  - id: button
    kind: switch
    capabilities:
      - capability: button
        events:
          pressed: {mqtt: {topic: BUTTON, pointer: /Action, equals: SINGLE}}
"#;

#[derive(Default)]
struct BrokerState {
    retained: HashMap<String, Vec<u8>>,
    clients: Vec<(HashSet<String>, mpsc::UnboundedSender<Vec<u8>>)>,
    published: Vec<(String, Vec<u8>)>,
}

fn remaining(mut n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut b = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            b |= 0x80;
        }
        out.push(b);
        if n == 0 {
            return out;
        }
    }
}

fn publish_packet(topic: &str, payload: &[u8], retain: bool) -> Vec<u8> {
    let mut body = (topic.len() as u16).to_be_bytes().to_vec();
    body.extend_from_slice(topic.as_bytes());
    body.extend_from_slice(payload);
    let mut p = vec![0x30 | u8::from(retain)];
    p.extend(remaining(body.len()));
    p.extend(body);
    p
}

/// Whether a subscription's filter stands for a topic (`+` one level, `#`
/// the rest).
fn matches(filter: &str, topic: &str) -> bool {
    let (mut f, mut t) = (filter.split('/'), topic.split('/'));
    loop {
        match (f.next(), t.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Sends a message to every client subscribed to its topic: once for each
/// of its subscriptions that matches it, as Mosquitto does.
fn route(state: &mut BrokerState, topic: &str, payload: &[u8], retain: bool) {
    if retain {
        state.retained.insert(topic.to_owned(), payload.to_vec());
    }
    for (subs, tx) in &state.clients {
        let copies = subs.iter().filter(|f| matches(f, topic)).count();
        for _ in 0..copies {
            let _ = tx.send(publish_packet(topic, payload, false));
        }
    }
}

async fn read_packet(rd: &mut OwnedReadHalf) -> Option<(u8, Vec<u8>)> {
    let mut first = [0u8; 1];
    rd.read_exact(&mut first).await.ok()?;
    let (mut len, mut shift) = (0usize, 0);
    loop {
        let mut b = [0u8; 1];
        rd.read_exact(&mut b).await.ok()?;
        len |= ((b[0] & 0x7F) as usize) << shift;
        shift += 7;
        if b[0] & 0x80 == 0 {
            break;
        }
    }
    let mut body = vec![0u8; len];
    rd.read_exact(&mut body).await.ok()?;
    Some((first[0], body))
}

fn text(body: &[u8], at: &mut usize) -> String {
    let n = u16::from_be_bytes([body[*at], body[*at + 1]]) as usize;
    let s = String::from_utf8_lossy(&body[*at + 2..*at + 2 + n]).to_string();
    *at += 2 + n;
    s
}

async fn client(
    mut rd: OwnedReadHalf,
    me: usize,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    state: Arc<Mutex<BrokerState>>,
) {
    while let Some((head, body)) = read_packet(&mut rd).await {
        let mut st = state.lock().unwrap();
        match head >> 4 {
            1 => drop(tx.send(vec![0x20, 2, 0, 0])),
            3 => {
                let mut at = 0;
                let topic = text(&body, &mut at);
                if head & 0x06 != 0 {
                    at += 2;
                }
                let payload = body[at..].to_vec();
                st.published.push((topic.clone(), payload.clone()));
                route(&mut st, &topic, &payload, head & 1 == 1);
                // The plug: a command is answered with its new state.
                if let Some(rest) = topic.strip_prefix("cmnd/") {
                    route(&mut st, &format!("stat/{rest}"), &payload, false);
                }
            }
            8 => {
                let mut at = 2;
                let mut topics = Vec::new();
                while at < body.len() {
                    topics.push(text(&body, &mut at));
                    at += 1;
                }
                let mut ack = vec![0x90];
                ack.extend(remaining(2 + topics.len()));
                ack.extend_from_slice(&body[..2]);
                ack.extend(std::iter::repeat_n(0u8, topics.len()));
                let _ = tx.send(ack);
                for t in topics {
                    for (topic, p) in st.retained.iter().filter(|(topic, _)| matches(&t, topic)) {
                        let _ = tx.send(publish_packet(topic, p, true));
                    }
                    st.clients[me].0.insert(t);
                }
            }
            10 => {
                let mut at = 2;
                while at < body.len() {
                    let t = text(&body, &mut at);
                    st.clients[me].0.remove(&t);
                }
                let _ = tx.send(vec![0xB0, 2, body[0], body[1]]);
            }
            12 => drop(tx.send(vec![0xD0, 0])),
            14 => return,
            _ => {}
        }
    }
}

struct Broker {
    addr: SocketAddr,
    state: Arc<Mutex<BrokerState>>,
    task: JoinHandle<()>,
}

impl Broker {
    fn start(addr: SocketAddr, state: Arc<Mutex<BrokerState>>) -> Broker {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_reuseaddr(true).unwrap();
        socket.bind(addr).unwrap();
        let listener = socket.listen(16).unwrap();
        let addr = listener.local_addr().unwrap();
        let st = state.clone();
        let task = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            while let Ok((s, _)) = listener.accept().await {
                let (rd, mut wr) = s.into_split();
                let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
                let me = {
                    let mut g = st.lock().unwrap();
                    g.clients.push((HashSet::new(), tx.clone()));
                    g.clients.len() - 1
                };
                tasks.spawn(async move {
                    while let Some(p) = rx.recv().await {
                        if wr.write_all(&p).await.is_err() {
                            return;
                        }
                    }
                });
                tasks.spawn(client(rd, me, tx, st.clone()));
            }
        });
        Broker { addr, state, task }
    }

    fn publish(&self, topic: &str, payload: &str, retain: bool) {
        route(&mut self.state.lock().unwrap(), topic, payload.as_bytes(), retain);
    }

    /// Stops it: every connection closes, subscriptions are forgotten.
    async fn stop(self) -> (SocketAddr, Arc<Mutex<BrokerState>>) {
        self.task.abort();
        let _ = self.task.await;
        self.state.lock().unwrap().clients.clear();
        (self.addr, self.state)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_sensor_and_a_plug_over_mqtt() {
    let state = Arc::new(Mutex::new(BrokerState::default()));
    let broker = Broker::start("127.0.0.1:0".parse().unwrap(), state.clone());
    // What a Tasmota board leaves on the broker: its last will, retained.
    broker.publish("tele/kitchen/LWT", "Online", true);

    let dir = common::temp_dir("mqtt");
    common::describe(&dir, "plug.device.yaml", PLUG);
    let (module, mut core) = common::start(&dir).await;
    core.open().await;

    // No broker yet: the module says what to do first, and goes back.
    let start = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = start["flow_id"].as_str().unwrap();
    let step = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"choice": "tasmota.am2301_sensor_mqtt"}}),
        )
        .await;
    assert_eq!(step["step"]["kind"], "error");
    assert!(step["step"]["title"].as_str().unwrap().contains("broker"));
    let back = core.ok("setup.step", json!({"flow_id": flow, "input": {}})).await;
    assert_eq!(back["step"]["kind"], "choice");

    // The broker: a wrong port is explained; the right one is saved.
    let start = core.ok("setup.start", json!({"flow": "broker"})).await;
    let flow = start["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(
        start["step"]["form"]["properties"]["password"]["format"],
        "password"
    );
    // A port nobody listens on, held bound until the test ends.
    let (_closed, unused) = common::closed_port();
    let step = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"host": "127.0.0.1", "port": unused}}),
        )
        .await;
    assert_eq!(step["step"]["kind"], "error", "{step}");
    core.ok("setup.step", json!({"flow_id": flow, "input": {}})).await;
    let step = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"host": "127.0.0.1", "port": broker.addr.port()}}),
        )
        .await;
    assert_eq!(step["step"]["kind"], "done", "{step}");
    core.wait_for("the broker connected", S, |n| {
        n["method"] == "health.changed" && n["params"]["networks"][0]["state"] == "running"
    })
    .await;

    // The sensor: heard at once through its retained last will.
    let (_, step) = core
        .add("tasmota.am2301_sensor_mqtt", json!({"topic": "kitchen"}))
        .await;
    assert_eq!(step["kind"], "done", "{step}");
    let sensor = core.added(S).await;
    assert_eq!(sensor["identifiers"][0]["value"], "mqtt:tele/kitchen");
    // An MQTT device has no address of its own: Reconnect does not apply.
    assert_eq!(sensor["reconnect"], "none", "{sensor}");
    let sensor = sensor["device"].as_str().unwrap().to_owned();
    let e = core
        .call("setup.start", json!({"flow": "reconnect", "device": sensor}))
        .await
        .unwrap_err();
    assert_eq!(e["code"], 1002, "{e}");
    core.wait_for("the sensor online", S, |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(sensor)
            && n["params"]["updated"][0]["availability"] == "online"
    })
    .await;
    broker.publish(
        "tele/kitchen/SENSOR",
        r#"{"Time":"2026-11-07T22:00:00","AM2301":{"Temperature":21.53,"Humidity":40.2},"TempUnit":"C"}"#,
        false,
    );
    assert_eq!(
        core.reading(&sensor, "temperature", S).await["data"],
        json!(21.53)
    );
    assert_eq!(core.reading(&sensor, "humidity", S).await["data"], json!(40.2));

    // The plug says nothing until asked: added anyway, after the choice.
    let (flow, step) = core.add("test.plug_mqtt", json!({"topic": "plug1"})).await;
    assert_eq!(step["kind"], "choice", "{step}");
    let done = core
        .ok("setup.step", json!({"flow_id": flow, "input": {"choice": "add"}}))
        .await;
    assert_eq!(done["step"]["kind"], "done");
    // Nothing was heard from it, so it is not said to have answered.
    let text = done["step"]["text"].as_str().unwrap_or_default();
    assert_eq!(
        text,
        "The Test MQTT plug is added. Nothing was heard from it yet: its values appear when it reports. It \
         is listed with the other devices, where it can be given a name and a room.",
        "{done}"
    );
    let plug = core.added(S).await;
    assert_eq!(plug["parts"][1]["kind"], "switch");
    let plug = plug["device"].as_str().unwrap().to_owned();

    // A command: published, and confirmed by the plug's state message.
    core.command("op_on", &plug, "main", "onoff", "turn_on", json!({}))
        .await
        .unwrap();
    let o = core.outcome("op_on", S).await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(core.reading(&plug, "on", S).await["data"], json!(true));
    assert!(
        state
            .lock()
            .unwrap()
            .published
            .contains(&("cmnd/plug1/POWER".to_string(), b"ON".to_vec()))
    );

    // An event from a message.
    broker.publish("stat/plug1/BUTTON", r#"{"Action":"SINGLE"}"#, false);
    let e = core.wait_for("a press", S, |n| n["method"] == "events").await;
    assert_eq!(e["params"]["events"][0]["event"], "pressed");
    assert_eq!(e["params"]["events"][0]["part"], "button");

    // The broker goes away: every MQTT device is offline; it comes back,
    // the module reconnects and subscribes again by itself.
    let (addr, state) = broker.stop().await;
    core.wait_for("the plug offline", Duration::from_secs(10), |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(plug)
            && n["params"]["updated"][0]["availability"] == "offline"
    })
    .await;
    let broker = Broker::start(addr, state);
    core.wait_for("the sensor back", Duration::from_secs(15), |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(sensor)
            && n["params"]["updated"][0]["availability"] == "online"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    core.forget_readings();
    broker.publish("stat/plug1/POWER", "OFF", false);
    assert_eq!(core.reading(&plug, "on", S).await["data"], json!(false));

    core.shutdown(module).await;
    let _ = broker.stop().await;
    let _ = std::fs::remove_dir_all(dir);
}

/// The description editor's conversation over MQTT: the sensor's retained
/// messages read and parsed, and the plug's command published with the
/// plug's answer heard.
#[tokio::test(flavor = "current_thread")]
async fn trying_descriptions_over_mqtt() {
    let state = Arc::new(Mutex::new(BrokerState::default()));
    let broker = Broker::start("127.0.0.1:0".parse().unwrap(), state.clone());
    broker.publish("tele/hall/LWT", "Online", true);
    broker.publish(
        "tele/hall/SENSOR",
        r#"{"AM2301":{"Temperature":19.5,"Humidity":"wet"}}"#,
        true,
    );
    let dir = common::temp_dir("describe-mqtt");
    let (module, mut core) = common::start(&dir).await;
    core.open().await;

    // Without a broker, trying is refused with the way to set one.
    let (flow, form) = core.describe("tasmota.am2301_sensor_mqtt").await;
    let sensor = form["form"]["properties"]["document"]["default"]
        .as_str()
        .unwrap()
        .to_owned();
    core.step(&flow, json!({ "document": sensor })).await;
    let step = core.step(&flow, json!({"choice": "try"})).await;
    assert_eq!(step["kind"], "error");
    assert!(step["title"].as_str().unwrap().contains("broker"), "{step}");

    let start = core.ok("setup.start", json!({"flow": "broker"})).await;
    let bflow = start["flow_id"].as_str().unwrap().to_owned();
    let done = core
        .step(&bflow, json!({"host": "127.0.0.1", "port": broker.addr.port()}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    core.wait_for("the broker connected", S, |n| {
        n["method"] == "health.changed" && n["params"]["networks"][0]["state"] == "running"
    })
    .await;

    // The sensor: what the broker kept, as parsed; a value that does not fit is said.
    let (flow, _) = core.describe("tasmota.am2301_sensor_mqtt").await;
    let report = core.try_document(&flow, &sensor, json!({"topic": "hall"})).await;
    assert!(
        report["title"]
            .as_str()
            .unwrap()
            .starts_with("1 of 2 values read"),
        "{report}"
    );
    let text = report["text"].as_str().unwrap();
    assert!(text.contains("tele/hall/LWT after"), "{text}");
    for want in [
        "Availability | ok | online | Online | tele/hall/LWT | time",
        "temperature (main, temperature_measurement) | ok | 19.5 celsius | 19.5 | tele/hall/SENSOR at /AM2301/Temperature | time",
        "humidity (main, humidity_measurement) | failed: Does not fit: \"wet\" is not a number",
    ] {
        assert!(
            common::has_row(&report, want),
            "{want}: {:#?}",
            common::rows(&report)
        );
    }

    // The plug: silent until asked; a command, and its answer heard.
    let (flow, _) = core.describe("new").await;
    let report = core.try_document(&flow, PLUG, json!({"topic": "plug2"})).await;
    let text = report["text"].as_str().unwrap();
    assert!(text.contains("Nothing was heard"), "{text}");
    assert!(
        common::has_row(
            &report,
            "on (main, onoff) | warning: Nothing heard | - | - | stat/plug2/POWER | -"
        ),
        "{:#?}",
        common::rows(&report)
    );
    let turn_on = report["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == "Send turn_on (main, onoff)")
        .unwrap()["id"]
        .clone();
    let sent = core.step(&flow, json!({ "choice": turn_on })).await;
    let text = sent["text"].as_str().unwrap();
    assert!(
        text.contains("Published ON to cmnd/plug2/POWER; MQTT gives no answer of its own."),
        "{text}"
    );
    assert!(text.contains("stat/plug2/POWER after"), "{text}");
    assert!(
        common::has_row(
            &sent,
            "on (main, onoff) | ok | true | \"ON\" | stat/plug2/POWER | time"
        ),
        "{:#?}",
        common::rows(&sent)
    );
    // Nothing was added, and nothing reached the core.
    let inventory = core.ok("inventory.snapshot", json!({})).await;
    assert_eq!(inventory["devices"], json!([]));

    core.shutdown(module).await;
    let _ = broker.stop().await;
    let _ = std::fs::remove_dir_all(dir);
}

/// The next event of `device`, from the `events` notifications.
async fn event_of(core: &mut common::Core, device: &str) -> serde_json::Value {
    let n = core
        .wait_for("an event", S, |n| {
            n["method"] == "events" && n["params"]["events"][0]["device"] == device
        })
        .await;
    n["params"]["events"][0].clone()
}

/// Waits until every second in which a topic's values wait has ended, and
/// forgets what was read meanwhile.
async fn quiet(core: &mut common::Core) {
    tokio::time::sleep(Duration::from_millis(2200)).await;
    while core.next_note(Duration::from_millis(300)).await.is_some() {}
    core.forget_readings();
}

/// Runs "Add an MQTT topic" with these answers; the last step.
async fn add_topic(core: &mut common::Core, input: serde_json::Value) -> serde_json::Value {
    let start = core.ok("setup.start", json!({"flow": "topic"})).await;
    assert_eq!(start["step"]["kind"], "form", "{start}");
    let flow = start["flow_id"].as_str().unwrap().to_owned();
    core.step(&flow, input).await
}

/// MQTT topics added by hand: the retained message read without an event,
/// live messages as text, number and event, a publish confirmed by its own
/// message coming back, a topic with wildcards that only listens, copies
/// from overlapping subscriptions dropped, the rate limit, and the topics
/// kept across a restart.
#[tokio::test(flavor = "current_thread")]
async fn mqtt_topics() {
    let state = Arc::new(Mutex::new(BrokerState::default()));
    let broker = Broker::start("127.0.0.1:0".parse().unwrap(), state.clone());
    broker.publish("garage/door", "closed", true);
    broker.publish("home/kitchen/temp", "21.5", true);
    let dir = common::temp_dir("topics");
    let (module, mut core) = common::start(&dir).await;
    core.open().await;

    // Without a broker the conversation says what to do first.
    let start = core.ok("setup.start", json!({"flow": "topic"})).await;
    assert_eq!(start["step"]["kind"], "error");
    assert!(start["step"]["title"].as_str().unwrap().contains("broker"));
    let start = core.ok("setup.start", json!({"flow": "broker"})).await;
    let flow = start["flow_id"].as_str().unwrap().to_owned();
    let done = core
        .step(&flow, json!({"host": "127.0.0.1", "port": broker.addr.port()}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    core.wait_for("the broker connected", S, |n| {
        n["method"] == "health.changed" && n["params"]["networks"][0]["state"] == "running"
    })
    .await;

    // A topic that asks for everything is explained, and the form comes back as entered.
    let start = core.ok("setup.start", json!({"flow": "topic"})).await;
    let flow = start["flow_id"].as_str().unwrap().to_owned();
    let error = core.step(&flow, json!({"listen": "#", "retain": true})).await;
    assert_eq!(error["kind"], "error");
    assert!(error["text"].as_str().unwrap().contains("first level"), "{error}");
    let form = core.step(&flow, json!({})).await;
    assert_eq!(form["form"]["properties"]["listen"]["default"], "#");
    assert_eq!(form["form"]["properties"]["retain"]["default"], true);

    // A topic to listen and publish to: what the broker kept is its text,
    // and no event.
    let done = core.step(&flow, json!({"listen": "garage/door"})).await;
    assert_eq!(done["kind"], "done", "{done}");
    let garage = core.added(S).await;
    assert_eq!(garage["kind"], "message_topic");
    assert_eq!(garage["suggested_name"], "garage/door");
    assert!(garage.get("description").is_none(), "{garage}");
    let cap = &garage["parts"][0]["capabilities"][0];
    assert_eq!(cap["capability"], "message_topic");
    assert_eq!(cap["features"], json!(["publish"]));
    assert_eq!(cap["limits"]["text"]["max"], json!(1000.0));
    let garage = garage["device"].as_str().unwrap().to_owned();
    assert_eq!(core.reading(&garage, "text", S).await["data"], "closed");
    let again = add_topic(&mut core, json!({"listen": "garage/door"})).await;
    assert_eq!(again["kind"], "error");
    assert!(
        again["text"].as_str().unwrap().contains("already added"),
        "{again}"
    );

    // A message: its text, and the event with its text and topic.
    broker.publish("garage/door", " open\n", false);
    let e = event_of(&mut core, &garage).await;
    assert_eq!(e["event"], "received", "the retained message was no event: {e}");
    assert_eq!(e["data"], json!({"text": "open", "topic": "garage/door"}));
    assert_eq!(core.reading(&garage, "text", S).await["data"], "open");

    // Publish: sent to the same topic, and confirmed when it comes back,
    // which is no event either.
    core.command(
        "op_close",
        &garage,
        "main",
        "message_topic",
        "publish",
        json!({"text": "close"}),
    )
    .await
    .unwrap();
    let o = core.outcome("op_close", S).await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert!(
        state
            .lock()
            .unwrap()
            .published
            .contains(&("garage/door".to_string(), b"close".to_vec()))
    );
    broker.publish("garage/door", "closing", false);
    assert_eq!(event_of(&mut core, &garage).await["data"]["text"], "closing");
    let long = core
        .command(
            "op_long",
            &garage,
            "main",
            "message_topic",
            "publish",
            json!({"text": "x".repeat(1001)}),
        )
        .await
        .unwrap_err();
    assert_eq!(long["code"], 1003);

    // A topic with + only listens; a number in a message is its number.
    let done = add_topic(&mut core, json!({"listen": "home/+/temp"})).await;
    assert_eq!(done["kind"], "done", "{done}");
    let temps = core.added(S).await;
    assert!(
        temps["parts"][0]["capabilities"][0].get("features").is_none(),
        "{temps}"
    );
    let temps = temps["device"].as_str().unwrap().to_owned();
    assert_eq!(core.reading(&temps, "number", S).await["data"], json!(21.5));
    let refused = core
        .command(
            "op_pub",
            &temps,
            "main",
            "message_topic",
            "publish",
            json!({"text": "x"}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused["code"], 1002);

    // Overlapping topics: the broker sends a message once for each
    // subscription, and each topic hears it once.
    let done = add_topic(&mut core, json!({"listen": "home/#"})).await;
    assert_eq!(done["kind"], "done", "{done}");
    let home = core.added(S).await["device"].as_str().unwrap().to_owned();
    // What the new subscription brought (the kept 21.5, to both) is read
    // first, and the seconds in which values wait end.
    quiet(&mut core).await;
    broker.publish("home/hall/temp", "19", false);
    broker.publish("home/hall/temp", "n/a", false);
    let mut heard: Vec<(String, serde_json::Value)> = Vec::new();
    while let Some(n) = core.next_note(Duration::from_millis(500)).await {
        for e in n["params"]["events"].as_array().into_iter().flatten() {
            heard.push((e["device"].as_str().unwrap().to_owned(), e["data"].clone()));
        }
    }
    for device in [&temps, &home] {
        let texts: Vec<&serde_json::Value> = heard
            .iter()
            .filter(|(d, _)| d == device)
            .map(|(_, data)| &data["text"])
            .collect();
        assert_eq!(texts, [&json!("19"), &json!("n/a")], "{heard:?}");
    }
    assert!(heard.iter().all(|(_, d)| d["topic"] == "home/hall/temp"));
    assert_eq!(core.reading(&temps, "number", S).await["data"], json!(19.0));
    assert_eq!(core.reading(&temps, "number", S).await["data"], json!(null));

    // Values go out at most once a second: the first message at once, the
    // latest of the second when it ends; every message is an event.
    quiet(&mut core).await;
    for i in 0..5 {
        broker.publish("garage/door", &format!("t{i}"), false);
    }
    assert_eq!(core.reading(&garage, "text", S).await["data"], "t0");
    let first = tokio::time::Instant::now();
    assert_eq!(core.reading(&garage, "text", S).await["data"], "t4");
    let waited = first.elapsed();
    assert!(waited >= Duration::from_millis(500), "{waited:?}");
    let mut texts = Vec::new();
    while let Some(n) = core.next_note(Duration::from_millis(300)).await {
        for e in n["params"]["events"].as_array().into_iter().flatten() {
            if e["device"] == json!(garage) {
                texts.push(e["data"]["text"].as_str().unwrap().to_owned());
            }
        }
    }
    assert_eq!(texts, ["t0", "t1", "t2", "t3", "t4"]);

    // Faster than the limit: the messages over it are dropped and counted.
    tokio::time::sleep(Duration::from_millis(500)).await;
    for i in 0..40 {
        broker.publish("garage/door", &format!("m{i}"), false);
    }
    let dropped = core.reading(&garage, "dropped", Duration::from_secs(5)).await;
    let n = dropped["data"].as_f64().unwrap();
    assert!((25.0..=30.0).contains(&n), "10 at once are taken: {dropped}");

    // The topics are kept.
    core.shutdown(module).await;
    let (module, mut core) = common::start(&dir).await;
    let inventory = core.open().await;
    let mut names: Vec<&str> = inventory["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["suggested_name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["garage/door", "home/#", "home/+/temp"]);

    core.shutdown(module).await;
    let _ = broker.stop().await;
    let _ = std::fs::remove_dir_all(dir);
}

/// HomeSM's own broker: offered when the core names its socket, reached on
/// it without a password, and the way a topic's messages come.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn homesms_own_broker_is_offered_and_used_on_its_socket() {
    use homesm_mqtt::client::{self, Address, Event, Options};
    use homesm_mqttsm::{Broker, Limits, Rules, Settings};

    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = common::temp_dir("home-broker");
            std::fs::create_dir_all(&dir).unwrap();
            let sock = dir.join("mqttsm.sock");
            let b = Broker::bind(Settings {
                listen: vec!["127.0.0.1:0".parse().unwrap()],
                unix: Some(sock.clone()),
                data: None,
                limits: Limits::default(),
                rules: Rules::default(),
                accounts: Vec::new(),
            })
            .await
            .unwrap();
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let broker = tokio::task::spawn_local(b.run(async {
                let _ = stopped.await;
            }));
            let (module, mut core) =
                common::start_with(&dir, vec!["--mqtt".into(), sock.display().to_string()]).await;
            core.open().await;

            let start = core.ok("setup.start", json!({"flow": "broker"})).await;
            assert_eq!(start["step"]["kind"], "choice", "{start}");
            let ids: Vec<&str> = start["step"]["choices"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, ["home", "other"]);
            let flow = start["flow_id"].as_str().unwrap().to_owned();
            let done = core.step(&flow, json!({"choice": "home"})).await;
            assert_eq!(done["kind"], "done", "{done}");
            core.wait_for("HomeSM's broker connected", S, |n| {
                n["method"] == "health.changed" && n["params"]["networks"][0]["state"] == "running"
            })
            .await;

            let added = add_topic(&mut core, json!({"listen": "garage/door"})).await;
            assert_eq!(added["kind"], "done", "{added}");
            let garage = core.added(S).await["device"].as_str().unwrap().to_owned();
            let (c, mut ev) = client::start(Options::new("publisher", Address::Unix(sock.clone())), 8);
            assert_eq!(
                tokio::time::timeout(S, ev.recv()).await.unwrap(),
                Some(Event::Connected)
            );
            c.try_publish("garage/door".into(), b"open".to_vec(), false)
                .unwrap();
            assert_eq!(core.reading(&garage, "text", S).await["data"], "open");

            drop(c);
            core.shutdown(module).await;
            let _ = stop.send(());
            let _ = broker.await;
            let _ = std::fs::remove_dir_all(&dir);
        })
        .await;
}
