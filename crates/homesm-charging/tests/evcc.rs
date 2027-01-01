//! evcc end to end: a fake evcc on a local port answers `/api/state` with
//! a state in the shape evcc 0.210 gives it, takes the loadpoint requests and pushes
//! what changes on its WebSocket as evcc does (keys flattened). This test is
//! the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::{Arc, Mutex};

use common::{begin, command, start, stop};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

const STATE: &str = include_str!("fixtures/evcc_state.json");

#[derive(Clone)]
struct Shared {
    state: Arc<Mutex<Value>>,
    posted: Arc<Mutex<Vec<String>>>,
    push: broadcast::Sender<String>,
    stop: broadcast::Sender<()>,
}

struct Fake {
    port: u16,
    shared: Shared,
    server: tokio::task::JoinHandle<()>,
}

/// The whole state as evcc's WebSocket sends it to a new client: every key
/// flattened.
fn welcome(state: &Value) -> String {
    let mut m = Map::new();
    for (k, v) in state.as_object().unwrap() {
        if k == "loadpoints" {
            for (i, lp) in v.as_array().unwrap().iter().enumerate() {
                for (key, x) in lp.as_object().unwrap() {
                    m.insert(format!("loadpoints.{i}.{key}"), x.clone());
                }
            }
        } else {
            m.insert(k.clone(), v.clone());
        }
    }
    Value::Object(m).to_string()
}

async fn serve(stream: TcpStream, shared: Shared) {
    let mut peek = [0u8; 8];
    let Ok(n) = stream.peek(&mut peek).await else {
        return;
    };
    if peek[..n].starts_with(b"GET /ws") {
        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        let mut push = shared.push.subscribe();
        let mut stop = shared.stop.subscribe();
        let first = welcome(&shared.state.lock().unwrap());
        if ws.send(Message::text(first)).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                m = ws.next() => match m {
                    Some(Ok(_)) => {}
                    _ => return,
                },
                p = push.recv() => match p {
                    Ok(text) => {
                        if ws.send(Message::text(text)).await.is_err() {
                            return;
                        }
                    }
                    Err(_) => return,
                },
                _ = stop.recv() => return,
            }
        }
    }
    let mut stream = stream;
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") && buf.len() < 8192 {
        if stream.read(&mut byte).await.unwrap_or(0) == 0 {
            return;
        }
        buf.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let mut words = head.split_whitespace();
    let (method, path) = (
        words.next().unwrap_or("").to_owned(),
        words.next().unwrap_or("/").to_owned(),
    );
    let (status, body) = match (method.as_str(), path.as_str()) {
        ("GET", "/api/state") => ("200 OK", shared.state.lock().unwrap().to_string()),
        ("POST", p) if p.starts_with("/api/loadpoints/") => {
            shared.posted.lock().unwrap().push(p.to_owned());
            let parts: Vec<&str> = p.trim_start_matches("/api/loadpoints/").split('/').collect();
            let i: usize = parts[0].parse::<usize>().unwrap() - 1;
            let (key, val) = match parts[1] {
                "mode" => ("mode", json!(parts[2])),
                "maxcurrent" => ("maxCurrent", json!(parts[2].parse::<f64>().unwrap())),
                _ => ("", Value::Null),
            };
            if key.is_empty() {
                ("404 Not Found", "{}".to_owned())
            } else {
                shared.state.lock().unwrap()["loadpoints"][i][key] = val.clone();
                let _ = shared
                    .push
                    .send(json!({format!("loadpoints.{i}.{key}"): val}).to_string());
                ("200 OK", json!(val).to_string())
            }
        }
        _ => ("404 Not Found", "{}".to_owned()),
    };
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(answer.as_bytes()).await;
    let _ = stream.shutdown().await;
}

impl Fake {
    async fn start(port: u16, shared: Option<Shared>) -> Fake {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = shared.unwrap_or_else(|| Shared {
            state: Arc::new(Mutex::new(serde_json::from_str(STATE).unwrap())),
            posted: Arc::new(Mutex::new(Vec::new())),
            push: broadcast::channel(64).0,
            stop: broadcast::channel(4).0,
        });
        let s = shared.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve(stream, s.clone()));
            }
        });
        Fake { port, shared, server }
    }

    /// Someone changes the loadpoint in evcc's own page.
    fn change(&self, i: usize, key: &str, v: Value) {
        self.shared.state.lock().unwrap()["loadpoints"][i][key] = v.clone();
        let _ = self
            .shared
            .push
            .send(json!({format!("loadpoints.{i}.{key}"): v}).to_string());
    }

    /// The site changes: each key goes whole on the WebSocket, as evcc
    /// sends its `grid`, `pv` and `battery`.
    fn site(&self, keys: Value) {
        let mut state = self.shared.state.lock().unwrap();
        for (k, v) in keys.as_object().unwrap() {
            state[k] = v.clone();
        }
        let _ = self.shared.push.send(keys.to_string());
    }

    fn last_post(&self) -> String {
        self.shared
            .posted
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }

    fn stop(self) -> (u16, Shared) {
        self.server.abort();
        let _ = self.shared.stop.send(());
        (self.port, self.shared)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn an_evcc_gives_its_loadpoints_and_vehicles() {
    let fake = Fake::start(0, None).await;
    let dir = common::temp("evcc");
    let args = vec!["--ocpp-port".to_owned(), common::free_port().to_string()];
    let (endpoint, module) = start(&dir, args.clone());
    let (mut core, _) = begin(&endpoint).await;

    // Added by its address; a wrong one asks again.
    let s = core.ok("setup.start", json!({"flow": "evcc"})).await;
    assert_eq!(s["step"]["kind"], "form", "{s}");
    let flow = s["flow_id"].clone();
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"address": "127.0.0.1:1"}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "form", "{s}");
    assert!(s["step"]["text"].as_str().unwrap().contains("127.0.0.1:1"));
    let address = format!("127.0.0.1:{}", fake.port);
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"address": address}}),
        )
        .await;
    assert_eq!(s["step"]["kind"], "done", "{s}");
    assert_eq!(s["step"]["title"], "Added evcc “Home”");
    assert!(
        s["step"]["text"]
            .as_str()
            .unwrap()
            .starts_with("2 loadpoints and 2 vehicles")
    );

    // Its loadpoints and vehicles appear.
    let (_, added) = core
        .wait("inventory.changed", |p| {
            p["added"][0]["device"]
                .as_str()
                .is_some_and(|d| d.ends_with("_lp1"))
        })
        .await;
    let lp1 = added["added"][0]["device"].as_str().unwrap().to_owned();
    let site = lp1
        .trim_start_matches("evcc_")
        .trim_end_matches("_lp1")
        .to_owned();
    let car = format!("evcc_{site}_db_1");
    let zoe = format!("evcc_{site}_db_2");
    core.wait("inventory.changed", |p| p["added"][0]["device"] == car.as_str())
        .await;
    let online =
        |p: &Value| p["updated"][0]["device"] == lp1.as_str() && p["updated"][0]["availability"] == "online";
    core.wait("inventory.changed", online).await;
    core.reading(&lp1, "main", "state", |r| r["data"] == "charging")
        .await;
    core.reading(&lp1, "main", "power", |r| r["data"] == 7361.0).await;
    core.reading(&lp1, "main", "mode", |r| r["data"] == "pv").await;
    core.reading(&lp1, "main", "energy", |r| r["data"] == 1_523_400.0)
        .await;
    core.reading(&car, "main", "charge_level", |r| r["data"] == 54.0)
        .await;
    core.reading(&car, "main", "range", |r| r["data"] == 231_000.0)
        .await;
    core.reading(&car, "main", "charge_limit", |r| r["data"] == 80.0)
        .await;
    core.reading(&car, "main", "charging", |r| r["data"] == "charging")
        .await;
    core.reading(&zoe, "main", "charging", |r| r["data"] == "disconnected")
        .await;
    // The site is one device: its grid meter, solar meter, battery and the
    // home's use each a part of its own kind, in HomeSM's signs: returning
    // to the grid, producing, charging, the home using.
    let sd = format!("evcc_{site}_site");
    core.reading(&sd, "grid", "power", |r| r["data"] == -2498.7).await;
    core.reading(&sd, "grid", "imported", |r| r["data"] == 8_123_456.0)
        .await;
    core.reading(&sd, "grid", "exported", |r| r["data"] == 5_310_200.0)
        .await;
    core.reading(&sd, "pv1", "power", |r| r["data"] == -12_000.0)
        .await;
    core.reading(&sd, "pv1", "exported", |r| r["data"] == 21_345_700.0)
        .await;
    core.reading(&sd, "battery1", "power", |r| r["data"] == 1500.0)
        .await;
    core.reading(&sd, "battery1", "state", |r| r["data"] == "charging")
        .await;
    core.reading(&sd, "battery1", "level", |r| r["data"] == 54.0)
        .await;
    core.reading(&sd, "battery1", "capacity", |r| r["data"] == 13_500.0)
        .await;
    core.reading(&sd, "battery1", "imported", |r| r["data"] == 2_290_800.0)
        .await;
    // The home's use, the cars included: evcc's home power and what the
    // loadpoints charge.
    core.reading(&sd, "home", "power", |r| r["data"] == 8001.3).await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 5);
    let d = |id: &str| devices.iter().find(|d| d["device"] == id).unwrap().clone();
    assert_eq!(d(&lp1)["kind"], "ev_charger");
    assert_eq!(d(&lp1)["parts"][0]["label"], "Garage");
    assert_eq!(d(&lp1)["versions"]["software"], "0.320.0");
    assert_eq!(d(&car)["kind"], "car");
    assert_eq!(d(&car)["parts"][0]["label"], "ID.4");
    assert_eq!(d(&sd)["model"], "evcc site");
    let parts: Vec<(String, String, String)> = d(&sd)["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let s = |k: &str| p[k].as_str().unwrap_or_default().to_owned();
            (s("part"), s("kind"), s("label"))
        })
        .collect();
    let want = [
        ("grid", "grid_meter", "Grid"),
        ("pv1", "solar_inverter", "Roof"),
        ("battery1", "home_battery", "Garage battery"),
        ("home", "home_meter", "Home"),
    ];
    assert_eq!(
        parts,
        want.map(|(a, b, c)| (a.to_owned(), b.to_owned(), c.to_owned()))
    );

    // Night: drawing, nothing produced, the battery discharging, pushed.
    fake.site(json!({
        "grid": {"name": "grid", "power": 820.5, "energy": 8124.1, "returnEnergy": 5310.2},
        "pv": [{"name": "pv1", "title": "Roof", "power": 0, "energy": 21345.7}],
        "battery": {"power": 650, "soc": 40, "capacity": 13.5, "energy": 2101.0, "returnEnergy": 2290.8,
                    "devices": [{"name": "battery1", "title": "Garage battery", "power": 650, "soc": 40,
                                 "capacity": 13.5, "energy": 2101.0, "returnEnergy": 2290.8}]},
        "homePower": 1470.5
    }));
    core.reading(&sd, "grid", "power", |r| r["data"] == 820.5).await;
    core.reading(&sd, "grid", "imported", |r| r["data"] == 8_124_100.0)
        .await;
    core.reading(&sd, "pv1", "power", |r| r["data"] == 0.0).await;
    core.reading(&sd, "battery1", "power", |r| r["data"] == -650.0)
        .await;
    core.reading(&sd, "battery1", "state", |r| r["data"] == "discharging")
        .await;
    core.reading(&sd, "battery1", "exported", |r| r["data"] == 2_101_000.0)
        .await;
    core.reading(&sd, "home", "power", |r| r["data"] == 8831.7).await;
    // A battery evcc lists no more while the rest stays: its values are
    // unavailable, the device online; listed again, they come back.
    fake.site(json!({"battery": null}));
    core.reading(&sd, "battery1", "power", |r| r["data"].is_null())
        .await;
    core.reading(&sd, "battery1", "level", |r| r["data"].is_null())
        .await;
    fake.site(json!({
        "battery": {"power": 650, "soc": 40, "capacity": 13.5, "energy": 2101.0, "returnEnergy": 2290.8,
                    "devices": [{"name": "battery1", "title": "Garage battery", "power": 650, "soc": 40,
                                 "capacity": 13.5, "energy": 2101.0, "returnEnergy": 2290.8}]}
    }));
    core.reading(&sd, "battery1", "power", |r| r["data"] == -650.0)
        .await;
    assert!(
        !core.seen.iter().any(|(m, p)| m == "inventory.changed"
            && p["updated"].as_array().is_some_and(|u| u
                .iter()
                .any(|d| d["device"] == sd.as_str() && d["availability"] == "offline"))),
        "the site went offline for one battery"
    );
    // evcc starts again and has not read its meters yet: it lists none. The
    // site's device is kept, offline, and comes back with its values.
    let avail = |id: &str, a: &'static str| {
        let id = id.to_owned();
        move |p: &Value| {
            p["updated"].as_array().is_some_and(|u| {
                u.iter()
                    .any(|d| d["device"] == id.as_str() && d["availability"] == a)
            })
        }
    };
    fake.site(json!({"grid": null, "pv": [], "battery": null}));
    core.wait("inventory.changed", avail(&sd, "offline")).await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let ids: Vec<&str> = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&sd.as_str()));
    assert!(
        !core
            .seen
            .iter()
            .any(|(m, p)| m == "inventory.changed" && p["removed"].as_array().is_some_and(|r| !r.is_empty())),
        "a site device was removed"
    );
    fake.site(json!({
        "grid": {"name": "grid", "power": 820.5, "energy": 8124.1, "returnEnergy": 5310.2},
        "pv": [{"name": "pv1", "title": "Roof", "power": 0, "energy": 21345.7}],
        "battery": {"power": 650, "soc": 40, "capacity": 13.5, "energy": 2101.0, "returnEnergy": 2290.8,
                    "devices": [{"name": "battery1", "title": "Garage battery", "power": 650, "soc": 40,
                                 "capacity": 13.5, "energy": 2101.0, "returnEnergy": 2290.8}]}
    }));
    core.wait("inventory.changed", avail(&sd, "online")).await;
    core.reading(&sd, "grid", "power", |r| r["data"] == 820.5).await;
    core.reading(&sd, "battery1", "exported", |r| r["data"] == 2_101_000.0)
        .await;
    // A second solar meter evcc lists: a part of the site at once, online.
    fake.site(json!({"pv": [
        {"name": "pv1", "title": "Roof", "power": 0, "energy": 21345.7},
        {"name": "pv2", "title": "Garage roof", "power": 0, "energy": 1200.5}
    ]}));
    let has_pv2 = |d: &Value| {
        d["parts"]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|x| x["part"] == "pv2"))
    };
    let (_, updated) = core
        .wait("inventory.changed", |p| {
            p["updated"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["device"] == sd.as_str() && has_pv2(d)))
        })
        .await;
    let d = updated["updated"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == sd.as_str())
        .unwrap()
        .clone();
    assert_eq!(d["availability"], "online", "{d}");
    core.reading(&sd, "pv2", "exported", |r| r["data"] == 1_200_500.0)
        .await;
    // The site's device takes no commands.
    let charge = command("op_0", &sd, "battery1", "energy_storage", "charge", json!({}));
    assert_eq!(core.call("command", charge).await.unwrap_err().code, 1002);
    let h = core.ok("health", json!({})).await;
    let net = h["networks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == format!("evcc_{site}"))
        .unwrap()
        .clone();
    assert_eq!(net["state"], "running", "{h}");

    // The mode, the current limit, start and stop, each confirmed by what
    // evcc pushes after it.
    let set_mode = command(
        "op_1",
        &lp1,
        "main",
        "ev_charger",
        "set_mode",
        json!({"mode": "minpv"}),
    );
    core.ok("command", set_mode).await;
    assert_eq!(core.outcome("op_1").await["state"], "confirmed");
    assert_eq!(fake.last_post(), "/api/loadpoints/1/mode/minpv");
    core.reading(&lp1, "main", "mode", |r| r["data"] == "minpv").await;
    let limit = command(
        "op_2",
        &lp1,
        "main",
        "ev_charger",
        "set_current_limit",
        json!({"current_limit": 10}),
    );
    core.ok("command", limit).await;
    assert_eq!(core.outcome("op_2").await["state"], "confirmed");
    assert_eq!(fake.last_post(), "/api/loadpoints/1/maxcurrent/10");
    core.reading(&lp1, "main", "current_limit", |r| r["data"] == 10.0)
        .await;
    core.ok(
        "command",
        command("op_3", &lp1, "main", "ev_charger", "stop", json!({})),
    )
    .await;
    assert_eq!(core.outcome("op_3").await["state"], "confirmed");
    assert_eq!(fake.last_post(), "/api/loadpoints/1/mode/off");
    core.ok(
        "command",
        command("op_5", &lp1, "main", "ev_charger", "start", json!({})),
    )
    .await;
    assert_eq!(core.outcome("op_5").await["state"], "confirmed");
    assert_eq!(fake.last_post(), "/api/loadpoints/1/mode/now");

    // Refused before anything is sent: below the catalogue's 6 A, a mode
    // evcc does not have, a command a car in evcc does not take.
    let low = command(
        "op_6",
        &lp1,
        "main",
        "ev_charger",
        "set_current_limit",
        json!({"current_limit": 5}),
    );
    assert_eq!(core.call("command", low).await.unwrap_err().code, 1003);
    let fast = command(
        "op_7",
        &lp1,
        "main",
        "ev_charger",
        "set_mode",
        json!({"mode": "fast"}),
    );
    assert_eq!(core.call("command", fast).await.unwrap_err().code, 1003);
    let lock = command("op_8", &car, "main", "vehicle", "lock", json!({}));
    assert_eq!(core.call("command", lock).await.unwrap_err().code, 1002);
    let disable = command("op_9", &lp1, "main", "ev_charger", "disable", json!({}));
    assert_eq!(core.call("command", disable).await.unwrap_err().code, 1002);

    // The car stops drawing power: pushed, not polled.
    fake.change(0, "chargePower", json!(0));
    fake.change(0, "charging", json!(false));
    core.reading(&lp1, "main", "state", |r| r["data"] == "suspended_by_car")
        .await;
    core.reading(&lp1, "main", "power", |r| r["data"] == 0.0).await;
    core.reading(&car, "main", "charging", |r| r["data"] == "plugged")
        .await;
    // The home's use follows the car's charge.
    let sd_home = format!("evcc_{site}_site");
    core.reading(&sd_home, "home", "power", |r| r["data"] == 1470.5)
        .await;

    // evcc goes away: offline, and commands fail; it comes back by itself.
    let (port, shared) = fake.stop();
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == lp1.as_str() && p["updated"][0]["availability"] == "offline"
    })
    .await;
    // The site's devices too.
    let is = |id: &str, a: &'static str| {
        let id = id.to_owned();
        move |p: &Value| {
            p["updated"].as_array().is_some_and(|u| {
                u.iter()
                    .any(|d| d["device"] == id.as_str() && d["availability"] == a)
            })
        }
    };
    core.wait("inventory.changed", is(&sd, "offline")).await;
    core.ok(
        "command",
        command("op_10", &lp1, "main", "ev_charger", "stop", json!({})),
    )
    .await;
    assert_eq!(core.outcome("op_10").await["state"], "failed");
    let fake = Fake::start(port, Some(shared)).await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == lp1.as_str() && p["updated"][0]["availability"] == "online"
    })
    .await;
    // Back: the site's values go out again, totals with them.
    core.wait("inventory.changed", is(&sd, "online")).await;
    core.reading(&sd, "grid", "power", |r| r["data"] == 820.5).await;
    core.reading(&sd, "grid", "imported", |r| r["data"] == 8_124_100.0)
        .await;
    core.reading(&sd, "battery1", "state", |r| r["data"] == "discharging")
        .await;

    // evcc starts again without its battery: the battery's values are
    // unavailable as soon as evcc lists the rest, not kept as they were.
    let (port, shared) = fake.stop();
    core.wait("inventory.changed", is(&sd, "offline")).await;
    shared.state.lock().unwrap()["battery"] = Value::Null;
    let since = homesm_base::time::now_ms();
    let fake = Fake::start(port, Some(shared)).await;
    core.wait("inventory.changed", is(&sd, "online")).await;
    let unavailable = |r: &Value| r["data"].is_null() && r["at"].as_i64().is_some_and(|at| at >= since);
    core.reading(&sd, "battery1", "power", unavailable).await;
    core.reading(&sd, "battery1", "level", unavailable).await;
    core.reading(&sd, "grid", "power", |r| r["data"] == 820.5).await;

    // A vehicle removed stays away, also after the module starts again.
    core.ok("device.remove", json!({"device": zoe})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == zoe.as_str())
        .await;
    stop(core, module).await;
    let (endpoint, module) = start(&dir, args);
    let (mut core, inv) = begin(&endpoint).await;
    // At the module's start the site's device is as evcc is, unknown until
    // it answers, not offline.
    let site_now = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == sd.as_str())
        .map(|d| d["availability"].clone())
        .unwrap();
    assert_ne!(site_now, "offline", "{inv}");
    let ids: Vec<&str> = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&lp1.as_str()) && ids.contains(&car.as_str()));
    assert!(!ids.contains(&zoe.as_str()), "{ids:?}");
    // Online in the snapshot when it connected first, else soon after.
    let online = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["device"] == lp1.as_str() && d["availability"] == "online");
    if !online {
        core.wait("inventory.changed", |p| {
            p["updated"][0]["device"] == lp1.as_str() && p["updated"][0]["availability"] == "online"
        })
        .await;
    }

    // Once none of its devices is left, the evcc goes too.
    for id in [lp1.clone(), format!("evcc_{site}_lp2"), car.clone()] {
        core.ok("device.remove", json!({"device": id})).await;
    }
    // While one of its devices is left, the evcc stays.
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("data/charging.json")).unwrap()).unwrap();
    assert_eq!(file["evcc"].as_array().unwrap().len(), 1);
    core.ok("device.remove", json!({"device": sd.clone()})).await;
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("data/charging.json")).unwrap()).unwrap();
    assert_eq!(file["evcc"], json!([]));
    stop(core, module).await;
    drop(fake);
    let _ = std::fs::remove_dir_all(&dir);
}
