//! Lists and the machine HomeSM runs on in rules: a list's events with the
//! item's text (`trigger.item`), its commands as steps, and the machine's
//! values in conditions, with the examples that use them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::MINUTE;
use homesm_rules::{DeviceInfo, Output, PartInfo, ProblemCode};
use serde_json::json;

/// The test home with a to-do list, a washing machine and this machine.
fn world(at: &str) -> World {
    let mut w = World::new(at);
    w.home.add(
        "d_to_do",
        "To do",
        "list",
        "p_home",
        vec![cap("list", &["open", "due"])],
    );
    w.home.add(
        "d_washing_machine",
        "Washing machine",
        "plug",
        "p_kitchen",
        vec![cap("onoff", &["on"]), cap("power_measurement", &["power"])],
    );
    w.home.devices.insert(
        "d_this_machine".into(),
        DeviceInfo {
            id: "d_this_machine".into(),
            name: "SMHUB".into(),
            kind: "computer".into(),
            place: None,
            parts: vec![
                PartInfo {
                    id: "main".into(),
                    kind: None,
                    capabilities: vec![
                        cap("processor", &["usage"]),
                        cap("memory", &["used", "total", "usage"]),
                    ],
                },
                PartInfo {
                    id: "data".into(),
                    kind: None,
                    capabilities: vec![cap("storage", &["free", "used", "total", "usage"])],
                },
            ],
            online: true,
            firmware_too_old: false,
        },
    );
    w
}

#[test]
fn the_examples_check_against_the_home() {
    let mut w = world("2026-11-07T12:00:00Z");
    for name in [
        "to-do-due.rule.json",
        "washing-to-do.rule.json",
        "space-running-out.rule.json",
    ] {
        let doc = w.put(example(name));
        assert!(
            w.engine.state(doc.kind(), doc.id()).unwrap().problems.is_empty(),
            "{name}"
        );
    }
}

#[test]
fn an_item_falling_due_is_said_with_its_text() {
    let mut w = world("2026-11-07T12:00:00Z");
    w.put(example("to-do-due.rule.json"));
    w.event(
        "d_to_do",
        "main",
        "list",
        "item_due",
        &[("text", Data::Text("Pay the electricity bill".into()))],
    );
    let n = w.notifications();
    let Output::Notify { title, message, .. } = &n[0] else {
        panic!()
    };
    assert_eq!(title.as_deref(), Some("To do"));
    assert_eq!(message, "Pay the electricity bill is due now.");
    // Another list event does not start it.
    w.event(
        "d_to_do",
        "main",
        "list",
        "item_added",
        &[("text", Data::Text("Milk".into()))],
    );
    assert_eq!(w.notifications().len(), 1);
}

#[test]
fn a_rule_adds_an_item_when_the_washing_is_done() {
    let mut w = world("2026-11-07T12:00:00Z");
    w.put(example("washing-to-do.rule.json"));
    w.change(
        "d_washing_machine",
        "main",
        "power_measurement",
        "power",
        Data::Number(400.0),
    );
    w.change(
        "d_washing_machine",
        "main",
        "power_measurement",
        "power",
        Data::Number(2.0),
    );
    assert!(w.sent().is_empty(), "not before it has lasted 3 minutes");
    w.advance(3 * MINUTE);
    let sent = w.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(short(&sent[0]), "d_to_do.list.add");
    assert_eq!(
        sent[0].args.get("text"),
        Some(&Data::Text("Hang out the washing".into()))
    );
    assert_eq!(sent[0].args.get("due_in"), Some(&Data::Text("PT1H".into())));
}

#[test]
fn free_space_is_compared_in_any_unit_of_data() {
    let mut w = world("2026-11-07T12:00:00Z");
    w.put(example("space-running-out.rule.json"));
    w.change("d_this_machine", "data", "storage", "free", Data::Number(5e9));
    w.change("d_this_machine", "data", "storage", "free", Data::Number(4e8));
    w.advance(10 * MINUTE);
    let n = w.notifications();
    assert_eq!(n.len(), 1, "{n:?}");
    let Output::Notify { message, .. } = &n[0] else {
        panic!()
    };
    assert!(message.starts_with("The data folder has "), "{message}");
}

#[test]
fn the_item_needs_an_event_of_a_list() {
    let mut w = world("2026-11-07T12:00:00Z");
    let notify = json!([{ "id": "tell", "do": "notify", "to": "everyone",
        "message": [{ "expr": { "trigger": "item" } }] }]);
    let p = w.refused(json!({
        "format": 1, "type": "rule", "id": "r", "name": "R", "enabled": true,
        "when": [{ "id": "press", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" },
                   "capability": "button", "event": "pressed" }],
        "then": notify,
    }));
    assert!(
        p.iter()
            .any(|x| x.at.starts_with("/then/0/message/0/expr") && x.code == ProblemCode::UnknownId),
        "{p:#?}"
    );
    // With a list's event it checks, and data can match the text.
    w.put(json!({
        "format": 1, "type": "rule", "id": "r", "name": "R", "enabled": true,
        "when": [{ "id": "done", "kind": "event", "target": { "device": "d_to_do", "part": "main" },
                   "capability": "list", "event": "item_done", "data": { "text": { "text": "Milk" } } }],
        "then": notify,
    }));
    w.event(
        "d_to_do",
        "main",
        "list",
        "item_done",
        &[("text", Data::Text("Bread".into()))],
    );
    assert!(w.notifications().is_empty());
    w.event(
        "d_to_do",
        "main",
        "list",
        "item_done",
        &[("text", Data::Text("Milk".into()))],
    );
    let n = w.notifications();
    let Output::Notify { message, .. } = &n[0] else {
        panic!()
    };
    assert_eq!(message, "Milk");
}
