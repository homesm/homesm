//! When rules run next through the API (rules.md, "When rules run next"):
//! the coming runs with only the devices the asker may see, none for a rule
//! that cannot be planned, is off or is another home's; a skip made, kept
//! across a restart, bounded and taken back, by who may run the rule.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{HOUR, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde_json::{Value as Json, json};

use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

const ZONE: &str = "Europe/London";

async fn toggle(c: &Arc<Core>, admin: &str, name: &str) -> String {
    let r = call(
        c,
        As::Cookie(admin),
        None,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": name, "place": "p_hall" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["id"].as_str().unwrap().to_owned()
}

/// A time of day six hours from now on the home's clock, on the hour: its
/// moments are far from now whenever the test runs.
fn later() -> String {
    let c = TimeZone::named(ZONE).unwrap().civil(now_ms());
    format!("{:02}:00", (c.hour + 6) % 24)
}

fn turn_on(devices: &[&str]) -> Json {
    json!(
        devices
            .iter()
            .enumerate()
            .map(|(k, d)| json!({ "id": format!("on{k}"), "do": "command", "target": { "device": d, "part": "main" },
                "capability": "onoff", "command": "turn_on" }))
            .collect::<Vec<_>>()
    )
}

fn daily(id: &str, at: &str, then: Json) -> Json {
    json!({ "format": 1, "type": "rule", "id": id, "name": format!("Rule {id}"), "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": at }], "then": then })
}

async fn save(c: &Arc<Core>, s: &str, path: &str, doc: Json) {
    let r = call(c, As::Cookie(s), None, "POST", path, Some(doc), &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
}

async fn next(c: &Arc<Core>, s: &str, q: &str) -> crate::api::tests::Answer {
    call(
        c,
        As::Cookie(s),
        None,
        "GET",
        &format!("/automation/next{q}"),
        None,
        &[],
    )
    .await
}

#[tokio::test]
async fn the_coming_runs_name_only_the_devices_the_asker_sees() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let (lamp, fan) = (toggle(c, &sa, "Lamp").await, toggle(c, &sa, "Fan").await);
    let mut devices = BTreeMap::new();
    devices.insert(lamp.clone(), Right::Control);
    let zoe = person(
        c,
        "zoe",
        Rights {
            home: Right::None,
            devices,
            ..Default::default()
        },
    )
    .await;
    let sz = session(c, &zoe);
    let at = later();
    save(
        c,
        &sa,
        "/automation/rules",
        daily("night", &at, turn_on(&[&lamp, &fan])),
    )
    .await;
    // Only a value trigger: not planned. Off: none.
    save(
        c,
        &sa,
        "/automation/rules",
        json!({ "format": 1, "type": "rule", "id": "follows", "name": "Follows", "enabled": true,
            "when": [{ "id": "v", "kind": "value_changes", "value": { "device": lamp, "part": "main", "capability": "onoff", "value": "on" } }],
            "then": turn_on(&[&fan]) }),
    )
    .await;
    let mut off = daily("off", &at, turn_on(&[&lamp]));
    off["enabled"] = json!(false);
    save(c, &sa, "/automation/rules", off).await;
    // Another home's rule is not this home's.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Shed" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let shed = r.json["id"].as_str().unwrap().to_owned();
    save(
        c,
        &sa,
        &format!("/homes/{shed}/api/automation/rules"),
        daily(
            "shed",
            &at,
            json!([{ "id": "w", "do": "delay", "for": { "duration": "PT1S" } }]),
        ),
    )
    .await;

    let r = next(c, &sa, "").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let moments = r.json["moments"].as_array().unwrap();
    assert_eq!(moments.len(), 1, "{}", r.json);
    let m = &moments[0];
    assert_eq!(m["rule"], json!("night"));
    assert_eq!(m["name"], json!("Rule night"));
    assert_eq!(m["trigger"], json!({ "index": 0, "id": "t", "kind": "time" }));
    assert_eq!(m["devices"], json!([lamp, fan]));
    assert_eq!(m["skipped"], json!(false));
    assert!(m.get("until").is_none() && m.get("best_hours").is_none(), "{m}");
    assert_eq!(r.json["more"], json!(false));
    // Zoe sees the lamp alone.
    let r = next(c, &sz, "").await;
    assert_eq!(r.json["moments"][0]["devices"], json!([lamp]), "{}", r.json);
    // 48 hours: two of them.
    let r = next(c, &sa, "?hours=48").await;
    assert_eq!(r.json["moments"].as_array().unwrap().len(), 2, "{}", r.json);
    // The Shed's own answer has its rule.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!("/homes/{shed}/api/automation/next"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["moments"][0]["rule"], json!("shed"), "{}", r.json);
    for q in ["?hours=0", "?hours=49"] {
        let r = next(c, &sa, q).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{q}: {}", r.json);
        assert_eq!(r.json["error"]["field"], json!("/hours"));
    }
}

async fn skip(c: &Arc<Core>, s: &str, rule: &str, at: &Json) -> crate::api::tests::Answer {
    call(
        c,
        As::Cookie(s),
        None,
        "POST",
        &format!("/automation/rules/{rule}/skip"),
        Some(json!({ "at": at })),
        &[],
    )
    .await
}

async fn unskip(c: &Arc<Core>, s: &str, rule: &str, at: &Json) -> crate::api::tests::Answer {
    call(
        c,
        As::Cookie(s),
        None,
        "DELETE",
        &format!("/automation/rules/{rule}/skip?at={}", at.as_str().unwrap()),
        None,
        &[],
    )
    .await
}

/// A core of its own on the data of one that was stopped.
async fn reopen(dir: &std::path::Path) -> Arc<Core> {
    let c = Core::open(crate::core::Config {
        data_dir: dir.to_owned(),
        runtime_dir: dir.join("run2"),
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
    // The test's home keeps its time zone in memory only.
    lock(&c.model).meta.tz = TimeZone::named(ZONE).unwrap();
    c
}

#[tokio::test]
async fn a_skip_is_made_by_who_may_run_the_rule_kept_across_a_restart_and_taken_back() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let bob = person(
        c,
        "bob",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let sb = session(c, &bob);
    let zoe = person(
        c,
        "zoe",
        Rights {
            home: Right::See,
            ..Default::default()
        },
    )
    .await;
    let sz = session(c, &zoe);
    let lamp = toggle(c, &sa, "Lamp").await;
    save(
        c,
        &sa,
        "/automation/rules",
        daily("night", &later(), turn_on(&[&lamp])),
    )
    .await;
    let r = next(c, &sa, "?hours=48").await;
    let first = r.json["moments"][0]["at"].clone();
    let second = r.json["moments"][1]["at"].clone();

    let r = skip(c, &sz, "night", &first).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "Zoe may only see: {}", r.json);
    let r = skip(c, &sb, "nothing", &first).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    let r = skip(c, &sb, "night", &json!("2026-01-01T01:00:00Z")).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert_eq!(r.json["error"]["field"], json!("/at"));
    let r = skip(c, &sb, "night", &first).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        (&r.json["rule"], &r.json["at"], &r.json["by"]),
        (&json!("night"), &first, &json!(bob))
    );
    let r = skip(c, &sa, "night", &first).await;
    assert_eq!(r.status, StatusCode::OK, "already left out: {}", r.json);
    assert_eq!(r.json["by"], json!(bob));
    let skipped = |r: &crate::api::tests::Answer| {
        r.json["moments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["skipped"].as_bool().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(skipped(&next(c, &sz, "?hours=48").await), [true, false]);

    // Another core on the same data: the skip is there.
    let c2 = reopen(&h.dir).await;
    let s2 = session(&c2, &amy);
    let r = next(&c2, &s2, "?hours=48").await;
    assert_eq!(skipped(&r), [true, false], "{}", r.json);
    assert_eq!(r.json["moments"][1]["at"], second);

    let r = unskip(&c2, &s2, "night", &first).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = unskip(&c2, &s2, "night", &first).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    assert_eq!(skipped(&next(&c2, &s2, "?hours=48").await), [false, false]);
    // Taken back on the disk too.
    let c3 = reopen(&h.dir).await;
    let s3 = session(&c3, &amy);
    assert_eq!(skipped(&next(&c3, &s3, "?hours=48").await), [false, false]);
}

#[tokio::test]
async fn a_rule_has_at_most_20_runs_left_out() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    // 20 triggers, every half hour: 40 moments in 48 hours.
    let when: Vec<Json> = (0..20)
        .map(|k| json!({ "id": format!("t{k}"), "kind": "time", "at": format!("{:02}:{:02}", k / 2, (k % 2) * 30) }))
        .collect();
    save(
        c,
        &sa,
        "/automation/rules",
        json!({ "format": 1, "type": "rule", "id": "many", "name": "Many", "enabled": true, "when": when,
            "then": [{ "id": "w", "do": "delay", "for": { "duration": "PT1S" } }] }),
    )
    .await;
    let r = next(c, &sa, "?hours=48").await;
    let mut moments: Vec<Json> = r.json["moments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["at"].clone())
        .collect();
    // Where the clocks go forward, an hour's times fall on those of the next
    // hour: one moment, left out once.
    moments.dedup();
    assert!(moments.len() > 20, "{}", r.json);
    for at in &moments[..20] {
        let r = skip(c, &sa, "many", at).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    let r = skip(c, &sa, "many", &moments[20]).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json);
    assert_eq!(
        (&r.json["error"]["code"], &r.json["error"]["limit"]),
        (&json!("limit_reached"), &json!("skips"))
    );
}

fn marks(r: &crate::api::tests::Answer) -> Vec<bool> {
    r.json["moments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["skipped"].as_bool().unwrap())
        .collect()
}

async fn on_state(c: &Arc<Core>, sql: &'static str) {
    c.db.call(move |dbs| dbs.state.execute_batch(sql).map_err(|e| e.to_string()))
        .await
        .unwrap();
}

/// Amy, administrator, with a lamp and the rule `night` at [`later`].
async fn with_night() -> (crate::api::tests::Home, String, String) {
    let h = home().await;
    let c = h.core.clone();
    let amy = person(&c, "amy", Rights::administrator()).await;
    let sa = session(&c, &amy);
    let lamp = toggle(&c, &sa, "Lamp").await;
    save(
        &c,
        &sa,
        "/automation/rules",
        daily("night", &later(), turn_on(&[&lamp])),
    )
    .await;
    (h, amy, sa)
}

#[tokio::test]
async fn a_skip_whose_write_fails_is_an_error_and_changes_nothing() {
    let (h, _, sa) = with_night().await;
    let c = &h.core;
    let r = next(c, &sa, "?hours=48").await;
    let first = r.json["moments"][0]["at"].clone();
    on_state(c, "DROP TABLE automation_state").await;
    let r = skip(c, &sa, "night", &first).await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
    assert_eq!(r.json["error"]["code"], json!("internal"));
    assert_eq!(marks(&next(c, &sa, "?hours=48").await), [false, false]);
    on_state(
        c,
        "CREATE TABLE automation_state (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    )
    .await;
    let r = skip(c, &sa, "night", &first).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    on_state(c, "DROP TABLE automation_state").await;
    let r = unskip(c, &sa, "night", &first).await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
    assert_eq!(marks(&next(c, &sa, "?hours=48").await), [true, false]);
}

#[tokio::test]
async fn removing_a_rule_takes_its_skips_off_the_disk() {
    let (h, amy, sa) = with_night().await;
    let c = &h.core;
    let doc = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        "/automation/rules/night",
        None,
        &[],
    )
    .await
    .json["document"]
        .clone();
    let r = next(c, &sa, "?hours=48").await;
    let first = r.json["moments"][0]["at"].clone();
    let r = skip(c, &sa, "night", &first).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "DELETE",
        "/automation/rules/night",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    // Restarted, the rule saved again with the same id: no skip, then or
    // after another restart.
    let c2 = reopen(&h.dir).await;
    let s2 = session(&c2, &amy);
    save(&c2, &s2, "/automation/rules", doc).await;
    assert_eq!(marks(&next(&c2, &s2, "?hours=48").await), [false, false]);
    let c3 = reopen(&h.dir).await;
    let s3 = session(&c3, &amy);
    let r = next(&c3, &s3, "?hours=48").await;
    assert_eq!(marks(&r), [false, false], "{}", r.json);
}

#[tokio::test]
async fn one_plan_of_48_hours_a_home_and_asker_gives_every_number_of_hours_its_slice() {
    let (h, _, sa) = with_night().await;
    let c = &h.core;
    let first = next(c, &sa, "?hours=24").await.json["moments"].clone();
    // The home's clock moves without the rules being told: every number
    // of hours is answered from the one plan, made for the first ask.
    lock(&c.model).meta.tz = TimeZone::named("America/New_York").unwrap();
    let all = next(c, &sa, "?hours=48").await.json["moments"].clone();
    assert_eq!(all[0], first[0], "the plan of the first ask: {all}");
    let ats: Vec<i64> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|m| parse_rfc3339(m["at"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(ats.len(), 2, "two nights: {all}");
    for hours in 1..=48 {
        let now = now_ms();
        let r = next(c, &sa, &format!("?hours={hours}")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        let want: Vec<Json> = all
            .as_array()
            .unwrap()
            .iter()
            .zip(&ats)
            .filter(|(_, at)| **at <= now + hours * HOUR)
            .map(|(m, _)| m.clone())
            .collect();
        assert_eq!(r.json["moments"], json!(want), "{hours}");
        assert_eq!(r.json["more"], json!(false));
    }
    assert_eq!(lock(&c.auto).plans.len(), 1, "one plan, not 48");
    // Tonight's plan reads the same plan.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        "/energy/plan?hours=12",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(lock(&c.auto).plans.len(), 1);
}

#[tokio::test]
async fn the_coming_runs_are_worked_out_again_at_most_every_30_seconds() {
    let (h, _, sa) = with_night().await;
    let c = &h.core;
    let first = next(c, &sa, "").await.json["moments"][0]["at"].clone();
    // The home's clock moves without the rules being told: the answer stays.
    lock(&c.model).meta.tz = TimeZone::named("America/New_York").unwrap();
    let r = next(c, &sa, "").await;
    assert_eq!(r.json["moments"][0]["at"], first, "{}", r.json);
    // Older than 30 seconds, it is worked out again.
    super::age_plans(c, super::PLAN_KEPT_MS + 1);
    let r = next(c, &sa, "").await;
    assert_ne!(r.json["moments"][0]["at"], first, "{}", r.json);
    // A rule saved shows at once.
    save(
        c,
        &sa,
        "/automation/rules",
        daily(
            "dawn",
            &later(),
            json!([{ "id": "w", "do": "delay", "for": { "duration": "PT1S" } }]),
        ),
    )
    .await;
    let r = next(c, &sa, "").await;
    let rules: Vec<&str> = r.json["moments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["rule"].as_str().unwrap())
        .collect();
    assert!(rules.contains(&"dawn"), "{}", r.json);
}
