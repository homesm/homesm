//! Zones and the map against a core of its own: the circles and their
//! margins, the zones a home sets (checked, recorded and undone), a
//! person's own phone (only theirs to send, at most every 10 s, home and a
//! zone from it, a rule that hears a zone), a car as a source and on the
//! map, who sees whom on the map and the person's own switch, and that no
//! place is written anywhere.

use axum::http::StatusCode;
use homesm_base::Data;
use homesm_protocol as proto;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;
use crate::presence::{By, HOME};

/// The home's place in the tests, in London.
const HERE: (f64, f64) = (51.5111, -0.1349);
/// About 700 m north-east: work.
const WORK: (f64, f64) = (51.5169, -0.1292);

fn fix(at: (f64, f64), acc: f64) -> Fix {
    Fix {
        lat: at.0,
        lon: at.1,
        acc: Some(acc),
        at: 1,
    }
}

/// A point `m` metres north of `from`.
fn north(from: (f64, f64), m: f64) -> (f64, f64) {
    (from.0 + m / 111_195.0, from.1)
}

fn zone(id: &str, at: (f64, f64), radius: i64) -> Zone {
    Zone {
        id: id.into(),
        name: id.trim_start_matches("z_").into(),
        icon: None,
        latitude: at.0,
        longitude: at.1,
        radius,
    }
}

#[test]
fn distances_are_metres_on_the_earth() {
    let d = distance((46.0, 14.0), (47.0, 14.0));
    assert!((d - 111_195.0).abs() < 50.0, "{d}");
    let d = distance(HERE, WORK);
    assert!((650.0..800.0).contains(&d), "{d}");
    assert_eq!(distance(HERE, HERE), 0.0);
}

#[test]
fn a_place_is_in_the_smallest_circle_and_keeps_to_it_within_the_margin() {
    let s = Settings {
        home_radius: 100,
        zones: vec![zone("z_town", HERE, 5_000), zone("z_work", WORK, 150)],
    };
    // At home: in the home's circle, and in the town as well.
    let a = work_out(&s, Some(HERE), &fix(HERE, 10.0), None);
    assert_eq!(a.near, Where::Home);
    assert_eq!(a.zone.as_deref(), Some("z_town"));
    // At work, the smaller circle wins.
    let b = work_out(&s, Some(HERE), &fix(WORK, 20.0), Some(&a));
    assert_eq!(b.near, Where::Away);
    assert_eq!(b.zone.as_deref(), Some("z_work"));
    // Just outside work's circle, within the margin: still at work.
    let c = work_out(&s, Some(HERE), &fix(north(WORK, 170.0), 10.0), Some(&b));
    assert_eq!(c.zone.as_deref(), Some("z_work"));
    // Beyond the margin: back in the town.
    let d = work_out(&s, Some(HERE), &fix(north(WORK, 200.0), 10.0), Some(&c));
    assert_eq!(d.zone.as_deref(), Some("z_town"));
    // Coming the other way, the edge is the circle itself.
    let e = work_out(&s, Some(HERE), &fix(north(WORK, 170.0), 10.0), Some(&d));
    assert_eq!(e.zone.as_deref(), Some("z_town"));
    // A place too inaccurate for work's circle does not come into it.
    let f = work_out(&s, Some(HERE), &fix(WORK, 400.0), Some(&e));
    assert_eq!(f.zone.as_deref(), Some("z_town"));
}

#[test]
fn the_home_circle_has_a_margin_and_ignores_inaccurate_places() {
    let s = Settings::default();
    let home = work_out(&s, Some(HERE), &fix(HERE, 15.0), None);
    assert_eq!(home.near, Where::Home);
    // At the edge, as before: home stays home, and unknown stays unknown.
    let edge = fix(north(HERE, 115.0), 10.0);
    assert_eq!(work_out(&s, Some(HERE), &edge, Some(&home)).near, Where::Home);
    assert_eq!(work_out(&s, Some(HERE), &edge, None).near, Where::Unknown);
    // Far enough: away.
    let gone = work_out(&s, Some(HERE), &fix(north(HERE, 200.0), 10.0), Some(&home));
    assert_eq!(gone.near, Where::Away);
    // In the circle but only to 2 km: it says nothing new.
    let vague = work_out(&s, Some(HERE), &fix(HERE, 2_000.0), Some(&gone));
    assert_eq!(vague.near, Where::Away);
    // A home without a place has no circle.
    assert_eq!(work_out(&s, None, &fix(HERE, 5.0), None).near, Where::Unknown);
}

async fn put_zones(core: &Arc<Core>, s: &str, body: Json) -> crate::api::tests::Answer {
    call(core, As::Cookie(s), None, "PUT", "/zones", Some(body), &[]).await
}

#[tokio::test]
async fn zones_are_checked_get_ids_and_are_undone() {
    let h = home().await;
    let core = &h.core;
    lock(&core.model).meta.location = Some(HERE);
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let r = call(core, As::Cookie(&s), None, "GET", "/zones", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["home_radius"], 100);
    assert_eq!(r.json["home"]["id"], HOME);
    assert_eq!(r.json["zones"], json!([]));
    let r = put_zones(
        core,
        &s,
        json!({ "home_radius": 120, "zones": [
            { "name": "Work", "icon": "work", "latitude": WORK.0, "longitude": WORK.1, "radius": 150 },
            { "name": "Mia's school", "latitude": 51.5083, "longitude": -0.1465, "radius": 200 }
        ] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["zones"][0]["id"], "z_work");
    assert_eq!(r.json["zones"][1]["id"], "z_mia_s_school");
    assert!(r.json["zones"][1].get("icon").is_none());
    // Renamed, the id stays; a name twice, a radius too small, too many: refused.
    let r = put_zones(
        core,
        &s,
        json!({ "home_radius": 120, "zones": [{ "id": "z_work", "name": "Office", "latitude": WORK.0, "longitude": WORK.1, "radius": 150 }] }),
    )
    .await;
    assert_eq!(r.json["zones"][0]["id"], "z_work");
    let twice = json!({ "home_radius": 100, "zones": [
        { "name": "Gym", "latitude": 51.0, "longitude": -1.0, "radius": 100 },
        { "name": "gym", "latitude": 51.1, "longitude": -1.1, "radius": 100 }] });
    let r = put_zones(core, &s, twice).await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/zones/1/name"))
    );
    let small = json!({ "home_radius": 100, "zones": [{ "name": "Gym", "latitude": 51.0, "longitude": -1.0, "radius": 20 }] });
    assert_eq!(
        put_zones(core, &s, small).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let many: Vec<Json> = (0..33)
        .map(|i| json!({ "name": format!("Z{i}"), "latitude": 51.0, "longitude": -1.0, "radius": 100 }))
        .collect();
    let r = put_zones(core, &s, json!({ "home_radius": 100, "zones": many })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = put_zones(core, &s, json!({ "home_radius": 5, "zones": [] })).await;
    assert_eq!(r.json["error"]["field"], "/home_radius");
    // Recorded and undone: the zones before come back, with their ids.
    let r = call(core, As::Cookie(&s), None, "GET", "/changes", None, &[]).await;
    let last = &r.json["entries"][0];
    assert_eq!(last["what"], "zones.changed", "{}", r.json);
    let id = last["id"].as_str().unwrap().to_owned();
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/changes/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["before"]["zones"][1]["id"], "z_mia_s_school", "{}", r.json);
    assert_eq!(r.json["after"]["zones"][0]["name"], "Office");
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        &format!("/changes/{id}/undo"),
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = call(core, As::Cookie(&s), None, "GET", "/zones", None, &[]).await;
    assert_eq!(r.json["zones"][0]["name"], "Work");
    assert_eq!(r.json["zones"][1]["id"], "z_mia_s_school");
    // Someone who may not configure the home may read them, not set them.
    let bo = person(core, "bo", Rights::default()).await;
    let sb = session(core, &bo);
    let r = call(core, As::Cookie(&sb), None, "GET", "/zones", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = put_zones(core, &sb, json!({ "home_radius": 100, "zones": [] })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

async fn presence_put(core: &Arc<Core>, s: &str, who: &str, extra: Json) -> crate::api::tests::Answer {
    let mut body = json!({ "role": "resident", "tracking": true, "share": "household", "sources": [], "leave_delay": "PT0S" });
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    call(
        core,
        As::Cookie(s),
        None,
        "PUT",
        &format!("/people/{who}/presence"),
        Some(body),
        &[],
    )
    .await
}

async fn send(core: &Arc<Core>, s: &str, who: &str, at: (f64, f64), acc: f64) -> crate::api::tests::Answer {
    call(
        core,
        As::Cookie(s),
        None,
        "PUT",
        &format!("/people/{who}/location"),
        Some(json!({ "latitude": at.0, "longitude": at.1, "accuracy": acc })),
        &[],
    )
    .await
}

/// Lets the next place through, as 10 seconds passing would.
fn later(core: &Core, who: &str) {
    if let Some(o) = lock(&core.model).whereabouts.own.get_mut(who) {
        o.fix.at -= OWN_EVERY_MS;
    }
}

fn presence_of(core: &Core, who: &str) -> crate::presence::PersonState {
    lock(&core.model).presence.home(HOME).unwrap().state[who].clone()
}

#[tokio::test]
async fn the_own_phone_is_the_persons_and_puts_them_home_and_in_zones() {
    let h = home().await;
    let core = &h.core;
    lock(&core.model).meta.location = Some(HERE);
    let amy = person(core, "amy", Rights::administrator()).await;
    let bo = person(core, "bo", Rights::default()).await;
    let (sa, sb) = (session(core, &amy), session(core, &bo));
    let r = put_zones(
        core,
        &sa,
        json!({ "home_radius": 100, "zones": [{ "name": "Work", "latitude": WORK.0, "longitude": WORK.1, "radius": 150 }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    // Off until Amy turns it on; an administrator cannot turn it on for Bo.
    assert_eq!(
        send(core, &sa, &amy, HERE, 10.0).await.status,
        StatusCode::CONFLICT
    );
    let r = presence_put(core, &sa, &bo, json!({ "own_location": true })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = presence_put(core, &sa, &amy, json!({ "own_location": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["own_location"], true);
    assert_eq!(r.json["on_map"], true);
    let r = call(core, As::Cookie(&sa), None, "GET", "/session", None, &[]).await;
    assert_eq!(r.json["own_location"], true);
    // Only Amy sends Amy's place.
    assert_eq!(
        send(core, &sb, &amy, HERE, 10.0).await.status,
        StatusCode::FORBIDDEN
    );
    // At home: home, as the location said; a first state, no zone.
    assert_eq!(
        send(core, &sa, &amy, HERE, 12.0).await.status,
        StatusCode::NO_CONTENT
    );
    let st = presence_of(core, &amy);
    assert_eq!(st.state, Where::Home);
    assert_eq!(st.by, Some(By::Location));
    // Again at once: too soon.
    let r = send(core, &sa, &amy, HERE, 12.0).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.json["error"]["retry_after_s"].as_i64().unwrap() >= 1);
    // A rule that hears Work.
    let rule = json!({
        "format": 1, "type": "rule", "id": "at_work", "name": "At work", "enabled": true,
        "when": [{ "id": "w", "kind": "presence", "who": [amy], "change": "arrives", "place": "z_work" }],
        "then": [{ "id": "tell", "do": "notify", "to": [bo], "message": [{ "text": "Amy is at work" }] }]
    });
    let r = call(
        core,
        As::Cookie(&sa),
        None,
        "POST",
        "/automation/rules",
        Some(rule),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // At work: away (no leave delay) and at Work.
    later(core, &amy);
    assert_eq!(
        send(core, &sa, &amy, WORK, 20.0).await.status,
        StatusCode::NO_CONTENT
    );
    let st = presence_of(core, &amy);
    assert_eq!(st.state, Where::Away);
    let r = call(core, As::Cookie(&sb), None, "GET", "/presence", None, &[]).await;
    let me = r.json["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == amy.as_str())
        .unwrap()
        .clone();
    assert_eq!(me["presence"]["zone"], "z_work", "{me}");
    assert!(me["presence"]["zone_since"].is_string());
    let mut told = false;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        told = lock(&core.notifications).iter().any(|n| n.person == bo);
        if told {
            break;
        }
    }
    assert!(told, "the rule heard Amy arrive at work");
    // Nothing of it is in the activity log.
    let zone_entries = lock(&core.history)
        .recent_activity()
        .filter(|a| {
            a.data
                .as_deref()
                .is_some_and(|d| d.contains("z_work") || d.contains("latitude"))
        })
        .count();
    assert_eq!(zone_entries, 0);
    // The map: Bo sees Amy at work while she is on the map, not once she
    // turned it off; and an administrator does not turn it on again.
    let r = call(core, As::Cookie(&sb), None, "GET", "/map", None, &[]).await;
    assert_eq!(r.json["people"][0]["id"], amy.as_str(), "{}", r.json);
    assert_eq!(r.json["people"][0]["zone"], "z_work");
    assert!(r.json["people"][0].get("device").is_none());
    let r = presence_put(core, &sa, &amy, json!({ "on_map": false })).await;
    assert_eq!(r.json["on_map_off_by"], "person");
    let r = call(core, As::Cookie(&sb), None, "GET", "/map", None, &[]).await;
    assert_eq!(r.json["people"], json!([]), "{}", r.json);
    let r = call(core, As::Cookie(&sa), None, "GET", "/map", None, &[]).await;
    assert_eq!(r.json["people"][0]["id"], amy.as_str(), "Amy sees herself");
    let cleo = person(core, "cleo", Rights::administrator()).await;
    let sc = session(core, &cleo);
    let r = presence_put(core, &sc, &amy, json!({ "on_map": true })).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    // Turning her phone's place off forgets it.
    let r = presence_put(core, &sa, &amy, json!({ "own_location": false })).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(lock(&core.model).whereabouts.own_fix(&amy).is_none());
    // A visitor does not see the zones.
    let r = presence_put(core, &sa, &bo, json!({ "role": "visitor" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(core, As::Cookie(&sb), None, "GET", "/zones", None, &[]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

fn car(core: &Arc<Core>, id: &str) -> String {
    core.module_devices(
        "cars",
        vec![
            proto::Device::new(
                id,
                vec![proto::Identifier::new("vin", id)],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("vehicle")],
                )],
            )
            .kind("car"),
        ],
        false,
    );
    lock(&core.model).by_module[&("cars".to_owned(), id.to_owned())].clone()
}

fn drive(core: &Arc<Core>, id: &str, at: (f64, f64)) {
    core.module_readings(
        "cars",
        vec![
            proto::Reading::new(id, "main", "vehicle", "latitude", Data::Number(at.0)),
            proto::Reading::new(id, "main", "vehicle", "longitude", Data::Number(at.1)),
        ],
    );
}

#[tokio::test]
async fn a_car_is_on_the_map_and_may_be_a_source_and_nothing_is_written() {
    let h = home().await;
    let core = &h.core;
    lock(&core.model).meta.location = Some(HERE);
    let amy = person(core, "amy", Rights::administrator()).await;
    let sa = session(core, &amy);
    put_zones(
        core,
        &sa,
        json!({ "home_radius": 100, "zones": [{ "name": "Work", "latitude": WORK.0, "longitude": WORK.1, "radius": 150 }] }),
    )
    .await;
    let d = car(core, "vin1");
    drive(core, "vin1", HERE);
    // On the map for whoever sees it, in the home's circle.
    let r = call(core, As::Cookie(&sa), None, "GET", "/map", None, &[]).await;
    assert_eq!(r.json["devices"][0]["device"], d.as_str(), "{}", r.json);
    assert_eq!(r.json["devices"][0]["zone"], HOME);
    // Amy's source: she is home with it, and leaves with it.
    let r = presence_put(
        core,
        &sa,
        &amy,
        json!({ "sources": [{ "device": d, "part": "main" }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(presence_of(core, &amy).state, Where::Home);
    drive(core, "vin1", WORK);
    assert_eq!(presence_of(core, &amy).state, Where::Away);
    let r = call(core, As::Cookie(&sa), None, "GET", "/presence", None, &[]).await;
    assert_eq!(r.json["people"][0]["presence"]["zone"], "z_work", "{}", r.json);
    assert_eq!(r.json["people"][0]["presence"]["by"]["kind"], "source");
    // A source shows as its person, with the device for her.
    let r = call(core, As::Cookie(&sa), None, "GET", "/map", None, &[]).await;
    assert_eq!(r.json["devices"], json!([]));
    assert_eq!(r.json["people"][0]["device"], d.as_str());
    // Nothing of where the car was is kept: no last value, no history.
    core.flush(true).await;
    let ids: Vec<i64> = {
        let m = lock(&core.model);
        ["latitude", "longitude"]
            .iter()
            .filter_map(|v| {
                m.value_ids
                    .get(&(
                        d.clone(),
                        "main".to_owned(),
                        "vehicle".to_owned(),
                        (*v).to_owned(),
                    ))
                    .copied()
            })
            .collect()
    };
    assert_eq!(ids.len(), 2);
    let (last, samples) = core
        .db
        .call(move |dbs| {
            let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
            let last: i64 = dbs
                .state
                .query_row(
                    &format!("SELECT count(*) FROM last WHERE value_id IN ({list})"),
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            let samples = dbs
                .history(now_ms())?
                .query_row(
                    &format!("SELECT count(*) FROM sample WHERE value_id IN ({list})"),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(|e| e.to_string())?;
            Ok((last, samples))
        })
        .await
        .unwrap();
    assert_eq!((last, samples), (0, 0));
}
