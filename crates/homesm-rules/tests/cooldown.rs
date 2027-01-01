//! A rule's cooldown: its triggers start it at most once in that long; a
//! start that comes sooner is left out, and its trace says when it last ran.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::time::MINUTE;
use homesm_base::{Cause, CauseBy};
use homesm_rules::DocKind;
use serde_json::json;

const NIGHT: &str = "2026-11-07T20:00:00Z";

fn press(w: &mut World) {
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
}

#[test]
fn a_rule_runs_at_most_once_in_its_cooldown() {
    let mut w = World::new(NIGHT);
    w.put(json!({ "format": 1, "type": "rule", "id": "calm", "name": "calm", "enabled": true, "cooldown": "PT10M",
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "on", "do": "command", "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" }] }));
    press(&mut w);
    assert_eq!(w.confirm_all().len(), 1);
    w.advance(3 * MINUTE);
    press(&mut w);
    assert!(w.sent().is_empty());
    let t = w.last_trace("calm");
    assert_eq!(t.result, "ignored");
    // Running it now is not held back.
    w.engine
        .run_now(
            &w.home,
            w.now,
            DocKind::Rule,
            "calm",
            None,
            false,
            Cause::new(CauseBy::Person, "u_amy"),
        )
        .unwrap();
    w.collect();
    assert_eq!(w.confirm_all().len(), 1);
    w.advance(11 * MINUTE);
    press(&mut w);
    assert_eq!(w.confirm_all().len(), 1);
}
