//! The Home Connect module end to end, against a fake of Home Connect's API
//! on this machine (plain HTTP), written from Home Connect's published
//! documentation: the device flow, the token endpoint, the appliances,
//! their status, settings, programs and commands, and the event stream as
//! server-sent events. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_oauth::testing::{Answer, Core, Fake, Seen, args, reading, temp};
use serde_json::{Value, json};
use tokio::sync::mpsc;

const DISHWASHER: &str = "BOSCH-SMV68TX06E-68A40E5B2F1D";
const OVEN: &str = "SIEMENS-HB676G5S6-3B7C1A2D9E01";
const FRIDGE: &str = "NEFF-KI8878FE0-5D4E3F2A1B00";
const VERIFY: &str = "https://verify.home-connect.example/device?user_code=QWER-TYUI";

#[derive(Default)]
struct State {
    /// Device-code questions answered "pending" before the tokens.
    pending: usize,
    token: String,
    refresh_seen: Vec<Seen>,
    /// The next API request is answered 401 once.
    expire: bool,
    fridge_connected: bool,
    oven_gone: bool,
    streams: Vec<mpsc::Sender<Vec<u8>>>,
}

fn push(st: &mut State, event: &str, id: &str, items: Value) {
    let msg = format!(
        "event: {event}\ndata: {}\nid: {id}\n\n",
        json!({ "items": items, "haId": id })
    );
    st.streams
        .retain(|tx| tx.try_send(msg.clone().into_bytes()).is_ok());
}

fn item(key: &str, value: Value) -> Value {
    json!({"key": key, "value": value, "timestamp": 1_800_000_000, "level": "hint", "handling": "none"})
}

fn data(v: Value) -> Answer {
    Answer::json(200, json!({ "data": v }))
}

fn error(status: u16, key: &str, text: &str) -> Answer {
    Answer::json(status, json!({"error": {"key": key, "description": text}}))
}

fn handle(st: &Arc<Mutex<State>>, r: &Seen) -> Answer {
    let mut s = st.lock().unwrap();
    let path = r.path().to_owned();
    if path == "/security/oauth/device_authorization" {
        assert_eq!(r.form("client_id").as_deref(), Some("cid"));
        assert_eq!(
            r.form("scope").as_deref(),
            Some("IdentifyAppliance Monitor Control Settings")
        );
        return Answer::json(
            200,
            json!({"device_code": "dc-1", "user_code": "QWER-TYUI",
                   "verification_uri": "https://verify.home-connect.example/device",
                   "verification_uri_complete": VERIFY, "expires_in": 300, "interval": 5}),
        );
    }
    if path == "/security/oauth/token" {
        match r.form("grant_type").as_deref() {
            Some("device_code") => {
                assert_eq!(r.form("device_code").as_deref(), Some("dc-1"));
                assert_eq!(r.form("client_id").as_deref(), Some("cid"));
                if s.pending > 0 {
                    s.pending -= 1;
                    return Answer::json(
                        400,
                        json!({"error": "authorization_pending", "error_description": "waiting"}),
                    );
                }
                s.token = "at-1".into();
                return Answer::json(
                    200,
                    json!({"access_token": "at-1", "refresh_token": "rt-1", "expires_in": 86400, "token_type": "Bearer", "scope": "IdentifyAppliance Monitor Control Settings"}),
                );
            }
            Some("refresh_token") => {
                s.refresh_seen.push(r.clone());
                if r.form("refresh_token").as_deref() != Some("rt-1")
                    || r.form("client_secret").as_deref() != Some("cs")
                {
                    return Answer::json(
                        400,
                        json!({"error": "invalid_grant", "error_description": "invalid refresh_token"}),
                    );
                }
                s.token = "at-2".into();
                return Answer::json(
                    200,
                    json!({"access_token": "at-2", "expires_in": 86400, "token_type": "Bearer"}),
                );
            }
            _ => return Answer::json(400, json!({"error": "unsupported_grant_type"})),
        }
    }
    assert_eq!(
        r.header("accept")
            .map(|a| a.contains("vnd.bsh.sdk.v1+json") || a == "text/event-stream"),
        Some(true),
        "{r:?}"
    );
    if s.expire {
        s.expire = false;
        return error(401, "invalid_token", "the access token expired");
    }
    if r.bearer() != Some(s.token.as_str()) {
        return error(401, "invalid_token", "the access token is not valid");
    }
    if path == "/api/homeappliances/events" {
        let (tx, rx) = mpsc::channel(64);
        s.streams.push(tx);
        return Answer::stream("text/event-stream", rx);
    }
    if path == "/api/homeappliances" {
        let fridge = s.fridge_connected;
        let mut list = json!([
            {"haId": DISHWASHER, "name": "Dishwasher", "type": "Dishwasher", "brand": "Bosch", "vib": "SMV68TX06E", "enumber": "SMV68TX06E/74", "connected": true},
            {"haId": OVEN, "name": "Oven", "type": "Oven", "brand": "Siemens", "vib": "HB676G5S6", "enumber": "HB676G5S6/01", "connected": true},
            {"haId": FRIDGE, "name": "Fridge", "type": "FridgeFreezer", "brand": "Neff", "vib": "KI8878FE0", "enumber": "KI8878FE0/05", "connected": fridge}
        ]);
        if s.oven_gone {
            list.as_array_mut().unwrap().retain(|a| a["haId"] != OVEN);
        }
        return data(json!({ "homeappliances": list }));
    }
    let rest = path
        .strip_prefix("/api/homeappliances/")
        .unwrap_or_default()
        .to_owned();
    let (id, what) = rest.split_once('/').unwrap_or((&rest, ""));
    let enum_ = |t: &str, v: &str| json!(format!("BSH.Common.EnumType.{t}.{v}"));
    match (r.method.as_str(), id, what) {
        ("GET", DISHWASHER, "status") => data(json!({"status": [
            item("BSH.Common.Status.OperationState", enum_("OperationState", "Ready")),
            item("BSH.Common.Status.DoorState", enum_("DoorState", "Closed")),
            item("BSH.Common.Status.RemoteControlStartAllowed", json!(true)),
        ]})),
        ("GET", DISHWASHER, "settings") => {
            data(json!({"settings": [item("BSH.Common.Setting.PowerState", enum_("PowerState", "On"))]}))
        }
        ("GET", DISHWASHER, "settings/BSH.Common.Setting.PowerState") => data(json!({
            "key": "BSH.Common.Setting.PowerState", "value": "BSH.Common.EnumType.PowerState.On",
            "constraints": {"allowedvalues": ["BSH.Common.EnumType.PowerState.On", "BSH.Common.EnumType.PowerState.Off"]}})),
        ("GET", DISHWASHER, "programs/available") => data(json!({"programs": [
            {"key": "Dishcare.Dishwasher.Program.Eco50", "name": "Eco 50°", "constraints": {"execution": "selectandstart"}},
            {"key": "Dishcare.Dishwasher.Program.Auto2", "name": "Auto 45-65°", "constraints": {"execution": "selectandstart"}}
        ]})),
        ("GET", DISHWASHER, "programs/active") => {
            error(404, "SDK.Error.NoProgramActive", "There is no program active")
        }
        ("GET", DISHWASHER, "programs/selected") => {
            data(json!({"key": "Dishcare.Dishwasher.Program.Eco50", "options": []}))
        }
        ("GET", DISHWASHER, "commands") => data(json!({"commands": [
            {"key": "BSH.Common.Command.PauseProgram", "name": "Pause"},
            {"key": "BSH.Common.Command.ResumeProgram", "name": "Resume"}
        ]})),
        ("PUT", DISHWASHER, "programs/active") => {
            assert_eq!(
                r.json(),
                json!({"data": {"key": "Dishcare.Dishwasher.Program.Eco50"}})
            );
            push(
                &mut s,
                "NOTIFY",
                DISHWASHER,
                json!([item(
                    "BSH.Common.Root.ActiveProgram",
                    json!("Dishcare.Dishwasher.Program.Eco50")
                )]),
            );
            push(
                &mut s,
                "STATUS",
                DISHWASHER,
                json!([item(
                    "BSH.Common.Status.OperationState",
                    enum_("OperationState", "Run")
                )]),
            );
            Answer::status(204)
        }
        ("PUT", DISHWASHER, "commands/BSH.Common.Command.PauseProgram") => {
            assert_eq!(
                r.json(),
                json!({"data": {"key": "BSH.Common.Command.PauseProgram", "value": true}})
            );
            push(
                &mut s,
                "STATUS",
                DISHWASHER,
                json!([item(
                    "BSH.Common.Status.OperationState",
                    enum_("OperationState", "Pause")
                )]),
            );
            Answer::status(204)
        }
        ("PUT", DISHWASHER, "commands/BSH.Common.Command.ResumeProgram") => {
            push(
                &mut s,
                "STATUS",
                DISHWASHER,
                json!([item(
                    "BSH.Common.Status.OperationState",
                    enum_("OperationState", "Run")
                )]),
            );
            Answer::status(204)
        }
        ("DELETE", DISHWASHER, "programs/active") => {
            push(
                &mut s,
                "STATUS",
                DISHWASHER,
                json!([item(
                    "BSH.Common.Status.OperationState",
                    enum_("OperationState", "Ready")
                )]),
            );
            Answer::status(204)
        }
        ("PUT", DISHWASHER, "settings/BSH.Common.Setting.PowerState") => {
            let v = r.json()["data"]["value"].clone();
            push(
                &mut s,
                "NOTIFY",
                DISHWASHER,
                json!([item("BSH.Common.Setting.PowerState", v)]),
            );
            Answer::status(204)
        }
        ("GET", OVEN, "status") => data(json!({"status": [
            item("BSH.Common.Status.OperationState", enum_("OperationState", "Inactive")),
            item("BSH.Common.Status.DoorState", enum_("DoorState", "Closed")),
            item("BSH.Common.Status.RemoteControlStartAllowed", json!(false)),
            {"key": "Cooking.Oven.Status.CurrentCavityTemperature", "value": 21.5, "unit": "°C"},
        ]})),
        ("GET", OVEN, "settings") => {
            data(json!({"settings": [item("BSH.Common.Setting.PowerState", enum_("PowerState", "Standby"))]}))
        }
        ("GET", OVEN, "settings/BSH.Common.Setting.PowerState") => data(json!({
            "key": "BSH.Common.Setting.PowerState",
            "constraints": {"allowedvalues": ["BSH.Common.EnumType.PowerState.On", "BSH.Common.EnumType.PowerState.Standby"]}})),
        ("GET", OVEN, "programs/available") => error(409, "SDK.Error.WrongOperationState", "the oven is off"),
        ("GET", OVEN, "programs/active") => error(404, "SDK.Error.NoProgramActive", "none"),
        ("GET", OVEN, "programs/selected") => error(404, "SDK.Error.NoProgramSelected", "none"),
        ("GET", OVEN, "commands") => data(json!({"commands": []})),
        ("GET", FRIDGE, "status") => data(json!({"status": [
            item("Refrigeration.Common.Status.Door.Refrigerator", json!("BSH.Common.EnumType.DoorState.Closed")),
            item("Refrigeration.Common.Status.Door.Freezer", json!("BSH.Common.EnumType.DoorState.Closed")),
        ]})),
        ("GET", FRIDGE, "settings") => data(json!({"settings": [
            item("Refrigeration.FridgeFreezer.Setting.SuperModeRefrigerator", json!(false)),
            item("Refrigeration.FridgeFreezer.Setting.SuperModeFreezer", json!(false)),
        ]})),
        _ => error(
            404,
            "SDK.Error.HomeAppliance.Connection.Initialization.Failed",
            "not in this fake",
        ),
    }
}

struct Hc {
    fake: Fake,
    st: Arc<Mutex<State>>,
}

impl Hc {
    async fn start() -> Hc {
        let st = Arc::new(Mutex::new(State {
            pending: 1,
            ..Default::default()
        }));
        let s2 = st.clone();
        let fake = Fake::start(move |r| handle(&s2, r)).await;
        Hc { fake, st }
    }
    fn push(&self, event: &str, id: &str, items: Value) {
        push(&mut self.st.lock().unwrap(), event, id, items);
    }
}

fn module_args(dir: &std::path::Path, url: &str, client: bool) -> homesm_modkit::Args {
    let mut rest = vec![
        "--api-url",
        url,
        "--client-secret",
        "cs",
        "--stream-retry-ms",
        "200",
    ];
    if client {
        rest.extend(["--client-id", "cid"]);
    } else {
        rest.extend(["--client-id", ""]);
    }
    args(dir, "homeconnect", &rest)
}

fn op(o: &Value) -> (String, String) {
    (
        o["state"].as_str().unwrap_or_default().to_owned(),
        o["error"]
            .as_str()
            .or(o["evidence"].as_str())
            .unwrap_or_default()
            .to_owned(),
    )
}

/// Waits until the last reading of a value, in any `values.changed` seen
/// so far or still to come, is `want`.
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

#[tokio::test(flavor = "current_thread")]
async fn a_core_signs_in_and_runs_the_appliances() {
    let hc = Hc::start().await;
    let dir = temp("homeconnect");
    let a = module_args(&dir, &hc.fake.url, true);
    let endpoint = a.endpoint.clone();
    let module = tokio::spawn(homesm_homeconnect::run(a));
    let (mut core, inv) = Core::begin(&endpoint, "homeconnect").await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0), "{inv}");

    // Signing in: a code, not entered yet, then entered.
    let (flow, step) = core.start_flow("sign_in").await;
    assert_eq!(step["kind"], "form", "{step}");
    assert_eq!(step["link"]["url"], VERIFY);
    assert_eq!(step["qr"]["text"], VERIFY);
    assert!(step["text"].as_str().unwrap().contains("QWER-TYUI"));
    let step = core.step_through(&flow, json!({})).await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(
        step["text"].as_str().unwrap().contains("not seen the code"),
        "{step}"
    );
    let step = core.step_through(&flow, json!({})).await;
    assert_eq!(step["kind"], "done", "{step}");
    assert!(step["text"].as_str().unwrap().contains("2 appliances"), "{step}");

    // The dishwasher and the oven, with their names once; the fridge is not
    // connected and not known yet.
    let added = core
        .wait("inventory.changed", |p| {
            p["added"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["device"] == DISHWASHER))
        })
        .await;
    let dw = added["added"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == DISHWASHER)
        .unwrap()
        .clone();
    assert_eq!(dw["kind"], "dishwasher");
    assert_eq!(dw["suggested_name"], "Dishwasher");
    assert_eq!(dw["maker"], "Bosch");
    assert_eq!(
        dw["parts"][0]["capabilities"][0]["limits"]["program"]["options"],
        json!(["Eco 50°", "Auto 45-65°"])
    );
    assert_eq!(dw["parts"][1]["part"], "door");
    value(&mut core, DISHWASHER, "main", "state", json!("idle")).await;
    value(&mut core, DISHWASHER, "main", "program", json!("Eco 50°")).await;
    value(&mut core, DISHWASHER, "main", "remote_start", json!(true)).await;
    value(&mut core, OVEN, "main", "temperature", json!(21.5)).await;
    value(&mut core, OVEN, "main", "state", json!("off")).await;

    // Secrets are kept apart, readable by the module's user only.
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains("at-1") && secrets.contains("rt-1"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let appliances = std::fs::read_to_string(dir.join("data/appliances.json")).unwrap();
    assert!(
        !appliances.contains("at-1") && !appliances.contains("\"Dishwasher\"\n"),
        "no token, no name"
    );
    hc.fake.wait_count("/api/homeappliances/events", 1).await;

    // Start the chosen program, pause, resume and stop it: each confirmed by
    // the event stream.
    let o = core
        .command(DISHWASHER, "main", "operational_state", "start", json!({}))
        .await;
    assert_eq!(op(&o).0, "confirmed", "{o}");
    value(&mut core, DISHWASHER, "main", "state", json!("running")).await;
    hc.push(
        "NOTIFY",
        DISHWASHER,
        json!([
            item("BSH.Common.Option.RemainingProgramTime", json!(5400)),
            item("BSH.Common.Option.ProgramProgress", json!(12))
        ]),
    );
    value(&mut core, DISHWASHER, "main", "progress", json!(12.0)).await;
    core.wait("values.changed", |p| {
        reading(p, DISHWASHER, "main", "ends_at")
            .is_some_and(|r| r["data"].as_str().is_some_and(|s| s.ends_with('Z')))
    })
    .await;
    assert_eq!(
        op(&core
            .command(DISHWASHER, "main", "operational_state", "pause", json!({}))
            .await)
        .0,
        "confirmed"
    );
    assert_eq!(
        op(&core
            .command(DISHWASHER, "main", "operational_state", "resume", json!({}))
            .await)
        .0,
        "confirmed"
    );
    assert_eq!(
        op(&core
            .command(DISHWASHER, "main", "operational_state", "stop", json!({}))
            .await)
        .0,
        "confirmed"
    );
    value(&mut core, DISHWASHER, "main", "ends_at", Value::Null).await;

    // Refusals: a program it does not have, a command its part lacks.
    assert_eq!(
        core.refused(
            DISHWASHER,
            "main",
            "operational_state",
            "start",
            json!({"program": "Turbo"})
        )
        .await,
        1003
    );
    assert_eq!(
        core.refused(DISHWASHER, "door", "onoff", "turn_on", json!({}))
            .await,
        1002
    );
    assert_eq!(
        core.refused(OVEN, "main", "operational_state", "pause", json!({}))
            .await,
        1002
    );
    assert_eq!(
        core.refused("nope", "main", "onoff", "turn_on", json!({})).await,
        1001
    );
    // The oven does not allow a start from afar: failed, and nothing sent.
    let puts = hc
        .fake
        .count(&format!("/api/homeappliances/{OVEN}/programs/active"));
    let o = core
        .command(OVEN, "main", "operational_state", "start", json!({}))
        .await;
    assert_eq!(op(&o).0, "failed");
    assert!(op(&o).1.contains("Remote start is off"), "{o}");
    assert_eq!(
        hc.fake
            .count(&format!("/api/homeappliances/{OVEN}/programs/active")),
        puts
    );

    // Events: an alert and the end of a program.
    hc.push(
        "EVENT",
        DISHWASHER,
        json!([item(
            "Dishcare.Dishwasher.Event.RinseAidNearlyEmpty",
            json!("BSH.Common.EnumType.EventPresentState.Present")
        )]),
    );
    let e = core
        .wait("events", |p| {
            p["events"]
                .as_array()
                .is_some_and(|a| a.iter().any(|e| e["event"] == "alert"))
        })
        .await;
    assert_eq!(e["events"][0]["data"]["text"], "Rinse aid nearly empty");
    hc.push(
        "EVENT",
        DISHWASHER,
        json!([item(
            "BSH.Common.Event.ProgramFinished",
            json!("BSH.Common.EnumType.EventPresentState.Off")
        )]),
    );
    hc.push(
        "EVENT",
        DISHWASHER,
        json!([item(
            "BSH.Common.Event.ProgramFinished",
            json!("BSH.Common.EnumType.EventPresentState.Present")
        )]),
    );
    core.wait("events", |p| {
        p["events"]
            .as_array()
            .is_some_and(|a| a.iter().any(|e| e["event"] == "finished"))
    })
    .await;
    hc.push(
        "STATUS",
        DISHWASHER,
        json!([item(
            "BSH.Common.Status.DoorState",
            json!("BSH.Common.EnumType.DoorState.Open")
        )]),
    );
    value(&mut core, DISHWASHER, "door", "open", json!(true)).await;

    // The fridge connects: it is read and comes with its doors and modes.
    hc.st.lock().unwrap().fridge_connected = true;
    hc.push(
        "CONNECTED",
        FRIDGE,
        json!([item("BSH.Common.Appliance.Connected", json!(true))]),
    );
    let added = core
        .wait("inventory.changed", |p| {
            p["added"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["device"] == FRIDGE))
        })
        .await;
    let fr = &added["added"][0];
    assert_eq!(fr["kind"], "fridge");
    let parts: Vec<&str> = fr["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(
        parts,
        ["fridge_door", "freezer_door", "super_cool", "super_freeze"]
    );

    // The token ends: renewed with the refresh token and the secret, and
    // the command goes through.
    hc.st.lock().unwrap().expire = true;
    let o = core
        .command(DISHWASHER, "main", "onoff", "turn_off", json!({}))
        .await;
    assert_eq!(op(&o).0, "confirmed", "{o}");
    assert_eq!(hc.st.lock().unwrap().refresh_seen.len(), 1);
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(
        secrets.contains("at-2") && secrets.contains("rt-1"),
        "the refresh token is kept"
    );
    value(&mut core, DISHWASHER, "main", "on", json!(false)).await;
    value(&mut core, DISHWASHER, "main", "state", json!("off")).await;

    // The stream breaks: opened again, and the appliances read again.
    let reads = hc.fake.count(&format!("/api/homeappliances/{DISHWASHER}/status"));
    hc.st.lock().unwrap().streams.clear();
    hc.fake.wait_count("/api/homeappliances/events", 2).await;
    hc.fake
        .wait_count(&format!("/api/homeappliances/{DISHWASHER}/status"), reads + 1)
        .await;

    // An appliance taken out of the account leaves.
    hc.st.lock().unwrap().oven_gone = true;
    hc.push("DEPAIRED", OVEN, json!([]));
    core.wait("inventory.changed", |p| {
        p["removed"]
            .as_array()
            .is_some_and(|a| a.iter().any(|d| d == OVEN))
    })
    .await;

    // A restart: the appliances are back at once without names.
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), module).await;
    let a = module_args(&dir, &hc.fake.url, true);
    let module = tokio::spawn(homesm_homeconnect::run(a));
    let (mut core, inv) = Core::begin(&endpoint, "homeconnect").await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2, "{inv}");
    assert!(devices.iter().all(|d| d.get("suggested_name").is_none()));
    hc.fake.wait_count("/api/homeappliances/events", 3).await;

    // Signing out forgets the sign-in and the appliances.
    let (flow, step) = core.start_flow("sign_out").await;
    assert_eq!(step["kind"], "choice");
    let step = core.step(&flow, json!({"choice": "sign_out"})).await;
    assert_eq!(step["kind"], "done");
    core.wait("inventory.changed", |p| {
        p["removed"].as_array().is_some_and(|a| a.len() == 1)
    })
    .await;
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!secrets.contains("at-2"));
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn without_a_client_id_signing_in_is_not_offered() {
    let hc = Hc::start().await;
    let dir = temp("homeconnect");
    let a = module_args(&dir, &hc.fake.url, false);
    let endpoint = a.endpoint.clone();
    let module = tokio::spawn(homesm_homeconnect::run(a));
    let (mut core, _) = Core::begin(&endpoint, "homeconnect").await;
    let (_, step) = core.start_flow("sign_in").await;
    assert_eq!(step["kind"], "error");
    assert_eq!(step["title"], "Signing in is not available");
    assert!(hc.fake.seen().is_empty(), "Home Connect was not asked");
    let _ = core.call("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(10), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
