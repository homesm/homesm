//! Volvo's Connected Vehicle API v2, Location API and Energy API v2: the
//! sign-in with PKCE and HTTP Basic, the application's key on every
//! request, the parts of a car read one by one, lock and climatization.

use std::sync::{Arc, Mutex};

use homesm_oauth::testing::{Answer, Core, Fake, Seen};
use serde_json::{Value, json};

use crate::common::*;

const VIN: &str = "YV1XZK7V0P2000001";
const CV: &str = "/connected-vehicle/v2/vehicles";

fn fixture(name: &str) -> Value {
    serde_json::from_str(match name {
        "vehicles" => include_str!("../../fixtures/volvo/vehicles.json"),
        "vehicle" => include_str!("../../fixtures/volvo/vehicle.json"),
        "commands" => include_str!("../../fixtures/volvo/commands.json"),
        "doors" => include_str!("../../fixtures/volvo/doors.json"),
        "windows" => include_str!("../../fixtures/volvo/windows.json"),
        "odometer" => include_str!("../../fixtures/volvo/odometer.json"),
        "statistics" => include_str!("../../fixtures/volvo/statistics.json"),
        "location" => include_str!("../../fixtures/volvo/location.json"),
        "energy" => include_str!("../../fixtures/volvo/energy.json"),
        _ => include_str!("../../fixtures/volvo/command.json"),
    })
    .unwrap()
}

#[derive(Default)]
struct State {
    token: String,
    refresh: String,
    refreshes: usize,
    expire: bool,
    limit: bool,
    locked: bool,
    climate_calls: usize,
}

fn handle(st: &Arc<Mutex<State>>, r: &Seen) -> Answer {
    let mut s = st.lock().unwrap();
    let path = r.path().to_owned();
    if path == "/realms/volvocars/protocol/openid-connect/token" {
        // cid:cs as HTTP Basic.
        assert_eq!(r.header("authorization"), Some("Basic Y2lkOmNz"));
        return match r.form("grant_type").as_deref() {
            Some("authorization_code") => {
                assert_eq!(r.form("code").as_deref(), Some("v0lvo"));
                assert!(r.form("code_verifier").is_some());
                s.token = "vat-1".into();
                s.refresh = "vrt-1".into();
                Answer::json(
                    200,
                    json!({"access_token": "vat-1", "refresh_token": "vrt-1", "expires_in": 1799, "token_type": "Bearer", "id_token": "x"}),
                )
            }
            Some("refresh_token") => {
                if r.form("refresh_token").as_deref() != Some(s.refresh.as_str()) {
                    return Answer::json(
                        400,
                        json!({"error": "invalid_grant", "error_description": "Token is not active"}),
                    );
                }
                s.refreshes += 1;
                s.token = format!("vat-{}", s.refreshes + 1);
                s.refresh = format!("vrt-{}", s.refreshes + 1);
                Answer::json(
                    200,
                    json!({"access_token": s.token, "refresh_token": s.refresh, "expires_in": 1799}),
                )
            }
            _ => Answer::json(400, json!({"error": "unsupported_grant_type"})),
        };
    }
    assert_eq!(r.header("vcc-api-key"), Some("key"), "{r:?}");
    if s.expire {
        s.expire = false;
        return Answer::json(
            401,
            json!({"status": 401, "error": {"message": "Token expired", "description": "The access token has expired"}}),
        );
    }
    if s.limit {
        s.limit = false;
        return Answer::json(
            429,
            json!({"status": 429, "error": {"message": "Too many requests"}}),
        )
        .header("Retry-After", "1");
    }
    if r.bearer() != Some(s.token.as_str()) {
        return Answer::json(401, json!({"status": 401, "error": {"message": "Unauthorized"}}));
    }
    let v = format!("{CV}/{VIN}");
    match (r.method.as_str(), path.as_str()) {
        ("GET", CV) => Answer::json(200, fixture("vehicles")),
        ("GET", p) if p == v => Answer::json(200, fixture("vehicle")),
        ("GET", p) if p == format!("{v}/commands") => Answer::json(200, fixture("commands")),
        ("GET", p) if p == format!("{v}/doors") => {
            let mut d = fixture("doors");
            d["data"]["centralLock"]["value"] = json!(if s.locked { "LOCKED" } else { "UNLOCKED" });
            Answer::json(200, d)
        }
        ("GET", p) if p == format!("{v}/windows") => Answer::json(200, fixture("windows")),
        ("GET", p) if p == format!("{v}/odometer") => Answer::json(200, fixture("odometer")),
        ("GET", p) if p == format!("{v}/statistics") => Answer::json(200, fixture("statistics")),
        ("GET", p) if p == format!("/location/v1/vehicles/{VIN}/location") => {
            Answer::json(200, fixture("location"))
        }
        ("GET", p) if p == format!("/energy/v2/vehicles/{VIN}/state") => Answer::json(200, fixture("energy")),
        ("POST", p) if p == format!("{v}/commands/lock") => {
            assert_eq!(r.json(), json!({}));
            s.locked = true;
            Answer::json(200, fixture("command"))
        }
        ("POST", p) if p == format!("{v}/commands/unlock") => Answer::json(
            200,
            json!({"data": {"vin": VIN, "invokeStatus": "TIMEOUT", "message": "", "readyToUnlock": false}}),
        ),
        ("POST", p) if p == format!("{v}/commands/climatization-start") => {
            s.climate_calls += 1;
            Answer::json(200, fixture("command"))
        }
        _ => Answer::json(
            404,
            json!({"status": 404, "error": {"message": "Not found", "description": "no such resource"}}),
        ),
    }
}

async fn fake() -> (Fake, Arc<Mutex<State>>) {
    let st = Arc::new(Mutex::new(State::default()));
    let s2 = st.clone();
    (Fake::start(move |r| handle(&s2, r)).await, st)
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
async fn volvo_signs_in_reads_and_commands() {
    let (fake, st) = fake().await;
    let dir = new_dir();
    let run = start(
        &dir,
        &[
            "--volvo-url",
            &fake.url,
            "--volvo-client-id",
            "cid",
            "--volvo-client-secret",
            "cs",
            "--volvo-api-key",
            "key",
        ],
    );
    let (mut core, _) = Core::begin(&run.endpoint, "cars").await;
    let (flow, step) = add(&mut core, "volvo").await;
    assert_eq!(step["kind"], "form", "{step}");
    let link = step["link"]["url"].as_str().unwrap().to_owned();
    assert!(
        link.starts_with(&format!(
            "{}/realms/volvocars/protocol/openid-connect/auth?",
            fake.url
        )),
        "{link}"
    );
    assert!(param(&link, "scope").unwrap().contains("energy:state:read"));
    assert_eq!(param(&link, "code_challenge_method").as_deref(), Some("S256"));
    let answer = format!(
        "https://home-sm.com/signed-in/?code=v0lvo&state={}",
        state_of(&link)
    );
    let step = core.step_through(&flow, json!({"answer": answer})).await;
    assert_eq!(step["kind"], "done", "{step}");
    assert!(
        step["text"].as_str().unwrap().contains("One car was found: XC40"),
        "{step}"
    );

    let id = car_id(VIN);
    let all = added(&mut core, 1).await;
    let d = device(&all, &id);
    assert_eq!(d["maker"], "Volvo");
    assert_eq!(d["model"], "XC40");
    let cap = &d["parts"][0]["capabilities"][0];
    assert_eq!(
        cap["features"],
        json!(["lock", "climate"]),
        "no charging commands"
    );
    assert!(!cap["values"].as_array().unwrap().contains(&json!("climate")));
    value(&mut core, &id, "charge_level", json!(38.0)).await;
    value(&mut core, &id, "range", json!(220_000.0)).await;
    value(&mut core, &id, "charging", json!("charging")).await;
    value(&mut core, &id, "charge_power", json!(7400.0)).await;
    value(&mut core, &id, "odometer", json!(30_512_000.0)).await;
    value(&mut core, &id, "windows_open", json!(true)).await;
    value(&mut core, &id, "latitude", json!(57.70887)).await;
    value(&mut core, &id, "locked", json!(false)).await;

    // Lock: Volvo says the car did it, and the central lock shows it.
    let o = core.command(&id, "main", "vehicle", "lock", json!({})).await;
    assert_eq!(op(&o).0, "confirmed", "{o}");
    // Climate: carried out, but Volvo gives no climate state to see.
    let o = core
        .command(&id, "main", "vehicle", "climate_on", json!({}))
        .await;
    assert_eq!(op(&o).0, "sent", "{o}");
    assert!(op(&o).1.contains("no way to see it"), "{o}");
    assert_eq!(st.lock().unwrap().climate_calls, 1);
    // The car did not answer Volvo: failed, in plain words.
    let o = core.command(&id, "main", "vehicle", "unlock", json!({})).await;
    assert_eq!(
        op(&o),
        ("failed".into(), "The car did not answer Volvo in time".into())
    );
    // No charging commands at Volvo.
    assert_eq!(
        core.refused(&id, "main", "vehicle", "start_charging", json!({}))
            .await,
        1002
    );

    // The token renewed on a 401, the rotated refresh token kept.
    st.lock().unwrap().expire = true;
    for _ in 0..100 {
        if st.lock().unwrap().refreshes > 0 {
            break;
        }
        core.settle(100).await;
    }
    core.settle(300).await;
    let sec = secrets(&dir);
    assert!(sec.contains("vrt-2") && !sec.contains("vrt-1"), "{sec}");

    // A 429, then reading again.
    let reads = fake.count(&format!("{CV}/{VIN}/doors"));
    st.lock().unwrap().limit = true;
    health(&mut core, Some("Too many requests")).await;
    fake.wait_count(&format!("{CV}/{VIN}/doors"), reads + 2).await;
    health(&mut core, None).await;

    // A refresh token Volvo no longer takes: sign in again, the account named.
    {
        let mut s = st.lock().unwrap();
        s.refresh = "gone".into();
        s.expire = true;
    }
    let h = health(&mut core, Some("Sign in again to the Volvo account (XC40)")).await;
    assert_eq!(h["state"], "degraded");
    assert_eq!(
        core.refused(&id, "main", "vehicle", "lock", json!({})).await,
        1006
    );

    remove(&mut core, "Volvo").await;
    removed(&mut core, 1).await;
    stop(&mut core, run).await;
    let _ = std::fs::remove_dir_all(&dir);
}
