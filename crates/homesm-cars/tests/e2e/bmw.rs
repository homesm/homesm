//! BMW's CarData: the device flow with PKCE (pending as a 403), the
//! container of descriptors, the primary user's cars, their telematic
//! data; read-only, within 50 requests a day.

use std::sync::{Arc, Mutex};

use homesm_oauth::testing::{Answer, Core, Fake, Seen};
use serde_json::{Value, json};

use crate::common::*;

const IX1: &str = "WBY71AW060FP00001";

fn fixture(name: &str) -> Value {
    serde_json::from_str(match name {
        "device_code" => include_str!("../../fixtures/bmw/device_code.json"),
        "token" => include_str!("../../fixtures/bmw/token.json"),
        "mappings" => include_str!("../../fixtures/bmw/mappings.json"),
        "basic" => include_str!("../../fixtures/bmw/basic_data.json"),
        "container" => include_str!("../../fixtures/bmw/container.json"),
        "limited" => include_str!("../../fixtures/bmw/rate_limited.json"),
        _ => include_str!("../../fixtures/bmw/telematic.json"),
    })
    .unwrap()
}

#[derive(Default)]
struct State {
    challenge: String,
    pending: usize,
    token: String,
    refresh: String,
    refreshes: usize,
    expire: bool,
    limit: bool,
    containers: Vec<Value>,
}

fn handle(st: &Arc<Mutex<State>>, r: &Seen) -> Answer {
    let mut s = st.lock().unwrap();
    let path = r.path().to_owned();
    if path == "/gcdm/oauth/device/code" {
        assert_eq!(r.form("client_id").as_deref(), Some("my-client"));
        assert_eq!(r.form("response_type").as_deref(), Some("device_code"));
        assert_eq!(r.form("code_challenge_method").as_deref(), Some("S256"));
        s.challenge = r.form("code_challenge").unwrap();
        let mut c = fixture("device_code");
        c["verification_uri"] = json!("https://customer.bmwgroup.com/oneid/link");
        return Answer::json(200, c);
    }
    if path == "/gcdm/oauth/token" {
        assert_eq!(r.form("client_id").as_deref(), Some("my-client"));
        return match r.form("grant_type").as_deref() {
            Some("urn:ietf:params:oauth:grant-type:device_code") => {
                assert_eq!(r.form("device_code").as_deref(), Some("dc-bmw-1"));
                let v = r.form("code_verifier").unwrap();
                assert_eq!(homesm_oauth::oauth::challenge(&v), s.challenge, "PKCE");
                if s.pending > 0 {
                    s.pending -= 1;
                    // BMW answers a code not entered yet with a 403.
                    return Answer::json(
                        403,
                        json!({"error": "authorization_pending", "error_description": "The user has not yet authorized"}),
                    );
                }
                s.token = "bat-1".into();
                s.refresh = "brt-1".into();
                Answer::json(200, fixture("token"))
            }
            Some("refresh_token") => {
                if r.form("refresh_token").as_deref() != Some(s.refresh.as_str()) {
                    return Answer::json(401, json!({"error": "invalid_grant"}));
                }
                s.refreshes += 1;
                s.token = format!("bat-{}", s.refreshes + 1);
                s.refresh = format!("brt-{}", s.refreshes + 1);
                Answer::json(
                    200,
                    json!({"access_token": s.token, "refresh_token": s.refresh, "expires_in": 3599, "token_type": "Bearer"}),
                )
            }
            _ => Answer::json(400, json!({"error": "unsupported_grant_type"})),
        };
    }
    assert_eq!(r.header("x-version"), Some("v1"), "{r:?}");
    if s.expire {
        s.expire = false;
        return Answer::json(
            401,
            json!({"exveErrorId": "CU-401", "exveErrorMsg": "Unauthorized"}),
        );
    }
    if s.limit {
        s.limit = false;
        return Answer::json(429, fixture("limited")).header("Retry-After", "1");
    }
    if r.bearer() != Some(s.token.as_str()) {
        return Answer::json(
            401,
            json!({"exveErrorId": "CU-401", "exveErrorMsg": "Unauthorized"}),
        );
    }
    match (r.method.as_str(), path.as_str()) {
        ("GET", "/customers/containers") => Answer::json(200, json!({"containers": s.containers})),
        ("POST", "/customers/containers") => {
            let b = r.json();
            assert_eq!(b["name"], "homesm");
            let d = b["technicalDescriptors"].as_array().unwrap();
            assert!(d.contains(&json!("vehicle.drivetrain.batteryManagement.header")));
            let c = fixture("container");
            s.containers.push(c.clone());
            Answer::json(201, c)
        }
        ("GET", "/customers/vehicles/mappings") => Answer::json(200, fixture("mappings")),
        ("GET", p) if p == format!("/customers/vehicles/{IX1}/basicData") => {
            Answer::json(200, fixture("basic"))
        }
        ("GET", p) if p == format!("/customers/vehicles/{IX1}/telematicData") => {
            assert_eq!(r.query("containerId").as_deref(), Some("c-0f3a9b"));
            Answer::json(200, fixture("telematic"))
        }
        _ => Answer::json(404, json!({"exveErrorId": "CU-404", "exveErrorMsg": "Not found"})),
    }
}

fn car_id(vin: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(vin.as_bytes());
    format!(
        "car_{}",
        h.iter().take(8).map(|b| format!("{b:02x}")).collect::<String>()
    )
}

#[tokio::test(flavor = "current_thread")]
async fn bmw_signs_in_with_the_device_flow_and_reads() {
    let st = Arc::new(Mutex::new(State {
        pending: 1,
        ..State::default()
    }));
    let s2 = st.clone();
    let fake = Fake::start(move |r| handle(&s2, r)).await;
    let dir = new_dir();
    let run = start(&dir, &["--bmw-url", &fake.url, "--poll-ms", "1000"]);
    let (mut core, _) = Core::begin(&run.endpoint, "cars").await;

    // The person's own CarData client id, then the code at BMW's page.
    let (flow, step) = add(&mut core, "bmw").await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(
        step["text"].as_str().unwrap().contains("Create CarData Client"),
        "{step}"
    );
    let step = core.step_through(&flow, json!({"client_id": "my-client"})).await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(step["text"].as_str().unwrap().contains("QWER-TYUI"), "{step}");
    let page = "https://customer.bmwgroup.com/oneid/link?user_code=QWER-TYUI";
    assert_eq!(step["link"]["url"], page);
    assert_eq!(step["qr"]["text"], page);
    let step = core.step_through(&flow, json!({})).await;
    assert!(
        step["text"].as_str().unwrap().contains("not seen the code"),
        "{step}"
    );
    let step = core.step_through(&flow, json!({})).await;
    assert_eq!(step["kind"], "done", "{step}");
    assert!(
        step["text"]
            .as_str()
            .unwrap()
            .contains("One car was found: iX1 xDrive30"),
        "only the primary user's car: {step}"
    );
    assert_eq!(st.lock().unwrap().containers.len(), 1, "one container made");

    let id = car_id(IX1);
    let all = added(&mut core, 1).await;
    let d = device(&all, &id);
    assert_eq!(d["maker"], "BMW");
    let cap = &d["parts"][0]["capabilities"][0];
    assert!(cap.get("features").is_none(), "CarData only reads: {cap}");
    value(&mut core, &id, "charge_level", json!(64.0)).await;
    value(&mut core, &id, "range", json!(287_000.0)).await;
    value(&mut core, &id, "charging", json!("charging")).await;
    value(&mut core, &id, "charge_power", json!(7200.0)).await;
    value(&mut core, &id, "locked", json!(true)).await;
    value(&mut core, &id, "windows_open", json!(true)).await;
    value(&mut core, &id, "odometer", json!(12_873_400.0)).await;
    assert_eq!(
        core.refused(&id, "main", "vehicle", "lock", json!({})).await,
        1002
    );
    assert_eq!(
        core.refused(&id, "main", "vehicle", "climate_on", json!({}))
            .await,
        1002
    );
    let sec = secrets(&dir);
    assert!(
        sec.contains("bat-1") && sec.contains("brt-1") && sec.contains("my-client"),
        "{sec}"
    );
    assert!(accounts(&dir).contains("c-0f3a9b"), "the container is kept");

    // Renewed on a 401; the rotated refresh token kept.
    st.lock().unwrap().expire = true;
    for _ in 0..100 {
        if st.lock().unwrap().refreshes > 0 {
            break;
        }
        core.settle(100).await;
    }
    core.settle(300).await;
    let sec = secrets(&dir);
    assert!(sec.contains("brt-2") && !sec.contains("brt-1"), "{sec}");

    // BMW's daily limit (CU-429): said, and reading resumes when allowed.
    st.lock().unwrap().limit = true;
    health(&mut core, Some("API rate limit reached")).await;
    health(&mut core, None).await;

    // The day's count of requests is kept, so that 50 a day holds across
    // a restart.
    let spent = || -> u64 {
        let a: Value = serde_json::from_str(&accounts(&dir)).unwrap();
        a["accounts"][0]["state"]["day"][1].as_u64().unwrap_or(0)
    };
    core.settle(300).await;
    let before = spent();
    assert!(before >= 5, "the sign-in's and the reads' requests: {before}");
    stop(&mut core, run).await;
    let reads = fake.count(&format!("/customers/vehicles/{IX1}/telematicData"));
    let run = start(&dir, &["--bmw-url", &fake.url, "--poll-ms", "1000"]);
    let (mut core, inv) = Core::begin(&run.endpoint, "cars").await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(1), "{inv}");
    fake.wait_count(&format!("/customers/vehicles/{IX1}/telematicData"), reads + 1)
        .await;
    core.settle(300).await;
    assert!(
        spent() > before,
        "counted on from {before}, not from 0: {}",
        spent()
    );

    // A refresh token BMW no longer takes (two weeks unused): sign in
    // again, the account named.
    {
        let mut s = st.lock().unwrap();
        s.refresh = "gone".into();
        s.expire = true;
    }
    let h = health(&mut core, Some("Sign in again to the BMW account (iX1 xDrive30)")).await;
    assert_eq!(h["state"], "degraded");

    remove(&mut core, "BMW").await;
    removed(&mut core, 1).await;
    stop(&mut core, run).await;
    let _ = std::fs::remove_dir_all(&dir);
}
