//! The Tuya module end to end against fakes on this machine: Tuya's
//! device-sharing API, its push service, and devices speaking the local
//! protocol 3.3, 3.4 and 3.5 on 127.0.0.2 to 127.0.0.4. This test is the
//! core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fake;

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

use fake::{Api, ApiState, Broker, Device, V};

const PLUG: &str = "bfplug33aaaaaaaaaaaa";
const LIGHT: &str = "bflight34aaaaaaaaaaa";
const CURTAIN: &str = "bfcurt35aaaaaaaaaaa";
const THERMO: &str = "bftherm00aaaaaaaaaa";
const SENSOR: &str = "bfsens00aaaaaaaaaaa";
const DOOR: &str = "bfdoor00aaaaaaaaaaa";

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
                panic!(
                    "no {method} as expected; seen {:#?}",
                    self.seen.iter().rev().take(20).collect::<Vec<_>>()
                );
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), self.read()).await;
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

    /// A reading in any `values.changed` seen so far, or still to come.
    async fn reading(&mut self, device: &str, value: &str, data: Value) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let found = self.seen.iter().any(|(m, p)| {
                m == "values.changed"
                    && p["readings"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["device"] == device && r["value"] == value && r["data"] == data)
            });
            if found {
                return;
            }
            if tokio::time::Instant::now() > deadline {
                panic!(
                    "no reading {device} {value} {data}; seen {:#?}",
                    self.seen.iter().rev().take(10).collect::<Vec<_>>()
                );
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), self.read()).await;
        }
    }

    async fn snapshot_value(&mut self, device: &str, value: &str) -> Value {
        let v = self.ok("values.snapshot", json!({})).await;
        v["readings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["device"] == device && r["value"] == value)
            .map(|r| r["data"].clone())
            .unwrap_or(Value::Null)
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

    async fn command(
        &mut self,
        op: &str,
        device: &str,
        part: &str,
        cap: &str,
        cmd: &str,
        args: Value,
    ) -> Value {
        self.ok(
            "command",
            json!({"op": op, "device": device, "part": part, "capability": cap, "command": cmd, "args": args,
                   "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}}),
        )
        .await;
        self.wait("operation.updated", |p| p["op"] == op).await
    }

    async fn inventory(&mut self) -> Vec<Value> {
        self.ok("inventory.snapshot", json!({})).await["devices"]
            .as_array()
            .unwrap()
            .clone()
    }
}

fn home_detail(h: &Value) -> String {
    h["networks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == "tuya_home")
        .unwrap()["detail"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn spec(list: &[(&str, &str, &str, bool)]) -> Value {
    let item = |(c, t, v, _): &(&str, &str, &str, bool)| json!({"code": c, "type": t, "values": v});
    json!({
        "functions": list.iter().filter(|x| x.3).map(item).collect::<Vec<_>>(),
        "status": list.iter().map(item).collect::<Vec<_>>(),
    })
}

fn rel(list: &[(u64, &str, &str, bool)], enums: Value) -> Value {
    let r: Vec<Value> = list
        .iter()
        .map(|(dp, code, conv, local)| {
            let mut m = json!({"dpId": dp, "statusCode": code, "supportLocal": local, "valueConvert": conv, "valueType": "x",
                               "statusFormat": format!("{{\"{code}\":\"$\"}}"), "valueDesc": "{}"});
            if *conv == "enum" {
                m["enumMappingMap"] = enums[*code].clone();
            }
            m
        })
        .collect();
    json!({"productKey": "pk", "dpStatusRelationDTOS": r})
}

fn device(id: &str, cat: &str, name: &str, key: &str, sub: bool, status: Value) -> Value {
    let st: Vec<Value> = status
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| json!({"code": k, "value": v}))
        .collect();
    json!({"id": id, "name": name, "local_key": key, "category": cat, "product_id": format!("p_{cat}"),
           "product_name": format!("Product {cat}"), "sub": sub, "online": true, "status": st, "uuid": id, "ip": "203.0.113.5"})
}

const INT1: &str = r#"{"unit":"W","min":0,"max":80000,"scale":1,"step":1}"#;

fn api_state(mqtt_port: u16) -> ApiState {
    let mut s = ApiState {
        client_id: "test-client".into(),
        schema: "test-schema".into(),
        expire_s: 30,
        mqtt_port,
        ..ApiState::default()
    };
    s.devices = vec![
        device(
            PLUG,
            "cz",
            "Kettle plug",
            "plugkey000000001",
            false,
            json!({"switch_1": false, "cur_power": 0, "add_ele": 0}),
        ),
        device(
            LIGHT,
            "dj",
            "Desk lamp",
            "lightkey00000001",
            false,
            json!({"switch_led": true, "work_mode": "white", "bright_value_v2": 1000}),
        ),
        device(
            CURTAIN,
            "cl",
            "Curtain",
            "curtkey000000001",
            false,
            json!({"percent_state": 100}),
        ),
        device(
            THERMO,
            "wk",
            "Hall thermostat",
            "thermkey00000001",
            false,
            json!({"switch": true, "mode": "manual", "temp_set": 200, "temp_current": 195}),
        ),
        device(
            SENSOR,
            "wsdcg",
            "Bedroom sensor",
            "",
            true,
            json!({"va_temperature": 210, "va_humidity": 45, "battery_percentage": 80}),
        ),
    ];
    s.specs.insert(
        PLUG.into(),
        spec(&[
            ("switch_1", "Boolean", "{}", true),
            (
                "add_ele",
                "Integer",
                r#"{"unit":"kW·h","min":0,"max":50000,"scale":3,"step":100}"#,
                false,
            ),
            (
                "cur_current",
                "Integer",
                r#"{"unit":"mA","min":0,"max":30000,"scale":0,"step":1}"#,
                false,
            ),
            ("cur_power", "Integer", INT1, false),
            (
                "cur_voltage",
                "Integer",
                r#"{"unit":"V","min":0,"max":5000,"scale":1,"step":1}"#,
                false,
            ),
        ]),
    );
    s.relations.insert(
        PLUG.into(),
        rel(
            &[
                (1, "switch_1", "default", true),
                (17, "add_ele", "default", true),
                (18, "cur_current", "default", true),
                (19, "cur_power", "default", true),
                (20, "cur_voltage", "default", true),
            ],
            json!({}),
        ),
    );
    s.specs.insert(
        LIGHT.into(),
        spec(&[
            ("switch_led", "Boolean", "{}", true),
            (
                "work_mode",
                "Enum",
                r#"{"range":["white","colour","scene","music"]}"#,
                true,
            ),
            (
                "bright_value_v2",
                "Integer",
                r#"{"min":10,"max":1000,"scale":0,"step":1}"#,
                true,
            ),
            (
                "temp_value_v2",
                "Integer",
                r#"{"min":0,"max":1000,"scale":0,"step":1}"#,
                true,
            ),
            (
                "colour_data_v2",
                "Json",
                r#"{"h":{"min":0,"max":360},"s":{"min":0,"max":1000},"v":{"min":0,"max":1000}}"#,
                true,
            ),
        ]),
    );
    s.relations.insert(
        LIGHT.into(),
        rel(
            &[
                (20, "switch_led", "default", true),
                (21, "work_mode", "default", true),
                (22, "bright_value_v2", "default", true),
                (23, "temp_value_v2", "default", true),
                (24, "colour_data_v2", "default", true),
            ],
            json!({}),
        ),
    );
    s.specs.insert(
        CURTAIN.into(),
        spec(&[
            ("control", "Enum", r#"{"range":["open","stop","close"]}"#, true),
            (
                "percent_control",
                "Integer",
                r#"{"unit":"%","min":0,"max":100,"scale":0,"step":1}"#,
                true,
            ),
            (
                "percent_state",
                "Integer",
                r#"{"unit":"%","min":0,"max":100,"scale":0,"step":1}"#,
                false,
            ),
        ]),
    );
    s.relations.insert(
        CURTAIN.into(),
        rel(
            &[
                (1, "control", "default", true),
                (2, "percent_control", "default", true),
                (3, "percent_state", "default", true),
            ],
            json!({}),
        ),
    );
    s.specs.insert(
        THERMO.into(),
        spec(&[
            ("switch", "Boolean", "{}", true),
            (
                "temp_set",
                "Integer",
                r#"{"unit":"℃","min":50,"max":350,"scale":1,"step":5}"#,
                true,
            ),
            (
                "temp_current",
                "Integer",
                r#"{"unit":"℃","min":-300,"max":1000,"scale":1,"step":1}"#,
                false,
            ),
            ("mode", "Enum", r#"{"range":["auto","manual"]}"#, true),
        ]),
    );
    s.relations.insert(THERMO.into(), rel(
        &[(1, "switch", "default", true), (2, "temp_set", "default", true), (3, "temp_current", "default", true), (4, "mode", "enum", true)],
        json!({"mode": {"0": {"code": "mode", "value": "auto"}, "1": {"code": "mode", "value": "manual"}}}),
    ));
    s.specs.insert(
        SENSOR.into(),
        spec(&[
            (
                "va_temperature",
                "Integer",
                r#"{"unit":"℃","min":-200,"max":600,"scale":1,"step":1}"#,
                false,
            ),
            (
                "va_humidity",
                "Integer",
                r#"{"unit":"%","min":0,"max":100,"scale":0,"step":1}"#,
                false,
            ),
            (
                "battery_percentage",
                "Integer",
                r#"{"unit":"%","min":0,"max":100,"scale":0,"step":1}"#,
                false,
            ),
        ]),
    );
    s.relations.insert(
        SENSOR.into(),
        rel(
            &[
                (1, "va_temperature", "default", false),
                (2, "va_humidity", "default", false),
                (4, "battery_percentage", "default", false),
            ],
            json!({}),
        ),
    );
    s
}

/// The "devices" behind the cloud: a command through the cloud is applied
/// and reported on the push service by local number, as Tuya does for
/// devices whose data points convert plainly.
fn cloud_devices(broker: &Broker, mut rx: tokio::sync::mpsc::UnboundedReceiver<(String, Value)>) {
    let state = broker.state.clone();
    tokio::spawn(async move {
        while let Some((id, commands)) = rx.recv().await {
            let table: &[(&str, u64)] = match id.as_str() {
                PLUG => &[("switch_1", 1)],
                THERMO => &[("switch", 1), ("temp_set", 2), ("mode", 4)],
                _ => &[],
            };
            let mut status = Vec::new();
            for c in commands.as_array().unwrap() {
                let code = c["code"].as_str().unwrap();
                let Some((_, dp)) = table.iter().find(|(k, _)| *k == code) else {
                    continue;
                };
                let value = match (code, c["value"].as_str()) {
                    ("mode", Some("auto")) => json!("0"),
                    ("mode", Some("manual")) => json!("1"),
                    _ => c["value"].clone(),
                };
                status.push(json!({"dpId": dp, "value": value, "t": 1}));
            }
            let msg = json!({"protocol": 4, "data": {"devId": id, "status": status}});
            let s = state.lock().unwrap();
            for c in &s.clients {
                let _ = c.send(Some((
                    format!("cloud/token/in/{id}/pen"),
                    msg.to_string().into_bytes(),
                )));
            }
        }
    });
}

fn start(
    dir: &Path,
    api: &Api,
    dev_port: u16,
    bport: u16,
    client: bool,
) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "tuya");
    let mut rest = vec![
        "--login-url".into(),
        api.url(),
        "--device-port".into(),
        dev_port.to_string(),
        "--broadcast-port".into(),
        bport.to_string(),
    ];
    if client {
        rest.extend([
            "--client-id".into(),
            "test-client".into(),
            "--schema".into(),
            "test-schema".into(),
        ]);
    }
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    (endpoint, tokio::spawn(homesm_tuya::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Vec<Value>) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "tuya");
    assert_eq!(h["module"]["offers"], json!(["setup"]));
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv["devices"].as_array().unwrap().clone())
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-tuya-e2e-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn signing_in_devices_at_home_and_through_the_cloud() {
    let dir = temp();
    let broker = Broker::start().await;
    let mut st = api_state(broker.port);
    let (report_tx, report_rx) = tokio::sync::mpsc::unbounded_channel();
    st.report = Some(report_tx);
    let api = Api::start(st).await;
    cloud_devices(&broker, report_rx);
    let dev_port = fake::free_device_port().await;
    let bport = fake::free_udp_port();
    let plug = Device::start(
        PLUG,
        "127.0.0.2",
        dev_port,
        V::V33,
        *b"plugkey000000001",
        json!({"1": false, "17": 0, "18": 0, "19": 0, "20": 2300}),
    )
    .await;
    let light = Device::start(
        LIGHT,
        "127.0.0.3",
        dev_port,
        V::V34,
        *b"lightkey00000001",
        json!({"20": true, "21": "white", "22": 1000, "23": 0, "24": "{\"h\":0,\"s\":0,\"v\":1000}"}),
    )
    .await;
    let curtain = Device::start(
        CURTAIN,
        "127.0.0.4",
        dev_port,
        V::V35,
        *b"curtkey000000001",
        json!({"1": "stop", "2": 100, "3": 100}),
    )
    .await;

    let (endpoint, task) = start(&dir, &api, dev_port, bport, true);
    let (mut core, inv) = begin(&endpoint).await;
    assert!(inv.is_empty());
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok");
    assert!(h["detail"].as_str().unwrap().contains("Not signed in"));

    // Signing in: the user code, then the code to scan.
    let s = core.ok("setup.start", json!({"flow": "sign_in"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "form");
    assert!(s["step"]["form"]["properties"]["user_code"].is_object());
    let again = core.step(&flow, json!({"user_code": "not a code!"})).await;
    assert_eq!(again["kind"], "form");
    assert!(again["text"].as_str().unwrap().contains("letters and digits"));
    let p = core.step(&flow, json!({"user_code": "abc123"})).await;
    assert_eq!(p["kind"], "progress");
    let scan = core.updated(&flow).await;
    assert_eq!(scan["kind"], "form");
    assert_eq!(scan["qr"]["text"], "tuyaSmart--qrLogin?token=QR1", "{scan}");
    assert!(scan["qr"]["caption"].as_str().unwrap().contains("Smart Life"));
    assert!(!scan["text"].as_str().unwrap().contains("token="), "{scan}");
    // Not scanned yet: a new code.
    assert_eq!(core.step(&flow, json!({})).await["kind"], "progress");
    let scan = core.updated(&flow).await;
    assert!(
        scan["text"]
            .as_str()
            .unwrap()
            .contains("not seen the code scanned"),
        "{scan}"
    );
    assert_eq!(scan["qr"]["text"], "tuyaSmart--qrLogin?token=QR2", "{scan}");
    api.state.lock().unwrap().scanned = true;
    assert_eq!(core.step(&flow, json!({})).await["kind"], "progress");
    assert_eq!(core.updated(&flow).await["title"], "Signed in");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert!(done["text"].as_str().unwrap().starts_with("5 devices found"));

    // The devices, with their kinds, parts and the app's names as suggestions.
    let inv = core.inventory().await;
    let get = |id: &str| {
        inv.iter()
            .find(|d| d["device"] == id)
            .unwrap_or_else(|| panic!("no {id} in {inv:?}"))
            .clone()
    };
    assert_eq!(get(PLUG)["kind"], "plug");
    assert_eq!(get(PLUG)["suggested_name"], "Kettle plug");
    assert_eq!(get(PLUG)["identifiers"][0]["value"], format!("tuya:{PLUG}"));
    let plug_dev = get(PLUG);
    let caps: Vec<&str> = plug_dev["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    assert_eq!(caps, ["onoff", "power_measurement", "energy_meter"]);
    assert_eq!(get(LIGHT)["kind"], "light");
    assert_eq!(get(CURTAIN)["kind"], "curtain");
    assert_eq!(get(THERMO)["kind"], "thermostat");
    assert_eq!(get(SENSOR)["kind"], "climate_sensor");
    assert_eq!(get(SENSOR)["model"], "Product wsdcg");

    // The token was renewed before its end (30 s); everything was signed.
    assert_eq!(api.count("/v1.0/m/token/RT1"), 1);
    assert_eq!(api.state.lock().unwrap().bad_signatures, 0);
    assert_eq!(api.count("/specifications"), 5);
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains("\"RT2\"") && secrets.contains("plugkey000000001"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let devices = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(
        !devices.contains("Kettle plug") && !devices.contains("plugkey"),
        "no names, no keys"
    );

    // Values from the list.
    assert_eq!(core.snapshot_value(THERMO, "setpoint").await, json!(20.0));
    assert_eq!(core.snapshot_value(THERMO, "temperature").await, json!(19.5));
    assert_eq!(core.snapshot_value(THERMO, "mode").await, json!("heat"));
    assert_eq!(core.snapshot_value(SENSOR, "temperature").await, json!(21.0));

    // The push service: its login and the topics.
    core.health_until(|h| {
        h["networks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == "tuya_push" && n["state"] == "running")
    })
    .await;
    assert_eq!(
        broker.state.lock().unwrap().logins[0],
        ("mqtt-client-1".into(), "mqtt-user".into(), "mqtt-pass".into())
    );
    let topics = broker.topics();
    let want = [
        "cloud/token/in/h1".to_owned(),
        format!("cloud/token/in/{PLUG}/pen"),
        format!("cloud/token/in/{SENSOR}/sta"),
    ];
    for t in &want {
        assert!(topics.iter().any(|x| x == t), "{t} in {topics:?}");
    }
    broker.publish(&format!("cloud/token/in/{SENSOR}/sta"),
        json!({"protocol": 4, "data": {"devId": SENSOR, "status": [{"code": "va_temperature", "value": 225, "t": 1}]}}));
    core.reading(SENSOR, "temperature", json!(22.5)).await;

    // At home: the plug (3.3) says where it is; it is connected and asked.
    plug.announce(bport).await;
    let h = core.health_until(|h| home_detail(h).starts_with("1 of 5")).await;
    assert_eq!(h["state"], "ok");
    let op = core
        .command("o1", PLUG, "main", "onoff", "turn_on", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(op["evidence"].as_str().unwrap().contains("at home"));
    {
        let s = plug.state.lock().unwrap();
        assert!(s.got.iter().any(|(c, _)| *c == 0x0a), "asked for its values");
        let (_, j) = s.got.iter().find(|(c, _)| *c == 0x07).unwrap();
        assert_eq!(j["dps"], json!({"1": true}));
        assert_eq!(j["devId"], PLUG);
    }
    assert!(
        api.state.lock().unwrap().commands.is_empty(),
        "nothing went through the cloud"
    );
    // Energy: increments the plug pushes are counted.
    plug.push(json!({"17": 5, "19": 1234}));
    core.reading(PLUG, "imported", json!(5.0)).await;
    core.reading(PLUG, "power", json!(123.4)).await;
    plug.push(json!({"17": 7}));
    core.reading(PLUG, "imported", json!(12.0)).await;

    // The light (3.4): the session key, then a level.
    light.announce(bport).await;
    core.health_until(|h| home_detail(h).starts_with("2 of 5")).await;
    let op = core
        .command("o2", LIGHT, "main", "level", "set_level", json!({"level": 50}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    {
        let s = light.state.lock().unwrap();
        assert!(s.got.iter().any(|(c, _)| *c == 0x10), "asked with DP_QUERY_NEW");
        let (_, j) = s.got.iter().find(|(c, _)| *c == 0x0d).unwrap();
        assert_eq!(j["protocol"], 5);
        assert_eq!(j["data"]["dps"], json!({"22": 505}));
    }
    core.reading(LIGHT, "level", json!(50.0)).await;

    // The curtain (3.5): GCM frames, a position.
    curtain.announce(bport).await;
    core.health_until(|h| home_detail(h).starts_with("3 of 5")).await;
    let op = core
        .command(
            "o3",
            CURTAIN,
            "main",
            "window_covering",
            "set_position",
            json!({"position": 30}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(
        curtain
            .state
            .lock()
            .unwrap()
            .got
            .iter()
            .find(|(c, _)| *c == 0x0d)
            .unwrap()
            .1["data"]["dps"],
        json!({"2": 30})
    );

    // The thermostat is not heard at home: through the cloud, confirmed by
    // the push service in local numbers (an enumeration by its table).
    let op = core
        .command(
            "o4",
            THERMO,
            "main",
            "thermostat",
            "set_setpoint",
            json!({"setpoint": 21.5}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(op["evidence"].as_str().unwrap().contains("Tuya's cloud"));
    let op = core
        .command(
            "o5",
            THERMO,
            "main",
            "thermostat",
            "set_mode",
            json!({"mode": "auto"}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    core.reading(THERMO, "mode", json!("auto")).await;
    {
        let s = api.state.lock().unwrap();
        assert!(
            s.commands
                .contains(&(THERMO.into(), json!({"code": "temp_set", "value": 215})))
        );
        assert!(
            s.commands
                .contains(&(THERMO.into(), json!({"code": "mode", "value": "auto"})))
        );
    }
    // Refused at once: out of range, a capability the part does not have.
    let e = core
        .call("command", json!({"op": "o6", "device": THERMO, "part": "main", "capability": "thermostat", "command": "set_setpoint",
                                "args": {"setpoint": 40}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call(
            "command",
            json!({"op": "o7", "device": SENSOR, "part": "main", "capability": "onoff", "command": "turn_on",
                                "args": {}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // The plug leaves the home network: the cloud takes over.
    plug.stop();
    core.health_until(|h| home_detail(h).starts_with("2 of 5")).await;
    let op = core
        .command("o8", PLUG, "main", "onoff", "turn_off", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(op["evidence"].as_str().unwrap().contains("Tuya's cloud"), "{op}");
    assert!(
        api.state
            .lock()
            .unwrap()
            .commands
            .contains(&(PLUG.into(), json!({"code": "switch_1", "value": false})))
    );

    // A device added in the app arrives by itself; one deleted leaves.
    {
        let mut s = api.state.lock().unwrap();
        s.devices.push(device(
            DOOR,
            "mcs",
            "Front door",
            "",
            true,
            json!({"doorcontact_state": true}),
        ));
        s.specs.insert(
            DOOR.into(),
            spec(&[("doorcontact_state", "Boolean", "{}", false)]),
        );
    }
    broker.publish(
        "cloud/token/in/h1",
        json!({"protocol": 20, "data": {"bizCode": "bindUser", "bizData": {"devId": DOOR}}}),
    );
    core.wait("inventory.changed", |p| {
        p["added"].as_array().is_some_and(|a| {
            a.iter()
                .any(|d| d["device"] == DOOR && d["kind"] == "contact_sensor")
        })
    })
    .await;
    core.reading(DOOR, "open", json!(true)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !broker
        .topics()
        .iter()
        .any(|t| *t == format!("cloud/token/in/{DOOR}/sta"))
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the new device's topic was subscribed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    api.state.lock().unwrap().devices.retain(|d| d["id"] != DOOR);
    broker.publish(
        "cloud/token/in/h1",
        json!({"protocol": 20, "data": {"bizCode": "delete", "bizData": {"devId": DOOR}}}),
    );
    core.wait("inventory.changed", |p| {
        p["removed"]
            .as_array()
            .is_some_and(|a| a.iter().any(|d| d == DOOR))
    })
    .await;
    // Offline, as the cloud says.
    broker.publish(
        &format!("cloud/token/in/{SENSOR}/sta"),
        json!({"protocol": 20, "data": {"bizCode": "offline", "bizData": {"devId": SENSOR}}}),
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let inv = core.inventory().await;
        if inv
            .iter()
            .any(|d| d["device"] == SENSOR && d["availability"] == "offline")
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the sensor went offline");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The push service breaks: connected again, and the list asked again
    // for what may have been missed.
    let lists = api.count("/ha/home/devices");
    broker.drop_clients();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while api.count("/ha/home/devices") == lists {
        assert!(tokio::time::Instant::now() < deadline, "the list was asked again");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(broker.state.lock().unwrap().logins.len() >= 2);

    // A backup.
    let folder = dir.join("backup");
    std::fs::create_dir_all(&folder).unwrap();
    let b = core
        .ok("backup", json!({"folder": folder.to_string_lossy()}))
        .await;
    let files: Vec<&str> = b["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"secrets.json") && files.contains(&"devices.json"),
        "{files:?}"
    );

    // A restart: the devices are back at once, without names; nothing is
    // asked about them again.
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let specs = api.count("/specifications");
    let (endpoint, task) = start(&dir, &api, dev_port, bport, true);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv.len(), 5, "{inv:?}");
    assert!(inv.iter().all(|d| d.get("suggested_name").is_none()));
    assert_eq!(
        core.snapshot_value(PLUG, "imported").await,
        json!(12.0),
        "the counted energy is kept"
    );
    core.health_until(|h| {
        h["networks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == "tuya_push" && n["state"] == "running")
    })
    .await;
    assert_eq!(api.count("/specifications"), specs);

    // Signing out: the devices leave, the tokens are gone.
    let s = core.ok("setup.start", json!({"flow": "sign_out"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "choice");
    assert_eq!(
        core.step(&flow, json!({"choice": "sign_out"})).await["kind"],
        "progress"
    );
    assert_eq!(core.updated(&flow).await["kind"], "done");
    assert!(api.state.lock().unwrap().signed_out);
    assert!(core.inventory().await.is_empty());
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!secrets.contains("AT2") && !secrets.contains("plugkey"));

    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    light.stop();
    curtain.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn without_a_client_id_signing_in_is_not_offered() {
    let dir = temp();
    let broker = Broker::start().await;
    let api = Api::start(api_state(broker.port)).await;
    let (endpoint, task) = start(
        &dir,
        &api,
        fake::free_device_port().await,
        fake::free_udp_port(),
        false,
    );
    let (mut core, _) = begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "sign_in"})).await;
    assert_eq!(s["step"]["kind"], "error");
    assert!(s["step"]["text"].as_str().unwrap().contains("client id"));
    assert!(api.state.lock().unwrap().log.is_empty(), "Tuya was not asked");
    // Commands with nothing to reach.
    let e = core
        .call(
            "command",
            json!({"op": "o1", "device": PLUG, "part": "main", "capability": "onoff", "command": "turn_on",
                                "args": {}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let _ = std::fs::remove_dir_all(dir);
}
