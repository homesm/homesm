//! End to end over HTTP: a fake Tasmota plug (the built-in description
//! `tasmota.plug_with_energy_http`), added through the set-up flow and
//! commanded, with the module started as the `homesm` program starts it.

// Test code may unwrap and panic (clippy.toml); clippy does not see the
// helpers of an integration test as tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const S: Duration = Duration::from_secs(5);

struct Plug {
    port: u16,
    on: Arc<AtomicBool>,
    requests: Arc<AtomicUsize>,
    /// Set: it closes every connection at once, a plug that is gone.
    gone: Arc<AtomicBool>,
}

/// A plug with Tasmota's HTTP interface, behind the web password `joker`.
async fn fake_plug() -> Plug {
    fake_plug_at("127.0.0.1:0").await
}

async fn fake_plug_at(bind: &str) -> Plug {
    let listener = TcpListener::bind(bind).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let on = Arc::new(AtomicBool::new(false));
    let requests = Arc::new(AtomicUsize::new(0));
    let gone = Arc::new(AtomicBool::new(false));
    let (state, count, away) = (on.clone(), requests.clone(), gone.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            if away.load(Ordering::SeqCst) {
                drop(s);
                continue;
            }
            let (state, count) = (state.clone(), count.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                count.fetch_add(1, Ordering::SeqCst);
                let head = String::from_utf8_lossy(&buf).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or_default().to_owned();
                // admin:joker
                let authorised = head.contains("Authorization: Basic YWRtaW46am9rZXI=")
                    || head.contains("authorization: Basic YWRtaW46am9rZXI=");
                let power = |on: bool| json!({"POWER": if on { "ON" } else { "OFF" }});
                let (status, body) = if !authorised {
                    (
                        "401 Unauthorized",
                        json!({"WARNING": "Need user=<username>&password=<password>"}),
                    )
                } else {
                    match path.as_str() {
                        "/cm?cmnd=Power" => ("200 OK", power(state.load(Ordering::SeqCst))),
                        "/cm?cmnd=Power%20On" => {
                            state.store(true, Ordering::SeqCst);
                            ("200 OK", power(true))
                        }
                        "/cm?cmnd=Power%20Off" => {
                            state.store(false, Ordering::SeqCst);
                            ("200 OK", power(false))
                        }
                        "/cm?cmnd=Power%20Toggle" => {
                            let now = !state.load(Ordering::SeqCst);
                            state.store(now, Ordering::SeqCst);
                            ("200 OK", power(now))
                        }
                        "/cm?cmnd=Status%208" => (
                            "200 OK",
                            json!({"StatusSNS": {"Time": "2026-11-07T22:00:00", "ENERGY": {
                                "Total": 1.234, "Yesterday": 0.2, "Today": 0.1,
                                "Power": 12.5, "Voltage": 230, "Current": 0.054
                            }}}),
                        ),
                        _ => ("404 Not Found", json!({})),
                    }
                };
                let body = body.to_string();
                let answer = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(answer.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    Plug {
        port,
        on,
        requests,
        gone,
    }
}

/// A server that answers every request with 200 and an empty JSON object.
async fn empty_server(bind: &str) -> u16 {
    let listener = TcpListener::bind(bind).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut chunk = [0u8; 1024];
                let _ = s.read(&mut chunk).await;
                let answer = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                let _ = s.write_all(answer.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    port
}

/// Over plain HTTP a device that does not answer is brought back at a new
/// address only when the description's polls read there: a plug that
/// refuses the sign-in there is not taken, and the device keeps its id.
#[tokio::test(flavor = "current_thread")]
async fn a_plain_http_plug_is_taken_at_a_new_address_only_when_its_polls_read() {
    let plug = fake_plug().await;
    let dir = common::temp_dir("http-moved");
    let text = include_str!("../../../contracts/examples/device-descriptions/tasmota-plug-http.device.yaml")
        .replace("id: tasmota.plug_with_energy_http", "id: test.fast_plug")
        .replace("model: Plug with energy monitoring", "model: Fast plug")
        .replace("every: PT30S", "every: PT1S");
    common::describe(&dir, "fast.device.yaml", &text);
    let (module, mut core) = common::start(&dir).await;
    core.open().await;
    let host = format!("127.0.0.1:{}", plug.port);
    let (_, done) = core
        .add("test.fast_plug", json!({"host": host, "password": "joker"}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let id = core.added(S).await["device"].as_str().unwrap().to_owned();

    plug.gone.store(true, Ordering::SeqCst);
    core.wait_for("offline", Duration::from_secs(20), |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(id)
            && n["params"]["updated"][0]["availability"] == "offline"
    })
    .await;
    let start = core
        .ok("setup.start", json!({"flow": "reconnect", "device": id}))
        .await;
    let flow = start["flow_id"].as_str().unwrap().to_owned();
    let form = core.step(&flow, json!({"choice": "address"})).await;
    assert_eq!(form["kind"], "form", "{form}");
    assert!(
        form["text"]
            .as_str()
            .unwrap()
            .contains("sends the device's sign-in to this address over plain HTTP"),
        "{form}"
    );
    // Something at the new address whose answers hold none of the values:
    // the device stays where it was.
    let stranger = empty_server("127.0.0.2:0").await;
    let refused = core
        .settled(&flow, json!({"host": format!("127.0.0.2:{stranger}")}))
        .await;
    assert_eq!(refused["kind"], "error", "{refused}");
    assert!(
        refused["text"].as_str().unwrap().contains("none of the values"),
        "{refused}"
    );
    let stored = |dir: &std::path::Path| -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join("data/devices.json")).unwrap()).unwrap()
    };
    assert_eq!(stored(&dir)["devices"][0]["settings"]["host"], json!(host));
    // The plug at a new address, whose polls read: taken, with its id.
    let form = core.step(&flow, json!({})).await;
    assert_eq!(form["kind"], "form", "{form}");
    let moved = fake_plug_at("127.0.0.3:0").await;
    let new_host = format!("127.0.0.3:{}", moved.port);
    let back = core.settled(&flow, json!({"host": new_host})).await;
    assert_eq!(back["kind"], "done", "{back}");
    assert_eq!(back["device"], json!(id));
    assert_eq!(stored(&dir)["devices"][0]["id"], json!(id));
    assert_eq!(stored(&dir)["devices"][0]["settings"]["host"], json!(new_host));
    assert!(moved.requests.load(Ordering::SeqCst) > 0);
    core.shutdown(module).await;
    let _ = std::fs::remove_dir_all(dir);
}

fn reading_data(r: &Value) -> &Value {
    &r["data"]
}

#[tokio::test(flavor = "current_thread")]
async fn a_tasmota_plug_over_http() {
    let plug = fake_plug().await;
    let dir = common::temp_dir("http");
    let (module, mut core) = common::start(&dir).await;
    let inventory = core.open().await;
    assert_eq!(inventory["devices"], json!([]));

    // The wrong password: the module says so and offers the way back.
    let host = format!("127.0.0.1:{}", plug.port);
    let (flow, step) = core
        .add(
            "tasmota.plug_with_energy_http",
            json!({"host": host, "password": "wrong"}),
        )
        .await;
    assert_eq!(step["kind"], "error", "{step}");
    assert!(step["text"].as_str().unwrap().contains("password"), "{step}");
    let back = core.ok("setup.step", json!({"flow_id": flow, "input": {}})).await;
    assert_eq!(back["step"]["kind"], "form");
    assert_eq!(back["step"]["form"]["properties"]["host"]["default"], host);
    let done = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"host": host, "password": "joker"}}),
        )
        .await;
    assert_eq!(done["step"]["kind"], "done", "{done}");

    // The device, its readings in the catalogue's units.
    let device = core.added(S).await;
    let id = device["device"].as_str().unwrap().to_owned();
    assert_eq!(device["description"], "tasmota.plug_with_energy_http");
    assert_eq!(device["kind"], "plug");
    assert_eq!(
        device["identifiers"][0],
        json!({"scheme": "ip", "value": "127.0.0.1"})
    );
    let caps = &device["parts"][0]["capabilities"];
    assert_eq!(caps[1]["capability"], "power_measurement");
    assert_eq!(caps[1]["values"], json!(["current", "voltage"]));
    assert_eq!(reading_data(&core.reading(&id, "on", S).await), &json!(false));
    assert_eq!(
        reading_data(&core.reading(&id, "imported", S).await),
        &json!(1234.0)
    );
    let snapshot = core.ok("values.snapshot", json!({"devices": [id]})).await;
    let power = snapshot["readings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["value"] == "power")
        .unwrap();
    assert_eq!(power["data"], json!(12.5));
    assert_eq!(power["quality"], "fresh");

    // A command: the plug's answer shows the new state.
    let accepted = core
        .command("op_1", &id, "main", "onoff", "turn_on", json!({}))
        .await
        .unwrap();
    assert_eq!(accepted["accepted"], true);
    let outcome = core.outcome("op_1", S).await;
    assert_eq!(outcome["state"], "confirmed", "{outcome}");
    assert_eq!(outcome["evidence"], "the device reported on = true");
    assert!(plug.on.load(Ordering::SeqCst));
    assert_eq!(reading_data(&core.reading(&id, "on", S).await), &json!(true));

    core.command("op_2", &id, "main", "onoff", "toggle", json!({}))
        .await
        .unwrap();
    assert_eq!(core.outcome("op_2", S).await["state"], "confirmed");
    assert!(!plug.on.load(Ordering::SeqCst));

    // Refused at once: a command the plug does not have, an unknown device.
    let e = core
        .command("op_3", &id, "main", "level", "set_level", json!({"level": 50}))
        .await
        .unwrap_err();
    assert_eq!(e["code"], 1002);
    let e = core
        .command("op_4", "dev_nope", "main", "onoff", "turn_on", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e["code"], 1001);
    let e = core
        .command("op_5", &id, "main", "onoff", "turn_on", json!({"speed": 2}))
        .await
        .unwrap_err();
    assert_eq!(e["code"], 1003);

    // The same plug twice is refused.
    let (_, again) = core
        .add(
            "tasmota.plug_with_energy_http",
            json!({"host": host, "password": "joker"}),
        )
        .await;
    assert_eq!(again["kind"], "error");
    assert!(again["text"].as_str().unwrap().contains("already added"));

    // A backup is a copy of the data folder.
    let backup_dir = dir.join("backup");
    let backup = core
        .ok("backup", json!({"folder": backup_dir.to_string_lossy()}))
        .await;
    assert!(
        backup["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "devices.json")
    );
    assert!(
        std::fs::read_to_string(backup_dir.join("devices.json"))
            .unwrap()
            .contains(&id)
    );

    // The module keeps the device across a restart, with the same id.
    core.shutdown(module).await;
    let polled = plug.requests.load(Ordering::SeqCst);
    let (module, mut core) = common::start(&dir).await;
    let inventory = core.open().await;
    assert_eq!(inventory["devices"][0]["device"], json!(id));
    // Polled again at once, before or after the core connected.
    let mut fresh = false;
    for _ in 0..50 {
        let snapshot = core.ok("values.snapshot", json!({})).await;
        fresh = snapshot["readings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["value"] == "power" && r["quality"] == "fresh");
        if fresh {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(fresh);
    assert!(plug.requests.load(Ordering::SeqCst) > polled);

    // Removed: gone from the inventory and from the file.
    core.ok("device.remove", json!({"device": id})).await;
    core.wait_for("removed", S, |n| {
        n["method"] == "inventory.changed" && n["params"]["removed"] == json!([id])
    })
    .await;
    let stored = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(!stored.contains(&id));
    core.shutdown(module).await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_device_that_does_not_answer_is_not_added() {
    // A port nobody listens on, held bound until the test ends.
    let (_closed, port) = common::closed_port();
    let dir = common::temp_dir("http-none");
    common::describe(
        &dir,
        "broken.device.yaml",
        "format: 1\nid: x.y\nmaker: X\nmodel: Y\nprotocol: http\nkind: toaster\nparts: []\n",
    );
    let (module, mut core) = common::start(&dir).await;
    core.open().await;
    let health = core.ok("health", json!({})).await;
    assert_eq!(health["state"], "degraded");
    assert!(
        health["detail"].as_str().unwrap().contains("broken.device.yaml"),
        "{health}"
    );
    let (flow, step) = core
        .add(
            "tasmota.plug_with_energy_http",
            json!({"host": format!("127.0.0.1:{port}")}),
        )
        .await;
    assert_eq!(step["kind"], "error");
    assert!(
        step["text"].as_str().unwrap().contains("Could not connect"),
        "{step}"
    );
    let back = core.ok("setup.step", json!({"flow_id": flow, "input": {}})).await;
    assert_eq!(back["step"]["kind"], "form");
    let e = core
        .call("setup.step", json!({"flow_id": "f_none", "input": {}}))
        .await
        .unwrap_err();
    assert_eq!(e["code"], -32602);
    core.shutdown(module).await;
    let _ = std::fs::remove_dir_all(dir);
}

fn choice_id(step: &Value, title: &str) -> Value {
    step["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == title)
        .unwrap_or_else(|| panic!("no choice {title}: {step}"))["id"]
        .clone()
}

/// The description editor's conversation over HTTP: a description opened,
/// a mistake explained, tried on the plug (every value read once, a
/// command, a refused password), saved, used for a device, changed with the
/// device kept running, a change it could not run with said first, kept in
/// the backup, and removed.
#[tokio::test(flavor = "current_thread")]
async fn describing_a_plug_and_trying_it() {
    let plug = fake_plug().await;
    let dir = common::temp_dir("describe-http");
    let (module, mut core) = common::start(&dir).await;
    core.open().await;
    let host = format!("127.0.0.1:{}", plug.port);

    // The list: a new description and the built-in ones.
    let first = core.ok("setup.start", json!({"flow": "describe"})).await;
    let ids: Vec<&str> = first["step"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"new"), "{ids:?}");
    assert!(ids.contains(&"built-in:tasmota.plug_with_energy_http"), "{ids:?}");

    // A built-in one as text; a mistake is explained, and the way back
    // keeps what was written.
    let (flow, form) = core.describe("built-in:tasmota.plug_with_energy_http").await;
    let text = form["form"]["properties"]["document"]["default"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.contains("id: tasmota.plug_with_energy_http"));
    assert!(form["form"]["properties"].get("remove").is_none());
    let mine = text
        .replace("id: tasmota.plug_with_energy_http", "id: test.my_plug")
        .replace("model: Plug with energy monitoring", "model: My plug");
    let broken = mine.replace("capability: onoff", "capability: onof");
    let step = core.step(&flow, json!({"document": broken})).await;
    assert_eq!(step["kind"], "error");
    assert!(
        step["text"].as_str().unwrap().contains("unknown capability onof"),
        "{step}"
    );
    let back = core.step(&flow, json!({})).await;
    assert_eq!(back["form"]["properties"]["document"]["default"], json!(broken));

    // Tried on the plug: each value as read, beside the plug's answer.
    let report = core
        .try_document(&flow, &mine, json!({"host": host, "password": "joker"}))
        .await;
    assert!(
        report["title"]
            .as_str()
            .unwrap()
            .starts_with("All 5 values read in"),
        "{report}"
    );
    let text = report["text"].as_str().unwrap();
    for want in [
        "Poll power_state: GET /cm?cmnd=Power: HTTP 200 in",
        "Answer: {\"POWER\":\"OFF\"}",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
    for want in [
        "on (main, onoff) | ok | false | \"OFF\" | power_state at /POWER | time",
        "power (main, power_measurement) | ok | 12.5 watt | 12.5 | energy at /StatusSNS/ENERGY/Power | time",
        "imported (main, energy_meter) | ok | 1234.0 watt_hour | 1.234 | energy at /StatusSNS/ENERGY/Total | time",
    ] {
        assert!(
            common::has_row(&report, want),
            "{want}: {:#?}",
            common::rows(&report)
        );
    }
    assert_eq!(common::rows(&report).len(), 5, "{report}");
    assert!(!report.to_string().contains("joker"));

    // A command, and what the plug answered.
    let turn_on = choice_id(&report, "Send turn_on (main, onoff)");
    assert_eq!(turn_on, "cmd:main/onoff/turn_on");
    let sent = core.step(&flow, json!({ "choice": turn_on })).await;
    assert!(
        sent["title"].as_str().unwrap().starts_with("Sent turn_on in"),
        "{sent}"
    );
    let text = sent["text"].as_str().unwrap();
    assert!(text.contains("GET /cm?cmnd=Power%20On: HTTP 200 in"), "{text}");
    assert!(
        common::has_row(
            &sent,
            "on (main, onoff) | ok | true | \"ON\" | the answer at /POWER | time"
        ),
        "{:#?}",
        common::rows(&sent)
    );
    assert!(plug.on.load(Ordering::SeqCst));

    // The wrong password, in plain words.
    let form = core.step(&flow, json!({"choice": "settings"})).await;
    assert_eq!(form["form"]["properties"]["host"]["default"], json!(host));
    let report = core.step(&flow, json!({"host": host, "password": "wrong"})).await;
    assert!(
        report["title"]
            .as_str()
            .unwrap()
            .starts_with("0 of 5 values read"),
        "{report}"
    );
    assert!(
        report["text"]
            .as_str()
            .unwrap()
            .contains("The device did not accept the Web password (HTTP 401)."),
        "{report}"
    );
    assert!(
        common::has_row(
            &report,
            "on (main, onoff) | failed: HTTP 401 | - | - | poll power_state | -"
        ),
        "{:#?}",
        common::rows(&report)
    );

    // Saved: offered when a device is added.
    let done = core.step(&flow, json!({"choice": "save"})).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert!(
        done["text"]
            .as_str()
            .unwrap()
            .contains("descriptions/test.my_plug.device.yaml"),
        "{done}"
    );
    assert!(dir.join("data/descriptions/test.my_plug.device.yaml").exists());
    let (_, step) = core
        .add("test.my_plug", json!({"host": host, "password": "joker"}))
        .await;
    assert_eq!(step["kind"], "done", "{step}");
    let device = core.added(S).await;
    assert_eq!(device["description"], "test.my_plug");
    let id = device["device"].as_str().unwrap().to_owned();
    assert_eq!(reading_data(&core.reading(&id, "on", S).await), &json!(true));

    // Kept in the backup.
    let backup_dir = dir.join("backup");
    let backup = core
        .ok("backup", json!({"folder": backup_dir.to_string_lossy()}))
        .await;
    assert!(
        backup["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "descriptions/test.my_plug.device.yaml"),
        "{backup}"
    );

    // Changed: the device runs with the new version at once.
    let (flow, form) = core.describe("own:test.my_plug").await;
    let saved = form["form"]["properties"]["document"]["default"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(form["form"]["properties"].get("remove").is_some());
    let changed = saved.replace("plug with energy monitoring (HTTP)", "plug of my own");
    let checked = core.step(&flow, json!({ "document": changed })).await;
    assert_eq!(checked["kind"], "choice", "{checked}");
    core.forget_readings();
    let done = core.step(&flow, json!({"choice": "save"})).await;
    assert!(
        done["text"]
            .as_str()
            .unwrap()
            .contains("1 device that uses it runs with this version now"),
        "{done}"
    );
    assert_eq!(reading_data(&core.reading(&id, "on", S).await), &json!(true));

    // A change the device could not run with is said before it is saved.
    let (flow, _) = core.describe("own:test.my_plug").await;
    let needs_port = changed.replacen(
        "settings:\n",
        "settings:\n  port: {type: integer, title: Port}\n",
        1,
    );
    core.step(&flow, json!({ "document": needs_port })).await;
    let ask = core.step(&flow, json!({"choice": "save"})).await;
    assert_eq!(ask["title"], "Some devices would stop working", "{ask}");
    assert!(
        ask["text"]
            .as_str()
            .unwrap()
            .contains(&format!("{id}: it was added without Port")),
        "{ask}"
    );
    let back = core.step(&flow, json!({"choice": "edit"})).await;
    assert_eq!(back["kind"], "form");

    // Removed: the device waits for its description, and the health says so.
    let ask = core
        .step(&flow, json!({"document": changed, "remove": true}))
        .await;
    assert_eq!(ask["title"], "Devices use this description", "{ask}");
    let done = core.step(&flow, json!({"choice": "remove"})).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert!(!dir.join("data/descriptions/test.my_plug.device.yaml").exists());
    let health = core.ok("health", json!({})).await;
    assert!(
        health["detail"]
            .as_str()
            .unwrap()
            .contains("the description test.my_plug is not loaded"),
        "{health}"
    );

    core.shutdown(module).await;
    let _ = std::fs::remove_dir_all(dir);
}

/// A home's own description that breaks the rule of how a value is written
/// (`written.rs`): a model written `1000` stops loading, with the sentence
/// that a text belongs there and its file named, and its device is kept
/// with its id, waiting for it. Quoted, the device runs again with that id.
#[tokio::test(flavor = "current_thread")]
async fn a_description_that_breaks_the_rule_keeps_its_devices_until_it_is_fixed() {
    let plug = fake_plug().await;
    let dir = common::temp_dir("http-quotes");
    let text = include_str!("../../../contracts/examples/device-descriptions/tasmota-plug-http.device.yaml")
        .replace("id: tasmota.plug_with_energy_http", "id: test.quoted_plug")
        .replace("every: PT30S", "every: PT1S");
    common::describe(&dir, "mine.device.yaml", &text);
    let (module, mut core) = common::start(&dir).await;
    core.open().await;
    let host = format!("127.0.0.1:{}", plug.port);
    let (_, done) = core
        .add("test.quoted_plug", json!({"host": host, "password": "joker"}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let id = core.added(S).await["device"].as_str().unwrap().to_owned();
    core.shutdown(module).await;

    // The ids in devices.json, read without any device's settings.
    let ids = |dir: &std::path::Path| -> Vec<String> {
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("data/devices.json")).unwrap()).unwrap();
        v["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["id"].as_str().unwrap().to_owned())
            .collect()
    };

    // A home's own file with the model a plain number.
    let unquoted = text.replace("model: Plug with energy monitoring", "model: 1000");
    common::describe(&dir, "mine.device.yaml", &unquoted);
    let (module, mut core) = common::start(&dir).await;
    core.open().await;
    let health = core.ok("health", json!({})).await;
    let detail = health["detail"].as_str().unwrap_or_default();
    // How many, then each file with its first problem on a line of its own.
    let mut lines = detail.lines();
    assert_eq!(lines.next(), Some("1 description not loaded:"), "{health}");
    assert_eq!(
        lines.next(),
        Some("descriptions/mine.device.yaml: model: a text belongs here: put the value in quotes."),
        "{health}"
    );
    assert!(
        detail.contains("the description test.quoted_plug is not loaded"),
        "{health}"
    );
    // Share gives its verdict on the file that was not loaded: the place of
    // the value that needs quotes.
    let line = unquoted.lines().position(|l| l == "model: 1000").unwrap() + 1;
    let first = core.ok("setup.start", json!({"flow": "describe"})).await;
    // The list ends the file's line with one full stop.
    let listed = first["step"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "file:mine.device.yaml")
        .unwrap_or_else(|| panic!("{first}"))["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        listed, "Not loaded: model: a text belongs here: put the value in quotes.",
        "{first}"
    );
    let flow = first["flow_id"].as_str().unwrap().to_owned();
    let shared = core.step(&flow, json!({"share": "test.quoted_plug"})).await;
    assert_eq!(shared["kind"], "form", "{shared}");
    assert_eq!(
        shared["form"]["properties"]["document"]["default"],
        json!(unquoted)
    );
    let rows = shared["table"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{shared}");
    assert_eq!(rows[0]["code"]["text"], "schema");
    assert_eq!(rows[0]["line"]["text"], json!(line.to_string()));
    assert_eq!(rows[0]["column"]["text"], "8");
    // With the rule's sentence, which the app says: a number where a text
    // belongs.
    assert_eq!(rows[0]["at"]["text"], "/model");
    assert_eq!(rows[0]["sentence"]["text"], "text");
    // Held to the marketplace's rules, it is not the person's to share.
    std::fs::write(
        dir.join("data/descriptions/from-marketplace.json"),
        r#"{"format": 1, "files": ["mine.device.yaml"]}"#,
    )
    .unwrap();
    let first = core.ok("setup.start", json!({"flow": "describe"})).await;
    let flow = first["flow_id"].as_str().unwrap().to_owned();
    let refused = core.step(&flow, json!({"share": "test.quoted_plug"})).await;
    assert_eq!(
        refused["table"]["rows"][0]["code"]["text"], "not_yours",
        "{refused}"
    );
    std::fs::remove_file(dir.join("data/descriptions/from-marketplace.json")).unwrap();
    let refused = core.step(&flow, json!({"share": "test.nothing"})).await;
    assert_eq!(
        refused["table"]["rows"][0]["code"]["text"], "not_found",
        "{refused}"
    );
    // A file put in place while the conversation is kept is read at the
    // next check.
    let late = unquoted.replace("id: test.quoted_plug", "id: test.late_plug");
    common::describe(&dir, "late.device.yaml", &late);
    let shared = core.step(&flow, json!({"share": "test.late_plug"})).await;
    assert_eq!(shared["kind"], "form", "{shared}");
    assert_eq!(shared["table"]["rows"][0]["code"]["text"], "schema");
    std::fs::remove_file(dir.join("data/descriptions/late.device.yaml")).unwrap();
    core.shutdown(module).await;
    assert_eq!(ids(&dir), std::slice::from_ref(&id), "the device is kept");

    // Quoted: it runs again, with the same id.
    let quoted = text.replace("model: Plug with energy monitoring", "model: \"1000\"");
    common::describe(&dir, "mine.device.yaml", &quoted);
    let (module, mut core) = common::start(&dir).await;
    core.open().await;
    assert!(core.reading(&id, "on", S).await.is_object());
    assert_eq!(ids(&dir), [id]);
    core.shutdown(module).await;
    let _ = std::fs::remove_dir_all(dir);
}
