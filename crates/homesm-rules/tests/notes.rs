//! A person's note on a step: kept with the document, changing nothing,
//! and at most 500 characters.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use serde_json::{Value, json};

const NIGHT: &str = "2026-11-07T20:00:00Z";

fn rule(note: &str) -> Value {
    json!({ "format": 1, "type": "rule", "id": "noted", "name": "noted", "enabled": true,
            "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
            "then": [{ "id": "on", "do": "command", "note": note, "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" }] })
}

#[test]
fn a_note_is_kept_and_changes_nothing() {
    let mut w = World::new(NIGHT);
    let d = w.put(rule("The hall is dark in the evening."));
    let back = serde_json::to_value(&d).unwrap();
    assert_eq!(back["then"][0]["note"], json!("The hall is dark in the evening."));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(
        w.confirm_all().iter().map(short).collect::<Vec<_>>(),
        vec!["d_hall_lamp.onoff.turn_on"]
    );
}

#[test]
fn a_note_is_at_most_500_characters() {
    let mut w = World::new(NIGHT);
    let problems = w.refused(rule(&"x".repeat(501)));
    assert!(problems.iter().any(|p| p.at == "/then/0/note"), "{problems:#?}");
}
