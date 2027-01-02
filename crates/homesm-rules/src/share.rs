//! A recipe checked for sharing (docs/contracts/marketplace.md, "Sharing from
//! the app"): the portable check every recipe passes, without any home, and
//! the refusals of what names a thing of this home by its id where a blank
//! belongs. A library function: the core calls it for `POST
//! /marketplace/share`, and another part of the program may.

use homesm_lists::share::code;
use serde_json::Value;

use crate::check::check;
use crate::{Current, DeviceInfo, Home, PersonInfo, PlaceInfo, Problem, Stat};

/// No home at all: what a recipe is checked against when it is shared. A
/// recipe is checked portable, so nothing is looked up.
struct Nowhere;

impl Home for Nowhere {
    fn device(&self, _: &str) -> Option<DeviceInfo> {
        None
    }
    fn device_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn place(&self, _: &str) -> Option<PlaceInfo> {
        None
    }
    fn place_contains(&self, _: &str, _: &str) -> bool {
        false
    }
    fn value(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Current> {
        None
    }
    fn history(&self, _: &str, _: &str, _: &str, _: &str, _: Stat, _: i64, _: i64) -> Option<f64> {
        None
    }
    fn person(&self, _: &str) -> Option<PersonInfo> {
        None
    }
    fn person_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn time_zone(&self) -> homesm_base::tz::TimeZone {
        homesm_base::tz::TimeZone::utc()
    }
    fn location(&self) -> Option<(f64, f64)> {
        None
    }
}

/// The portable check of a recipe document, as `POST /automation/recipes`
/// makes it, against no home. Answers its problems; empty when it passes.
pub fn portable(doc: &Value) -> Vec<Problem> {
    if doc.get("type").and_then(Value::as_str) != Some("recipe") {
        return vec![Problem::new(
            "/type",
            crate::ProblemCode::Shape,
            "a recipe's type is recipe",
        )];
    }
    check(doc, &Nowhere, &|_, _| None).err().unwrap_or_default()
}

fn escaped(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// What in a recipe names a thing of this home by its id, and the rule's
/// own settings of a home: each as a code of [`homesm_lists::share::code`]
/// and the JSON pointer of its place, in the order of the document.
pub fn refusals(doc: &Value) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(rule) = doc.get("rule").and_then(Value::as_object) {
        for (key, what) in [
            ("labels", code::LABELS),
            ("quiet_hours", code::QUIET_HOURS),
            ("recipe_answers", code::RECIPE_ANSWERS),
            ("recipe", code::NAMES_RECIPE),
        ] {
            if rule.contains_key(key) {
                out.push((what, format!("/rule/{key}")));
            }
        }
    }
    // A blank's default is an expression, which may name a thing of this
    // home as the rule may.
    if let Some(blanks) = doc.get("blanks").and_then(Value::as_array) {
        for (i, blank) in blanks.iter().enumerate() {
            if let Some(default) = blank.get("default") {
                walk(default, &format!("/blanks/{i}/default"), None, &mut out);
            }
        }
    }
    if let Some(rule) = doc.get("rule") {
        walk(rule, "/rule", None, &mut out);
    }
    out
}

/// The ids of a home, by the key that holds them.
fn walk(node: &Value, at: &str, key: Option<&str>, out: &mut Vec<(&'static str, String)>) {
    match node {
        Value::Object(map) => {
            for (k, v) in map {
                let here = format!("{at}/{}", escaped(k));
                let found = match (k.as_str(), v) {
                    ("device", Value::String(_)) if matches!(key, Some("service" | "ai")) => {
                        Some(code::NAMES_SERVICE)
                    }
                    ("device", Value::String(_)) => Some(code::NAMES_DEVICE),
                    ("tools", Value::Array(_)) => Some(code::NAMES_DEVICE),
                    ("place", Value::String(s)) if s.starts_with("z_") => Some(code::NAMES_ZONE),
                    ("place", Value::String(_)) => Some(code::NAMES_PLACE),
                    ("person", Value::String(s)) if s.starts_with("u_") => Some(code::NAMES_PERSON),
                    ("who" | "to", Value::Array(_)) => Some(code::NAMES_PERSON),
                    ("rule", Value::String(_)) => Some(code::NAMES_RULE),
                    ("routine", Value::String(_)) => Some(code::NAMES_ROUTINE),
                    ("scene", Value::String(_)) => Some(code::NAMES_SCENE),
                    ("webhook", Value::String(_)) => Some(code::NAMES_WEBHOOK),
                    ("headers", _) => Some(code::WEB_REQUEST_HEADER),
                    _ => None,
                };
                match found {
                    Some(what) => out.push((what, here)),
                    None => walk(v, &here, Some(k), out),
                }
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                walk(v, &format!("{at}/{i}"), key, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_names_a_thing_of_this_home() {
        let doc = json!({
            "format": 1, "type": "recipe", "id": "r", "name": "R",
            "blanks": [{"id": "light", "title": "Light", "type": "part", "capability": "onoff"}],
            "rule": {
                "labels": ["x"],
                "when": [{"id": "w", "kind": "presence", "who": ["u_ann"], "change": "arrives", "place": "z_work"}],
                "then": [
                    {"id": "a", "do": "command", "target": {"blank": "light"}, "capability": "onoff", "command": "turn_on"},
                    {"id": "b", "do": "web_request", "service": {"device": "d_web", "part": "main"}, "method": "GET"},
                    {"id": "c", "do": "presence", "person": "everyone_home", "set": "home"},
                    {"id": "d", "do": "notify", "to": "everyone", "message": [{"text": "hi"}]}
                ]
            }
        });
        let mut found: Vec<(&str, String)> = refusals(&doc);
        found.sort();
        assert_eq!(
            found,
            [
                (code::LABELS, "/rule/labels".to_owned()),
                (code::NAMES_PERSON, "/rule/when/0/who".to_owned()),
                (code::NAMES_SERVICE, "/rule/then/1/service/device".to_owned()),
                (code::NAMES_ZONE, "/rule/when/0/place".to_owned()),
            ]
        );
    }

    #[test]
    fn a_blank_s_default_names_nothing_of_this_home() {
        let doc = json!({
            "format": 1, "type": "recipe", "id": "r", "name": "R",
            "blanks": [
                {"id": "who", "title": "Who", "type": "person", "default": {"person": "u_ann"}},
                {"id": "level", "title": "Level", "type": "number",
                 "default": {"value": {"device": "d_kitchen", "part": "main", "capability": "level", "value": "level"}}},
                {"id": "room", "title": "Room", "type": "place", "default": {"place": "p_kitchen"}},
                {"id": "after", "title": "After", "type": "duration", "default": {"duration": "PT5M"}}
            ],
            "rule": {"when": [], "then": []}
        });
        let mut found = refusals(&doc);
        found.sort();
        assert_eq!(
            found,
            [
                (code::NAMES_DEVICE, "/blanks/1/default/value/device".to_owned()),
                (code::NAMES_PERSON, "/blanks/0/default/person".to_owned()),
                (code::NAMES_PLACE, "/blanks/2/default/place".to_owned()),
            ]
        );
    }
}
