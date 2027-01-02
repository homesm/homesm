//! The Bluetooth module end to end with the simulated radio, which "hears"
//! a BTHome thermometer, an encrypted BTHome door sensor, an encrypted
//! Xiaomi thermometer, a RuuviTag, an iBeacon tag that changes its
//! address, a Govee thermometer that answers active scans only, and a
//! phone. This test is the core.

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
            let _ = tokio::time::timeout(Duration::from_secs(15), self.read()).await;
        }
    }

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// Listens in an "add" conversation and returns its flow id and the
    /// list of what was heard.
    async fn listen(&mut self) -> (String, Value) {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        assert_eq!(s["step"]["kind"], "progress");
        let flow = s["flow_id"].as_str().unwrap().to_owned();
        let f = flow.clone();
        let next = self.wait("setup.updated", |p| p["flow_id"] == f.as_str()).await;
        assert_eq!(next["step"]["kind"], "choice", "{next:#}");
        (flow, next["step"].clone())
    }
}

fn start(dir: &Path) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    start_with(dir, &[])
}

fn start_with(dir: &Path, more: &[&str]) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "bluetooth");
    let mut rest: Vec<String> = vec!["--fake-radio".into(), "--listen-seconds".into(), "3".into()];
    rest.extend(more.iter().map(|s| s.to_string()));
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    (endpoint, tokio::spawn(homesm_bluetooth::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "bluetooth");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-bt-e2e-{}", homesm_base::ids::random(8)))
}

fn choice<'a>(list: &'a Value, id: &str) -> &'a Value {
    list["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no choice {id} in {list:#}"))
}

fn added(p: &Value, id: &str) -> bool {
    p["added"]
        .as_array()
        .is_some_and(|a| a.iter().any(|d| d["device"] == id))
        || p["updated"]
            .as_array()
            .is_some_and(|a| a.iter().any(|d| d["device"] == id))
}

fn dev_in(p: &Value, id: &str) -> Value {
    [&p["added"], &p["updated"]]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .find(|d| d["device"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no {id} in {p:#}"))
}

fn reading(p: &Value, device: &str, cap: &str, value: &str) -> Option<Value> {
    p["readings"]
        .as_array()?
        .iter()
        .rfind(|r| r["device"] == device && r["capability"] == cap && r["value"] == value)
        .map(|r| r["data"].clone())
}

const BEACON: &str = "e2c56db5-dffb-48d2-b060-d0f5a71096e0:1:258";

#[tokio::test(flavor = "current_thread")]
async fn add_read_and_forget() {
    let dir = temp();
    std::fs::create_dir_all(dir.join("run")).unwrap();
    let (endpoint, task) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    assert!(inv["devices"].as_array().unwrap().is_empty());
    let mut health = json!({});
    for _ in 0..30 {
        health = core.ok("health", json!({})).await;
        if health["state"] == "ok" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(health["state"], "ok", "{health:#}");

    // What is heard: every family, nothing of the phone.
    let (flow, list) = core.listen().await;
    let ids: Vec<&str> = list["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    for want in [
        "c:54:48:e6:8f:80:a5",
        "c:54:48:e6:8f:80:a6",
        "c:a4:c1:38:56:53:84",
        "c:cb:b8:33:4c:88:4f",
        "c:a4:c1:38:1a:2b:3c",
        &format!("c:{BEACON}"),
        "again",
    ] {
        assert!(ids.contains(&want), "{want} not in {ids:?}");
    }
    assert!(!ids.iter().any(|i| i.contains("5e:11")), "{ids:?}");
    let x = choice(&list, "c:a4:c1:38:56:53:84");
    assert_eq!(x["title"], "Xiaomi LYWSD03MMC");
    assert!(x["text"].as_str().unwrap().contains("its key is needed"), "{x:#}");
    let g = choice(&list, "c:a4:c1:38:1a:2b:3c");
    assert_eq!(g["title"], "Govee H5075");
    assert!(g["text"].as_str().unwrap().contains("20.4 °C"), "{g:#}");

    // A plain BTHome thermometer: added at once, then its readings.
    let done = core.step(&flow, json!({"choice": "c:54:48:e6:8f:80:a5"})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    let inv = core
        .wait("inventory.changed", |p| added(p, "bt_5448e68f80a5"))
        .await;
    let dev = dev_in(&inv, "bt_5448e68f80a5");
    assert_eq!(
        dev["identifiers"][0],
        json!({"scheme": "mac", "value": "54:48:e6:8f:80:a5"})
    );
    assert_eq!(dev["model"], "BTHome device ATC_8F80A5");
    assert!(dev.get("kind").is_none());
    let caps: Vec<&str> = dev["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    for c in [
        "battery",
        "humidity_measurement",
        "signal",
        "temperature_measurement",
    ] {
        assert!(caps.contains(&c), "{caps:?}");
    }
    let r = core
        .wait("values.changed", |p| {
            reading(p, "bt_5448e68f80a5", "temperature_measurement", "temperature").is_some()
        })
        .await;
    let t = reading(&r, "bt_5448e68f80a5", "temperature_measurement", "temperature").unwrap();
    assert!((21.0..23.0).contains(&t.as_f64().unwrap()), "{t}");

    // The encrypted Xiaomi thermometer: a wrong key, then the right one.
    let (flow, _) = core.listen().await;
    let form = core.step(&flow, json!({"choice": "c:a4:c1:38:56:53:84"})).await;
    assert_eq!(form["kind"], "form", "{form:#}");
    let wrong = core
        .step(&flow, json!({"key": "00d46f0b4ed6c1b7ad38ec8bf5ac07f4"}))
        .await;
    assert_eq!(wrong["kind"], "error", "{wrong:#}");
    assert_eq!(wrong["title"], "The key does not fit");
    let again = core.step(&flow, json!({})).await;
    assert_eq!(again["kind"], "form");
    let done = core
        .step(&flow, json!({"key": "B2D46F0B4ED6C1B7AD38EC8BF5AC07F4"}))
        .await;
    assert_eq!(done["kind"], "done", "{done:#}");
    let inv = core
        .wait("inventory.changed", |p| added(p, "bt_a4c138565384"))
        .await;
    let dev = dev_in(&inv, "bt_a4c138565384");
    assert_eq!(dev["kind"], "climate_sensor");
    assert_eq!(dev["maker"], "Xiaomi");
    core.wait("values.changed", |p| {
        reading(p, "bt_a4c138565384", "humidity_measurement", "humidity") == Some(json!(48.0))
    })
    .await;

    // The iBeacon tag, by its identity: present, with a distance, heard
    // from either address.
    let (flow, _) = core.listen().await;
    let done = core.step(&flow, json!({"choice": format!("c:{BEACON}")})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    let inv = core
        .wait("inventory.changed", |p| {
            p["added"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["kind"] == "tag"))
        })
        .await;
    let tag_id = inv["added"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["kind"] == "tag")
        .unwrap()["device"]
        .as_str()
        .unwrap()
        .to_owned();
    let tag = dev_in(&inv, &tag_id);
    assert!(tag_id.starts_with("ib_"));
    assert_eq!(tag["identifiers"][0]["value"], format!("ibeacon:{BEACON}"));
    let caps = tag["parts"][0]["capabilities"].to_string();
    assert!(caps.contains("presence") && caps.contains("distance"), "{caps}");
    let id = tag_id.clone();
    core.wait("values.changed", |p| {
        reading(p, &id, "presence", "present") == Some(json!(true))
    })
    .await;
    let id = tag_id.clone();
    core.wait("values.changed", |p| {
        reading(p, &id, "presence", "distance").is_some()
    })
    .await;

    // The Govee thermometer answers active scans only: while it is added
    // the module keeps scanning actively.
    let (flow, _) = core.listen().await;
    let done = core.step(&flow, json!({"choice": "c:a4:c1:38:1a:2b:3c"})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    core.wait("values.changed", |p| {
        reading(p, "bt_a4c1381a2b3c", "temperature_measurement", "temperature") == Some(json!(20.4))
    })
    .await;
    let health = core.ok("health", json!({})).await;
    assert!(
        health["detail"].as_str().unwrap().contains("actively"),
        "{health:#}"
    );

    // The encrypted BTHome door sensor reports when something happens, and
    // its button.
    let (flow, _) = core.listen().await;
    let form = core.step(&flow, json!({"choice": "c:54:48:e6:8f:80:a6"})).await;
    assert_eq!(form["kind"], "form");
    let done = core
        .step(&flow, json!({"key": "231d39c1d7cc1ab1aee224cd096db932"}))
        .await;
    assert_eq!(done["kind"], "done", "{done:#}");
    core.wait("values.changed", |p| {
        reading(p, "bt_5448e68f80a6", "contact", "open").is_some()
    })
    .await;
    let ev = core
        .wait("events", |p| {
            p["events"]
                .as_array()
                .is_some_and(|a| a.iter().any(|e| e["device"] == "bt_5448e68f80a6"))
        })
        .await;
    assert_eq!(ev["events"][0]["part"], "button_1");
    assert_eq!(ev["events"][0]["event"], "pressed");
    core.wait("inventory.changed", |p| {
        p["updated"].as_array().is_some_and(|a| {
            a.iter()
                .any(|d| d["device"] == "bt_5448e68f80a6" && d["parts"].to_string().contains("button_1"))
        })
    })
    .await;

    // The key conversation lists the devices with keys.
    let s = core.ok("setup.start", json!({"flow": "key"})).await;
    let keyed: Vec<String> = s["step"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(keyed.contains(&"bt_a4c138565384".to_owned()), "{keyed:?}");
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let form = core.step(&flow, json!({"choice": "bt_a4c138565384"})).await;
    assert_eq!(form["kind"], "form");
    let done = core
        .step(&flow, json!({"key": "b2d46f0b4ed6c1b7ad38ec8bf5ac07f4"}))
        .await;
    assert_eq!(done["kind"], "done", "{done:#}");

    // Commands are refused; a backup holds the file; removal.
    let e = core
        .call(
            "command",
            json!({"op": "o1", "device": "bt_5448e68f80a5", "part": "main", "capability": "signal",
                   "command": "x", "args": {}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    let folder = dir.join("backup");
    std::fs::create_dir_all(&folder).unwrap();
    let b = core
        .ok("backup", json!({"folder": folder.to_string_lossy()}))
        .await;
    assert!(b["files"].to_string().contains("bluetooth.json"), "{b:#}");
    core.ok("device.remove", json!({"device": "bt_5448e68f80a5"}))
        .await;
    core.wait("inventory.changed", |p| {
        p["removed"]
            .as_array()
            .is_some_and(|r| r.iter().any(|d| d == "bt_5448e68f80a5"))
    })
    .await;
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;

    // After a restart the added devices are back, keys and all.
    let (endpoint, task) = start(&dir);
    let (mut core, inv) = begin(&endpoint).await;
    let ids: Vec<&str> = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 4, "{ids:?}");
    assert!(!ids.contains(&"bt_5448e68f80a5"));
    core.wait("values.changed", |p| {
        reading(p, "bt_a4c138565384", "temperature_measurement", "temperature").is_some()
    })
    .await;
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn switchbot_sensors() {
    let dir = temp();
    std::fs::create_dir_all(dir.join("run")).unwrap();
    let (endpoint, task) = start(&dir);
    let (mut core, _) = begin(&endpoint).await;

    // Heard while listening (an active scan): the Meter and the contact
    // sensor with what they report, the Bot as not read here.
    let (flow, list) = core.listen().await;
    let m = choice(&list, "c:da:2c:1e:b1:86:41");
    assert_eq!(m["title"], "SwitchBot Meter");
    assert!(m["text"].as_str().unwrap().contains("44 % humidity"), "{m:#}");
    let c = choice(&list, "c:e7:20:31:42:53:64");
    assert_eq!(c["title"], "SwitchBot Contact Sensor");
    let b = choice(&list, "c:fd:60:30:55:92:57");
    assert!(
        b["text"].as_str().unwrap().contains("moved over a connection"),
        "{b:#}"
    );

    // The Meter: a thermometer of SwitchBot's.
    let done = core.step(&flow, json!({"choice": "c:da:2c:1e:b1:86:41"})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    let inv = core
        .wait("inventory.changed", |p| added(p, "bt_da2c1eb18641"))
        .await;
    let dev = dev_in(&inv, "bt_da2c1eb18641");
    assert_eq!(dev["maker"], "SwitchBot");
    assert_eq!(dev["model"], "Meter");
    assert_eq!(dev["kind"], "climate_sensor");
    core.wait("values.changed", |p| {
        reading(p, "bt_da2c1eb18641", "humidity_measurement", "humidity") == Some(json!(44.0))
    })
    .await;
    let r = core
        .wait("values.changed", |p| {
            reading(p, "bt_da2c1eb18641", "temperature_measurement", "temperature").is_some()
        })
        .await;
    let t = reading(&r, "bt_da2c1eb18641", "temperature_measurement", "temperature").unwrap();
    assert!((21.0..24.0).contains(&t.as_f64().unwrap()), "{t}");

    // The contact sensor: a door that opens and closes.
    let (flow, _) = core.listen().await;
    let done = core.step(&flow, json!({"choice": "c:e7:20:31:42:53:64"})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    let inv = core
        .wait("inventory.changed", |p| added(p, "bt_e72031425364"))
        .await;
    let dev = dev_in(&inv, "bt_e72031425364");
    assert_eq!(dev["kind"], "contact_sensor");
    let r = core
        .wait("values.changed", |p| {
            reading(p, "bt_e72031425364", "contact", "open").is_some()
        })
        .await;
    let first = reading(&r, "bt_e72031425364", "contact", "open").unwrap();
    core.wait("values.changed", |p| {
        reading(p, "bt_e72031425364", "contact", "open").is_some_and(|v| v != first)
    })
    .await;
    // A battery of 70 %.
    core.wait("values.changed", |p| {
        reading(p, "bt_e72031425364", "battery", "level") == Some(json!(70.0))
    })
    .await;

    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- proxies

use base64::prelude::{BASE64_STANDARD, Engine};
use homesm_esphome::bluetooth::{feature, raw_advertisements_message};
use homesm_esphome::fake::{Fake, KEY_BASE64, Setup};
use homesm_esphome::proto::id;

/// A BTHome thermometer heard only through the proxies.
const PROXIED: u64 = 0xA4C1_3800_0001;
/// The simulated radio's BTHome thermometer, also heard by a proxy.
const BTHOME: u64 = 0x5448_E68F_80A5;

/// A raw advertisement of a BTHome thermometer: flags, its name, and
/// service data 0xFCD2 with a packet id and a temperature.
fn bthome_raw(packet: u8, hundredths: u16) -> Vec<u8> {
    let t = hundredths.to_le_bytes();
    let mut v = vec![0x02, 0x01, 0x06, 0x0A, 0x09];
    v.extend_from_slice(b"PX-sensor");
    v.extend_from_slice(&[0x09, 0x16, 0xD2, 0xFC, 0x40, 0x00, packet, 0x02, t[0], t[1]]);
    v
}

async fn proxy_fake(setup: Setup) -> Fake {
    let f = Fake::start(setup).await;
    f.change(|s| {
        s.proxy_features = feature::PASSIVE_SCAN | feature::RAW_ADVERTISEMENTS | feature::STATE_AND_MODE;
        s.scan_active = false;
        s.scan_configured_active = false;
        Vec::new()
    });
    f
}

fn count(f: &Fake, t: u32) -> usize {
    f.received().iter().filter(|(x, _)| *x == t).count()
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{what} did not happen");
}

async fn health_says(core: &mut Core, words: &str) -> Value {
    let mut h = json!({});
    for _ in 0..100 {
        h = core.ok("health", json!({})).await;
        if h["detail"].as_str().is_some_and(|d| d.contains(words)) {
            return h;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("health never said {words:?}: {h:#}");
}

#[tokio::test(flavor = "current_thread")]
async fn heard_through_proxies() {
    // The hub's own proxy (the factory key) and an ESP32 proxy with a key.
    let hub = proxy_fake(Setup {
        name: "rtos-smhub-123456".into(),
        key: Some(*b"TestingTRNGEncryptionKey12345678"),
        mac: "5A:C6:A5:12:34:56".into(),
        ..Setup::encrypted()
    })
    .await;
    let esp = proxy_fake(Setup::encrypted()).await;
    let dir = temp();
    std::fs::create_dir_all(dir.join("run")).unwrap();
    let hub_host = hub.host();
    let (endpoint, task) = start_with(&dir, &["--hub-proxy", &hub_host]);
    let mut core = Core::connect(&endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert!(h["module"]["setup"].to_string().contains("\"proxy\""), "{h:#}");
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    let h = health_says(
        &mut core,
        "on simulated, and through the hub's own Bluetooth proxy; 0 devices.",
    )
    .await;
    assert_eq!(h["state"], "ok", "{h:#}");
    // One Bluetooth network, heard through the hub's own proxy.
    assert_eq!(h["networks"][0]["type"], "bluetooth", "{h:#}");
    assert_eq!(h["networks"][0]["state"], "running", "{h:#}");
    assert!(
        h["networks"][0]["radios"].as_array().is_some_and(|r| r
            .iter()
            .any(|r| r["title"] == "The SMHUB's own Bluetooth proxy" && r["state"] == "running")),
        "{h:#}"
    );
    until("the hub's proxy subscribed, raw", || {
        hub.last(id::SUBSCRIBE_BLUETOOTH_ADVERTISEMENTS).as_deref() == Some(&[0x08, 0x01][..])
    })
    .await;

    // "Bluetooth proxies": add the ESP32 by address, with its key.
    let s = core.ok("setup.start", json!({"flow": "proxy"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    choice(&s["step"], "p:hub");
    let searching = core.step(&flow, json!({"choice": "add"})).await;
    assert_eq!(searching["kind"], "progress", "{searching:#}");
    let f = flow.clone();
    let found = core.wait("setup.updated", |p| p["flow_id"] == f.as_str()).await;
    choice(&found["step"], "address");
    let form = core.step(&flow, json!({"choice": "address"})).await;
    assert_eq!(form["kind"], "form", "{form:#}");
    let again = core
        .step(&flow, json!({"address": esp.host(), "key": "AQID"}))
        .await;
    assert_eq!(again["kind"], "form", "a short key: {again:#}");
    let other = BASE64_STANDARD.encode([7u8; 32]);
    let wrong = core
        .step(&flow, json!({"address": esp.host(), "key": other}))
        .await;
    assert_eq!(wrong["kind"], "error", "{wrong:#}");
    assert!(
        wrong["text"].as_str().unwrap().contains("refused the key"),
        "{wrong:#}"
    );
    let form = core.step(&flow, json!({})).await;
    assert_eq!(form["kind"], "form");
    let done = core
        .step(&flow, json!({"address": esp.host(), "key": KEY_BASE64}))
        .await;
    assert_eq!(done["kind"], "done", "{done:#}");
    assert_eq!(done["title"], "Listening through Test node");
    health_says(&mut core, "through 2 Bluetooth proxies").await;

    // Both proxies hear the thermometer, the ESP32 the stronger; the hub's
    // proxy also hears the simulated radio's thermometer, louder than it.
    let (hub_push, esp_push) = (hub.shared.push.clone(), esp.shared.push.clone());
    let pusher = tokio::spawn(async move {
        for n in (0..=u8::MAX).cycle() {
            let a = bthome_raw(n, 2150);
            let b = bthome_raw(n, 2200);
            let m = raw_advertisements_message(&[(PROXIED, -80, &a), (BTHOME, -30, &b)]);
            let _ = hub_push.send(vec![(id::BLUETOOTH_RAW_ADVERTISEMENTS, m)]);
            let m = raw_advertisements_message(&[(PROXIED, -60, &a)]);
            let _ = esp_push.send(vec![(id::BLUETOOTH_RAW_ADVERTISEMENTS, m)]);
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });

    // Listening asks the ESP32 to scan actively; the hub's own is left alone.
    let (flow, list) = core.listen().await;
    let modes: Vec<Vec<u8>> = esp
        .received()
        .into_iter()
        .filter(|(t, _)| *t == id::BLUETOOTH_SCANNER_SET_MODE)
        .map(|(_, d)| d)
        .collect();
    assert_eq!(
        modes.first().map(Vec::as_slice),
        Some(&[0x08, 0x01][..]),
        "{modes:?}"
    );
    assert_eq!(count(&hub, id::BLUETOOTH_SCANNER_SET_MODE), 0);
    let c = choice(&list, "c:a4:c1:38:00:00:01");
    assert_eq!(c["title"], "BTHome device “PX-sensor”");
    let text = c["text"].as_str().unwrap();
    assert!(text.contains("-60 dBm through test-node-enc"), "{c:#}");
    assert!(text.contains("21.5 °C"), "{c:#}");
    let done = core.step(&flow, json!({"choice": "c:a4:c1:38:00:00:01"})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    core.wait("inventory.changed", |p| added(p, "bt_a4c138000001"))
        .await;
    let t = core
        .wait("values.changed", |p| {
            reading(p, "bt_a4c138000001", "temperature_measurement", "temperature").is_some()
        })
        .await;
    assert_eq!(
        reading(&t, "bt_a4c138000001", "temperature_measurement", "temperature"),
        Some(json!(21.5))
    );
    // The listening is over: the ESP32 gets its own mode back.
    until("the ESP32's configured mode given back", || {
        esp.last(id::BLUETOOTH_SCANNER_SET_MODE).as_deref() == Some(&[][..])
    })
    .await;

    // The simulated radio's thermometer, added: its signal is the
    // strongest of the radios that hear it, the hub's proxy's.
    let (flow, _) = core.listen().await;
    let done = core.step(&flow, json!({"choice": "c:54:48:e6:8f:80:a5"})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    core.wait("values.changed", |p| {
        reading(p, "bt_5448e68f80a5", "signal", "strength") == Some(json!(-30.0))
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    assert_eq!(
        inv["devices"].as_array().unwrap().len(),
        2,
        "one device each: {inv:#}"
    );

    // Remove the ESP32; stop listening through the hub's own.
    let s = core.ok("setup.start", json!({"flow": "proxy"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let menu = core.step(&flow, json!({"choice": "p:px_aabbcc000002"})).await;
    choice(&menu, "remove");
    let done = core.step(&flow, json!({"choice": "remove"})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    until("the ESP32 unsubscribed", || {
        count(&esp, id::UNSUBSCRIBE_BLUETOOTH_ADVERTISEMENTS) == 1
    })
    .await;
    let s = core.ok("setup.start", json!({"flow": "proxy"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.step(&flow, json!({"choice": "p:hub"})).await;
    let done = core.step(&flow, json!({"choice": "off"})).await;
    assert_eq!(done["kind"], "done", "{done:#}");
    let h = health_says(&mut core, "simulated").await;
    assert!(!h["detail"].as_str().unwrap().contains("prox"), "{h:#}");
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;

    // After a restart: the hub's own stays off, the ESP32 removed.
    let hellos = count(&hub, id::HELLO_REQUEST);
    let file = std::fs::read_to_string(dir.join("data").join("bluetooth.json")).unwrap();
    assert!(file.contains("\"off\": true") && !file.contains("px_"), "{file}");
    let (endpoint, task) = start_with(&dir, &["--hub-proxy", &hub_host]);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 2);
    health_says(&mut core, "simulated").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(count(&hub, id::HELLO_REQUEST), hellos);
    pusher.abort();
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let _ = std::fs::remove_dir_all(&dir);
}
