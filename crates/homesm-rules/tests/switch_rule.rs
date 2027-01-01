//! A step that turns another rule on or off.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_rules::{DocKind, Output, ProblemCode};
use serde_json::{Value, json};

const DAY: &str = "2026-11-10T09:00:00Z";

fn wake_up(enabled: bool) -> Value {
    json!({ "format": 1, "type": "rule", "id": "wake_up", "name": "Wake up", "enabled": enabled,
        "when": [{ "id": "t", "kind": "time", "at": "07:00" }],
        "then": [{ "id": "on", "do": "command", "target": { "device": "d_bedside_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" }] })
}

fn holiday(on: bool) -> Value {
    json!({ "format": 1, "type": "rule", "id": "holiday", "name": "Holiday", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "sw", "do": "switch_rule", "rule": "wake_up", "on": on }] })
}

fn press(w: &mut World) {
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
}

fn switched(w: &World) -> Vec<(String, bool)> {
    w.log
        .iter()
        .filter_map(|o| match o {
            Output::SwitchRule { rule, on, .. } => Some((rule.clone(), *on)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_rule_turns_another_off_and_on() {
    let mut w = World::new(DAY);
    w.put(wake_up(true));
    w.put(holiday(false));
    press(&mut w);
    assert_eq!(switched(&w), [("wake_up".to_owned(), false)]);
    assert_eq!(w.last_trace("holiday").steps[0].result.as_deref(), Some("done"));
    // The core stores it switched; then the step finds nothing to do.
    w.put(wake_up(false));
    press(&mut w);
    assert_eq!(switched(&w).len(), 1);
    assert_eq!(
        w.last_trace("holiday").steps[0].result.as_deref(),
        Some("unchanged")
    );
    w.put(holiday(true));
    press(&mut w);
    assert_eq!(switched(&w)[1], ("wake_up".to_owned(), true));
}

#[test]
fn it_names_a_rule_that_exists_and_is_not_itself() {
    let mut w = World::new(DAY);
    let p = w.refused(holiday(false));
    assert!(has(&p, "/then/0/rule", ProblemCode::UnknownId), "{p:?}");
    let mut me = holiday(false);
    me["then"][0]["rule"] = json!("holiday");
    let p = w.refused(me);
    assert!(has(&p, "/then/0/rule", ProblemCode::Shape), "{p:?}");
    // A rule another one switches is not removed from under it.
    w.put(wake_up(true));
    w.put(holiday(false));
    assert!(w.engine.remove(DocKind::Rule, "wake_up").is_err());
}
