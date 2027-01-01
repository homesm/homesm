//! The home's mode in rules: the trigger `home_mode` fires on a change to
//! or from a mode, `home_mode()` reads it and is read again when it
//! changes, the step `set_home_mode` asks the core to set it (and changes
//! nothing on holiday or when the mode is already so), a dry run may
//! pretend it, and the check refuses what cannot work.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::{Cause, CauseBy};
use homesm_rules::{DocKind, HomeMode, Output, Pretend, ProblemCode};
use serde_json::{Value, json};

const EVENING: &str = "2026-11-10T18:00:00Z";

fn lamp(id: &str, command: &str) -> Value {
    json!({ "id": id, "do": "command", "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": command })
}

fn press(w: &mut World) {
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
}

fn set_modes(w: &World) -> Vec<HomeMode> {
    w.log
        .iter()
        .filter_map(|o| match o {
            Output::SetHomeMode { mode, .. } => Some(*mode),
            _ => None,
        })
        .collect()
}

#[test]
fn the_trigger_fires_to_and_from_a_mode() {
    let mut w = World::new(EVENING);
    w.put(
        json!({ "format": 1, "type": "rule", "id": "away", "name": "Away", "enabled": true,
        "when": [
            { "id": "gone", "kind": "home_mode", "to": "away" },
            { "id": "back", "kind": "home_mode", "from": "holiday" }
        ],
        "then": [lamp("off", "turn_off")] }),
    );
    w.set_mode(HomeMode::Night, None);
    assert!(w.sent().is_empty(), "Night is neither");
    w.set_mode(HomeMode::Away, None);
    assert_eq!(w.confirm_all().len(), 1, "to Away");
    let t = w.last_trace("away");
    assert_eq!(t.trigger.id.as_deref(), Some("gone"));
    assert_eq!(t.trigger.facts["value"], json!({ "option": "away" }));
    assert_eq!(t.trigger.facts["previous_value"], json!({ "option": "night" }));
    w.set_mode(HomeMode::Holiday, None);
    assert!(w.sent().is_empty());
    w.set_mode(HomeMode::Home, None);
    assert_eq!(w.confirm_all().len(), 1, "from Holiday");
    assert_eq!(w.last_trace("away").trigger.id.as_deref(), Some("back"));
}

#[test]
fn any_change_fires_a_trigger_with_neither() {
    let mut w = World::new(EVENING);
    w.put(
        json!({ "format": 1, "type": "rule", "id": "any", "name": "Any", "enabled": true,
        "when": [{ "id": "m", "kind": "home_mode" }],
        "then": [lamp("on", "turn_on")] }),
    );
    w.set_mode(HomeMode::Night, None);
    assert_eq!(w.confirm_all().len(), 1);
    w.set_mode(HomeMode::Home, None);
    assert_eq!(w.confirm_all().len(), 1);
}

#[test]
fn the_function_reads_the_mode_and_is_read_again() {
    let mut w = World::new(EVENING);
    w.put(json!({ "format": 1, "type": "rule", "id": "away_only", "name": "Away only", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "if": { "op": "eq", "args": [{ "fn": "home_mode" }, { "option": "away" }] },
        "then": [lamp("on", "turn_on")] }));
    w.put(json!({ "format": 1, "type": "rule", "id": "night", "name": "Night", "enabled": true,
        "when": [{ "id": "n", "kind": "becomes_true", "expr": { "op": "eq", "args": [{ "fn": "home_mode" }, { "option": "night" }] } }],
        "then": [lamp("off", "turn_off")] }));
    press(&mut w);
    assert!(w.sent().is_empty(), "the home is Home");
    w.set_mode(HomeMode::Away, None);
    press(&mut w);
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].command, "turn_on");
    w.set_mode(HomeMode::Night, None);
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1, "becomes_true on the mode: {sent:?}");
    assert_eq!(sent[0].command, "turn_off");
}

#[test]
fn the_step_sets_the_mode_unless_it_is_so_or_on_holiday() {
    let mut w = World::new(EVENING);
    w.put(json!({ "format": 1, "type": "rule", "id": "good_night", "name": "Good night", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "night", "do": "set_home_mode", "mode": "night" }] }));
    press(&mut w);
    assert_eq!(set_modes(&w), [HomeMode::Night]);
    assert_eq!(
        w.last_trace("good_night").steps[0].result.as_deref(),
        Some("done")
    );
    let cause = w
        .log
        .iter()
        .find_map(|o| match o {
            Output::SetHomeMode { cause, .. } => Some(cause.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(cause.by, CauseBy::Rule);
    assert_eq!(cause.id.as_deref(), Some("good_night"));
    // The core set it: the step finds nothing to do.
    w.home.mode = Some(HomeMode::Night);
    press(&mut w);
    assert_eq!(set_modes(&w).len(), 1);
    assert_eq!(
        w.last_trace("good_night").steps[0].result.as_deref(),
        Some("unchanged")
    );
    // A holiday holds: the step changes nothing.
    w.home.holiday = true;
    w.home.mode = Some(HomeMode::Holiday);
    press(&mut w);
    assert_eq!(set_modes(&w).len(), 1);
    assert_eq!(
        w.last_trace("good_night").steps[0].result.as_deref(),
        Some("on_holiday")
    );
}

#[test]
fn a_rule_is_not_started_again_by_the_change_it_made() {
    let mut w = World::new(EVENING);
    w.put(
        json!({ "format": 1, "type": "rule", "id": "flip", "name": "Flip", "enabled": true,
        "when": [{ "id": "m", "kind": "home_mode", "to": "away" }],
        "then": [{ "id": "home", "do": "set_home_mode", "mode": "home" }] }),
    );
    w.set_mode(HomeMode::Away, None);
    assert_eq!(set_modes(&w), [HomeMode::Home]);
    let run = w.last_trace("flip").run;
    // The core applies the step's change with the run as its cause.
    w.set_mode(
        HomeMode::Home,
        Some(Cause {
            by: CauseBy::Rule,
            id: Some("flip".into()),
            parent: Some(run),
        }),
    );
    w.set_mode(
        HomeMode::Away,
        Some(Cause {
            by: CauseBy::Rule,
            id: Some("flip".into()),
            parent: Some(w.last_trace("flip").run),
        }),
    );
    assert_eq!(set_modes(&w).len(), 1, "its own change does not start it");
}

#[test]
fn a_dry_run_pretends_the_mode() {
    let mut w = World::new(EVENING);
    w.put(json!({ "format": 1, "type": "rule", "id": "away_only", "name": "Away only", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "check", "do": "if",
            "branches": [{ "when": { "op": "eq", "args": [{ "fn": "home_mode" }, { "option": "away" }] }, "then": [lamp("on", "turn_on")] }],
            "else": [lamp("off", "turn_off")] }] }));
    let try_with = |w: &mut World, pretend: &[Pretend]| {
        w.engine
            .try_run(
                &w.home,
                w.now,
                DocKind::Rule,
                "away_only",
                None,
                true,
                Cause::new(CauseBy::Person, "u_amy"),
                None,
                pretend,
                &[],
            )
            .unwrap();
        w.collect();
        w.last_trace("away_only")
    };
    let t = try_with(&mut w, &[]);
    assert_eq!(t.steps[1].id, "off", "{:?}", t.steps);
    let t = try_with(&mut w, &[Pretend::home_mode(HomeMode::Away)]);
    assert_eq!(t.steps[1].id, "on", "{:?}", t.steps);
    assert!(w.sent().is_empty(), "a dry run sends nothing");
    // A pretended holiday is a holiday: the step that sets the mode leaves it.
    w.put(json!({ "format": 1, "type": "rule", "id": "night", "name": "Night", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "night", "do": "set_home_mode", "mode": "night" }] }));
    w.engine
        .try_run(
            &w.home,
            w.now,
            DocKind::Rule,
            "night",
            None,
            true,
            Cause::new(CauseBy::Person, "u_amy"),
            None,
            &[Pretend::home_mode(HomeMode::Holiday)],
            &[],
        )
        .unwrap();
    w.collect();
    assert_eq!(
        w.last_trace("night").steps[0].result.as_deref(),
        Some("on_holiday")
    );
}

#[test]
fn the_check_refuses_what_cannot_work() {
    let mut w = World::new(EVENING);
    let rule = |when: Value, then: Value| json!({ "format": 1, "type": "rule", "id": "bad", "name": "Bad", "enabled": true, "when": [when], "then": [then] });
    // A holiday is set by a person, with its days.
    let p = w.refused(rule(
        json!({ "id": "m", "kind": "home_mode" }),
        json!({ "id": "s", "do": "set_home_mode", "mode": "holiday" }),
    ));
    assert!(has(&p, "/then/0/mode", ProblemCode::Shape), "{p:?}");
    // From and to the same never fires.
    let p = w.refused(rule(
        json!({ "id": "m", "kind": "home_mode", "from": "night", "to": "night" }),
        lamp("on", "turn_on"),
    ));
    assert!(has(&p, "/when/0/to", ProblemCode::Shape), "{p:?}");
    // There are four modes.
    let p = w.refused(rule(
        json!({ "id": "m", "kind": "home_mode", "to": "party" }),
        lamp("on", "turn_on"),
    ));
    assert!(has(&p, "/when/0/to", ProblemCode::Shape), "{p:?}");
    let p = w.refused(json!({ "format": 1, "type": "rule", "id": "bad", "name": "Bad", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "if": { "op": "eq", "args": [{ "fn": "home_mode" }, { "option": "party" }] },
        "then": [lamp("on", "turn_on")] }));
    assert!(!p.is_empty(), "an option the mode does not have");
    // trigger.value of a mode trigger is a mode.
    w.put(
        json!({ "format": 1, "type": "rule", "id": "said", "name": "Said", "enabled": true,
        "when": [{ "id": "m", "kind": "home_mode" }],
        "if": { "op": "ne", "args": [{ "trigger": "value" }, { "option": "holiday" }] },
        "then": [lamp("on", "turn_on")] }),
    );
}
