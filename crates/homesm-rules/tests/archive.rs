//! A rule in the archive: off, never turned on, not run by hand.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::{Cause, CauseBy};
use homesm_rules::{DocKind, Output};
use serde_json::{Value, json};

const DAY: &str = "2026-11-10T09:00:00Z";

fn wake_up(enabled: bool, archived: bool) -> Value {
    let mut d = json!({ "format": 1, "type": "rule", "id": "wake_up", "name": "Wake up", "enabled": enabled,
        "when": [{ "id": "t", "kind": "time", "at": "07:00" }],
        "then": [{ "id": "on", "do": "command", "target": { "device": "d_bedside_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" }] });
    if archived {
        d["archived"] = json!(true);
    }
    d
}

fn holiday_over() -> Value {
    json!({ "format": 1, "type": "rule", "id": "holiday_over", "name": "Holiday over", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "sw", "do": "switch_rule", "rule": "wake_up", "on": true }] })
}

#[test]
fn an_archived_rule_stays_off_and_does_not_run() {
    let mut w = World::new(DAY);
    // Archived and on at once is refused.
    let p = w.refused(wake_up(true, true));
    assert!(p.iter().any(|x| x.at.ends_with("/enabled")), "{p:?}");
    w.put(wake_up(false, true));
    w.put(holiday_over());
    // Another rule does not turn it on.
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(
        w.last_trace("holiday_over").steps[0].result.as_deref(),
        Some("archived")
    );
    assert!(!w.log.iter().any(|o| matches!(o, Output::SwitchRule { .. })));
    // Not by hand; a dry run is.
    let amy = Cause::new(CauseBy::Person, "u_amy");
    let e = w
        .engine
        .run_now(&w.home, w.now, DocKind::Rule, "wake_up", None, false, amy.clone())
        .unwrap_err();
    assert!(e.contains("archived"), "{e}");
    assert!(
        w.engine
            .run_now(&w.home, w.now, DocKind::Rule, "wake_up", None, true, amy)
            .is_ok()
    );
    // Its time comes and goes.
    w.advance_to("2026-11-11T07:30:00Z");
    assert!(w.engine.traces(DocKind::Rule, "wake_up").iter().all(|t| t.dry));
    // Out of the archive it is off until turned on, and then turned on as before.
    w.put(wake_up(false, false));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(
        w.last_trace("holiday_over").steps[0].result.as_deref(),
        Some("done")
    );
}
