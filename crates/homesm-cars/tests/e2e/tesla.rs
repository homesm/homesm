//! Tesla's Fleet API: the third-party token flow, the region, the vehicle
//! list and fleet status, the car's state and `vehicle_data`, wake-up and
//! the REST commands.

use std::sync::{Arc, Mutex};

use homesm_oauth::testing::{Answer, Core, Fake, Seen};
use serde_json::{Value, json};

use crate::common::*;

const M3: &str = "5YJ3E1EA7KF317000";
const MY: &str = "7SAYGDEE5PF000001";

fn fixture(name: &str) -> Value {
    let s = match name {
        "vehicles" => include_str!("../../fixtures/tesla/vehicles.json"),
        "vehicle_data" => include_str!("../../fixtures/tesla/vehicle_data.json"),
        "region" => include_str!("../../fixtures/tesla/region.json"),
        "fleet_status" => include_str!("../../fixtures/tesla/fleet_status.json"),
        "asleep" => include_str!("../../fixtures/tesla/vehicle_asleep.json"),
        _ => include_str!("../../fixtures/tesla/command.json"),
    };
    serde_json::from_str(s).unwrap()
}

struct State {
    token: String,
    refresh: String,
    refreshes: usize,
    /// The next API request is answered 401 once, or 429 once.
    expire: bool,
    limit: bool,
    m3_locked: bool,
    my_state: &'static str,
    wakes: usize,
}

fn handle(st: &Arc<Mutex<State>>, r: &Seen) -> Answer {
    let mut s = st.lock().unwrap();
    let path = r.path().to_owned();
    if path == "/oauth2/v3/token" {
        assert_eq!(r.form("client_id").as_deref(), Some("cid"));
        return match r.form("grant_type").as_deref() {
            Some("authorization_code") => {
                assert_eq!(r.form("code").as_deref(), Some("c0de"));
                assert_eq!(r.form("client_secret").as_deref(), Some("cs"));
                assert_eq!(
                    r.form("audience").as_deref(),
                    Some("https://fleet-api.prd.eu.vn.cloud.tesla.com")
                );
                assert_eq!(
                    r.form("redirect_uri").as_deref(),
                    Some("https://home-sm.com/signed-in/")
                );
                assert!(r.form("code_verifier").is_some());
                s.token = "at-1".into();
                s.refresh = "rt-1".into();
                Answer::json(
                    200,
                    json!({"access_token": "at-1", "refresh_token": "rt-1", "id_token": "x", "expires_in": 28800, "token_type": "Bearer"}),
                )
            }
            Some("refresh_token") => {
                if r.form("refresh_token").as_deref() != Some(s.refresh.as_str()) {
                    return Answer::json(
                        401,
                        json!({"error": "login_required", "error_description": "The refresh token is not valid"}),
                    );
                }
                s.refreshes += 1;
                s.token = format!("at-{}", s.refreshes + 1);
                s.refresh = format!("rt-{}", s.refreshes + 1);
                Answer::json(
                    200,
                    json!({"access_token": s.token, "refresh_token": s.refresh, "expires_in": 28800, "token_type": "Bearer"}),
                )
            }
            _ => Answer::json(400, json!({"error": "unsupported_grant_type"})),
        };
    }
    if s.expire {
        s.expire = false;
        return Answer::json(401, json!({"error": "token expired (401)"}));
    }
    if s.limit {
        s.limit = false;
        return Answer::json(429, json!({"error": "rate limited"})).header("Retry-After", "1");
    }
    if r.bearer() != Some(s.token.as_str()) {
        return Answer::json(401, json!({"error": "invalid bearer token"}));
    }
    let mut data = fixture("vehicle_data");
    data["response"]["vehicle_state"]["locked"] = json!(s.m3_locked);
    match (r.method.as_str(), path.as_str()) {
        ("GET", "/api/1/users/region") => Answer::json(200, fixture("region")),
        ("GET", "/api/1/vehicles") => Answer::json(200, fixture("vehicles")),
        ("POST", "/api/1/vehicles/fleet_status") => {
            assert_eq!(r.json()["vins"], json!([M3, MY]));
            Answer::json(200, fixture("fleet_status"))
        }
        ("GET", p) if p == format!("/api/1/vehicles/{M3}") => Answer::json(
            200,
            json!({"response": {"vin": M3, "state": "online", "id_s": "100021"}}),
        ),
        ("GET", p) if p == format!("/api/1/vehicles/{MY}") => {
            let mut a = fixture("asleep");
            a["response"]["state"] = json!(s.my_state);
            Answer::json(200, a)
        }
        ("GET", p) if p == format!("/api/1/vehicles/{M3}/vehicle_data") => {
            assert_eq!(
                r.query("endpoints").as_deref(),
                Some("charge_state;climate_state;drive_state;location_data;vehicle_state")
            );
            Answer::json(200, data)
        }
        ("GET", p) if p == format!("/api/1/vehicles/{MY}/vehicle_data") => {
            panic!("a sleeping car's data was asked for")
        }
        ("POST", p) if p == format!("/api/1/vehicles/{M3}/command/door_lock") => {
            s.m3_locked = true;
            Answer::json(200, fixture("command"))
        }
        ("POST", p) if p == format!("/api/1/vehicles/{M3}/command/set_charge_limit") => {
            assert_eq!(r.json(), json!({"percent": 75}));
            Answer::json(
                200,
                json!({"response": {"result": false, "reason": "user_present"}}),
            )
        }
        ("POST", p) if p.ends_with("/wake_up") => {
            s.wakes += 1;
            s.my_state = "online";
            Answer::json(200, json!({"response": {"state": "online"}}))
        }
        _ => Answer::json(
            404,
            json!({"response": null, "error": "not found", "error_description": ""}),
        ),
    }
}

async fn fake() -> (Fake, Arc<Mutex<State>>) {
    let st = Arc::new(Mutex::new(State {
        token: String::new(),
        refresh: String::new(),
        refreshes: 0,
        expire: false,
        limit: false,
        m3_locked: false,
        my_state: "asleep",
        wakes: 0,
    }));
    let s2 = st.clone();
    (Fake::start(move |r| handle(&s2, r)).await, st)
}

/// Adds the Tesla account up to its sign-in page: the step with the link.
async fn to_sign_in(core: &mut Core) -> (Value, Value) {
    let (flow, step) = add(core, "tesla").await;
    assert_eq!(step["kind"], "choice", "the region: {step}");
    let step = core.step(&flow, json!({"choice": "eu"})).await;
    (flow, step)
}

#[tokio::test(flavor = "current_thread")]
async fn tesla_signs_in_reads_and_commands() {
    let (fake, st) = fake().await;
    let dir = new_dir();
    let run = start(
        &dir,
        &[
            "--tesla-url",
            &fake.url,
            "--tesla-client-id",
            "cid",
            "--tesla-client-secret",
            "cs",
        ],
    );
    let (mut core, inv) = Core::begin(&run.endpoint, "cars").await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0), "{inv}");

    // Signing in on Tesla's page, the code pasted back.
    let (flow, step) = to_sign_in(&mut core).await;
    assert_eq!(step["kind"], "form", "{step}");
    let link = step["link"]["url"].as_str().unwrap().to_owned();
    assert!(
        link.starts_with(&format!("{}/oauth2/v3/authorize?", fake.url)),
        "{link}"
    );
    assert_eq!(param(&link, "client_id").as_deref(), Some("cid"));
    let answer = format!(
        "https://home-sm.com/signed-in/?code=c0de&state={}",
        state_of(&link)
    );
    let step = core.step_through(&flow, json!({"answer": answer})).await;
    assert_eq!(step["kind"], "done", "{step}");
    assert!(
        step["text"]
            .as_str()
            .unwrap()
            .contains("2 cars were found: Model 3, Model Y"),
        "{step}"
    );

    // Both cars, of kind car, with what Tesla gives and allows.
    let all = added(&mut core, 2).await;
    let m3 = homesm_cars_id(M3);
    let my = homesm_cars_id(MY);
    let d = device(&all, &m3);
    assert_eq!(d["kind"], "car");
    assert_eq!(d["maker"], "Tesla");
    assert_eq!(d["model"], "Model 3");
    assert_eq!(d["suggested_name"], "Silver bullet");
    assert_eq!(d["identifiers"][0], json!({"scheme": "serial", "value": M3}));
    let cap = &d["parts"][0]["capabilities"][0];
    assert_eq!(cap["capability"], "vehicle");
    assert_eq!(
        cap["features"],
        json!(["lock", "charging", "charge_limit", "climate"])
    );
    assert!(
        cap["values"]
            .as_array()
            .unwrap()
            .contains(&json!("inside_temperature"))
    );
    assert!(!cap["values"].as_array().unwrap().contains(&json!("fuel_level")));
    assert!(device(&all, &my).get("suggested_name").is_none());

    // The awake car's values, converted; the sleeping car is not read.
    value(&mut core, &m3, "charge_level", json!(42.0)).await;
    value(&mut core, &m3, "range", json!(215_636.0)).await;
    value(&mut core, &m3, "charging", json!("charging")).await;
    value(&mut core, &m3, "charge_power", json!(11_000.0)).await;
    value(&mut core, &m3, "locked", json!(false)).await;
    value(&mut core, &m3, "doors_open", json!(true)).await;
    value(
        &mut core,
        &m3,
        "charge_ends_at",
        json!("2026-11-11T11:35:00.000Z"),
    )
    .await;
    assert_eq!(fake.count(&format!("/api/1/vehicles/{MY}/vehicle_data")), 0);

    // Secrets apart, readable by the module's user only; no token or name
    // in the accounts.
    let sec = secrets(&dir);
    assert!(sec.contains("at-1") && sec.contains("rt-1"), "{sec}");
    let acc = accounts(&dir);
    assert!(!acc.contains("at-1") && !acc.contains("Silver bullet"), "{acc}");
    assert!(acc.contains("\"signed\": true"), "{acc}");

    // Lock: confirmed by a later read.
    let o = core.command(&m3, "main", "vehicle", "lock", json!({})).await;
    assert_eq!(op(&o).0, "confirmed", "{o}");
    assert!(op(&o).1.contains("locked"), "{o}");
    value(&mut core, &m3, "locked", json!(true)).await;

    // A refusal in Tesla's words.
    let o = core
        .command(&m3, "main", "vehicle", "set_charge_limit", json!({"limit": 75}))
        .await;
    assert_eq!(op(&o), ("failed".into(), "Tesla said: user_present".into()));

    // The Model Y takes signed commands only: failed at once, not woken.
    let o = core.command(&my, "main", "vehicle", "lock", json!({})).await;
    assert_eq!(op(&o).0, "failed");
    assert!(op(&o).1.contains("signed commands"), "{o}");
    assert_eq!(st.lock().unwrap().wakes, 0);

    // Refusals before anything is sent.
    assert_eq!(
        core.refused(&m3, "main", "vehicle", "set_charge_limit", json!({"limit": 40}))
            .await,
        1003
    );
    assert_eq!(
        core.refused(&m3, "main", "vehicle", "honk", json!({})).await,
        1002
    );
    assert_eq!(
        core.refused(&m3, "rear", "vehicle", "lock", json!({})).await,
        1002
    );
    assert_eq!(
        core.refused("car_none", "main", "vehicle", "lock", json!({}))
            .await,
        1001
    );

    // The access token ends: renewed with the single-use refresh token,
    // the new one kept at once.
    st.lock().unwrap().expire = true;
    for _ in 0..100 {
        if st.lock().unwrap().refreshes > 0 {
            break;
        }
        core.settle(100).await;
    }
    core.settle(300).await;
    let sec = secrets(&dir);
    assert!(sec.contains("rt-2") && !sec.contains("rt-1"), "{sec}");

    // A 429: said in the health, and reading goes on after the wait.
    let reads = fake.count(&format!("/api/1/vehicles/{M3}/vehicle_data"));
    st.lock().unwrap().limit = true;
    health(&mut core, Some("rate limited")).await;
    fake.wait_count(&format!("/api/1/vehicles/{M3}/vehicle_data"), reads + 2)
        .await;
    health(&mut core, None).await;

    // A restart: the cars at once, without names.
    stop(&mut core, run).await;
    let run = start(
        &dir,
        &[
            "--tesla-url",
            &fake.url,
            "--tesla-client-id",
            "cid",
            "--tesla-client-secret",
            "cs",
        ],
    );
    let (mut core, inv) = Core::begin(&run.endpoint, "cars").await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2, "{inv}");
    assert!(devices.iter().all(|d| d.get("suggested_name").is_none()));

    // Removing the account forgets it, its cars and its tokens.
    remove(&mut core, "Tesla").await;
    removed(&mut core, 2).await;
    assert!(!secrets(&dir).contains("at-"));
    stop(&mut core, run).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn tesla_without_a_registration_asks_for_the_persons_own() {
    let (fake, _st) = fake().await;
    let dir = new_dir();
    let run = start(
        &dir,
        &[
            "--tesla-url",
            &fake.url,
            "--tesla-client-id",
            "",
            "--tesla-client-secret",
            "",
        ],
    );
    let (mut core, _) = Core::begin(&run.endpoint, "cars").await;
    let (flow, step) = to_sign_in(&mut core).await;
    assert_eq!(step["kind"], "form", "{step}");
    let text = step["text"].as_str().unwrap();
    assert!(text.contains("developer.tesla.com"), "{text}");
    assert!(
        text.contains("https://home-sm.com/signed-in/"),
        "the redirect address: {text}"
    );
    let step = core.step(&flow, json!({"client_id": "cid"})).await;
    assert!(
        step["text"]
            .as_str()
            .unwrap()
            .starts_with("Enter the client secret"),
        "{step}"
    );
    let step = core
        .step(&flow, json!({"client_id": "cid", "client_secret": "cs"}))
        .await;
    let link = step["link"]["url"].as_str().unwrap().to_owned();
    let answer = format!(
        "https://home-sm.com/signed-in/?code=c0de&state={}",
        state_of(&link)
    );
    let step = core.step_through(&flow, json!({"answer": answer})).await;
    assert_eq!(step["kind"], "done", "{step}");
    let sec = secrets(&dir);
    assert!(
        sec.contains("\"client_id\": \"cid\"") && sec.contains("\"client_secret\": \"cs\""),
        "{sec}"
    );
    // A pasted address of another sign-in is refused.
    let (flow, step) = to_sign_in(&mut core).await;
    let step2 = core
        .step(&flow, json!({"client_id": "cid", "client_secret": "cs"}))
        .await;
    let _ = step;
    let bad = core
        .step(
            &flow,
            json!({"answer": "https://home-sm.com/signed-in/?code=x&state=other"}),
        )
        .await;
    assert!(
        bad["text"].as_str().unwrap().contains("another sign-in"),
        "{bad} {step2}"
    );
    stop(&mut core, run).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A car's id in HomeSM, as the module makes it from the VIN.
fn homesm_cars_id(vin: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(vin.as_bytes());
    let hex: String = h.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("car_{hex}")
}
