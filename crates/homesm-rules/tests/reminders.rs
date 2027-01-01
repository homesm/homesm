//! A repeat's time limit for all its passes together, and a wait's
//! reminder: steps that run beside the wait once it has waited a while,
//! while it keeps waiting.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::{MINUTE, SECOND};
use homesm_rules::ProblemCode;
use serde_json::{Value, json};

const NIGHT: &str = "2026-11-07T20:00:00Z";

fn rule(id: &str, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true,
            "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
            "then": then })
}

fn press(w: &mut World) {
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
}

fn on(d: &str) -> Value {
    json!({ "id": format!("on_{d}"), "do": "command", "target": { "device": d, "part": "main" }, "capability": "onoff", "command": "turn_on" })
}

fn sent_names(w: &mut World) -> Vec<String> {
    w.confirm_all().iter().map(short).collect()
}

/// Every 5 minutes, at most 12 minutes in all.
fn every_five(on_timeout: Option<&str>) -> Value {
    let mut s = json!({ "id": "loop", "do": "repeat", "until": { "bool": false }, "max": 100, "timeout": "PT12M",
        "steps": [{ "id": "pause", "do": "delay", "for": { "duration": "PT5M" } }] });
    if let Some(o) = on_timeout {
        s["on_timeout"] = json!(o);
    }
    s
}

/// "Wait until the front door is closed, at most 30 minutes; after 10, also turn on the hall lamp."
fn door_with_reminder(after: &str) -> Value {
    json!({ "id": "door", "do": "wait_until", "timeout": "PT30M",
        "expr": { "op": "eq", "args": [{ "value": { "device": "d_front_door", "part": "main", "capability": "contact", "value": "open" } }, { "bool": false }] },
        "reminder": { "after": after, "steps": [on("d_hall_lamp")] } })
}

#[test]
fn a_repeat_stops_at_its_time_limit_and_the_run_goes_on() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "loop_limit",
        json!([every_five(None), on("d_kitchen_light")]),
    ));
    press(&mut w);
    w.advance(14 * MINUTE);
    assert!(w.sent().is_empty());
    w.advance(MINUTE + SECOND);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    let t = w.last_trace("loop_limit");
    let s = t.steps.iter().find(|s| s.id == "loop").unwrap();
    assert_eq!(s.result.as_deref(), Some("timed_out"));
    assert_eq!(
        s.note.as_deref(),
        Some("ran 3 times, and stopped at its time limit")
    );
    assert_eq!(t.result, "finished");
}

#[test]
fn a_repeat_that_stops_the_rule_at_its_time_limit() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "loop_stop",
        json!([every_five(Some("stop")), on("d_kitchen_light")]),
    ));
    press(&mut w);
    w.advance(20 * MINUTE);
    assert!(w.sent().is_empty());
    assert_eq!(w.last_trace("loop_stop").result, "stopped");
}

#[test]
fn a_reminder_runs_beside_the_wait_which_keeps_waiting() {
    let mut w = World::new(NIGHT);
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    w.put(rule(
        "remind",
        json!([door_with_reminder("PT10M"), on("d_kitchen_light")]),
    ));
    press(&mut w);
    w.advance(9 * MINUTE);
    assert!(w.sent().is_empty());
    w.advance(MINUTE + SECOND);
    assert_eq!(sent_names(&mut w), vec!["d_hall_lamp.onoff.turn_on"]);
    w.advance(5 * MINUTE);
    assert!(w.sent().is_empty());
    w.change("d_front_door", "main", "contact", "open", Data::Bool(false));
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    let t = w.last_trace("remind");
    assert_eq!(t.result, "finished");
    let door = t.steps.iter().find(|s| s.id == "door").unwrap();
    assert_eq!(door.result.as_deref(), Some("held"));
    assert_eq!(door.note.as_deref(), Some("reminded"));
}

#[test]
fn a_wait_that_ends_first_has_no_reminder() {
    let mut w = World::new(NIGHT);
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    w.put(rule(
        "no_remind",
        json!([door_with_reminder("PT10M"), on("d_kitchen_light")]),
    ));
    press(&mut w);
    w.advance(3 * MINUTE);
    w.change("d_front_door", "main", "contact", "open", Data::Bool(false));
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    w.advance(20 * MINUTE);
    assert!(w.sent().is_empty());
}

#[test]
fn a_reminder_after_the_limit_is_a_problem() {
    let mut w = World::new(NIGHT);
    let problems = w.refused(rule("late_reminder", json!([door_with_reminder("PT45M")])));
    assert!(
        problems
            .iter()
            .any(|p| p.code == ProblemCode::Limit && p.at == "/then/0/reminder/after"),
        "{problems:#?}"
    );
}

#[test]
fn a_reminder_still_comes_after_a_restart() {
    let mut w = World::new(NIGHT);
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    let doc = rule(
        "remind_restart",
        json!([door_with_reminder("PT10M"), on("d_kitchen_light")]),
    );
    w.put(doc.clone());
    press(&mut w);
    w.advance(4 * MINUTE);
    let saved = w.engine.save_runs();

    let mut after = World::new(NIGHT);
    after.now = w.now + MINUTE;
    after.home = w.home.clone();
    after.engine.load(doc, &after.home, after.now);
    after.engine.recheck_all(&after.home, after.now);
    assert_eq!(after.engine.restore_runs(&saved, &after.home, after.now), 1);
    after.advance(4 * MINUTE);
    assert!(after.sent().is_empty());
    after.advance(MINUTE + SECOND);
    assert_eq!(sent_names(&mut after), vec!["d_hall_lamp.onoff.turn_on"]);
}
