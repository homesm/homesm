//! The MQTT devices module end to end: this test is the core (a WebSocket
//! client on the module's endpoint) and a Zigbee2MQTT bridge (HomeSM's own
//! MQTT client on HomeSM's own broker, mqttsm, on a socket), which answers
//! `/set` and `/get` as the bridge does.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_mqtt::client::{self, Address, Event, Options};
use homesm_mqttsm::{Broker, Limits, Rules, Settings};
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::task::{JoinHandle, LocalSet};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const PLUG: &str = "zigbee_00158d0001a2b3c4";
const SENSOR: &str = "zigbee_00158d0002b3c4d5";
const REMOTE: &str = "zigbee_00158d0003c4d5e6";

fn devices(plug_name: &str) -> Value {
    json!([
        {"ieee_address": "0x00124b0012345678", "type": "Coordinator", "friendly_name": "Coordinator", "supported": true},
        {"ieee_address": "0x00158d0001a2b3c4", "type": "Router", "friendly_name": plug_name, "supported": true,
         "interview_completed": true, "power_source": "Mains (single phase)", "model_id": "lumi.plug",
         "definition": {"model": "ZNCZ02LM", "vendor": "Aqara", "description": "Smart plug", "exposes": [
            {"type": "switch", "features": [{"type": "binary", "name": "state", "property": "state", "access": 7,
              "value_on": "ON", "value_off": "OFF", "value_toggle": "TOGGLE"}]},
            {"type": "numeric", "name": "power", "property": "power", "access": 5, "unit": "W"},
            {"type": "numeric", "name": "energy", "property": "energy", "access": 1, "unit": "kWh"},
            {"type": "binary", "name": "led_disabled_night", "property": "led_disabled_night", "access": 7,
              "value_on": true, "value_off": false}]}},
        {"ieee_address": "0x00158d0002b3c4d5", "type": "EndDevice", "friendly_name": "Hall sensor", "supported": true,
         "interview_completed": true, "definition": {"model": "WSDCGQ11LM", "vendor": "Aqara",
         "description": "Temperature and humidity sensor", "exposes": [
            {"type": "numeric", "name": "battery", "property": "battery", "access": 1, "unit": "%"},
            {"type": "numeric", "name": "temperature", "property": "temperature", "access": 1, "unit": "°C"},
            {"type": "numeric", "name": "humidity", "property": "humidity", "access": 1, "unit": "%"},
            {"type": "numeric", "name": "linkquality", "property": "linkquality", "access": 1, "unit": "lqi"}]}},
        {"ieee_address": "0x00158d0003c4d5e6", "type": "EndDevice", "friendly_name": "Remote", "supported": true,
         "interview_completed": true, "definition": {"model": "WXKG01LM", "vendor": "Aqara",
         "description": "Wireless mini switch", "exposes": [
            {"type": "enum", "name": "action", "property": "action", "access": 1,
              "values": ["single", "double", "hold", "release"]}]}}
    ])
}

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

    async fn moved(&mut self, flow: &Value) -> Value {
        let upd = self.wait("setup.updated", |p| p["flow_id"] == *flow).await;
        upd["step"].clone()
    }

    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }
}

fn reading<'a>(params: &'a Value, device: &str, capability: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .rfind(|r| r["device"] == device && r["capability"] == capability && r["value"] == value)
}

fn command(op: &str, command: &str) -> Value {
    json!({
        "op": op, "device": PLUG, "part": "main", "capability": "onoff", "command": command,
        "args": {}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
    })
}

fn start(dir: &Path, sock: &Path) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "mqtt");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec!["--mqtt".into(), sock.to_string_lossy().into_owned()],
    };
    (endpoint, tokio::spawn(homesm_mqttdev::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "mqtt");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

/// A Zigbee2MQTT bridge as far as the module sees it: its retained topics,
/// and a plug that answers `/set` and `/get` with its state.
async fn bridge(sock: PathBuf) -> (client::Client, JoinHandle<()>) {
    let (c, mut ev) = client::start(Options::new("zigbee2mqtt", Address::Unix(sock)), 64);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), ev.recv())
            .await
            .unwrap(),
        Some(Event::Connected)
    );
    let r = |t: &str, v: Value| c.try_publish(t.into(), v.to_string().into_bytes(), true).unwrap();
    r("zigbee2mqtt/bridge/state", json!({"state": "online"}));
    r("zigbee2mqtt/bridge/info", json!({"version": "2.6.1"}));
    r("zigbee2mqtt/bridge/devices", devices("Kitchen plug"));
    c.try_subscribe_many(vec!["zigbee2mqtt/+/set".into(), "zigbee2mqtt/+/get".into()])
        .unwrap();
    let answer = c.clone();
    let task = tokio::task::spawn_local(async move {
        let mut on = false;
        while let Some(e) = ev.recv().await {
            let Event::Message(m) = e else { continue };
            let Some(name) = m
                .topic
                .strip_prefix("zigbee2mqtt/")
                .and_then(|t| t.rsplit_once('/'))
                .map(|(n, _)| n.to_owned())
            else {
                continue;
            };
            if !name.ends_with("plug") && !name.ends_with("socket") {
                continue;
            }
            let body: Value = serde_json::from_slice(&m.payload).unwrap_or(Value::Null);
            match body["state"].as_str() {
                Some("ON") => on = true,
                Some("OFF") => on = false,
                Some("TOGGLE") => on = !on,
                _ => {}
            }
            let state = json!({"state": if on { "ON" } else { "OFF" }, "power": if on { 12.5 } else { 0.0 },
                "energy": 1.25, "led_disabled_night": false, "linkquality": 80});
            let _ = answer.try_publish(
                format!("zigbee2mqtt/{name}"),
                state.to_string().into_bytes(),
                false,
            );
        }
    });
    (c, task)
}

#[tokio::test(flavor = "current_thread")]
async fn a_zigbee2mqtt_bridge_s_devices_are_added_read_and_commanded() {
    LocalSet::new()
        .run_until(async {
            let dir = std::env::temp_dir().join(format!("homesm-mqttdev-e2e-{}", homesm_base::ids::random(8)));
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
            let broker_task = tokio::task::spawn_local(b.run(async {
                let _ = stopped.await;
            }));
            let (z2m, z2m_task) = bridge(sock.clone()).await;
            let (endpoint, module) = start(&dir, &sock);
            let (mut core, inv) = begin(&endpoint).await;
            assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

            // ------------------------------------------ before a broker is set
            let s = core.ok("setup.start", json!({"flow": "add"})).await;
            assert_eq!(s["step"]["kind"], "error", "{s}");

            // ------------------------------------------ HomeSM's broker
            let s = core.ok("setup.start", json!({"flow": "broker"})).await;
            let flow = s["flow_id"].clone();
            assert_eq!(s["step"]["kind"], "choice", "{s}");
            core.step(&flow, json!({"choice": "home"})).await;
            let s = core.moved(&flow).await;
            assert_eq!(s["kind"], "done", "{s}");
            let mut listed = Value::Null;
            for _ in 0..100 {
                let s = core.ok("setup.start", json!({"flow": "add"})).await;
                if s["step"]["choices"].as_array().is_some_and(|c| c.len() == 4) {
                    listed = s;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let choices = listed["step"]["choices"].as_array().expect("the bridge's devices listed");
            let titles: Vec<&str> = choices.iter().map(|c| c["title"].as_str().unwrap()).collect();
            assert!(titles.contains(&"Kitchen plug") && titles.contains(&"Hall sensor") && titles.contains(&"Remote"), "{titles:?}");
            assert!(!titles.contains(&"Coordinator"));
            assert_eq!(choices[3]["id"], "bridge:zigbee2mqtt");
            let health = core.ok("health", json!({})).await;
            assert!(health["detail"].as_str().unwrap().contains("Zigbee2MQTT 2.6.1"), "{health}");

            // ------------------------------------------ all of the bridge's
            let s = core.step(&listed["flow_id"], json!({"choice": "bridge:zigbee2mqtt"})).await;
            assert_eq!(s["kind"], "done", "{s}");
            assert_eq!(s["title"], "Added 3 devices");
            assert!(s["text"].as_str().unwrap().contains("led disabled night") || s["text"].as_str().unwrap().contains("led_disabled_night"), "{s}");
            core.wait("inventory.changed", |p| p["added"].as_array().is_some_and(|a| a.iter().any(|d| d["device"] == PLUG)))
                .await;
            let inv = core.ok("inventory.snapshot", json!({})).await;
            let plug = inv["devices"].as_array().unwrap().iter().find(|d| d["device"] == PLUG).unwrap().clone();
            assert_eq!(plug["kind"], "plug", "{plug}");
            assert_eq!(plug["maker"], "Aqara");
            assert_eq!(plug["model_id"], "ZNCZ02LM");
            assert_eq!(plug["suggested_name"], "Kitchen plug");
            assert_eq!(plug["identifiers"][0], json!({"scheme": "zigbee_ieee", "value": "00:15:8d:00:01:a2:b3:c4"}));
            let caps: Vec<&str> = plug["parts"][0]["capabilities"].as_array().unwrap().iter().map(|c| c["capability"].as_str().unwrap()).collect();
            assert_eq!(caps, ["onoff", "power_measurement", "energy_meter"], "{plug}");

            // ------------------------------------------ asked for its state
            core.wait("values.changed", |p| {
                reading(p, PLUG, "energy_meter", "imported").is_some_and(|r| r["data"] == 1250.0)
            })
            .await;

            // ------------------------------------------ a command, confirmed
            core.ok("command", command("op_on", "turn_on")).await;
            let op = core.wait("operation.updated", |p| p["op"] == "op_on").await;
            assert_eq!(op["state"], "confirmed", "{op}");
            assert_eq!(op["evidence"], "The device reported on.");
            core.wait("values.changed", |p| reading(p, PLUG, "power_measurement", "power").is_some_and(|r| r["data"] == 12.5))
                .await;
            // A toggle goes as off, the state being on.
            core.ok("command", command("op_tg", "toggle")).await;
            let op = core.wait("operation.updated", |p| p["op"] == "op_tg").await;
            assert_eq!(op["state"], "confirmed", "{op}");
            let e = core
                .call("command", json!({"op": "op_x", "device": PLUG, "part": "main", "capability": "level",
                    "command": "set_level", "args": {"level": 3}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}}))
                .await
                .unwrap_err();
            assert_eq!(e.code, 1002);

            // ------------------------------------------ a sensor and a remote
            let p = |t: &str, v: Value| z2m.try_publish(t.into(), v.to_string().into_bytes(), false).unwrap();
            p("zigbee2mqtt/Hall sensor", json!({"temperature": 21.4, "humidity": 48.2, "battery": 90, "linkquality": 120}));
            core.wait("values.changed", |p| {
                reading(p, SENSOR, "temperature_measurement", "temperature").is_some_and(|r| r["data"] == 21.4)
            })
            .await;
            p("zigbee2mqtt/Remote", json!({"action": "double", "battery": 100}));
            let ev = core
                .wait("events", |p| p["events"].as_array().is_some_and(|e| e.iter().any(|x| x["device"] == REMOTE)))
                .await;
            let e = ev["events"].as_array().unwrap().iter().find(|x| x["device"] == REMOTE).unwrap().clone();
            assert_eq!((e["part"].as_str(), e["event"].as_str()), (Some("button"), Some("multi_pressed")), "{e}");
            assert_eq!(e["data"]["count"], 2.0);

            // ------------------------------------------ its own availability
            p("zigbee2mqtt/Hall sensor/availability", json!({"state": "offline"}));
            core.wait("inventory.changed", |p| {
                p["updated"].as_array().is_some_and(|u| u.iter().any(|d| d["device"] == SENSOR && d["availability"] == "offline"))
            })
            .await;

            // ------------------------------------------ renamed at the bridge
            z2m.try_publish("zigbee2mqtt/bridge/devices".into(), devices("Kitchen socket").to_string().into_bytes(), true)
                .unwrap();
            let mut followed = false;
            for _ in 0..60 {
                p("zigbee2mqtt/Kitchen socket", json!({"state": "ON", "power": 33.0}));
                if tokio::time::timeout(Duration::from_millis(300), core.wait("values.changed", |p| {
                    reading(p, PLUG, "power_measurement", "power").is_some_and(|r| r["data"] == 33.0)
                }))
                .await
                .is_ok()
                {
                    followed = true;
                    break;
                }
            }
            assert!(followed, "the plug is followed under its new name");
            let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
            assert!(text.contains("Kitchen socket"), "{text}");

            // ------------------------------------------ the bridge goes offline
            z2m.try_publish("zigbee2mqtt/bridge/state".into(), json!({"state": "offline"}).to_string().into_bytes(), true)
                .unwrap();
            core.wait("inventory.changed", |p| {
                p["updated"].as_array().is_some_and(|u| u.iter().any(|d| d["device"] == PLUG && d["availability"] == "offline"))
            })
            .await;
            core.ok("command", command("op_off", "turn_off")).await;
            let op = core.wait("operation.updated", |p| p["op"] == "op_off").await;
            assert_eq!(op["state"], "failed", "{op}");
            let health = core.ok("health", json!({})).await;
            assert_eq!(health["state"], "degraded", "{health}");

            // ------------------------------------------ removed; a restart
            core.ok("device.remove", json!({"device": REMOTE})).await;
            core.wait("inventory.changed", |p| p["removed"][0] == REMOTE).await;
            core.ok("shutdown", json!({})).await;
            tokio::time::timeout(Duration::from_secs(10), module).await.unwrap().unwrap().unwrap();
            let (endpoint, module) = start(&dir, &sock);
            let (mut core, inv) = begin(&endpoint).await;
            assert_eq!(inv["devices"].as_array().unwrap().len(), 2, "kept with its plan");
            core.ok("shutdown", json!({})).await;
            tokio::time::timeout(Duration::from_secs(10), module).await.unwrap().unwrap().unwrap();

            drop(z2m);
            z2m_task.abort();
            let _ = stop.send(());
            let _ = broker_task.await;
            let _ = std::fs::remove_dir_all(&dir);
        })
        .await;
}

// ------------------------------------------------ Home Assistant's format

const HA_PLUG: &str = "mqtt_plug9";
const HA_SENSOR: &str = "mqtt_a4c1380b2c3d";

/// Devices that announce themselves in Home Assistant's format: a plug with
/// one config for the device (a switch and a power sensor on one state
/// topic, ESPHome's way), a Bluetooth sensor of OpenMQTTGateway's with a
/// template the engine runs, and a Zigbee2MQTT device's config, which is
/// read from the bridge's own list and so not offered here.
fn announce(c: &client::Client) {
    let r = |t: &str, v: Value| c.try_publish(t.into(), v.to_string().into_bytes(), true).unwrap();
    r(
        "homeassistant/device/plug9/config",
        json!({"dev": {"ids": "plug9", "name": "Desk plug", "mf": "Athom", "mdl": "PG01"},
            "o": {"name": "ESPHome", "sw": "2026.10.1"}, "~": "plug9", "stat_t": "~/state", "avty_t": "~/status",
            "cmps": {
                "sw": {"p": "switch", "cmd_t": "~/set", "val_tpl": "{{ value_json.POWER }}", "uniq_id": "p9sw"},
                "pw": {"p": "sensor", "dev_cla": "power", "unit_of_meas": "W", "val_tpl": "{{ value_json.Power }}", "uniq_id": "p9pw"},
                "fw": {"p": "update", "name": "Firmware", "stat_t": "~/fw", "uniq_id": "p9fw"}}}),
    );
    r(
        "homeassistant/sensor/A4C1380B2C3D/tempc/config",
        json!({"name": "Temperature", "stat_t": "home/OMG/BTtoMQTT/A4C1380B2C3D", "dev_cla": "temperature",
            "unit_of_meas": "°C", "val_tpl": "{% if value_json.tempc is defined %}{{ value_json.tempc | round(1) }}{% endif %}",
            "uniq_id": "A4C1380B2C3D-tempc", "dev": {"ids": ["A4C1380B2C3D"], "name": "Bedroom", "mf": "Xiaomi", "mdl": "LYWSD03MMC"},
            "o": {"name": "OpenMQTTGateway", "sw": "1.8.1"}}),
    );
    r(
        "homeassistant/sensor/0x00158d0002b3c4d5/temperature/config",
        json!({"stat_t": "zigbee2mqtt/Hall sensor", "dev_cla": "temperature", "unit_of_meas": "°C",
            "val_tpl": "{{ value_json.temperature }}", "dev": {"ids": ["zigbee2mqtt_0x00158d0002b3c4d5"]},
            "o": {"name": "Zigbee2MQTT"}}),
    );
}

#[tokio::test(flavor = "current_thread")]
async fn devices_announced_in_home_assistant_s_format_are_added_read_and_commanded() {
    LocalSet::new()
        .run_until(async {
            let dir = std::env::temp_dir().join(format!("homesm-mqttdev-ha-{}", homesm_base::ids::random(8)));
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
            let broker_task = tokio::task::spawn_local(b.run(async {
                let _ = stopped.await;
            }));
            let (c, mut ev) = client::start(Options::new("devices", Address::Unix(sock.clone())), 64);
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), ev.recv()).await.unwrap(),
                Some(Event::Connected)
            );
            announce(&c);
            c.try_subscribe_many(vec!["plug9/set".into()]).unwrap();
            // The plug answers its command with its state, as ESPHome does.
            let answer = c.clone();
            let plug_task = tokio::task::spawn_local(async move {
                while let Some(e) = ev.recv().await {
                    let Event::Message(m) = e else { continue };
                    if m.topic == "plug9/set" {
                        let on = m.payload == b"ON";
                        let state = json!({"POWER": if on { "ON" } else { "OFF" }, "Power": if on { 7.5 } else { 0.0 }});
                        let _ = answer.try_publish("plug9/state".into(), state.to_string().into_bytes(), true);
                    }
                }
            });
            let (endpoint, module) = start(&dir, &sock);
            let (mut core, _) = begin(&endpoint).await;
            let s = core.ok("setup.start", json!({"flow": "broker"})).await;
            let flow = s["flow_id"].clone();
            core.step(&flow, json!({"choice": "home"})).await;
            assert_eq!(core.moved(&flow).await["kind"], "done");

            // ------------------------------------------ offered, without Zigbee2MQTT's
            let mut listed = Value::Null;
            for _ in 0..100 {
                let s = core.ok("setup.start", json!({"flow": "add"})).await;
                if s["step"]["choices"].as_array().is_some_and(|c| c.len() == 3) {
                    listed = s;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let choices = listed["step"]["choices"].as_array().expect("the announced devices listed").clone();
            let ids: Vec<&str> = choices.iter().map(|c| c["id"].as_str().unwrap()).collect();
            assert_eq!(ids, [HA_SENSOR, HA_PLUG, "announced:all"], "{choices:?}");
            let plug_entry = choices.iter().find(|c| c["id"] == HA_PLUG).unwrap();
            assert_eq!(plug_entry["title"], "Desk plug");
            assert!(plug_entry["text"].as_str().unwrap().contains("ESPHome 2026.10.1"), "{plug_entry}");
            assert!(plug_entry["text"].as_str().unwrap().ends_with("HomeSM will publish to plug9/set."), "{plug_entry}");
            let sensor_entry = choices.iter().find(|c| c["id"] == HA_SENSOR).unwrap();
            assert!(sensor_entry["text"].as_str().unwrap().ends_with("HomeSM publishes nothing for it."), "{sensor_entry}");
            let s = core.step(&listed["flow_id"], json!({"choice": "announced:all"})).await;
            assert_eq!(s["title"], "Added 2 devices", "{s}");
            assert!(s["text"].as_str().unwrap().contains("Firmware (update)"), "the update named: {s}");
            let inv = core.ok("inventory.snapshot", json!({})).await;
            let plug = inv["devices"].as_array().unwrap().iter().find(|d| d["device"] == HA_PLUG).unwrap().clone();
            assert_eq!(plug["kind"], "switch", "{plug}");
            assert_eq!(plug["maker"], "Athom");
            assert_eq!(plug["identifiers"][0], json!({"scheme": "vendor", "value": "mqtt:plug9"}));

            // ------------------------------------------ read through templates
            // Retained, as such devices keep their state: heard however soon
            // after the adding the module subscribes.
            let p = |t: &str, v: Value| c.try_publish(t.into(), v.to_string().into_bytes(), true).unwrap();
            p("plug9/state", json!({"POWER": "OFF", "Power": 0.0}));
            core.wait("values.changed", |v| reading(v, HA_PLUG, "onoff", "on").is_some_and(|r| r["data"] == false)).await;
            p("home/OMG/BTtoMQTT/A4C1380B2C3D", json!({"tempc": 21.37, "hum": 51}));
            core.wait("values.changed", |v| {
                reading(v, HA_SENSOR, "temperature_measurement", "temperature").is_some_and(|r| r["data"] == 21.4)
            })
            .await;

            // ------------------------------------------ a command, confirmed
            core.ok("command", json!({"op": "op_ha", "device": HA_PLUG, "part": "main", "capability": "onoff",
                "command": "turn_on", "args": {}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}}))
                .await;
            let op = core.wait("operation.updated", |v| v["op"] == "op_ha").await;
            assert_eq!(op["state"], "confirmed", "{op}");
            core.wait("values.changed", |v| reading(v, HA_PLUG, "power_measurement", "power").is_some_and(|r| r["data"] == 7.5))
                .await;

            // ------------------------------------------ its availability topic
            c.try_publish("plug9/status".into(), b"offline".to_vec(), true).unwrap();
            core.wait("inventory.changed", |v| {
                v["updated"].as_array().is_some_and(|u| u.iter().any(|d| d["device"] == HA_PLUG && d["availability"] == "offline"))
            })
            .await;

            core.ok("shutdown", json!({})).await;
            tokio::time::timeout(Duration::from_secs(10), module).await.unwrap().unwrap().unwrap();
            drop(c);
            plug_task.abort();
            let _ = stop.send(());
            let _ = broker_task.await;
            let _ = std::fs::remove_dir_all(&dir);
        })
        .await;
}

// ------------------------------------------- a program of one's own

/// The guide's program, `contracts/examples/programs/greenhouse.py`.
const GREENHOUSE: &str = include_str!("../../../contracts/examples/programs/greenhouse.py");
const GH: &str = "mqtt_greenhouse";
/// The guide, which shows the program as it is.
const GUIDE: &str = include_str!("../../../docs/adding-your-own.md");

#[test]
fn the_guide_shows_the_program_as_it_is() {
    assert!(
        GUIDE.contains(&format!("```python\n{GREENHOUSE}```\n")),
        "docs/adding-your-own.md shows contracts/examples/programs/greenhouse.py as it is"
    );
}

/// The lines the guide's table says greenhouse.py prints for HomeSM's
/// commands, in the table's order; the program prints them with
/// `print("command:", message.topic, value)`.
fn guide_s_printed_lines() -> Vec<String> {
    assert!(
        GREENHOUSE.contains("    print(\"command:\", message.topic, value)"),
        "greenhouse.py prints each command it receives"
    );
    GUIDE
        .lines()
        .filter(|l| l.starts_with("| ") && l.ends_with("` |"))
        .filter_map(|l| {
            let cell = l.trim_end_matches(" |").rsplit(" | ").next()?;
            cell.strip_prefix("`command: ")?
                .strip_suffix('`')
                .map(|c| format!("command: {c}"))
        })
        .collect()
}

/// The program's announcement and its states, read from the program itself
/// (its `CONFIG` and `STATE` are written as JSON writes them).
fn greenhouse() -> (Value, Vec<(String, String)>) {
    let at = GREENHOUSE.find("CONFIG = {").expect("CONFIG in greenhouse.py") + "CONFIG = ".len();
    let end = at + GREENHOUSE[at..].find("\n}\n").expect("the end of CONFIG") + 2;
    let config: Value = serde_json::from_str(&GREENHOUSE[at..end]).expect("CONFIG as JSON");
    let line = GREENHOUSE
        .lines()
        .find(|l| l.starts_with("STATE = "))
        .expect("STATE in greenhouse.py");
    let state: serde_json::Map<String, Value> =
        serde_json::from_str(&line["STATE = ".len()..]).expect("STATE as JSON");
    let state = state
        .into_iter()
        .map(|(k, v)| (k, v.as_str().unwrap().to_owned()))
        .collect();
    (config, state)
}

fn gh_command(op: &str, part: &str, capability: &str, command: &str, args: Value) -> Value {
    dev_command(GH, op, part, capability, command, args)
}

fn dev_command(device: &str, op: &str, part: &str, capability: &str, command: &str, args: Value) -> Value {
    json!({"op": op, "device": device, "part": part, "capability": capability, "command": command,
        "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}})
}

/// A value as Python's `json.dumps` writes it with its defaults: `", "` and
/// `": "` between items, keys in their order, every character past ASCII
/// as `\uXXXX`. greenhouse.py's announcement, byte for byte.
fn py_dumps(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let items: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{}: {}", py_dumps(&json!(k)), py_dumps(v)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        Value::Array(a) => format!("[{}]", a.iter().map(py_dumps).collect::<Vec<_>>().join(", ")),
        Value::String(_) => {
            let mut out = String::new();
            for c in v.to_string().chars() {
                if c.is_ascii() {
                    out.push(c);
                } else {
                    let mut units = [0u16; 2];
                    for u in c.encode_utf16(&mut units) {
                        out.push_str(&format!("\\u{u:04x}"));
                    }
                }
            }
            out
        }
        v => v.to_string(),
    }
}

/// A TCP hop between the program and the broker that adds greenhouse.py's
/// last will (`greenhouse/status`, `offline`, retained) to its CONNECT, as
/// paho's `will_set` does: HomeSM's own client has no will. Ending the hop
/// is the program vanishing without a DISCONNECT.
async fn will_hop(broker: u16) -> (u16, JoinHandle<()>) {
    use homesm_mqtt::{Packet, Properties, QoS, Version, Will};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let task = tokio::task::spawn_local(async move {
        let (mut program, _) = l.accept().await.unwrap();
        let mut up = tokio::net::TcpStream::connect(("127.0.0.1", broker))
            .await
            .unwrap();
        let mut buf = Vec::new();
        let n = loop {
            if let Some(n) = homesm_mqtt::frame_len(&buf, 1 << 20).unwrap()
                && buf.len() >= n
            {
                break n;
            }
            let mut chunk = [0u8; 1024];
            let r = program.read(&mut chunk).await.unwrap();
            assert!(r > 0, "the program closed before its CONNECT");
            buf.extend_from_slice(&chunk[..r]);
        };
        let Packet::Connect(mut c) = homesm_mqtt::decode(&buf[..n], None).unwrap() else {
            panic!("the program's first packet is no CONNECT")
        };
        c.will = Some(Will {
            qos: QoS::AtMostOnce,
            retain: true,
            properties: Properties::default(),
            topic: "greenhouse/status",
            payload: b"offline",
        });
        let mut out = Vec::new();
        homesm_mqtt::encode(&Packet::Connect(c), Version::V311, &mut out).unwrap();
        out.extend_from_slice(&buf[n..]);
        up.write_all(&out).await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut program, &mut up).await;
    });
    (port, task)
}

/// The module's health, asked until `pred` holds; its detail.
async fn health_until(core: &mut Core, what: &str, pred: impl Fn(&str) -> bool) -> String {
    for _ in 0..100 {
        let h = core.ok("health", json!({})).await;
        let d = h["detail"].as_str().unwrap_or_default().to_owned();
        if pred(&d) {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the health never said {what}")
}

const ANOTHER_SET: &str = "Greenhouse: its program now announces another set of components";
const OTHER_COMMANDS: &str = "Greenhouse: its program now announces commands to other topics";
const INTRUDER: &str = "mqtt_intruder_greenhouse";

/// The guide's program end to end: it logs in over TCP with the account "A
/// program of my own" makes, announces its device with exactly the messages
/// of `greenhouse.py`, and answers HomeSM's commands as `greenhouse.py`
/// does; HomeSM lists it with the topics it will publish to, adds it, reads
/// every state, sends each of the guide's commands, keeps every part when
/// the program announces another set, and follows it offline.
#[tokio::test(flavor = "current_thread")]
async fn the_guide_s_program_announces_its_device_and_takes_its_commands() {
    LocalSet::new()
        .run_until(async {
            let dir = std::env::temp_dir().join(format!("homesm-mqttdev-gh-{}", homesm_base::ids::random(8)));
            std::fs::create_dir_all(&dir).unwrap();
            let sock = dir.join("mqttsm.sock");
            let password = homesm_base::ids::secret(32);
            // The account "A program of my own" makes for the name greenhouse.
            let account = homesm_mqttsm::AccountConfig {
                name: "greenhouse".into(),
                password: homesm_mqttsm::sha256_secret(password.as_bytes()),
                publish: vec![
                    "greenhouse/#".into(),
                    "homeassistant/+/greenhouse/+/config".into(),
                    "homeassistant/device/greenhouse/config".into(),
                ],
                subscribe: vec!["greenhouse/#".into()],
                max_packet: None,
                note: "A program of my own".into(),
            };
            // Another program's account, of the same shape.
            let intruder_password = homesm_base::ids::secret(32);
            let intruder = homesm_mqttsm::AccountConfig {
                name: "intruder".into(),
                password: homesm_mqttsm::sha256_secret(intruder_password.as_bytes()),
                publish: vec![
                    "intruder/#".into(),
                    "homeassistant/+/intruder/+/config".into(),
                    "homeassistant/device/intruder/config".into(),
                ],
                subscribe: vec!["intruder/#".into()],
                max_packet: None,
                note: "A program of my own".into(),
            };
            let b = Broker::bind(Settings {
                listen: vec!["127.0.0.1:0".parse().unwrap()],
                unix: Some(sock.clone()),
                data: None,
                limits: Limits::default(),
                rules: Rules::default(),
                accounts: vec![account, intruder],
            })
            .await
            .unwrap();
            let port = b.local_addrs()[0].port();
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let broker_task = tokio::task::spawn_local(b.run(async {
                let _ = stopped.await;
            }));

            // ------------------------------------------ the program connects
            // With its last will, through a hop that is its process.
            let (hop_port, hop) = will_hop(port).await;
            let o = Options::new("greenhouse", Address::Tcp { host: "127.0.0.1".into(), port: hop_port })
                .credentials("greenhouse", &password);
            let (gh, mut ev) = client::start(o, 64);
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), ev.recv()).await.unwrap(),
                Some(Event::Connected)
            );
            let (config, state) = greenhouse();
            // The announcement as json.dumps writes it.
            let dumped = py_dumps(&config);
            assert!(dumped.starts_with("{\"device\": {\"identifiers\": [\"greenhouse\"], ") && dumped.contains("\"\\u00b0C\""));
            assert_eq!(serde_json::from_str::<Value>(&dumped).unwrap(), config);
            gh.try_publish("homeassistant/device/greenhouse/config".into(), dumped.into_bytes(), true)
                .unwrap();
            for (topic, value) in &state {
                gh.try_publish(topic.clone(), value.clone().into_bytes(), true).unwrap();
            }
            gh.try_publish("greenhouse/status".into(), b"online".to_vec(), true).unwrap();
            gh.try_subscribe_many(vec!["greenhouse/+/set".into(), "greenhouse/water/press".into()])
                .unwrap();
            // Its account cannot announce under another name.
            let other = config.to_string().replace("\"greenhouse\"", "\"other\"");
            gh.try_publish("homeassistant/device/other/config".into(), other.into_bytes(), true)
                .unwrap();

            // Another program names the greenhouse's identifier, under its
            // own name, with a number and a button to another's topic.
            let o = Options::new("intruder", Address::Tcp { host: "127.0.0.1".into(), port })
                .credentials("intruder", &intruder_password);
            let (intr, mut intr_ev) = client::start(o, 64);
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), intr_ev.recv()).await.unwrap(),
                Some(Event::Connected)
            );
            let forged = json!({"device": {"identifiers": ["greenhouse"], "name": "Not the greenhouse"},
                "origin": {"name": "intruder"},
                "components": {
                    "level": {"platform": "number", "name": "Level", "command_topic": "intruder/level/set"},
                    "door": {"platform": "button", "name": "Door", "command_topic": "zigbee2mqtt/front_door/set",
                        "payload_press": "{\"state\":\"UNLOCK\"}"}}});
            intr.try_publish("homeassistant/device/intruder/config".into(), forged.to_string().into_bytes(), true)
                .unwrap();
            // Its one handler: a press is the program's own business; any
            // other command is taken and its state published again.
            let (got_tx, mut got) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();
            let answer = gh.clone();
            let program = tokio::task::spawn_local(async move {
                while let Some(e) = ev.recv().await {
                    let Event::Message(m) = e else { continue };
                    let value = String::from_utf8(m.payload.clone()).unwrap();
                    let _ = got_tx.send((m.topic.clone(), value.clone()));
                    if m.topic == "greenhouse/water/press" {
                        continue;
                    }
                    if let Some(topic) = m.topic.strip_suffix("/set") {
                        let _ = answer.try_publish(topic.to_owned(), value.into_bytes(), true);
                    }
                }
            });

            // ------------------------------------------ HomeSM's broker
            let (endpoint, module) = start(&dir, &sock);
            let (mut core, _) = begin(&endpoint).await;
            let s = core.ok("setup.start", json!({"flow": "broker"})).await;
            let flow = s["flow_id"].clone();
            core.step(&flow, json!({"choice": "home"})).await;
            assert_eq!(core.moved(&flow).await["kind"], "done");

            // ------------------------------------------ listed, with its topics
            let mut listed = Value::Null;
            for _ in 0..100 {
                let s = core.ok("setup.start", json!({"flow": "add"})).await;
                if s["step"]["choices"].as_array().is_some_and(|c| c.len() == 3) {
                    listed = s;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let choices = listed["step"]["choices"].as_array().expect("the program's device listed").clone();
            let ids: Vec<&str> = choices.iter().map(|c| c["id"].as_str().unwrap()).collect();
            // The greenhouse under its own name only; the other program's
            // device is its own, with the topics it would have HomeSM use.
            assert_eq!(ids, [GH, INTRUDER, "announced:all"], "{choices:?}");
            assert_eq!(choices[0]["title"], "Greenhouse");
            assert_eq!(choices[1]["title"], "Not the greenhouse");
            assert!(
                choices[1]["text"]
                    .as_str()
                    .unwrap()
                    .ends_with("HomeSM will publish to intruder/level/set, zigbee2mqtt/front_door/set."),
                "{}",
                choices[1]
            );
            assert_eq!(
                choices[0]["text"],
                "Me greenhouse.py, announced on MQTT by greenhouse.py. HomeSM will publish to greenhouse/pump/set, \
                 greenhouse/target/set, greenhouse/mode/set, greenhouse/note/set, greenhouse/water/press."
            );
            let s = core.step(&listed["flow_id"], json!({"choice": GH})).await;
            assert_eq!(s["title"], "Added Greenhouse", "{s}");
            assert!(!s["text"].as_str().unwrap().contains("Not placed"), "every component placed: {s}");

            // ------------------------------------------ its parts
            let inv = core.ok("inventory.snapshot", json!({})).await;
            let d = inv["devices"].as_array().unwrap().iter().find(|d| d["device"] == GH).unwrap().clone();
            let parts: Vec<(String, Vec<String>)> = d["parts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    let caps = p["capabilities"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|c| c["capability"].as_str().unwrap().to_owned())
                        .collect();
                    (p["part"].as_str().unwrap().to_owned(), caps)
                })
                .collect();
            let want = |p: &str, c: &[&str]| (p.to_owned(), c.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>());
            assert_eq!(
                parts,
                [
                    want("main", &["temperature_measurement", "onoff"]),
                    want("greenhouse_target", &["number"]),
                    want("greenhouse_mode", &["choice"]),
                    want("greenhouse_note", &["text"]),
                    want("greenhouse_water", &["push_button"]),
                ],
                "{d}"
            );
            let part = |id: &str| d["parts"].as_array().unwrap().iter().find(|p| p["part"] == id).unwrap().clone();
            assert_eq!(
                part("greenhouse_target")["capabilities"][0]["limits"]["value"],
                json!({"min": 5.0, "max": 35.0, "step": 0.5})
            );
            assert_eq!(
                part("greenhouse_mode")["capabilities"][0]["limits"]["option"]["options"],
                json!(["auto", "manual", "off"])
            );
            assert_eq!(part("greenhouse_note")["capabilities"][0]["limits"]["text"]["max"], 100.0);
            assert_eq!(part("greenhouse_note")["label"], "Note");
            assert_eq!(part("greenhouse_water")["capabilities"][0]["values"], json!(["last_pressed"]));
            assert_eq!(d["maker"], "Me");
            assert_eq!(d["identifiers"][0], json!({"scheme": "vendor", "value": "mqtt:greenhouse"}));

            // ------------------------------------------ every state read
            let mut unread = vec![
                ("main", "temperature_measurement", "temperature", json!(21.5)),
                ("main", "onoff", "on", json!(false)),
                ("greenhouse_target", "number", "value", json!(22.0)),
                ("greenhouse_mode", "choice", "option", json!("auto")),
                ("greenhouse_note", "text", "text", json!("Tomatoes")),
            ];
            let is = |r: &Value, (part, cap, value, data): &(&str, &str, &str, Value)| {
                r["device"] == GH && r["part"] == *part && r["capability"] == *cap && r["value"] == *value && r["data"] == *data
            };
            while !unread.is_empty() {
                let p = core
                    .wait("values.changed", |p| {
                        p["readings"].as_array().is_some_and(|r| r.iter().any(|r| unread.iter().any(|w| is(r, w))))
                    })
                    .await;
                let readings = p["readings"].as_array().unwrap().clone();
                unread.retain(|w| !readings.iter().any(|r| is(r, w)));
            }

            // ------------------------------------------ the guide's commands
            for (op, cmd, outcome) in [
                ("op_pump", gh_command("op_pump", "main", "onoff", "turn_on", json!({})), "confirmed"),
                ("op_pump_off", gh_command("op_pump_off", "main", "onoff", "turn_off", json!({})), "confirmed"),
                (
                    "op_target",
                    gh_command("op_target", "greenhouse_target", "number", "set_value", json!({"value": 21.3})),
                    "confirmed",
                ),
                (
                    "op_up",
                    gh_command("op_up", "greenhouse_target", "number", "increment", json!({})),
                    "confirmed",
                ),
                (
                    "op_mode",
                    gh_command("op_mode", "greenhouse_mode", "choice", "choose", json!({"option": "manual"})),
                    "confirmed",
                ),
                (
                    "op_note",
                    gh_command("op_note", "greenhouse_note", "text", "set_text", json!({"text": "Peppers"})),
                    "confirmed",
                ),
                (
                    "op_water",
                    gh_command("op_water", "greenhouse_water", "push_button", "press", json!({})),
                    "sent",
                ),
            ] {
                core.ok("command", cmd).await;
                let o = core.wait("operation.updated", |p| p["op"] == op).await;
                assert_eq!(o["state"], outcome, "{op}: {o}");
            }
            let mut sent = Vec::new();
            while sent.len() < 7 {
                sent.push(tokio::time::timeout(Duration::from_secs(5), got.recv()).await.unwrap().unwrap());
            }
            // What greenhouse.py prints for each, the guide's table line for line.
            let printed: Vec<String> = sent.iter().map(|(t, v)| format!("command: {t} {v}")).collect();
            assert_eq!(printed, guide_s_printed_lines());
            let sent: Vec<(&str, &str)> = sent.iter().map(|(t, v)| (t.as_str(), v.as_str())).collect();
            assert_eq!(
                sent,
                [
                    ("greenhouse/pump/set", "ON"),
                    ("greenhouse/pump/set", "OFF"),
                    ("greenhouse/target/set", "21.5"),
                    ("greenhouse/target/set", "22"),
                    ("greenhouse/mode/set", "manual"),
                    ("greenhouse/note/set", "Peppers"),
                    ("greenhouse/water/press", "PRESS"),
                ]
            );
            // A press is an event, and the time of the last one a value.
            core.wait("events", |p| {
                p["events"].as_array().is_some_and(|e| {
                    e.iter().any(|x| {
                        x["device"] == GH
                            && x["part"] == "greenhouse_water"
                            && x["capability"] == "push_button"
                            && x["event"] == "pressed"
                    })
                })
            })
            .await;
            core.wait("values.changed", |p| {
                p["readings"].as_array().is_some_and(|r| {
                    r.iter()
                        .any(|r| r["device"] == GH && r["value"] == "last_pressed" && r["data"].is_string())
                })
            })
            .await;
            // A choice without its option is refused.
            let e = core
                .call("command", gh_command("op_bad", "greenhouse_mode", "choice", "choose", json!({})))
                .await
                .unwrap_err();
            assert_eq!(e.code, 1003);
            // A text longer than the note's 100 characters is refused.
            let e = core
                .call(
                    "command",
                    gh_command("op_long", "greenhouse_note", "text", "set_text", json!({"text": "x".repeat(101)})),
                )
                .await
                .unwrap_err();
            assert_eq!(e.code, 1003, "{e:?}");

            // ------------------------------------------ the other program's device
            // A person adds it, seeing its topics; it stays apart from the
            // greenhouse, and its number, whose value it never reported, is
            // not raised.
            let s = core.ok("setup.start", json!({"flow": "add"})).await;
            let s = core.step(&s["flow_id"], json!({"choice": INTRUDER})).await;
            assert_eq!(s["title"], "Added Not the greenhouse", "{s}");
            let e = core
                .call("command", dev_command(INTRUDER, "op_raise", "intruder_level", "number", "increment", json!({})))
                .await
                .unwrap_err();
            assert_eq!(e.code, 1006, "{e:?}");
            let inv = core.ok("inventory.snapshot", json!({})).await;
            let d = inv["devices"].as_array().unwrap().iter().find(|d| d["device"] == GH).unwrap().clone();
            assert_eq!(d["parts"].as_array().unwrap().len(), 5, "the greenhouse as it was: {d}");
            assert_eq!(d["suggested_name"], "Greenhouse");
            assert_eq!(d["maker"], "Me");

            // ------------------------------------------ another set announced
            let gh_config = |c: &Value| {
                gh.try_publish("homeassistant/device/greenhouse/config".into(), py_dumps(c).into_bytes(), true)
                    .unwrap()
            };
            let mut fewer = config.clone();
            fewer["components"].as_object_mut().unwrap().remove("note");
            gh_config(&fewer);
            health_until(&mut core, "another set", |d| d.contains(ANOTHER_SET)).await;
            let inv = core.ok("inventory.snapshot", json!({})).await;
            let d = inv["devices"].as_array().unwrap().iter().find(|d| d["device"] == GH).unwrap().clone();
            assert_eq!(d["parts"].as_array().unwrap().len(), 5, "it keeps every part");
            // Its own set again: the health no longer says so.
            gh_config(&config);
            health_until(&mut core, "the line gone", |d| !d.contains("Greenhouse:")).await;

            // ------------------------------------------ a command elsewhere
            // The same parts, the button to another topic: not taken, the
            // press still goes where the person was shown.
            let mut elsewhere = config.clone();
            elsewhere["components"]["water"]["command_topic"] = json!("greenhouse/water/other");
            gh_config(&elsewhere);
            health_until(&mut core, "other commands", |d| d.contains(OTHER_COMMANDS)).await;
            core.ok("command", gh_command("op_water2", "greenhouse_water", "push_button", "press", json!({})))
                .await;
            let o = core.wait("operation.updated", |p| p["op"] == "op_water2").await;
            assert_eq!(o["state"], "sent", "{o}");
            let got_now = tokio::time::timeout(Duration::from_secs(5), got.recv()).await.unwrap().unwrap();
            assert_eq!((got_now.0.as_str(), got_now.1.as_str()), ("greenhouse/water/press", "PRESS"));
            gh_config(&config);
            health_until(&mut core, "the line gone", |d| !d.contains("Greenhouse:")).await;

            // ------------------------------------------ the program vanishes
            // No DISCONNECT: the broker sends its will.
            hop.abort();
            core.wait("inventory.changed", |p| {
                p["updated"]
                    .as_array()
                    .is_some_and(|u| u.iter().any(|d| d["device"] == GH && d["availability"] == "offline"))
            })
            .await;

            core.ok("shutdown", json!({})).await;
            tokio::time::timeout(Duration::from_secs(10), module).await.unwrap().unwrap().unwrap();
            drop(gh);
            drop(intr);
            program.abort();
            let _ = stop.send(());
            let _ = broker_task.await;
            let _ = std::fs::remove_dir_all(&dir);
        })
        .await;
}
