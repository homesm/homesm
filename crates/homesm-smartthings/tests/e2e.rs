//! The SmartThings module end to end, against a fake of SmartThings' API on
//! this machine (plain HTTP): its token endpoint, its locations, devices,
//! status and health, its commands, and its event subscription read as
//! server-sent events, in the shapes SmartThings publishes them. This test
//! is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_oauth::testing::{Answer, Core, Fake, Seen, args, reading, temp};
use serde_json::{Value, json};
use tokio::sync::mpsc;

const LIGHT: &str = "5b1f4e8a-light";
const WASHER: &str = "9c22d1a0-washer";
const LOCK: &str = "a1b2c3d4-lock";
const BUTTON: &str = "77e0aa11-button";
const HUB: &str = "0f0f0f0f-hub";
const OTHER_HOME: &str = "eeee0000-other";

#[derive(Default)]
struct St {
    /// Writes events to the open stream.
    stream: Option<mpsc::Sender<Vec<u8>>>,
    /// The access token the fake takes now.
    access: String,
    refuse_refresh: bool,
    subscriptions: u32,
    light_on: bool,
    /// Devices deleted in the app.
    deleted: Vec<String>,
}

fn event(kind: &str, data: Value) -> Vec<u8> {
    format!("event: {kind}\ndata: {data}\n\n").into_bytes()
}

fn device_event(id: &str, comp: &str, cap: &str, attr: &str, value: Value) -> Vec<u8> {
    event(
        "DEVICE_EVENT",
        json!({"eventTime": 1, "eventType": "DEVICE_EVENT", "deviceEvent": {
            "eventId": "e", "locationId": "loc1", "ownerId": "o", "deviceId": id, "componentId": comp,
            "capability": cap, "attribute": attr, "value": value, "stateChange": true
        }}),
    )
}

fn devices(base: &str, page: u32) -> Value {
    let cap = |ids: &[&str]| {
        ids.iter()
            .map(|i| json!({"id": i, "version": 1}))
            .collect::<Vec<_>>()
    };
    let cat = |c: &str| json!([{"name": c, "categoryType": "manufacturer"}]);
    if page == 0 {
        json!({
            "items": [
                {"deviceId": LIGHT, "name": "c2c-color-bulb", "label": "Hall lamp", "locationId": "loc1",
                 "manufacturerName": "SmartThingsCommunity", "type": "VIPER",
                 "viper": {"manufacturerName": "Signify Netherlands B.V.", "modelName": "LCA001"},
                 "components": [{"id": "main", "capabilities": cap(&["switch", "switchLevel", "colorTemperature", "healthCheck"]), "categories": cat("Light")}]},
                {"deviceId": WASHER, "name": "[washer] Samsung", "label": "Washer", "locationId": "loc1", "type": "OCF",
                 "ocf": {"manufacturerName": "Samsung Electronics", "modelNumber": "WW90T", "ocfDeviceType": "oic.d.washer",
                         "vendorId": "x", "lastSignupTime": "t", "transferCandidate": false, "additionalAuthCodeRequired": false},
                 "components": [{"id": "main", "capabilities": cap(&["switch", "washerOperatingState", "remoteControlStatus"]), "categories": cat("Washer")}]},
                {"deviceId": HUB, "name": "Hub", "label": "Hub", "locationId": "loc1", "type": "HUB",
                 "components": [{"id": "main", "capabilities": cap(&["bridge"]), "categories": cat("Hub")}]}
            ],
            "_links": {"next": {"href": format!("{base}/v1/devices?locationId=loc1&page=1")}}
        })
    } else {
        json!({
            "items": [
                {"deviceId": LOCK, "name": "Lock", "label": "Front door", "locationId": "loc1", "type": "ZWAVE",
                 "deviceManufacturerCode": "0090-0001-0001",
                 "components": [{"id": "main", "capabilities": cap(&["lock", "battery"]), "categories": cat("SmartLock")}]},
                {"deviceId": BUTTON, "name": "Button", "label": "Button", "locationId": "loc1", "type": "ZIGBEE",
                 "components": [{"id": "main", "capabilities": cap(&["button", "battery"]), "categories": cat("Button")}]},
                {"deviceId": OTHER_HOME, "name": "Plug", "label": "Away plug", "locationId": "loc2", "type": "ZIGBEE",
                 "components": [{"id": "main", "capabilities": cap(&["switch"]), "categories": cat("SmartPlug")}]}
            ],
            "_links": {}
        })
    }
}

fn status(id: &str, st: &St) -> Value {
    let c = match id {
        LIGHT => json!({"main": {
            "switch": {"switch": {"value": if st.light_on { "on" } else { "off" }}},
            "switchLevel": {"level": {"value": 40, "unit": "%"}},
            "colorTemperature": {"colorTemperature": {"value": 2700, "unit": "K"}},
            "healthCheck": {"DeviceWatch-DeviceStatus": {"value": "online"}}
        }}),
        WASHER => json!({"main": {
            "switch": {"switch": {"value": "on"}},
            "washerOperatingState": {"machineState": {"value": "run"}, "washerJobState": {"value": "wash"},
                                     "completionTime": {"value": "2026-11-10T14:35:00Z"},
                                     "supportedMachineStates": {"value": ["run", "pause", "stop"]}},
            "remoteControlStatus": {"remoteControlEnabled": {"value": "true"}}
        }}),
        LOCK => {
            json!({"main": {"lock": {"lock": {"value": "locked"}}, "battery": {"battery": {"value": 80}}}})
        }
        BUTTON => {
            json!({"main": {"button": {"button": {"value": "pushed"}, "supportedButtonValues": {"value": ["pushed", "held", "double"]}},
                                  "battery": {"battery": {"value": 95}}}})
        }
        _ => json!({"main": {}}),
    };
    json!({ "components": c })
}

fn handle(base: &str, st: &Arc<Mutex<St>>, r: &Seen) -> Answer {
    let path = r.path().to_owned();
    if path == "/oauth/token" {
        assert_eq!(
            r.header("authorization"),
            Some("Basic Y2lkOnNlYw=="),
            "client_secret_basic"
        );
        let mut s = st.lock().unwrap();
        return match r.form("grant_type").as_deref() {
            Some("authorization_code") => {
                if r.form("code").as_deref() != Some("good-code") {
                    return Answer::json(
                        400,
                        json!({"error": "invalid_grant", "error_description": "code expired"}),
                    );
                }
                assert!(r.form("code_verifier").is_some_and(|v| v.len() == 64));
                assert_eq!(
                    r.form("redirect_uri").as_deref(),
                    Some("https://home-sm.com/signed-in/")
                );
                s.access = "at1".into();
                Answer::json(
                    200,
                    json!({"access_token": "at1", "token_type": "bearer", "refresh_token": "rt1", "expires_in": 86399,
                           "scope": "r:devices:* w:devices:* x:devices:* r:locations:* sse", "installed_app_id": "ia1"}),
                )
            }
            Some("refresh_token") => {
                if s.refuse_refresh {
                    return Answer::json(
                        400,
                        json!({"error": "invalid_grant", "error_description": "Invalid refresh token"}),
                    );
                }
                assert_eq!(r.form("refresh_token").as_deref(), Some("rt1"));
                s.access = "at2".into();
                Answer::json(
                    200,
                    json!({"access_token": "at2", "refresh_token": "rt1", "expires_in": 86399}),
                )
            }
            _ => Answer::status(400),
        };
    }
    let access = st.lock().unwrap().access.clone();
    if r.bearer() != Some(access.as_str()) {
        return Answer::json(
            401,
            json!({"requestId": "r", "error": {"code": "UnauthorizedError", "message": "Unauthorized"}}),
        );
    }
    if !path.starts_with("/sse/") {
        assert_eq!(
            r.header("accept"),
            Some("application/vnd.smartthings+json;v=20250122"),
            "{path}"
        );
    }
    let mut s = st.lock().unwrap();
    match (r.method.as_str(), path.as_str()) {
        ("GET", "/v1/locations") => Answer::json(
            200,
            json!({"items": [{"locationId": "loc1", "name": "Home"}], "_links": {}}),
        ),
        ("GET", "/v1/devices") => {
            assert_eq!(r.query("locationId").as_deref(), Some("loc1"));
            let page = r.query("page").and_then(|p| p.parse().ok()).unwrap_or(0);
            let mut d = devices(base, page);
            d["items"]
                .as_array_mut()
                .unwrap()
                .retain(|x| !s.deleted.iter().any(|g| x["deviceId"] == g.as_str()));
            Answer::json(200, d)
        }
        ("POST", "/subscriptions") => {
            let b = r.json();
            assert_eq!(b["clientDeviceId"], "iapp_ia1");
            assert_eq!(b["subscriptionFilters"][0]["value"], json!(["loc1"]));
            s.subscriptions += 1;
            let n = s.subscriptions;
            Answer::json(
                200,
                json!({"subscriptionId": format!("sub{n}"), "registrationUrl": format!("{base}/sse/sub{n}"), "name": "homesm"}),
            )
        }
        ("DELETE", p) if p.starts_with("/subscriptions/") => Answer::status(200),
        ("GET", p) if p.starts_with("/sse/") => {
            assert_eq!(r.header("accept"), Some("text/event-stream"));
            let (tx, rx) = mpsc::channel(64);
            let _ = tx.try_send(b": welcome\n\n".to_vec());
            s.stream = Some(tx);
            Answer::stream("text/event-stream", rx)
        }
        ("GET", p) if p.starts_with("/v1/devices/") => {
            let rest = &p["/v1/devices/".len()..];
            let (id, what) = rest.split_once('/').unwrap_or((rest, ""));
            match what {
                "status" => Answer::json(200, status(id, &s)),
                "health" => Answer::json(
                    200,
                    json!({"deviceId": id, "state": "ONLINE", "lastUpdatedDate": "2026-11-10T10:00:00Z"}),
                ),
                "" => {
                    let all = [devices(base, 0), devices(base, 1)];
                    let d = all
                        .iter()
                        .flat_map(|p| p["items"].as_array().unwrap().clone())
                        .find(|d| d["deviceId"] == id);
                    match d {
                        Some(d) => Answer::json(200, d),
                        None => Answer::status(404),
                    }
                }
                _ => Answer::status(404),
            }
        }
        ("POST", p) if p.starts_with("/v1/devices/") && p.ends_with("/commands") => {
            let id = p["/v1/devices/".len()..].trim_end_matches("/commands").to_owned();
            let cmds = r.json()["commands"].clone();
            let c = &cmds[0];
            if id == LOCK {
                return Answer::json(
                    422,
                    json!({"requestId": "r", "error": {"code": "ConstraintViolationError", "message": "x",
                        "details": [{"code": "NotAllowed", "message": "The lock is jammed"}]}}),
                );
            }
            if id == LIGHT && c["capability"] == "switch" {
                let on = c["command"] == "on";
                s.light_on = on;
                if let Some(tx) = &s.stream {
                    let _ = tx.try_send(device_event(
                        LIGHT,
                        "main",
                        "switch",
                        "switch",
                        json!(if on { "on" } else { "off" }),
                    ));
                }
            }
            Answer::json(200, json!({"results": [{"id": "c1", "status": "ACCEPTED"}]}))
        }
        _ => Answer::status(404),
    }
}

async fn fake() -> (Fake, Arc<Mutex<St>>) {
    let st = Arc::new(Mutex::new(St::default()));
    let s2 = st.clone();
    let base = Arc::new(Mutex::new(String::new()));
    let b2 = base.clone();
    let f = Fake::start(move |r| {
        let b = b2.lock().unwrap().clone();
        handle(&b, &s2, r)
    })
    .await;
    *base.lock().unwrap() = f.url.clone();
    (f, st)
}

fn start(
    dir: &std::path::Path,
    api: &str,
    client: bool,
) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let token = format!("{api}/oauth/token");
    let mut rest = vec![
        "--api-url",
        api,
        "--token-url",
        token.as_str(),
        "--authorize-url",
        "https://auth.example.com/oauth/authorize",
        "--redirect-uri",
        "https://home-sm.com/signed-in/",
        "--renew-after-ms",
        "3000",
    ];
    if client {
        rest.extend(["--client-id", "cid", "--client-secret", "sec"]);
    }
    let a = args(dir, "smartthings", &rest);
    let endpoint = a.endpoint.clone();
    (endpoint, tokio::spawn(homesm_smartthings::run(a)))
}

fn push(st: &Arc<Mutex<St>>, bytes: Vec<u8>) {
    let tx = st.lock().unwrap().stream.clone().expect("a stream is open");
    tx.try_send(bytes).unwrap();
}

async fn health_until(core: &mut Core, pred: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        let h = core.ok("health", json!({})).await;
        if pred(&h) {
            return h;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the health did not become as expected");
}

/// A reading in any `values.changed` seen so far, or still to come.
async fn value(core: &mut Core, device: &str, part: &str, v: &str, want: Value) {
    for _ in 0..200 {
        let seen = core.seen("values.changed");
        if seen
            .iter()
            .any(|p| reading(p, device, part, v).is_some_and(|r| r["data"] == want))
        {
            return;
        }
        core.settle(100).await;
    }
    panic!("no reading {device} {part} {v} = {want}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_signs_in_to_smartthings_and_uses_the_devices() {
    let (api, st) = fake().await;
    let dir = temp("smartthings");
    let (endpoint, task) = start(&dir, &api.url, true);
    let (mut core, inv) = Core::begin(&endpoint, "smartthings").await;
    assert_eq!(inv["devices"], json!([]));
    let h = core.ok("health", json!({})).await;
    assert!(h["detail"].as_str().unwrap().contains("Not signed in"), "{h}");

    // The sign-in page, a wrong answer, a refused code, then the code.
    let (flow, form) = core.start_flow("sign_in").await;
    assert_eq!(form["kind"], "form", "{form}");
    let link = form["link"]["url"].as_str().unwrap().to_owned();
    assert!(
        link.starts_with("https://auth.example.com/oauth/authorize?response_type=code&client_id=cid&"),
        "{link}"
    );
    assert!(
        link.contains("scope=r%3Adevices%3A%2A+w%3Adevices%3A%2A") && link.contains("sse"),
        "{link}"
    );
    let state = homesm_oauth::parse_query(link.split_once('?').unwrap().1)
        .into_iter()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1;
    let s = core
        .step(
            &flow,
            json!({"answer": "https://home-sm.com/signed-in/?code=good-code&state=someone-else"}),
        )
        .await;
    assert!(s["text"].as_str().unwrap().contains("another sign-in"), "{s}");
    let s = core
        .step_through(
            &flow,
            json!({"answer": format!("https://home-sm.com/signed-in/?code=old&state={state}")}),
        )
        .await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(s["text"].as_str().unwrap().contains("code expired"), "{s}");
    let s = core.step(&flow, json!({})).await;
    assert_eq!(s["kind"], "form", "back to the sign-in page: {s}");
    let state = homesm_oauth::parse_query(s["link"]["url"].as_str().unwrap().split_once('?').unwrap().1)
        .into_iter()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1;
    let s = core
        .step(
            &flow,
            json!({"answer": format!("https://home-sm.com/signed-in/?code=good-code&state={state}")}),
        )
        .await;
    assert_eq!(s["kind"], "progress", "{s}");
    let mut s = core.moved(&flow).await;
    while s["kind"] == "progress" {
        s = core.moved(&flow).await;
    }
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["text"].as_str().unwrap().starts_with("4 devices found"), "{s}");

    // The devices: kinds, parts, names once; the hub and the other home's
    // plug are left out.
    let mut added = Vec::new();
    while added.len() < 4 {
        let p = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
        added.extend(p["added"].as_array().unwrap().clone());
    }
    let dev = |id: &str| added.iter().find(|d| d["device"] == id).unwrap().clone();
    let light = dev(LIGHT);
    assert_eq!(light["kind"], "light");
    assert_eq!(light["maker"], "Signify Netherlands B.V.");
    assert_eq!(light["model"], "LCA001");
    assert_eq!(light["suggested_name"], "Hall lamp");
    assert_eq!(
        light["identifiers"][0],
        json!({"scheme": "vendor", "value": format!("smartthings:{LIGHT}")})
    );
    let caps: Vec<&str> = light["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    assert_eq!(caps, ["onoff", "color_temperature", "level"]);
    assert_eq!(dev(WASHER)["kind"], "washer");
    assert_eq!(dev(LOCK)["kind"], "lock");
    assert_eq!(dev(BUTTON)["kind"], "remote");
    assert!(
        added
            .iter()
            .all(|d| d["device"] != HUB && d["device"] != OTHER_HOME)
    );
    value(&mut core, LIGHT, "main", "level", json!(40.0)).await;
    value(&mut core, WASHER, "main", "state", json!("running")).await;
    value(
        &mut core,
        WASHER,
        "main",
        "ends_at",
        json!("2026-11-10T14:35:00.000Z"),
    )
    .await;
    value(&mut core, LOCK, "main", "state", json!("locked")).await;

    // The event stream: a change pushed, a command confirmed by its event.
    api.wait_count("/sse/sub1", 1).await;
    health_until(&mut core, |h| {
        h["networks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == "smartthings_events" && n["state"] == "running")
    })
    .await;
    push(
        &st,
        device_event(LIGHT, "main", "switchLevel", "level", json!(75)),
    );
    value(&mut core, LIGHT, "main", "level", json!(75.0)).await;
    let op = core.command(LIGHT, "main", "onoff", "turn_on", json!({})).await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(
        op["evidence"]
            .as_str()
            .unwrap()
            .contains("reported the new state"),
        "{op}"
    );
    let sent = api.last("/v1/devices/5b1f4e8a-light/commands").unwrap().json();
    assert_eq!(
        sent,
        json!({"commands": [{"component": "main", "capability": "switch", "command": "on"}]})
    );
    value(&mut core, LIGHT, "main", "on", json!(true)).await;

    // Refused at once, and refused by SmartThings with its reason.
    assert_eq!(
        core.refused(LIGHT, "main", "level", "set_level", json!({"level": 150}))
            .await,
        1003
    );
    assert_eq!(core.refused(LIGHT, "main", "lock", "lock", json!({})).await, 1002);
    assert_eq!(
        core.refused("nobody", "main", "onoff", "turn_on", json!({}))
            .await,
        1001
    );
    let op = core.command(LOCK, "main", "lock", "unlock", json!({})).await;
    assert_eq!(op["state"], "failed", "{op}");
    assert!(op["error"].as_str().unwrap().contains("jammed"), "{op}");

    // A button's press, an appliance's finished program.
    push(
        &st,
        device_event(BUTTON, "main", "button", "button", json!("double")),
    );
    let e = core
        .wait("events", |p| {
            p["events"]
                .as_array()
                .is_some_and(|a| a.iter().any(|e| e["device"] == BUTTON))
        })
        .await;
    let e = e["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["device"] == BUTTON)
        .unwrap()
        .clone();
    assert_eq!(
        (e["event"].as_str(), &e["data"]["count"]),
        (Some("multi_pressed"), &json!(2.0))
    );
    push(
        &st,
        device_event(
            WASHER,
            "main",
            "washerOperatingState",
            "washerJobState",
            json!("finish"),
        ),
    );
    push(
        &st,
        device_event(
            WASHER,
            "main",
            "washerOperatingState",
            "machineState",
            json!("stop"),
        ),
    );
    value(&mut core, WASHER, "main", "state", json!("finished")).await;
    core.wait("events", |p| {
        p["events"].as_array().is_some_and(|a| {
            a.iter()
                .any(|e| e["device"] == WASHER && e["event"] == "finished")
        })
    })
    .await;
    value(&mut core, WASHER, "main", "ends_at", Value::Null).await;

    // Offline, and a device deleted in the app.
    push(
        &st,
        event(
            "DEVICE_HEALTH_EVENT",
            json!({"eventTime": 1, "eventType": "DEVICE_HEALTH_EVENT", "deviceHealthEvent": {"deviceId": LOCK, "locationId": "loc1", "status": "OFFLINE"}}),
        ),
    );
    core.wait("inventory.changed", |p| {
        p["updated"].as_array().is_some_and(|u| {
            u.iter()
                .any(|d| d["device"] == LOCK && d["availability"] == "offline")
        })
    })
    .await;
    st.lock().unwrap().deleted.push(BUTTON.into());
    push(
        &st,
        event(
            "DEVICE_LIFECYCLE_EVENT",
            json!({"eventTime": 1, "eventType": "DEVICE_LIFECYCLE_EVENT", "deviceLifecycleEvent": {"lifecycle": "DELETE", "deviceId": BUTTON, "locationId": "loc1"}}),
        ),
    );
    core.wait("inventory.changed", |p| p["removed"] == json!([BUTTON]))
        .await;

    // The token renewed on its timer: a new stream with the new token.
    api.wait_count("/sse/sub2", 1).await;
    assert_eq!(api.last("/sse/sub2").unwrap().bearer(), Some("at2"));
    assert!(
        api.seen()
            .iter()
            .any(|s| s.method == "DELETE" && s.path() == "/subscriptions/sub1")
    );

    // The files: the secrets for this user only, no names in the devices.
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
        !devices.contains("Hall lamp") && !devices.contains("at2") && !devices.contains("rt1"),
        "{devices}"
    );
    let b = dir.join("backup");
    std::fs::create_dir_all(&b).unwrap();
    let r = core.ok("backup", json!({"folder": b})).await;
    let files: Vec<&str> = r["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"secrets.json") && files.contains(&"devices.json"),
        "{files:?}"
    );

    // A restart: the devices are back at once without names; the stream
    // opens again with a new subscription.
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let subs = st.lock().unwrap().subscriptions;
    st.lock().unwrap().refuse_refresh = true;
    let (endpoint, task) = start(&dir, &api.url, true);
    let (mut core, inv) = Core::begin(&endpoint, "smartthings").await;
    let inv = inv["devices"].as_array().unwrap().clone();
    assert_eq!(inv.len(), 3, "{inv:?}");
    assert!(inv.iter().all(|d| d.get("suggested_name").is_none()));
    api.wait_count(&format!("/sse/sub{}", subs + 1), 1).await;

    // A renewal SmartThings refuses: sign in again.
    let h = health_until(&mut core, |h| h["state"] == "degraded").await;
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains("Sign in with SmartThings again"),
        "{h}"
    );

    // Signing out: the devices leave, the tokens are gone.
    let (flow, s) = core.start_flow("sign_out").await;
    assert_eq!(s["kind"], "choice", "{s}");
    let s = core.step(&flow, json!({"choice": "yes"})).await;
    assert_eq!(s["kind"], "done", "{s}");
    let mut removed = Vec::new();
    while removed.len() < 3 {
        let p = core
            .wait("inventory.changed", |p| p.get("removed").is_some())
            .await;
        removed.extend(p["removed"].as_array().unwrap().clone());
    }
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!secrets.contains("at2") && !secrets.contains("rt1"), "{secrets}");
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn without_a_client_id_signing_in_is_not_offered() {
    let (api, _st) = fake().await;
    let dir = temp("smartthings");
    let (endpoint, task) = start(&dir, &api.url, false);
    let (mut core, _) = Core::begin(&endpoint, "smartthings").await;
    if std::env::var("HOMESM_SMARTTHINGS_CLIENT_ID").is_err()
        && option_env!("HOMESM_SMARTTHINGS_CLIENT_ID").is_none()
    {
        let (_, s) = core.start_flow("sign_in").await;
        assert_eq!(s["kind"], "error", "{s}");
        assert!(s["text"].as_str().unwrap().contains("client id"), "{s}");
        assert!(api.seen().is_empty(), "SmartThings is asked nothing");
    }
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let _ = std::fs::remove_dir_all(&dir);
}
