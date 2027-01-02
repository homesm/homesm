//! The Alexa Devices module end to end, against a fake of Amazon on this
//! machine (plain HTTP): the sign-in's registration, the cookies, and the
//! Alexa web service's devices, do-not-disturb, players, sequences and
//! smart-home sensors, answering as Amazon's answers are shaped. This test
//! is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_oauth::testing::{Answer, Core, Fake, Seen, args, reading, temp};
use serde_json::{Value, json};

const ECHO: &str = "G090XX0011";
const SHOW: &str = "G0911";

struct Amazon {
    /// The challenge of the sign-in page the person opened.
    challenge: String,
    refresh: String,
    cookie: String,
    /// Cookies are refused (they ended); and so is their renewal.
    refuse_cookies: bool,
    refuse_refresh: bool,
    state: BTreeMap<String, &'static str>,
    volume: BTreeMap<String, f64>,
    dnd: BTreeMap<String, bool>,
    sequences: Vec<Value>,
}

fn cookie_ok(a: &Amazon, s: &Seen) -> bool {
    let c = s.header("cookie").unwrap_or_default();
    let csrf = c
        .split("; ")
        .find_map(|kv| kv.strip_prefix("csrf="))
        .unwrap_or_default();
    !a.refuse_cookies
        && c.contains(&format!("at-main={}", a.cookie))
        && !csrf.is_empty()
        && s.header("csrf") == Some(csrf)
}

fn handle(st: &Arc<Mutex<Amazon>>, s: &Seen) -> Answer {
    let mut a = st.lock().unwrap();
    match (s.method.as_str(), s.path()) {
        ("POST", "/auth/register") => {
            let b = s.json();
            let ok = b["auth_data"]["authorization_code"] == "ANcode-1"
                && homesm_oauth::oauth::challenge(
                    b["auth_data"]["code_verifier"].as_str().unwrap_or_default(),
                ) == a.challenge
                && b["registration_data"]["device_type"] == "TESTTYPE";
            if !ok {
                return Answer::json(
                    400,
                    json!({"response": {"error": {"code": "InvalidValue", "message": "The code is not valid"}}}),
                );
            }
            Answer::json(
                200,
                json!({"response": {"success": {
                    "tokens": {
                        "bearer": {"access_token": "Atna|a1", "refresh_token": a.refresh, "expires_in": "3600"},
                        "website_cookies": [{"Name": "session-id", "Value": "s1"}, {"Name": "at-main", "Value": a.cookie}]
                    },
                    "extensions": {"device_info": {}, "customer_info": {"user_id": "C100"}},
                    "customer_id": "C100"
                }}}),
            )
        }
        ("POST", "/ap/exchangetoken/cookies") => {
            if a.refuse_refresh || s.form("source_token").as_deref() != Some(a.refresh.as_str()) {
                return Answer::json(
                    400,
                    json!({"response": {"error": {"message": "The token is not valid"}}}),
                );
            }
            a.cookie = "Atza|c2".into();
            a.refuse_cookies = false;
            Answer::json(
                200,
                json!({"response": {"tokens": {"cookies": {".amazon.de": [
                    {"Name": "session-id", "Value": "s2"}, {"Name": "at-main", "Value": "Atza|c2"}
                ]}}}}),
            )
        }
        _ if !cookie_ok(&a, s) => Answer::status(401),
        ("GET", "/api/devices-v2/device") => Answer::json(
            200,
            json!({"devices": [
                {"accountName": "Kitchen", "deviceFamily": "ECHO", "deviceType": "A3RMGO6LYLH7YN", "serialNumber": ECHO,
                 "online": true, "capabilities": ["AUDIO_PLAYER", "VOLUME_SETTING"], "softwareVersion": "8289",
                 "deviceOwnerCustomerId": "C100"},
                {"accountName": "Hall", "deviceFamily": "KNIGHT", "deviceType": "A4ZP7ZC4PI6TO", "serialNumber": SHOW,
                 "online": true, "capabilities": ["AUDIO_PLAYER", "VOLUME_SETTING"]},
                {"accountName": "Amy's phone", "deviceFamily": "VOX", "deviceType": "A2TF17PFR55MTB", "serialNumber": "PH1"}
            ]}),
        )
        .header("Set-Cookie", "csrf=987654321; Path=/; Secure"),
        ("GET", "/api/dnd/device-status-list") => Answer::json(
            200,
            json!({"doNotDisturbDeviceStatusList": a.dnd.iter()
            .map(|(s, on)| json!({"deviceSerialNumber": s, "deviceType": "x", "enabled": on})).collect::<Vec<_>>()}),
        ),
        ("PUT", "/api/dnd/status") => {
            let b = s.json();
            a.dnd.insert(
                b["deviceSerialNumber"].as_str().unwrap().into(),
                b["enabled"].as_bool().unwrap(),
            );
            Answer::json(200, json!({}))
        }
        ("GET", "/api/np/player") => {
            let serial = s.query("deviceSerialNumber").unwrap();
            let state = a.state.get(&serial).copied().unwrap_or("IDLE");
            let volume = a.volume.get(&serial).copied().unwrap_or(35.0);
            Answer::json(
                200,
                json!({"playerInfo": {"state": state,
                "infoText": {"title": "Song", "subText1": "Artist", "subText2": "Album"},
                "mainArt": {"url": "https://m.media-amazon.com/images/x.jpg"}, "volume": {"volume": volume, "muted": false}}}),
            )
        }
        ("POST", "/api/np/command") => {
            let serial = s.query("deviceSerialNumber").unwrap();
            let state = match s.json()["type"].as_str() {
                Some("PlayCommand") => "PLAYING",
                Some("PauseCommand") => "PAUSED",
                _ => return Answer::json(200, json!({})),
            };
            a.state.insert(serial, state);
            Answer::json(200, json!({}))
        }
        ("POST", "/api/behaviors/preview") => {
            let seq: Value = serde_json::from_str(s.json()["sequenceJson"].as_str().unwrap()).unwrap();
            let node = &seq["startNode"];
            if node["type"] == "Alexa.DeviceControls.Volume" {
                let p = &node["operationPayload"];
                a.volume.insert(
                    p["deviceSerialNumber"].as_str().unwrap().into(),
                    p["value"].as_f64().unwrap(),
                );
            }
            a.sequences.push(seq);
            Answer::json(200, json!({}))
        }
        ("GET", "/api/phoenix") => {
            let detail = json!({"locationDetails": {"locationDetails": {"Default_Location": {"amazonBridgeDetails": {
                "amazonBridgeDetails": {"LambdaBridge_AAA/OnGuardSmartHomeBridgeService": {"applianceDetails": {"applianceDetails": {
                    "AlexaBridge_x": {
                        "applianceId": format!("AlexaBridge_{ECHO}@A3RMGO6LYLH7YN_{ECHO}"),
                        "friendlyName": "Kitchen sensors",
                        "alexaDeviceIdentifierList": [{"dmsDeviceSerialNumber": ECHO, "dmsDeviceTypeId": "A3RMGO6LYLH7YN"}],
                        "capabilities": [{"interfaceName": "Alexa.TemperatureSensor"}, {"interfaceName": "Alexa.LightSensor"}]
                    }
                }}}}
            }}}}});
            Answer::json(200, json!({"networkDetail": detail.to_string()}))
        }
        ("POST", "/api/phoenix/state") => {
            let id = format!("AlexaBridge_{ECHO}@A3RMGO6LYLH7YN_{ECHO}");
            assert_eq!(s.json()["stateRequests"][0]["entityId"], id.as_str());
            Answer::json(
                200,
                json!({"deviceStates": [{"entity": {"entityId": id, "entityType": "APPLIANCE"}, "capabilityStates": [
                "{\"namespace\":\"Alexa.TemperatureSensor\",\"name\":\"temperature\",\"value\":{\"value\":21.5,\"scale\":\"CELSIUS\"}}",
                "{\"namespace\":\"Alexa.LightSensor\",\"name\":\"illuminance\",\"value\":80}"
            ]}], "errors": []}),
            )
        }
        _ => Answer::status(404),
    }
}

fn amazon() -> Arc<Mutex<Amazon>> {
    let mut state = BTreeMap::new();
    state.insert(ECHO.to_owned(), "PLAYING");
    let mut dnd = BTreeMap::new();
    dnd.insert(ECHO.to_owned(), false);
    dnd.insert(SHOW.to_owned(), false);
    Arc::new(Mutex::new(Amazon {
        challenge: String::new(),
        refresh: "Atnr|r1".into(),
        cookie: "Atza|c1".into(),
        refuse_cookies: false,
        refuse_refresh: false,
        state,
        volume: BTreeMap::new(),
        dnd,
        sequences: Vec::new(),
    }))
}

fn start(
    dir: &std::path::Path,
    fake: &str,
    device_type: bool,
) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let mut rest = vec![
        "--www-url",
        fake,
        "--api-url",
        fake,
        "--alexa-url",
        fake,
        "--sign-in-url",
        "https://signin.example",
    ];
    if device_type {
        rest.extend(["--device-type", "TESTTYPE"]);
    }
    let a = args(dir, "alexa", &rest);
    let endpoint = a.endpoint.clone();
    (endpoint, tokio::spawn(homesm_alexa::run(a)))
}

async fn device(core: &mut Core, id: &str) -> Value {
    for _ in 0..100 {
        let found = core
            .seen("inventory.changed")
            .iter()
            .flat_map(|p| ["added", "updated"].map(|k| p[k].as_array().cloned().unwrap_or_default()))
            .flatten()
            .rfind(|d| d["device"] == id);
        if let Some(d) = found {
            return d;
        }
        core.settle(200).await;
    }
    panic!("no device {id}");
}

async fn value_is(core: &mut Core, device: &str, part: &str, value: &str, want: Value) {
    let mut last = Value::Null;
    for _ in 0..100 {
        if let Some(r) = core
            .seen("values.changed")
            .iter()
            .rev()
            .find_map(|p| reading(p, device, part, value).cloned())
        {
            last = r["data"].clone();
            if last == want {
                return;
            }
        }
        core.settle(200).await;
    }
    panic!("{device} {part} {value} is {last}, not {want}");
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

#[tokio::test(flavor = "current_thread")]
async fn a_core_signs_in_with_amazon_and_uses_the_echo_devices() {
    let st = amazon();
    let st2 = st.clone();
    let fake = Fake::start(move |s| handle(&st2, s)).await;
    let dir = temp("alexa");
    let (endpoint, module) = start(&dir, &fake.url, true);
    let (mut core, _) = Core::begin(&endpoint, "alexa").await;
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["detail"], "Not signed in");

    // The country, then Amazon's own sign-in page, then the page it ends on.
    let (flow, s) = core.start_flow("sign_in").await;
    assert_eq!(s["kind"], "choice", "{s}");
    assert!(s["choices"].as_array().unwrap().iter().any(|c| c["id"] == "de"));
    let s = core.step(&flow, json!({"choice": "de"})).await;
    assert_eq!(s["kind"], "form", "{s}");
    let link = s["link"]["url"].as_str().unwrap().to_owned();
    assert!(
        link.starts_with(
            "https://signin.example/ap/signin?openid.return_to=https%3A%2F%2Fsignin.example%2Fap%2Fmaplanding"
        ),
        "{link}"
    );
    assert!(link.contains("openid.oa2.client_id=device%3A"), "{link}");
    assert!(link.contains("openid.assoc_handle=amzn_dp_project_dee_ios_de"));
    let challenge = homesm_oauth::parse_query(link.split_once('?').unwrap().1)
        .into_iter()
        .find(|(k, _)| k == "openid.oa2.code_challenge")
        .unwrap()
        .1;
    st.lock().unwrap().challenge = challenge;
    let s = core
        .step(&flow, json!({"answer": "https://www.amazon.de/"}))
        .await;
    assert_eq!(s["kind"], "form");
    assert!(s["text"].as_str().unwrap().contains("no code"), "{s}");
    let landed = "https://www.amazon.de/ap/maplanding?openid.assoc_handle=amzn_dp_project_dee_ios_de\
                  &openid.oa2.authorization_code=ANcode-1&openid.mode=id_res";
    let s = core.step_through(&flow, json!({"answer": landed})).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["text"].as_str().unwrap().contains("2 Echo devices"), "{s}");

    // The Echo and the Echo Show, not the phone's app; the Echo's sensors.
    let echo = device(&mut core, "alexa_g090xx0011").await;
    assert_eq!(echo["kind"], "speaker");
    assert_eq!(echo["suggested_name"], "Kitchen");
    let parts: Vec<&str> = echo["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["main", "announcements", "do_not_disturb"]);
    let caps: Vec<&str> = echo["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    assert_eq!(
        caps,
        [
            "media_playback",
            "volume",
            "temperature_measurement",
            "illuminance_measurement"
        ]
    );
    let show = device(&mut core, "alexa_g0911").await;
    assert_eq!(show["model"], "Echo Show");
    value_is(&mut core, "alexa_g090xx0011", "main", "temperature", json!(21.5)).await;
    value_is(&mut core, "alexa_g090xx0011", "main", "illuminance", json!(80.0)).await;
    value_is(&mut core, "alexa_g090xx0011", "main", "state", json!("playing")).await;
    value_is(&mut core, "alexa_g090xx0011", "main", "title", json!("Song")).await;
    value_is(&mut core, "alexa_g090xx0011", "main", "volume", json!(35.0)).await;
    value_is(&mut core, "alexa_g0911", "do_not_disturb", "on", json!(false)).await;
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains("Atnr|r1") && secrets.contains("Atza|c1"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Amazon's own csrf, set with the device list, is the one sent after it.
    let dnd = fake.last("/api/dnd/device-status-list").unwrap();
    assert_eq!(dnd.header("csrf"), Some("987654321"));
    assert!(dnd.header("cookie").unwrap().contains("csrf=987654321"));
    assert!(
        std::fs::read_to_string(dir.join("data/secrets.json"))
            .unwrap()
            .contains("987654321")
    );
    let stored = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(!stored.contains("Kitchen"), "no names kept");

    // Playback, volume and do-not-disturb, confirmed by the next read.
    let out = core
        .command("alexa_g090xx0011", "main", "media_playback", "pause", json!({}))
        .await;
    assert_eq!(out["state"], "confirmed", "{out}");
    let out = core
        .command(
            "alexa_g090xx0011",
            "main",
            "volume",
            "set_volume",
            json!({"volume": 50}),
        )
        .await;
    assert_eq!(out["state"], "confirmed", "{out}");
    value_is(&mut core, "alexa_g090xx0011", "main", "volume", json!(50.0)).await;
    let out = core
        .command("alexa_g0911", "do_not_disturb", "onoff", "turn_on", json!({}))
        .await;
    assert_eq!(out["state"], "confirmed", "{out}");
    value_is(&mut core, "alexa_g0911", "do_not_disturb", "on", json!(true)).await;
    assert_eq!(
        core.refused(
            "alexa_g090xx0011",
            "main",
            "volume",
            "mute",
            json!({"muted": true})
        )
        .await,
        1002
    );
    assert_eq!(
        core.refused(
            "alexa_g090xx0011",
            "main",
            "volume",
            "set_volume",
            json!({"volume": 120})
        )
        .await,
        1003
    );

    // Announcements: with a chime, or said plainly when they matter little.
    let out = core
        .command(
            "alexa_g090xx0011",
            "announcements",
            "messaging",
            "send",
            json!({"text": "Dinner is ready", "title": "Kitchen"}),
        )
        .await;
    assert_eq!(out["state"], "sent", "{out}");
    let out = core
        .command(
            "alexa_g0911",
            "announcements",
            "messaging",
            "send",
            json!({"text": "word ".repeat(80), "importance": "low"}),
        )
        .await;
    assert_eq!(out["state"], "sent", "{out}");
    assert!(out["evidence"].as_str().unwrap().contains("cut to 250"));
    assert_eq!(
        core.refused(
            "alexa_g0911",
            "announcements",
            "messaging",
            "send",
            json!({"text": "x", "picture": "http://x"})
        )
        .await,
        1003
    );
    {
        let a = st.lock().unwrap();
        let ann = a
            .sequences
            .iter()
            .find(|s| s["startNode"]["type"] == "AlexaAnnouncement")
            .unwrap();
        let p = &ann["startNode"]["operationPayload"];
        assert_eq!(p["content"][0]["speak"]["value"], "Dinner is ready");
        assert_eq!(p["content"][0]["locale"], "de-DE");
        assert_eq!(p["target"]["devices"][0]["deviceSerialNumber"], ECHO);
        assert_eq!(p["customerId"], "C100");
        let said = a
            .sequences
            .iter()
            .find(|s| s["startNode"]["type"] == "Alexa.Speak")
            .unwrap();
        assert_eq!(said["startNode"]["operationPayload"]["deviceSerialNumber"], SHOW);
    }

    // Cookies that ended are renewed from the refresh token, and the read
    // goes on.
    st.lock().unwrap().refuse_cookies = true;
    let out = core
        .command("alexa_g090xx0011", "main", "media_playback", "play", json!({}))
        .await;
    assert_eq!(out["state"], "failed", "{out}");
    fake.wait_count("/ap/exchangetoken/cookies", 1).await;
    let out = core
        .command("alexa_g090xx0011", "main", "media_playback", "play", json!({}))
        .await;
    assert_eq!(out["state"], "confirmed", "{out}");
    value_is(&mut core, "alexa_g090xx0011", "main", "state", json!("playing")).await;
    for _ in 0..100 {
        if std::fs::read_to_string(dir.join("data/secrets.json"))
            .unwrap()
            .contains("Atza|c2")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        std::fs::read_to_string(dir.join("data/secrets.json"))
            .unwrap()
            .contains("Atza|c2")
    );

    // A restart: the devices are back at once, without names; then signing out.
    let _ = core.call("shutdown", json!({})).await;
    let _ = module.await;
    let (endpoint, module) = start(&dir, &fake.url, true);
    let (mut core, inv) = Core::begin(&endpoint, "alexa").await;
    assert!(
        inv["devices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["device"] == "alexa_g0911" && d["suggested_name"].is_null())
    );
    let (flow, s) = core.start_flow("sign_out").await;
    assert_eq!(s["kind"], "choice");
    assert_eq!(
        core.step(&flow, json!({"choice": "sign_out"})).await["kind"],
        "done"
    );
    core.wait("inventory.changed", |p| {
        p["removed"]
            .as_array()
            .is_some_and(|r| r.iter().any(|d| d == "alexa_g0911"))
    })
    .await;
    assert!(
        !std::fs::read_to_string(dir.join("data/secrets.json"))
            .unwrap()
            .contains("Atnr|r1")
    );
    let _ = core.call("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_renewal_asks_to_sign_in_again() {
    let st = amazon();
    {
        let mut a = st.lock().unwrap();
        a.refuse_cookies = true;
        a.refuse_refresh = true;
    }
    let st2 = st.clone();
    let fake = Fake::start(move |s| handle(&st2, s)).await;
    let dir = temp("alexa");
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(
        dir.join("data/secrets.json"),
        json!({"format": 1, "serial": "0123456789ABCDEF0123456789ABCDEF", "account": {
            "country": "de", "refresh": "Atnr|r1", "cookies": [["at-main", "Atza|old"]], "csrf": "123456789",
            "customer_id": "C100", "cookies_at": homesm_base::time::now_ms()
        }})
        .to_string(),
    )
    .unwrap();
    let (endpoint, module) = start(&dir, &fake.url, true);
    let (mut core, _) = Core::begin(&endpoint, "alexa").await;
    let h = health_until(&mut core, |h| h["state"] == "degraded").await;
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains("Sign in with Amazon again"),
        "{h}"
    );
    assert!(
        !std::fs::read_to_string(dir.join("data/secrets.json"))
            .unwrap()
            .contains("Atnr|r1")
    );
    let _ = core.call("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn without_the_app_s_identity_signing_in_is_not_offered() {
    let fake = Fake::start(|_| Answer::status(500)).await;
    let dir = temp("alexa");
    let (endpoint, module) = start(&dir, &fake.url, false);
    let (mut core, _) = Core::begin(&endpoint, "alexa").await;
    let (_, s) = core.start_flow("sign_in").await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(fake.seen().is_empty(), "Amazon was not asked");
    let _ = core.call("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}
