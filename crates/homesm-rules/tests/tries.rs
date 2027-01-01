//! Trying a rule: a dry run from one of its steps, which goes on after the
//! steps it is in, and with values it reads as if devices reported them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::{Cause, CauseBy, Data};
use homesm_rules::{DocKind, Pretend};
use serde_json::{Value, json};

const NIGHT: &str = "2026-11-07T20:00:00Z";

fn rule(id: &str, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true,
            "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
            "then": then })
}

fn on(id: &str, d: &str) -> Value {
    json!({ "id": id, "do": "command", "target": { "device": d, "part": "main" }, "capability": "onoff", "command": "turn_on" })
}

/// If the front door is open, the hall lamp; otherwise the kitchen light; then the bedside lamp.
fn door_rule() -> Value {
    rule(
        "door_check",
        json!([
            { "id": "check", "do": "if",
              "branches": [{ "when": { "op": "eq", "args": [{ "value": { "device": "d_front_door", "part": "main", "capability": "contact", "value": "open" } }, { "bool": true }] },
                             "then": [on("hall", "d_hall_lamp")] }],
              "else": [on("kitchen", "d_kitchen_light")] },
            on("bedside", "d_bedside_lamp")
        ]),
    )
}

fn try_it(
    w: &mut World,
    id: &str,
    dry: bool,
    from: Option<&str>,
    pretend: &[Pretend],
) -> Result<String, String> {
    let r = w.engine.try_run(
        &w.home,
        w.now,
        DocKind::Rule,
        id,
        None,
        dry,
        Cause::new(CauseBy::Person, "u_amy"),
        from,
        pretend,
        &[],
    );
    w.collect();
    r
}

fn ran(w: &World, id: &str) -> Vec<String> {
    w.last_trace(id).steps.iter().map(|s| s.id.clone()).collect()
}

#[test]
fn a_try_from_a_step_inside_goes_on_after_what_holds_it() {
    let mut w = World::new(NIGHT);
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(false));
    w.put(rule(
        "steps",
        json!([on("first", "d_hall_lamp"), { "id": "check", "do": "if", "branches": [{ "when": { "bool": false }, "then": [on("second", "d_bedside_lamp"), on("c", "d_kitchen_light")] }] }, on("last", "d_living_ceiling")]),
    ));
    try_it(&mut w, "steps", true, Some("c"), &[]).unwrap();
    assert!(w.sent().is_empty());
    assert_eq!(ran(&w, "steps"), vec!["c", "last"]);
    assert_eq!(w.last_trace("steps").result, "finished");
}

#[test]
fn a_pretended_value_takes_the_other_way() {
    let mut w = World::new(NIGHT);
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(false));
    w.put(door_rule());
    try_it(&mut w, "door_check", true, None, &[]).unwrap();
    assert_eq!(ran(&w, "door_check"), vec!["check", "kitchen", "bedside"]);
    let open = Pretend {
        device: "d_front_door".into(),
        part: "main".into(),
        capability: "contact".into(),
        value: "open".into(),
        data: Data::Bool(true),
    };
    try_it(&mut w, "door_check", true, None, &[open]).unwrap();
    assert_eq!(ran(&w, "door_check"), vec!["check", "hall", "bedside"]);
    assert!(w.sent().is_empty());
}

#[test]
fn pretended_values_are_only_for_a_dry_run_and_a_step_must_exist() {
    let mut w = World::new(NIGHT);
    w.put(door_rule());
    let open = Pretend {
        device: "d_front_door".into(),
        part: "main".into(),
        capability: "contact".into(),
        value: "open".into(),
        data: Data::Bool(true),
    };
    assert!(try_it(&mut w, "door_check", false, None, &[open]).is_err());
    assert!(try_it(&mut w, "door_check", true, Some("nowhere"), &[]).is_err());
    assert!(w.sent().is_empty());
}
