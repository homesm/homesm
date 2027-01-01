//! Presence against a core of its own: a phone as a person's source
//! (arriving at once, leaving after the delay, a return within it, a first
//! state that is not an arrival), the hand and the sources, a source that
//! knows nothing, the household (visitors, the home confirmed empty by
//! movement, a holiday that ends on return), tracking that only the person
//! turns on again, who sees what, a person without a sign-in, history.

use homesm_protocol as proto;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

fn phone(core: &Arc<Core>, module: &str, id: &str, cap: &str, kind: &str) -> String {
    core.module_devices(
        module,
        vec![
            proto::Device::new(
                id,
                vec![proto::Identifier::new("mac", id)],
                proto::Availability::Online,
                vec![proto::Part::new("main", vec![proto::PartCapability::new(cap)])],
            )
            .kind(kind),
        ],
        false,
    );
    lock(&core.model).by_module[&(module.to_owned(), id.to_owned())].clone()
}

fn report(core: &Arc<Core>, module: &str, id: &str, present: bool) {
    core.module_readings(
        module,
        vec![proto::Reading::new(
            id,
            "main",
            "presence",
            "present",
            Data::Bool(present),
        )],
    );
}

fn state(core: &Core, person: &str) -> PersonState {
    lock(&core.model).presence.home(HOME).unwrap().state[person].clone()
}

fn occupancy(core: &Core) -> Occupancy {
    lock(&core.model).presence.home(HOME).unwrap().house.occupancy
}

/// Runs every timer due by `at`, as the task does.
fn tick(core: &Arc<Core>, at: i64) {
    for _ in 0..100 {
        let out = tick_one(&mut lock(&core.model), at);
        match out {
            Some(out) => apply(core, out),
            None => break,
        }
    }
}

/// The activity entries `person` with this person in their data, newest first.
fn entries(core: &Core, person: &str) -> Vec<Json> {
    lock(&core.history)
        .recent_activity()
        .filter(|a| a.what == "person")
        .filter_map(|a| {
            let d: Json = serde_json::from_str(a.data.as_deref()?).ok()?;
            (d["person"] == person).then(|| a.json())
        })
        .collect()
}

async fn sources(
    core: &Arc<Core>,
    who: &str,
    person: &str,
    devices: &[&str],
    delay: &str,
) -> crate::api::tests::Answer {
    let list: Vec<Json> = devices
        .iter()
        .map(|d| json!({ "device": d, "part": "main" }))
        .collect();
    call(
        core,
        As::Cookie(who),
        None,
        "PUT",
        &format!("/people/{person}/presence"),
        Some(json!({ "role": "resident", "tracking": true, "share": "household", "sources": list, "leave_delay": delay })),
        &[],
    )
    .await
}

#[tokio::test]
async fn a_phone_arrives_at_once_and_leaves_after_the_delay() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let d = phone(core, "phones", "phone_a1", "presence", "phone");
    let r = sources(core, &s, &amy, &[&d], "PT2M").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // The first reading is a first state, not an arrival.
    report(core, "phones", "phone_a1", true);
    assert_eq!(state(core, &amy).state, Where::Home);
    assert!(entries(core, &amy).is_empty(), "a first state is not an arrival");
    // Lost: away only after the leave delay.
    report(core, "phones", "phone_a1", false);
    let st = state(core, &amy);
    assert_eq!(st.state, Where::Home);
    let leaving = st.leaving_at(2 * MINUTE).unwrap();
    tick(core, leaving - 1);
    assert_eq!(state(core, &amy).state, Where::Home);
    tick(core, leaving);
    assert_eq!(state(core, &amy).state, Where::Away);
    let e = &entries(core, &amy)[0];
    assert_eq!(e["data"]["home"], false);
    assert_eq!(e["data"]["place"], HOME);
    assert_eq!(e["device"], json!(d));
    assert_eq!(e["cause"]["by"], "module");
    // Seen again: home at once.
    report(core, "phones", "phone_a1", true);
    assert_eq!(state(core, &amy).state, Where::Home);
    assert_eq!(entries(core, &amy)[0]["data"]["home"], true);
    // A return within the delay: nothing happens.
    let n = entries(core, &amy).len();
    report(core, "phones", "phone_a1", false);
    report(core, "phones", "phone_a1", true);
    tick(core, now_ms() + 3 * MINUTE);
    assert_eq!(state(core, &amy).state, Where::Home);
    assert_eq!(entries(core, &amy).len(), n);
    // The person's page sees the source that decided it.
    let r = call(core, As::Cookie(&s), None, "GET", "/presence", None, &[]).await;
    assert_eq!(
        r.json["people"][0]["presence"]["by"]["kind"], "source",
        "{}",
        r.json
    );
    assert_eq!(r.json["occupancy"], "someone_home");
}

#[tokio::test]
async fn the_later_of_the_hand_and_the_sources_wins() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let d = phone(core, "sim", "tag_1", "presence", "tag");
    sources(core, &s, &amy, &[&d], "PT0S").await;
    report(core, "sim", "tag_1", true);
    // "I'm away" while the tag is still heard.
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "home": false })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(state(core, &amy).state, Where::Away);
    assert_eq!(entries(core, &amy)[0]["cause"]["id"], json!(amy));
    // Still heard, unchanged: nothing.
    report(core, "sim", "tag_1", true);
    assert_eq!(state(core, &amy).state, Where::Away);
    // Lost, then heard again: home.
    report(core, "sim", "tag_1", false);
    assert_eq!(state(core, &amy).state, Where::Away);
    report(core, "sim", "tag_1", true);
    assert_eq!(state(core, &amy).state, Where::Home);
    // "I'm home" while the tag is not heard keeps them home.
    report(core, "sim", "tag_1", false);
    assert_eq!(state(core, &amy).state, Where::Away, "no delay: away at once");
    call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "home": true })),
        &[],
    )
    .await;
    tick(core, now_ms() + HOUR);
    assert_eq!(state(core, &amy).state, Where::Home);
    // Asleep makes home; leaving ends sleep.
    call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "asleep": true })),
        &[],
    )
    .await;
    assert!(state(core, &amy).asleep_since.is_some());
    assert_eq!(occupancy(core), Occupancy::EveryoneAsleep);
    tick(core, now_ms() + MAX_ASLEEP + 1);
    assert!(
        state(core, &amy).asleep_since.is_none(),
        "asleep ends after 16 hours"
    );
}

#[tokio::test]
async fn a_source_that_knows_nothing_freezes_the_state() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let d = phone(core, "phones", "phone_a1", "presence", "phone");
    sources(core, &s, &amy, &[&d], "PT2M").await;
    report(core, "phones", "phone_a1", true);
    core.module_disconnected("phones");
    let st = state(core, &amy);
    assert_eq!(st.state, Where::Home);
    assert!(st.stale_since.is_some());
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/people/{amy}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["presence"]["stale"], true, "{}", r.json);
    tick(core, now_ms() + STALE_TO_UNKNOWN + 1);
    assert_eq!(state(core, &amy).state, Where::Unknown);
    assert!(entries(core, &amy).is_empty(), "unknown is no departure");
}

#[tokio::test]
async fn the_household_counts_residents_and_waits_for_quiet() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    // Bo has no sign-in; Cleo comes on Tuesdays and visits.
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/people",
        Some(json!({ "name": "Bo" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["sign_in"], false);
    assert_eq!(r.json["rights"]["home"], "none");
    assert_eq!(r.json["role"], "resident");
    let bo = r.json["id"].as_str().unwrap().to_owned();
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/people",
        Some(json!({ "name": "Cleo", "user": "cleo", "password": "a long enough password",
            "rights": { "home": "control", "valid": { "weekly": [{ "days": ["tue"], "from": "09:00", "to": "12:00" }] } } })),
        &[],
    )
    .await;
    assert_eq!(r.json["role"], "visitor", "{}", r.json);
    let cleo = r.json["id"].as_str().unwrap().to_owned();
    for p in [&amy, &bo, &cleo] {
        let r = call(
            core,
            As::Cookie(&s),
            None,
            "PATCH",
            &format!("/people/{p}"),
            Some(json!({ "home": true })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let r = call(core, As::Cookie(&s), None, "GET", "/presence", None, &[]).await;
    assert_eq!(
        (r.json["residents_home"].clone(), r.json["visitors_home"].clone()),
        (json!(2), json!(1))
    );
    // A motion sensor confirms the home is empty.
    let motion = phone(core, "sim", "motion", "occupancy", "motion_sensor");
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        "/presence",
        Some(json!({ "activity": { "parts": [{ "device": motion, "part": "main" }], "window": "PT10M", "at_most": "PT1H" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    for p in [&amy, &bo] {
        call(
            core,
            As::Cookie(&s),
            None,
            "PATCH",
            &format!("/people/{p}"),
            Some(json!({ "home": false })),
            &[],
        )
        .await;
    }
    // The visitor still home does not count; the home is being confirmed empty.
    let e = lock(&core.model)
        .presence
        .home(HOME)
        .unwrap()
        .house
        .emptying
        .clone()
        .unwrap();
    assert_eq!(e.person, bo);
    assert_eq!(occupancy(core), Occupancy::SomeoneHome);
    // Movement moves the confirmation on.
    core.module_readings(
        "sim",
        vec![proto::Reading::new(
            "motion",
            "main",
            "occupancy",
            "occupied",
            Data::Bool(true),
        )],
    );
    let quiet = lock(&core.model)
        .presence
        .home(HOME)
        .unwrap()
        .house
        .emptying
        .clone()
        .unwrap()
        .quiet;
    assert!(quiet >= e.quiet);
    tick(core, quiet + 10 * MINUTE - 1);
    assert_eq!(occupancy(core), Occupancy::SomeoneHome);
    tick(core, quiet + 10 * MINUTE);
    assert_eq!(occupancy(core), Occupancy::NobodyHome);
    // A holiday ends when a resident comes home, not a visitor.
    let today = {
        let m = lock(&core.model);
        let (y, mo, d) = homesm_base::time::civil_from_days(m.meta.tz.local_day(now_ms()) + 3);
        format!("{y:04}-{mo:02}-{d:02}")
    };
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        "/presence",
        Some(json!({ "holiday": { "until": today } })),
        &[],
    )
    .await;
    assert_eq!(r.json["holiday"]["end_on_return"], true, "{}", r.json);
    tick(core, now_ms());
    assert!(lock(&core.model).presence.home(HOME).unwrap().house.holiday_on);
    call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{cleo}"),
        Some(json!({ "home": false })),
        &[],
    )
    .await;
    call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{cleo}"),
        Some(json!({ "home": true })),
        &[],
    )
    .await;
    assert!(
        lock(&core.model)
            .presence
            .home(HOME)
            .unwrap()
            .household
            .holiday
            .is_some()
    );
    call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{bo}"),
        Some(json!({ "home": true })),
        &[],
    )
    .await;
    assert!(
        lock(&core.model)
            .presence
            .home(HOME)
            .unwrap()
            .household
            .holiday
            .is_none()
    );
    assert_eq!(occupancy(core), Occupancy::SomeoneHome);
}

#[tokio::test]
async fn tracking_the_person_turned_off_stays_off() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let bo = person(
        core,
        "bo",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let (sa, sb) = (session(core, &amy), session(core, &bo));
    let off = json!({ "role": "resident", "tracking": false, "share": "household", "sources": [], "leave_delay": "PT2M" });
    let r = call(
        core,
        As::Cookie(&sb),
        None,
        "PUT",
        &format!("/people/{bo}/presence"),
        Some(off.clone()),
        &[],
    )
    .await;
    assert_eq!(r.json["tracking_off_by"], "person", "{}", r.json);
    let mut on = off.clone();
    on["tracking"] = json!(true);
    let r = call(
        core,
        As::Cookie(&sa),
        None,
        "PUT",
        &format!("/people/{bo}/presence"),
        Some(on.clone()),
        &[],
    )
    .await;
    assert_eq!(r.code(), "presence_off", "{}", r.json);
    let r = call(
        core,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{bo}"),
        Some(json!({ "home": true })),
        &[],
    )
    .await;
    assert_eq!(r.code(), "presence_off", "{}", r.json);
    // Off, the person is in no list of presence.
    let r = call(core, As::Cookie(&sa), None, "GET", "/presence", None, &[]).await;
    assert!(
        r.json["people"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["id"] != json!(bo))
    );
    // Only an administrator sets the role.
    let mut visitor = on.clone();
    visitor["role"] = json!("visitor");
    let r = call(
        core,
        As::Cookie(&sb),
        None,
        "PUT",
        &format!("/people/{bo}/presence"),
        Some(visitor),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = call(
        core,
        As::Cookie(&sb),
        None,
        "PUT",
        &format!("/people/{bo}/presence"),
        Some(on),
        &[],
    )
    .await;
    assert_eq!(r.json["tracking"], true, "{}", r.json);
}

#[tokio::test]
async fn others_see_what_is_shared_and_the_phone_is_its_persons() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let control = Rights {
        home: Right::Control,
        ..Default::default()
    };
    let bo = person(core, "bo", control.clone()).await;
    let (sa, sb) = (session(core, &amy), session(core, &bo));
    let d = phone(core, "phones", "phone_b", "presence", "phone");
    let r = sources(core, &sb, &bo, &[&d], "PT2M").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    report(core, "phones", "phone_b", true);
    call(
        core,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "home": true })),
        &[],
    )
    .await;
    // Bo sees Amy briefly: no rights, no source.
    let r = call(core, As::Cookie(&sb), None, "GET", "/people", None, &[]).await;
    let a = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == json!(amy))
        .unwrap()
        .clone();
    assert!(a.get("rights").is_none());
    assert_eq!(a["presence"]["state"], "home");
    assert!(a["presence"].get("by").is_none());
    // Amy hides: counted, not named.
    let hide = json!({ "role": "resident", "tracking": true, "share": "administrators", "sources": [], "leave_delay": "PT2M" });
    call(
        core,
        As::Cookie(&sa),
        None,
        "PUT",
        &format!("/people/{amy}/presence"),
        Some(hide),
        &[],
    )
    .await;
    let r = call(core, As::Cookie(&sb), None, "GET", "/presence", None, &[]).await;
    assert_eq!(r.json["residents_home"], 2, "{}", r.json);
    assert!(
        r.json["people"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["id"] != json!(amy))
    );
    // Bo's phone is his and the administrators'.
    let other = person(core, "cleo", control).await;
    let sc = session(core, &other);
    let r = call(
        core,
        As::Cookie(&sc),
        None,
        "GET",
        &format!("/devices/{d}"),
        None,
        &[],
    )
    .await;
    assert_ne!(r.status, StatusCode::OK, "{}", r.json);
    for who in [&sa, &sb] {
        let r = call(
            core,
            As::Cookie(who),
            None,
            "GET",
            &format!("/devices/{d}"),
            None,
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    // Nobody else may take it as their source.
    let r = sources(core, &sa, &amy, &[&d], "PT2M").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
}

#[tokio::test]
async fn a_person_without_a_sign_in_gets_one_later() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/people",
        Some(json!({ "name": "Mia", "colour": "amber" })),
        &[],
    )
    .await;
    assert_eq!(r.json["id"], "u_mia", "{}", r.json);
    assert_eq!(r.json["colour"], "amber");
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/people",
        Some(json!({ "name": "Mia", "rights": { "home": "control" } })),
        &[],
    )
    .await;
    assert_eq!(r.code(), "invalid", "{}", r.json);
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        "/people/u_mia",
        Some(json!({ "user": "mia", "password": "another long password", "rights": { "home": "control" } })),
        &[],
    )
    .await;
    assert_eq!(r.json["sign_in"], true, "{}", r.json);
    let r = call(
        core,
        As::Nobody,
        None,
        "POST",
        "/session/sign-in",
        Some(json!({ "user": "mia", "password": "another long password" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

#[tokio::test]
async fn history_lists_and_deletes_a_persons_changes() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    for home in [true, false, true] {
        call(
            core,
            As::Cookie(&s),
            None,
            "PATCH",
            &format!("/people/{amy}"),
            Some(json!({ "home": home })),
            &[],
        )
        .await;
    }
    call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "asleep": true })),
        &[],
    )
    .await;
    core.flush(true).await;
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/people/{amy}/presence/history"),
        None,
        &[],
    )
    .await;
    let changes: Vec<&str> = r.json["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["change"].as_str().unwrap())
        .collect();
    // The first, from unknown, is no change.
    assert_eq!(changes, vec!["asleep", "arrived", "left"], "{}", r.json);
    assert_eq!(r.json["changes"][0]["by"]["kind"], "manual");
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "DELETE",
        &format!("/people/{amy}/presence/history"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/people/{amy}/presence/history"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["changes"], json!([]), "{}", r.json);
}

#[tokio::test]
async fn an_unlock_after_an_arrival_waits_for_the_person() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let lock_id = phone(core, "sim", "front_door", "lock", "lock");
    call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "home": false })),
        &[],
    )
    .await;
    let rule = json!({
        "format": 1, "type": "rule", "id": "unlock_for_amy", "name": "Unlock for Amy", "enabled": true,
        "when": [{ "id": "amy", "kind": "presence", "who": [amy], "change": "arrives", "place": "p_home" }],
        "then": [{ "id": "open", "do": "command", "target": { "device": lock_id, "part": "main" }, "capability": "lock", "command": "unlock" }]
    });
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/automation/rules",
        Some(rule),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "home": true })),
        &[],
    )
    .await;
    let mut note = None;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        note = lock(&core.notifications)
            .iter()
            .find(|n| n.person == amy)
            .cloned();
        if note.is_some() {
            break;
        }
    }
    let note = note.expect("the arriving person is asked");
    assert_eq!(note.body["actions"][0]["id"], "confirm", "{}", note.body);
    assert!(
        note.body["message"].as_str().unwrap().starts_with("Unlock"),
        "{}",
        note.body
    );
    // Nothing is sent before the answer.
    assert!(
        lock(&core.ops)
            .iter()
            .all(|o| o.device.as_deref() != Some(lock_id.as_str()))
    );
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        &format!("/notifications/{}/answer", note.id),
        Some(json!({ "action": "not_now" })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let mut evidence = Json::Null;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let t = call(
            core,
            As::Cookie(&s),
            None,
            "GET",
            "/automation/rules/unlock_for_amy/traces",
            None,
            &[],
        )
        .await;
        evidence = t.json[0]["steps"][0]["operation"].clone();
        if t.json[0]["result"] != "running" {
            break;
        }
    }
    assert!(evidence.to_string().contains("not_confirmed"), "{evidence}");
    assert!(
        lock(&core.ops)
            .iter()
            .all(|o| o.device.as_deref() != Some(lock_id.as_str())),
        "nothing was sent"
    );
}
