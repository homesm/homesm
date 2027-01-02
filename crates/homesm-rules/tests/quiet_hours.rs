//! Quiet hours in rules: `quiet_hours()` is true while they are on, and a
//! `becomes_true` on it fires exactly when they begin; a rule may ignore
//! them, and one that answers safety does without saying so; the commands
//! and notifications of a run say which; a change the core made on the way
//! out is in the run's trace.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::time::{HOUR, MINUTE};
use homesm_base::{Cause, CauseBy, Data, Outcome};
use homesm_rules::{DocKind, Document, Output, QuietHours, doc};
use serde_json::{Value, json};

/// From 22:00 until 07:00, every day.
const NIGHT: QuietHours = QuietHours {
    from: 22 * 3600,
    until: 7 * 3600,
    days: 0,
};

fn lamp_on() -> Value {
    json!({ "id": "on", "do": "command", "target": { "device": "d_hall_light", "part": "main" }, "capability": "onoff", "command": "turn_on" })
}

#[test]
fn quiet_hours_begin_at_their_time() {
    // Tuesday 10 November 2026, 21:30 in London (GMT).
    let mut w = World::new("2026-11-10T21:30:00Z");
    w.home.quiet = Some(NIGHT);
    w.put(
        json!({ "format": 1, "type": "rule", "id": "tv_down", "name": "TV down", "enabled": true,
        "when": [{ "id": "q", "kind": "becomes_true", "expr": { "fn": "quiet_hours" } }],
        "then": [lamp_on()] }),
    );
    w.advance(29 * MINUTE);
    assert!(w.sent().is_empty(), "21:59 is not quiet yet");
    w.advance(MINUTE);
    assert_eq!(w.now, ms("2026-11-10T22:00:00Z"));
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1, "it fires at 22:00");
    assert!(!sent[0].ignores_quiet_hours);
    // Once on, nothing again until they end and begin again the next night.
    w.advance(20 * HOUR);
    assert!(w.sent().is_empty());
    w.advance(5 * HOUR);
    assert_eq!(w.confirm_all().len(), 1, "the next night");
}

#[test]
fn as_a_condition_and_without_quiet_hours() {
    let mut w = World::new("2026-11-10T22:30:00Z");
    w.put(json!({ "format": 1, "type": "rule", "id": "quiet_only", "name": "Quiet only", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "if": { "fn": "quiet_hours" },
        "then": [lamp_on()] }));
    let press = |w: &mut World| w.event("d_bedside_button", "main", "button", "pressed", &[]);
    // Without quiet hours (switched off), the function is false.
    press(&mut w);
    assert!(w.sent().is_empty());
    w.home.quiet = Some(NIGHT);
    press(&mut w);
    assert_eq!(w.confirm_all().len(), 1, "22:30 is within them");
    w.advance(9 * HOUR);
    press(&mut w);
    assert!(w.sent().is_empty(), "07:30 is not");
}

#[test]
fn the_function_is_checked_and_written_back() {
    let mut w = World::new("2026-11-10T13:00:00Z");
    let p = w.refused(json!({ "format": 1, "type": "rule", "id": "bad", "name": "Bad", "enabled": true,
        "when": [{ "id": "q", "kind": "becomes_true", "expr": { "op": "gt", "args": [{ "fn": "quiet_hours" }, { "number": 3 }] } }],
        "then": [lamp_on()] }));
    assert!(p.iter().any(|x| x.code.as_str() == "wrong_type"), "{p:?}");
    let v = json!({ "format": 1, "type": "rule", "id": "night", "name": "Night", "enabled": true, "quiet_hours": "ignore",
        "when": [{ "id": "q", "kind": "becomes_true", "expr": { "fn": "quiet_hours" } }],
        "then": [lamp_on()] });
    let d = w.put(v.clone());
    assert_eq!(d.to_json(), v);
    let bad = json!({ "format": 1, "type": "rule", "id": "bad2", "name": "Bad", "enabled": true, "quiet_hours": "sometimes",
        "when": [{ "id": "q", "kind": "becomes_true", "expr": { "fn": "quiet_hours" } }],
        "then": [lamp_on()] });
    let p = doc::parse(&bad).unwrap_err();
    assert_eq!(p[0].at, "/quiet_hours");
}

fn rule(v: Value) -> doc::Rule {
    match doc::parse(&v).unwrap() {
        Document::Rule(r) => r,
        _ => panic!("not a rule"),
    }
}

#[test]
fn rules_that_answer_safety_ignore_quiet_hours() {
    let base = |when: Value| json!({ "format": 1, "type": "rule", "id": "r", "name": "R", "enabled": true, "when": [when], "then": [lamp_on()] });
    let leak = base(
        json!({ "id": "w", "kind": "value_changes", "value": { "device": "d_kitchen_leak", "part": "main", "capability": "water_leak", "value": "leak" }, "to": { "bool": true } }),
    );
    assert!(rule(leak).ignores_quiet_hours());
    let smoke_anywhere = base(
        json!({ "id": "s", "kind": "value_changes", "value": { "place": "p_home", "kind": "smoke_sensor", "include_inner_places": true, "capability": "smoke", "value": "detected" } }),
    );
    assert!(rule(smoke_anywhere).ignores_quiet_hours());
    let co = base(
        json!({ "id": "c", "kind": "becomes_true", "expr": { "value": { "device": "d_x", "part": "main", "capability": "carbon_monoxide", "value": "detected" } } }),
    );
    assert!(rule(co).ignores_quiet_hours());
    let alarm = base(
        json!({ "id": "a", "kind": "event", "target": { "device": "d_alarm", "part": "main" }, "capability": "alarm_panel", "event": "triggered" }),
    );
    assert!(rule(alarm).ignores_quiet_hours());
    let motion = base(
        json!({ "id": "m", "kind": "value_changes", "value": { "device": "d_hall_motion", "part": "main", "capability": "occupancy", "value": "occupied" } }),
    );
    assert!(!rule(motion.clone()).ignores_quiet_hours());
    let mut marked = motion;
    marked["quiet_hours"] = json!("ignore");
    assert!(rule(marked).ignores_quiet_hours());
}

#[test]
fn a_run_says_whether_quiet_hours_hold_it_back() {
    let mut w = World::new("2026-11-10T22:30:00Z").with_examples();
    w.home.quiet = Some(NIGHT);
    // A leak rule's command and notification, and a routine it runs.
    w.put(
        json!({ "format": 1, "type": "routine", "id": "lights_up", "name": "Lights up",
        "steps": [lamp_on()] }),
    );
    w.put(json!({ "format": 1, "type": "rule", "id": "leak", "name": "Leak", "enabled": true,
        "when": [{ "id": "w", "kind": "value_changes", "value": { "device": "d_kitchen_leak", "part": "main", "capability": "water_leak", "value": "leak" }, "to": { "bool": true } }],
        "then": [
            { "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "Water!" }] },
            { "id": "up", "do": "run_routine", "routine": "lights_up" }
        ] }));
    w.preset("d_kitchen_leak", "main", "water_leak", "leak", Data::Bool(false));
    w.change("d_kitchen_leak", "main", "water_leak", "leak", Data::Bool(true));
    let n = w.notifications();
    let Some(Output::Notify {
        ignores_quiet_hours, ..
    }) = n.first()
    else {
        panic!("no notification: {n:?}")
    };
    assert!(*ignores_quiet_hours);
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(
        sent[0].ignores_quiet_hours,
        "the routine's command comes from the leak rule"
    );
    // The same routine run by a rule that answers nothing is held back.
    w.put(json!({ "format": 1, "type": "rule", "id": "button_up", "name": "Button up", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "up", "do": "run_routine", "routine": "lights_up" }] }));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1);
    assert!(!sent[0].ignores_quiet_hours);
}

fn by_hand(w: &mut World, kind: DocKind, id: &str) {
    w.engine
        .run_now(
            &w.home,
            w.now,
            kind,
            id,
            None,
            false,
            Cause::new(CauseBy::Person, "u_amy"),
        )
        .unwrap();
    w.collect();
}

#[test]
fn what_a_person_runs_by_hand_is_their_own_command() {
    let mut w = World::new("2026-11-10T22:30:00Z").with_examples();
    w.home.quiet = Some(NIGHT);
    w.put(json!({ "format": 1, "type": "routine", "id": "lights_up", "name": "Lights up",
        "steps": [lamp_on(), { "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "Up" }] }] }));
    w.put(
        json!({ "format": 1, "type": "routine", "id": "outer", "name": "Outer",
        "steps": [{ "id": "in", "do": "run_routine", "routine": "lights_up" }] }),
    );
    w.put(json!({ "format": 1, "type": "rule", "id": "evening_button", "name": "Evening button", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "scene", "do": "apply_scene", "scene": "evening" }] }));
    // A scene applied by hand at night: its commands go as they are, and
    // they are the person's (Room Lighting holds for them).
    by_hand(&mut w, DocKind::Scene, "evening");
    let sent = w.confirm_all();
    assert!(!sent.is_empty());
    assert!(
        sent.iter().all(|s| s.ignores_quiet_hours && s.by_hand),
        "{sent:?}"
    );
    // The same scene applied by a rule's trigger is held back, and not by hand.
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let sent = w.confirm_all();
    assert!(!sent.is_empty());
    assert!(
        sent.iter().all(|s| !s.ignores_quiet_hours && !s.by_hand),
        "{sent:?}"
    );
    // A routine run by hand, and one it runs: commands and notifications as they are.
    by_hand(&mut w, DocKind::Routine, "outer");
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].ignores_quiet_hours);
    assert!(sent[0].by_hand, "the routine it runs is by hand too");
    let Some(Output::Notify {
        ignores_quiet_hours, ..
    }) = w.notifications().last().cloned()
    else {
        panic!("no notification")
    };
    assert!(ignores_quiet_hours);
    // A rule run now by a person is theirs too.
    by_hand(&mut w, DocKind::Rule, "evening_button");
    assert!(w.confirm_all().iter().all(|s| s.ignores_quiet_hours));
}

#[test]
fn the_change_on_the_way_out_is_in_the_trace() {
    let mut w = World::new("2026-11-10T22:30:00Z");
    w.put(json!({ "format": 1, "type": "rule", "id": "bright", "name": "Bright", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "full", "do": "command", "target": { "device": "d_hall_light", "part": "main" }, "capability": "level", "command": "set_level", "args": { "level": { "number": 100, "unit": "percent" } } }] }));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let sent = w.sent();
    assert_eq!(sent.len(), 1);
    let change = json!({ "value": "level", "asked": 100, "sent": 20 });
    w.engine.on_command_changed(&sent[0].op, change.clone());
    w.outcome(&sent[0].op, Outcome::Confirmed);
    let t = w.last_trace("bright");
    let op = t.steps[0].operation.as_ref().unwrap();
    assert_eq!(op["quiet_hours"], change, "{op}");
    assert_eq!(op["state"], "confirmed");
}
