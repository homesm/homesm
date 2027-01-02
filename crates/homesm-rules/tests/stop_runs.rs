//! Stopping runs in progress: by hand, and with the step `stop_runs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::{Cause, CauseBy};
use homesm_rules::{DocKind, ProblemCode};
use serde_json::{Value, json};

const DAY: &str = "2026-11-10T18:00:00Z";

/// A light show of ten minutes on a press, several at once.
fn show() -> Value {
    json!({ "format": 1, "type": "rule", "id": "show", "name": "Light show", "enabled": true,
        "mode": { "kind": "parallel", "max": 5 },
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "wait", "do": "delay", "for": { "duration": "PT10M" } }] })
}

/// Stops the show's runs on a double press, and its own other runs.
fn enough(target: Value) -> Value {
    let mut step = json!({ "id": "halt", "do": "stop_runs" });
    for (k, v) in target.as_object().unwrap() {
        step[k] = v.clone();
    }
    json!({ "format": 1, "type": "rule", "id": "enough", "name": "Enough", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "multi_pressed" }],
        "then": [step] })
}

fn press(w: &mut World) {
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
}

fn running(w: &World, id: &str) -> u32 {
    w.engine
        .state(DocKind::Rule, id)
        .map(|s| s.running)
        .unwrap_or_default()
}

#[test]
fn a_person_stops_one_run_or_all_of_them() {
    let mut w = World::new(DAY);
    w.put(show());
    press(&mut w);
    press(&mut w);
    press(&mut w);
    assert_eq!(running(&w, "show"), 3);
    let amy = Cause::new(CauseBy::Person, "u_amy");
    let first = w.engine.traces(DocKind::Rule, "show").last().unwrap().run.clone();
    let n = w
        .engine
        .stop(&w.home, w.now, DocKind::Rule, "show", Some(&first), &amy, None);
    assert_eq!(n, 1);
    assert_eq!(running(&w, "show"), 2);
    let t = w.engine.traces(DocKind::Rule, "show");
    let stopped = t.iter().find(|x| x.run == first).unwrap();
    assert_eq!(stopped.result, "stopped");
    assert_eq!(stopped.stopped_by, Some(json!({ "by": "person", "id": "u_amy" })));
    // All the others.
    let n = w
        .engine
        .stop(&w.home, w.now, DocKind::Rule, "show", None, &amy, None);
    assert_eq!(n, 2);
    assert_eq!(running(&w, "show"), 0);
    assert!(
        w.engine
            .traces(DocKind::Rule, "show")
            .iter()
            .all(|x| x.result == "stopped")
    );
    // Nothing left to stop.
    assert_eq!(
        w.engine
            .stop(&w.home, w.now, DocKind::Rule, "show", None, &amy, None),
        0
    );
}

#[test]
fn a_rule_stops_another_rules_runs() {
    let mut w = World::new(DAY);
    w.put(show());
    w.put(enough(json!({ "rule": "show" })));
    w.event("d_bedside_button", "main", "button", "multi_pressed", &[]);
    assert_eq!(
        w.last_trace("enough").steps[0].result.as_deref(),
        Some("none_running")
    );
    press(&mut w);
    press(&mut w);
    assert_eq!(running(&w, "show"), 2);
    w.event("d_bedside_button", "main", "button", "multi_pressed", &[]);
    let t = w.last_trace("enough");
    assert_eq!(t.steps[0].result.as_deref(), Some("stopped"));
    assert_eq!(t.steps[0].note.as_deref(), Some("2 run(s) of rule show"));
    assert_eq!(t.result, "finished");
    assert_eq!(running(&w, "show"), 0);
    let show = w.engine.traces(DocKind::Rule, "show");
    assert!(
        show.iter()
            .all(|x| x.result == "stopped" && x.stopped_by == Some(json!({ "by": "rule", "id": "enough" })))
    );
    // The show still runs on the next press: it is not turned off.
    press(&mut w);
    assert_eq!(running(&w, "show"), 1);
    w.advance(11 * 60_000);
    assert_eq!(w.last_trace("show").result, "finished");
}

#[test]
fn naming_itself_it_stops_its_other_runs() {
    let mut w = World::new(DAY);
    let mut me = show();
    me["then"] = json!([
        { "id": "halt", "do": "stop_runs", "rule": "show" },
        { "id": "wait", "do": "delay", "for": { "duration": "PT10M" } }
    ]);
    w.put(me);
    press(&mut w);
    assert_eq!(running(&w, "show"), 1);
    press(&mut w);
    // The new run stopped the first and goes on.
    assert_eq!(running(&w, "show"), 1);
    let t = w.engine.traces(DocKind::Rule, "show");
    assert_eq!(t.iter().filter(|x| x.result == "stopped").count(), 1);
    assert_eq!(w.last_trace("show").result, "running");
}

#[test]
fn a_dry_run_stops_nothing() {
    let mut w = World::new(DAY);
    w.put(show());
    w.put(enough(json!({ "rule": "show" })));
    press(&mut w);
    let amy = Cause::new(CauseBy::Person, "u_amy");
    w.engine
        .run_now(&w.home, w.now, DocKind::Rule, "enough", None, true, amy)
        .unwrap();
    w.collect();
    assert_eq!(w.last_trace("enough").steps[0].result.as_deref(), Some("dry"));
    assert_eq!(running(&w, "show"), 1);
}

#[test]
fn it_names_a_rule_or_routine_that_exists() {
    let mut w = World::new(DAY);
    let p = w.refused(enough(json!({ "rule": "nothing_here" })));
    assert!(
        p.iter()
            .any(|x| x.code == ProblemCode::UnknownId && x.at.ends_with("/rule")),
        "{p:?}"
    );
    let p = w.refused(enough(json!({ "rule": "a", "routine": "b" })));
    assert!(!p.is_empty());
    let p = w.refused(enough(json!({})));
    assert!(!p.is_empty());
}
