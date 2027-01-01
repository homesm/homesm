//! Trying a rule with a step's outcome pretended: a command fails, a wait
//! runs out of time or waits long enough to remind, a notification is
//! answered. Nothing is sent and nothing really fails.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::{Cause, CauseBy, Data};
use homesm_rules::{DocKind, PretendStep, StepPretend};
use serde_json::{Value, json};

const NIGHT: &str = "2026-11-07T20:00:00Z";

fn rule(id: &str, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true,
            "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
            "then": then })
}

fn on(d: &str) -> Value {
    json!({ "id": format!("on_{d}"), "do": "command", "target": { "device": d, "part": "main" }, "capability": "onoff", "command": "turn_on" })
}

fn pretend(step: &str, outcome: StepPretend) -> PretendStep {
    PretendStep {
        step: step.into(),
        outcome,
    }
}

fn try_it(w: &mut World, id: &str, dry: bool, steps: &[PretendStep]) -> Result<String, String> {
    let r = w.engine.try_run(
        &w.home,
        w.now,
        DocKind::Rule,
        id,
        None,
        dry,
        Cause::new(CauseBy::Person, "u_amy"),
        None,
        &[],
        steps,
    );
    w.collect();
    r
}

fn ran(w: &World, id: &str) -> Vec<(String, String)> {
    w.last_trace(id)
        .steps
        .iter()
        .map(|s| (s.id.clone(), s.result.clone().unwrap_or_default()))
        .collect()
}

fn ids(w: &World, id: &str) -> Vec<String> {
    ran(w, id).into_iter().map(|(s, _)| s).collect()
}

/// "Wait until the front door is closed, at most 10 minutes".
fn wait_door() -> Value {
    json!({ "id": "door", "do": "wait_until", "timeout": "PT10M",
        "expr": { "op": "eq", "args": [{ "value": { "device": "d_front_door", "part": "main", "capability": "contact", "value": "open" } }, { "bool": false }] } })
}

#[test]
fn a_pretended_failure_takes_the_failed_steps_then_goes_on() {
    let mut w = World::new(NIGHT);
    let mut lamp = on("d_hall_lamp");
    lamp["retry"] = json!({ "times": 2, "gap": "PT30S" });
    lamp["failed"] = json!([on("d_kitchen_light")]);
    w.put(rule("fails", json!([lamp, on("d_bedside_lamp")])));
    try_it(
        &mut w,
        "fails",
        true,
        &[pretend("on_d_hall_lamp", StepPretend::Failed)],
    )
    .unwrap();
    assert!(w.sent().is_empty());
    assert_eq!(
        ids(&w, "fails"),
        vec!["on_d_hall_lamp", "on_d_kitchen_light", "on_d_bedside_lamp"]
    );
    assert_eq!(ran(&w, "fails")[0].1, "failed");
    // Without the pretence the lamp does not fail, so its steps do not run.
    try_it(&mut w, "fails", true, &[]).unwrap();
    assert_eq!(ids(&w, "fails"), vec!["on_d_hall_lamp", "on_d_bedside_lamp"]);
}

#[test]
fn a_pretended_failure_stops_a_run_that_stops_on_failure() {
    let mut w = World::new(NIGHT);
    let mut lamp = on("d_hall_lamp");
    lamp["on_failure"] = json!("stop");
    w.put(rule("stops", json!([lamp, on("d_bedside_lamp")])));
    try_it(
        &mut w,
        "stops",
        true,
        &[pretend("on_d_hall_lamp", StepPretend::Failed)],
    )
    .unwrap();
    assert_eq!(ids(&w, "stops"), vec!["on_d_hall_lamp"]);
    assert_eq!(w.last_trace("stops").result, "error");
}

#[test]
fn a_pretended_time_out_takes_the_not_in_time_steps() {
    let mut w = World::new(NIGHT);
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(false));
    let mut door = wait_door();
    door["timed_out"] = json!([on("d_hall_lamp")]);
    w.put(rule("late", json!([door, on("d_kitchen_light")])));
    try_it(&mut w, "late", true, &[pretend("door", StepPretend::TimedOut)]).unwrap();
    assert!(w.sent().is_empty());
    assert_eq!(
        ran(&w, "late"),
        vec![
            ("door".to_owned(), "timed_out".to_owned()),
            ("on_d_hall_lamp".to_owned(), "dry".to_owned()),
            ("on_d_kitchen_light".to_owned(), "dry".to_owned()),
        ]
    );
}

#[test]
fn a_pretended_time_out_stops_a_wait_that_stops() {
    let mut w = World::new(NIGHT);
    let mut door = wait_door();
    door["on_timeout"] = json!("stop");
    w.put(rule("late_stop", json!([door, on("d_kitchen_light")])));
    try_it(
        &mut w,
        "late_stop",
        true,
        &[pretend("door", StepPretend::TimedOut)],
    )
    .unwrap();
    assert_eq!(ids(&w, "late_stop"), vec!["door"]);
    assert_eq!(w.last_trace("late_stop").result, "stopped");
}

#[test]
fn a_pretended_reminder_runs_its_steps_beside_the_wait() {
    let mut w = World::new(NIGHT);
    let mut door = wait_door();
    door["reminder"] = json!({ "after": "PT5M", "steps": [on("d_hall_lamp")] });
    w.put(rule("remind", json!([door, on("d_kitchen_light")])));
    try_it(&mut w, "remind", true, &[pretend("door", StepPretend::Reminded)]).unwrap();
    assert!(w.sent().is_empty());
    let mut got = ids(&w, "remind");
    got.sort();
    assert_eq!(got, vec!["door", "on_d_hall_lamp", "on_d_kitchen_light"]);
    // Without the pretence the reminder's steps do not run.
    try_it(&mut w, "remind", true, &[]).unwrap();
    assert_eq!(ids(&w, "remind"), vec!["door", "on_d_kitchen_light"]);
}

#[test]
fn a_pretended_answer_is_the_answer() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "ask",
        json!([
            { "id": "ask", "do": "notify", "to": "everyone", "message": [{ "text": "Remind me later?" }],
              "actions": [{ "label": "Later", "answer": "later" }, { "label": "No", "answer": "no" }],
              "wait": "PT10M", "answer_into": "choice" },
            { "id": "which", "do": "if", "branches": [
                { "when": { "op": "eq", "args": [{ "var": "choice" }, { "option": "later" }] }, "then": [on("d_hall_lamp")] }
            ], "else": [on("d_bedside_lamp")] }
        ]),
    ));
    try_it(
        &mut w,
        "ask",
        true,
        &[pretend("ask", StepPretend::Answer("later".into()))],
    )
    .unwrap();
    assert!(w.notifications().is_empty());
    assert!(
        ids(&w, "ask").contains(&"on_d_hall_lamp".to_owned()),
        "{:?}",
        ran(&w, "ask")
    );
    assert_eq!(ran(&w, "ask")[0].1, "answered");
    try_it(
        &mut w,
        "ask",
        true,
        &[pretend("ask", StepPretend::Answer("no".into()))],
    )
    .unwrap();
    assert!(ids(&w, "ask").contains(&"on_d_bedside_lamp".to_owned()));
}

#[test]
fn outcomes_are_pretended_only_in_a_dry_run() {
    let mut w = World::new(NIGHT);
    w.put(rule("real", json!([on("d_hall_lamp")])));
    assert!(
        try_it(
            &mut w,
            "real",
            false,
            &[pretend("on_d_hall_lamp", StepPretend::Failed)]
        )
        .is_err()
    );
    assert!(w.sent().is_empty());
    let e = try_it(&mut w, "real", true, &[pretend("nothing", StepPretend::Failed)]).unwrap_err();
    assert!(e.starts_with("pretended outcome"), "{e}");
}
