//! Paths side by side: a `parallel` step goes on once every path, the first
//! or a number of them are done, and stops the others or lets them finish in
//! the background. A path's `stop`, the run modes while paths still finish,
//! what a stopped path leaves behind, traces, dry runs, replays and a restart
//! of the core.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::time::{MINUTE, SECOND};
use homesm_base::{Cause, CauseBy, Data, Outcome};
use homesm_rules::{DocKind, Engine, Limits, Output, ProblemCode, Trace};
use serde_json::{Value, json};

const NIGHT: &str = "2026-11-07T21:00:00Z";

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

fn delay(id: &str, minutes: u32) -> Value {
    json!({ "id": id, "do": "delay", "for": { "duration": format!("PT{minutes}M") } })
}

fn instant(id: &str) -> Value {
    json!({ "id": id, "do": "set", "variable": "n", "value": { "number": 1 } })
}

fn with_n(mut doc: Value) -> Value {
    doc["variables"] = json!([{ "name": "n", "type": "integer", "initial": { "number": 0 } }]);
    doc
}

fn parallel(id: &str, after: Option<u32>, others: Option<&str>, branches: Value) -> Value {
    let mut s = json!({ "id": id, "do": "parallel", "branches": branches });
    if let Some(n) = after {
        s["continue_after"] = json!(n);
    }
    if let Some(o) = others {
        s["others"] = json!(o);
    }
    s
}

/// Each path of a step in a trace: what it was when the run went on, how it ended.
fn paths(t: &Trace, step: &str) -> Vec<(Option<String>, Option<String>)> {
    t.steps
        .iter()
        .find(|s| s.id == step)
        .unwrap()
        .paths
        .iter()
        .map(|p| (p.at_continue.clone(), p.result.clone()))
        .collect()
}

fn pair(a: Option<&str>, b: Option<&str>) -> (Option<String>, Option<String>) {
    (a.map(str::to_owned), b.map(str::to_owned))
}

fn step_result(t: &Trace, id: &str) -> Option<String> {
    t.steps.iter().find(|s| s.id == id).and_then(|s| s.result.clone())
}

fn sent_names(w: &mut World) -> Vec<String> {
    w.confirm_all().iter().map(short).collect()
}

fn add_alarm(w: &mut World) {
    w.home.add(
        "d_alarm",
        "Alarm",
        "alarm",
        "p_home",
        vec![cap("alarm_panel", &["state"])],
    );
}

// --- the examples

#[test]
fn the_first_path_done_stops_the_other() {
    let mut w = World::new(NIGHT);
    add_alarm(&mut w);
    w.put(example("arm-once-the-door-is-closed.rule.json"));
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    w.presence("u_amy", false);
    // Both paths wait: one for the door, one for an answer.
    let Output::Notify { id, .. } = w.notifications()[0].clone() else {
        panic!()
    };
    assert!(w.sent().is_empty());
    w.advance(2 * MINUTE);
    w.change("d_front_door", "main", "contact", "open", Data::Bool(false));
    assert_eq!(sent_names(&mut w), vec!["d_alarm.alarm_panel.arm"]);
    let t = w.last_trace("arm_once_the_door_is_closed");
    assert_eq!(t.result, "finished");
    assert_eq!(
        paths(&t, "door_or_answer"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("stopped"), Some("stopped"))
        ]
    );
    let par = t.steps.iter().find(|s| s.id == "door_or_answer").unwrap();
    assert_eq!(par.result.as_deref(), Some("done"));
    assert_eq!(
        par.note.as_deref(),
        Some("went on when 1 of its 2 paths were done")
    );
    assert_eq!(step_result(&t, "closed").as_deref(), Some("held"));
    let ask = t.steps.iter().find(|s| s.id == "ask").unwrap();
    assert_eq!(ask.result.as_deref(), Some("stopped"));
    assert!(
        ask.note
            .as_deref()
            .unwrap()
            .ends_with("; stopped: the run went on"),
        "{ask:?}"
    );
    // An answer that comes later is ignored.
    w.engine.on_answer(&w.home, w.now, &id, "arm");
    w.collect();
    assert!(w.sent().is_empty());
    assert_eq!(w.traces(DocKind::Rule, "arm_once_the_door_is_closed").len(), 1);
}

#[test]
fn an_answer_first_abandons_the_wait_for_the_door() {
    let mut w = World::new(NIGHT);
    add_alarm(&mut w);
    w.put(example("arm-once-the-door-is-closed.rule.json"));
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    w.presence("u_amy", false);
    let Output::Notify { id, .. } = w.notifications()[0].clone() else {
        panic!()
    };
    w.advance(MINUTE);
    // Whoever answers is the run's person; being in its `to` names them.
    // Arming is a protected kind's command: the core checks Amy's own right.
    let amy = homesm_rules::Answerer {
        person: "u_amy".into(),
        at_home: false,
    };
    w.engine.on_answer_by(&w.home, w.now, &id, "arm", Some(&amy));
    w.collect();
    let sent = w.sent();
    assert_eq!(
        sent.iter().map(short).collect::<Vec<_>>(),
        vec!["d_alarm.alarm_panel.arm"]
    );
    assert_eq!(
        sent[0].person,
        Some(homesm_rules::RunPerson {
            person: Some("u_amy".into()),
            at_home: false,
            named: true
        })
    );
    for s in &sent {
        w.outcome(&s.op, Outcome::Confirmed);
    }
    let t = w.last_trace("arm_once_the_door_is_closed");
    assert_eq!(t.result, "finished");
    assert_eq!(
        paths(&t, "door_or_answer"),
        vec![
            pair(Some("stopped"), Some("stopped")),
            pair(Some("done"), Some("done"))
        ]
    );
    assert_eq!(step_result(&t, "closed").as_deref(), Some("stopped"));
    assert_eq!(step_result(&t, "ask").as_deref(), Some("answered"));
    // The door closing later starts nothing, and the wait's time limit is gone.
    w.change("d_front_door", "main", "contact", "open", Data::Bool(false));
    w.advance(40 * MINUTE);
    assert!(w.sent().is_empty());
    assert_eq!(w.engine.next_wake(), None);
}

#[test]
fn a_closed_door_wins_before_the_question_is_asked() {
    let mut w = World::new(NIGHT);
    add_alarm(&mut w);
    w.put(example("arm-once-the-door-is-closed.rule.json"));
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(false));
    w.presence("u_amy", false);
    // The first path is done at once; the second has not begun and asks nothing.
    assert!(w.notifications().is_empty());
    assert_eq!(sent_names(&mut w), vec!["d_alarm.alarm_panel.arm"]);
    let t = w.last_trace("arm_once_the_door_is_closed");
    assert_eq!(
        paths(&t, "door_or_answer"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("stopped"), Some("stopped"))
        ]
    );
    assert!(t.steps.iter().all(|s| s.id != "ask"));
}

#[test]
fn the_slow_path_finishes_in_the_background() {
    // Monday 06:44 at home (Europe/London).
    let mut w = World::new("2026-11-09T06:44:00Z");
    w.home.add(
        "d_bedroom_blind",
        "Bedroom blind",
        "blind",
        "p_bedroom",
        vec![cap("window_covering", &["position"])],
    );
    w.home.add(
        "d_coffee_machine",
        "Coffee machine",
        "plug",
        "p_kitchen",
        vec![cap("onoff", &["on"])],
    );
    w.home.add(
        "d_kitchen_speaker",
        "Kitchen speaker",
        "speaker",
        "p_kitchen",
        vec![
            with_feature(cap("media_playback", &["state"]), "play_url"),
            cap("volume", &["volume"]),
        ],
    );
    w.put(example("good-morning.rule.json"));
    w.advance(MINUTE);
    let first = w.sent();
    assert_eq!(
        first.iter().map(short).collect::<Vec<_>>(),
        vec![
            "d_bedroom_blind.window_covering.open",
            "d_bedside_lamp.level.set_level",
            "d_coffee_machine.onoff.turn_on"
        ]
    );
    for s in &first {
        w.outcome(&s.op, Outcome::Confirmed);
    }
    // Two paths are done: the radio plays while the coffee is made.
    assert_eq!(
        sent_names(&mut w),
        vec![
            "d_kitchen_speaker.volume.set_volume",
            "d_kitchen_speaker.media_playback.play_url"
        ]
    );
    let t = w.last_trace("good_morning");
    assert_eq!(t.result, "running", "the run ends when the coffee path has");
    assert_eq!(
        paths(&t, "together"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("done"), Some("done")),
            pair(Some("running"), None)
        ]
    );
    assert_eq!(w.engine.state(DocKind::Rule, "good_morning").unwrap().running, 1);
    assert!(!w.ended().iter().any(|(id, _)| id == "good_morning"));
    w.advance(8 * MINUTE);
    assert_eq!(w.notifications().len(), 1);
    assert_eq!(sent_names(&mut w), vec!["d_coffee_machine.onoff.turn_off"]);
    let t = w.last_trace("good_morning");
    assert_eq!(t.result, "finished");
    assert_eq!(
        paths(&t, "together"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("done"), Some("done")),
            pair(Some("running"), Some("done"))
        ]
    );
    let together = t.steps.iter().find(|s| s.id == "together").unwrap();
    assert_eq!(
        together.note.as_deref(),
        Some("went on when 2 of its 3 paths were done")
    );
    assert_eq!(together.paths[2].ended, t.ended);
    assert!(together.ended.unwrap() < t.ended.unwrap());
    // The background path's steps are in the trace, in the order they ran.
    let ids: Vec<&str> = t.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "together",
            "blind",
            "lamp",
            "coffee",
            "volume",
            "brewing",
            "radio",
            "ready",
            "coffee_off"
        ]
    );
    assert_eq!(
        w.ended(),
        vec![("good_morning".to_owned(), "finished".to_owned())]
    );
}

// --- how many paths

#[test]
fn a_document_without_continue_after_waits_for_every_path() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "all",
        json!([
            parallel(
                "both",
                None,
                None,
                json!([[delay("short", 1)], [delay("long", 2)]])
            ),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    w.advance(MINUTE);
    assert!(w.sent().is_empty());
    w.advance(MINUTE);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    let t = w.last_trace("all");
    assert_eq!(t.result, "finished");
    assert_eq!(
        paths(&t, "both"),
        vec![pair(Some("done"), Some("done")), pair(Some("done"), Some("done"))]
    );
    assert_eq!(t.steps[0].note, None);
}

#[test]
fn two_of_three_and_the_third_stopped() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "two",
        json!([
            parallel(
                "paths",
                Some(2),
                Some("stop"),
                json!([
                    [delay("one", 1), on("d_hall_lamp")],
                    [delay("two", 2), on("d_bedside_lamp")],
                    [delay("three", 3), on("d_living_ceiling")]
                ])
            ),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    w.advance(MINUTE);
    assert_eq!(sent_names(&mut w), vec!["d_hall_lamp.onoff.turn_on"]);
    w.advance(MINUTE);
    assert_eq!(
        sent_names(&mut w),
        vec!["d_bedside_lamp.onoff.turn_on", "d_kitchen_light.onoff.turn_on"]
    );
    w.advance(5 * MINUTE);
    assert!(w.sent().is_empty(), "the third path was stopped");
    let t = w.last_trace("two");
    assert_eq!(t.result, "finished");
    assert_eq!(
        paths(&t, "paths"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("done"), Some("done")),
            pair(Some("stopped"), Some("stopped"))
        ]
    );
    assert_eq!(step_result(&t, "paths").as_deref(), Some("done"));
    assert_eq!(step_result(&t, "three").as_deref(), Some("stopped"));
    let step = t.steps.iter().find(|s| s.id == "paths").unwrap();
    assert_eq!(step.paths[2].ended, step.ended);
}

#[test]
fn every_path_given_as_a_number_is_every_path() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "two_of_two",
        json!([
            parallel(
                "both",
                Some(2),
                None,
                json!([[delay("short", 1)], [delay("long", 2)]])
            ),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    w.advance(MINUTE);
    assert!(w.sent().is_empty());
    w.advance(MINUTE);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
}

#[test]
fn a_failed_step_still_ends_its_path() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "failing",
        json!([
            parallel(
                "race",
                Some(1),
                Some("stop"),
                json!([[on("d_hall_lamp")], [delay("slow", 5)]])
            ),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    let lamp = w.sent();
    w.outcome(&lamp[0].op, Outcome::Failed);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    let t = w.last_trace("failing");
    assert_eq!(t.result, "finished_with_problems");
    assert_eq!(
        paths(&t, "race"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("stopped"), Some("stopped"))
        ]
    );
}

// --- what a stopped path leaves

#[test]
fn a_command_already_sent_is_not_undone() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "sent",
        json!([
            parallel(
                "race",
                Some(1),
                Some("stop"),
                json!([[on("d_hall_lamp"), on("d_bedside_lamp")], [{ "id": "soon", "do": "delay", "for": { "duration": "PT1S" } }]])
            ),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    let lamp = w.sent();
    assert_eq!(
        lamp.iter().map(short).collect::<Vec<_>>(),
        vec!["d_hall_lamp.onoff.turn_on"]
    );
    w.advance(SECOND);
    // The lamp's path is stopped while it waits for the outcome: nothing
    // undoes the command, and the path's next step never runs.
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    let t = w.last_trace("sent");
    assert_eq!(t.result, "finished");
    assert_eq!(step_result(&t, "on_d_hall_lamp").as_deref(), Some("stopped"));
    // Its outcome, when it comes, changes nothing.
    w.outcome(&lamp[0].op, Outcome::Confirmed);
    assert!(w.sent().is_empty());
    assert_eq!(w.last_trace("sent"), t);
}

#[test]
fn stopping_a_path_stops_what_it_started() {
    let mut w = World::new(NIGHT);
    w.put(with_n(rule(
        "nested",
        json!([
            parallel(
                "outer",
                Some(1),
                Some("stop"),
                json!([
                    [
                        parallel("inner", Some(1), None, json!([[instant("quick")], [delay("background", 10), on("d_hall_lamp")]])),
                        { "id": "repeat", "do": "repeat", "count": { "number": 3 }, "max": 3, "steps": [delay("later", 5)] },
                        on("d_bedside_lamp")
                    ],
                    [delay("first", 1)]
                ])
            ),
            on("d_kitchen_light")
        ]),
    )));
    press(&mut w);
    w.advance(MINUTE);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    w.advance(30 * MINUTE);
    assert!(w.sent().is_empty(), "the inner background path stopped too");
    let t = w.last_trace("nested");
    assert_eq!(t.result, "finished");
    assert_eq!(
        paths(&t, "outer"),
        vec![
            pair(Some("stopped"), Some("stopped")),
            pair(Some("done"), Some("done"))
        ]
    );
    assert_eq!(
        paths(&t, "inner"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("running"), Some("stopped"))
        ]
    );
    assert_eq!(step_result(&t, "repeat").as_deref(), Some("stopped"));
    assert_eq!(step_result(&t, "later").as_deref(), Some("stopped"));
    assert_eq!(step_result(&t, "background").as_deref(), Some("stopped"));
    assert!(t.steps.iter().all(|s| s.ended.is_some()));
    assert_eq!(w.engine.next_wake(), None, "no timer of a stopped path is left");
}

#[test]
fn a_routine_a_stopped_path_waits_for_stops_with_it() {
    let mut w = World::new(NIGHT);
    w.put(
        json!({ "format": 1, "type": "routine", "id": "slow", "name": "Slow",
                  "steps": [delay("wait", 10), on("d_hall_lamp")] }),
    );
    w.put(rule(
        "calls",
        json!([
            parallel(
                "race",
                Some(1),
                Some("stop"),
                json!([[{ "id": "call", "do": "run_routine", "routine": "slow" }], [delay("first", 1)]])
            ),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    w.advance(MINUTE);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    let r = &w.traces(DocKind::Routine, "slow")[0];
    assert_eq!(r.result, "stopped");
    assert_eq!(
        r.steps[0].note.as_deref(),
        Some("the path that ran it was stopped")
    );
    w.advance(20 * MINUTE);
    assert!(w.sent().is_empty());
    assert_eq!(
        step_result(&w.last_trace("calls"), "call").as_deref(),
        Some("stopped")
    );
}

// --- a path's own stop

#[test]
fn stop_in_a_path_ends_the_run_and_every_path() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "stops",
        json!([
            parallel(
                "both",
                None,
                None,
                json!([[delay("long", 5), on("d_hall_lamp")], [delay("short", 1), { "id": "end", "do": "stop", "reason": "enough" }]])
            ),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    w.advance(MINUTE);
    let t = w.last_trace("stops");
    assert_eq!(t.result, "stopped");
    assert_eq!(
        paths(&t, "both"),
        vec![pair(None, Some("stopped")), pair(None, Some("stopped"))]
    );
    assert_eq!(step_result(&t, "both").as_deref(), Some("stopped"));
    assert_eq!(step_result(&t, "long").as_deref(), Some("stopped"));
    w.advance(10 * MINUTE);
    assert!(w.sent().is_empty());
}

#[test]
fn stop_in_a_background_path_ends_the_run() {
    let mut w = World::new(NIGHT);
    w.put(with_n(rule(
        "background_stop",
        json!([
            parallel(
                "race",
                Some(1),
                None,
                json!([[instant("quick")], [delay("short", 1), { "id": "end", "do": "stop", "error": true }]])
            ),
            delay("main_wait", 5),
            on("d_kitchen_light")
        ]),
    )));
    press(&mut w);
    assert_eq!(
        paths(&w.last_trace("background_stop"), "race"),
        vec![pair(Some("done"), Some("done")), pair(Some("running"), None)]
    );
    w.advance(MINUTE);
    let t = w.last_trace("background_stop");
    assert_eq!(t.result, "error");
    assert_eq!(step_result(&t, "main_wait").as_deref(), Some("error"));
    assert_eq!(
        paths(&t, "race"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("running"), Some("stopped"))
        ]
    );
    w.advance(10 * MINUTE);
    assert!(w.sent().is_empty(), "the main line's delay was abandoned");
}

#[test]
fn a_failure_in_a_background_path_counts_in_the_result() {
    let mut w = World::new(NIGHT);
    w.put(with_n(rule(
        "background_failure",
        json!([
            parallel(
                "race",
                Some(1),
                None,
                json!([[instant("quick")], [delay("short", 1), on("d_hall_lamp")]])
            ),
            on("d_kitchen_light")
        ]),
    )));
    press(&mut w);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    w.advance(MINUTE);
    let lamp = w.sent();
    w.outcome(&lamp[0].op, Outcome::Failed);
    let t = w.last_trace("background_failure");
    assert_eq!(t.result, "finished_with_problems");
}

// --- run modes

fn background_rule(id: &str, mode: Value) -> Value {
    let mut doc = with_n(rule(
        id,
        json!([
            parallel(
                "race",
                Some(1),
                None,
                json!([[instant("quick")], [delay("slow", 10), on("d_hall_lamp")]])
            ),
            on("d_kitchen_light")
        ]),
    ));
    doc["mode"] = mode;
    doc
}

#[test]
fn ignore_drops_a_trigger_while_a_path_finishes() {
    let mut w = World::new(NIGHT);
    w.put(background_rule("ignored", json!({ "kind": "ignore" })));
    press(&mut w);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    press(&mut w);
    let traces = w.traces(DocKind::Rule, "ignored");
    assert_eq!(traces.len(), 2);
    assert_eq!(traces[0].result, "running");
    assert_eq!(traces[1].result, "ignored");
    assert_eq!(
        traces[1].trigger.facts["note"],
        json!("it was still running (mode ignore)")
    );
    w.advance(10 * MINUTE);
    assert_eq!(sent_names(&mut w), vec!["d_hall_lamp.onoff.turn_on"]);
    assert_eq!(w.last_trace("ignored").result, "finished");
    // Once it has ended, a trigger starts a run again.
    press(&mut w);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
}

#[test]
fn restart_stops_the_background_paths_too() {
    let mut w = World::new(NIGHT);
    w.put(background_rule("restarted", json!({ "kind": "restart" })));
    press(&mut w);
    w.confirm_all();
    w.advance(5 * MINUTE);
    press(&mut w);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    let traces = w.traces(DocKind::Rule, "restarted");
    let old = traces.iter().find(|t| t.result == "stopped").unwrap();
    assert_eq!(
        paths(old, "race"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("running"), Some("stopped"))
        ]
    );
    assert_eq!(step_result(old, "slow").as_deref(), Some("stopped"));
    // Only the new run's path turns the lamp on, ten minutes after it began.
    w.advance(6 * MINUTE);
    assert!(w.sent().is_empty());
    w.advance(4 * MINUTE);
    assert_eq!(sent_names(&mut w), vec!["d_hall_lamp.onoff.turn_on"]);
}

#[test]
fn queue_waits_for_the_last_path() {
    let mut w = World::new(NIGHT);
    w.put(background_rule("queued", json!({ "kind": "queue" })));
    press(&mut w);
    w.confirm_all();
    press(&mut w);
    assert!(w.sent().is_empty(), "the second run waits in the queue");
    w.advance(10 * MINUTE);
    assert_eq!(
        sent_names(&mut w),
        vec!["d_hall_lamp.onoff.turn_on", "d_kitchen_light.onoff.turn_on"]
    );
    let traces = w.traces(DocKind::Rule, "queued");
    assert_eq!(traces[0].result, "running");
    assert_eq!(traces[1].result, "finished");
}

#[test]
fn parallel_counts_a_run_whose_paths_still_run() {
    let mut w = World::new(NIGHT);
    w.put(background_rule(
        "side_by_side",
        json!({ "kind": "parallel", "max": 1 }),
    ));
    press(&mut w);
    w.confirm_all();
    press(&mut w);
    let traces = w.traces(DocKind::Rule, "side_by_side");
    assert_eq!(traces[1].result, "ignored");
    assert_eq!(
        traces[1].trigger.facts["note"],
        json!("1 runs were already in progress (mode parallel)")
    );
}

#[test]
fn a_routine_waited_for_ends_with_its_background_paths() {
    let mut w = World::new(NIGHT);
    let mut routine = background_rule("unused", json!({ "kind": "ignore" }));
    routine = json!({ "format": 1, "type": "routine", "id": "morning", "name": "Morning",
                      "variables": routine["variables"], "steps": routine["then"] });
    w.put(routine);
    w.put(rule(
        "caller",
        json!([{ "id": "call", "do": "run_routine", "routine": "morning" }, on("d_bedside_lamp")]),
    ));
    press(&mut w);
    assert_eq!(sent_names(&mut w), vec!["d_kitchen_light.onoff.turn_on"]);
    w.advance(10 * MINUTE);
    assert_eq!(
        sent_names(&mut w),
        vec!["d_hall_lamp.onoff.turn_on", "d_bedside_lamp.onoff.turn_on"]
    );
    assert_eq!(w.last_trace("caller").result, "finished");
}

// --- the check

#[test]
fn the_check_refuses_what_cannot_be() {
    let mut w = World::new(NIGHT);
    let two = json!([[delay("a", 1)], [delay("c", 1)]]);
    let p = w.refused(rule(
        "too_many",
        json!([parallel("p", Some(3), None, two.clone())]),
    ));
    assert!(
        has(&p, "/then/0/continue_after", ProblemCode::OutOfRange),
        "{p:#?}"
    );
    let p = w.refused(rule(
        "others_alone",
        json!([parallel("p", None, Some("stop"), two.clone())]),
    ));
    assert!(has(&p, "/then/0/others", ProblemCode::Shape), "{p:#?}");
    let p = w.refused(rule(
        "others_for_all",
        json!([parallel("p", Some(2), Some("finish"), two.clone())]),
    ));
    assert!(has(&p, "/then/0/others", ProblemCode::Shape), "{p:#?}");
    let p = w.refused(rule("zero", json!([parallel("p", Some(0), None, two.clone())])));
    assert!(has(&p, "/then/0/continue_after", ProblemCode::Shape), "{p:#?}");
    let p = w.refused(rule(
        "word",
        json!([parallel("p", Some(1), Some("abandon"), two.clone())]),
    ));
    assert!(has(&p, "/then/0/others", ProblemCode::Shape), "{p:#?}");
    w.put(rule("fine", json!([parallel("p", Some(1), Some("finish"), two)])));
}

// --- dry runs, replays, restarts

#[test]
fn a_dry_run_stops_no_path() {
    let mut w = World::new(NIGHT);
    add_alarm(&mut w);
    w.put(example("arm-once-the-door-is-closed.rule.json"));
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    w.engine
        .run_now(
            &w.home,
            w.now,
            DocKind::Rule,
            "arm_once_the_door_is_closed",
            None,
            true,
            Cause::new(CauseBy::Person, "u_amy"),
        )
        .unwrap();
    w.collect();
    assert!(w.sent().is_empty());
    let t = w.last_trace("arm_once_the_door_is_closed");
    assert!(t.dry);
    assert_eq!(t.result, "finished");
    assert_eq!(
        paths(&t, "door_or_answer"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("running"), Some("done"))
        ]
    );
    let par = t.steps.iter().find(|s| s.id == "door_or_answer").unwrap();
    assert!(
        par.note.as_deref().unwrap().contains("it stopped none"),
        "{par:?}"
    );
    assert_eq!(step_result(&t, "ask").as_deref(), Some("dry"));
    assert_eq!(step_result(&t, "arm").as_deref(), Some("dry"));
}

#[test]
fn a_replay_races_in_the_periods_own_time() {
    let mut w = World::new(NIGHT);
    w.engine = Engine::for_replay(Limits::default());
    add_alarm(&mut w);
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    w.put(rule(
        "replayed",
        json!([
            parallel(
                "race",
                Some(1),
                Some("stop"),
                json!([
                    [{ "id": "closed", "do": "wait_until", "expr": { "op": "eq", "args": [{ "value": { "device": "d_front_door", "part": "main", "capability": "contact", "value": "open" } }, { "bool": false }] }, "timeout": "PT30M" }],
                    [delay("late", 10), on("d_hall_lamp")]
                ])
            ),
            on("d_kitchen_light")
        ]),
    ));
    press(&mut w);
    w.advance(3 * MINUTE);
    w.change("d_front_door", "main", "contact", "open", Data::Bool(false));
    w.advance(30 * MINUTE);
    assert!(w.sent().is_empty(), "a replay sends nothing");
    let t = &w.engine.take_traces(DocKind::Rule, "replayed")[0];
    assert_eq!(t.result, "finished");
    assert_eq!(
        paths(t, "race"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("stopped"), Some("stopped"))
        ]
    );
    let kitchen = t.steps.iter().find(|s| s.id == "on_d_kitchen_light").unwrap();
    assert_eq!(kitchen.result.as_deref(), Some("dry"));
    assert_eq!(kitchen.started - t.started, 3 * MINUTE);
    assert!(t.steps.iter().all(|s| s.id != "on_d_hall_lamp"));
}

#[test]
fn a_path_finishing_in_the_background_goes_on_after_a_restart() {
    let mut w = World::new(NIGHT);
    let doc = background_rule("kept", json!({ "kind": "ignore" }));
    w.put(doc.clone());
    press(&mut w);
    w.confirm_all();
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
    after.advance(MINUTE);
    assert_eq!(sent_names(&mut after), vec!["d_hall_lamp.onoff.turn_on"]);
    let t = after.last_trace("kept");
    assert_eq!(t.result, "finished");
    assert_eq!(
        paths(&t, "race"),
        vec![
            pair(Some("done"), Some("done")),
            pair(Some("running"), Some("done"))
        ]
    );
}

#[test]
fn a_run_kept_before_paths_could_go_on_early_still_resumes() {
    // A saved run from before: the wait has no `of` or `stop`, the paths no lane.
    let mut w = World::new(NIGHT);
    let doc = rule(
        "old",
        json!([
            parallel(
                "both",
                None,
                None,
                json!([[delay("short", 1)], [delay("long", 2)]])
            ),
            on("d_kitchen_light")
        ]),
    );
    w.put(doc.clone());
    press(&mut w);
    let mut saved = w.engine.save_runs();
    for f in saved["runs"][0]["fibers"].as_array_mut().unwrap() {
        f.as_object_mut().unwrap().remove("lane");
        if let Some(c) = f["wait"].get_mut("Children") {
            let c = c.as_object_mut().unwrap();
            c.remove("of");
            c.remove("stop");
        }
    }
    let mut after = World::new(NIGHT);
    after.home = w.home.clone();
    after.engine.load(doc, &after.home, after.now);
    after.engine.recheck_all(&after.home, after.now);
    assert_eq!(after.engine.restore_runs(&saved, &after.home, after.now), 1);
    after.advance(MINUTE);
    assert!(after.sent().is_empty());
    after.advance(MINUTE);
    assert_eq!(sent_names(&mut after), vec!["d_kitchen_light.onoff.turn_on"]);
    assert_eq!(after.last_trace("old").result, "finished");
}

// --- a path that waits for another

/// A `set` in one path wakes a `wait_until` on that variable in another path
/// at once, not only when the wait's limit runs out.
#[test]
fn a_set_in_one_path_wakes_a_wait_in_another() {
    let mut w = World::new(NIGHT);
    let mut doc = rule(
        "linked",
        json!([parallel(
            "both",
            None,
            None,
            json!([
                [delay("slow", 5), { "id": "mark", "do": "set", "variable": "reached", "value": { "bool": true } }],
                [
                    { "id": "meet", "do": "wait_until", "expr": { "op": "eq", "args": [{ "var": "reached" }, { "bool": true }] }, "timeout": "PT1H" },
                    on("d_hall_lamp")
                ]
            ])
        )]),
    );
    doc["variables"] = json!([{ "name": "reached", "type": "boolean", "initial": { "bool": false } }]);
    w.put(doc);
    press(&mut w);
    w.advance(4 * MINUTE);
    assert!(w.sent().is_empty());
    w.advance(MINUTE + SECOND);
    assert_eq!(sent_names(&mut w), vec!["d_hall_lamp.onoff.turn_on"]);
    let t = w.last_trace("linked");
    assert_eq!(t.result, "finished");
    assert_eq!(step_result(&t, "meet").as_deref(), Some("held"));
}
