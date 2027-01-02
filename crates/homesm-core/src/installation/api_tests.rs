//! Two homes in one installation through the API as the program serves it:
//! nothing changes while there is one; another home is added, opened by
//! path, and holds its own places, devices and documents; a document finds
//! only its home's devices; each home's rules run on its own changes, also
//! after a restart; a device moves; an empty home is removed.

use axum::http::StatusCode;
use serde_json::{Value as Json, json};

use crate::api::tests::{As, call, home, person, session};
use crate::model::{Right, Rights};

async fn ask(
    h: &crate::api::tests::Home,
    s: &str,
    method: &str,
    path: &str,
    body: Option<Json>,
) -> (StatusCode, Json) {
    let a = call(&h.core, As::Cookie(s), Some("127.0.0.1"), method, path, body, &[]).await;
    (a.status, a.json)
}

fn rule(id: &str, device: &str) -> Json {
    json!({
        "format": 1, "type": "rule", "id": id, "name": "Good night", "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": "22:00" }],
        "then": [{ "id": "off", "do": "command", "target": { "device": device, "part": "main" }, "capability": "onoff", "command": "turn_off" }],
    })
}

#[tokio::test]
async fn one_home_answers_as_before() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (st, i) = ask(&h, &s, "GET", "/installation", None).await;
    assert_eq!(st, StatusCode::OK, "{i}");
    assert_eq!(i["use"], "household");
    assert_eq!(i["homes"].as_array().unwrap().len(), 1);
    assert_eq!(i["homes"][0]["id"], "p_home");
    assert_eq!(i["homes"][0]["first"], true);
    let (_, se) = ask(&h, &s, "GET", "/session", None).await;
    assert_eq!(se["home"], "p_home");
    assert_eq!(se["homes"], 1);
    // Without Multihome and a second home there is no Homes page.
    let (st, e) = ask(&h, &s, "GET", "/homes", None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{e}");
    assert_eq!(e["error"]["code"], "multihome_off");
    let (_, sys) = ask(&h, &s, "GET", "/system", None).await;
    assert_eq!(sys["name"], "Our home");
    assert_eq!(sys["home"], "p_home");
}

#[tokio::test]
async fn a_second_home_is_its_own() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let bo = person(
        &h.core,
        "bo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let sb = session(&h.core, &bo);

    // Only an administrator adds a home; a name is a home's alone.
    let (st, _) = ask(
        &h,
        &sb,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, flat) = ask(
        &h,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    assert_eq!(fid, "p_garden_flat");
    assert_eq!(flat["first"], false);
    let (st, _) = ask(
        &h,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "garden FLAT" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (_, se) = ask(&h, &sb, "GET", "/session", None).await;
    assert_eq!(se["homes"], 2);
    let f = |p: &str| format!("/homes/{fid}/api{p}");

    // Places: each home's own; a room goes only into the home it is asked in.
    let (_, places) = ask(&h, &s, "GET", "/places", None).await;
    assert!(
        places.as_array().unwrap().iter().all(|p| p["home"] == "p_home"),
        "{places}"
    );
    let (st, room) = ask(
        &h,
        &s,
        "POST",
        &f("/places"),
        Some(json!({ "name": "Kitchen", "type": "room", "parent": fid })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{room}");
    assert_eq!(room["home"], fid.as_str());
    let (st, _) = ask(
        &h,
        &s,
        "POST",
        "/places",
        Some(json!({ "name": "Attic", "type": "room", "parent": fid })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, sys) = ask(&h, &s, "GET", &f("/system"), None).await;
    assert_eq!(sys["name"], "Garden flat");
    assert_eq!(sys["home"], fid.as_str());

    // Devices: a helper of each home; neither is seen from the other.
    let (st, lamp) = ask(
        &h,
        &s,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": "Hall lamp" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{lamp}");
    let lamp = lamp["id"].as_str().unwrap().to_owned();
    let (st, flat_lamp) = ask(
        &h,
        &s,
        "POST",
        &f("/devices/helpers"),
        Some(json!({ "type": "toggle", "name": "Hall lamp", "place": room["id"] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat_lamp}");
    assert_eq!(flat_lamp["home"], fid.as_str());
    assert_eq!(flat_lamp["name"], "Hall lamp", "a name is unique within its home");
    let flat_lamp = flat_lamp["id"].as_str().unwrap().to_owned();
    let (_, here) = ask(&h, &s, "GET", "/devices", None).await;
    assert!(
        here.as_array()
            .unwrap()
            .iter()
            .all(|d| d["id"] != flat_lamp.as_str())
    );
    let (st, _) = ask(&h, &s, "GET", &format!("/devices/{flat_lamp}"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = ask(
        &h,
        &sb,
        "POST",
        &format!("/devices/{flat_lamp}/command"),
        Some(json!({ "part": "main", "capability": "onoff", "command": "turn_on" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, op) = ask(
        &h,
        &sb,
        "POST",
        &f(&format!("/devices/{flat_lamp}/command")),
        Some(json!({ "part": "main", "capability": "onoff", "command": "turn_on" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");

    // Documents: the same id in both homes; a rule finds only its home's devices.
    let (st, e) = ask(
        &h,
        &s,
        "POST",
        "/automation/rules",
        Some(rule("good_night", &lamp)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    let (st, e) = ask(
        &h,
        &s,
        "POST",
        &f("/automation/rules"),
        Some(rule("good_night", &flat_lamp)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    let (st, e) = ask(
        &h,
        &s,
        "POST",
        "/automation/rules",
        Some(rule("flat_off", &flat_lamp)),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    let (_, rules) = ask(&h, &s, "GET", &f("/automation/rules"), None).await;
    assert_eq!(rules.as_array().unwrap().len(), 1);
    assert_eq!(
        rules[0]["document"]["then"][0]["target"]["device"],
        flat_lamp.as_str()
    );
    let (_, i) = ask(&h, &s, "GET", "/installation", None).await;
    assert_eq!(i["homes"][1]["documents"], 1);
    // The lamp alone: a home starts with energy off, and no Energy device
    // (energy/switch.rs).
    assert_eq!(i["homes"][1]["devices"], 1);

    // The Homes list holds the homes of this installation without Multihome.
    let (st, list) = ask(&h, &sb, "GET", "/homes", None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list["homes"][0]["home"], "p_home");
    assert_eq!(list["homes"][1]["id"], fid.as_str());
    assert_eq!(list["homes"][1]["local"], true);

    // An empty home goes; one with devices does not, nor does the first.
    let (st, _) = ask(&h, &s, "DELETE", &format!("/installation/homes/{fid}"), None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = ask(&h, &s, "DELETE", "/installation/homes/p_home", None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    // Moving a device: an administrator's; it leaves its room.
    let (st, _) = ask(
        &h,
        &sb,
        "PATCH",
        &f(&format!("/devices/{flat_lamp}")),
        Some(json!({ "home": "p_home" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, moved) = ask(
        &h,
        &s,
        "PATCH",
        &f(&format!("/devices/{flat_lamp}")),
        Some(json!({ "home": "p_home" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{moved}");
    assert_eq!(moved["home"], "p_home");
    assert!(moved.get("place").is_none());
    let (st, _) = ask(&h, &s, "GET", &format!("/devices/{flat_lamp}"), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = ask(&h, &s, "DELETE", &format!("/installation/homes/{fid}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = ask(&h, &s, "GET", &f("/places"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, i) = ask(&h, &s, "GET", "/installation", None).await;
    assert_eq!(i["homes"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_home_opens_only_for_those_it_gives_anything() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (_, flat) = ask(
        &h,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Cottage" })),
    )
    .await;
    let fid = flat["id"].as_str().unwrap().to_owned();
    // The neighbour who waters the plants: the cottage alone.
    let mut places = std::collections::BTreeMap::new();
    places.insert(fid.clone(), Right::Control);
    let cy = person(
        &h.core,
        "cy",
        Rights {
            places,
            ..Rights::default()
        },
    )
    .await;
    let sc = session(&h.core, &cy);
    let (_, se) = ask(&h, &sc, "GET", "/session", None).await;
    assert_eq!(se["home"], fid.as_str(), "plain paths answer for the cottage");
    assert_eq!(se["homes"], 1);
    let (_, sys) = ask(&h, &sc, "GET", "/system", None).await;
    assert_eq!(sys["name"], "Cottage");
    let (st, _) = ask(&h, &sc, "GET", "/homes/p_home/api/places", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, i) = ask(&h, &sc, "GET", "/installation", None).await;
    assert_eq!(i["homes"].as_array().unwrap().len(), 1);
    assert_eq!(i["homes"][0]["id"], fid.as_str());
}

#[tokio::test]
async fn a_move_to_another_home_is_undone() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (_, flat) = ask(
        &h,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
    )
    .await;
    let fid = flat["id"].as_str().unwrap().to_owned();
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    let (_, room) = ask(
        &h,
        &s,
        "POST",
        &f("/places"),
        Some(json!({ "name": "Terrace", "type": "room", "parent": fid })),
    )
    .await;
    let room = room["id"].as_str().unwrap().to_owned();
    let (_, lamp) = ask(
        &h,
        &s,
        "POST",
        &f("/devices/helpers"),
        Some(json!({ "type": "toggle", "name": "Garden lamp", "place": room })),
    )
    .await;
    let lamp = lamp["id"].as_str().unwrap().to_owned();
    // Moved to the first home, from the flat.
    let (st, moved) = ask(
        &h,
        &s,
        "PATCH",
        &f(&format!("/devices/{lamp}")),
        Some(json!({ "home": "p_home" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{moved}");
    // The change is the flat's, and holds both homes.
    let (_, list) = ask(&h, &s, "GET", &f(&format!("/changes?subject={lamp}")), None).await;
    let change = list["entries"][0]["id"].as_str().unwrap().to_owned();
    let (_, c) = ask(&h, &s, "GET", &f(&format!("/changes/{change}")), None).await;
    assert_eq!(c["before"]["home"], fid.as_str(), "{c}");
    assert!(
        c["after"].get("home").is_none(),
        "the first home is left out: {c}"
    );
    assert_eq!(c["undo"], "possible");
    let (_, here) = ask(&h, &s, "GET", &format!("/changes?subject={lamp}"), None).await;
    assert!(here["entries"].as_array().unwrap().is_empty(), "{here}");
    // Undone from the flat: it comes back from the first home, into its room.
    let (st, u) = ask(&h, &s, "POST", &f(&format!("/changes/{change}/undo")), None).await;
    assert_eq!(st, StatusCode::OK, "{u}");
    let (st, back) = ask(&h, &s, "GET", &f(&format!("/devices/{lamp}")), None).await;
    assert_eq!(st, StatusCode::OK, "{back}");
    assert_eq!(back["home"], fid.as_str());
    assert_eq!(back["place"], room.as_str());
    let (st, _) = ask(&h, &s, "GET", &format!("/devices/{lamp}"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

/// A rule that turns a toggle off again when it is turned on.
fn follow(device: &str) -> Json {
    json!({
        "format": 1, "type": "rule", "id": "follow", "name": "Back off", "enabled": true,
        "when": [{ "id": "on", "kind": "value_changes", "value": { "device": device, "part": "main", "capability": "onoff", "value": "on" }, "to": { "bool": true } }],
        "then": [{ "id": "off", "do": "command", "target": { "device": device, "part": "main" }, "capability": "onoff", "command": "turn_off" }],
    })
}

/// The traces of the rule `follow` of the home `prefix` opens.
async fn traces(core: &std::sync::Arc<crate::core::Core>, s: &str, prefix: &str) -> usize {
    let a = call(
        core,
        As::Cookie(s),
        Some("127.0.0.1"),
        "GET",
        &format!("{prefix}/automation/rules/follow/traces"),
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    a.json.as_array().map_or(0, Vec::len)
}

/// Turns a toggle off and on: the rule `follow` of its home runs.
async fn switch_and_see_it_run(
    core: &std::sync::Arc<crate::core::Core>,
    s: &str,
    prefix: &str,
    device: &str,
) {
    let before = traces(core, s, prefix).await;
    for command in ["turn_off", "turn_on"] {
        let a = call(
            core,
            As::Cookie(s),
            Some("127.0.0.1"),
            "POST",
            &format!("{prefix}/devices/{device}/command"),
            Some(json!({ "part": "main", "capability": "onoff", "command": command })),
            &[],
        )
        .await;
        assert_eq!(a.status, StatusCode::ACCEPTED, "{}", a.json);
    }
    for _ in 0..100 {
        if traces(core, s, prefix).await > before {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the rule of {prefix:?} did not run");
}

#[tokio::test]
async fn each_homes_rules_run_on_its_changes_also_after_a_restart() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (_, flat) = ask(
        &h,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
    )
    .await;
    let fid = flat["id"].as_str().unwrap().to_owned();
    let flat_prefix = format!("/homes/{fid}/api");
    let mut toggles = Vec::new();
    for prefix in ["", flat_prefix.as_str()] {
        let (st, t) = ask(
            &h,
            &s,
            "POST",
            &format!("{prefix}/devices/helpers"),
            Some(json!({ "type": "toggle", "name": "Switch" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{t}");
        let t = t["id"].as_str().unwrap().to_owned();
        let (st, e) = ask(
            &h,
            &s,
            "POST",
            &format!("{prefix}/automation/rules"),
            Some(follow(&t)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{e}");
        toggles.push((prefix.to_owned(), t));
    }
    for (prefix, t) in &toggles {
        switch_and_see_it_run(&h.core, &s, prefix, t).await;
    }
    // A core opened anew loads each home's rules into its own engine.
    let again = crate::core::Core::open(crate::core::Config {
        data_dir: h.dir.clone(),
        runtime_dir: h.dir.join("run2"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    let s2 = session(&again, &amy);
    for (prefix, t) in &toggles {
        switch_and_see_it_run(&again, &s2, prefix, t).await;
    }
}

#[tokio::test]
async fn presence_is_each_homes_own() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (_, flat) = ask(
        &h,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
    )
    .await;
    let fid = flat["id"].as_str().unwrap().to_owned();
    let (st, me) = ask(
        &h,
        &s,
        "PATCH",
        &format!("/homes/{fid}/api/people/{amy}"),
        Some(json!({ "home": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["presence"]["state"], "home");
    let (_, there) = ask(&h, &s, "GET", &format!("/homes/{fid}/api/presence"), None).await;
    assert!(
        there["people"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == amy.as_str()),
        "{there}"
    );
    // At home in the flat is nothing in the house.
    let (_, here) = ask(&h, &s, "GET", "/presence", None).await;
    assert!(
        here["people"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["id"] != amy.as_str()),
        "{here}"
    );
}

/// A home's rows of the energy day rollup in `stats.db`: its documents,
/// profiles and mark of days to make again.
async fn energy_rows(h: &crate::api::tests::Home, home: &str) -> i64 {
    let id = home.to_owned();
    h.core
        .db
        .call(move |dbs| {
            let mut n = 0;
            for table in ["energy_day", "energy_profile", "energy_redo"] {
                n += dbs
                    .stats
                    .query_row(
                        &format!("SELECT count(*) FROM {table} WHERE home = ?1"),
                        [&id],
                        |r| r.get::<_, i64>(0),
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(n)
        })
        .await
        .unwrap()
}

/// A home removed takes its energy days' documents, profiles and mark with
/// it, so that a home restored or made later under its id starts clean.
#[tokio::test]
async fn a_home_removed_takes_its_energy_days_with_it() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (st, flat) = ask(
        &h,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    let f2 = fid.clone();
    h.core
        .db
        .call(move |dbs| {
            for sql in [
                "INSERT INTO energy_day (day, home, doc) VALUES (20400, ?1, x'7b7d')",
                "INSERT INTO energy_profile (day, home, doc) VALUES (20400, ?1, x'7b7d')",
                "INSERT INTO energy_redo (home, from_day) VALUES (?1, 20400)",
            ] {
                dbs.stats.execute(sql, [&f2]).map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(energy_rows(&h, &fid).await, 3);
    let (st, _) = ask(&h, &s, "DELETE", &format!("/installation/homes/{fid}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(
        energy_rows(&h, &fid).await,
        0,
        "its documents, profiles and mark are gone"
    );
}

/// A home removed takes the record of its modes and the periods its weekly
/// line and monthly letter were last sent for (state.db) with it.
#[tokio::test]
async fn a_home_removed_takes_its_modes_and_digests_sent_with_it() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (st, flat) = ask(
        &h,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    let rows = |write: bool| {
        let f2 = fid.clone();
        h.core.db.call(move |dbs| {
            if write {
                for sql in [
                    "INSERT INTO mode_change (home, at, mode) VALUES (?1, 1, 'away')",
                    "INSERT INTO energy_digest_sent (home, kind, start) VALUES (?1, 'week', 1)",
                ] {
                    dbs.state.execute(sql, [&f2]).map_err(|e| e.to_string())?;
                }
            }
            let count = |t: &str| {
                dbs.state
                    .query_row(&format!("SELECT count(*) FROM {t} WHERE home = ?1"), [&f2], |r| {
                        r.get::<_, i64>(0)
                    })
                    .map_err(|e| e.to_string())
            };
            Ok((count("mode_change")?, count("energy_digest_sent")?))
        })
    };
    assert_eq!(rows(true).await.unwrap(), (1, 1));
    let (st, _) = ask(&h, &s, "DELETE", &format!("/installation/homes/{fid}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(rows(false).await.unwrap(), (0, 0), "kept for no home");
}
