//! A building through the API as the program serves it: a household stays
//! as it is; a household becomes a building and back, everyone keeping what
//! they saw; the building's administrators open the common areas and a
//! vacant flat, and of an occupied flat see only its devices as hardware;
//! a flat's people are its members; pausing a flat's rules; the alarms the
//! building's administrators are told of.

use axum::http::StatusCode;
use serde_json::{Value as Json, json};

use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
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

const PASSWORD: &str = crate::api::tests::PASSWORD;

/// A building of one household's first home, made the common areas, and a
/// vacant flat; Amy is its administrator. Answers Amy's session and the
/// flat's id.
async fn building(h: &crate::api::tests::Home) -> (String, String) {
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (st, i) = ask(
        &h.core,
        &s,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{i}");
    let (st, flat) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat 1", "kind": "residence" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    // Energy on in the flat, as its administrator turns it on (energy/switch.rs).
    crate::api::tests::energy_on(&h.core, &fid).await;
    (s, fid)
}

/// In a home a person opens through the building, being no member of it,
/// their calendar view "Me" still names them: it is not taken for that of
/// someone who left.
#[tokio::test]
async fn a_calendar_view_names_the_person_in_a_home_they_are_no_member_of() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    assert!(lock(&h.core.model).building.membership(&fid, "u_amy").is_none());
    let path = format!("/homes/{fid}/api/calendar/view");
    let (st, v) = ask(&h.core, &s, "GET", &path, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["sets"][1]["people"], json!(["u_amy"]), "{v}");
    assert_eq!(v["sets"][1].get("nothing"), None, "{v}");
    let (st, kept) = ask(&h.core, &s, "PUT", &path, Some(v.clone())).await;
    assert_eq!(st, StatusCode::OK, "{kept}");
    assert_eq!(kept["sets"], v["sets"], "{kept}");
}

#[tokio::test]
async fn a_household_stays_as_it_is() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (_, i) = ask(&h.core, &s, "GET", "/installation", None).await;
    assert_eq!(i["use"], "household");
    assert!(i.get("installation").is_none());
    assert!(i["homes"][0].get("kind").is_none(), "{i}");
    let (_, se) = ask(&h.core, &s, "GET", "/session", None).await;
    assert!(
        se.get("use").is_none() && se.get("installation").is_none(),
        "{se}"
    );
    // The building's pages are no household's.
    let (st, e) = ask(&h.core, &s, "GET", "/installation/people", None).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("installation_only"))
    );
    let (st, _) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat", "kind": "residence" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "a kind only in a building");
    // Nothing of a building is stored.
    let n: i64 = h
        .core
        .db
        .call(|d| {
            d.home
                .query_row(
                    "SELECT (SELECT count(*) FROM home) + (SELECT count(*) FROM membership)",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn a_household_becomes_a_building_and_back() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let bo = person(
        &h.core,
        "bo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let s = session(&h.core, &amy);
    let sb = session(&h.core, &bo);
    let (_, flat) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
    )
    .await;
    let fid = flat["id"].as_str().unwrap().to_owned();
    // Bo may not turn it into a building.
    let (st, _) = ask(
        &h.core,
        &sb,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, i) = ask(
        &h.core,
        &s,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{i}");
    assert_eq!(i["use"], "building");
    assert_eq!(i["installation"], "administer");
    assert_eq!(i["homes"][0]["kind"], "common");
    assert_eq!(i["homes"][1]["kind"], "residence");
    assert_eq!(i["homes"][1]["occupied"], true, "Amy and Bo are its members: {i}");
    // Everyone sees what they saw before: Bo controls both homes.
    let (_, se) = ask(&h.core, &sb, "GET", "/session", None).await;
    assert_eq!(se["use"], "building");
    assert_eq!(se["rights"]["home"], "control");
    assert!(se.get("installation").is_none());
    assert_eq!(se["homes"], 2);
    let (st, _) = ask(&h.core, &sb, "GET", &format!("/homes/{fid}/api/places"), None).await;
    assert_eq!(st, StatusCode::OK);
    // The people of a home are its members.
    let (_, people) = ask(&h.core, &s, "GET", &format!("/homes/{fid}/api/people"), None).await;
    assert_eq!(people.as_array().unwrap().len(), 2, "{people}");
    // Back is refused while two homes exist.
    let (st, _) = ask(
        &h.core,
        &s,
        "PATCH",
        "/installation",
        Some(json!({ "use": "household" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    // An occupied flat is not removed; its members leave first.
    let (st, e) = ask(&h.core, &s, "DELETE", &format!("/installation/homes/{fid}"), None).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("not_vacant"))
    );
    for who in [&bo, &amy] {
        let (st, e) = ask(
            &h.core,
            &s,
            "DELETE",
            &format!("/homes/{fid}/api/people/{who}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT, "{e}");
    }
    assert!(
        lock(&h.core.model).people.contains_key(&bo),
        "Bo is still a member of the common areas"
    );
    let (st, _) = ask(&h.core, &s, "DELETE", &format!("/installation/homes/{fid}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, i) = ask(
        &h.core,
        &s,
        "PATCH",
        "/installation",
        Some(json!({ "use": "household" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{i}");
    assert_eq!(i["use"], "household");
    let m = lock(&h.core.model);
    assert!(m.people[&amy].rights.is_admin());
    assert_eq!(m.people[&bo].rights.home, Right::Control);
    assert!(!m.building.on && m.building.members.is_empty());
}

#[tokio::test]
async fn the_building_sees_the_hardware_of_an_occupied_flat_only() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    // A vacant flat is the building's to prepare.
    let (st, room) = ask(
        &h.core,
        &s,
        "POST",
        &f("/places"),
        Some(json!({ "name": "Kitchen", "type": "room", "parent": fid })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{room}");
    let (st, lamp) = ask(
        &h.core,
        &s,
        "POST",
        &f("/devices/helpers"),
        Some(json!({ "type": "toggle", "name": "Lamp" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{lamp}");
    // Its first member is its administrator.
    let (st, e) = ask(
        &h.core,
        &s,
        "POST",
        &f("/people"),
        Some(
            json!({ "name": "Rita", "user": "rita", "password": PASSWORD, "rights": { "home": "control" } }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    let (st, rita) = ask(
        &h.core,
        &s,
        "POST",
        &f("/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": PASSWORD, "rights": { "home": "administer" } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{rita}");
    let rita = rita["id"].as_str().unwrap().to_owned();
    // Occupied: the building no longer opens it.
    let (st, _) = ask(&h.core, &s, "GET", &f("/places"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = ask(&h.core, &s, "GET", &f("/history/activity?limit=5"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, i) = ask(&h.core, &s, "GET", "/installation", None).await;
    let fj = i["homes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == fid.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        (fj["occupied"].as_bool(), fj["open"].as_bool()),
        (Some(true), Some(false)),
        "{fj}"
    );
    assert_eq!(fj["members"], 1);
    assert!(fj.get("documents").is_none());
    // Its devices as hardware, with their home.
    let (st, devices) = ask(&h.core, &s, "GET", "/installation/devices", None).await;
    assert_eq!(st, StatusCode::OK, "{devices}");
    assert!(
        devices
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["home"] == fid.as_str() && d["name"] == "Lamp")
    );
    let (_, people) = ask(&h.core, &s, "GET", "/installation/people", None).await;
    assert!(
        people
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == rita.as_str() && p["homes"][0]["administrator"] == true),
        "{people}"
    );
    // Rita: her flat, as a home of her own; nothing of the building's.
    let sr = session(&h.core, &rita);
    let (_, se) = ask(&h.core, &sr, "GET", "/session", None).await;
    assert_eq!(se["home"], fid.as_str());
    assert_eq!(se["homes"], 1);
    assert_eq!(se["rights"]["home"], "administer");
    let (st, places) = ask(&h.core, &sr, "GET", "/places", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(places.as_array().unwrap().iter().any(|p| p["name"] == "Kitchen"));
    let (_, people) = ask(&h.core, &sr, "GET", "/people", None).await;
    assert_eq!(
        people.as_array().unwrap().len(),
        1,
        "only the flat's members: {people}"
    );
    for (method, path, body) in [
        ("GET", "/installation/people", None),
        ("POST", "/installation/homes", Some(json!({ "name": "Flat 2" }))),
        ("PATCH", "/system", Some(json!({ "time_zone": "UTC" }))),
        ("POST", "/system/safe-mode", Some(json!({ "on": true }))),
    ] {
        let (st, e) = ask(&h.core, &sr, method, path, body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{method} {path}: {e}");
    }
    let (st, _) = ask(&h.core, &sr, "GET", "/system/backups", None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = ask(&h.core, &sr, "GET", "/homes/p_home/api/places", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "the common areas are not hers to open");
    // The flat keeps an administrator.
    let (st, _) = ask(
        &h.core,
        &sr,
        "PATCH",
        &format!("/people/{rita}"),
        Some(json!({ "rights": { "home": "control" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "the only member may step down");
    let (st, bo) = ask(
        &h.core,
        &sr,
        "POST",
        "/people",
        Some(json!({ "name": "Bo", "user": "bo", "password": PASSWORD, "rights": { "home": "see" } })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "Rita controls only now: {bo}");
}

/// A rule that turns a toggle off again when it is turned on.
fn back_off(device: &str) -> Json {
    json!({
        "format": 1, "type": "rule", "id": "back_off", "name": "Back off", "enabled": true,
        "when": [{ "id": "on", "kind": "value_changes", "value": { "device": device, "part": "main", "capability": "onoff", "value": "on" }, "to": { "bool": true } }],
        "then": [{ "id": "off", "do": "command", "target": { "device": device, "part": "main" }, "capability": "onoff", "command": "turn_off" }],
    })
}

async fn switch(core: &std::sync::Arc<Core>, s: &str, device: &str) {
    for c in ["turn_off", "turn_on"] {
        let (st, e) = ask(
            core,
            s,
            "POST",
            &format!("/devices/{device}/command"),
            Some(json!({ "part": "main", "capability": "onoff", "command": c })),
        )
        .await;
        assert_eq!(st, StatusCode::ACCEPTED, "{e}");
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
}

#[tokio::test]
async fn a_flats_rules_paused_by_the_building() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let (_, rita) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/homes/{fid}/api/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": PASSWORD, "rights": { "home": "administer" } })),
    )
    .await;
    let rita = rita["id"].as_str().unwrap().to_owned();
    let sr = session(&h.core, &rita);
    let (_, t) = ask(
        &h.core,
        &sr,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": "Switch" })),
    )
    .await;
    let t = t["id"].as_str().unwrap().to_owned();
    let (st, e) = ask(&h.core, &sr, "POST", "/automation/rules", Some(back_off(&t))).await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    // Rita may not pause her rules herself; the building may.
    let (st, _) = ask(
        &h.core,
        &sr,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(json!({ "paused": true })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, j) = ask(
        &h.core,
        &s,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(json!({ "paused": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert!(j["paused"]["at"].is_string(), "{j}");
    switch(&h.core, &sr, &t).await;
    let (_, traces) = ask(&h.core, &sr, "GET", "/automation/rules/back_off/traces", None).await;
    assert_eq!(traces[0]["result"], "ignored", "{traces}");
    let (_, notes) = ask(&h.core, &sr, "GET", "/notifications", None).await;
    assert!(notes.to_string().contains("paused every rule"), "{notes}");
    // Rita resumes them.
    let (st, j) = ask(
        &h.core,
        &sr,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(json!({ "paused": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{j}");
    switch(&h.core, &sr, &t).await;
    let (_, traces) = ask(&h.core, &sr, "GET", "/automation/rules/back_off/traces", None).await;
    assert_ne!(traces[0]["result"], "ignored", "{traces}");
}

#[tokio::test]
async fn a_leak_in_a_flat_reaches_the_building() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let (_, rita) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/homes/{fid}/api/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": PASSWORD, "rights": { "home": "administer" } })),
    )
    .await;
    assert!(rita["id"].is_string(), "{rita}");
    let (_, t) = ask(
        &h.core,
        &s,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": "Valve" })),
    )
    .await;
    let d = t["id"].as_str().unwrap().to_owned();
    lock(&h.core.model).devices.get_mut(&d).unwrap().home = fid.clone();
    let key = (
        d.clone(),
        "main".to_owned(),
        "water_leak".to_owned(),
        "leak".to_owned(),
    );
    super::on_values(
        &h.core,
        &[(
            key.into(),
            Some(homesm_base::Data::Bool(false)),
            homesm_base::Data::Bool(true),
        )],
    );
    let (_, notes) = ask(&h.core, &s, "GET", "/notifications", None).await;
    let text = notes.to_string();
    assert!(
        text.contains("A water leak detected") && text.contains("Flat 1"),
        "{notes}"
    );
}

#[tokio::test]
async fn the_common_areas_share_a_device_with_a_flat() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    let (_, rita) = ask(
        &h.core,
        &s,
        "POST",
        &f("/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": PASSWORD, "rights": { "home": "administer" } })),
    )
    .await;
    let rita = rita["id"].as_str().unwrap().to_owned();
    let sr = session(&h.core, &rita);
    // The entrance door, a switch of the common areas here.
    let (_, door) = ask(
        &h.core,
        &s,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": "Entrance" })),
    )
    .await;
    let door = door["id"].as_str().unwrap().to_owned();
    let command = json!({ "part": "main", "capability": "onoff", "command": "turn_on" });
    let (st, _) = ask(
        &h.core,
        &sr,
        "POST",
        &format!("/devices/{door}/command"),
        Some(command.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "nothing is shared yet");
    // Only the common areas share, and only with a flat.
    let (st, _) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/grants",
        Some(json!({ "home": fid, "to": "p_home", "device": door, "right": "see" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, sr2) = ask(
        &h.core,
        &sr,
        "POST",
        "/installation/grants",
        Some(json!({ "home": "p_home", "to": fid, "device": door, "right": "control" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{sr2}");
    let (st, g) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/grants",
        Some(json!({ "home": "p_home", "to": fid, "device": door, "right": "control" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{g}");
    let gid = g["id"].as_str().unwrap().to_owned();
    // Rita sees it, shared, and commands it.
    let (_, devices) = ask(&h.core, &sr, "GET", "/devices", None).await;
    let d = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == door.as_str())
        .cloned()
        .unwrap();
    assert_eq!(d["shared"]["right"], "control", "{d}");
    assert_eq!(d["shared"]["name"], "Our home");
    assert!(d.get("place").is_none());
    let (st, e) = ask(
        &h.core,
        &sr,
        "POST",
        &format!("/devices/{door}/command"),
        Some(command.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{e}");
    // It is not hers to change, nor its history to read.
    let (st, _) = ask(
        &h.core,
        &sr,
        "PATCH",
        &format!("/devices/{door}"),
        Some(json!({ "name": "Door" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let from = "2026-01-01T00:00:00Z";
    let (st, _) = ask(
        &h.core,
        &sr,
        "GET",
        &format!("/history/samples?device={door}&part=main&capability=onoff&value=on&from={from}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Her rule hears it and commands it.
    let (st, e) = ask(&h.core, &sr, "POST", "/automation/rules", Some(back_off(&door))).await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    switch(&h.core, &s, &door).await;
    let (_, traces) = ask(&h.core, &sr, "GET", "/automation/rules/back_off/traces", None).await;
    assert!(
        !traces.as_array().unwrap().is_empty(),
        "the flat's rule ran on the shared device"
    );
    // Withdrawn: gone at once.
    let (st, _) = ask(
        &h.core,
        &s,
        "DELETE",
        &format!("/installation/grants/{gid}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, devices) = ask(&h.core, &sr, "GET", "/devices", None).await;
    assert!(
        devices
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["id"] != door.as_str())
    );
    let (st, _) = ask(
        &h.core,
        &sr,
        "POST",
        &format!("/devices/{door}/command"),
        Some(command),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, rule) = ask(&h.core, &sr, "GET", "/automation/rules/back_off", None).await;
    assert!(
        rule["state"]["problems"]
            .as_array()
            .is_some_and(|p| !p.is_empty()),
        "the rule finds the device no longer: {rule}"
    );
}

#[tokio::test]
async fn a_shared_right_and_parts() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let (_, rita) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/homes/{fid}/api/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": PASSWORD, "rights": { "home": "administer" } })),
    )
    .await;
    let sr = session(&h.core, rita["id"].as_str().unwrap());
    // The cleaner: the flat's kitchen alone, nothing of what is shared.
    let (_, room) = ask(
        &h.core,
        &sr,
        "POST",
        "/places",
        Some(json!({ "name": "Kitchen", "type": "room", "parent": fid })),
    )
    .await;
    let (st, cy) = ask(
        &h.core,
        &sr,
        "POST",
        "/people",
        Some(json!({ "name": "Cy", "user": "cy", "password": PASSWORD, "rights": { "home": "none", "places": { room["id"].as_str().unwrap(): "control" } } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cy}");
    let cy = cy["id"].as_str().unwrap().to_owned();
    let sc = session(&h.core, &cy);
    let (_, door) = ask(
        &h.core,
        &s,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": "Entrance" })),
    )
    .await;
    let door = door["id"].as_str().unwrap().to_owned();
    let (st, g) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/grants",
        Some(json!({ "home": "p_home", "to": fid, "device": door, "parts": ["main"], "right": "control" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{g}");
    let (st, _) = ask(&h.core, &sc, "GET", &format!("/devices/{door}"), None).await;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "Cy's shared right is her home right: none"
    );
    let (st, _) = ask(
        &h.core,
        &sr,
        "PATCH",
        &format!("/people/{cy}"),
        Some(json!({ "rights": { "home": "none", "shared": "see" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, d) = ask(&h.core, &sc, "GET", &format!("/devices/{door}"), None).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert_eq!(d["shared"]["parts"], json!(["main"]));
    let (st, _) = ask(
        &h.core,
        &sc,
        "POST",
        &format!("/devices/{door}/command"),
        Some(json!({ "part": "main", "capability": "onoff", "command": "turn_on" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "see only");
}

// ------------------------------------------------------------------ moving in and out

/// A device of a module that is not running, reported into `home`.
fn module_device(core: &std::sync::Arc<Core>, home: &str, id: &str, model: &str) -> String {
    use homesm_protocol as proto;
    lock(&core.adding).hint("sim", id, home);
    let d = proto::Device::new(
        id,
        vec![proto::Identifier::new("mac", id)],
        proto::Availability::Online,
        vec![proto::Part::new(
            "main",
            vec![proto::PartCapability::new("onoff")],
        )],
    )
    .kind("plug")
    .model(model);
    core.module_devices("sim", vec![d], false);
    lock(&core.model).device_id_for("sim", id).cloned().unwrap()
}

/// Invites a resident into `fid` and lets them accept as `user`; answers
/// their session.
async fn move_in(core: &std::sync::Arc<Core>, s: &str, fid: &str, user: &str) -> String {
    let (st, inv) = ask(
        core,
        s,
        "POST",
        &format!("/installation/homes/{fid}/invitations"),
        Some(json!({ "name": "Amy Brown" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{inv}");
    let a = call(
        core,
        As::Nobody,
        Some("192.168.1.30"),
        "POST",
        "/invitations/accept",
        Some(json!({ "code": inv["code"], "user": user, "password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::CREATED, "{}", a.json);
    a.cookie.unwrap()
}

async fn finished(core: &std::sync::Arc<Core>, op: &str) -> Json {
    for _ in 0..200 {
        if let Some(o) = lock(&core.ops).get(op).filter(|o| o.is_final()) {
            return o.json();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the operation {op} did not end");
}

#[tokio::test]
async fn a_resident_moves_in_with_an_invitation() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    // The building prepares the vacant flat with a rule of its own.
    let (_, t) = ask(
        &h.core,
        &s,
        "POST",
        &f("/devices/helpers"),
        Some(json!({ "type": "toggle", "name": "Setback" })),
    )
    .await;
    let t = t["id"].as_str().unwrap().to_owned();
    let (st, e) = ask(&h.core, &s, "POST", &f("/automation/rules"), Some(back_off(&t))).await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    // An invitation for the common areas is refused; one for the flat is shown once.
    let (st, _) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/homes/p_home/invitations",
        Some(json!({ "name": "Nobody" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, inv) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/installation/homes/{fid}/invitations"),
        Some(json!({ "name": "Amy Brown" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{inv}");
    let code = inv["code"].as_str().unwrap().to_owned();
    assert_eq!(code.replace('-', "").len(), 12, "{code}");
    let (_, list) = ask(
        &h.core,
        &s,
        "GET",
        &format!("/installation/homes/{fid}/invitations"),
        None,
    )
    .await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert!(list[0].get("code").is_none(), "the code is shown once: {list}");
    // A wrong code, then the right one with a new sign-in.
    let accept = |body: Json| {
        call(
            &h.core,
            As::Nobody,
            Some("192.168.1.30"),
            "POST",
            "/invitations/accept",
            Some(body),
            &[],
        )
    };
    let a = accept(json!({ "code": "aaaa-bbbb-cccc", "user": "nina", "password": PASSWORD })).await;
    assert_eq!(
        (a.status, a.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/code"))
    );
    let a = accept(json!({ "code": code, "user": "nina", "password": PASSWORD })).await;
    assert_eq!(a.status, StatusCode::CREATED, "{}", a.json);
    let sa = a.cookie.unwrap();
    // One use.
    let a = accept(json!({ "code": code, "user": "nina_2", "password": PASSWORD })).await;
    assert_eq!(a.status, StatusCode::UNPROCESSABLE_ENTITY);
    // Amy runs the flat; the building no longer sees inside it.
    let (_, se) = ask(&h.core, &sa, "GET", "/session", None).await;
    assert_eq!(se["rights"]["home"], "administer", "{se}");
    assert_eq!(se["home"], fid.as_str(), "{se}");
    let (st, _) = ask(&h.core, &s, "GET", &f("/devices"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // The building's rule is set aside, off.
    let (_, aside) = ask(&h.core, &sa, "GET", "/set-aside", None).await;
    assert_eq!(aside[0]["id"], "back_off", "{aside}");
    assert_eq!(aside[0]["enabled"], true);
    let (_, rule) = ask(&h.core, &sa, "GET", "/automation/rules/back_off", None).await;
    assert_eq!(rule["document"]["enabled"], false, "{rule}");
    // Amy takes it over: on again, and off the list.
    let (st, _) = ask(&h.core, &sa, "POST", "/set-aside/rules/back_off", None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, rule) = ask(&h.core, &sa, "GET", "/automation/rules/back_off", None).await;
    assert_eq!(rule["document"]["enabled"], true, "{rule}");
    let (_, aside) = ask(&h.core, &sa, "GET", "/set-aside", None).await;
    assert_eq!(aside, json!([]));
    // At most ten wait for a flat.
    for i in 0..10 {
        let (st, e) = ask(
            &h.core,
            &s,
            "POST",
            &format!("/installation/homes/{fid}/invitations"),
            Some(json!({ "name": format!("Guest {i}") })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{e}");
    }
    let (st, e) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/installation/homes/{fid}/invitations"),
        Some(json!({ "name": "One more" })),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("limit_reached"))
    );
    let (_, list) = ask(
        &h.core,
        &s,
        "GET",
        &format!("/installation/homes/{fid}/invitations"),
        None,
    )
    .await;
    let first = list[0]["id"].as_str().unwrap().to_owned();
    let (st, _) = ask(
        &h.core,
        &s,
        "DELETE",
        &format!("/installation/invitations/{first}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn a_move_into_a_vacant_flat_sets_aside_a_rule_that_uses_chat_and_finishes() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    // A rule of the building's that uses chat, as a move-out leaves one:
    // chat is off in a vacant flat, which is its only problem.
    let doc = json!({ "format": 1, "type": "rule", "id": "good_night", "name": "Good night", "enabled": true,
        "when": [{ "id": "said", "kind": "message", "in": "home" }],
        "then": [{ "id": "w", "do": "send_message", "to": "reply", "text": [{ "text": "Good night." }] }] });
    crate::automation::load_documents(
        &h.core,
        vec![(
            fid.clone(),
            "rule".into(),
            "good_night".into(),
            doc.to_string(),
            homesm_base::time::now_ms(),
            Some("u_amy".into()),
        )],
    );
    let state = lock(&h.core.auto)
        .engine(&fid)
        .and_then(|e| e.state(homesm_rules::DocKind::Rule, "good_night"))
        .unwrap();
    assert!(!state.broken, "{:?}", state.problems);
    assert_eq!(state.problems[0].code.as_str(), "chat_off");
    // The residents move in: the acceptance finishes, the rule switched off
    // and set aside as it was.
    let sa = move_in(&h.core, &s, &fid, "bo").await;
    let (_, aside) = ask(&h.core, &sa, "GET", "/set-aside", None).await;
    assert_eq!(aside[0]["id"], "good_night", "{aside}");
    assert_eq!(aside[0]["enabled"], true);
    let (_, rule) = ask(&h.core, &sa, "GET", "/automation/rules/good_night", None).await;
    assert_eq!(rule["document"]["enabled"], false, "{rule}");
    // Taken over while chat is off there: on again.
    let (st, e) = ask(&h.core, &sa, "POST", "/set-aside/rules/good_night", None).await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{e}");
    let (_, rule) = ask(&h.core, &sa, "GET", "/automation/rules/good_night", None).await;
    assert_eq!(rule["document"]["enabled"], true, "{rule}");
}

#[tokio::test]
async fn someone_who_signs_in_here_joins_with_the_code_alone() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let sa = move_in(&h.core, &s, &fid, "nina").await;
    let (_, f2) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat 2", "kind": "residence" })),
    )
    .await;
    let f2 = f2["id"].as_str().unwrap().to_owned();
    let (_, inv) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/installation/homes/{f2}/invitations"),
        Some(json!({ "name": "Amy" })),
    )
    .await;
    let a = call(
        &h.core,
        As::Cookie(&sa),
        Some("192.168.1.30"),
        "POST",
        "/invitations/accept",
        Some(json!({ "code": inv["code"] })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    let m = lock(&h.core.model);
    assert_eq!(m.building.homes_of("u_nina").len(), 2);
}

#[tokio::test]
async fn a_flat_moves_out() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    // Before anyone lives there: a thermostat that stays, and its history.
    let fixture = module_device(&h.core, &fid, "f1", "Thermostat");
    let (st, d) = ask(
        &h.core,
        &s,
        "PATCH",
        &format!("/installation/devices/{fixture}"),
        Some(json!({ "fixture": true })),
    )
    .await;
    assert_eq!((st, d["fixture"].as_bool()), (StatusCode::OK, Some(true)), "{d}");
    let sa = move_in(&h.core, &s, &fid, "nina").await;
    // Amy's own things: a plug, a helper, a rule, a new name for the thermostat.
    let plug = module_device(&h.core, &fid, "p1", "Plug");
    let (_, t) = ask(
        &h.core,
        &sa,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": "Mine" })),
    )
    .await;
    let t = t["id"].as_str().unwrap().to_owned();
    let (st, e) = ask(&h.core, &sa, "POST", "/automation/rules", Some(back_off(&t))).await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    let (st, _) = ask(
        &h.core,
        &sa,
        "PATCH",
        &format!("/devices/{fixture}"),
        Some(json!({ "name": "Amy's heating" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let vid = {
        let mut m = lock(&h.core.model);
        m.value_id(&(fixture.clone(), "main".into(), "onoff".into(), "on".into()))
            .0
    };
    let now = homesm_base::time::now_ms();
    h.core
        .db
        .call(move |dbs| {
            dbs.history(now)?
                .execute(
                    &format!(
                        "INSERT INTO state_change (b, value_id, t, state) VALUES (?2 / {}, ?1, ?2, 1)",
                        crate::db::SAMPLE_BUCKET
                    ),
                    rusqlite::params![vid, now],
                )
                .map_err(|e| e.to_string())?;
            dbs.stats
                .execute(
                    &format!(
                        "INSERT INTO stat_hour (d, value_id, start, last) VALUES (?2 / {}, ?1, ?2, 1)",
                        crate::db::HOUR_BUCKET
                    ),
                    rusqlite::params![vid, now],
                )
                .map_err(|e| e.to_string())?;
            // A record of history brought in for it (energy/brought.rs).
            dbs.stats
                .execute(
                    "INSERT INTO energy_import (value_id, own_first, doc) VALUES (?1, ?2, '{}')",
                    rusqlite::params![vid, now],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    // The check, for the building and for Amy.
    let (st, c) = ask(
        &h.core,
        &s,
        "GET",
        &format!("/installation/homes/{fid}/move-out"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    let fates: std::collections::BTreeMap<String, String> = c["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["id"].as_str().unwrap().to_owned(),
                d["fate"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(fates[&fixture], "stays");
    assert_eq!(fates[&plug], "removed");
    assert_eq!(fates[&t], "deleted");
    assert_eq!(c["people"][0]["stays"], false, "{c}");
    assert_eq!(c["documents"], 1);
    let (st, _) = ask(&h.core, &sa, "GET", "/move-out", None).await;
    assert_eq!(st, StatusCode::OK);
    // A time at most 90 days ahead, kept, told, and withdrawn.
    let far = homesm_base::time::format_rfc3339(now + 91 * homesm_base::time::DAY);
    let (st, _) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/installation/homes/{fid}/move-out"),
        Some(json!({ "at": far })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let soon = homesm_base::time::format_rfc3339(now + homesm_base::time::DAY);
    let (st, w) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/installation/homes/{fid}/move-out"),
        Some(json!({ "at": soon })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{w}");
    assert!(w["at"].is_string() && w["by_name"] == "amy", "{w}");
    let (_, notes) = ask(&h.core, &sa, "GET", "/notifications", None).await;
    assert!(notes.to_string().contains("moves out"), "{notes}");
    assert!(crate::building::moves::next_due(&h.core).is_some());
    let (st, _) = ask(&h.core, &sa, "DELETE", "/move-out", None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(crate::building::moves::next_due(&h.core).is_none());
    // Amy moves out now, leaving nothing behind.
    let (st, op) = ask(&h.core, &sa, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let op = finished(&h.core, op["id"].as_str().unwrap()).await;
    assert_eq!(op["state"], "done", "{op}");
    assert!(
        op["error"].as_str().unwrap_or_default().contains("Plug"),
        "a plug whose module is not running: {op}"
    );
    {
        let m = lock(&h.core.model);
        assert!(!m.building.occupied(&fid));
        assert!(!m.people.contains_key("u_nina"), "Nina had no other home here");
        assert!(!m.devices.contains_key(&plug) && !m.devices.contains_key(&t));
        let d = m.devices.get(&fixture).unwrap();
        assert_eq!(d.name, "Thermostat", "the fixture's own name again");
    }
    assert_eq!(crate::automation::documents_of(&h.core, &fid).len(), 0);
    let left: i64 = h
        .core
        .db
        .call(move |dbs| {
            let a: i64 = dbs
                .history(now)?
                .query_row(
                    "SELECT count(*) FROM state_change WHERE value_id = ?1",
                    [vid],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            let b: i64 = dbs
                .stats
                .query_row("SELECT count(*) FROM stat_hour WHERE value_id = ?1", [vid], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())?;
            let c: i64 = dbs
                .stats
                .query_row(
                    "SELECT count(*) FROM energy_import WHERE value_id = ?1",
                    [vid],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            Ok(a + b + c)
        })
        .await
        .unwrap();
    assert_eq!(left, 0, "the fixture's history went with the residents");
    // The building is told, and opens the vacant flat again.
    let (_, notes) = ask(&h.core, &s, "GET", "/notifications", None).await;
    assert!(notes.to_string().contains("moved out"), "{notes}");
    let (st, _) = ask(&h.core, &s, "GET", &format!("/homes/{fid}/api/devices"), None).await;
    assert_eq!(st, StatusCode::OK);
    // The flat's changes went with their versions: none is left behind to
    // refuse a later change that takes its id again.
    let orphans: i64 = h
        .core
        .db
        .call(|dbs| {
            dbs.home
                .query_row(
                    "SELECT count(*) FROM change_version WHERE change NOT IN (SELECT id FROM change)",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(orphans, 0, "versions without their change");
}

/// A device of the `sim` module in `home`, of `kind`, with one part of
/// `caps`; answers its id.
fn sim_device(core: &std::sync::Arc<Core>, home: &str, id: &str, kind: &str, caps: &[&str]) -> String {
    use homesm_protocol as proto;
    lock(&core.adding).hint("sim", id, home);
    let d = proto::Device::new(
        id,
        vec![proto::Identifier::new("mac", id)],
        proto::Availability::Online,
        vec![proto::Part::new(
            "main",
            caps.iter().map(|c| proto::PartCapability::new(c)).collect(),
        )],
    )
    .kind(kind)
    .model("Test");
    core.module_devices("sim", vec![d], false);
    lock(&core.model).device_id_for("sim", id).cloned().unwrap()
}

/// A module sends a number for an on/off value and an on/off for a number
/// value, and history stores each by the type it came in. A flat that
/// holds fewer than half of the installation's values, each of them sought
/// in every table, carries those rows in its CSV and its package, and its
/// move-out deletes them.
#[tokio::test]
async fn readings_of_another_type_than_their_kind_go_out_and_away_with_the_flat() {
    use homesm_base::time::MINUTE;
    use homesm_base::{Data, Quality};
    let h = home().await;
    let (s, fid) = building(&h).await;
    let sa = move_in(&h.core, &s, &fid, "nina").await;
    let plug = module_device(&h.core, &fid, "p1", "Plug");
    let sensor = sim_device(
        &h.core,
        &fid,
        "t1",
        "climate_sensor",
        &["temperature_measurement"],
    );
    // The common areas' plugs: more values than the flat's.
    let common: Vec<String> = (0..5)
        .map(|i| module_device(&h.core, "p_home", &format!("c{i}"), "Common plug"))
        .collect();
    let now = homesm_base::time::now_ms();
    let reading = |id: &str, cap: &str, value: &str, data: Data, t: i64| {
        homesm_protocol::Reading::new(id, "main", cap, value, data)
            .at(t)
            .quality(Quality::Fresh)
    };
    let mut list = vec![
        reading("p1", "onoff", "on", Data::Number(1.0), now - 20 * MINUTE),
        reading(
            "t1",
            "temperature_measurement",
            "temperature",
            Data::Bool(true),
            now - 10 * MINUTE,
        ),
    ];
    for i in 0..common.len() {
        list.push(reading(
            &format!("c{i}"),
            "onoff",
            "on",
            Data::Bool(true),
            now - 5 * MINUTE,
        ));
    }
    h.core.module_readings("sim", list);
    let (pv, tv) = {
        let m = lock(&h.core.model);
        let id = |d: &str, cap: &str, v: &str| {
            m.value_ids[&(d.to_owned(), "main".to_owned(), cap.to_owned(), v.to_owned())]
        };
        let pv = id(&plug, "onoff", "on");
        let tv = id(&sensor, "temperature_measurement", "temperature");
        // Each of the flat's values is sought: it holds fewer than half.
        let values = m.value_ids.iter().filter_map(|(k, id)| {
            let d = m.devices.get(&k.0)?;
            Some((*id, d.home == fid))
        });
        assert!(!crate::history::Exported::of(values).whole);
        (pv, tv)
    };
    // The CSV, the flat's resident's.
    let a = call(
        &h.core,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "GET",
        "/export/history.csv?days=1",
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    assert!(
        a.text.lines().any(|l| l.ends_with(",main,onoff,on,1")),
        "{}",
        a.text
    );
    assert!(
        a.text
            .lines()
            .any(|l| l.ends_with(",main,temperature_measurement,temperature,1")),
        "{}",
        a.text
    );
    // The package, with its history.
    let a = call(
        &h.core,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "GET",
        "/package?history=true",
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    let lines: Vec<Json> = a.text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(
        lines
            .iter()
            .any(|l| l["sample"] == json!([pv, now - 20 * MINUTE, 1.0])),
        "{}",
        a.text
    );
    assert!(
        lines
            .iter()
            .any(|l| l["state"] == json!([tv, now - 10 * MINUTE, 1])),
        "{}",
        a.text
    );
    // The flat moves out: those rows go with it.
    let (st, op) = ask(&h.core, &sa, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let op = finished(&h.core, op["id"].as_str().unwrap()).await;
    assert_eq!(op["state"], "done", "{op}");
    let left: i64 = h
        .core
        .db
        .call(move |dbs| {
            let mut n = 0;
            for (t, sql, v) in [
                (
                    now - 20 * MINUTE,
                    "SELECT count(*) FROM sample WHERE value_id = ?1",
                    pv,
                ),
                (
                    now - 10 * MINUTE,
                    "SELECT count(*) FROM state_change WHERE value_id = ?1",
                    tv,
                ),
            ] {
                n += dbs
                    .history(t)?
                    .query_row(sql, [v], |r| r.get::<_, i64>(0))
                    .map_err(|e| e.to_string())?;
            }
            Ok(n)
        })
        .await
        .unwrap();
    assert_eq!(left, 0, "the rows of another type went with the flat");
}

/// A value of the flat that the catalogue does not know holds a reading
/// and an hourly row, as an import or an older version may have written
/// them, and this week's file holds rows of the flat outside its week, as
/// an upgraded file may: all are in the flat's package, and all are gone
/// after its move-out, while the common areas' row outside the week stays.
#[tokio::test]
async fn a_flats_package_carries_every_row_its_move_out_deletes() {
    use homesm_base::time::{DAY, HOUR, MINUTE};
    use homesm_base::{Data, Quality};
    let h = home().await;
    let (s, fid) = building(&h).await;
    let sa = move_in(&h.core, &s, &fid, "nina").await;
    let plug = module_device(&h.core, &fid, "p1", "Plug");
    let common = module_device(&h.core, "p_home", "c0", "Common plug");
    let now = homesm_base::time::now_ms();
    let on = |id: &str| {
        homesm_protocol::Reading::new(id, "main", "onoff", "on", Data::Bool(true))
            .at(now - 5 * MINUTE)
            .quality(Quality::Fresh)
    };
    h.core.module_readings("sim", vec![on("p1"), on("c0")]);
    let key = |d: &str, cap: &str| (d.to_owned(), "main".to_owned(), cap.to_owned(), "on".to_owned());
    let (unknown, pv, cv) = {
        let mut m = lock(&h.core.model);
        let (unknown, _) = m.value_id(&key(&plug, "no_such_capability"));
        assert!(crate::history::kept("no_such_capability", "on").is_none());
        (
            unknown,
            m.value_ids[&key(&plug, "onoff")],
            m.value_ids[&key(&common, "onoff")],
        )
    };
    let week = crate::db::week_name(now);
    let (first, last) = crate::db::week_of_file(std::path::Path::new(&format!("{week}.db"))).unwrap();
    let (t_in, below, above) = ((now - 30 * MINUTE).max(first), first - DAY, last + DAY);
    let hour = (now - 3 * HOUR) / HOUR * HOUR;
    let (p2, w2, c2, f2) = (plug.clone(), week.clone(), common.clone(), fid.clone());
    h.core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .execute(
                    "INSERT INTO value (id, device, part, capability, value) VALUES (?1, ?2, 'main', 'no_such_capability', 'on')",
                    rusqlite::params![unknown, p2],
                )
                .map_err(e)?;
            let c = dbs.history_named(&w2)?;
            // A change of the flat's plug written while it was the common
            // areas', and a command to the common plug asked in the flat.
            for (id, device, data) in [
                (t_in * 1000 + 901, p2.clone(), None),
                (
                    t_in * 1000 + 902,
                    c2.clone(),
                    Some(json!({ "asked_in": f2 }).to_string()),
                ),
            ] {
                let what = if data.is_some() { "command" } else { "change" };
                c.execute(
                    &format!(
                        "INSERT INTO activity (id, t, what, device, part, capability, value, data, outcome, text, home, h)
                         VALUES (?1, ?2, ?3, ?4, 'main', 'onoff', 'on', ?5, 'confirmed', 'on', 'p_home', ?2 / {})",
                        crate::db::ACTIVITY_BUCKET
                    ),
                    rusqlite::params![id, t_in, what, device, data],
                )
                .map_err(e)?;
            }
            for (table, col, v, t) in [
                ("sample", "v", unknown, t_in),
                ("sample", "v", pv, below),
                ("state_change", "state", pv, above),
                ("state_change", "state", cv, below),
            ] {
                c.execute(
                    &format!("INSERT INTO {table} (b, value_id, t, {col}) VALUES (?2 / 600000, ?1, ?2, 1)"),
                    rusqlite::params![v, t],
                )
                .map_err(e)?;
            }
            dbs.stats
                .execute(
                    "INSERT INTO stat_hour (d, value_id, start, mean, min, max) VALUES (?2 / 86400000, ?1, ?2, 1.5, 1, 2)",
                    rusqlite::params![unknown, hour],
                )
                .map_err(e)?;
            Ok(())
        })
        .await
        .unwrap();
    // The package, with its history: each of those rows, none of the
    // common areas'.
    let a = call(
        &h.core,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "GET",
        "/package?history=true",
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    let lines: Vec<Json> = a.text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    for (kind, line) in [
        (
            "value",
            json!([unknown, plug, "main", "no_such_capability", "on"]),
        ),
        ("sample", json!([unknown, t_in, 1.0])),
        ("sample", json!([pv, below, 1.0])),
        ("state", json!([pv, above, 1])),
        ("stat", json!(["hour", unknown, hour, 1.5, 1.0, 2.0, null, null])),
    ] {
        assert!(
            lines.iter().any(|l| l[kind] == line),
            "{kind} {line} in\n{}",
            a.text
        );
    }
    assert!(
        !lines.iter().any(|l| l["state"][0] == json!(cv)),
        "no row of the common areas: {}",
        a.text
    );
    for (what, device) in [("change", &plug), ("command", &common)] {
        assert!(
            lines.iter().any(|l| l["activity"]["t"] == json!(t_in)
                && l["activity"]["what"] == what
                && l["activity"]["device"] == json!(device)),
            "the {what} of {device} in\n{}",
            a.text
        );
    }
    // The flat moves out: its rows go, the common areas' outside the week
    // stays.
    let (st, op) = ask(&h.core, &sa, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let op = finished(&h.core, op["id"].as_str().unwrap()).await;
    assert_eq!(op["state"], "done", "{op}");
    let left = h
        .core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let c = dbs.history_named(&week)?;
            let count = |sql: &str, v: i64| c.query_row(sql, [v], |r| r.get::<_, i64>(0)).map_err(e);
            let flat = count("SELECT count(*) FROM sample WHERE value_id = ?1", unknown)?
                + count("SELECT count(*) FROM sample WHERE value_id = ?1", pv)?
                + count("SELECT count(*) FROM state_change WHERE value_id = ?1", pv)?;
            let common = count("SELECT count(*) FROM state_change WHERE value_id = ?1", cv)?;
            let acts = count(
                "SELECT count(*) FROM activity WHERE t = ?1 AND id % 1000 IN (901, 902)",
                t_in,
            )?;
            let flat = flat + acts;
            let stats: i64 = dbs
                .stats
                .query_row(
                    "SELECT count(*) FROM stat_hour WHERE value_id = ?1",
                    [unknown],
                    |r| r.get(0),
                )
                .map_err(e)?;
            Ok((flat, stats, common))
        })
        .await
        .unwrap();
    assert_eq!(left.0, 0, "the flat's rows in the week's file");
    assert_eq!(left.1, 0, "the hourly row of a value the catalogue does not know");
    assert!(left.2 >= 1, "the common areas' row outside the week stays");
}

#[tokio::test]
async fn a_move_out_runs_at_its_time_and_the_documents_set_aside_come_back() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let (_, t) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/homes/{fid}/api/devices/helpers"),
        Some(json!({ "type": "toggle", "name": "Setback" })),
    )
    .await;
    let t = t["id"].as_str().unwrap().to_owned();
    let (st, e) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/homes/{fid}/api/automation/rules"),
        Some(back_off(&t)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    let sa = move_in(&h.core, &s, &fid, "bo").await;
    let (_, aside) = ask(&h.core, &sa, "GET", "/set-aside", None).await;
    assert_eq!(aside.as_array().unwrap().len(), 1, "{aside}");
    // The export holds the flat's documents, each with its format.
    let (st, x) = ask(&h.core, &sa, "GET", "/export", None).await;
    assert_eq!(st, StatusCode::OK, "{x}");
    assert_eq!(x["format"], 1);
    assert_eq!(x["documents"][0]["document"]["format"], 1, "{x}");
    let a = call(
        &h.core,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "GET",
        "/export/history.csv?days=3",
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK);
    // Kept for a time, which the timer finds.
    let soon = homesm_base::time::format_rfc3339(homesm_base::time::now_ms() + homesm_base::time::DAY);
    let (st, _) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/installation/homes/{fid}/move-out"),
        Some(json!({ "at": soon })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    lock(&h.core.model).building.move_outs.get_mut(&fid).unwrap().at = 0;
    crate::building::moves::due(&h.core);
    for _ in 0..200 {
        {
            let m = lock(&h.core.model);
            if !m.building.occupied(&fid) && m.building.moving.is_empty() {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!lock(&h.core.model).building.occupied(&fid));
    let waiting: i64 = h
        .core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM move_out", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(
        waiting, 0,
        "a move-out that ran waits no longer, after a restart neither"
    );
    // The building's rule is back as it was, set aside no longer.
    let docs = crate::automation::documents_of(&h.core, &fid);
    assert_eq!(docs.len(), 1, "{docs:?}");
    assert!(docs[0].3, "on again");
    assert!(lock(&h.core.model).building.set_aside.is_empty());
}

#[test]
fn csv_fields_are_quoted_when_they_must_be() {
    assert_eq!(crate::building::moves::csv_field("Lamp"), "Lamp");
    assert_eq!(
        crate::building::moves::csv_field("Lamp, \"big\""),
        "\"Lamp, \"\"big\"\"\""
    );
}

// ------------------------------------------------------------------ limits of a building

#[tokio::test]
async fn a_flat_stays_within_its_limits() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    let (_, i) = ask(&h.core, &s, "GET", "/installation", None).await;
    let flat = i["homes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == fid.as_str())
        .cloned()
        .unwrap();
    assert_eq!(
        flat["limits"],
        json!({ "devices": 100, "values": 1000 }),
        "{flat}"
    );
    assert_eq!(i["limits"]["connections"], 64);
    // Beyond the installation's: refused.
    let (st, _) = ask(
        &h.core,
        &s,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(json!({ "limits": { "devices": 1001 } })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, j) = ask(
        &h.core,
        &s,
        "PATCH",
        &format!("/installation/homes/{fid}"),
        Some(json!({ "limits": { "devices": 1 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{j}");
    let helper = json!({ "type": "toggle", "name": "One" });
    let (st, _) = ask(&h.core, &s, "POST", &f("/devices/helpers"), Some(helper.clone())).await;
    assert_eq!(st, StatusCode::CREATED);
    // At its limit: nothing new, by any way.
    let (st, e) = ask(
        &h.core,
        &s,
        "POST",
        &f("/devices/helpers"),
        Some(json!({ "type": "toggle", "name": "Two" })),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str(), e["error"]["limit"].as_str()),
        (
            StatusCode::TOO_MANY_REQUESTS,
            Some("limit_reached"),
            Some("devices")
        ),
        "{e}"
    );
    let (st, e) = ask(
        &h.core,
        &s,
        "POST",
        &f("/lists"),
        Some(json!({ "name": "Shopping" })),
    )
    .await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "{e}");
    let (st, e) = ask(&h.core, &s, "POST", &f("/modules/sim/pairing"), Some(json!({}))).await;
    assert_eq!(e["error"]["limit"], "devices", "{st} {e}");
    // The common areas have no such limit.
    let (st, _) = ask(
        &h.core,
        &s,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": "Hall" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
}

#[tokio::test]
async fn a_network_takes_ten_commands_a_second_after_a_burst() {
    let h = home().await;
    for _ in 0..crate::turns::BURST {
        crate::turns::take(&h.core, "zigbee", "n1", "p_flat_1")
            .await
            .unwrap();
    }
    let t0 = std::time::Instant::now();
    crate::turns::take(&h.core, "zigbee", "n1", "p_flat_2")
        .await
        .unwrap();
    assert!(
        t0.elapsed() >= std::time::Duration::from_millis(50),
        "{:?}",
        t0.elapsed()
    );
    let e = crate::turns::busy();
    assert_eq!(e.error_json()["limit"], "network_commands");
    assert_eq!(e.retry_after_s, Some(1));
}

// ------------------------------------------------------------------ who holds the device

#[tokio::test]
async fn a_flat_starts_only_a_conversation_that_proves_possession() {
    use homesm_protocol as proto;
    let h = home().await;
    let (s, fid) = building(&h).await;
    let sa = move_in(&h.core, &s, &fid, "nina").await;
    {
        let mut mods = lock(&h.core.host.mods);
        let m = mods.get_mut("sim").unwrap();
        m.setup = vec![
            proto::SetupFlow::new("add", "Add a phone")
                .purpose(proto::purpose::ADD)
                .possession(proto::possession::ON_REQUEST),
            proto::SetupFlow::new("scan", "Find phones").purpose(proto::purpose::ADD),
        ];
    }
    let (st, e) = ask(
        &h.core,
        &sa,
        "POST",
        "/modules/sim/setup",
        Some(json!({ "flow": "scan" })),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("installation_only")),
        "{e}"
    );
    // Past the rights: the module, which is not running here, answers.
    let (st, e) = ask(
        &h.core,
        &sa,
        "POST",
        "/modules/sim/setup",
        Some(json!({ "flow": "add" })),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{e}");
    // A step no flat started is the building's.
    let (st, _) = ask(
        &h.core,
        &sa,
        "POST",
        "/setup/f_nobody/step",
        Some(json!({ "input": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let now = homesm_base::time::now_ms();
    lock(&h.core.adding).flow("sim", "f_mine", &fid, now, Some(true));
    let (st, e) = ask(
        &h.core,
        &sa,
        "POST",
        "/setup/f_mine/step",
        Some(json!({ "input": {} })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "the flat may answer its own conversation: {e}"
    );
}

#[tokio::test]
async fn a_step_shown_to_a_flat_names_nothing_of_another_home() {
    let h = home().await;
    let (_s, fid) = building(&h).await;
    let theirs = module_device(&h.core, "p_home", "aa01", "Thermometer");
    let mine = module_device(&h.core, &fid, "bb02", "Plug");
    assert!(!theirs.is_empty() && !mine.is_empty());
    let mut step = json!({ "flow_id": "f_1", "step": { "kind": "choice", "title": "Found", "choices": [
        { "id": "aa01", "title": "Thermometer" }, { "id": "bb02", "title": "Plug" },
        { "id": "cc03", "title": "New" }, { "id": "address", "title": "Enter an address" },
    ] } });
    crate::building::step_for(&lock(&h.core.model), "sim", &fid, &mut step);
    let ids: Vec<&str> = step["step"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["bb02", "cc03", "address"]);
}

// ------------------------------------------------------------------ a shared device's activity

#[tokio::test]
async fn a_flat_sees_its_own_commands_to_a_shared_device() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let sr = move_in(&h.core, &s, &fid, "rita").await;
    let (_, door) = ask(
        &h.core,
        &s,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": "Entrance" })),
    )
    .await;
    let door = door["id"].as_str().unwrap().to_owned();
    let (st, g) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/grants",
        Some(json!({ "home": "p_home", "to": fid, "device": door, "right": "control" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{g}");
    let switch = |c: &str| json!({ "part": "main", "capability": "onoff", "command": c });
    // The building switches it first: nothing for the flat to see.
    let (st, _) = ask(
        &h.core,
        &s,
        "POST",
        &format!("/devices/{door}/command"),
        Some(switch("turn_on")),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let (st, e) = ask(
        &h.core,
        &sr,
        "POST",
        &format!("/devices/{door}/command"),
        Some(switch("turn_off")),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{e}");
    let (_, log) = ask(
        &h.core,
        &sr,
        "GET",
        &format!("/history/activity?device={door}"),
        None,
    )
    .await;
    let entries = log["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "the flat's own command alone: {log}");
    assert_eq!(entries[0]["what"], "command");
    assert_eq!(entries[0]["value"], "turn_off");
    assert_eq!(entries[0]["cause"]["by"], "person", "{log}");
    assert_eq!(entries[0]["outcome"], "confirmed", "{log}");
    // The common areas see which flat it was, and the building as its cause.
    let (_, log) = ask(
        &h.core,
        &s,
        "GET",
        &format!("/history/activity?device={door}"),
        None,
    )
    .await;
    let from_flat = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["data"]["asked_in"] == fid.as_str())
        .cloned()
        .unwrap();
    assert_eq!(from_flat["cause"], json!({ "by": "building" }), "{log}");
    // A move-out takes the flat's commands along.
    let (st, op) = ask(&h.core, &sr, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    finished(&h.core, op["id"].as_str().unwrap()).await;
    let (_, log) = ask(
        &h.core,
        &s,
        "GET",
        &format!("/history/activity?device={door}"),
        None,
    )
    .await;
    assert!(
        !log.to_string().contains("asked_in"),
        "the flat's history went with it: {log}"
    );
}

/// `n` people put straight into the model, members of no home, with a
/// sign-in or without: the count the limits of `POST /people` read.
fn people(core: &Core, prefix: &str, n: usize, sign_in: bool) {
    let mut m = lock(&core.model);
    for i in 0..n {
        let id = format!("u_{prefix}{i}");
        m.people.insert(
            id.clone(),
            crate::model::Person {
                id,
                name: format!("{prefix}{i}"),
                user: sign_in.then(|| format!("{prefix}{i}")),
                rights: Rights::default(),
                own: Rights::default(),
                colour: None,
                region: Default::default(),
                second_step: false,
                kids_name: None,
            },
        );
    }
}

#[tokio::test]
async fn a_household_holds_its_hundred_people() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    people(&h.core, "x", crate::presence::MAX_PEOPLE - 2, false);
    let (st, e) = ask(&h.core, &s, "POST", "/people", Some(json!({ "name": "Gran" }))).await;
    assert_eq!(st, StatusCode::CREATED, "the hundredth: {e}");
    let (st, e) = ask(&h.core, &s, "POST", "/people", Some(json!({ "name": "Ted" }))).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("limit_reached")),
        "{e}"
    );
    assert_eq!(lock(&h.core.model).people.len(), crate::presence::MAX_PEOPLE);
}

#[tokio::test]
async fn a_building_holds_its_own_limits_of_people() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    // More people than a household holds, in the building's other homes.
    people(&h.core, "x", 150, true);
    let (st, rita) = ask(
        &h.core,
        &s,
        "POST",
        &f("/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": PASSWORD, "rights": { "home": "administer" } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "past a household's 100: {rita}");
    let sr = session(&h.core, rita["id"].as_str().unwrap());
    // Moving in with an invitation, too.
    let (st, flat2) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat 2", "kind": "residence" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat2}");
    move_in(&h.core, &s, flat2["id"].as_str().unwrap(), "lea").await;
    // 500 people with a sign-in: nobody more who signs in, still someone
    // who does not.
    let signing = lock(&h.core.model)
        .people
        .values()
        .filter(|p| p.user.is_some())
        .count();
    people(&h.core, "y", crate::building::MAX_PEOPLE - signing, true);
    let (st, e) = ask(
        &h.core,
        &sr,
        "POST",
        "/people",
        Some(json!({ "name": "Bo", "user": "bo", "password": PASSWORD })),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("limit_reached")),
        "{e}"
    );
    assert!(e["error"]["message"].as_str().unwrap().contains("500"), "{e}");
    let (st, e) = ask(&h.core, &sr, "POST", "/people", Some(json!({ "name": "Gran" }))).await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    // 20 members a home: nobody more.
    {
        let mut m = lock(&h.core.model);
        let have = m.building.members_of(&fid).len();
        for i in 0..crate::building::MAX_MEMBERS - have {
            m.building.members.insert(
                (fid.clone(), format!("u_y{i}")),
                crate::building::Membership::new(Rights::default(), 0),
            );
        }
    }
    let (st, e) = ask(&h.core, &sr, "POST", "/people", Some(json!({ "name": "Ted" }))).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("limit_reached")),
        "{e}"
    );
    assert!(e["error"]["message"].as_str().unwrap().contains("20"), "{e}");
}

/// A flat's member whose membership holds only for the home network: from
/// it they come in, through a tunnel module's door never, whatever private
/// address the tunnel names (api.md, "Hours and the home network").
#[tokio::test]
async fn a_flats_member_of_the_home_network_only_is_refused_through_a_tunnel() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let nina = move_in(&h.core, &s, &fid, "nina").await;
    {
        let mut m = lock(&h.core.model);
        let id = m
            .people
            .values()
            .find(|p| p.user.as_deref() == Some("nina"))
            .map(|p| p.id.clone())
            .unwrap();
        let member = m.building.members.get_mut(&(fid.clone(), id)).unwrap();
        member.rights.home_network_only = true;
        member.own.home_network_only = true;
    }
    let at = |from: &'static str| {
        call(
            &h.core,
            As::Cookie(&nina),
            Some(from),
            "GET",
            "/session",
            None,
            &[],
        )
    };
    let r = at("192.168.1.30").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    for from in ["tunnel:192.168.1.30", "tunnel:10.8.0.2"] {
        let r = at(from).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::FORBIDDEN, "home_network_only"),
            "{from}"
        );
    }
}

/// In a building a flat's guest is never taken for someone who lives
/// there, also after a start, when a flat whose people have no presence
/// rows has no presence of its own until one is needed: what their group
/// says holds. So Gus, a guest of Rita's flat with Control, learns no
/// names of the flat's people (owner's decision 9: GET /people), chooses
/// none of Mia's four wishes (manager's decision 2 of C11), and counts as
/// a visitor for the rules (no "Amy is going shopping" for him), while
/// Rita, who lives there, does all three.
#[tokio::test]
async fn a_flats_guest_is_no_resident_when_the_flat_has_no_presence_yet() {
    let h = home().await;
    let c = &h.core;
    let (s, fid) = building(&h).await;
    let (st, rita) = ask(
        c,
        &s,
        "POST",
        &format!("/homes/{fid}/api/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": PASSWORD, "rights": { "home": "administer" } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{rita}");
    let rita = rita["id"].as_str().unwrap().to_owned();
    let sr = session(c, &rita);
    let (_, groups) = ask(c, &sr, "GET", "/people/groups", None).await;
    let preset = |p: &str| -> String {
        groups
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["preset"] == p)
            .unwrap_or_else(|| panic!("no {p}: {groups}"))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (guests, young) = (preset("guests"), preset("young_ones"));
    let (st, gus) = ask(
        c,
        &sr,
        "POST",
        "/people",
        Some(json!({ "name": "Gus", "user": "gus", "password": PASSWORD, "rights": { "home": "control" }, "groups": [guests] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{gus}");
    let gus = gus["id"].as_str().unwrap().to_owned();
    let (st, mia) = ask(
        c,
        &sr,
        "POST",
        "/people",
        Some(json!({ "name": "Mia", "groups": [young] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{mia}");
    let mia = mia["id"].as_str().unwrap().to_owned();
    let (st, family) = ask(c, &sr, "POST", "/calendars", Some(json!({ "name": "Family" }))).await;
    assert_eq!(st, StatusCode::CREATED, "{family}");
    // As after a start: the flat has no presence of its own, and the
    // groups' roles are worked out with none.
    {
        let mut m = lock(&c.model);
        m.presence.homes.remove(&fid);
        crate::groups::apply(&mut m);
        assert!(m.presence.home(&fid).is_none());
        let guest = crate::presence::info(&m, &fid, &gus).unwrap();
        assert_eq!(guest.role, homesm_rules::Role::Visitor, "Gus's group says so");
        let resident = crate::presence::info(&m, &fid, &rita).unwrap();
        assert_eq!(resident.role, homesm_rules::Role::Resident);
    }
    let sg = session(c, &gus);
    let (st, people) = ask(c, &sg, "GET", "/people", None).await;
    assert_eq!(st, StatusCode::OK, "{people}");
    for name in ["Rita", "Mia"] {
        assert!(!people.to_string().contains(name), "{name} reached Gus: {people}");
    }
    let (_, people) = ask(c, &sr, "GET", "/people", None).await;
    assert!(people.to_string().contains("Mia"), "{people}");
    let wishes = json!({ "wishes": [
        { "icon": "🦁", "text": "Zoo" }, { "icon": "🍕", "text": "Pizza" },
        { "icon": "🎬", "text": "Film" }, { "icon": "🏊", "text": "Swimming" },
    ] });
    let (st, e) = ask(
        c,
        &sg,
        "PUT",
        &format!("/people/{mia}/wishes"),
        Some(wishes.clone()),
    )
    .await;
    // Refused, Mia not even named to him.
    assert!(
        [StatusCode::FORBIDDEN, StatusCode::NOT_FOUND].contains(&st),
        "Gus chose Mia's wishes: {st} {e}"
    );
    let (st, e) = ask(c, &sr, "PUT", &format!("/people/{mia}/wishes"), Some(wishes)).await;
    assert_eq!(st, StatusCode::OK, "{e}");
    // The presence made later for the flat keeps what the groups say.
    let mut m = lock(&c.model);
    m.presence.at(&fid);
    assert_eq!(
        crate::presence::info(&m, &fid, &gus).unwrap().role,
        homesm_rules::Role::Visitor
    );
}

/// A flat's move-out clears its energy alerts and the Energy device's kept
/// figures: the device the core makes it anew writes every value.
#[tokio::test]
async fn a_flats_move_out_starts_its_energy_device_anew() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let sa = move_in(&h.core, &s, &fid, "nina").await;
    crate::energy::device::ensure(&h.core);
    let old = crate::energy::device::of_home(&lock(&h.core.model), &fid).unwrap();
    let (st, a) = ask(
        &h.core,
        &sa,
        "PUT",
        "/energy/alerts/price_above/mine",
        Some(json!({ "on": true, "limits": { "price": 0.3 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{a}");
    let now = homesm_base::time::now_ms();
    crate::energy::device::tick(&h.core, now).await;
    assert!(lock(&h.core.energy_device.homes).contains_key(&fid));
    let rows = |q: &'static str| {
        let (c, f) = (h.core.clone(), fid.clone());
        async move {
            c.db.call(move |dbs| {
                let db = if q.contains("state") {
                    &dbs.state
                } else {
                    &dbs.home
                };
                db.query_row(q, [f], |r| r.get::<_, i64>(0))
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap()
        }
    };
    let (settings, states) = (
        "SELECT count(*) FROM energy_alert WHERE home = ?1",
        "SELECT count(*) FROM energy_alert_state WHERE home = ?1",
    );
    assert_eq!(rows(settings).await, 1);
    let (st, op) = ask(&h.core, &sa, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    assert_eq!(
        finished(&h.core, op["id"].as_str().unwrap()).await["state"],
        "done"
    );
    assert_eq!(
        (rows(settings).await, rows(states).await),
        (0, 0),
        "its alerts went"
    );
    assert!(
        !lock(&h.core.energy_device.homes).contains_key(&fid),
        "and the kept figures"
    );
    // The flat's new Energy device gets every value at once.
    crate::energy::device::ensure(&h.core);
    let new = crate::energy::device::of_home(&lock(&h.core.model), &fid).unwrap();
    assert_ne!(new, old);
    crate::energy::device::tick(&h.core, now + 1000).await;
    let m = lock(&h.core.model);
    let written = m
        .values
        .keys()
        .filter(|k| k.0 == new && k.2 == crate::energy::device::CAP)
        .count();
    assert_eq!(written, 12, "every value of the capability");
}

/// The residents' budget and goal (energy/budget.rs), and who asked for its
/// alert, leave with them: the flat's next tenants start with none.
#[tokio::test]
async fn a_move_out_takes_the_flats_budget_with_it() {
    let h = home().await;
    let (s, fid) = building(&h).await;
    let sa = move_in(&h.core, &s, &fid, "bo").await;
    let f2 = fid.clone();
    h.core
        .db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO energy_budget (home, doc) VALUES (?1, '{\"format\":1,\"cost\":80}')",
                    rusqlite::params![f2],
                )
                .and_then(|_| {
                    dbs.home.execute(
                        "INSERT INTO energy_budget_alert (home, person, state, active) VALUES (?1, 'u_bo', NULL, 1)",
                        rusqlite::params![f2],
                    )
                })
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let (st, op) = ask(&h.core, &sa, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let op = finished(&h.core, op["id"].as_str().unwrap()).await;
    assert_eq!(op["state"], "done", "{op}");
    let f2 = fid.clone();
    let rows: (i64, i64) = h
        .core
        .db
        .call(move |dbs| {
            let count = |table: &str| {
                dbs.home.query_row(
                    &format!("SELECT count(*) FROM {table} WHERE home = ?1"),
                    [&f2],
                    |r| r.get::<_, i64>(0),
                )
            };
            let both = || -> rusqlite::Result<(i64, i64)> {
                Ok((count("energy_budget")?, count("energy_budget_alert")?))
            };
            both().map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, (0, 0), "kept for no one");
    let sc = move_in(&h.core, &s, &fid, "cy").await;
    let (st, v) = ask(
        &h.core,
        &sc,
        "GET",
        &format!("/homes/{fid}/api/energy/budget"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["budget"].is_null(), "the new tenants have no budget: {v}");
}

/// The residents' power hunt (energy/hunt.rs) leaves with them: the flat's
/// next tenants see none, in memory or after a restart.
#[tokio::test]
async fn a_move_out_takes_the_flats_power_hunt_with_it() {
    use crate::energy::hunt::{Figure, Mission};
    let h = home().await;
    let (s, fid) = building(&h).await;
    let sa = move_in(&h.core, &s, &fid, "bo").await;
    let mission = Mission {
        id: "hn_flat".into(),
        by: "u_bo".into(),
        started: 0,
        ends: 1,
        ended: Some(1),
        early: false,
        baseline: Figure {
            watts: 40.0,
            source: "parts".into(),
            measured_watts: 40.0,
            estimated_watts: 0.0,
            year_wh: 350_400.0,
            year_cost: None,
            currency: None,
            price: None,
        },
        offered: Vec::new(),
        keep_on: Vec::new(),
        joined: vec!["u_bo".into()],
        shown: None,
        result: None,
        stars: None,
    };
    lock(&h.core.model).hunt.homes.insert(fid.clone(), mission);
    let f2 = fid.clone();
    h.core
        .db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO energy_hunt (home, doc) VALUES (?1, '{\"format\":1}')",
                    rusqlite::params![f2],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let (st, op) = ask(&h.core, &sa, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let op = finished(&h.core, op["id"].as_str().unwrap()).await;
    assert_eq!(op["state"], "done", "{op}");
    assert!(!lock(&h.core.model).hunt.homes.contains_key(&fid));
    let f2 = fid.clone();
    let rows: i64 = h
        .core
        .db
        .call(move |dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM energy_hunt WHERE home = ?1", [f2], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 0, "kept for no one");
    let sc = move_in(&h.core, &s, &fid, "cy").await;
    let (st, v) = ask(
        &h.core,
        &sc,
        "GET",
        &format!("/homes/{fid}/api/energy/hunt"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["state"], "none", "{v}");
}

/// The residents' power-down hours (energy/power_down.rs), their switches
/// of the weekly line and the monthly letter, and the record of their modes
/// leave with them: the next tenants are never told of the old tenants'
/// coming hour, see none of their past ones, and the old Holiday or Away
/// leaves none of their days out of the usual.
#[tokio::test]
async fn a_move_out_takes_the_flats_power_down_hours_digest_and_modes_with_it() {
    use crate::energy::power_down::{self, Baseline, Hour};
    let h = home().await;
    let (s, fid) = building(&h).await;
    let sa = move_in(&h.core, &s, &fid, "bo").await;
    let now = homesm_base::time::now_ms();
    let hour = |id: &str, start: i64, closed: bool| Hour {
        format: 1,
        id: id.into(),
        home: fid.clone(),
        start,
        minutes: 60,
        by: "u_bo".into(),
        set_at: start - 86_400_000,
        baseline: Baseline::default(),
        fixed: closed,
        reminded: closed,
        joined: Vec::new(),
        closed,
        result: None,
        stars: None,
    };
    let docs = [
        hour("pd_coming", now + 3_600_000, false),
        hour("pd_past", now - 2 * 86_400_000, true),
    ];
    let f2 = fid.clone();
    let hours = h
        .core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            for d in &docs {
                dbs.home
                    .execute(
                        "INSERT INTO energy_power_down (id, home, ends, doc) VALUES (?1, ?2, ?3, ?4)",
                        rusqlite::params![d.id, d.home, d.end(), serde_json::to_string(d).unwrap()],
                    )
                    .map_err(e)?;
            }
            let amy: String = dbs
                .home
                .query_row("SELECT id FROM person WHERE user = 'amy'", [], |r| r.get(0))
                .map_err(e)?;
            dbs.home
                .execute(
                    "INSERT INTO energy_digest (home, person, weekly, monthly) VALUES (?1, ?2, 0, 0)",
                    rusqlite::params![f2, amy],
                )
                .map_err(e)?;
            dbs.state
                .execute(
                    "INSERT INTO mode_change (home, at, mode) VALUES (?1, 1, 'away')",
                    rusqlite::params![f2],
                )
                .map_err(e)?;
            power_down::load(&dbs.home)
        })
        .await
        .unwrap();
    lock(&h.core.model).power_down = hours;
    let (st, v) = ask(
        &h.core,
        &sa,
        "GET",
        &format!("/homes/{fid}/api/energy/power-down"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["hour"].is_object(), "the coming hour is the tenants': {v}");
    let (st, op) = ask(&h.core, &sa, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let op = finished(&h.core, op["id"].as_str().unwrap()).await;
    assert_eq!(op["state"], "done", "{op}");
    let f2 = fid.clone();
    let rows: (i64, i64, i64) = h
        .core
        .db
        .call(move |dbs| {
            let count = |db: &rusqlite::Connection, table: &str| {
                db.query_row(
                    &format!("SELECT count(*) FROM {table} WHERE home = ?1"),
                    [&f2],
                    |r| r.get::<_, i64>(0),
                )
            };
            let all = || -> rusqlite::Result<(i64, i64, i64)> {
                Ok((
                    count(&dbs.home, "energy_power_down")?,
                    count(&dbs.home, "energy_digest")?,
                    count(&dbs.state, "mode_change")?,
                ))
            };
            all().map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, (0, 0, 0), "kept for no one");
    let sc = move_in(&h.core, &s, &fid, "cy").await;
    let (st, v) = ask(
        &h.core,
        &sc,
        "GET",
        &format!("/homes/{fid}/api/energy/power-down"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["hour"].is_null(), "no coming hour of the old tenants: {v}");
    assert_eq!(v["last"], json!([]), "nor their past ones: {v}");
}
