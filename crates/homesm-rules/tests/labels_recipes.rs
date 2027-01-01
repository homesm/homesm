//! Labels on documents; a rule made from a recipe keeps its answers and says
//! when the recipe has changed since.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_rules::{DocKind, ProblemCode, instantiate};
use serde_json::json;

fn answers() -> serde_json::Value {
    json!({ "sensor": { "device": "d_hall_motion", "part": "main" }, "lights": { "place": "p_hall", "kind": "light" } })
}

#[test]
fn labels_are_few_short_and_once() {
    let mut w = World::new("2026-11-10T09:00:00Z");
    let mut r = example("motion-light.recipe.json")["rule"].clone();
    r["when"][0]["value"] =
        json!({ "device": "d_hall_motion", "part": "main", "capability": "occupancy", "value": "occupied" });
    r["then"][0]["target"] = json!({ "place": "p_hall", "kind": "light" });
    r["then"][1]["expr"]["args"][0]["value"] = r["when"][0]["value"].clone();
    r["then"][1]["for"] = json!("PT5M");
    r["then"][2]["target"] = r["then"][0]["target"].clone();
    r["labels"] = json!(["Hall", "Night"]);
    let saved = w.put(r.clone());
    assert_eq!(
        serde_json::to_value(&saved).unwrap()["labels"],
        json!(["Hall", "Night"])
    );
    for (bad, at) in [
        (json!(["a", "b", "c", "d", "e", "f", "g", "h", "i"]), "/labels"),
        (json!(["x".repeat(33)]), "/labels/0"),
        (json!(["Night", "night"]), "/labels/1"),
        (json!([""]), "/labels/0"),
    ] {
        let mut x = r.clone();
        x["labels"] = bad;
        let p = w.refused(x);
        assert!(has(&p, at, ProblemCode::Shape), "{at}: {p:?}");
    }
}

#[test]
fn a_rule_knows_when_its_recipe_changed() {
    let mut w = World::new("2026-11-10T09:00:00Z");
    let recipe = w.put(example("motion-light.recipe.json"));
    let made = instantiate(&recipe, &answers(), "hall_light", "Hall light").unwrap();
    assert_eq!(made["recipe_answers"], answers());
    w.put(made);
    let state = |w: &World| w.engine.state(DocKind::Rule, "hall_light").unwrap().recipe_update;
    assert_eq!(state(&w), None);
    // The recipe now waits ten minutes by default: the rule can be made again.
    let mut r = example("motion-light.recipe.json");
    r["blanks"][2]["default"] = json!({ "duration": "PT10M" });
    w.put(r.clone());
    assert_eq!(state(&w).as_deref(), Some("available"));
    // A blank it did not have before, with no default: more answers are needed.
    r["blanks"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "pause", "title": "Wait before", "type": "duration" }));
    r["rule"]["then"].as_array_mut().unwrap().insert(
        0,
        json!({ "id": "pause", "do": "delay", "for": { "blank": "pause" } }),
    );
    w.put(r);
    assert_eq!(state(&w).as_deref(), Some("needs_answers"));
}
