//! A trigger on every part of a kind in a place ("any window opens"), each
//! part with a `for` of its own; the names of a group's matching parts; and
//! the operations on text and lists.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::MINUTE;
use homesm_rules::{Output, ProblemCode};
use serde_json::{Value, json};

const DAY: &str = "2026-11-10T09:00:00Z";

/// Two windows besides the front door: one in the kitchen, one in the bedroom.
fn world() -> World {
    let mut w = World::new(DAY);
    w.home.add(
        "d_kitchen_window",
        "Kitchen window",
        "contact_sensor",
        "p_kitchen",
        vec![cap("contact", &["open"])],
    );
    w.home.add(
        "d_bedroom_window",
        "Bedroom window",
        "contact_sensor",
        "p_bedroom",
        vec![cap("contact", &["open"])],
    );
    for d in ["d_front_door", "d_kitchen_window", "d_bedroom_window"] {
        w.preset(d, "main", "contact", "open", Data::Bool(false));
    }
    w
}

fn open(w: &mut World, d: &str, open: bool) {
    w.change(d, "main", "contact", "open", Data::Bool(open));
}

fn any_open(hold: Option<&str>) -> Value {
    let mut t = json!({ "id": "opened", "kind": "value_changes",
        "value": { "place": "p_home", "kind": "contact_sensor", "include_inner_places": true, "capability": "contact", "value": "open" },
        "to": { "bool": true } });
    if let Some(h) = hold {
        t["for"] = json!(h);
    }
    json!({ "format": 1, "type": "rule", "id": "airing", "name": "Airing", "enabled": true, "mode": { "kind": "parallel" },
        "when": [t],
        "then": [{ "id": "tell", "do": "notify", "to": "everyone", "message": [
            { "expr": { "trigger": "device" } }, { "text": " is open. Open now: " },
            { "expr": { "op": "join", "args": [{ "names": { "place": "p_home", "kind": "contact_sensor", "include_inner_places": true }, "capability": "contact", "value": "open" }] } }
        ] }] })
}

fn messages(w: &World) -> Vec<String> {
    w.notifications()
        .into_iter()
        .filter_map(|o| match o {
            Output::Notify { message, .. } => Some(message),
            _ => None,
        })
        .collect()
}

#[test]
fn any_part_of_a_group_fires_it_and_the_run_knows_which() {
    let mut w = world();
    w.put(any_open(None));
    open(&mut w, "d_bedroom_window", true);
    assert_eq!(messages(&w), ["Bedroom window is open. Open now: Bedroom window"]);
    open(&mut w, "d_kitchen_window", true);
    assert_eq!(
        messages(&w)[1],
        "Kitchen window is open. Open now: Bedroom window, Kitchen window"
    );
    assert_eq!(
        w.last_trace("airing").trigger.facts["device"],
        json!("d_kitchen_window")
    );
    // A part of another kind, or outside the place, is not one of it.
    w.change("d_hall_motion", "main", "occupancy", "occupied", Data::Bool(true));
    assert_eq!(messages(&w).len(), 2);
}

#[test]
fn each_part_counts_its_own_for() {
    let mut w = world();
    w.put(any_open(Some("PT10M")));
    open(&mut w, "d_kitchen_window", true);
    w.advance(4 * MINUTE);
    open(&mut w, "d_bedroom_window", true);
    w.advance(4 * MINUTE);
    // The front door opens and closes again within its ten minutes.
    open(&mut w, "d_front_door", true);
    w.advance(MINUTE);
    open(&mut w, "d_front_door", false);
    assert!(messages(&w).is_empty());
    w.advance(MINUTE); // the kitchen window: 10 min
    assert_eq!(
        messages(&w),
        ["Kitchen window is open. Open now: Bedroom window, Kitchen window"]
    );
    open(&mut w, "d_bedroom_window", false); // closed at 6 of its 10 min
    w.advance(20 * MINUTE);
    assert_eq!(messages(&w).len(), 1);
}

#[test]
fn a_group_counts_again_after_a_restart() {
    let mut w = world();
    open(&mut w, "d_kitchen_window", true);
    w.advance(3 * MINUTE);
    // The rule arrives while the window is already open: its 10 min count from when it opened.
    w.put(any_open(Some("PT10M")));
    w.advance(6 * MINUTE);
    assert!(messages(&w).is_empty());
    w.advance(MINUTE);
    assert_eq!(messages(&w).len(), 1);
}

#[test]
fn only_a_trigger_watches_a_group_value() {
    let mut w = world();
    let p = w.refused(json!({ "format": 1, "type": "rule", "id": "x", "name": "x", "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": "08:00" }],
        "if": { "value": { "place": "p_home", "kind": "contact_sensor", "capability": "contact", "value": "open" } },
        "then": [{ "id": "s", "do": "stop" }] }));
    assert!(has(&p, "/if/value", ProblemCode::Shape), "{p:?}");
    let p = w.refused(json!({ "format": 1, "type": "rule", "id": "x", "name": "x", "enabled": true,
        "when": [{ "id": "t", "kind": "value_changes", "value": { "place": "p_nowhere", "kind": "contact_sensor", "capability": "contact", "value": "shut" } }],
        "then": [{ "id": "s", "do": "stop" }] }));
    assert!(has(&p, "/when/0/value/place", ProblemCode::UnknownId), "{p:?}");
    assert!(has(&p, "/when/0/value/value", ProblemCode::UnknownId), "{p:?}");
}

#[test]
fn text_and_lists() {
    let mut w = world();
    let say = |e: Value| json!([{ "expr": e }]);
    let t = |s: &str| json!({ "text": s });
    let list = json!({ "list": [{ "text": "Amy" }, { "text": "Ben" }] });
    let cases = [
        (
            json!({ "op": "contains", "args": [t("Night shift at 22:00"), t("NIGHT SHIFT")] }),
            "yes",
        ),
        (
            json!({ "op": "contains", "args": [list.clone(), t("Ben")] }),
            "yes",
        ),
        (
            json!({ "op": "starts_with", "args": [t("Holiday: Easter"), t("holiday")] }),
            "yes",
        ),
        (
            json!({ "op": "ends_with", "args": [t("Holiday: Easter"), t("Christmas")] }),
            "no",
        ),
        (json!({ "op": "upper", "args": [t("ok")] }), "OK"),
        (json!({ "op": "lower", "args": [t("OK")] }), "ok"),
        (json!({ "op": "length", "args": [list.clone()] }), "2"),
        (
            json!({ "op": "join", "args": [list.clone(), t(" and ")] }),
            "Amy and Ben",
        ),
        (json!({ "op": "join", "args": [list] }), "Amy, Ben"),
    ];
    let steps: Vec<Value> = cases
        .iter()
        .enumerate()
        .map(|(i, (e, _))| json!({ "id": format!("s{i}"), "do": "notify", "to": "everyone", "message": say(e.clone()) }))
        .collect();
    w.put(json!({ "format": 1, "type": "rule", "id": "words", "name": "Words", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": steps }));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let want: Vec<&str> = cases.iter().map(|(_, s)| *s).collect();
    assert_eq!(messages(&w), want);
    // Their arguments are checked when the rule is saved.
    let p = w.refused(
        json!({ "format": 1, "type": "rule", "id": "x", "name": "x", "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": "08:00" }],
        "if": { "op": "starts_with", "args": [{ "number": 3 }, { "text": "x" }] },
        "then": [{ "id": "s", "do": "stop" }] }),
    );
    assert!(has(&p, "/if/args/0", ProblemCode::WrongType), "{p:?}");
}
