//! A wait's own steps for when its limit runs out (`timed_out`): they run
//! then, and the run goes on after the wait or stops, as `on_timeout` says;
//! a wait that ends in time skips them. They are checked as other steps are,
//! and a run in them survives a restart of the core.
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

/// "Wait until the front door is closed, at most 10 minutes", with its steps for when it is not.
fn wait_door(timed_out: Value, on_timeout: Option<&str>) -> Value {
    let mut s = json!({ "id": "door", "do": "wait_until", "timeout": "PT10M", "timed_out": timed_out,
        "expr": { "op": "eq", "args": [{ "value": { "device": "d_front_door", "part": "main", "capability": "contact", "value": "open" } }, { "bool": false }] } });
    if let Some(o) = on_timeout {
        s["on_timeout"] = json!(o);
    }
    s
}

fn sent_names(w: &mut World) -> Vec<String> {
    w.confirm_all().iter().map(short).collect()
}

fn open_door(w: &mut World) {
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
}

#[test]
fn the_steps_run_when_the_limit_runs_out_then_the_run_goes_on() {
    let mut w = World::new(NIGHT);
    open_door(&mut w);
    w.put(rule(
        "late",
        json!([wait_door(json!([on("d_hall_lamp")]), None), on("d_kitchen_light")]),
    ));
    press(&mut w);
    w.advance(9 * MINUTE);
    assert!(w.sent().is_empty());
    w.advance(MINUTE + SECOND);
    assert_eq!(
        sent_names(&mut w),
        vec!["d_hall_lamp.onoff.turn_on", "d_kitchen_light.onoff.turn_on"]
    );
    let t = w.last_trace("late");
    assert_eq!(t.result, "finished");
    let ids: Vec<(&str, Option<&str>)> = t
        .steps
        .iter()
        .map(|s| (s.id.as_str(), s.result.as_deref()))
        .collect();
    assert_eq!(ids[0], ("door", Some("timed_out")));
    assert_eq!(ids[1].0, "on_d_hall_lamp");
    assert_eq!(ids[2].0, "on_d_kitchen_light");
}

#[test]
fn with_stop_the_steps_run_and_then_the_run_stops() {
    let mut w = World::new(NIGHT);
    open_door(&mut w);
    w.put(rule(
        "late_stop",
        json!([
            wait_door(json!([on("d_hall_lamp")]), Some("stop")),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    w.advance(10 * MINUTE + SECOND);
    assert_eq!(sent_names(&mut w), vec!["d_hall_lamp.onoff.turn_on"]);
    w.advance(MINUTE);
    assert!(w.sent().is_empty());
    let t = w.last_trace("late_stop");
    assert_eq!(t.result, "stopped");
    assert!(t.steps.iter().all(|s| s.id != "on_d_kitchen_light"));
}

#[test]
fn a_wait_that_ends_in_time_skips_them() {
    let mut w = World::new(NIGHT);
    open_door(&mut w);
    w.put(rule(
        "in_time",
        json!([wait_door(json!([on("d_hall_lamp")]), None), on("d_kitchen_light")]),
    ));
    press(&mut w);
    w.advance(3 * MINUTE);
    w.change("d_front_door", "main", "contact", "open", Data::Bool(false));
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    w.advance(10 * MINUTE);
    assert!(w.sent().is_empty());
    let t = w.last_trace("in_time");
    assert_eq!(t.steps[0].result.as_deref(), Some("held"));
}

#[test]
fn a_wait_for_an_event_has_them_too() {
    let mut w = World::new(NIGHT);
    let wait = json!({ "id": "again", "do": "wait_for", "timeout": "PT5M",
        "trigger": { "id": "second", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" },
        "timed_out": [on("d_hall_lamp")] });
    w.put(rule("press_twice", json!([wait, on("d_kitchen_light")])));
    press(&mut w);
    w.advance(5 * MINUTE + SECOND);
    assert_eq!(
        sent_names(&mut w),
        vec!["d_hall_lamp.onoff.turn_on", "d_kitchen_light.onoff.turn_on"]
    );
}

#[test]
fn they_are_checked_as_other_steps() {
    let mut w = World::new(NIGHT);
    let bad = json!([{ "id": "door", "do": "delay", "for": { "duration": "PT1M" } }, { "id": "x", "do": "command", "target": { "device": "d_nowhere", "part": "main" }, "capability": "onoff", "command": "turn_on" }]);
    let problems = w.refused(rule("bad_late", json!([wait_door(bad, None)])));
    assert!(
        problems
            .iter()
            .any(|p| p.code == ProblemCode::UnknownId && p.at == "/then/0/timed_out/1/target/device"),
        "{problems:#?}"
    );
    assert!(
        problems.iter().any(|p| p.at == "/then/0/timed_out/0/id"),
        "{problems:#?}"
    );
}

#[test]
fn a_run_in_them_goes_on_after_a_restart() {
    let mut w = World::new(NIGHT);
    open_door(&mut w);
    let doc = rule(
        "late_restart",
        json!([
            wait_door(
                json!([{ "id": "pause", "do": "delay", "for": { "duration": "PT5M" } }, on("d_hall_lamp")]),
                Some("stop")
            ),
            on("d_kitchen_light")
        ]),
    );
    w.put(doc.clone());
    press(&mut w);
    w.advance(12 * MINUTE);
    assert!(w.sent().is_empty());
    let saved = w.engine.save_runs();

    let mut after = World::new(NIGHT);
    after.now = w.now + MINUTE;
    after.home = w.home.clone();
    after.engine.load(doc, &after.home, after.now);
    after.engine.recheck_all(&after.home, after.now);
    assert_eq!(after.engine.restore_runs(&saved, &after.home, after.now), 1);
    after.advance(2 * MINUTE);
    assert_eq!(sent_names(&mut after), vec!["d_hall_lamp.onoff.turn_on"]);
    let t = after.last_trace("late_restart");
    assert_eq!(t.result, "stopped");
}
