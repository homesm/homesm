//! The best hours of a forecast: the lowest or highest values of a device's
//! hour parts in a stretch of the day, one after another or not, each counted
//! once however the forecast changes.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::{HOUR, MINUTE, format_rfc3339};
use homesm_rules::ProblemCode;
use serde_json::{Value, json};

/// 11:30 UTC, 12:30 in London.
const NOON: &str = "2026-11-10T12:30:00Z";

/// A forecast with `now` (from 11:00 UTC) and `hour_1` … `hour_11`, each with
/// its start and temperature.
fn world(temps: &[f64]) -> World {
    let mut w = World::new(NOON);
    w.home.add("d_forecast", "Forecast", "weather", "p_home", vec![]);
    let names: Vec<String> = (0..temps.len())
        .map(|k| {
            if k == 0 {
                "now".to_owned()
            } else {
                format!("hour_{k}")
            }
        })
        .collect();
    let dev = w.home.devices.get_mut("d_forecast").unwrap();
    dev.parts = names
        .iter()
        .map(|n| homesm_rules::PartInfo {
            id: n.clone(),
            kind: None,
            capabilities: vec![cap("weather", &["starts", "temperature"])],
        })
        .collect();
    let first = ms("2026-11-10T12:00:00Z");
    for (k, t) in temps.iter().enumerate() {
        w.preset(
            "d_forecast",
            &names[k],
            "weather",
            "starts",
            Data::Text(format_rfc3339(first + k as i64 * HOUR)),
        );
        w.preset(
            "d_forecast",
            &names[k],
            "weather",
            "temperature",
            Data::Number(*t),
        );
    }
    w
}

fn rule(pick: &str, hours: u32, in_a_row: bool) -> Value {
    json!({ "format": 1, "type": "rule", "id": "best", "name": "Best", "enabled": true, "mode": { "kind": "parallel" },
        "when": [{ "id": "b", "kind": "best_hours", "device": "d_forecast", "capability": "weather", "value": "temperature",
            "pick": pick, "hours": hours, "in_a_row": in_a_row, "until": "23:00" }],
        "then": [{ "id": "tell", "do": "notify", "to": "everyone", "message": [{ "expr": { "trigger": "at" } }] }] })
}

/// When each run started, in UTC minutes after midnight.
fn fired(w: &World) -> Vec<i64> {
    w.engine
        .traces(homesm_rules::DocKind::Rule, "best")
        .iter()
        .rev()
        .map(|t| (t.started - ms("2026-11-10T01:00:00Z")) / MINUTE)
        .collect()
}

#[test]
fn the_warmest_three_hours_in_a_row_fire_once_at_their_start() {
    //          11  12  13  14  15  16  17  18  19 20 21 (UTC; until 23:00 local is 22:00 UTC)
    let mut w = world(&[5.0, 10.0, 11.0, 12.0, 15.0, 16.0, 17.0, 14.0, 13.0, 9.0, 8.0]);
    w.put(rule("highest", 3, true));
    w.advance_to("2026-11-10T22:59:00Z");
    assert_eq!(fired(&w), [15 * 60]);
    let t = w.last_trace("best");
    assert_eq!(
        t.trigger.facts["value"],
        json!({ "number": 16, "unit": "celsius" })
    );
}

#[test]
fn the_three_lowest_hours_count_once_when_the_forecast_changes() {
    let mut w = world(&[30.0, 10.0, 11.0, 12.0, 15.0, 16.0, 17.0, 14.0, 13.0, 9.0, 8.0]);
    w.put(rule("lowest", 3, false));
    // 12:00 (10), 20:00 (9) and 21:00 (8) are the lowest.
    w.advance_to("2026-11-10T14:10:00Z");
    assert_eq!(fired(&w), [12 * 60]);
    // A colder hour appears at 19:00: two more are needed, now 19:00 and 21:00.
    w.change(
        "d_forecast",
        "hour_8",
        "weather",
        "temperature",
        Data::Number(5.0),
    );
    w.advance_to("2026-11-10T22:59:00Z");
    assert_eq!(fired(&w), [12 * 60, 19 * 60, 21 * 60]);
}

#[test]
fn a_rule_saved_during_a_chosen_hour_starts_from_the_next() {
    let mut w = world(&[1.0, 10.0, 11.0, 12.0, 15.0, 16.0, 17.0, 14.0, 13.0, 9.0, 8.0]);
    w.put(rule("lowest", 2, false));
    // 11:00 (1) began before it was saved, so it counts; 21:00 (8) is the other.
    w.advance_to("2026-11-10T22:59:00Z");
    assert_eq!(fired(&w), [21 * 60]);
}

#[test]
fn it_needs_a_device_with_hours_and_a_number() {
    let mut w = world(&[1.0, 2.0]);
    let mut r = rule("lowest", 2, false);
    r["when"][0]["device"] = json!("d_hall_lamp");
    let p = w.refused(r);
    assert!(has(&p, "/when/0/device", ProblemCode::UnknownId), "{p:?}");
    let mut r = rule("lowest", 2, false);
    r["when"][0]["value"] = json!("condition");
    let p = w.refused(r);
    assert!(has(&p, "/when/0/value", ProblemCode::WrongType), "{p:?}");
    let mut r = rule("lowest", 2, false);
    r["when"][0]["hours"] = json!(0);
    assert!(!w.refused(r).is_empty());
}
