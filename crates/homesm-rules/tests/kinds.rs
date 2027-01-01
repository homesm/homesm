//! The value types and capabilities of the grown catalogue: instants and
//! durations, options a device lists, plain counts, new units, more of what
//! a snapshot keeps, protected kinds, the core's helpers, and every shape
//! problem of a document.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::{MINUTE, SECOND};
use homesm_rules::{DocKind, Output, ProblemCode, doc};
use serde_json::{Value, json};

const NIGHT: &str = "2026-11-07T20:00:00Z";

fn rule(id: &str, when: Value, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "when": when, "then": then })
}

fn press() -> Value {
    json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }])
}

fn lamp_on() -> Value {
    json!({ "id": "on", "do": "command", "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" })
}

fn val(d: &str, c: &str, v: &str) -> Value {
    json!({ "value": { "device": d, "part": "main", "capability": c, "value": v } })
}

fn when_pressed_if(cond: Value) -> Value {
    let mut r = rule("r", press(), json!([lamp_on()]));
    r["if"] = cond;
    r
}

fn problems(w: &World, v: &Value) -> Vec<homesm_rules::Problem> {
    w.engine.check(v, &w.home).err().unwrap_or_default()
}

fn runs_when_pressed(w: &mut World, cond: Value) -> bool {
    w.put(when_pressed_if(cond));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let sent = w.confirm_all();
    !sent.is_empty()
}

#[test]
fn instants_and_durations_of_a_timer() {
    let mut w = World::new(NIGHT);
    // The tea timer ends at 21:30 local time, before 22:00.
    w.preset(
        "d_tea_timer",
        "main",
        "timer",
        "ends_at",
        Data::Number(ms("2026-11-07T20:30:00Z") as f64),
    );
    w.preset(
        "d_tea_timer",
        "main",
        "timer",
        "remaining",
        Data::Text("PT10M".into()),
    );
    let ends_before = json!({ "op": "and", "args": [
        { "op": "lt", "args": [val("d_tea_timer", "timer", "ends_at"), { "fn": "today_at", "args": [{ "time_of_day": "22:00" }] }] },
        { "op": "gt", "args": [val("d_tea_timer", "timer", "ends_at"), { "fn": "now" }] },
        { "op": "gt", "args": [val("d_tea_timer", "timer", "remaining"), { "duration": "PT5M" }] }
    ] });
    assert!(runs_when_pressed(&mut w, ends_before.clone()));
    w.change(
        "d_tea_timer",
        "main",
        "timer",
        "ends_at",
        Data::Text("2026-11-07T22:30:00Z".into()),
    );
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert!(w.confirm_all().is_empty(), "22:30 is not before 22:00");
    let c = w.last_trace("r").condition.unwrap();
    assert_eq!(
        c.values["/args/0/args/0"],
        json!({ "instant": "2026-11-07T22:30:00.000Z" })
    );
    // An instant is not a duration.
    let bad = when_pressed_if(
        json!({ "op": "lt", "args": [val("d_tea_timer", "timer", "ends_at"), { "duration": "PT5M" }] }),
    );
    assert!(has(&problems(&w, &bad), "/if", ProblemCode::WrongType));
}

#[test]
fn a_timer_that_ends_starts_a_rule() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "tea",
        json!([{ "id": "done", "kind": "event", "target": { "device": "d_tea_timer", "part": "main" }, "capability": "timer", "event": "finished" }]),
        json!([
            { "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "text": "The tea is ready (" }, { "expr": { "trigger": "device" } }, { "text": ")" }] },
            { "id": "again", "do": "command", "target": { "device": "d_tea_timer", "part": "main" }, "capability": "timer", "command": "start", "args": { "duration": { "duration": "PT4M" } } }
        ]),
    ));
    w.event("d_tea_timer", "main", "timer", "finished", &[]);
    let Output::Notify { message, .. } = &w.notifications()[0] else {
        panic!()
    };
    assert_eq!(message, "The tea is ready (Tea timer)");
    let sent = w.sent();
    assert_eq!(sent[0].command, "start");
    assert_eq!(sent[0].args["duration"], Data::Text("PT4M".into()));
    // Starting a timer for more than its most is refused.
    let mut r = rule(
        "long",
        press(),
        json!([{ "id": "s", "do": "command", "target": { "device": "d_tea_timer", "part": "main" }, "capability": "timer", "command": "start", "args": { "duration": { "duration": "P8D" } } }]),
    );
    let p = problems(&w, &r);
    assert!(
        has(&p, "/then/0/args/duration/duration", ProblemCode::OutOfRange),
        "{p:#?}"
    );
    r["then"][0]["args"] = json!({ "duration": { "duration": "PT1H" } });
    assert!(problems(&w, &r).is_empty());
}

#[test]
fn a_threshold_flag_starts_a_rule() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "frost",
        json!([{ "id": "f", "kind": "value_changes", "value": { "device": "d_frost", "part": "main", "capability": "flag", "value": "on" }, "to": { "bool": true } }]),
        json!([{ "id": "shut", "do": "command", "target": { "device": "d_garden_valve", "part": "main" }, "capability": "valve", "command": "close" }]),
    ));
    w.put(rule(
        "frost_too",
        json!([{ "id": "f", "kind": "becomes_true", "expr": val("d_frost", "flag", "on") }]),
        json!([lamp_on()]),
    ));
    // The first reading, false: neither rule fires, and `becomes_true` now
    // knows it was false.
    w.change("d_frost", "main", "flag", "on", Data::Bool(false));
    assert!(w.sent().is_empty());
    w.change("d_frost", "main", "flag", "on", Data::Bool(true));
    let sent = w.sent();
    let names: Vec<String> = sent.iter().map(short).collect();
    assert_eq!(
        names,
        vec!["d_garden_valve.valve.close", "d_hall_lamp.onoff.turn_on"]
    );
    // A flag is read-only: it has no command.
    let r = rule(
        "set_flag",
        press(),
        json!([{ "id": "s", "do": "command", "target": { "device": "d_frost", "part": "main" }, "capability": "flag", "command": "turn_on" }]),
    );
    assert!(has(
        &problems(&w, &r),
        "/then/0/command",
        ProblemCode::UnknownCommand
    ));
}

#[test]
fn options_the_device_lists() {
    let w = World::new(NIGHT);
    let mode = val("d_living_thermostat", "thermostat", "mode");
    // The catalogue has cool; this thermostat only heats.
    let p = problems(
        &w,
        &when_pressed_if(json!({ "op": "eq", "args": [mode.clone(), { "option": "cool" }] })),
    );
    assert!(has(&p, "/if/args/1/option", ProblemCode::OutOfRange), "{p:#?}");
    assert!(
        problems(
            &w,
            &when_pressed_if(json!({ "op": "eq", "args": [mode, { "option": "heat" }] }))
        )
        .is_empty()
    );
    let set = |device: &str, cap: &str, option: &str| {
        rule(
            "r",
            press(),
            json!([{ "id": "m", "do": "command", "target": { "device": device, "part": "main" }, "capability": cap, "command": "set_mode", "args": { "mode": { "option": option } } }]),
        )
    };
    let p = problems(&w, &set("d_living_thermostat", "thermostat", "cool"));
    assert!(
        has(&p, "/then/0/args/mode/option", ProblemCode::OutOfRange),
        "{p:#?}"
    );
    assert!(problems(&w, &set("d_living_thermostat", "thermostat", "heat")).is_empty());
    let p = problems(&w, &set("d_fan", "fan", "turbo"));
    assert!(
        has(&p, "/then/0/args/mode/option", ProblemCode::OutOfRange),
        "{p:#?}"
    );
    assert!(problems(&w, &set("d_fan", "fan", "high")).is_empty());
}

#[test]
fn a_count_is_a_plain_number() {
    let mut w = World::new(NIGHT);
    let guests = val("d_guests", "number", "value");
    let p = problems(
        &w,
        &when_pressed_if(json!({ "op": "gt", "args": [guests.clone(), { "number": 3, "unit": "percent" }] })),
    );
    assert!(has(&p, "/if", ProblemCode::WrongUnit), "{p:#?}");
    // Writing `count` as the unit is the same as none.
    assert!(
        problems(
            &w,
            &when_pressed_if(
                json!({ "op": "eq", "args": [{ "number": 3, "unit": "count" }, { "number": 3 }] })
            )
        )
        .is_empty()
    );
    w.preset("d_guests", "main", "number", "value", Data::Number(4.0));
    assert!(runs_when_pressed(
        &mut w,
        json!({ "op": "gt", "args": [{ "op": "add", "args": [guests, { "number": 1 }] }, { "number": 4 }] })
    ));
    // Setting the number sends it as it is.
    let mut w = World::new(NIGHT);
    w.put(rule(
        "set",
        press(),
        json!([
            { "id": "s", "do": "command", "target": { "device": "d_guests", "part": "main" }, "capability": "number", "command": "set_value", "args": { "value": { "number": 5 } } },
            { "id": "i", "do": "command", "target": { "device": "d_guests", "part": "main" }, "capability": "number", "command": "increment", "args": { "by": { "number": 2, "unit": "count" } } }
        ]),
    ));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let sent = w.confirm_all();
    assert_eq!(sent[0].args["value"], Data::Number(5.0));
    assert_eq!(sent[1].args["by"], Data::Number(2.0));
}

#[test]
fn new_units_convert() {
    let mut w = World::new(NIGHT);
    w.preset(
        "d_weather",
        "main",
        "pressure_measurement",
        "pressure",
        Data::Number(1013.0),
    );
    w.preset("d_weather", "main", "co2_measurement", "co2", Data::Number(800.0));
    let pressure = val("d_weather", "pressure_measurement", "pressure");
    let co2 = val("d_weather", "co2_measurement", "co2");
    let cond = json!({ "op": "and", "args": [
        // 29.8 inHg is about 1009 hPa; 101 kPa is 1010 hPa; 1013 mbar is 1013 hPa.
        { "op": "gt", "args": [pressure.clone(), { "number": 29.8, "unit": "inch_of_mercury" }] },
        { "op": "gt", "args": [pressure.clone(), { "number": 101, "unit": "kilopascal" }] },
        { "op": "eq", "args": [pressure.clone(), { "number": 1013, "unit": "millibar" }] },
        // 900,000 ppb is 900 ppm.
        { "op": "lt", "args": [co2.clone(), { "number": 900000, "unit": "ppb" }] }
    ] });
    assert!(runs_when_pressed(&mut w, cond));
    let p = problems(
        &w,
        &when_pressed_if(json!({ "op": "gt", "args": [co2, { "number": 1, "unit": "hectopascal" }] })),
    );
    assert!(has(&p, "/if", ProblemCode::WrongUnit), "{p:#?}");
    let p = problems(
        &w,
        &when_pressed_if(
            json!({ "op": "gt", "args": [pressure, { "number": 1, "unit": "microgram_per_cubic_metre" }] }),
        ),
    );
    assert!(has(&p, "/if", ProblemCode::WrongUnit), "{p:#?}");
}

#[test]
fn snapshot_and_restore_of_more_capabilities() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "doorbell",
        press(),
        json!([
            { "id": "keep", "do": "snapshot",
              "targets": [
                { "device": "d_living_blind", "part": "main" }, { "device": "d_living_thermostat", "part": "main" },
                { "device": "d_fan", "part": "main" }, { "device": "d_speaker", "part": "main" },
                { "device": "d_garden_valve", "part": "main" }, { "device": "d_guests", "part": "main" },
                { "device": "d_garage", "part": "main" }
              ],
              "capabilities": ["window_covering", "thermostat", "onoff", "fan", "volume", "media_playback", "valve", "number"],
              "into": "before" },
            { "id": "quiet", "do": "command", "target": { "device": "d_speaker", "part": "main" }, "capability": "volume", "command": "set_volume", "args": { "volume": { "number": 5, "unit": "percent" } } },
            { "id": "back", "do": "restore", "from": "before" }
        ]),
    ));
    let set = |w: &mut World, d: &str, c: &str, v: &str, data: Data| w.preset(d, "main", c, v, data);
    set(
        &mut w,
        "d_living_blind",
        "window_covering",
        "position",
        Data::Number(40.0),
    );
    set(
        &mut w,
        "d_living_blind",
        "window_covering",
        "tilt",
        Data::Number(20.0),
    );
    set(
        &mut w,
        "d_living_thermostat",
        "thermostat",
        "setpoint",
        Data::Number(21.0),
    );
    set(
        &mut w,
        "d_living_thermostat",
        "thermostat",
        "mode",
        Data::Text("heat".into()),
    );
    set(&mut w, "d_fan", "onoff", "on", Data::Bool(true));
    set(&mut w, "d_fan", "fan", "speed", Data::Number(60.0));
    set(&mut w, "d_fan", "fan", "mode", Data::Text("high".into()));
    set(&mut w, "d_speaker", "volume", "volume", Data::Number(30.0));
    set(&mut w, "d_speaker", "volume", "muted", Data::Bool(false));
    set(
        &mut w,
        "d_speaker",
        "media_playback",
        "state",
        Data::Text("playing".into()),
    );
    set(
        &mut w,
        "d_garden_valve",
        "valve",
        "state",
        Data::Text("closed".into()),
    );
    set(&mut w, "d_garden_valve", "valve", "level", Data::Number(50.0));
    set(&mut w, "d_guests", "number", "value", Data::Number(4.0));
    set(
        &mut w,
        "d_garage",
        "window_covering",
        "position",
        Data::Number(0.0),
    );
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let sent = w.confirm_all();
    let shown: Vec<String> = sent
        .iter()
        .map(|s| format!("{} {}", short(s), serde_json::to_string(&s.args).unwrap()))
        .collect();
    assert_eq!(
        shown,
        vec![
            r#"d_speaker.volume.set_volume {"volume":5.0}"#,
            r#"d_living_blind.window_covering.set_position {"position":40.0}"#,
            r#"d_living_blind.window_covering.set_tilt {"tilt":20.0}"#,
            r#"d_living_thermostat.thermostat.set_mode {"mode":"heat"}"#,
            r#"d_living_thermostat.thermostat.set_setpoint {"setpoint":21.0}"#,
            "d_fan.onoff.turn_on {}",
            r#"d_fan.fan.set_speed {"speed":60.0}"#,
            r#"d_fan.fan.set_mode {"mode":"high"}"#,
            r#"d_speaker.volume.set_volume {"volume":30.0}"#,
            r#"d_speaker.volume.mute {"muted":false}"#,
            "d_speaker.media_playback.play {}",
            r#"d_garden_valve.valve.set_level {"level":50.0}"#,
            "d_garden_valve.valve.close {}",
            r#"d_guests.number.set_value {"value":4.0}"#,
        ]
    );
    let t = w.last_trace("doorbell");
    assert_eq!(t.result, "finished");
    assert_eq!(
        t.steps[0].note.as_deref(),
        Some("kept 13 settings in before; 1 of a protected kind are not kept")
    );
}

#[test]
fn locks_and_alarms_are_never_put_back() {
    let w = World::new(NIGHT);
    for (target, cap) in [
        (json!({ "device": "d_front_lock", "part": "main" }), "lock"),
        (
            json!({ "place": "p_home", "kind": "alarm", "include_inner_places": true }),
            "alarm_panel",
        ),
    ] {
        let r = rule(
            "r",
            press(),
            json!([{ "id": "keep", "do": "snapshot", "targets": [target], "capabilities": [cap], "into": "x" }]),
        );
        let p = problems(&w, &r);
        assert!(
            has(&p, "/then/0/capabilities/0", ProblemCode::WrongType),
            "{p:#?}"
        );
        assert!(p[0].message.contains("never put back"));
    }
}

#[test]
fn documents_that_command_protected_kinds_say_so() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "lock_at_night",
        json!([{ "id": "t", "kind": "time", "at": "23:00" }]),
        json!([{ "id": "l", "do": "command", "target": { "device": "d_front_lock", "part": "main" }, "capability": "lock", "command": "lock" }]),
    ));
    w.put(json!({ "format": 1, "type": "routine", "id": "close_up", "name": "Close up",
                  "steps": [{ "id": "g", "do": "command", "target": { "place": "p_home", "kind": "garage_door", "include_inner_places": true }, "capability": "window_covering", "command": "close" }] }));
    w.put(rule(
        "leaving",
        press(),
        json!([{ "id": "go", "do": "run_routine", "routine": "close_up" }]),
    ));
    w.put(rule("plain", press(), json!([lamp_on()])));
    let st = |w: &World, k: DocKind, id: &str| w.engine.state(k, id).unwrap();
    assert!(st(&w, DocKind::Rule, "lock_at_night").protected);
    assert!(st(&w, DocKind::Routine, "close_up").protected);
    assert!(
        st(&w, DocKind::Rule, "leaving").protected,
        "through the routine it runs"
    );
    assert!(!st(&w, DocKind::Rule, "plain").protected);
    let v = serde_json::to_value(st(&w, DocKind::Rule, "lock_at_night")).unwrap();
    assert_eq!(v["protected"], true);
    assert!(
        serde_json::to_value(st(&w, DocKind::Rule, "plain"))
            .unwrap()
            .get("protected")
            .is_none()
    );
    // It still runs: a person built it.
    let mut w2 = World::new("2026-11-07T21:00:00Z");
    w2.put(rule(
        "lock_at_night",
        json!([{ "id": "t", "kind": "time", "at": "23:00" }]),
        json!([{ "id": "l", "do": "command", "target": { "device": "d_front_lock", "part": "main" }, "capability": "lock", "command": "lock" }]),
    ));
    w2.advance(2 * 60 * MINUTE + SECOND);
    assert_eq!(
        w2.sent().iter().map(short).collect::<Vec<_>>(),
        vec!["d_front_lock.lock.lock"]
    );
}

#[test]
fn every_shape_problem_is_reported() {
    let v = json!({ "format": 1, "type": "rule", "id": "r", "name": "R", "enabled": "yes", "colour": 1,
      "when": [
        { "id": "a", "kind": "time", "at": "25:00" },
        { "id": "b", "kind": "nope" },
        { "id": "Bad!", "kind": "webhook", "webhook": "w_x" }
      ],
      "if": { "op": "and", "args": [{ "bool": 1 }, { "frob": 2 }] },
      "then": [
        { "id": "x", "do": "delay", "for": { "duration": "5 min" } },
        { "id": "y", "do": "command", "capability": "onoff", "command": "turn_on" },
        { "id": "z", "do": "teleport" },
        { "id": "w", "do": "wait_until", "expr": { "bool": true }, "timeout": "PT1M", "extra": 3 }
      ] });
    let p = doc::parse(&v).unwrap_err();
    let at: Vec<&str> = p.iter().map(|x| x.at.as_str()).collect();
    assert_eq!(
        at,
        vec![
            "/colour",
            "/enabled",
            "/when/0/at",
            "/when/1/kind",
            "/when/2/id",
            "/when/2/webhook",
            "/if/args/0/bool",
            "/if/args/1/frob",
            "/then/0/for/duration",
            "/then/1",
            "/then/2/do",
            "/then/3/extra"
        ]
    );
    assert!(p.iter().all(|x| x.code == ProblemCode::Shape));
    let w = World::new(NIGHT);
    assert_eq!(w.engine.check(&v, &w.home).unwrap_err().len(), 12);
}

#[test]
fn a_command_behind_a_feature_goes_only_to_the_parts_that_have_it() {
    let mut w = World::new(NIGHT);
    let mut slats = cap("window_covering", &["position", "tilt"]);
    slats.features = vec!["position".into(), "tilt".into()];
    w.home
        .add("d_living_slats", "Living slats", "blind", "p_living", vec![slats]);
    let tilt = |target: Value| {
        json!([{ "id": "t", "do": "command", "target": target, "capability": "window_covering", "command": "set_tilt",
                 "args": { "tilt": { "number": 20, "unit": "percent" } } }])
    };
    // One part that cannot tilt is a problem; the room's blinds are not.
    let one = rule(
        "one",
        press(),
        tilt(json!({ "device": "d_living_blind", "part": "main" })),
    );
    let p = problems(&w, &one);
    assert!(
        p.iter()
            .any(|p| p.message.contains("d_living_blind main cannot set_tilt")),
        "{p:?}"
    );
    let room = rule(
        "room",
        press(),
        tilt(json!({ "place": "p_living", "kind": "blind" })),
    );
    assert!(problems(&w, &room).is_empty(), "{:?}", problems(&w, &room));
    w.put(room);
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(
        w.sent().iter().map(short).collect::<Vec<_>>(),
        vec!["d_living_slats.window_covering.set_tilt"],
        "the blind that cannot tilt is left out"
    );
}
