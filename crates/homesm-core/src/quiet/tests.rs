//! Quiet hours: the filter on the command path for each kind of command,
//! what it leaves alone (a person's command, a rule that ignores them, other
//! hours, other rooms, sirens), the night across midnight and summer time;
//! what is turned down when they begin and the timer for it; a rule's
//! notifications arriving silently; the API, the record of changes and undo.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{parse_rfc3339, parse_time_of_day};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data, Quality};
use homesm_protocol as proto;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::{DeviceRec, Place, Rights, ValueState};

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn rule_cause() -> Cause {
    Cause::new(CauseBy::Rule, "r_night").with_parent(Some("run_1".into()))
}

fn place(m: &mut Model, id: &str, kind: &str, parent: Option<&str>) {
    m.places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: id.into(),
            kind: kind.into(),
            parent: parent.map(Into::into),
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
}

fn device(m: &mut Model, id: &str, kind: &str, place: &str, caps: Json) {
    let info: proto::Device = serde_json::from_value(json!({
        "device": id, "identifiers": [], "availability": "online",
        "parts": [{ "part": "main", "capabilities": caps }],
    }))
    .unwrap();
    m.devices.insert(
        id.into(),
        DeviceRec {
            id: id.into(),
            home: "p_home".into(),
            module: "sim".into(),
            module_device: id.into(),
            name: id.into(),
            kind: kind.into(),
            kind_declared_by: None,
            place: Some(place.into()),
            hidden: false,
            added: 0,
            info,
            parts: BTreeMap::new(),
            last_events: BTreeMap::new(),
            helper: None,
            icon: None,
            part_map: BTreeMap::new(),
            replacements: Vec::new(),
            firmware_run: None,
            person: None,
            waiting: None,
            part_of: None,
        },
    );
}

fn value(m: &mut Model, d: &str, c: &str, v: &str, data: Data) {
    m.values.insert(
        (d.into(), "main".into(), c.into(), v.into()).into(),
        ValueState {
            data,
            quality: Quality::Fresh,
            at: 0,
            since: 0,
        },
    );
}

fn lamp_caps() -> Json {
    json!([
        { "capability": "onoff" },
        { "capability": "level", "limits": { "level": { "min": 1 } } },
        { "capability": "color_temperature", "limits": { "kelvin": { "min": 2200, "max": 6500 } } },
    ])
}

/// A home in London: a bedroom with a reading corner, a hall, lamps in
/// each, a speaker and a siren in the bedroom; quiet hours from 22:00 until
/// 07:00 in the bedroom.
fn model() -> Model {
    let mut m = Model::default();
    m.meta.tz = TimeZone::named("Europe/London").unwrap();
    place(&mut m, "p_home", "home", None);
    place(&mut m, "p_bedroom", "room", Some("p_home"));
    place(&mut m, "p_corner", "zone", Some("p_bedroom"));
    place(&mut m, "p_hall", "room", Some("p_home"));
    device(&mut m, "d_bed_lamp", "light", "p_bedroom", lamp_caps());
    device(&mut m, "d_reading", "light", "p_corner", lamp_caps());
    device(&mut m, "d_hall_lamp", "light", "p_hall", lamp_caps());
    device(
        &mut m,
        "d_speaker",
        "speaker",
        "p_bedroom",
        json!([{ "capability": "volume" }]),
    );
    device(
        &mut m,
        "d_siren",
        "siren",
        "p_bedroom",
        json!([{ "capability": "siren" }, { "capability": "volume" }]),
    );
    device(
        &mut m,
        "d_warm_only",
        "light",
        "p_bedroom",
        json!([{ "capability": "color_temperature", "limits": { "kelvin": { "min": 3000, "max": 5000 } } }]),
    );
    m.quiet.homes.insert(
        "p_home".into(),
        Settings {
            on: true,
            places: vec!["p_bedroom".into()],
            ..Settings::default()
        },
    );
    m
}

fn args(k: &str, n: f64) -> BTreeMap<String, Data> {
    BTreeMap::from([(k.to_owned(), Data::Number(n))])
}

fn shaped(
    m: &Model,
    d: &str,
    cap: &str,
    cmd: &str,
    a: &BTreeMap<String, Data>,
    cause: &Cause,
    now: &str,
) -> Option<Shape> {
    shape(m, &m.devices[d], "main", cap, cmd, a, cause, false, at(now))
}

/// Tuesday 10 November 2026, 23:30 in London (GMT).
const NIGHT: &str = "2026-11-10T23:30:00Z";

#[test]
fn each_kind_of_command_is_capped() {
    let m = model();
    let c = rule_cause();
    let s = shaped(
        &m,
        "d_bed_lamp",
        "level",
        "set_level",
        &args("level", 100.0),
        &c,
        NIGHT,
    )
    .unwrap();
    assert_eq!(s.args["level"], Data::Number(20.0));
    assert_eq!(s.note, json!({ "value": "level", "asked": 100.0, "sent": 20.0 }));
    assert!(s.before.is_none());
    // At or below the quiet level it goes as it is.
    assert!(
        shaped(
            &m,
            "d_bed_lamp",
            "level",
            "set_level",
            &args("level", 15.0),
            &c,
            NIGHT
        )
        .is_none()
    );
    // Warm light: no cooler than 2700 K, or the part's warmest.
    let s = shaped(
        &m,
        "d_bed_lamp",
        "color_temperature",
        "set_color_temperature",
        &args("kelvin", 6500.0),
        &c,
        NIGHT,
    )
    .unwrap();
    assert_eq!(s.args["kelvin"], Data::Number(WARM_KELVIN));
    let s = shaped(
        &m,
        "d_warm_only",
        "color_temperature",
        "set_color_temperature",
        &args("kelvin", 4500.0),
        &c,
        NIGHT,
    )
    .unwrap();
    assert_eq!(s.args["kelvin"], Data::Number(3000.0));
    let s = shaped(
        &m,
        "d_speaker",
        "volume",
        "set_volume",
        &args("volume", 80.0),
        &c,
        NIGHT,
    )
    .unwrap();
    assert_eq!(s.args["volume"], Data::Number(20.0));
    // A transition stays as it was asked.
    let mut fade = args("level", 80.0);
    fade.insert("transition".into(), Data::Text("PT2S".into()));
    let s = shaped(&m, "d_bed_lamp", "level", "set_level", &fade, &c, NIGHT).unwrap();
    assert_eq!(s.args["transition"], Data::Text("PT2S".into()));
}

#[test]
fn a_light_turned_on_comes_on_at_the_quiet_level() {
    let mut m = model();
    let c = rule_cause();
    let none = BTreeMap::new();
    // Its last level unknown, or brighter: the quiet level is set first.
    let s = shaped(&m, "d_bed_lamp", "onoff", "turn_on", &none, &c, NIGHT).unwrap();
    assert_eq!(s.before, Some(("level", "set_level", args("level", 20.0))));
    assert!(s.args.is_empty());
    assert_eq!(s.note, json!({ "value": "level", "sent": 20.0 }));
    value(&mut m, "d_bed_lamp", "level", "level", Data::Number(100.0));
    assert!(shaped(&m, "d_bed_lamp", "onoff", "turn_on", &none, &c, NIGHT).is_some());
    // Dimmer than the quiet level: it comes back as it was.
    value(&mut m, "d_bed_lamp", "level", "level", Data::Number(8.0));
    assert!(shaped(&m, "d_bed_lamp", "onoff", "turn_on", &none, &c, NIGHT).is_none());
    // Turning off and a light without a level are left alone.
    assert!(shaped(&m, "d_bed_lamp", "onoff", "turn_off", &none, &c, NIGHT).is_none());
    assert!(shaped(&m, "d_warm_only", "onoff", "turn_on", &none, &c, NIGHT).is_none());
}

#[test]
fn what_quiet_hours_leave_alone() {
    let m = model();
    let full = args("level", 100.0);
    let rule = rule_cause();
    // A person's own command, a module's and the core's.
    for by in [CauseBy::Person, CauseBy::Module, CauseBy::System] {
        let c = Cause::new(by, "x");
        assert!(
            shaped(&m, "d_bed_lamp", "level", "set_level", &full, &c, NIGHT).is_none(),
            "{by:?}"
        );
    }
    // Routines and scenes are held back as rules are.
    for by in [CauseBy::Routine, CauseBy::Scene] {
        assert!(
            shaped(
                &m,
                "d_bed_lamp",
                "level",
                "set_level",
                &full,
                &Cause::new(by, "x"),
                NIGHT
            )
            .is_some()
        );
    }
    // A rule that ignores them, or answers safety.
    let d = &m.devices["d_bed_lamp"];
    assert!(shape(&m, d, "main", "level", "set_level", &full, &rule, true, at(NIGHT)).is_none());
    // Outside the hours: 21:59 and 07:00.
    assert!(
        shaped(
            &m,
            "d_bed_lamp",
            "level",
            "set_level",
            &full,
            &rule,
            "2026-11-10T21:59:00Z"
        )
        .is_none()
    );
    assert!(
        shaped(
            &m,
            "d_bed_lamp",
            "level",
            "set_level",
            &full,
            &rule,
            "2026-11-11T07:00:00Z"
        )
        .is_none()
    );
    // A room they do not apply to; a place inside one they do.
    assert!(shaped(&m, "d_hall_lamp", "level", "set_level", &full, &rule, NIGHT).is_none());
    assert!(shaped(&m, "d_reading", "level", "set_level", &full, &rule, NIGHT).is_some());
    // A siren's volume.
    assert!(
        shaped(
            &m,
            "d_siren",
            "volume",
            "set_volume",
            &args("volume", 100.0),
            &rule,
            NIGHT
        )
        .is_none()
    );
    // Switched off.
    let mut off = model();
    off.quiet.homes.get_mut("p_home").unwrap().on = false;
    assert!(shaped(&off, "d_bed_lamp", "level", "set_level", &full, &rule, NIGHT).is_none());
    // The whole home: every room.
    let mut all = model();
    all.quiet.homes.get_mut("p_home").unwrap().places.clear();
    assert!(shaped(&all, "d_hall_lamp", "level", "set_level", &full, &rule, NIGHT).is_some());
}

#[test]
fn across_midnight_and_summer_time() {
    let m = model();
    let (full, c) = (args("level", 100.0), rule_cause());
    let on = |t: &str| shaped(&m, "d_bed_lamp", "level", "set_level", &full, &c, t).is_some();
    assert!(on("2026-11-10T22:00:00Z"), "22:00");
    assert!(on("2026-11-11T06:30:00Z"), "06:30 the next morning");
    // Sunday 25 October 2026: the clocks went back at 03:00 BST, so 07:00
    // is 06:00 UTC, an hour later than the day before.
    assert!(on("2026-10-25T06:30:00Z"), "06:30 GMT");
    assert!(!on("2026-10-25T07:00:00Z"), "07:00 GMT");
    assert!(on("2026-10-24T21:00:00Z"), "22:00 BST the evening before");
    // Only on the days chosen: Friday nights, into Saturday morning.
    let mut fri = model();
    fri.quiet.homes.get_mut("p_home").unwrap().days = vec!["fri".into()];
    let on = |t: &str| shaped(&fri, "d_bed_lamp", "level", "set_level", &full, &c, t).is_some();
    assert!(!on(NIGHT), "Tuesday");
    assert!(on("2026-11-13T23:30:00Z"), "Friday 23:30");
    assert!(on("2026-11-14T06:30:00Z"), "Saturday 06:30");
    assert!(!on("2026-11-14T23:30:00Z"), "Saturday 23:30");
}

#[test]
fn what_is_turned_down_when_they_begin() {
    let mut m = model();
    m.quiet.homes.get_mut("p_home").unwrap().dim_at_start = true;
    value(&mut m, "d_bed_lamp", "onoff", "on", Data::Bool(true));
    value(&mut m, "d_bed_lamp", "level", "level", Data::Number(80.0));
    value(&mut m, "d_reading", "onoff", "on", Data::Bool(false));
    value(&mut m, "d_reading", "level", "level", Data::Number(100.0));
    value(&mut m, "d_hall_lamp", "onoff", "on", Data::Bool(true));
    value(&mut m, "d_hall_lamp", "level", "level", Data::Number(100.0));
    value(&mut m, "d_speaker", "volume", "volume", Data::Number(45.0));
    value(&mut m, "d_siren", "volume", "volume", Data::Number(100.0));
    let list = turn_downs(&m, "p_home");
    let names: Vec<(&str, &str)> = list.iter().map(|x| (x.0.as_str(), x.3)).collect();
    // Not the lamp that is off, nor the hall's, nor the siren.
    assert_eq!(
        names,
        vec![("d_bed_lamp", "set_level"), ("d_speaker", "set_volume")]
    );
    assert_eq!(list[0].4["level"], json!(20.0));
    assert_eq!(list[1].4["volume"], json!(20.0));
}

/// The settings through the API, as an administrator.
async fn put(core: &Arc<Core>, s: &str, body: Json) -> crate::api::tests::Answer {
    call(core, As::Cookie(s), None, "PUT", "/quiet-hours", Some(body), &[]).await
}

#[tokio::test]
async fn the_settings_their_record_and_undo() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let bo = person(
        c,
        "bo",
        Rights {
            home: crate::model::Right::Configure,
            ..Default::default()
        },
    )
    .await;
    let sb = session(c, &bo);
    let r = call(c, As::Cookie(&sb), None, "GET", "/quiet-hours", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json["on"], false);
    assert_eq!(
        (r.json["from"].as_str(), r.json["until"].as_str()),
        (Some("22:00"), Some("07:00"))
    );
    assert_eq!(r.json["light_level"], 20.0);
    assert_eq!(r.json["in_effect"], false);
    let night =
        json!({ "on": true, "from": "22:30", "until": "06:30", "places": ["p_hall"], "dim_at_start": true });
    let r = put(c, &sb, night.clone()).await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "administering the home is needed"
    );
    for (bad, field) in [
        (json!({ "on": true, "from": "25:00", "until": "06:30" }), "/from"),
        (json!({ "on": true, "from": "7:00", "until": "06:30" }), "/from"),
        (json!({ "on": true, "from": "22:00", "until": "22:00" }), "/until"),
        (
            json!({ "on": true, "from": "22:00", "until": "06:00", "days": ["mon", "mon"] }),
            "/days/1",
        ),
        (
            json!({ "on": true, "from": "22:00", "until": "06:00", "days": ["monday"] }),
            "/days/0",
        ),
        (
            json!({ "on": true, "from": "22:00", "until": "06:00", "places": ["p_nowhere"] }),
            "/places/0",
        ),
        (
            json!({ "on": true, "from": "22:00", "until": "06:00", "light_level": 101 }),
            "/light_level",
        ),
        (
            json!({ "on": true, "from": "22:00", "until": "06:00", "volume": 2.5 }),
            "/volume",
        ),
        (
            json!({ "on": true, "from": "22:00", "until": "06:00", "places": vec!["p_hall"; MAX_PLACES + 1] }),
            "/places",
        ),
    ] {
        let r = put(c, &sa, bad.clone()).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            "{bad}"
        );
        assert_eq!(r.json["error"]["field"], field, "{bad}: {}", r.json);
    }
    let r = put(
        c,
        &sa,
        json!({ "on": true, "from": "22:00", "until": "06:00", "wrong": 1 }),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown fields are refused"
    );
    let r = put(c, &sa, night).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["places"], json!(["p_hall"]));
    assert_eq!(r.json["warm_light"], true, "left out: the default");
    assert!(r.json["next_change"].is_string(), "{}", r.json);
    assert!(lock(&c.model).quiet.hours("p_home").is_some());
    // The record of changes, and undo puts the defaults back.
    let r = call(c, As::Cookie(&sa), None, "GET", "/changes?limit=1", None, &[]).await;
    let e = &r.json["entries"][0];
    assert_eq!(e["what"], "quiet_hours.changed", "{}", r.json);
    assert_eq!(
        e["subject"],
        json!({ "kind": "quiet_hours", "id": "p_home", "name": "Our home" })
    );
    assert_eq!(e["undo"], "possible");
    let id = e["id"].as_str().unwrap().to_owned();
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!("/changes/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["before"]["on"], false);
    assert_eq!(r.json["after"]["from"], "22:30");
    assert_eq!(r.json["after"]["format"], 1);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/changes/{id}/undo"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["undoes"], json!(id));
    assert!(lock(&c.model).quiet.hours("p_home").is_none(), "off again");
    let r = call(c, As::Cookie(&sa), None, "GET", "/quiet-hours", None, &[]).await;
    assert_eq!(
        (r.json["on"].as_bool(), r.json["from"].as_str()),
        (Some(false), Some("22:00"))
    );
    // Kept in home.db: a core started again reads them.
    put(
        c,
        &sa,
        json!({ "on": true, "from": "21:00", "until": "08:00", "days": ["sat", "sun"] }),
    )
    .await;
    let q = c.db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert_eq!(q.homes["p_home"].days, vec!["sat".to_owned(), "sun".to_owned()]);
    assert_eq!(q.homes["p_home"].from, "21:00");
}

/// Quiet hours that hold now, in the home's time zone: from an hour ago
/// until an hour from now.
fn around_now(tz: &TimeZone) -> Json {
    let hhmm = |t: i64| {
        let s = tz.civil(t).seconds_of_day();
        format!("{:02}:{:02}", s / 3600, (s % 3600) / 60)
    };
    let now = now_ms();
    json!({ "on": true, "from": hhmm(now - 3_600_000), "until": hhmm(now + 3_600_000) })
}

#[tokio::test]
async fn a_rules_notifications_arrive_silently() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let tz = c.home_time_zone("p_home");
    let r = put(c, &sa, around_now(&tz)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["in_effect"], true, "{}", r.json);
    assert!(silences(c, "p_home", now_ms()));
    let rule = |id: &str, importance: Option<&str>, ignore: bool| {
        let mut step =
            json!({ "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "Hello" }] });
        if let Some(i) = importance {
            step["importance"] = json!(i);
        }
        let mut doc = json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true,
            "when": [{ "id": "w", "kind": "webhook", "webhook": format!("w_quiet_hours_{id}") }],
            "then": [step] });
        if ignore {
            doc["quiet_hours"] = json!("ignore");
        }
        doc
    };
    for (id, importance, ignore, sent) in [
        ("plain", None, false, "low"),
        ("important", Some("high"), false, "high"),
        ("ignores", None, true, "normal"),
    ] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "POST",
            "/automation/rules",
            Some(rule(id, importance, ignore)),
            &[],
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
        // Started by its trigger, as a rule is at night.
        let r = call(
            c,
            As::Nobody,
            None,
            "POST",
            &format!("/webhooks/w_quiet_hours_{id}"),
            Some(json!({})),
            &[],
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
        let n = lock(&c.notifications).back().cloned().unwrap();
        assert_eq!(n.body["importance"], sent, "{id}: {}", n.body);
    }
    // A rule a person runs now by hand is their own: as it was written.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/automation/rules/plain/run",
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let n = lock(&c.notifications).back().cloned().unwrap();
    assert_eq!(n.body["importance"], "normal", "{}", n.body);
    // Outside quiet hours a rule's notification is as it was written.
    put(c, &sa, json!({ "on": false, "from": "22:00", "until": "07:00" })).await;
    assert!(!silences(c, "p_home", now_ms()));
}

#[tokio::test]
async fn the_start_is_a_timer_set_again_when_things_change() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    assert_eq!(next_due(c), None, "no quiet hours, no timer");
    put(c, &sa, json!({ "on": true, "from": "22:00", "until": "07:00" })).await;
    assert_eq!(next_due(c), None, "nothing is turned down: no timer");
    put(
        c,
        &sa,
        json!({ "on": true, "from": "22:00", "until": "07:00", "dim_at_start": true }),
    )
    .await;
    let now = now_ms();
    let tz = c.home_time_zone("p_home");
    let hours = |from: &str| QuietHours {
        from: parse_time_of_day(from).unwrap(),
        until: 7 * 3600,
        days: 0,
    };
    assert_eq!(next_due(c), hours("22:00").next_start(&tz, now));
    // New settings move it.
    put(
        c,
        &sa,
        json!({ "on": true, "from": "23:15", "until": "07:00", "dim_at_start": true }),
    )
    .await;
    assert_eq!(next_due(c), hours("23:15").next_start(&tz, now_ms()));
    // A start that has come is carried out and the next one set.
    lock(&c.model).quiet.armed.insert("p_home".into(), now - 1);
    due(c);
    let next = next_due(c).unwrap();
    assert!(next > now, "the next start is after now");
    // Another time zone: every wake works the start out again.
    {
        let mut m = lock(&c.model);
        m.meta.tz = TimeZone::named("America/New_York").unwrap();
    }
    due(c);
    let ny = TimeZone::named("America/New_York").unwrap();
    assert_eq!(next_due(c), hours("23:15").next_start(&ny, now_ms()));
}
