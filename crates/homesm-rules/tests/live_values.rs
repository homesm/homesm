//! A radar's positions are live only, never kept: a rule that names one,
//! as its trigger, in its condition or in a count, is refused. The
//! sensor's own field of view is a value like any other.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_rules::ProblemCode;
use serde_json::{Value, json};

fn world() -> World {
    let mut w = World::new("2026-11-10T11:30:00Z");
    w.home.add(
        "d_radar",
        "Living room radar",
        "motion_sensor",
        "p_hall",
        vec![
            cap("occupancy", &["occupied"]),
            cap(
                "target_position",
                &["present", "x", "y", "speed", "field", "range"],
            ),
        ],
    );
    w
}

fn of(value: &str) -> Value {
    json!({ "device": "d_radar", "part": "main", "capability": "target_position", "value": value })
}

fn rule(when: Value, cond: Option<Value>) -> Value {
    let mut r = json!({ "format": 1, "type": "rule", "id": "r", "name": "R", "enabled": true, "when": when,
        "then": [{ "id": "on", "do": "command", "target": { "device": "d_hall_light", "part": "main" }, "capability": "onoff", "command": "turn_on" }] });
    if let Some(c) = cond {
        r["if"] = c;
    }
    r
}

fn occupied() -> Value {
    json!([{ "id": "m", "kind": "value_changes",
             "value": { "device": "d_radar", "part": "main", "capability": "occupancy", "value": "occupied" },
             "to": { "bool": true } }])
}

#[test]
fn a_rule_cannot_use_a_position() {
    let mut w = world();
    let p = w.refused(rule(
        json!([{ "id": "x", "kind": "value_changes", "value": of("x") }]),
        None,
    ));
    assert!(has(&p, "/when/0/value/value", ProblemCode::WrongType), "{p:?}");

    let near = json!({ "op": "lt", "args": [{ "value": of("y") }, { "number": 1.5, "unit": "metre" }] });
    let p = w.refused(rule(occupied(), Some(near)));
    assert!(
        p.iter()
            .any(|x| x.code == ProblemCode::WrongType && x.message.contains("live")),
        "{p:?}"
    );

    let count = json!({ "op": "gt", "args": [
        { "count": { "place": "p_home", "kind": "motion_sensor" }, "capability": "target_position", "value": "present" },
        { "number": 0, "unit": "count" }] });
    let p = w.refused(rule(occupied(), Some(count)));
    assert!(
        p.iter()
            .any(|x| x.code == ProblemCode::WrongType && x.message.contains("live")),
        "{p:?}"
    );

    // The sensor's field of view is no position: a rule may read it.
    let wide = json!({ "op": "gt", "args": [{ "value": of("field") }, { "number": 90, "unit": "degree" }] });
    w.put(rule(occupied(), Some(wide)));
}
