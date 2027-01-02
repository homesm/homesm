//! The documents: every example reads and writes back unchanged, checks
//! against the home, and the check marks each problem at its place.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_rules::doc::{self, Document};
use homesm_rules::{DocKind, Engine, Limits, ProblemCode, instantiate};
use serde_json::{Value, json};

#[test]
fn every_example_reads_and_writes_back_the_same() {
    let files = example_files();
    assert!(files.len() >= 7, "the examples are found");
    for (name, v) in files {
        let d = doc::parse(&v).unwrap_or_else(|p| panic!("{name}: {p:#?}"));
        let back = serde_json::to_value(&d).unwrap();
        assert_eq!(normalise(&back), normalise(&v), "{name} writes back the same");
        // And through serde, as the core would read it.
        let again: Document = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(again, d, "{name}");
    }
}

#[test]
fn every_example_checks_against_the_home() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    // A routine and a scene first: rules refer to them.
    for name in [
        "good-night.routine.json",
        "evening.scene.json",
        "hall-light-at-night.rule.json",
        "leak-alert.rule.json",
        "bedside-button.rule.json",
        "evening-at-sunset.rule.json",
        "motion-light.recipe.json",
        "wake-up.rule.json",
        "speaker-down-at-quiet-hours.rule.json",
        "living-room-stays-warm.rule.json",
    ] {
        let doc = w.put(example(name));
        assert!(
            w.engine.state(doc.kind(), doc.id()).unwrap().problems.is_empty(),
            "{name}"
        );
    }
    assert_eq!(w.engine.list(DocKind::Rule).len(), 7);
    assert_eq!(
        w.engine.state(DocKind::Routine, "good_night").unwrap().used_by,
        vec!["rules/bedside_button".to_owned()]
    );
    assert_eq!(
        w.engine.state(DocKind::Scene, "evening").unwrap().used_by,
        vec!["rules/evening_at_sunset".to_owned()]
    );
}

fn rule(when: Value, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": "r", "name": "R", "enabled": true, "when": when, "then": then })
}

fn rule_if(cond: Value) -> Value {
    let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
    r["if"] = cond;
    r
}

fn motion() -> Value {
    json!([{ "id": "m", "kind": "value_changes",
             "value": { "device": "d_hall_motion", "part": "main", "capability": "occupancy", "value": "occupied" },
             "to": { "bool": true } }])
}

fn turn_on(d: &str) -> Value {
    json!({ "id": "on", "do": "command", "target": { "device": d, "part": "main" }, "capability": "onoff", "command": "turn_on" })
}

fn temp() -> Value {
    json!({ "value": { "device": "d_living_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" } })
}

fn problems(v: Value) -> Vec<homesm_rules::Problem> {
    let w = World::new("2026-11-07T12:00:00Z");
    match w.engine.check(&v, &w.home) {
        Ok(_) => Vec::new(),
        Err(p) => p,
    }
}

fn assert_problem(v: Value, at: &str, code: ProblemCode) {
    let p = problems(v);
    assert!(has(&p, at, code), "expected {code:?} at {at}, got {p:#?}");
}

#[test]
fn shape_problems_are_marked() {
    let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
    r["then"][0]["colour"] = json!("red");
    assert_problem(r, "/then/0/colour", ProblemCode::Shape);

    let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
    r.as_object_mut().unwrap().remove("enabled");
    assert_problem(r, "", ProblemCode::Shape);

    let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
    r["id"] = json!("Bad Id");
    assert_problem(r, "/id", ProblemCode::Shape);

    let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
    r["format"] = json!(2);
    let p = problems(r);
    assert!(p[0].message.contains("newer"), "{p:?}");

    // Two steps with one id.
    let r = rule(
        motion(),
        json!([turn_on("d_hall_light"), turn_on("d_hall_light_2")]),
    );
    assert_problem(r, "/then/1/id", ProblemCode::Shape);

    // A repeat needs exactly one way to repeat.
    let r = rule(
        motion(),
        json!([{ "id": "rep", "do": "repeat", "count": { "number": 2 }, "while": { "bool": true }, "steps": [turn_on("d_hall_light")] }]),
    );
    assert_problem(r, "/then/0", ProblemCode::Shape);

    // An expression node with two keys.
    assert_problem(
        rule_if(json!({ "bool": true, "text": "x" })),
        "/if",
        ProblemCode::Shape,
    );
    // A trigger field that belongs to another kind.
    let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
    r["when"][0]["at"] = json!("07:00");
    assert_problem(r, "/when/0/at", ProblemCode::Shape);
}

#[test]
fn references_are_checked() {
    let r = rule(
        json!([{ "id": "m", "kind": "value_changes",
                 "value": { "device": "d_nope", "part": "main", "capability": "occupancy", "value": "occupied" } }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/value/device", ProblemCode::UnknownId);

    let r = rule(
        json!([{ "id": "m", "kind": "value_changes",
                 "value": { "device": "d_hall_motion", "part": "left", "capability": "occupancy", "value": "occupied" } }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/value/part", ProblemCode::UnknownId);

    let r = rule(
        json!([{ "id": "m", "kind": "value_changes",
                 "value": { "device": "d_hall_motion", "part": "main", "capability": "occupancy", "value": "busy" } }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/value/value", ProblemCode::UnknownId);

    // An optional value the part does not report.
    let r = rule(
        json!([{ "id": "m", "kind": "value_changes",
                 "value": { "device": "d_hall_motion", "part": "main", "capability": "battery", "value": "voltage" } }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/value/value", ProblemCode::UnknownId);

    let r = rule(
        motion(),
        json!([{ "id": "on", "do": "command", "target": { "place": "p_attic", "kind": "light" }, "capability": "onoff", "command": "turn_on" }]),
    );
    assert_problem(r, "/then/0/target/place", ProblemCode::UnknownId);

    let r = rule(
        motion(),
        json!([{ "id": "on", "do": "command", "target": { "place": "p_hall", "kind": "spaceship" }, "capability": "onoff", "command": "turn_on" }]),
    );
    assert_problem(r, "/then/0/target/kind", ProblemCode::UnknownId);

    let r = rule(
        motion(),
        json!([{ "id": "go", "do": "run_routine", "routine": "nope" }]),
    );
    assert_problem(r, "/then/0/routine", ProblemCode::UnknownId);

    let r = rule(
        motion(),
        json!([{ "id": "go", "do": "apply_scene", "scene": "nope" }]),
    );
    assert_problem(r, "/then/0/scene", ProblemCode::UnknownId);

    let r = rule(
        motion(),
        json!([{ "id": "tell", "do": "notify", "to": ["u_nobody"], "message": [{ "text": "hi" }] }]),
    );
    assert_problem(r, "/then/0/to/0", ProblemCode::UnknownId);

    assert_problem(
        rule_if(json!({ "op": "eq", "args": [{ "var": "nothing" }, { "number": 1 }] })),
        "/if/args/0/var",
        ProblemCode::UnknownId,
    );
}

#[test]
fn types_and_units_are_checked() {
    // A temperature compared with a text.
    assert_problem(
        rule_if(json!({ "op": "eq", "args": [temp(), { "text": "warm" }] })),
        "/if",
        ProblemCode::WrongType,
    );
    // A temperature compared with lux.
    assert_problem(
        rule_if(json!({ "op": "lt", "args": [temp(), { "number": 30, "unit": "lux" }] })),
        "/if",
        ProblemCode::WrongUnit,
    );
    // A temperature compared with a plain number.
    assert_problem(
        rule_if(json!({ "op": "gt", "args": [temp(), { "number": 25 }] })),
        "/if",
        ProblemCode::WrongUnit,
    );
    // An unknown unit.
    assert_problem(
        rule_if(json!({ "op": "gt", "args": [temp(), { "number": 25, "unit": "parsec" }] })),
        "/if/args/1/unit",
        ProblemCode::WrongUnit,
    );
    // Fahrenheit and Celsius measure the same: fine.
    assert!(
        problems(rule_if(
            json!({ "op": "gt", "args": [temp(), { "number": 77, "unit": "fahrenheit" }] })
        ))
        .is_empty()
    );
    // A condition that is not a boolean.
    assert_problem(rule_if(temp()), "/if", ProblemCode::WrongType);
    // `and` of a number.
    assert_problem(
        rule_if(json!({ "op": "and", "args": [{ "bool": true }, { "number": 1 }] })),
        "/if/args/1",
        ProblemCode::WrongType,
    );
    // Text compared by size.
    assert_problem(
        rule_if(json!({ "op": "lt", "args": [{ "text": "a" }, { "text": "b" }] })),
        "/if",
        ProblemCode::WrongType,
    );
    // An instant minus an instant is a duration; compared with a duration: fine.
    assert!(
        problems(rule_if(json!({ "op": "gt", "args": [
            { "op": "sub", "args": [{ "fn": "now" }, { "about": "observed_at", "of": { "device": "d_living_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" } }] },
            { "duration": "PT1H" }
        ] })))
        .is_empty()
    );
    // A trigger id that does not exist.
    assert_problem(
        rule_if(json!({ "op": "eq", "args": [{ "trigger": "id" }, { "text": "press" }] })),
        "/if/args/1/text",
        ProblemCode::UnknownId,
    );
    // A quality compared with an option it cannot have.
    assert_problem(
        rule_if(json!({ "op": "eq", "args": [
            { "about": "quality", "of": { "device": "d_living_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" } },
            { "option": "rotten" }
        ] })),
        "/if/args/1/option",
        ProblemCode::OutOfRange,
    );
    // A trigger cannot read a variable.
    let r = rule(
        json!([{ "id": "b", "kind": "becomes_true", "expr": { "var": "x" } }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/expr/var", ProblemCode::UnknownId);
    // Arity.
    assert_problem(
        rule_if(json!({ "op": "not", "args": [{ "bool": true }, { "bool": false }] })),
        "/if/args",
        ProblemCode::Shape,
    );
}

#[test]
fn commands_are_checked_against_their_targets() {
    let cmd = |target: Value, cap: &str, command: &str, args: Value| {
        let mut s =
            json!({ "id": "c", "do": "command", "target": target, "capability": cap, "command": command });
        if !args.is_null() {
            s["args"] = args;
        }
        rule(motion(), json!([s]))
    };
    let lamp = json!({ "device": "d_hall_light", "part": "main" });
    assert_problem(
        cmd(lamp.clone(), "onoff", "explode", Value::Null),
        "/then/0/command",
        ProblemCode::UnknownCommand,
    );
    // The hall lamp has no level.
    assert_problem(
        cmd(
            json!({ "device": "d_hall_lamp", "part": "main" }),
            "level",
            "set_level",
            json!({ "level": { "number": 10, "unit": "percent" } }),
        ),
        "/then/0/target",
        ProblemCode::UnknownCommand,
    );
    assert_problem(
        cmd(lamp.clone(), "level", "set_level", Value::Null),
        "/then/0",
        ProblemCode::MissingArgument,
    );
    assert_problem(
        cmd(
            lamp.clone(),
            "level",
            "set_level",
            json!({ "transition": { "duration": "PT1S" } }),
        ),
        "/then/0/args",
        ProblemCode::MissingArgument,
    );
    assert_problem(
        cmd(
            lamp.clone(),
            "level",
            "set_level",
            json!({ "level": { "number": 150, "unit": "percent" } }),
        ),
        "/then/0/args/level/number",
        ProblemCode::OutOfRange,
    );
    assert_problem(
        cmd(
            lamp.clone(),
            "level",
            "set_level",
            json!({ "level": { "number": 50, "unit": "kelvin" } }),
        ),
        "/then/0/args/level",
        ProblemCode::WrongUnit,
    );
    assert_problem(
        cmd(
            lamp.clone(),
            "level",
            "set_level",
            json!({ "level": { "number": 50, "unit": "percent" }, "speed": { "number": 1 } }),
        ),
        "/then/0/args/speed",
        ProblemCode::UnknownId,
    );
    assert_problem(
        cmd(
            lamp.clone(),
            "level",
            "set_level",
            json!({ "level": { "number": 50, "unit": "percent" }, "transition": { "duration": "PT20M" } }),
        ),
        "/then/0/args/transition/duration",
        ProblemCode::OutOfRange,
    );
    // The lamp's own range: 2,200 to 4,000 K.
    assert_problem(
        cmd(
            lamp.clone(),
            "color_temperature",
            "set_color_temperature",
            json!({ "kelvin": { "number": 6000, "unit": "kelvin" } }),
        ),
        "/then/0/args/kelvin/number",
        ProblemCode::OutOfRange,
    );
    // An effect the strip does not have.
    assert_problem(
        cmd(
            json!({ "device": "d_tv_strip", "part": "main" }),
            "light_effect",
            "set_effect",
            json!({ "effect": { "option": "disco" } }),
        ),
        "/then/0/args/effect/option",
        ProblemCode::OutOfRange,
    );
    assert_problem(
        cmd(
            lamp.clone(),
            "level",
            "set_level",
            json!({ "level": { "text": "bright" } }),
        ),
        "/then/0/args/level",
        ProblemCode::WrongType,
    );
    let mut r = cmd(lamp, "onoff", "turn_on", Value::Null);
    r["then"][0]["timeout"] = json!("PT2M");
    assert_problem(r, "/then/0/timeout", ProblemCode::Limit);
}

#[test]
fn steps_and_limits_are_checked() {
    let r = rule(
        motion(),
        json!([{ "id": "d", "do": "delay", "for": { "duration": "P8D" } }]),
    );
    assert_problem(r, "/then/0/for/duration", ProblemCode::Limit);

    let r = rule(
        motion(),
        json!([{ "id": "d", "do": "delay", "for": { "number": 5 } }]),
    );
    assert_problem(r, "/then/0/for", ProblemCode::WrongType);

    let r = rule(
        motion(),
        json!([{ "id": "w", "do": "wait_until", "expr": { "bool": true }, "timeout": "P8D" }]),
    );
    assert_problem(r, "/then/0/timeout", ProblemCode::Limit);

    // An expression of more than 200 nodes.
    let many: Vec<Value> = (0..10)
        .map(|_| json!({ "op": "and", "args": (0..10).map(|_| json!({ "op": "not", "args": [{ "bool": true }] })).collect::<Vec<_>>() }))
        .collect();
    assert_problem(
        rule_if(json!({ "op": "or", "args": many })),
        "/if",
        ProblemCode::Limit,
    );

    // Steps nested nine deep.
    let mut steps = json!([turn_on("d_hall_light")]);
    for i in 0..9 {
        steps = json!([{ "id": format!("r{i}"), "do": "repeat", "count": { "number": 1 }, "steps": steps }]);
    }
    let p = problems(rule(motion(), steps));
    assert!(p.iter().any(|p| p.code == ProblemCode::Limit), "{p:#?}");

    // More than 100 steps in a list.
    let long: Vec<Value> = (0..101)
        .map(|i| json!({ "id": format!("s{i}"), "do": "delay", "for": { "duration": "PT1S" } }))
        .collect();
    assert_problem(rule(motion(), json!(long)), "/then", ProblemCode::Limit);

    // `set` needs a declared variable; the value must fit it.
    let r = rule(
        motion(),
        json!([{ "id": "s", "do": "set", "variable": "count", "value": { "number": 1 } }]),
    );
    assert_problem(r, "/then/0/variable", ProblemCode::UnknownId);
    let mut r = rule(
        motion(),
        json!([{ "id": "s", "do": "set", "variable": "count", "value": { "text": "one" } }]),
    );
    r["variables"] = json!([{ "name": "count", "type": "integer", "initial": { "number": 0 } }]);
    assert_problem(r, "/then/0/value", ProblemCode::WrongType);

    // A restore needs a snapshot.
    let r = rule(
        motion(),
        json!([{ "id": "back", "do": "restore", "from": "before" }]),
    );
    assert_problem(r, "/then/0/from", ProblemCode::UnknownId);
    // A temperature cannot be put back.
    let r = rule(
        motion(),
        json!([{ "id": "keep", "do": "snapshot", "targets": [{ "device": "d_living_climate", "part": "main" }], "capabilities": ["temperature_measurement"], "into": "x" }]),
    );
    assert_problem(r, "/then/0/capabilities/0", ProblemCode::WrongType);

    // Waiting for an answer needs a button that answers.
    let r = rule(
        motion(),
        json!([{ "id": "ask", "do": "notify", "to": "everyone", "message": [{ "text": "?" }], "wait": "PT1M" }]),
    );
    assert_problem(r, "/then/0/wait", ProblemCode::MissingArgument);
    let r = rule(
        motion(),
        json!([{ "id": "ask", "do": "notify", "to": "everyone", "message": [{ "text": "?" }], "answer_into": "a" }]),
    );
    assert_problem(r, "/then/0/answer_into", ProblemCode::MissingArgument);

    // The part that fired, in a rule whose triggers have no part.
    let r = rule(
        json!([{ "id": "t", "kind": "time", "at": "07:00" }]),
        json!([{ "id": "c", "do": "command", "target": { "trigger": "part" }, "capability": "onoff", "command": "turn_on" }]),
    );
    assert_problem(r, "/then/0/target", ProblemCode::UnknownId);
    // The part that fired must have the capability.
    let r = rule(
        motion(),
        json!([{ "id": "c", "do": "command", "target": { "trigger": "part" }, "capability": "onoff", "command": "turn_on" }]),
    );
    assert_problem(r, "/then/0/target", ProblemCode::UnknownCommand);
    // A trigger fact no trigger gives.
    assert_problem(
        rule_if(json!({ "fn": "person_home", "args": [{ "trigger": "person" }] })),
        "/if/args/0/trigger",
        ProblemCode::UnknownId,
    );
}

#[test]
fn trigger_problems() {
    let r = rule(
        json!([{ "id": "p", "kind": "presence", "who": "anyone", "change": "arrives", "place": "p_hall" }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/place", ProblemCode::WrongType);

    let r = rule(
        json!([{ "id": "e", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "spun" }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/event", ProblemCode::UnknownId);

    let r = rule(
        json!([{ "id": "e", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "multi_pressed", "data": { "count": { "number": 20 } } }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/data/count/number", ProblemCode::OutOfRange);

    let r = rule(
        json!([{ "id": "t", "kind": "time", "at": "07:00", "days": [] }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/days", ProblemCode::Shape);

    let r = rule(
        json!([{ "id": "w", "kind": "webhook", "webhook": "w_short" }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/webhook", ProblemCode::Shape);

    // Without the home's location, the sun is not known.
    let mut w = World::new("2026-11-07T12:00:00Z");
    w.home.location = None;
    let r = rule(
        json!([{ "id": "s", "kind": "sun", "event": "sunset" }]),
        json!([turn_on("d_hall_light")]),
    );
    let p = w.engine.check(&r, &w.home).unwrap_err();
    assert!(has(&p, "/when/0", ProblemCode::UnknownId), "{p:#?}");
    assert!(p[0].message.contains("location"));
    let p = w
        .engine
        .check(&rule_if(json!({ "fn": "sun_is_up" })), &w.home)
        .unwrap_err();
    assert!(has(&p, "/if", ProblemCode::UnknownId), "{p:#?}");
}

#[test]
fn routines_that_run_each_other_are_refused() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    let a = json!({ "format": 1, "type": "routine", "id": "a", "name": "A",
                    "steps": [{ "id": "x", "do": "delay", "for": { "duration": "PT1S" } }] });
    w.put(a);
    let b = json!({ "format": 1, "type": "routine", "id": "b", "name": "B",
                    "steps": [{ "id": "go", "do": "run_routine", "routine": "a" }] });
    w.put(b);
    let a2 = json!({ "format": 1, "type": "routine", "id": "a", "name": "A",
                     "steps": [{ "id": "go", "do": "run_routine", "routine": "b" }] });
    let p = w.refused(a2);
    assert!(has(&p, "/steps/0/routine", ProblemCode::Cycle), "{p:#?}");
    let me = json!({ "format": 1, "type": "routine", "id": "me", "name": "Me",
                     "steps": [{ "id": "go", "do": "run_routine", "routine": "me" }] });
    let p = w.refused(me);
    assert!(has(&p, "/steps/0/routine", ProblemCode::Cycle), "{p:#?}");
}

#[test]
fn routine_arguments_are_checked() {
    let w = World::new("2026-11-07T12:00:00Z").with_examples();
    let call = |args: Value| {
        rule(
            motion(),
            json!([{ "id": "go", "do": "run_routine", "routine": "good_night", "args": args }]),
        )
    };
    let p = w
        .engine
        .check(&call(json!({ "colour": { "text": "x" } })), &w.home)
        .unwrap_err();
    assert!(has(&p, "/then/0/args/colour", ProblemCode::UnknownId), "{p:#?}");
    let p = w
        .engine
        .check(&call(json!({ "lights_off_after": { "number": 3 } })), &w.home)
        .unwrap_err();
    assert!(
        has(&p, "/then/0/args/lights_off_after", ProblemCode::WrongType),
        "{p:#?}"
    );
    assert!(
        w.engine
            .check(
                &call(json!({ "lights_off_after": { "duration": "PT5S" } })),
                &w.home
            )
            .is_ok()
    );
}

#[test]
fn a_blank_left_in_a_rule_is_refused() {
    let r = rule(
        json!([{ "id": "m", "kind": "value_changes", "value": { "blank": "sensor" } }]),
        json!([turn_on("d_hall_light")]),
    );
    assert_problem(r, "/when/0/value", ProblemCode::BlankLeft);
    let r = rule(
        motion(),
        json!([{ "id": "d", "do": "delay", "for": { "blank": "how_long" } }]),
    );
    assert_problem(r, "/then/0/for", ProblemCode::BlankLeft);
}

#[test]
fn recipe_blanks_are_checked() {
    let mut r = example("motion-light.recipe.json");
    r["blanks"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "spare", "title": "Unused", "type": "number" }));
    assert_problem(r, "/blanks/3", ProblemCode::Shape);
    let mut r = example("motion-light.recipe.json");
    r["rule"]["then"][0]["target"] = json!({ "blank": "lamps" });
    assert_problem(r, "/rule/then/0/target", ProblemCode::UnknownId);
    // A duration blank cannot stand for a target.
    let mut r = example("motion-light.recipe.json");
    r["rule"]["then"][0]["target"] = json!({ "blank": "after" });
    assert_problem(r, "/rule/then/0/target", ProblemCode::WrongType);
}

#[test]
fn a_recipe_makes_a_rule() {
    let mut w = World::new("2026-11-07T20:00:00Z");
    let recipe = w.put(example("motion-light.recipe.json"));
    let answers = json!({
        "sensor": { "device": "d_hall_motion", "part": "main" },
        "lights": { "place": "p_hall", "kind": "light" }
    });
    let made = instantiate(&recipe, &answers, "hall_motion_light", "Hall motion light").unwrap();
    assert_eq!(made["recipe"], "motion_light");
    assert_eq!(made["id"], "hall_motion_light");
    assert_eq!(made["when"][0]["value"]["value"], "occupied");
    assert_eq!(made["then"][1]["for"], "PT5M", "the default is used");
    assert!(!made.to_string().contains("blank"));
    w.put(made);
    // The rule runs.
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        homesm_base::Data::Bool(false),
    );
    w.change(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        homesm_base::Data::Bool(true),
    );
    let sent = w.sent();
    assert_eq!(sent.len(), 3, "every light in the hall: {sent:?}");

    // A missing answer, and an answer that does not fit.
    let p = instantiate(
        &recipe,
        &json!({ "sensor": { "device": "d_hall_motion", "part": "main" } }),
        "x",
        "X",
    )
    .unwrap_err();
    assert!(has(&p, "/answers/lights", ProblemCode::MissingArgument), "{p:#?}");
    let p = instantiate(
        &recipe,
        &json!({ "sensor": { "device": "d_hall_motion", "part": "main" }, "lights": { "place": "p_hall", "kind": "light" }, "after": "soon" }),
        "x",
        "X",
    )
    .unwrap_err();
    assert!(has(&p, "/answers/after", ProblemCode::Shape), "{p:#?}");
    let p = instantiate(&recipe, &answers, "Bad", "").unwrap_err();
    assert!(has(&p, "/id", ProblemCode::Shape) && has(&p, "/name", ProblemCode::Shape));
}

#[test]
fn documents_have_limits() {
    let w = World::new("2026-11-07T12:00:00Z");
    let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
    r["description"] = json!("x".repeat(70_000));
    let p = w.engine.check(&r, &w.home).unwrap_err();
    assert_eq!(p[0].code, ProblemCode::Limit);
    assert_eq!(p[0].at, "");

    let home = FakeHome::new();
    let mut e = Engine::new(Limits {
        documents: 2,
        ..Limits::default()
    });
    for i in 0..2 {
        let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
        r["id"] = json!(format!("r{i}"));
        e.put(r, &home, 0).unwrap();
    }
    let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
    r["id"] = json!("r3");
    let p = e.put(r, &home, 0).unwrap_err();
    assert_eq!(p[0].code, ProblemCode::Limit);
    // Replacing one is not a new one.
    let mut r = rule(motion(), json!([turn_on("d_hall_light")]));
    r["id"] = json!("r0");
    assert!(e.put(r, &home, 0).is_ok());
}

#[test]
fn problems_serialise_as_the_api_says() {
    let p = problems(rule_if(
        json!({ "op": "eq", "args": [temp(), { "text": "warm" }] }),
    ));
    let v = serde_json::to_value(&p[0]).unwrap();
    assert_eq!(v["code"], "wrong_type");
    assert_eq!(v["at"], "/if");
    assert!(v["message"].is_string());
}

#[test]
fn a_stored_document_that_no_longer_checks_is_kept_broken() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    w.home.devices.remove("d_hall_motion");
    w.engine
        .load(example("hall-light-at-night.rule.json"), &w.home, w.now);
    let st = w.engine.state(DocKind::Rule, "hall_light_at_night").unwrap();
    assert!(st.broken);
    assert!(st.problems.iter().any(|p| p.at == "/when/0/value/device"));
    assert!(
        w.engine
            .run_now(
                &w.home,
                w.now,
                DocKind::Rule,
                "hall_light_at_night",
                None,
                false,
                homesm_base::Cause::system()
            )
            .is_err()
    );
    // The device comes back: it works again.
    w.home = FakeHome::new();
    w.engine.recheck_all(&w.home, w.now);
    assert!(
        !w.engine
            .state(DocKind::Rule, "hall_light_at_night")
            .unwrap()
            .broken
    );
    // A newer format is kept as it is, unread.
    let mut newer = example("leak-alert.rule.json");
    newer["format"] = json!(2);
    w.engine.load(newer.clone(), &w.home, w.now);
    assert!(w.engine.get(DocKind::Rule, "leak_alert").is_none());
    assert_eq!(w.engine.unreadable(DocKind::Rule, "leak_alert"), Some(&newer));
    assert!(w.engine.state(DocKind::Rule, "leak_alert").unwrap().broken);
}

#[test]
fn a_routine_in_use_is_not_removed() {
    let mut w = World::new("2026-11-07T12:00:00Z").with_examples();
    w.put(example("bedside-button.rule.json"));
    let users = w.engine.remove(DocKind::Routine, "good_night").unwrap_err();
    assert_eq!(users, vec!["rules/bedside_button".to_owned()]);
    w.engine.remove(DocKind::Rule, "bedside_button").unwrap();
    w.engine.remove(DocKind::Routine, "good_night").unwrap();
    assert!(w.engine.get(DocKind::Routine, "good_night").is_none());
}

#[test]
fn removing_a_device_breaks_a_rule_and_stops_its_runs() {
    let mut w = World::new("2026-11-07T20:00:00Z");
    w.put(example("hall-light-at-night.rule.json"));
    w.preset(
        "d_hall_motion",
        "main",
        "illuminance_measurement",
        "illuminance",
        homesm_base::Data::Number(5.0),
    );
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        homesm_base::Data::Bool(false),
    );
    w.change(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        homesm_base::Data::Bool(true),
    );
    w.confirm_all();
    assert_eq!(
        w.engine
            .state(DocKind::Rule, "hall_light_at_night")
            .unwrap()
            .running,
        1
    );
    w.home.devices.remove("d_hall_motion");
    w.engine.recheck_all(&w.home, w.now);
    let st = w.engine.state(DocKind::Rule, "hall_light_at_night").unwrap();
    assert!(st.broken);
    assert_eq!(st.running, 0);
    assert_eq!(w.last_trace("hall_light_at_night").result, "error");
}
