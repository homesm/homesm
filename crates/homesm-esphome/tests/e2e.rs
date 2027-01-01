//! The ESPHome module end to end, against fake ESPHome devices on local
//! ports (one plain, one encrypted with a known key) that speak the native
//! API's device side. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

// The fake device and the code it is built from, shared with the unit
// tests; the crate itself exposes only `info` and `run`.
#[allow(dead_code)]
#[path = "../src/bluetooth.rs"]
mod bluetooth;
#[allow(dead_code)]
#[path = "../src/conn.rs"]
mod conn;
#[path = "../src/fake.rs"]
mod fake;
#[allow(dead_code)]
#[path = "../src/noise.rs"]
mod noise;
#[allow(dead_code)]
#[path = "../src/proto.rs"]
mod proto;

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

use fake::{Fake, Setup, key};
use proto::id;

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

    async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> (usize, Value) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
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
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    /// One step of a set-up conversation.
    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// Starts the `add` flow and goes to the address form.
    async fn add_form(&mut self) -> Value {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        assert_eq!(s["step"]["kind"], "progress", "{s}");
        let flow = s["flow_id"].clone();
        let (_, upd) = self.wait("setup.updated", |p| p["flow_id"] == flow).await;
        assert_eq!(upd["step"]["kind"], "choice");
        assert!(
            upd["step"]["choices"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["id"] == "address" && c["title"] == "Enter an address")
        );
        let form = self.step(&flow, json!({"choice": "address"})).await;
        assert_eq!(form["kind"], "form", "{form}");
        let props = &form["form"]["properties"];
        assert_eq!(props["key"]["format"], "password");
        assert_eq!(props["password"]["format"], "password");
        let order: Vec<&String> = props.as_object().unwrap().keys().collect();
        assert_eq!(order, ["address", "key", "password"]);
        assert_eq!(form["form"]["order"], json!(["address", "key", "password"]));
        flow
    }
}

fn reading<'a>(
    params: &'a Value,
    device: &str,
    part: &str,
    capability: &str,
    value: &str,
) -> Option<&'a Value> {
    params["readings"].as_array()?.iter().find(|r| {
        r["device"] == device && r["part"] == part && r["capability"] == capability && r["value"] == value
    })
}

const PLAIN: &str = "esphome_aabbcc000001";
const ENC: &str = "esphome_aabbcc000002";

fn start(dir: &Path) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "esphome");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec!["--discovery-ms".into(), "300".into()],
    };
    (endpoint, tokio::spawn(homesm_esphome::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "esphome");
    assert_eq!(h["module"]["setup"][0]["id"], "add");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn command(op: &str, device: &str, part: &str, capability: &str, command: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": part, "capability": capability, "command": command,
        "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
    })
}

/// The last message of a type the fake received, waiting for it a little.
async fn received(f: &Fake, msg_type: u32) -> Vec<u8> {
    for _ in 0..100 {
        if let Some(m) = f.last(msg_type) {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the fake received no message {msg_type}");
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-esphome-e2e-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_devices_and_drives_them() {
    let plain = Fake::start(Setup::plain()).await;
    let enc = Fake::start(Setup::encrypted()).await;
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

    // ------------------------------------------------ the plain device
    let flow = core.add_form().await;
    let s = core.step(&flow, json!({"address": "not an address"})).await;
    assert_eq!(s["kind"], "form", "a bad address asks again: {s}");
    let s = core.step(&flow, json!({"address": "127.0.0.1:1"})).await;
    assert_eq!(s["kind"], "error", "{s}");
    assert_eq!(s["title"], "The device cannot be reached");
    let s = core.step(&flow, json!({})).await;
    assert_eq!(s["kind"], "form", "an error goes back to the form");
    assert_eq!(s["form"]["properties"]["address"]["default"], "127.0.0.1:1");
    let s = core
        .step(&flow, json!({"address": plain.host(), "key": "AQID"}))
        .await;
    assert_eq!(s["kind"], "form", "a short key is refused at once: {s}");
    assert!(s["text"].as_str().unwrap().contains("44 characters"));
    let s = core
        .step(&flow, json!({"address": plain.host(), "key": fake::KEY_BASE64}))
        .await;
    assert_eq!(s["title"], "This device has no encryption", "{s}");
    core.step(&flow, json!({})).await;
    // A current device has no API passwords.
    let s = core
        .step(&flow, json!({"address": plain.host(), "password": "secret"}))
        .await;
    assert_eq!(s["title"], "API passwords are gone", "{s}");
    assert!(s["text"].as_str().unwrap().contains("use its encryption key"));
    core.step(&flow, json!({})).await;
    let s = core
        .step(&flow, json!({"address": plain.host(), "key": "", "password": ""}))
        .await;
    // The device has an alarm panel that wants a code: one more step.
    assert_eq!(s["kind"], "form", "{s}");
    assert_eq!(s["title"], "The alarm's code");
    assert_eq!(s["form"]["properties"]["code"]["format"], "password");
    let s = core.step(&flow, json!({"code": fake::ALARM_CODE})).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added Test node");

    core.wait("inventory.changed", |p| p["added"][0]["device"] == PLAIN)
        .await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == PLAIN && p["updated"][0]["availability"] == "online"
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, PLAIN, "relay", "onoff", "on").is_some_and(|r| r["data"] == false)
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let dev = &inv["devices"][0];
    assert_eq!(
        dev["identifiers"][0],
        json!({"scheme": "mac", "value": "aa:bb:cc:00:00:01"})
    );
    assert_eq!(dev["maker"], "Espressif");
    assert_eq!(dev["model"], "esp32dev");
    assert_eq!(dev["versions"]["software"], "ESPHome 2025.10.3");
    assert_eq!(dev["suggested_room"], "Kitchen");
    let parts: Vec<&str> = dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(
        parts,
        [
            "lamp",
            "relay",
            "blind",
            "heat_pump",
            "front_lock",
            "ceiling_fan",
            "water_valve",
            "siren",
            "alarm",
            "speaker",
            "motion",
            "front_door",
            "smoke",
            "co",
            "temperature",
            "power",
            "wifi_signal",
            "button",
            "identify"
        ]
    );
    let kind = |id: &str| {
        dev["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["part"] == id)
            .unwrap()["kind"]
            .clone()
    };
    assert_eq!(kind("blind"), "blind");
    assert_eq!(kind("heat_pump"), "air_conditioner");
    assert_eq!(kind("front_lock"), "lock");
    assert_eq!(kind("temperature"), "air_quality_sensor");
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(
            &values,
            PLAIN,
            "temperature",
            "temperature_measurement",
            "temperature"
        )
        .unwrap()["data"],
        22.0,
        "71.6 °F"
    );
    assert_eq!(
        reading(&values, PLAIN, "power", "energy_meter", "imported").unwrap()["data"],
        1234.0
    );
    assert_eq!(
        reading(&values, PLAIN, "lamp", "level", "level").unwrap()["data"],
        50.0
    );
    assert_eq!(
        reading(&values, PLAIN, "lamp", "color_temperature", "kelvin").unwrap()["data"],
        2703.0
    );
    assert_eq!(
        reading(&values, PLAIN, "wifi_signal", "signal", "strength").unwrap()["data"],
        -61.0
    );

    // A switch: the reading with the command's cause, then the outcome.
    core.ok(
        "command",
        command("op_1", PLAIN, "relay", "onoff", "turn_on", json!({})),
    )
    .await;
    let (at_value, changed) = core
        .wait("values.changed", |p| {
            reading(p, PLAIN, "relay", "onoff", "on").is_some_and(|r| r["data"] == true)
        })
        .await;
    assert_eq!(
        reading(&changed, PLAIN, "relay", "onoff", "on").unwrap()["cause"]["id"],
        "p_owner"
    );
    let (at_op, op) = core.wait("operation.updated", |p| p["op"] == "op_1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(at_value < at_op);
    assert_eq!(
        plain.last(id::SWITCH_COMMAND).unwrap(),
        proto::switch_command(key::RELAY, 0, true)
    );
    // Again: ESPHome sends nothing for a state that did not change.
    core.ok(
        "command",
        command("op_2", PLAIN, "relay", "onoff", "turn_on", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_2").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(op["evidence"].as_str().unwrap().contains("already"));

    // A light: level with a transition, colour, an effect.
    core.ok(
        "command",
        command(
            "op_3",
            PLAIN,
            "lamp",
            "level",
            "set_level",
            json!({"level": 25, "transition": "PT1S"}),
        ),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_3").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "The device reported on, level 25 %.");
    assert_eq!(plain.state().brightness, 0.25);
    core.ok(
        "command",
        command(
            "op_4",
            PLAIN,
            "lamp",
            "color",
            "set_color",
            json!({"color": {"hs": [120, 100]}}),
        ),
    )
    .await;
    core.wait("values.changed", |p| {
        reading(p, PLAIN, "lamp", "color", "color").is_some_and(|r| r["data"]["rgb"] == "#00ff00")
    })
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_4").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    core.ok(
        "command",
        command(
            "op_5",
            PLAIN,
            "lamp",
            "light_effect",
            "set_effect",
            json!({"effect": "Rainbow"}),
        ),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_5").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(plain.state().effect, "Rainbow");
    core.ok(
        "command",
        command("op_6", PLAIN, "identify", "identify", "identify", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_6").await;
    assert_eq!(op["state"], "sent", "{op}");
    assert_eq!(
        received(&plain, id::BUTTON_COMMAND).await,
        proto::button_command(key::IDENTIFY, 0)
    );

    // Refused before anything is sent.
    let e = core
        .call(
            "command",
            command(
                "op_7",
                PLAIN,
                "lamp",
                "light_effect",
                "set_effect",
                json!({"effect": "Disco"}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call(
            "command",
            command(
                "op_8",
                PLAIN,
                "lamp",
                "color_temperature",
                "set_color_temperature",
                json!({"kelvin": 9000}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003, "above the lamp's 6536 K");
    let e = core
        .call(
            "command",
            command("op_9", PLAIN, "relay", "onoff", "explode", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    let e = core
        .call(
            "command",
            command(
                "op_10",
                PLAIN,
                "temperature",
                "level",
                "set_level",
                json!({"level": 5}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // The air: CO2, fine particles, VOCs in ppb as ppm, pressure in inHg as
    // hPa; the heat pump's own temperature.
    let num = |v: &Value, part: &str, cap: &str, value: &str| {
        reading(v, PLAIN, part, cap, value).unwrap_or_else(|| panic!("{part} {cap} {value}"))["data"]
            .as_f64()
            .unwrap()
    };
    assert_eq!(num(&values, "temperature", "co2_measurement", "co2"), 612.0);
    assert_eq!(num(&values, "temperature", "pm25_measurement", "pm25"), 8.0);
    assert_eq!(num(&values, "temperature", "tvoc_measurement", "tvoc"), 0.12);
    assert!((num(&values, "temperature", "pressure_measurement", "pressure") - 1013.21).abs() < 0.01);
    assert_eq!(num(&values, "heat_pump", "thermostat", "setpoint"), 21.0);
    assert_eq!(
        num(&values, "heat_pump", "temperature_measurement", "temperature"),
        20.5
    );
    assert_eq!(
        reading(&values, PLAIN, "heat_pump", "thermostat", "mode").unwrap()["data"],
        "heat"
    );
    assert_eq!(
        reading(&values, PLAIN, "front_lock", "lock", "state").unwrap()["data"],
        "locked"
    );

    // The controls: each command, then the state that shows it.
    let controls = [
        (
            "op_c1",
            "blind",
            "window_covering",
            "set_position",
            json!({"position": 40}),
        ),
        (
            "op_c2",
            "heat_pump",
            "thermostat",
            "set_setpoint",
            json!({"setpoint": 23.5}),
        ),
        (
            "op_c3",
            "heat_pump",
            "thermostat",
            "set_mode",
            json!({"mode": "cool"}),
        ),
        ("op_c4", "heat_pump", "fan", "set_speed", json!({"speed": 100})),
        ("op_c5", "front_lock", "lock", "unlock", json!({})),
        ("op_c6", "ceiling_fan", "fan", "set_speed", json!({"speed": 50})),
        (
            "op_c7",
            "ceiling_fan",
            "fan",
            "set_mode",
            json!({"mode": "Breeze"}),
        ),
        ("op_c8", "water_valve", "valve", "open", json!({})),
        ("op_c9", "siren", "siren", "start", json!({"duration": "PT30S"})),
        (
            "op_c10",
            "alarm",
            "alarm_panel",
            "arm",
            json!({"mode": "armed_away"}),
        ),
        ("op_c11", "alarm", "alarm_panel", "disarm", json!({})),
        ("op_c12", "speaker", "media_playback", "play", json!({})),
        ("op_c13", "speaker", "volume", "set_volume", json!({"volume": 30})),
        ("op_c14", "speaker", "volume", "mute", json!({"muted": true})),
    ];
    for (op, part, cap, cmd, args) in controls {
        core.ok("command", command(op, PLAIN, part, cap, cmd, args)).await;
        let (_, o) = core.wait("operation.updated", |p| p["op"] == op).await;
        assert_eq!(o["state"], "confirmed", "{op}: {o}");
    }
    let st = plain.state();
    assert_eq!(st.blind, 0.4);
    assert_eq!((st.climate_mode, st.target, st.fan_mode), (2, 23.5, 5));
    assert!(!st.locked && st.fan_on && st.siren && st.muted);
    assert_eq!((st.fan_level, st.fan_preset.as_str()), (2, "Breeze"));
    assert_eq!((st.valve, st.alarm, st.media), (1.0, 0, 2));
    assert!((st.volume - 0.3).abs() < 1e-6);
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(num(&values, "blind", "window_covering", "position"), 40.0);
    assert_eq!(num(&values, "ceiling_fan", "fan", "speed"), 67.0);
    assert_eq!(
        reading(&values, PLAIN, "speaker", "media_playback", "state").unwrap()["data"],
        "playing"
    );
    // Refused: a mode the heat pump does not have, a valve without a
    // position, playback commands a speaker lacks.
    for (op, part, cap, cmd, args, code) in [
        (
            "op_r1",
            "heat_pump",
            "thermostat",
            "set_setpoint",
            json!({"setpoint": 31}),
            1003,
        ),
        (
            "op_r2",
            "water_valve",
            "valve",
            "set_level",
            json!({"level": 50}),
            1002,
        ),
        ("op_r3", "speaker", "media_playback", "next", json!({}), 1002),
        (
            "op_r4",
            "alarm",
            "alarm_panel",
            "arm",
            json!({"mode": "armed_vacation"}),
            1003,
        ),
    ] {
        let e = core
            .call("command", command(op, PLAIN, part, cap, cmd, args))
            .await
            .unwrap_err();
        assert_eq!(e.code, code, "{op}: {e}");
    }
    // The alarm goes off: its state, and the event.
    plain.change(|s| {
        s.alarm = 9;
        vec![fake::alarm_state(9)]
    });
    let (_, ev) = core
        .wait("events", |p| p["events"][0]["capability"] == "alarm_panel")
        .await;
    assert_eq!(ev["events"][0]["event"], "triggered");
    assert_eq!(ev["events"][0]["part"], "alarm");
    // Smoke.
    plain.change(|_| vec![fake::binary_state(key::SMOKE, true)]);
    core.wait("values.changed", |p| {
        reading(p, PLAIN, "smoke", "smoke", "detected").is_some_and(|r| r["data"] == true)
    })
    .await;

    // Pushed by the device, not polled: motion, a door, a button.
    plain.change(|s| {
        s.motion = true;
        vec![fake::binary_state(key::MOTION, true)]
    });
    core.wait("values.changed", |p| {
        reading(p, PLAIN, "motion", "occupancy", "occupied")
            .is_some_and(|r| r["data"] == true && r.get("cause").is_none())
    })
    .await;
    plain.change(|s| {
        s.door = true;
        vec![fake::binary_state(key::DOOR, true)]
    });
    core.wait("values.changed", |p| {
        reading(p, PLAIN, "front_door", "contact", "open").is_some_and(|r| r["data"] == true)
    })
    .await;
    plain.change(|_| vec![fake::event(key::BUTTON, "double")]);
    let (_, ev) = core.wait("events", |p| p["events"][0]["part"] == "button").await;
    assert_eq!(ev["events"][0]["capability"], "button");
    assert_eq!(ev["events"][0]["event"], "multi_pressed");
    assert_eq!(ev["events"][0]["data"]["count"], 2.0);
    plain.change(|_| vec![fake::event(key::BUTTON, "long")]);
    core.wait("events", |p| p["events"][0]["event"] == "long_pressed")
        .await;

    // ------------------------------------------------ the encrypted device
    let flow = core.add_form().await;
    let s = core.step(&flow, json!({"address": enc.host()})).await;
    assert_eq!(s["title"], "An encryption key is needed", "{s}");
    core.step(&flow, json!({})).await;
    let wrong = "ICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICA=";
    let s = core
        .step(&flow, json!({"address": enc.host(), "key": wrong}))
        .await;
    assert_eq!(s["title"], "Wrong encryption key", "{s}");
    core.step(&flow, json!({})).await;
    let s = core
        .step(&flow, json!({"address": enc.host(), "key": fake::KEY_BASE64}))
        .await;
    assert_eq!(s["title"], "The alarm's code", "{s}");
    // No code: arming and disarming stay at the panel.
    let s = core.step(&flow, json!({"code": ""})).await;
    assert_eq!(s["kind"], "done", "{s}");
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == ENC && p["updated"][0]["availability"] == "online"
    })
    .await;
    core.ok(
        "command",
        command("op_11", ENC, "relay", "onoff", "toggle", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_11").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let e = core
        .call(
            "command",
            command("op_11b", ENC, "alarm", "alarm_panel", "disarm", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002, "no code was given at set-up");
    assert!(enc.state().relay);

    // It loses power: offline, values unavailable, commands fail.
    let (setup, port, shared) = enc.stop();
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == ENC && p["updated"][0]["availability"] == "offline"
    })
    .await;
    core.wait("values.changed", |p| {
        reading(p, ENC, "relay", "onoff", "on").is_some_and(|r| r["quality"] == "unavailable")
    })
    .await;
    core.ok(
        "command",
        command("op_12", ENC, "relay", "onoff", "turn_off", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_12").await;
    assert_eq!(op["state"], "failed");

    // It comes back: the module connects again by itself.
    let enc = Fake::start_on(setup, port, Some(shared)).await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == ENC && p["updated"][0]["availability"] == "online"
    })
    .await;
    core.ok(
        "command",
        command("op_13", ENC, "relay", "onoff", "turn_off", json!({})),
    )
    .await;
    let (_, op) = core.wait("operation.updated", |p| p["op"] == "op_13").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(!enc.state().relay);

    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    // The file keeps both, with the key, readable by this user only.
    let file = dir.join("data/devices.json");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains(PLAIN) && text.contains(ENC) && text.contains(fake::KEY_BASE64));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Started again: both are there under the same ids, described as before
    // while they connect.
    let (endpoint, module) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().any(|d| d["device"] == ENC
        && d["parts"].as_array().unwrap().iter().any(|p| p["part"] == "lamp")));
    let mut on = None;
    for _ in 0..100 {
        let values = core.ok("values.snapshot", json!({})).await;
        on = reading(&values, PLAIN, "relay", "onoff", "on").map(|r| r["data"].clone());
        if on.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(on, Some(json!(true)));

    // Backup, then removal: gone from the inventory and from the file.
    let backup = dir.join("backup");
    let b = core
        .ok("backup", json!({"folder": backup.to_string_lossy()}))
        .await;
    assert_eq!(b["files"][0]["path"], "devices.json");
    core.ok("device.remove", json!({"device": PLAIN})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == PLAIN).await;
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains(PLAIN) && text.contains(ENC));
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop((plain, enc));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An ESP32 with an LD2450: a part for each of the three people it follows,
/// with the radar's field of view and range when it connects; positions in
/// metres, at most every 200 ms however often the radar reports, and no one
/// once it loses a person.
#[tokio::test(flavor = "current_thread")]
async fn a_radar_follows_people() {
    const RADAR: &str = "esphome_aabbcc000003";
    let radar = Fake::start(Setup::ld2450()).await;
    let dir = temp();
    let (endpoint, module) = start(&dir);
    let (mut core, _) = begin(&endpoint).await;
    let flow = core.add_form().await;
    let s = core
        .step(&flow, json!({"address": radar.host(), "key": "", "password": ""}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    let (_, added) = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == RADAR)
        .await;
    let dev = &added["added"][0];
    assert_eq!(dev["kind"], "motion_sensor");
    let parts: Vec<&str> = dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["presence", "target_1", "target_2", "target_3"]);
    assert_eq!(
        dev["parts"][1]["capabilities"][0],
        json!({"capability": "target_position", "values": ["speed", "field", "range"]})
    );
    core.wait("values.changed", |p| {
        reading(p, RADAR, "target_3", "target_position", "range").is_some_and(|r| r["data"] == 6.0)
            && reading(p, RADAR, "target_3", "target_position", "field").is_some_and(|r| r["data"] == 120.0)
    })
    .await;

    // Someone walks across, the radar reporting every 25 ms for a second.
    for i in 0..40u16 {
        let x = -1000.0 + 50.0 * f32::from(i);
        radar.change(|_| {
            vec![
                fake::sensor_state(key::radar(1, 0), x),
                fake::sensor_state(key::radar(1, 1), 2150.0),
                fake::sensor_state(key::radar(1, 2), -300.0),
            ]
        });
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (_, last) = core
        .wait("values.changed", |p| {
            reading(p, RADAR, "target_1", "target_position", "x").is_some_and(|r| r["data"] == 0.95)
        })
        .await;
    assert_eq!(
        reading(&last, RADAR, "target_1", "target_position", "y").unwrap()["data"],
        2.15
    );
    let batches = core
        .seen
        .iter()
        .filter(|(m, p)| {
            m == "values.changed" && reading(p, RADAR, "target_1", "target_position", "x").is_some()
        })
        .count();
    assert!(
        (4..=8).contains(&batches),
        "{batches} batches with a position in a second"
    );

    // The person leaves: no one, and no position.
    radar.change(|_| {
        vec![
            fake::sensor_unknown(key::radar(1, 0)),
            fake::sensor_unknown(key::radar(1, 1)),
        ]
    });
    let (_, gone) = core
        .wait("values.changed", |p| {
            reading(p, RADAR, "target_1", "target_position", "present").is_some_and(|r| r["data"] == false)
        })
        .await;
    assert_eq!(
        reading(&gone, RADAR, "target_1", "target_position", "x").unwrap()["data"],
        Value::Null
    );

    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(radar);
    let _ = std::fs::remove_dir_all(&dir);
}
