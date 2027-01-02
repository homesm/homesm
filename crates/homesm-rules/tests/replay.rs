//! The engine of a replay: runs follow their modes and wait in the time the
//! inputs bring, and nothing is sent; traces are taken oldest first.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::MINUTE;
use homesm_rules::{DocKind, Engine, Limits, Output};

const NIGHT: &str = "2026-11-07T20:00:00Z";

fn replaying() -> World {
    let mut w = World::new(NIGHT);
    w.engine = Engine::for_replay(Limits::default());
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    w.preset(
        "d_hall_motion",
        "main",
        "illuminance_measurement",
        "illuminance",
        Data::Number(12.0),
    );
    w.put(example("hall-light-at-night.rule.json"));
    w
}

#[test]
fn nothing_is_sent_and_waits_pass_in_the_inputs_time() {
    let mut w = replaying();
    w.change("d_hall_motion", "main", "occupancy", "occupied", Data::Bool(true));
    assert!(w.sent().is_empty(), "a replay sends nothing");
    assert!(
        !w.log.iter().any(|o| matches!(o, Output::Notify { .. })),
        "nor notifies"
    );
    // The wait for an empty hall waits, as a live run does.
    let running = w.engine.traces(DocKind::Rule, "hall_light_at_night");
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].result, "running");
    assert!(running[0].replay);
    let on = &running[0].steps[0];
    assert_eq!(on.result.as_deref(), Some("dry"));
    assert!(
        on.note
            .as_deref()
            .unwrap()
            .starts_with("would send level.set_level("),
        "{on:?}"
    );
    w.change(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    w.advance(6 * MINUTE);
    let done = w.engine.take_traces(DocKind::Rule, "hall_light_at_night");
    assert_eq!(done.len(), 1);
    let t = &done[0];
    assert_eq!(t.result, "finished");
    assert!(t.replay);
    let results: Vec<&str> = t
        .steps
        .iter()
        .map(|s| s.result.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(results, vec!["dry", "held", "dry"]);
    // The lamps go off five minutes after the hall emptied.
    assert_eq!(t.steps[2].started - t.steps[1].started, 5 * MINUTE);
    assert!(
        w.engine
            .take_traces(DocKind::Rule, "hall_light_at_night")
            .is_empty()
    );
}

#[test]
fn a_condition_that_does_not_hold_is_a_trace_without_steps() {
    let mut w = replaying();
    w.change(
        "d_hall_motion",
        "main",
        "illuminance_measurement",
        "illuminance",
        Data::Number(400.0),
    );
    w.change("d_hall_motion", "main", "occupancy", "occupied", Data::Bool(true));
    let t = w.engine.take_traces(DocKind::Rule, "hall_light_at_night");
    assert_eq!(t.len(), 1);
    assert!(t[0].steps.is_empty());
    assert_eq!(t[0].condition.as_ref().unwrap().result, Some(false));
    assert!(t[0].replay);
}

#[test]
fn it_follows_what_the_rule_reads() {
    let w = replaying();
    let watched = w.engine.watched();
    assert!(watched.values.contains(&(
        "d_hall_motion".into(),
        "main".into(),
        "occupancy".into(),
        "occupied".into()
    )));
}
