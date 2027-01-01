//! Values in a text setting ("pills"): words and values joined into one
//! text when the step runs, as the editor writes them:
//! `join([words, value, words], "")`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use serde_json::json;

#[test]
fn a_text_setting_is_its_words_and_values_joined() {
    let mut w = World::new("2026-11-10T09:00:00Z");
    w.preset(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(21.5),
    );
    w.put(json!({ "format": 1, "type": "rule", "id": "note_temp", "name": "Note the temperature", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "note", "do": "command", "target": { "device": "d_note", "part": "main" }, "capability": "text", "command": "set_text",
            "args": { "text": { "op": "join", "args": [
                { "list": [{ "text": "Living room " }, { "value": { "device": "d_living_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" } }] },
                { "text": "" }
            ] } } }] }));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let Some(Data::Text(t)) = sent[0].args.get("text") else {
        panic!("{:?}", sent[0].args)
    };
    assert!(t.starts_with("Living room 21.5"), "{t}");
}
