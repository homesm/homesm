//! A rule started as one of its triggers would have (`Engine::fire_told`),
//! for the past of a demo's home: its trace names the trigger and its facts,
//! its condition holds as always, and what cannot start says why. While the
//! engine is held, nothing else starts a rule.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::MINUTE;
use homesm_rules::{DocKind, NotStarted};
use serde_json::{Map, Value, json};

const NIGHT: &str = "2026-11-07T20:00:00Z";

fn tell(w: &mut World, rule: &str, trigger: &str, facts: Value) -> Result<String, NotStarted> {
    let facts: Map<String, Value> = facts.as_object().cloned().unwrap();
    let r = w.engine.fire_told(&w.home, w.now, rule, trigger, &facts);
    w.collect();
    r
}

fn left_out(r: Result<String, NotStarted>) -> String {
    match r {
        Err(NotStarted::LeftOut(e)) => e,
        r => panic!("{r:?}"),
    }
}

fn wrong(r: Result<String, NotStarted>) -> String {
    match r {
        Err(NotStarted::Wrong(e)) => e,
        r => panic!("{r:?}"),
    }
}

fn lamp(more: Value) -> Value {
    let mut r = json!({ "format": 1, "type": "rule", "id": "lamp", "name": "lamp", "enabled": true,
        "when": [
            { "id": "press", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" },
            { "id": "home", "kind": "presence", "who": "anyone", "change": "arrives", "place": "p_home" }],
        "then": [
            { "id": "on", "do": "command", "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" },
            { "id": "wait", "do": "delay", "for": { "duration": "PT10M" } },
            { "id": "off", "do": "command", "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": "turn_off" }] });
    for (k, v) in more.as_object().unwrap() {
        r[k] = v.clone();
    }
    r
}

#[test]
fn a_told_run_is_its_triggers_and_goes_on_with_the_clock() {
    let mut w = World::new(NIGHT);
    w.put(lamp(json!({})));
    let run = tell(&mut w, "lamp", "press", json!({})).unwrap();
    assert_eq!(w.confirm_all().len(), 1);
    let t = w.last_trace("lamp");
    assert_eq!((t.run.as_str(), t.result.as_str()), (run.as_str(), "running"));
    assert_eq!(t.trigger.id.as_deref(), Some("press"));
    assert_eq!(t.trigger.facts["event"], "pressed");
    assert_eq!(t.trigger.facts["device"], "d_bedside_button");
    assert!(t.trigger.facts.get("by").is_none(), "nobody ran it by hand");
    w.advance(10 * MINUTE);
    assert_eq!(w.confirm_all().len(), 1);
    assert_eq!(w.last_trace("lamp").result, "finished");

    // Facts that are told: who came home.
    tell(&mut w, "lamp", "home", json!({ "person": "u_amy" })).unwrap();
    let t = w.last_trace("lamp");
    assert_eq!(t.trigger.id.as_deref(), Some("home"));
    assert_eq!(t.trigger.facts["person"], "u_amy");
}

#[test]
fn a_told_run_that_does_not_start_says_why() {
    let mut w = World::new(NIGHT);
    w.put(lamp(
        json!({ "if": { "op": "eq", "args": [{ "bool": true }, { "bool": false }] } }),
    ));
    assert!(left_out(tell(&mut w, "lamp", "press", json!({}))).starts_with("the condition did not hold"));
    w.put(lamp(json!({ "cooldown": "PT1H" })));
    tell(&mut w, "lamp", "press", json!({})).unwrap();
    w.confirm_all();
    w.advance(20 * MINUTE);
    w.confirm_all();
    let e = left_out(tell(&mut w, "lamp", "press", json!({})));
    assert!(e.contains("at most once every"), "{e}");

    assert_eq!(
        wrong(tell(&mut w, "none", "press", json!({}))),
        "there is no rule none"
    );
    assert_eq!(
        wrong(tell(&mut w, "lamp", "bell", json!({}))),
        "lamp has no trigger \"bell\": it has press, home"
    );
    assert!(wrong(tell(&mut w, "lamp", "press", json!({ "colour": "red" }))).contains("has no colour"));
    w.put(lamp(json!({ "enabled": false })));
    assert_eq!(
        wrong(tell(&mut w, "lamp", "press", json!({}))),
        "lamp is switched off"
    );
}

#[test]
fn while_held_only_what_is_told_starts() {
    let mut w = World::new(NIGHT);
    w.put(lamp(json!({})));
    w.engine.set_held(true);
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    w.presence("u_amy", true);
    w.change("d_hall_lamp", "main", "onoff", "on", Data::Bool(false));
    assert!(w.sent().is_empty());
    assert!(w.traces(DocKind::Rule, "lamp").is_empty(), "and leaves no trace");
    tell(&mut w, "lamp", "press", json!({})).unwrap();
    assert_eq!(
        w.engine.busy(),
        ["rules/lamp, step on"],
        "it waits for its command's outcome"
    );
    assert_eq!(w.confirm_all().len(), 1);
    assert!(w.engine.busy().is_empty());
    assert_eq!(w.engine.runs_wake(), Some(w.now + 10 * MINUTE));
    w.engine.set_held(false);
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(w.traces(DocKind::Rule, "lamp").len(), 2);
}
