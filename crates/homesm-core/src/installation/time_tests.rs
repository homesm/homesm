//! A home's own time zone and location through the API as the program serves
//! it (api.md, "A home's time zone and location"): one home answers as it
//! always did; another home's engine runs its rules' times and its sun in
//! its own zone and at its own location, re-armed at once when they change
//! and without touching the first home's; who may set them; the hours of a
//! person's rights in each home's zone; the record of changes and undo; a
//! building's administrators set a flat's, its residents do not.

use axum::http::StatusCode;
use homesm_base::time::now_ms;
use homesm_base::tz::TimeZone;
use serde_json::{Value as Json, json};

use crate::api::tests::{As, PASSWORD, call, home, person, session};
use crate::core::{Core, lock};
use crate::hours::{Period, Validity};
use crate::model::{Right, Rights};

async fn ask(
    core: &std::sync::Arc<Core>,
    s: &str,
    method: &str,
    path: &str,
    body: Option<Json>,
) -> (StatusCode, Json) {
    let a = call(core, As::Cookie(s), Some("127.0.0.1"), method, path, body, &[]).await;
    (a.status, a.json)
}

/// A rule of `home` (a path prefix) that switches `device` off at `at`, and
/// one that switches it at sunrise and at sunset, saved there.
async fn rules(core: &std::sync::Arc<Core>, s: &str, prefix: &str, device: &str) {
    let off = json!({ "id": "off", "do": "command", "target": { "device": device, "part": "main" }, "capability": "onoff", "command": "turn_off" });
    for doc in [
        json!({ "format": 1, "type": "rule", "id": "good_night", "name": "Good night", "enabled": true,
            "when": [{ "id": "t", "kind": "time", "at": "22:00" }], "then": [off.clone()] }),
        json!({ "format": 1, "type": "rule", "id": "sun", "name": "Sun", "enabled": true,
            "when": [{ "id": "up", "kind": "sun", "event": "sunrise" }, { "id": "down", "kind": "sun", "event": "sunset" }],
            "then": [off] }),
    ] {
        let (st, e) = ask(core, s, "POST", &format!("{prefix}/automation/rules"), Some(doc)).await;
        assert_eq!(st, StatusCode::CREATED, "{e}");
    }
}

/// When a home's engine wakes next.
fn wakes(core: &Core, home: &str) -> Option<i64> {
    lock(&core.auto)
        .engine(home)
        .and_then(homesm_rules::Engine::next_wake)
}

/// What a home's engine must wake for next: 22:00 in its zone, or the sun's
/// next rise or set at its location, whichever comes first.
fn expected(zone: &str, at: (f64, f64)) -> i64 {
    let tz = TimeZone::named(zone).unwrap();
    let now = now_ms();
    let today = tz.at_day_time(tz.local_day(now), 22 * 3600);
    let ten = if today > now {
        today
    } else {
        tz.at_day_time(tz.local_day(now) + 1, 22 * 3600)
    };
    let sun = homesm_rules::sun_state(now, at.0, at.1).1.unwrap();
    ten.min(sun)
}

/// Close enough: the engine worked it out a moment before the test did.
fn near(a: Option<i64>, b: i64) -> bool {
    a.is_some_and(|a| (a - b).abs() < 60_000)
}

const LONDON: (f64, f64) = (51.51, -0.13);
const TOKYO: (f64, f64) = (35.68, 139.69);

#[tokio::test]
async fn one_home_answers_as_it_always_did() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (_, i) = ask(&h.core, &s, "GET", "/installation", None).await;
    let only = &i["homes"][0];
    for k in ["time_zone", "location", "effective"] {
        assert!(only.get(k).is_none(), "{k} in {i}");
    }
    let (_, sys) = ask(&h.core, &s, "GET", "/system", None).await;
    assert_eq!(sys["time_zone"], "Europe/London");
    assert!(
        sys.get("own_time_zone").is_none() && sys.get("own_location").is_none(),
        "{sys}"
    );
    // The first home's are the installation's.
    let (st, e) = ask(
        &h.core,
        &s,
        "PATCH",
        "/installation/homes/p_home",
        Some(json!({ "time_zone": "Asia/Tokyo" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["error"]["field"], "/time_zone");
    let rows: i64 = h
        .core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM home_time", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 0, "nothing is stored for a home that is alone");
    assert!(lock(&h.core.model).home_time.is_empty());
}

#[tokio::test]
async fn a_home_runs_its_times_in_its_own_zone_and_at_its_own_location() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let (st, e) = ask(
        core,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "location": { "latitude": LONDON.0, "longitude": LONDON.1 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{e}");
    let (st, flat) = ask(
        core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Cottage" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    // With two homes each says it uses the installation's.
    assert_eq!(flat["time_zone"], Json::Null);
    assert_eq!(flat["location"], Json::Null);
    assert_eq!(flat["effective"]["time_zone"], "Europe/London");
    assert_eq!(flat["effective"]["location"]["latitude"], LONDON.0);

    for prefix in [String::new(), format!("/homes/{fid}/api")] {
        let (st, lamp) = ask(
            core,
            &s,
            "POST",
            &format!("{prefix}/devices/helpers"),
            Some(json!({ "type": "toggle", "name": "Lamp" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{lamp}");
        let lamp = lamp["id"].as_str().unwrap().to_owned();
        rules(core, &s, &prefix, &lamp).await;
    }
    let house = expected("Europe/London", LONDON);
    assert!(near(wakes(core, "p_home"), house));
    assert!(near(wakes(core, &fid), house));

    // Its own zone and location: its engine is re-armed at once, the
    // first home's is not touched.
    let (st, c) = ask(
        core,
        &s,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(json!({ "time_zone": "Asia/Tokyo", "location": { "latitude": TOKYO.0, "longitude": TOKYO.1 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["time_zone"], "Asia/Tokyo");
    assert_eq!(c["location"]["longitude"], TOKYO.1);
    assert_eq!(c["effective"]["time_zone"], "Asia/Tokyo");
    let before = wakes(core, "p_home");
    assert!(
        near(wakes(core, &fid), expected("Asia/Tokyo", TOKYO)),
        "{:?}",
        wakes(core, &fid)
    );
    assert_eq!(wakes(core, "p_home"), before);
    assert!(near(before, house));

    // The home's System: its zone, location and sun; the first home's as before.
    let (_, sys) = ask(core, &s, "GET", &f("/system"), None).await;
    assert_eq!(sys["time_zone"], "Asia/Tokyo");
    assert_eq!(
        (sys["own_time_zone"].clone(), sys["own_location"].clone()),
        (json!(true), json!(true))
    );
    assert_eq!(sys["location"]["latitude"], TOKYO.0);
    let (up, _) = homesm_rules::sun_state(now_ms(), TOKYO.0, TOKYO.1);
    assert_eq!(sys["sun"]["up"], up);
    let (_, sys) = ask(core, &s, "GET", "/system", None).await;
    assert_eq!(sys["time_zone"], "Europe/London");
    assert!(sys.get("own_time_zone").is_none(), "{sys}");
    // The installation's zone changes: the first home follows, the cottage
    // keeps its own.
    let cottage = wakes(core, &fid);
    let (st, e) = ask(
        core,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "time_zone": "Europe/London" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{e}");
    assert!(near(wakes(core, "p_home"), expected("Europe/London", LONDON)));
    assert_eq!(wakes(core, &fid), cottage);

    // Only its zone back to the installation's: its location stays its own.
    let (st, c) = ask(
        core,
        &s,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(json!({ "time_zone": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["time_zone"], Json::Null);
    assert_eq!(c["effective"]["time_zone"], "Europe/London");
    assert_eq!(c["location"]["latitude"], TOKYO.0);
    assert!(near(wakes(core, &fid), expected("Europe/London", TOKYO)));

    // Refused: an unknown zone, a latitude past the pole, the first home.
    for (body, field) in [
        (json!({ "time_zone": "Mars/Olympus" }), "/time_zone"),
        (
            json!({ "location": { "latitude": 91, "longitude": 0 } }),
            "/location/latitude",
        ),
        (json!({ "location": "here" }), "/location"),
    ] {
        let (st, e) = ask(
            core,
            &s,
            "PATCH",
            &format!("/installation/homes/{fid}"),
            Some(body),
        )
        .await;
        assert_eq!(
            (st, e["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(field)),
            "{e}"
        );
    }

    // The record of changes holds it, and an undo puts the version before back.
    let (_, changes) = ask(core, &s, "GET", "/changes", None).await;
    let last = changes["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["what"] == "home.changed")
        .cloned()
        .unwrap();
    assert_eq!(last["subject"]["kind"], "home");
    assert_eq!(last["subject"]["name"], "Cottage");
    let id = last["id"].as_str().unwrap();
    let (_, last) = ask(core, &s, "GET", &format!("/changes/{id}"), None).await;
    assert_eq!(last["before"]["time_zone"], "Asia/Tokyo", "{last}");
    assert_eq!(last["after"]["location"]["latitude"], TOKYO.0);
    assert!(last["after"].get("time_zone").is_none(), "{last}");
    let (st, e) = ask(core, &s, "POST", &format!("/changes/{id}/undo"), None).await;
    assert!(st.is_success(), "{e}");
    let (_, i) = ask(core, &s, "GET", "/installation", None).await;
    let c = i["homes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == fid.as_str())
        .unwrap()
        .clone();
    assert_eq!(c["time_zone"], "Asia/Tokyo", "{c}");

    // Back to the installation's: no row is left, and its engine follows it.
    let (st, c) = ask(
        core,
        &s,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(json!({ "time_zone": null, "location": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert!(lock(&core.model).home_time.is_empty());
    assert_eq!(
        wakes(core, &fid).map(|t| t / 1000),
        wakes(core, "p_home").map(|t| t / 1000)
    );
}

/// The location of a home as `GET /installation` has it in effect.
async fn effective_location(core: &std::sync::Arc<Core>, s: &str, id: &str) -> Json {
    let (_, i) = ask(core, s, "GET", "/installation", None).await;
    i["homes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == id)
        .map(|h| h["effective"]["location"].clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn a_second_homes_settings_never_move_the_installations_time() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let (st, e) = ask(
        core,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "location": { "latitude": LONDON.0, "longitude": LONDON.1 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{e}");
    let (_, c) = ask(
        core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Holiday cottage" })),
    )
    .await;
    let fid = c["id"].as_str().unwrap().to_owned();
    let f = |p: &str| format!("/homes/{fid}/api{p}");

    // Settings › Home of the cottage: its time zone and location are not the
    // installation's to change from there.
    for (body, field) in [
        (
            json!({ "location": { "latitude": 40.71, "longitude": -74.01 } }),
            "/location",
        ),
        (json!({ "time_zone": "America/New_York" }), "/time_zone"),
        (
            json!({ "name": "Holiday cottage", "time_zone": "America/New_York" }),
            "/time_zone",
        ),
    ] {
        let (st, e) = ask(core, &s, "PATCH", &f("/system"), Some(body)).await;
        assert_eq!(
            (st, e["error"]["code"].as_str(), e["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid"), Some(field)),
            "{e}"
        );
    }
    let (_, sys) = ask(core, &s, "GET", "/system", None).await;
    assert_eq!(sys["time_zone"], "Europe/London");
    assert_eq!(sys["location"]["latitude"], LONDON.0);
    assert_eq!(effective_location(core, &s, "p_home").await["latitude"], LONDON.0);
    // What else Settings › Home saves there still goes: the home's name, the
    // installation's units.
    let (st, e) = ask(
        core,
        &s,
        "PATCH",
        &f("/system"),
        Some(json!({ "name": "Cottage", "units": { "temperature": "celsius" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{e}");
    assert_eq!(e["name"], "Cottage");

    // The UI's call from the cottage's Settings › Home, "Its own": the
    // cottage's alone, through the cottage's path.
    let (st, c) = ask(
        core,
        &s,
        "PATCH",
        &f(&format!("/installation/homes/{fid}")),
        Some(json!({ "time_zone": "America/New_York", "location": { "latitude": 40.71, "longitude": -74.01 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["location"]["latitude"], 40.71);
    assert_eq!(effective_location(core, &s, "p_home").await["latitude"], LONDON.0);
    assert_eq!(effective_location(core, &s, &fid).await["latitude"], 40.71);
    let (_, sys) = ask(core, &s, "GET", &f("/system"), None).await;
    assert_eq!(sys["time_zone"], "America/New_York");
    assert_eq!(sys["location"]["latitude"], 40.71);
    let (_, sys) = ask(core, &s, "GET", "/system", None).await;
    assert_eq!(
        (sys["time_zone"].clone(), sys["location"]["latitude"].clone()),
        (json!("Europe/London"), json!(LONDON.0))
    );

    // "The same as Linden House": the installation's again, which stayed as it was.
    let (st, c) = ask(
        core,
        &s,
        "PATCH",
        &f(&format!("/installation/homes/{fid}")),
        Some(json!({ "time_zone": null, "location": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["effective"]["time_zone"], "Europe/London");
    assert_eq!(effective_location(core, &s, &fid).await["latitude"], LONDON.0);
}

#[tokio::test]
async fn who_sets_a_homes_time_and_the_hours_in_its_zone() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let (_, flat) = ask(
        core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
    )
    .await;
    let fid = flat["id"].as_str().unwrap().to_owned();
    let bo = person(
        core,
        "bo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let sb = session(core, &bo);
    let set = json!({ "time_zone": "America/Panama" });
    let (st, e) = ask(
        core,
        &sb,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(set.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{e}");
    let (_, i) = ask(core, &sb, "GET", "/installation", None).await;
    assert!(
        i["homes"][1].get("location").is_none(),
        "the location is for those who set it: {i}"
    );
    assert!(i["homes"][1]["effective"].get("location").is_none(), "{i}");
    // Configure for the flat's place is enough.
    let cy = person(
        core,
        "cy",
        Rights {
            home: Right::See,
            places: [(fid.clone(), Right::Configure)].into(),
            ..Rights::default()
        },
    )
    .await;
    let sc = session(core, &cy);
    let (st, e) = ask(
        core,
        &sc,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(set),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{e}");
    let (st, e) = ask(
        core,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "time_zone": "Asia/Bangkok" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{e}");

    // Dee's hours are from midnight to noon: in Bangkok's and Panama's
    // zones, twelve hours apart, they apply in exactly one of the homes.
    let all = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
        .map(String::from)
        .to_vec();
    let hours = Validity {
        weekly: vec![Period {
            days: all,
            from: "00:00".into(),
            to: "12:00".into(),
        }],
        ..Validity::default()
    };
    let dee = person(
        core,
        "dee",
        Rights {
            home: Right::Control,
            valid: Some(hours.clone()),
            ..Rights::default()
        },
    )
    .await;
    let sd = session(core, &dee);
    let now = now_ms();
    let in_house = hours.open_at(&TimeZone::named("Asia/Bangkok").unwrap(), now);
    let in_flat = hours.open_at(&TimeZone::named("America/Panama").unwrap(), now);
    assert_ne!(in_house, in_flat);
    let (st, e) = ask(core, &sd, "GET", "/devices", None).await;
    assert_eq!(st == StatusCode::OK, in_house, "{e}");
    let (st, e) = ask(core, &sd, "GET", &format!("/homes/{fid}/api/devices"), None).await;
    assert_eq!(st == StatusCode::OK, in_flat, "{e}");
    if !in_flat {
        assert_eq!(e["error"]["code"], "outside_hours");
    }
}

#[tokio::test]
async fn a_building_sets_a_flats_time_and_its_residents_do_not() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let (st, i) = ask(
        core,
        &s,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{i}");
    let (_, flat) = ask(
        core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat 1", "kind": "residence" })),
    )
    .await;
    let fid = flat["id"].as_str().unwrap().to_owned();
    let (st, inv) = ask(
        core,
        &s,
        "POST",
        &format!("/installation/homes/{fid}/invitations"),
        Some(json!({ "name": "Bo" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{inv}");
    let a = call(
        core,
        As::Nobody,
        Some("192.168.1.30"),
        "POST",
        "/invitations/accept",
        Some(json!({ "code": inv["code"], "user": "bo", "password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::CREATED, "{}", a.json);
    let resident = a.cookie.unwrap();

    // The flat's administrator does not move the building's clock.
    let set = json!({ "time_zone": "Europe/Vienna" });
    let (st, e) = ask(
        core,
        &resident,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(set.clone()),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("installation_only"))
    );
    // The building's administrator does, for an occupied flat too.
    let (st, c) = ask(
        core,
        &s,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(set),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["time_zone"], "Europe/Vienna");
    // The resident sees the zone in use in the flat.
    let (_, sys) = ask(core, &resident, "GET", "/system", None).await;
    assert_eq!(sys["time_zone"], "Europe/Vienna");
    assert_eq!(sys["own_time_zone"], true);
    let (_, i) = ask(core, &resident, "GET", "/installation", None).await;
    let mine = &i["homes"][0];
    assert_eq!(mine["time_zone"], "Europe/Vienna", "{i}");
    assert!(mine.get("location").is_none(), "{i}");
}
