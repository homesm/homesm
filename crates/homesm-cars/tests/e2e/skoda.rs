//! Škoda's public MyŠkoda API: a key from the app and the VINs entered,
//! each car read whole in one request, charging and air conditioning,
//! problem answers (RFC 9457), within 20 requests an hour.

use std::sync::{Arc, Mutex};

use homesm_oauth::testing::{Answer, Core, Fake, Seen};
use serde_json::{Value, json};

use crate::common::*;

const ENYAQ: &str = "TMBJC7NY0NF000001";
const OCTAVIA: &str = "TMBJR7NX0MY000002";

fn fixture(name: &str) -> Value {
    serde_json::from_str(match name {
        "vehicle" => include_str!("../../fixtures/skoda/vehicle.json"),
        "combustion" => include_str!("../../fixtures/skoda/combustion.json"),
        "declined" => include_str!("../../fixtures/skoda/declined.json"),
        _ => include_str!("../../fixtures/skoda/expired.json"),
    })
    .unwrap()
}

struct State {
    key: String,
    charging: &'static str,
    limit: bool,
    expired: bool,
}

fn problem(status: u16, kind: &str, detail: &str) -> Answer {
    Answer::bytes(
        status,
        "application/problem+json",
        json!({"type": format!("https://public.api.connect.skoda-auto.cz/problems/{kind}"), "title": "x", "status": status, "detail": detail})
            .to_string()
            .into_bytes(),
    )
}

fn handle(st: &Arc<Mutex<State>>, r: &Seen) -> Answer {
    let mut s = st.lock().unwrap();
    if s.expired {
        return Answer::bytes(
            401,
            "application/problem+json",
            fixture("expired").to_string().into_bytes(),
        );
    }
    if r.header("x-api-key") != Some(s.key.as_str()) {
        return problem(401, "api-key-invalid", "The API key is not valid.");
    }
    if s.limit {
        s.limit = false;
        return problem(429, "rate-limit-exceeded", "Rate limit exceeded for this key.")
            .header("Retry-After", "1");
    }
    let path = r.path().to_owned();
    match (r.method.as_str(), path.as_str()) {
        ("GET", p) if p == format!("/api/v1/vehicles/{ENYAQ}") => {
            let include = r.query("include").unwrap_or_default();
            assert!(include.contains("charging"), "{include}");
            let mut v = fixture("vehicle");
            v["vehicle"]["charging"]["status"]["state"] = json!(s.charging);
            Answer::json(200, v)
        }
        ("GET", p) if p == format!("/api/v1/vehicles/{OCTAVIA}") => Answer::json(200, fixture("combustion")),
        ("POST", p) if p == format!("/api/v1/vehicles/{ENYAQ}/charging/stop") => {
            s.charging = "READY_FOR_CHARGING";
            Answer::status(202)
        }
        ("PUT", p) if p == format!("/api/v1/vehicles/{ENYAQ}/charging/limit") => {
            assert_eq!(r.json(), json!({"targetStateOfChargeInPercent": 90}));
            Answer::status(202)
        }
        ("POST", p) if p == format!("/api/v1/vehicles/{ENYAQ}/air-conditioning/start") => Answer::bytes(
            429,
            "application/problem+json",
            fixture("declined").to_string().into_bytes(),
        ),
        _ => problem(404, "not-found", "No such resource."),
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
async fn skoda_takes_a_key_reads_and_commands() {
    let st = Arc::new(Mutex::new(State {
        key: "sk-key".into(),
        charging: "CHARGING",
        limit: false,
        expired: false,
    }));
    let s2 = st.clone();
    let fake = Fake::start(move |r| handle(&s2, r)).await;
    let dir = new_dir();
    // Twenty requests an hour: read every five seconds here, so that the
    // test stays within them.
    let run = start(&dir, &["--skoda-url", &fake.url, "--poll-ms", "5000"]);
    let (mut core, _) = Core::begin(&run.endpoint, "cars").await;

    // The key and the VINs.
    let (flow, step) = add(&mut core, "skoda").await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(step["text"].as_str().unwrap().contains("MyŠkoda app"), "{step}");
    let step = core.step(&flow, json!({"key": "sk-key"})).await;
    assert!(
        step["text"].as_str().unwrap().starts_with("Enter the VIN."),
        "{step}"
    );
    let step = core.step(&flow, json!({"key": "sk-key", "vins": "TMB123"})).await;
    assert!(step["text"].as_str().unwrap().contains("not a VIN"), "{step}");
    let step = core
        .step_through(
            &flow,
            json!({"key": "sk-key", "vins": format!("{ENYAQ}, {}", OCTAVIA.to_lowercase())}),
        )
        .await;
    assert_eq!(step["kind"], "done", "{step}");
    assert!(
        step["text"]
            .as_str()
            .unwrap()
            .contains("2 cars were found: Enyaq, Octavia"),
        "{step}"
    );
    assert!(secrets(&dir).contains("sk-key"));
    assert!(!accounts(&dir).contains("sk-key"));

    let (e, o) = (car_id(ENYAQ), car_id(OCTAVIA));
    let all = added(&mut core, 2).await;
    let cap = &device(&all, &e)["parts"][0]["capabilities"][0];
    assert_eq!(cap["features"], json!(["charging", "charge_limit", "climate"]));
    assert_eq!(
        cap["limits"]["charge_limit"],
        json!({"min": 50.0, "max": 100.0, "step": 10.0})
    );
    assert!(
        !cap["values"]
            .as_array()
            .unwrap()
            .contains(&json!("inside_temperature"))
    );
    let cap = &device(&all, &o)["parts"][0]["capabilities"][0];
    assert!(cap.get("features").is_none(), "{cap}");
    value(&mut core, &e, "charge_level", json!(56.0)).await;
    value(&mut core, &e, "range", json!(245_000.0)).await;
    value(&mut core, &e, "charging", json!("charging")).await;
    value(&mut core, &e, "charge_power", json!(10_800.0)).await;
    value(&mut core, &e, "climate", json!(false)).await;
    value(&mut core, &o, "fuel_level", json!(71.0)).await;
    value(&mut core, &o, "range", json!(640_000.0)).await;
    value(&mut core, &o, "doors_open", json!(true)).await;

    // Stop charging: 202, then the car read again shows it.
    let r = core
        .command(&e, "main", "vehicle", "stop_charging", json!({}))
        .await;
    assert_eq!(op(&r).0, "confirmed", "{r}");
    value(&mut core, &e, "charging", json!("plugged")).await;
    // A limit Škoda does not take, without a request.
    let r = core
        .command(&e, "main", "vehicle", "set_charge_limit", json!({"limit": 85}))
        .await;
    assert_eq!(op(&r).0, "failed");
    assert!(op(&r).1.contains("steps of 10"), "{r}");
    // The car declines: failed in Škoda's words, and no hold.
    let r = core.command(&e, "main", "vehicle", "climate_on", json!({})).await;
    assert_eq!(
        op(&r),
        (
            "failed".into(),
            "Škoda said: The vehicle is not accepting requests at the moment.".into()
        )
    );
    assert_eq!(
        core.refused(&o, "main", "vehicle", "start_charging", json!({}))
            .await,
        1002
    );
    assert_eq!(core.refused(&e, "main", "vehicle", "lock", json!({})).await, 1002);

    // A 429 of the key: said, and read again after Retry-After.
    st.lock().unwrap().limit = true;
    health(&mut core, Some("Rate limit exceeded")).await;
    health(&mut core, None).await;

    // The key ends: a new one is asked for, the account named.
    st.lock().unwrap().expired = true;
    let h = health(
        &mut core,
        Some("Make a new key for the Škoda account (Enyaq, Octavia)"),
    )
    .await;
    assert!(
        h["detail"].as_str().unwrap().contains("expired on 2026-09-01"),
        "{h}"
    );
    // A new key entered: the same account, working again.
    {
        let mut s = st.lock().unwrap();
        s.expired = false;
        s.key = "sk-key-2".into();
    }
    let (flow, _) = add(&mut core, "skoda").await;
    let step = core
        .step_through(
            &flow,
            json!({"key": "sk-key-2", "vins": format!("{ENYAQ} {OCTAVIA}")}),
        )
        .await;
    assert_eq!(step["title"], "Signed in to Škoda again", "{step}");
    health(&mut core, None).await;
    let sec = secrets(&dir);
    assert!(sec.contains("sk-key-2") && !sec.contains("\"sk-key\""), "{sec}");

    remove(&mut core, "Škoda").await;
    removed(&mut core, 2).await;
    stop(&mut core, run).await;
    let _ = std::fs::remove_dir_all(&dir);
}
