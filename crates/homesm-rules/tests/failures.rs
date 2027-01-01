//! A command that does not succeed: sent again (`retry`) while it may be,
//! then its own steps (`failed`), then the run stops or goes on as
//! `on_failure` says. A pause before a try survives a restart.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::time::{MINUTE, SECOND};
use homesm_base::{Data, Outcome};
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

/// The hall lamp, sent again up to `times` times 30 seconds apart, with `failed` steps.
fn lamp(times: Option<u8>, failed: Option<Value>, stop: bool) -> Value {
    let mut s = on("d_hall_lamp");
    if let Some(n) = times {
        s["retry"] = json!({ "times": n, "gap": "PT30S" });
    }
    if let Some(f) = failed {
        s["failed"] = f;
    }
    if stop {
        s["on_failure"] = json!("stop");
    }
    s
}

/// The commands sent now, by name; each fails.
fn fail_all(w: &mut World) -> Vec<String> {
    let sent = w.sent();
    for s in &sent {
        w.outcome(&s.op, Outcome::Failed);
    }
    sent.iter().map(short).collect()
}

fn sent_names(w: &mut World) -> Vec<String> {
    w.confirm_all().iter().map(short).collect()
}

#[test]
fn a_command_that_fails_is_sent_again_and_the_run_goes_on() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "again",
        json!([lamp(Some(2), None, false), on("d_kitchen_light")]),
    ));
    press(&mut w);
    assert_eq!(fail_all(&mut w), vec!["d_hall_lamp.onoff.turn_on"]);
    w.advance(20 * SECOND);
    assert!(w.sent().is_empty());
    w.advance(10 * SECOND + 1);
    assert_eq!(
        sent_names(&mut w),
        vec!["d_hall_lamp.onoff.turn_on", "d_kitchen_light.onoff.turn_on"]
    );
    let t = w.last_trace("again");
    let tries: Vec<(Option<&str>, Option<&str>)> = t
        .steps
        .iter()
        .filter(|s| s.id == "on_d_hall_lamp")
        .map(|s| (s.result.as_deref(), s.note.as_deref()))
        .collect();
    assert_eq!(tries.len(), 2, "{tries:?}");
    assert_eq!(tries[0].0, Some("failed"));
    assert!(
        tries[0].1.unwrap().ends_with("trying again in 30 s, try 2 of 3"),
        "{tries:?}"
    );
    assert_eq!(tries[1].0, Some("confirmed"));
}

#[test]
fn when_the_tries_run_out_its_own_steps_run_then_the_run_goes_on() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "fallback",
        json!([
            lamp(Some(1), Some(json!([on("d_bedside_lamp")])), false),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    fail_all(&mut w);
    w.advance(30 * SECOND + 1);
    assert_eq!(fail_all(&mut w), vec!["d_hall_lamp.onoff.turn_on"]);
    assert_eq!(
        sent_names(&mut w),
        vec!["d_bedside_lamp.onoff.turn_on", "d_kitchen_light.onoff.turn_on"]
    );
    assert_eq!(w.last_trace("fallback").result, "finished_with_problems");
}

#[test]
fn with_stop_on_failure_its_own_steps_run_and_then_the_run_ends() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "fallback_stop",
        json!([
            lamp(None, Some(json!([on("d_bedside_lamp")])), true),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    fail_all(&mut w);
    assert_eq!(sent_names(&mut w), vec!["d_bedside_lamp.onoff.turn_on"]);
    w.advance(MINUTE);
    assert!(w.sent().is_empty());
    let t = w.last_trace("fallback_stop");
    assert_eq!(t.result, "error");
}

#[test]
fn a_command_that_does_not_wait_cannot_know_it_failed() {
    let mut w = World::new(NIGHT);
    let mut s = lamp(Some(2), None, false);
    s["wait_for_outcome"] = json!(false);
    let problems = w.refused(rule("blind", json!([s])));
    assert!(
        problems
            .iter()
            .any(|p| p.code == ProblemCode::Shape && p.at == "/then/0/retry"),
        "{problems:#?}"
    );
}

#[test]
fn a_try_still_comes_after_a_restart() {
    let mut w = World::new(NIGHT);
    let doc = rule(
        "again_restart",
        json!([lamp(Some(1), None, false), on("d_kitchen_light")]),
    );
    w.put(doc.clone());
    press(&mut w);
    fail_all(&mut w);
    w.advance(10 * SECOND);
    let saved = w.engine.save_runs();

    let mut after = World::new(NIGHT);
    after.now = w.now + 5 * SECOND;
    after.home = w.home.clone();
    after.engine.load(doc, &after.home, after.now);
    after.engine.recheck_all(&after.home, after.now);
    assert_eq!(after.engine.restore_runs(&saved, &after.home, after.now), 1);
    after.advance(16 * SECOND);
    assert_eq!(
        sent_names(&mut after),
        vec!["d_hall_lamp.onoff.turn_on", "d_kitchen_light.onoff.turn_on"]
    );
}

/// A toggle, sent again up to 2 times 30 seconds apart.
fn toggle(target: Value) -> Value {
    json!({ "id": "toggle", "do": "command", "target": target, "capability": "onoff", "command": "toggle",
            "retry": { "times": 2, "gap": "PT30S" } })
}

fn hall_lights() -> Value {
    json!({ "place": "p_hall", "kind": "light" })
}

fn set_on(w: &mut World, d: &str, on: bool) {
    w.change(d, "main", "onoff", "on", Data::Bool(on));
}

/// Every command sent now gets this outcome; their names.
fn all_end(w: &mut World, o: Outcome) -> Vec<String> {
    let sent = w.sent();
    for s in &sent {
        w.outcome(&s.op, o);
    }
    sent.iter().map(short).collect()
}

/// The lamp switched and its answer was lost: another try sends what the
/// toggle meant when it was first sent, whether the lamp was heard since or
/// not, so that it never switches the lamp back.
#[test]
fn a_toggle_is_sent_again_as_what_it_meant() {
    for (was, heard, meant) in [
        (false, false, "turn_on"),
        (false, true, "turn_on"),
        (true, false, "turn_off"),
        (true, true, "turn_off"),
    ] {
        let mut w = World::new(NIGHT);
        set_on(&mut w, "d_hall_lamp", was);
        w.put(rule(
            "toggled",
            json!([toggle(json!({ "device": "d_hall_lamp", "part": "main" }))]),
        ));
        press(&mut w);
        assert_eq!(
            all_end(&mut w, Outcome::Unknown),
            vec!["d_hall_lamp.onoff.toggle"]
        );
        if heard {
            set_on(&mut w, "d_hall_lamp", !was);
        }
        // The second try is lost as well, the third says the same.
        for _ in 0..2 {
            w.advance(30 * SECOND + 1);
            assert_eq!(
                all_end(&mut w, Outcome::Unknown),
                vec![format!("d_hall_lamp.onoff.{meant}")],
                "was {was}, heard {heard}"
            );
        }
        w.advance(MINUTE);
        assert!(w.sent().is_empty());
    }
}

/// A lamp whose state is not known is turned on by another try.
#[test]
fn a_toggle_of_an_unknown_state_is_sent_again_as_on() {
    let mut w = World::new(NIGHT);
    w.change("d_hall_lamp", "main", "onoff", "on", Data::Null);
    w.put(rule(
        "toggled",
        json!([toggle(json!({ "device": "d_hall_lamp", "part": "main" }))]),
    ));
    press(&mut w);
    all_end(&mut w, Outcome::Unknown);
    w.advance(30 * SECOND + 1);
    assert_eq!(
        all_end(&mut w, Outcome::Confirmed),
        vec!["d_hall_lamp.onoff.turn_on"]
    );
}

/// Of a group, only the lamps that did not succeed get the command again,
/// each its own; the step after it goes to every lamp again.
#[test]
fn another_try_goes_only_to_the_parts_that_did_not_succeed() {
    let mut w = World::new(NIGHT);
    set_on(&mut w, "d_hall_light", true);
    set_on(&mut w, "d_hall_light_2", false);
    set_on(&mut w, "d_hall_lamp", true);
    let mut after = toggle(hall_lights());
    after["id"] = json!("after");
    w.put(rule("group", json!([toggle(hall_lights()), after])));
    press(&mut w);
    let sent = w.sent();
    let mut names: Vec<String> = sent.iter().map(short).collect();
    names.sort();
    let every = vec![
        "d_hall_lamp.onoff.toggle",
        "d_hall_light.onoff.toggle",
        "d_hall_light_2.onoff.toggle",
    ];
    assert_eq!(names, every);
    for s in &sent {
        let o = match s.device.as_str() {
            "d_hall_light" => Outcome::Confirmed,
            "d_hall_light_2" => Outcome::Unknown,
            _ => Outcome::Failed,
        };
        w.outcome(&s.op, o);
    }
    w.advance(30 * SECOND + 1);
    let sent = w.sent();
    let mut names: Vec<String> = sent.iter().map(short).collect();
    names.sort();
    assert_eq!(
        names,
        vec!["d_hall_lamp.onoff.turn_off", "d_hall_light_2.onoff.turn_on"]
    );
    for s in &sent {
        w.outcome(&s.op, Outcome::Confirmed);
    }
    let mut names: Vec<String> = w.sent().iter().map(short).collect();
    names.sort();
    assert_eq!(names, every);
}

/// Which lamps, and what the toggle meant, outlast a restart in the pause.
#[test]
fn a_toggle_sent_again_after_a_restart_is_still_what_it_meant() {
    let mut w = World::new(NIGHT);
    for (d, on) in [
        ("d_hall_light", true),
        ("d_hall_light_2", true),
        ("d_hall_lamp", false),
    ] {
        set_on(&mut w, d, on);
    }
    let doc = rule("toggle_restart", json!([toggle(hall_lights())]));
    w.put(doc.clone());
    press(&mut w);
    for s in w.sent() {
        let lost = s.device == "d_hall_light_2";
        w.outcome(
            &s.op,
            if lost {
                Outcome::Unknown
            } else {
                Outcome::Confirmed
            },
        );
    }
    set_on(&mut w, "d_hall_light_2", false);
    let saved = w.engine.save_runs();

    let mut after = World::new(NIGHT);
    after.now = w.now + 5 * SECOND;
    after.home = w.home.clone();
    after.engine.load(doc, &after.home, after.now);
    after.engine.recheck_all(&after.home, after.now);
    assert_eq!(after.engine.restore_runs(&saved, &after.home, after.now), 1);
    after.advance(31 * SECOND);
    assert_eq!(sent_names(&mut after), vec!["d_hall_light_2.onoff.turn_off"]);
}
