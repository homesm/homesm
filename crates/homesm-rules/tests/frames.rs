//! Frames: named, coloured boxes around steps for the Flow view; runs
//! ignore them, and the format keeps them to the document's own steps.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_rules::ProblemCode;
use serde_json::{Value, json};

fn rule() -> Value {
    json!({ "format": 1, "type": "rule", "id": "framed", "name": "Framed", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [
            { "id": "on", "do": "command", "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" },
            { "id": "check", "do": "if", "branches": [{ "when": { "bool": true }, "then": [
                { "id": "inner", "do": "command", "target": { "device": "d_kitchen_light", "part": "main" }, "capability": "onoff", "command": "turn_on" }
            ] }] }
        ] })
}

#[test]
fn frames_are_kept_and_change_nothing_in_a_run() {
    let mut w = World::new("2026-11-10T09:00:00Z");
    let mut r = rule();
    r["frames"] = json!([{ "title": "Lights", "color": "blue", "steps": ["on", "inner", "on"] }]);
    let saved = serde_json::to_value(w.put(r)).unwrap();
    assert_eq!(
        saved["frames"],
        json!([{ "title": "Lights", "color": "blue", "steps": ["on", "inner"] }])
    );
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(w.confirm_all().len(), 2);
}

#[test]
fn a_frame_names_its_own_steps_with_a_title_and_a_colour() {
    let mut w = World::new("2026-11-10T09:00:00Z");
    for (bad, at) in [
        (
            json!([{ "title": "", "color": "blue", "steps": ["on"] }]),
            "/frames/0/title",
        ),
        (
            json!([{ "title": "x".repeat(41), "color": "blue", "steps": ["on"] }]),
            "/frames/0/title",
        ),
        (
            json!([{ "title": "A", "color": "pink", "steps": ["on"] }]),
            "/frames/0/color",
        ),
        (
            json!([{ "title": "A", "color": "red", "steps": [] }]),
            "/frames/0/steps",
        ),
        (
            json!([{ "title": "A", "color": "red", "steps": ["nowhere"] }]),
            "/frames/0/steps/0",
        ),
        (
            json!([{ "title": "A", "color": "red", "steps": ["on"], "size": 3 }]),
            "/frames/0/size",
        ),
        (
            json!(
                (0..21)
                    .map(|_| json!({ "title": "A", "color": "red", "steps": ["on"] }))
                    .collect::<Vec<_>>()
            ),
            "/frames",
        ),
    ] {
        let mut r = rule();
        r["frames"] = bad;
        let p = w.refused(r);
        assert!(has(&p, at, ProblemCode::Shape), "{at}: {p:?}");
    }
}
