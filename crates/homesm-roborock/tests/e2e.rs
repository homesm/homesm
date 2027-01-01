//! The Roborock module end to end, against fakes on this machine written
//! apart from the module: Roborock's account server and IoT API (plain
//! HTTP; the Hawk signature checked), its MQTT broker (plain TCP, MQTT
//! 3.1.1; the login checked), and two robots: one answering at home on
//! 127.0.0.2, one reached only through the broker. Their messages are
//! framed here with this file's own AES, MD5 and CRC. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use base64::Engine;
use homesm_mqtt::{ConnAck, Packet, Properties, Publish, QoS, SubAck, Version, decode, encode, frame_len};
use homesm_oauth::testing::{Answer, Core, Fake, Seen, args, reading, temp};
use md5::{Digest, Md5};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const EMAIL: &str = "anna@example.com";
const U: &str = "2Gh4AbCdEfGh";
const S: &str = "Xy12Zw";
const H: &str = "hhhhKey";
const K: &str = "kKey9";
const HOME_ROBOT: &str = "robotHome01";
const CLOUD_ROBOT: &str = "robotCloud02";
const HOME_KEY: &str = "qWKYcdQWrbm9hPqe";
const CLOUD_KEY: &str = "Zx9Yw8Vu7Ts6Rq5P";

// ------------------------------------------------------------ framing, apart

fn md5_hex(s: &str) -> String {
    Md5::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn msg_key(ts: u32, local: &str) -> [u8; 16] {
    let h = format!("{ts:08x}");
    let b = h.as_bytes();
    let order: Vec<u8> = [5, 6, 3, 7, 1, 2, 0, 4].iter().map(|&i| b[i]).collect();
    let mut m = Md5::new();
    m.update(&order);
    m.update(local.as_bytes());
    m.update(b"TXdfu$jyZ#TZHsg4");
    m.finalize().into()
}

fn seal(protocol: u16, seq: u32, payload: Option<&[u8]>, local: &str) -> Vec<u8> {
    let ts = 1_800_000_123u32;
    let mut out = b"1.0".to_vec();
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&777u32.to_be_bytes());
    out.extend_from_slice(&ts.to_be_bytes());
    out.extend_from_slice(&protocol.to_be_bytes());
    if let Some(p) = payload {
        let c = Aes128::new(&msg_key(ts, local).into());
        let pad = 16 - p.len() % 16;
        let mut d = p.to_vec();
        d.extend(std::iter::repeat_n(pad as u8, pad));
        for block in d.as_chunks_mut::<16>().0 {
            c.encrypt_block(block.into());
        }
        out.extend_from_slice(&(d.len() as u16).to_be_bytes());
        out.extend_from_slice(&d);
    }
    let crc = homesm_modkit::https::crc32(&out);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

/// A message's protocol and its payload in clear.
fn open(b: &[u8], local: &str) -> (u16, Option<Vec<u8>>) {
    assert_eq!(&b[..3], b"1.0");
    let ts = u32::from_be_bytes([b[11], b[12], b[13], b[14]]);
    let proto = u16::from_be_bytes([b[15], b[16]]);
    if b.len() <= 21 {
        return (proto, None);
    }
    let len = u16::from_be_bytes([b[17], b[18]]) as usize;
    let end = 19 + len;
    let crc = u32::from_be_bytes([b[end], b[end + 1], b[end + 2], b[end + 3]]);
    assert_eq!(crc, homesm_modkit::https::crc32(&b[..end]), "the module's CRC");
    let c = Aes128::new(&msg_key(ts, local).into());
    let mut d = b[19..end].to_vec();
    for block in d.as_chunks_mut::<16>().0 {
        c.decrypt_block(block.into());
    }
    let pad = *d.last().unwrap() as usize;
    d.truncate(d.len() - pad);
    (proto, Some(d))
}

// ------------------------------------------------------------ the robots

struct Robot {
    key: &'static str,
    status: Value,
    consumable: Value,
    mapping: Value,
    ip: &'static str,
    /// Requests heard: method, params, at home.
    calls: Vec<(String, Value, bool)>,
}

#[derive(Default)]
struct World {
    robots: HashMap<String, Robot>,
    clients: Vec<mpsc::Sender<Vec<u8>>>,
    logins: Vec<(String, String)>,
    topics: Vec<String>,
    hellos: usize,
}

fn user() -> String {
    md5_hex(&format!("{U}:{K}"))[2..10].to_owned()
}

impl World {
    /// Answers a request; the data points it changes are pushed.
    fn handle(&mut self, duid: &str, method: &str, params: &Value, at_home: bool) -> Result<Value, Value> {
        let r = self.robots.get_mut(duid).unwrap();
        r.calls.push((method.to_owned(), params.clone(), at_home));
        let mut push = Vec::new();
        let result = match method {
            "get_status" => Ok(json!([r.status])),
            "get_consumable" => Ok(json!([r.consumable])),
            "get_room_mapping" => Ok(r.mapping.clone()),
            "get_network_info" => {
                Ok(json!({"ssid": "home", "ip": r.ip, "mac": "b0:4a:39:00:00:01", "rssi": -51}))
            }
            "find_me" => Ok(json!(["ok"])),
            "app_start" => {
                push.push((121, json!(5)));
                Ok(json!(["ok"]))
            }
            "app_pause" => {
                push.push((121, json!(10)));
                Ok(json!(["ok"]))
            }
            "app_charge" => {
                push.push((121, json!(6)));
                Ok(json!(["ok"]))
            }
            "app_segment_clean" => {
                push.push((121, json!(18)));
                Ok(json!(["ok"]))
            }
            "set_custom_mode" => {
                push.push((123, params[0].clone()));
                Ok(json!(["ok"]))
            }
            "set_water_box_custom_mode" => {
                push.push((124, params[0].clone()));
                Ok(json!(["ok"]))
            }
            _ => Err(json!({"code": -10000, "message": "unknown method"})),
        };
        self.push(duid, push);
        result
    }

    /// Changes data points and pushes them through the broker.
    fn push(&mut self, duid: &str, items: Vec<(u32, Value)>) {
        if items.is_empty() {
            return;
        }
        let r = self.robots.get_mut(duid).unwrap();
        let mut dps = serde_json::Map::new();
        for (code, v) in items {
            let key = match code {
                120 => "error_code",
                121 => "state",
                122 => "battery",
                123 => "fan_power",
                124 => "water_box_mode",
                _ => continue,
            };
            r.status[key] = v.clone();
            dps.insert(code.to_string(), v);
        }
        let payload = json!({"dps": dps, "t": 1_800_000_123}).to_string();
        let frame = seal(102, 1, Some(payload.as_bytes()), r.key);
        let topic = format!("rr/m/o/{U}/{}/{duid}", user());
        let b = publish_bytes(&topic, &frame);
        self.clients.retain(|c| c.try_send(b.clone()).is_ok());
    }
}

fn answer(id: u64, result: Result<Value, Value>) -> Vec<u8> {
    let inner = match result {
        Ok(r) => json!({"id": id, "result": r}),
        Err(e) => json!({"id": id, "error": e}),
    };
    json!({"t": 1_800_000_123, "dps": {"102": inner.to_string()}})
        .to_string()
        .into_bytes()
}

fn request_of(payload: &[u8]) -> (u64, String, Value) {
    let v: Value = serde_json::from_slice(payload).unwrap();
    let inner: Value = serde_json::from_str(v["dps"]["101"].as_str().unwrap()).unwrap();
    (
        inner["id"].as_u64().unwrap(),
        inner["method"].as_str().unwrap().to_owned(),
        inner["params"].clone(),
    )
}

// ------------------------------------------------------------ the broker

async fn broker() -> (u16, Arc<Mutex<World>>) {
    let world = Arc::new(Mutex::new(World::default()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let w = world.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            tokio::spawn(broker_client(s, w.clone()));
        }
    });
    (port, world)
}

/// A message published at QoS 0, as the broker writes it.
fn publish_bytes(topic: &str, payload: &[u8]) -> Vec<u8> {
    let p = Publish {
        dup: false,
        qos: QoS::AtMostOnce,
        retain: false,
        topic,
        packet_id: 0,
        properties: Properties::default(),
        payload,
    };
    let mut out = Vec::new();
    encode(&Packet::Publish(p), Version::V311, &mut out).unwrap();
    out
}

async fn broker_client(mut s: TcpStream, world: Arc<Mutex<World>>) {
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = loop {
            match frame_len(&buf, 1 << 20) {
                Ok(Some(n)) if n <= buf.len() => break n,
                Ok(_) => {}
                Err(_) => return,
            }
            tokio::select! {
                r = s.read(&mut chunk) => match r {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                },
                Some(out) = rx.recv() => {
                    if s.write_all(&out).await.is_err() { return; }
                }
            }
        };
        // CONNECT is read without a version; the rest as 3.1.1.
        let version = if buf[0] >> 4 == 1 {
            None
        } else {
            Some(Version::V311)
        };
        let mut out = Vec::new();
        match decode(&buf[..n], version) {
            Ok(Packet::Connect(c)) => {
                let username = c.username.unwrap_or_default().to_owned();
                let password = String::from_utf8_lossy(c.password.unwrap_or_default()).into_owned();
                world
                    .lock()
                    .unwrap()
                    .logins
                    .push((username.clone(), password.clone()));
                let ok = username == user() && password == md5_hex(&format!("{S}:{K}"))[16..];
                let ack = ConnAck {
                    session_present: false,
                    code: if ok { 0 } else { 4 },
                    properties: Properties::default(),
                };
                encode(&Packet::ConnAck(ack), Version::V311, &mut out).unwrap();
                if ok {
                    world.lock().unwrap().clients.push(tx.clone());
                }
            }
            Ok(Packet::Subscribe(sub)) => {
                world
                    .lock()
                    .unwrap()
                    .topics
                    .extend(sub.filters.iter().map(|f| f.filter.to_owned()));
                let codes = vec![0u8; sub.filters.len()];
                let ack = SubAck {
                    packet_id: sub.packet_id,
                    properties: Properties::default(),
                    codes: &codes,
                };
                encode(&Packet::SubAck(ack), Version::V311, &mut out).unwrap();
            }
            Ok(Packet::PingReq) => encode(&Packet::PingResp, Version::V311, &mut out).unwrap(),
            Ok(Packet::Publish(p)) => {
                let duid = p.topic.rsplit('/').next().unwrap().to_owned();
                assert_eq!(p.topic, format!("rr/m/i/{U}/{}/{duid}", user()));
                let mut w = world.lock().unwrap();
                let key = w.robots[&duid].key;
                let (proto, payload) = open(p.payload, key);
                assert_eq!(proto, 101, "a request through the cloud");
                let (id, method, params) = request_of(&payload.unwrap());
                let res = w.handle(&duid, &method, &params, false);
                let frame = seal(102, 2, Some(&answer(id, res)), key);
                out = publish_bytes(&format!("rr/m/o/{U}/{}/{duid}", user()), &frame);
            }
            Ok(_) => {}
            Err(_) => return,
        }
        buf.drain(..n);
        if !out.is_empty() && s.write_all(&out).await.is_err() {
            return;
        }
    }
}

// ------------------------------------------------------------ a robot at home

async fn at_home(world: Arc<Mutex<World>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.2:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let w = world.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = match s.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                    while buf.len() >= 4 {
                        let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
                        if buf.len() < 4 + len {
                            break;
                        }
                        let frame: Vec<u8> = buf.drain(..4 + len).skip(4).collect();
                        let (proto, payload) = open(&frame, HOME_KEY);
                        let reply = match proto {
                            0 => {
                                w.lock().unwrap().hellos += 1;
                                seal(1, 1, None, HOME_KEY)
                            }
                            2 => seal(3, 2, None, HOME_KEY),
                            4 => {
                                let (id, method, params) = request_of(&payload.unwrap());
                                let res = w.lock().unwrap().handle(HOME_ROBOT, &method, &params, true);
                                seal(102, 3, Some(&answer(id, res)), HOME_KEY)
                            }
                            p => panic!("protocol {p} at home"),
                        };
                        let mut out = (reply.len() as u32).to_be_bytes().to_vec();
                        out.extend_from_slice(&reply);
                        if s.write_all(&out).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    port
}

// ------------------------------------------------------------ the cloud

fn hawk_ok(r: &Seen) -> bool {
    let Some(h) = r.header("authorization").and_then(|h| h.strip_prefix("Hawk ")) else {
        return false;
    };
    let field = |name: &str| {
        h.split(',')
            .find_map(|p| {
                p.trim()
                    .strip_prefix(&format!("{name}=\""))
                    .map(|v| v.trim_end_matches('"').to_owned())
            })
            .unwrap_or_default()
    };
    let pre = format!(
        "{}:{}:{}:{}:{}::",
        field("id"),
        field("s"),
        field("nonce"),
        field("ts"),
        md5_hex(r.path())
    );
    let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, H.as_bytes());
    let mac = base64::engine::general_purpose::STANDARD
        .encode(aws_lc_rs::hmac::sign(&key, pre.as_bytes()).as_ref());
    field("id") == U && field("s") == S && field("mac") == mac
}

fn ok(data: Value) -> Answer {
    Answer::json(200, json!({"code": 200, "msg": "success", "data": data}))
}

fn cloud_handler(url: Arc<Mutex<String>>, broker: u16) -> impl Fn(&Seen) -> Answer + Send + Sync {
    move |r: &Seen| {
        let base = url.lock().unwrap().clone();
        match r.path() {
            "/api/v1/getUrlByEmail" => {
                assert_eq!(r.query("email").as_deref(), Some(EMAIL));
                ok(json!({"url": base, "countrycode": "44", "country": "GB"}))
            }
            "/api/v1/sendEmailCode" => {
                assert_eq!(r.query("username").as_deref(), Some(EMAIL));
                assert_eq!(r.query("type").as_deref(), Some("auth"));
                assert_eq!(r.header("header_clientid").map(str::len), Some(24));
                ok(Value::Null)
            }
            "/api/v1/loginWithCode" => {
                assert_eq!(r.query("verifycodetype").as_deref(), Some("AUTH_EMAIL_CODE"));
                if r.query("verifycode").as_deref() != Some("123456") {
                    return Answer::json(
                        200,
                        json!({"code": 2018, "msg": "verification code is wrong", "data": null}),
                    );
                }
                ok(
                    json!({"uid": 1, "token": "rr-token-1", "rruid": "rr6a1b", "region": "eu", "nickname": "Anna",
                    "rriot": {"u": U, "s": S, "h": H, "k": K,
                        "r": {"r": "EU", "a": base, "m": format!("tcp://127.0.0.1:{broker}"), "l": "https://wood-eu.example"}}}),
                )
            }
            "/api/v1/getHomeDetail" => {
                assert_eq!(r.header("authorization"), Some("rr-token-1"));
                ok(json!({"id": 9, "name": "Home", "rrHomeId": 1234}))
            }
            "/user/homes/1234" => {
                if !hawk_ok(r) {
                    return Answer::json(401, json!({"success": false, "msg": "bad signature"}));
                }
                let device = |duid: &str, name: &str, key: &str, product: &str, pv: &str| json!({"duid": duid, "name": name, "localKey": key, "productId": product, "fv": "02.29.02", "pv": pv, "online": true});
                Answer::json(
                    200,
                    json!({"success": true, "result": {
                        "id": 1234, "name": "Home",
                        "products": [
                            {"id": "p1", "name": "Roborock S7", "model": "roborock.vacuum.a15", "category": "robot.vacuum.cleaner"},
                            {"id": "p2", "name": "Roborock Dyad", "model": "roborock.wetdryvac.a56", "category": "roborock.wetdryvac"}
                        ],
                        "devices": [
                            device(HOME_ROBOT, "Upstairs", HOME_KEY, "p1", "1.0"),
                            device(CLOUD_ROBOT, "Downstairs", CLOUD_KEY, "p1", "1.0"),
                            device("dyad03", "Wet-dry vacuum", "abcdabcdabcdabcd", "p2", "A01")
                        ],
                        "receivedDevices": [],
                        "rooms": [{"id": 101, "name": "Kitchen"}, {"id": 102, "name": "Hall"}]
                    }}),
                )
            }
            _ => Answer::json(404, json!({"code": 404, "msg": "not in this fake"})),
        }
    }
}

// ------------------------------------------------------------ the test

fn robots() -> HashMap<String, Robot> {
    let consumable = json!({"main_brush_work_time": 540000, "side_brush_work_time": 72000, "filter_work_time": 27000, "sensor_dirty_time": 3600});
    HashMap::from([
        (
            HOME_ROBOT.to_owned(),
            Robot {
                key: HOME_KEY,
                status: json!({"state": 8, "battery": 100, "error_code": 0, "fan_power": 102, "water_box_mode": 201, "mop_mode": 300}),
                consumable: consumable.clone(),
                mapping: json!([[16, "101"], [17, "102"]]),
                ip: "127.0.0.2",
                calls: Vec::new(),
            },
        ),
        (
            CLOUD_ROBOT.to_owned(),
            Robot {
                key: CLOUD_KEY,
                status: json!({"state": 8, "battery": 64, "error_code": 0, "fan_power": 102}),
                consumable,
                mapping: json!([[16, "101"]]),
                ip: "127.0.0.3",
                calls: Vec::new(),
            },
        ),
    ])
}

/// Waits until the last reading of a value is `want`.
async fn value(core: &mut Core, device: &str, part: &str, value: &str, want: Value) {
    let last = |core: &Core| {
        core.seen("values.changed")
            .iter()
            .rev()
            .find_map(|p| reading(p, device, part, value).map(|r| r["data"].clone()))
    };
    for _ in 0..200 {
        if last(core).as_ref() == Some(&want) {
            return;
        }
        core.settle(100).await;
    }
    panic!("{device} {part} {value} is {:?}, not {want}", last(core));
}

fn module_args(dir: &std::path::Path, api: &str, port: u16) -> homesm_modkit::Args {
    args(
        dir,
        "roborock",
        &["--api-url", api, "--device-port", &port.to_string()],
    )
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_signs_in_and_runs_the_robots() {
    let (broker_port, world) = broker().await;
    world.lock().unwrap().robots = robots();
    let home_port = at_home(world.clone()).await;
    let url = Arc::new(Mutex::new(String::new()));
    let fake = Fake::start(cloud_handler(url.clone(), broker_port)).await;
    *url.lock().unwrap() = fake.url.clone();

    let dir = temp("roborock");
    let a = module_args(&dir, &fake.url, home_port);
    let endpoint = a.endpoint.clone();
    let module = tokio::spawn(homesm_roborock::run(a));
    let (mut core, _) = Core::begin(&endpoint, "roborock").await;

    // Signing in: the address, a wrong code, the right one.
    let (flow, step) = core.start_flow("sign_in").await;
    assert_eq!(step["kind"], "form");
    assert!(step["form"]["properties"]["email"].is_object());
    let step = core.step_through(&flow, json!({"email": EMAIL})).await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(step["text"].as_str().unwrap().contains(EMAIL));
    let step = core.step_through(&flow, json!({"code": "000000"})).await;
    assert!(step["text"].as_str().unwrap().contains("not right"), "{step}");
    let step = core.step_through(&flow, json!({"code": "123456"})).await;
    assert_eq!(step["kind"], "done", "{step}");
    assert!(
        step["text"].as_str().unwrap().contains("2 robot vacuums"),
        "{step}"
    );

    // Two robots with their names once; the wet-dry vacuum is not one.
    let added = core
        .wait("inventory.changed", |p| {
            p["added"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["device"] == HOME_ROBOT))
        })
        .await;
    let d = &added["added"][0];
    assert_eq!(d["kind"], "vacuum");
    assert_eq!(d["maker"], "Roborock");
    assert_eq!(d["model"], "Roborock S7");
    assert_eq!(d["suggested_name"], "Upstairs");
    core.wait("inventory.changed", |p| {
        p["added"]
            .as_array()
            .is_some_and(|a| a.iter().any(|d| d["device"] == CLOUD_ROBOT))
    })
    .await;

    // The broker: logged in with the account's keys, subscribed to both.
    for _ in 0..100 {
        if world.lock().unwrap().topics.len() >= 2 {
            break;
        }
        core.settle(100).await;
    }
    let topics = world.lock().unwrap().topics.clone();
    assert!(
        topics.contains(&format!("rr/m/o/{U}/{}/{HOME_ROBOT}", user())),
        "{topics:?}"
    );
    assert!(topics.contains(&format!("rr/m/o/{U}/{}/{CLOUD_ROBOT}", user())));

    // The robot at home is greeted there and read; its rooms and levels come.
    value(&mut core, HOME_ROBOT, "main", "state", json!("docked")).await;
    value(&mut core, HOME_ROBOT, "main", "fan_speed", json!("Balanced")).await;
    value(&mut core, HOME_ROBOT, "main", "water_level", json!("Low")).await;
    value(&mut core, HOME_ROBOT, "main", "mop_mode", json!("Standard")).await;
    value(&mut core, HOME_ROBOT, "main", "level", json!(100.0)).await;
    value(&mut core, HOME_ROBOT, "main_brush", "level", json!(50.0)).await;
    value(&mut core, HOME_ROBOT, "side_brush", "level", json!(90.0)).await;
    value(&mut core, HOME_ROBOT, "filter", "level", json!(95.0)).await;
    value(&mut core, HOME_ROBOT, "sensors", "level", json!(97.0)).await;
    core.wait("inventory.changed", |p| {
        p["updated"].as_array().is_some_and(|a| {
            a.iter().any(|d| {
                d["device"] == HOME_ROBOT
                    && d["parts"][0]["capabilities"][0]["limits"]["room"]["options"]
                        == json!(["Kitchen", "Hall"])
            })
        })
    })
    .await;
    // Read through the cloud until its own connection stands, which may come after.
    for _ in 0..100 {
        if world.lock().unwrap().hellos >= 1 {
            break;
        }
        core.settle(100).await;
    }
    assert!(world.lock().unwrap().hellos >= 1);
    // The other is read through the cloud.
    value(&mut core, CLOUD_ROBOT, "main", "state", json!("docked")).await;
    value(&mut core, CLOUD_ROBOT, "main", "level", json!(64.0)).await;

    // Secrets apart and private; no names or keys in robots.json.
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains(HOME_KEY) && secrets.contains("rr-token-1"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let robots_file = std::fs::read_to_string(dir.join("data/robots.json")).unwrap();
    assert!(!robots_file.contains("Upstairs") && !robots_file.contains(HOME_KEY));

    // Commands at home, each confirmed by the robot's state.
    let o = core
        .command(HOME_ROBOT, "main", "vacuum", "start", json!({}))
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert!(o["evidence"].as_str().unwrap().contains("at home"), "{o}");
    value(&mut core, HOME_ROBOT, "main", "state", json!("cleaning")).await;
    let o = core
        .command(HOME_ROBOT, "main", "vacuum", "pause", json!({}))
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    let o = core
        .command(
            HOME_ROBOT,
            "main",
            "vacuum",
            "clean_rooms",
            json!({"rooms": "kitchen, Hall"}),
        )
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    let seg = world.lock().unwrap().robots[HOME_ROBOT]
        .calls
        .iter()
        .rev()
        .find(|c| c.0 == "app_segment_clean")
        .cloned()
        .unwrap();
    assert_eq!(seg.1, json!([{"segments": [16, 17]}]));
    assert!(seg.2, "sent at home");
    let o = core
        .command(
            HOME_ROBOT,
            "main",
            "vacuum",
            "set_water_level",
            json!({"water_level": "High"}),
        )
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    value(&mut core, HOME_ROBOT, "main", "water_level", json!("High")).await;
    let o = core
        .command(HOME_ROBOT, "main", "identify", "identify", json!({}))
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert!(o["evidence"].as_str().unwrap().contains("acknowledged"), "{o}");
    let o = core
        .command(HOME_ROBOT, "main", "vacuum", "return_to_dock", json!({}))
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    value(&mut core, HOME_ROBOT, "main", "state", json!("returning")).await;

    // Through the cloud for the robot not reached at home.
    let o = core
        .command(
            CLOUD_ROBOT,
            "main",
            "vacuum",
            "set_fan_speed",
            json!({"fan_speed": "Turbo"}),
        )
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert!(o["evidence"].as_str().unwrap().contains("cloud"), "{o}");
    value(&mut core, CLOUD_ROBOT, "main", "fan_speed", json!("Turbo")).await;
    assert!(
        world.lock().unwrap().robots[CLOUD_ROBOT]
            .calls
            .iter()
            .any(|c| c.0 == "set_custom_mode" && c.1 == json!([103]) && !c.2)
    );

    // Refusals.
    assert_eq!(
        core.refused(
            HOME_ROBOT,
            "main",
            "vacuum",
            "clean_rooms",
            json!({"rooms": "Garage"})
        )
        .await,
        1003
    );
    assert_eq!(
        core.refused(
            HOME_ROBOT,
            "main",
            "vacuum",
            "set_fan_speed",
            json!({"fan_speed": "Ludicrous"})
        )
        .await,
        1003
    );
    assert_eq!(
        core.refused(
            CLOUD_ROBOT,
            "main",
            "vacuum",
            "set_mop_mode",
            json!({"mop_mode": "Deep"})
        )
        .await,
        1002
    );
    assert_eq!(
        core.refused(HOME_ROBOT, "filter", "vacuum", "start", json!({}))
            .await,
        1002
    );
    assert_eq!(
        core.refused("nope", "main", "vacuum", "start", json!({})).await,
        1001
    );

    // A robot stuck: its push says so, and its status is read again.
    world
        .lock()
        .unwrap()
        .push(CLOUD_ROBOT, vec![(120, json!(5)), (121, json!(12))]);
    value(&mut core, CLOUD_ROBOT, "main", "state", json!("error")).await;
    value(
        &mut core,
        CLOUD_ROBOT,
        "main",
        "error",
        json!("Main brush jammed"),
    )
    .await;

    // A restart: the robots are back at once, without names.
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), module).await;
    let a = module_args(&dir, &fake.url, home_port);
    let module = tokio::spawn(homesm_roborock::run(a));
    let (mut core, inv) = Core::begin(&endpoint, "roborock").await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2, "{inv}");
    assert!(devices.iter().all(|d| d.get("suggested_name").is_none()));
    // Read again at home after the start, in the snapshot or after it.
    let mut state = Value::Null;
    for _ in 0..100 {
        let snap = core.ok("values.snapshot", json!({})).await;
        if let Some(r) = reading(&snap, HOME_ROBOT, "main", "state") {
            state = r["data"].clone();
            break;
        }
        core.settle(100).await;
    }
    assert_eq!(state, json!("returning"));

    // Signing out forgets them.
    let (flow, step) = core.start_flow("sign_out").await;
    assert_eq!(step["kind"], "choice");
    let step = core.step(&flow, json!({"choice": "sign_out"})).await;
    assert_eq!(step["kind"], "done");
    core.wait("inventory.changed", |p| {
        p["removed"].as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!secrets.contains("rr-token-1") && !secrets.contains(HOME_KEY));
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
