//! Zones for people in rules (docs/contracts/rules.md, "When: triggers"):
//! a presence trigger whose place is a zone fires when a person comes into
//! it or leaves it, the first and the last of them counted among the people
//! whose presence is known; a trigger of the home's place does not hear
//! zones, nor a zone's the home; `person_at` reads the home or a zone; and
//! the check refuses a zone the home does not have and sleep at a zone.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_rules::ProblemCode;
use serde_json::{Value, json};

const MORNING: &str = "2026-11-12T07:30:00Z";

fn lamp(id: &str) -> Value {
    json!({ "id": id, "do": "command", "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" })
}

fn on_zone(id: &str, who: Value, which: Option<&str>, change: &str, place: &str) -> Value {
    let mut t = json!({ "id": "t", "kind": "presence", "who": who, "change": change, "place": place });
    if let Some(w) = which {
        t["which"] = json!(w);
    }
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "when": [t], "then": [lamp("on")] })
}

#[test]
fn a_zone_trigger_hears_its_zone_and_nothing_else() {
    let mut w = World::new(MORNING);
    w.put(on_zone("work", json!(["u_amy"]), None, "arrives", "z_work"));
    w.put(on_zone("home", json!(["u_amy"]), None, "arrives", "p_home"));
    w.presence("u_amy", false);
    assert!(w.confirm_all().is_empty(), "leaving home is no arrival at work");
    w.zone("u_amy", Some("z_school"));
    assert!(w.confirm_all().is_empty(), "another zone");
    w.zone("u_amy", Some("z_work"));
    assert_eq!(w.confirm_all().len(), 1, "at work");
    let t = w.last_trace("work");
    assert_eq!(t.trigger.facts["zone"], json!("z_work"));
    assert_eq!(t.trigger.facts["person"], json!("u_amy"));
    w.presence("u_amy", true);
    assert_eq!(w.confirm_all().len(), 1, "the home's trigger, not work's");
    assert_eq!(w.last_trace("home").trigger.id.as_deref(), Some("t"));
}

#[test]
fn leaving_a_zone_fires_and_the_last_one_counts_once() {
    let mut w = World::new(MORNING);
    w.put(on_zone(
        "left",
        json!("anyone"),
        Some("last"),
        "leaves",
        "z_school",
    ));
    w.zone("u_amy", Some("z_school"));
    w.zone("u_ben", Some("z_school"));
    assert!(w.confirm_all().is_empty());
    w.zone("u_amy", None);
    assert!(w.confirm_all().is_empty(), "Ben is still there");
    w.zone("u_ben", Some("z_work"));
    assert_eq!(w.confirm_all().len(), 1, "the last one left school");
}

#[test]
fn the_first_to_arrive_at_a_zone() {
    let mut w = World::new(MORNING);
    w.put(on_zone(
        "first",
        json!("anyone"),
        Some("first"),
        "arrives",
        "z_work",
    ));
    w.zone("u_amy", Some("z_work"));
    assert_eq!(w.confirm_all().len(), 1);
    w.zone("u_ben", Some("z_work"));
    assert!(w.confirm_all().is_empty(), "Amy was there first");
}

#[test]
fn everyone_at_a_zone_is_the_last_of_the_residents() {
    let mut w = World::new(MORNING);
    w.put(on_zone("all", json!("everyone"), None, "arrives", "z_work"));
    w.zone("u_amy", Some("z_work"));
    assert!(w.confirm_all().is_empty(), "Ben is not there yet");
    w.zone("u_ben", Some("z_work"));
    assert_eq!(w.confirm_all().len(), 1);
}

#[test]
fn person_at_reads_the_home_and_a_zone() {
    let mut w = World::new(MORNING);
    w.put(json!({ "format": 1, "type": "rule", "id": "at_work", "name": "At work", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "if": { "fn": "person_at", "args": [{ "person": "u_amy" }, { "place": "z_work" }] },
        "then": [lamp("on")] }));
    w.put(json!({ "format": 1, "type": "rule", "id": "at_home", "name": "At home", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "if": { "fn": "person_at", "args": [{ "person": "u_amy" }, { "place": "p_home" }] },
        "then": [lamp("on")] }));
    let press = |w: &mut World| w.event("d_bedside_button", "main", "button", "pressed", &[]);
    press(&mut w);
    assert_eq!(w.confirm_all().len(), 1, "Amy is home, not at work");
    w.zone("u_amy", Some("z_work"));
    press(&mut w);
    assert_eq!(w.confirm_all().len(), 1, "at work, not home");
    assert_eq!(w.last_trace("at_work").result, "finished");
    w.zone("u_amy", None);
    press(&mut w);
    assert!(w.confirm_all().is_empty(), "away, in no zone");
}

#[test]
fn a_becomes_true_on_person_at_is_read_again_when_presence_changes() {
    let mut w = World::new(MORNING);
    w.put(json!({ "format": 1, "type": "rule", "id": "b", "name": "B", "enabled": true,
        "when": [{ "id": "t", "kind": "becomes_true", "expr": { "fn": "person_at", "args": [{ "person": "u_ben" }, { "place": "z_school" }] } }],
        "then": [lamp("on")] }));
    w.zone("u_ben", Some("z_school"));
    assert_eq!(w.confirm_all().len(), 1);
}

#[test]
fn the_check_refuses_what_cannot_work() {
    let mut w = World::new(MORNING);
    let p = w.refused(on_zone("x", json!("anyone"), None, "arrives", "z_moon"));
    assert!(
        p.iter()
            .any(|x| x.code == ProblemCode::UnknownId && x.at == "/when/0/place"),
        "{p:?}"
    );
    let p = w.refused(on_zone("x", json!(["u_amy"]), None, "falls_asleep", "z_work"));
    assert!(p.iter().any(|x| x.at == "/when/0/change"), "{p:?}");
    let p = w.refused(on_zone("x", json!(["u_amy"]), None, "arrives", "p_kitchen"));
    assert!(
        p.iter()
            .any(|x| x.code == ProblemCode::WrongType && x.at == "/when/0/place"),
        "{p:?}"
    );
    let p = w.refused(json!({ "format": 1, "type": "rule", "id": "y", "name": "Y", "enabled": true,
        "when": [{ "id": "t", "kind": "becomes_true", "expr": { "fn": "person_at", "args": [{ "person": "u_amy" }, { "person": "u_ben" }] } }],
        "then": [lamp("on")] }));
    assert!(!p.is_empty(), "a person is no place");
    let p = w.refused(json!({ "format": 1, "type": "rule", "id": "y", "name": "Y", "enabled": true,
        "when": [{ "id": "t", "kind": "becomes_true", "expr": { "fn": "person_at", "args": [{ "person": "u_amy" }, { "place": "z_gym" }] } }],
        "then": [lamp("on")] }));
    assert!(p.iter().any(|x| x.code == ProblemCode::UnknownId), "{p:?}");
}
