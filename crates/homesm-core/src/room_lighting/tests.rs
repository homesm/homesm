//! Room Lighting: turning on at motion when it is dark, at the period's
//! level; not when it is bright or the period stays off; the off timer
//! after the room has been empty, kept on by a presence sensor; a change by
//! hand holding it, at least for the hold and then until the room is empty;
//! a period beginning; the timer set at the exact moments; the API, the
//! record of changes, undo and release.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{MINUTE, parse_rfc3339};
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

fn set(m: &mut Model, d: &str, c: &str, v: &str, data: Data, since: i64) {
    m.values.insert(
        (d.into(), "main".into(), c.into(), v.into()).into(),
        ValueState {
            data,
            quality: Quality::Fresh,
            at: since,
            since,
        },
    );
}

fn part(d: &str) -> PartRef {
    PartRef {
        device: d.into(),
        part: "main".into(),
    }
}

/// A kitchen in London: a ceiling light that dims and a plug with a
/// lamp, a motion sensor that turns them on, a radar that keeps them on,
/// a light sensor. Day from 07:00 at 100 %, evening from 19:00 at 60 %,
/// night from 23:00, which stays off. Off after 5 minutes, held 30.
fn model() -> (Model, Settings) {
    let mut m = Model::default();
    m.meta.tz = TimeZone::named("Europe/London").unwrap();
    place(&mut m, "p_home", "home", None);
    place(&mut m, "p_kitchen", "room", Some("p_home"));
    device(
        &mut m,
        "d_ceiling",
        "light",
        "p_kitchen",
        json!([{ "capability": "onoff" }, { "capability": "level" }]),
    );
    device(
        &mut m,
        "d_plug",
        "plug",
        "p_kitchen",
        json!([{ "capability": "onoff" }]),
    );
    device(
        &mut m,
        "d_motion",
        "motion_sensor",
        "p_kitchen",
        json!([{ "capability": "occupancy" }, { "capability": "illuminance_measurement" }]),
    );
    device(
        &mut m,
        "d_radar",
        "motion_sensor",
        "p_kitchen",
        json!([{ "capability": "occupancy" }]),
    );
    let t0 = at("2026-11-10T17:00:00Z");
    for d in ["d_ceiling", "d_plug"] {
        set(&mut m, d, "onoff", "on", Data::Bool(false), t0);
    }
    for d in ["d_motion", "d_radar"] {
        set(&mut m, d, "occupancy", "occupied", Data::Bool(false), t0);
    }
    set(
        &mut m,
        "d_motion",
        "illuminance_measurement",
        "illuminance",
        Data::Number(5.0),
        t0,
    );
    let s = Settings {
        on: true,
        lights: vec![part("d_ceiling"), part("d_plug")],
        sensors: vec![
            Sensor {
                device: "d_motion".into(),
                part: "main".into(),
                turns_on: true,
            },
            Sensor {
                device: "d_radar".into(),
                part: "main".into(),
                turns_on: false,
            },
        ],
        periods: vec![
            Period {
                name: "day".into(),
                from: "07:00".into(),
                level: Some(100.0),
                stay_off: false,
            },
            Period {
                name: "evening".into(),
                from: "19:00".into(),
                level: Some(60.0),
                stay_off: false,
            },
            Period {
                name: "night".into(),
                from: "23:00".into(),
                level: None,
                stay_off: true,
            },
        ],
        off_after: "PT5M".into(),
        dark: Some(Dark {
            device: "d_motion".into(),
            part: "main".into(),
            below: 30.0,
        }),
        hold: "PT30M".into(),
    };
    (m, s)
}

/// 18:30 in London (UTC) on 10 November: the evening is at 19:00.
const LATE_AFTERNOON: &str = "2026-11-10T18:30:00Z";
/// 20:00 there: the evening.
const EVENING: &str = "2026-11-10T20:00:00Z";

#[test]
fn the_periods_of_the_day() {
    let (m, s) = model();
    let (p, began, next) = period_at(&m, "p_home", &s, at(LATE_AFTERNOON)).unwrap();
    assert_eq!(p.name, "day");
    assert_eq!(began, at("2026-11-10T07:00:00Z"));
    assert_eq!(next, at("2026-11-10T19:00:00Z"), "the evening at 19:00 local");
    let (p, ..) = period_at(&m, "p_home", &s, at("2026-11-11T02:00:00Z")).unwrap();
    assert_eq!(p.name, "night", "past midnight the night goes on");
    let (p, _, next) = period_at(&m, "p_home", &s, at("2026-11-11T06:59:59Z")).unwrap();
    assert_eq!((p.name.as_str(), next), ("night", at("2026-11-11T07:00:00Z")));
}

#[test]
fn motion_in_the_dark_turns_the_lights_on_at_the_periods_level() {
    let (m, s) = model();
    let st = RoomState::default();
    let now = at(EVENING);
    let a = on_motion(&m, "p_home", &s, &st, &part("d_motion"), now).unwrap();
    assert_eq!(
        (a.run.what.as_str(), a.run.because.as_str()),
        ("turned_on", "motion")
    );
    assert_eq!(a.run.period.as_deref(), Some("evening"));
    assert_eq!(
        (a.run.level, a.run.lux, a.run.below),
        (Some(60.0), Some(5.0), Some(30.0))
    );
    let sent: Vec<(&str, &str)> = a.sends.iter().map(|x| (x.0.as_str(), x.3)).collect();
    assert_eq!(
        sent,
        [
            ("d_ceiling", "set_level"),
            ("d_ceiling", "turn_on"),
            ("d_plug", "turn_on")
        ],
        "a light that dims gets the level first; the plug only on"
    );
    assert_eq!(a.sends[0].4["level"], 60.0);
}

#[test]
fn not_when_bright_not_in_a_period_that_stays_off_not_when_on_or_held() {
    let (mut m, s) = model();
    let st = RoomState::default();
    set(
        &mut m,
        "d_motion",
        "illuminance_measurement",
        "illuminance",
        Data::Number(340.0),
        0,
    );
    let a = on_motion(&m, "p_home", &s, &st, &part("d_motion"), at(LATE_AFTERNOON)).unwrap();
    assert_eq!(
        (a.run.what.as_str(), a.run.because.as_str()),
        ("not_on", "bright")
    );
    assert_eq!((a.run.lux, a.run.below), (Some(340.0), Some(30.0)));
    assert!(a.sends.is_empty());
    // A light sensor with no reading counts as dark.
    m.values.remove(&(
        "d_motion".into(),
        "main".into(),
        "illuminance_measurement".into(),
        "illuminance".into(),
    ));
    let a = on_motion(&m, "p_home", &s, &st, &part("d_motion"), at(LATE_AFTERNOON)).unwrap();
    assert_eq!(a.run.what, "turned_on");
    // The night stays off.
    let a = on_motion(
        &m,
        "p_home",
        &s,
        &st,
        &part("d_motion"),
        at("2026-11-11T00:30:00Z"),
    )
    .unwrap();
    assert_eq!(
        (a.run.what.as_str(), a.run.because.as_str()),
        ("not_on", "stays_off")
    );
    // A light already on, a hold, and Room Lighting turned off: nothing.
    set(&mut m, "d_plug", "onoff", "on", Data::Bool(true), 0);
    assert!(on_motion(&m, "p_home", &s, &st, &part("d_motion"), at(EVENING)).is_none());
    set(&mut m, "d_plug", "onoff", "on", Data::Bool(false), 0);
    let held = RoomState {
        held_since: Some(at(EVENING) - MINUTE),
        ..RoomState::default()
    };
    assert!(on_motion(&m, "p_home", &s, &held, &part("d_motion"), at(EVENING)).is_none());
    let off = Settings {
        on: false,
        ..s.clone()
    };
    assert!(on_motion(&m, "p_home", &off, &st, &part("d_motion"), at(EVENING)).is_none());
}

#[test]
fn off_once_the_room_has_been_empty_for_the_off_time() {
    let (mut m, s) = model();
    let st = RoomState::default();
    let started = at("2026-11-10T13:00:00Z");
    let on = at(EVENING);
    set(&mut m, "d_ceiling", "onoff", "on", Data::Bool(true), on);
    set(&mut m, "d_motion", "occupancy", "occupied", Data::Bool(true), on);
    // Someone is there: no timer to turn off, only the next period.
    let (t, what) = next_at(&m, "p_home", &s, &st, started, on + MINUTE).unwrap();
    assert_eq!((t, what), (at("2026-11-10T23:00:00Z"), "period"));
    // The sensor stops seeing anyone at 20:10: off at 20:15, exactly.
    let clear = on + 10 * MINUTE;
    set(
        &mut m,
        "d_motion",
        "occupancy",
        "occupied",
        Data::Bool(false),
        clear,
    );
    let (t, what) = next_at(&m, "p_home", &s, &st, started, clear).unwrap();
    assert_eq!((t, what), (clear + 5 * MINUTE, "turn_off"));
    assert!(
        on_time(&m, "p_home", &s, &st, started, clear + 5 * MINUTE - 1).is_none(),
        "not a moment early"
    );
    let a = on_time(&m, "p_home", &s, &st, started, clear + 5 * MINUTE).unwrap();
    assert_eq!(
        (a.run.what.as_str(), a.run.because.as_str()),
        ("turned_off", "nobody")
    );
    assert_eq!(a.run.empty_for, Some(5 * MINUTE));
    assert_eq!(a.sends.len(), 1, "only the light that is on");
    assert_eq!((a.sends[0].0.as_str(), a.sends[0].3), ("d_ceiling", "turn_off"));
    // The radar seeing someone sitting still keeps them on.
    set(
        &mut m,
        "d_radar",
        "occupancy",
        "occupied",
        Data::Bool(true),
        clear,
    );
    assert!(on_time(&m, "p_home", &s, &st, started, clear + 60 * MINUTE).is_none());
    assert_eq!(
        next_at(&m, "p_home", &s, &st, started, clear).unwrap().1,
        "period"
    );
    // When the radar stops too, the off time counts from then.
    let gone = clear + 40 * MINUTE;
    set(
        &mut m,
        "d_radar",
        "occupancy",
        "occupied",
        Data::Bool(false),
        gone,
    );
    assert_eq!(
        next_at(&m, "p_home", &s, &st, started, gone).unwrap(),
        (gone + 5 * MINUTE, "turn_off")
    );
    // Lights turned on by another rule in a room empty for long: the off
    // time counts from when they came on.
    let later = gone + 60 * MINUTE;
    set(&mut m, "d_ceiling", "onoff", "on", Data::Bool(true), later);
    assert_eq!(
        next_at(&m, "p_home", &s, &st, started, later).unwrap(),
        (later + 5 * MINUTE, "turn_off")
    );
}

#[test]
fn nothing_is_turned_off_right_after_a_start() {
    let (mut m, s) = model();
    let st = RoomState::default();
    let started = at(EVENING);
    set(
        &mut m,
        "d_ceiling",
        "onoff",
        "on",
        Data::Bool(true),
        started - 60 * MINUTE,
    );
    // Empty for an hour when the core starts: off 2 minutes after the start.
    assert_eq!(
        next_at(&m, "p_home", &s, &st, started, started).unwrap(),
        (started + START_GRACE_MS, "turn_off")
    );
    assert!(on_time(&m, "p_home", &s, &st, started, started + MINUTE).is_none());
    assert!(on_time(&m, "p_home", &s, &st, started, started + START_GRACE_MS).is_some());
}

#[test]
fn a_change_by_hand_holds_it_for_the_hold_and_until_the_room_is_empty() {
    let (mut m, s) = model();
    let started = at("2026-11-10T13:00:00Z");
    let t = at(EVENING);
    // A person turns the ceiling light on by hand at 20:00 and leaves.
    let (mut m2, _) = model();
    m2.room_lighting
        .rooms
        .insert("p_kitchen".into(), ("p_home".into(), s.clone()));
    let holds = commanded(
        &mut m2,
        "d_ceiling",
        "main",
        "onoff",
        "turn_on",
        &Cause::new(CauseBy::Person, "u_amy"),
        false,
        t,
    );
    assert_eq!(holds.len(), 1);
    let run = &holds[0].1.run;
    assert_eq!((run.what.as_str(), run.because.as_str()), ("held", "by_hand"));
    assert_eq!(run.until, Some(t + 30 * MINUTE));
    // A rule's command that its trigger started is not by hand; one a
    // person ran by hand is; Room Lighting's own is not.
    let rule = Cause::new(CauseBy::Rule, "r_sunset");
    assert!(commanded(&mut m2, "d_ceiling", "main", "onoff", "turn_on", &rule, false, t).is_empty());
    assert_eq!(
        commanded(&mut m2, "d_ceiling", "main", "onoff", "turn_on", &rule, true, t).len(),
        1
    );
    let own = cause_of("p_kitchen", "op_light_1");
    assert!(commanded(&mut m2, "d_ceiling", "main", "onoff", "turn_on", &own, false, t).is_empty());
    assert!(
        commanded(
            &mut m2,
            "d_ceiling",
            "main",
            "color_temperature",
            "set_color_temperature",
            &Cause::new(CauseBy::Person, "u_amy"),
            false,
            t
        )
        .is_empty(),
        "a colour is not a change Room Lighting minds"
    );
    // Held: with the room empty from 20:00, the lights stay on until the
    // hold has passed, then go off.
    set(&mut m, "d_ceiling", "onoff", "on", Data::Bool(true), t);
    let st = RoomState {
        held_since: Some(t),
        ..RoomState::default()
    };
    assert_eq!(
        next_at(&m, "p_home", &s, &st, started, t).unwrap(),
        (t + 30 * MINUTE, "turn_off")
    );
    assert!(
        on_time(&m, "p_home", &s, &st, started, t + 10 * MINUTE).is_none(),
        "the off time alone is not enough"
    );
    let a = on_time(&m, "p_home", &s, &st, started, t + 30 * MINUTE).unwrap();
    assert_eq!(a.run.what, "turned_off");
    assert!(a.release, "and the hold ends");
    // Someone moving about keeps it held after the hold time: until the
    // room has been empty for the off time.
    set(
        &mut m,
        "d_motion",
        "occupancy",
        "occupied",
        Data::Bool(true),
        t + 25 * MINUTE,
    );
    assert!(on_time(&m, "p_home", &s, &st, started, t + 35 * MINUTE).is_none());
    set(
        &mut m,
        "d_motion",
        "occupancy",
        "occupied",
        Data::Bool(false),
        t + 40 * MINUTE,
    );
    assert_eq!(
        next_at(&m, "p_home", &s, &st, started, t + 40 * MINUTE).unwrap(),
        (t + 45 * MINUTE, "turn_off")
    );
    // Turned off by hand for a film: motion does not turn them on, and the
    // hold ends quietly once the room has been empty.
    set(&mut m, "d_ceiling", "onoff", "on", Data::Bool(false), t);
    set(&mut m, "d_motion", "occupancy", "occupied", Data::Bool(false), t);
    assert!(on_motion(&m, "p_home", &s, &st, &part("d_motion"), t + 10 * MINUTE).is_none());
    assert_eq!(
        next_at(&m, "p_home", &s, &st, started, t).unwrap(),
        (t + 30 * MINUTE, "hold_ends")
    );
    let a = on_time(&m, "p_home", &s, &st, started, t + 30 * MINUTE).unwrap();
    assert!(a.release && a.sends.is_empty());
    // No hold at all with a hold of none.
    let none = Settings {
        hold: "PT0S".into(),
        ..s.clone()
    };
    assert!(hold_run(&none, &part("d_ceiling"), t).is_none());
}

#[test]
fn a_period_beginning_gives_the_lights_that_are_on_its_level() {
    let (mut m, s) = model();
    let started = at("2026-11-10T13:00:00Z");
    let t = at("2026-11-10T19:00:00Z");
    set(
        &mut m,
        "d_ceiling",
        "onoff",
        "on",
        Data::Bool(true),
        t - 10 * MINUTE,
    );
    set(
        &mut m,
        "d_motion",
        "occupancy",
        "occupied",
        Data::Bool(true),
        t - 10 * MINUTE,
    );
    let st = RoomState {
        period: Some("day".into()),
        ..RoomState::default()
    };
    let a = on_time(&m, "p_home", &s, &st, started, t).unwrap();
    assert_eq!(
        (a.run.what.as_str(), a.run.period.as_deref(), a.run.level),
        ("level", Some("evening"), Some(60.0))
    );
    assert_eq!(a.sends.len(), 1, "only the light that dims");
    // Not while held, and not the first time the period is seen.
    let held = RoomState {
        held_since: Some(t - MINUTE),
        ..st.clone()
    };
    assert!(on_time(&m, "p_home", &s, &held, started, t).is_none());
    assert!(on_time(&m, "p_home", &s, &RoomState::default(), started, t).is_none());
}

#[test]
fn the_same_run_in_a_row_is_counted() {
    let mut st = RoomState::default();
    let mut a = Run::new("not_on", "bright", 1);
    a.sensor = Some(part("d_motion"));
    let id = st.push(a.clone());
    let mut b = a.clone();
    b.id = "op_light_other".into();
    b.at = 2;
    assert_eq!(st.push(b), id, "the same: counted in the first");
    assert_eq!((st.runs.len(), st.runs[0].times, st.runs[0].at), (1, 2, 2));
    st.push(Run::new("turned_on", "motion", 3));
    assert_eq!(st.runs.len(), 2);
    for i in 0..30 {
        st.push(Run::new(
            if i % 2 == 0 { "turned_off" } else { "turned_on" },
            "x",
            10 + i,
        ));
    }
    assert_eq!(st.runs.len(), MAX_RUNS, "the last 20 are kept");
}

// ------------------------------------------------------------------ the core

async fn core_with_kitchen() -> (crate::api::tests::Home, Arc<Core>) {
    let h = home().await;
    let c = h.core.clone();
    {
        let (mine, _) = model();
        let mut m = lock(&c.model);
        for (k, v) in mine.places {
            m.places.entry(k).or_insert(v);
        }
        m.devices = mine.devices;
        m.values = mine.values;
    }
    c.db.call(|dbs| {
        dbs.home
            .execute(
                "INSERT OR IGNORE INTO place (id, name, type, parent, ord) VALUES ('p_kitchen', 'Kitchen', 'room', 'p_home', 0)",
                [],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    (h, c)
}

fn settings_json() -> Json {
    json!({
        "lights": [{ "device": "d_ceiling", "part": "main" }, { "device": "d_plug", "part": "main" }],
        "sensors": [{ "device": "d_motion", "part": "main" }, { "device": "d_radar", "part": "main", "turns_on": false }],
        "dark": { "device": "d_motion", "part": "main", "below": 30 },
    })
}

#[tokio::test]
async fn motion_and_a_change_at_the_light_through_the_readings() {
    let (_h, c) = core_with_kitchen().await;
    let (_, s) = model();
    {
        let mut m = lock(&c.model);
        m.room_lighting
            .rooms
            .insert("p_kitchen".into(), ("p_home".into(), s));
        m.room_lighting.started = now_ms() - 10 * MINUTE;
    }
    let key = |d: &str, cap: &str, v: &str| (d.to_owned(), "main".to_owned(), cap.to_owned(), v.to_owned());
    on_readings(
        &c,
        &[(
            key("d_motion", "occupancy", "occupied").into(),
            Some(Data::Bool(false)),
            Data::Bool(true),
            None,
        )],
    );
    let run = lock(&c.model).room_lighting.state["p_kitchen"].runs[0].clone();
    assert!(
        run.what == "turned_on" || run.what == "not_on",
        "a run for the motion, whatever the hour: {run:?}"
    );
    assert_eq!(run.sensor, Some(part("d_motion")));
    // The radar keeps the lights on but does not turn them on.
    on_readings(
        &c,
        &[(
            key("d_radar", "occupancy", "occupied").into(),
            Some(Data::Bool(false)),
            Data::Bool(true),
            None,
        )],
    );
    assert_eq!(lock(&c.model).room_lighting.state["p_kitchen"].runs.len(), 1);
    // The light switched at the wall: no cause, no command just before.
    on_readings(
        &c,
        &[(
            key("d_plug", "onoff", "on").into(),
            Some(Data::Bool(false)),
            Data::Bool(true),
            None,
        )],
    );
    let st = lock(&c.model).room_lighting.state["p_kitchen"].clone();
    assert!(st.held_since.is_some(), "held");
    assert_eq!(st.runs[0].what, "held");
    assert_eq!(st.runs[0].light, Some(part("d_plug")));
    // A change with the cause of a rule is not by hand.
    lock(&c.model)
        .room_lighting
        .state
        .get_mut("p_kitchen")
        .unwrap()
        .held_since = None;
    on_readings(
        &c,
        &[(
            key("d_plug", "onoff", "on").into(),
            Some(Data::Bool(true)),
            Data::Bool(false),
            Some(Cause::new(CauseBy::Rule, "r_x")),
        )],
    );
    assert!(
        lock(&c.model).room_lighting.state["p_kitchen"]
            .held_since
            .is_none()
    );
}

#[tokio::test]
async fn the_api_its_record_undo_and_release() {
    let (_h, c) = core_with_kitchen().await;
    let amy = person(&c, "amy", Rights::administrator()).await;
    let sa = session(&c, &amy);
    let bo = person(
        &c,
        "bo",
        Rights {
            home: crate::model::Right::Control,
            ..Default::default()
        },
    )
    .await;
    let sb = session(&c, &bo);
    let r = call(&c, As::Cookie(&sa), None, "GET", "/room-lighting", None, &[]).await;
    assert_eq!((r.status, r.json.clone()), (StatusCode::OK, json!([])));
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "GET",
        "/room-lighting/p_kitchen",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let put = |who: String, body: Json| {
        let c = c.clone();
        async move {
            call(
                &c,
                As::Cookie(&who),
                None,
                "PUT",
                "/room-lighting/p_kitchen",
                Some(body),
                &[],
            )
            .await
        }
    };
    let r = put(sb.clone(), settings_json()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "configuring the room is needed");
    for (bad, field) in [
        (
            json!({ "lights": [], "sensors": [{ "device": "d_motion", "part": "main" }] }),
            "/lights",
        ),
        (
            json!({ "lights": [{ "device": "d_motion", "part": "main" }], "sensors": [{ "device": "d_motion", "part": "main" }] }),
            "/lights/0",
        ),
        (
            json!({ "lights": [{ "device": "d_plug", "part": "main" }], "sensors": [{ "device": "d_plug", "part": "main" }] }),
            "/sensors/0",
        ),
        (
            json!({ "lights": [{ "device": "d_plug", "part": "main" }], "sensors": [{ "device": "d_radar", "part": "main", "turns_on": false }] }),
            "/sensors",
        ),
        (
            json!({ "lights": [{ "device": "d_plug", "part": "main" }], "sensors": [{ "device": "d_motion", "part": "main" }], "periods": [{ "name": "noon", "from": "12:00", "level": 50 }] }),
            "/periods/0/name",
        ),
        (
            json!({ "lights": [{ "device": "d_plug", "part": "main" }], "sensors": [{ "device": "d_motion", "part": "main" }], "periods": [{ "name": "day", "from": "07:00" }] }),
            "/periods/0/level",
        ),
        (
            json!({ "lights": [{ "device": "d_plug", "part": "main" }], "sensors": [{ "device": "d_motion", "part": "main" }], "off_after": "PT10S" }),
            "/off_after",
        ),
        (
            json!({ "lights": [{ "device": "d_plug", "part": "main" }], "sensors": [{ "device": "d_motion", "part": "main" }], "hold": "PT9H" }),
            "/hold",
        ),
        (
            json!({ "lights": [{ "device": "d_plug", "part": "main" }], "sensors": [{ "device": "d_motion", "part": "main" }], "dark": { "device": "d_plug", "part": "main", "below": 30 } }),
            "/dark",
        ),
    ] {
        let r = put(sa.clone(), bad.clone()).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            "{bad}"
        );
        assert_eq!(r.json["error"]["field"], field, "{bad}: {}", r.json);
    }
    let r = put(sa.clone(), settings_json()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["place"], "p_kitchen");
    assert_eq!(r.json["name"], "p_kitchen");
    assert_eq!(r.json["off_after"], "PT5M", "left out: the default");
    assert_eq!(r.json["periods"].as_array().unwrap().len(), 3);
    assert_eq!(r.json["state"]["occupied"], false);
    assert!(r.json["state"]["next"]["at"].is_string(), "{}", r.json);
    let r = call(&c, As::Cookie(&sb), None, "GET", "/room-lighting", None, &[]).await;
    assert_eq!(
        r.json.as_array().unwrap().len(),
        1,
        "anyone who sees the room sees it"
    );
    // The record of changes: added, so undoing removes it.
    let r = call(&c, As::Cookie(&sa), None, "GET", "/changes?limit=1", None, &[]).await;
    let e = r.json["entries"][0].clone();
    assert_eq!(e["what"], "room_lighting.changed", "{}", r.json);
    assert_eq!(e["subject"]["kind"], "room_lighting");
    assert_eq!(e["undo"], "possible");
    // A hold, released by a person who may control the room.
    lock(&c.model)
        .room_lighting
        .state
        .entry("p_kitchen".into())
        .or_default()
        .held_since = Some(now_ms());
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "GET",
        "/room-lighting/p_kitchen",
        None,
        &[],
    )
    .await;
    assert!(r.json["state"]["held_until"].is_string(), "{}", r.json);
    let r = call(
        &c,
        As::Cookie(&sb),
        None,
        "POST",
        "/room-lighting/p_kitchen/release",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json["state"]["held_until"].is_null());
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "GET",
        "/room-lighting/p_kitchen/runs",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json.is_array());
    let id = e["id"].as_str().unwrap().to_owned();
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/changes/{id}/undo"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        !lock(&c.model).room_lighting.rooms.contains_key("p_kitchen"),
        "undone: gone"
    );
    // Set again and removed: the removal is undone, and it comes back.
    put(sa.clone(), settings_json()).await;
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "DELETE",
        "/room-lighting/p_kitchen",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = call(&c, As::Cookie(&sa), None, "GET", "/changes?limit=1", None, &[]).await;
    let e = &r.json["entries"][0];
    assert_eq!(e["what"], "room_lighting.removed");
    let id = e["id"].as_str().unwrap().to_owned();
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/changes/{id}/undo"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        lock(&c.model).room_lighting.rooms.contains_key("p_kitchen"),
        "back"
    );
    // Kept: a core started again reads the settings, the holds and runs.
    lock(&c.model)
        .room_lighting
        .state
        .entry("p_kitchen".into())
        .or_default()
        .held_since = Some(7);
    save(&c);
    let r = c.db.call(|dbs| load(&dbs.home, &dbs.state)).await.unwrap();
    assert!(r.rooms.contains_key("p_kitchen"));
    assert_eq!(r.state["p_kitchen"].held_since, Some(7));
}
