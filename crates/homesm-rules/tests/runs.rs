//! The engine: every trigger kind, every step kind, modes, traces, loop
//! protection and limits, with time moved forward instead of waited for.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::time::{HOUR, MINUTE, SECOND, format_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data, Outcome, Quality};
use homesm_rules::{DocKind, Limits, Output, SystemEvent};
use serde_json::{Value, json};

const NIGHT: &str = "2026-11-07T21:00:00Z";

fn rule(id: &str, when: Value, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "when": when, "then": then })
}

fn on(d: &str) -> Value {
    json!({ "id": format!("on_{d}"), "do": "command", "target": { "device": d, "part": "main" }, "capability": "onoff", "command": "turn_on" })
}

fn changes(d: &str, c: &str, v: &str) -> Value {
    json!({ "id": "change", "kind": "value_changes", "value": { "device": d, "part": "main", "capability": c, "value": v } })
}

fn motion_to(b: bool) -> Value {
    let mut t = changes("d_hall_motion", "occupancy", "occupied");
    t["to"] = json!({ "bool": b });
    t
}

fn motion(w: &mut World, b: bool) {
    w.change("d_hall_motion", "main", "occupancy", "occupied", Data::Bool(b));
}

// --- the examples

#[test]
fn hall_light_at_night() {
    let mut w = World::new(NIGHT);
    w.put(example("hall-light-at-night.rule.json"));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    w.preset(
        "d_hall_motion",
        "main",
        "illuminance_measurement",
        "illuminance",
        Data::Number(12.0),
    );
    motion(&mut w, true);
    let sent = w.sent();
    let names: Vec<String> = sent.iter().map(short).collect();
    assert_eq!(
        names,
        vec!["d_hall_light.level.set_level", "d_hall_light_2.level.set_level"]
    );
    assert_eq!(sent[0].args["level"], Data::Number(60.0));
    assert_eq!(sent[0].args["transition"], Data::Text("PT2S".into()));
    assert_eq!(sent[0].cause.by, CauseBy::Rule);
    assert_eq!(sent[0].cause.id.as_deref(), Some("hall_light_at_night"));
    for s in &sent {
        w.outcome(&s.op, Outcome::Confirmed);
    }
    // Empty for four minutes, then busy again: the wait goes on.
    motion(&mut w, false);
    w.advance(4 * MINUTE);
    assert!(w.sent().is_empty());
    // Still the same run: restart mode stops it and starts another.
    motion(&mut w, true);
    let again = w.sent();
    assert_eq!(again.len(), 2);
    for s in &again {
        w.outcome(&s.op, Outcome::Confirmed);
    }
    let first = w.traces(DocKind::Rule, "hall_light_at_night");
    assert_eq!(first[1].result, "stopped");
    motion(&mut w, false);
    w.advance(5 * MINUTE + SECOND);
    let off = w.sent();
    let names: Vec<String> = off.iter().map(short).collect();
    assert_eq!(
        names,
        vec![
            "d_hall_lamp.onoff.turn_off",
            "d_hall_light.onoff.turn_off",
            "d_hall_light_2.onoff.turn_off"
        ]
    );
    for s in &off {
        w.outcome(&s.op, Outcome::Confirmed);
    }
    let t = w.last_trace("hall_light_at_night");
    assert_eq!(t.result, "finished");
    let ids: Vec<&str> = t.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["on", "empty", "off"]);
    assert_eq!(t.steps[0].result.as_deref(), Some("confirmed"));
    assert_eq!(t.steps[1].result.as_deref(), Some("held"));
    let op = t.steps[2].operation.as_ref().unwrap();
    assert_eq!(op["kind"], "group_command");
    assert_eq!(op["parts"].as_array().unwrap().len(), 3);
    // The condition and the value of every part of it.
    let c = t.condition.as_ref().unwrap();
    assert_eq!(c.result, Some(true));
    assert_eq!(c.values["/args/0/args/0"], json!({ "number": 12, "unit": "lux" }));
    assert_eq!(c.values["/args/1/args/0"], json!({ "bool": false }));
    assert_eq!(t.trigger.id.as_deref(), Some("motion"));
    assert_eq!(t.trigger.facts["value"], json!({ "bool": true }));
}

#[test]
fn hall_light_by_day_does_not_run() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    w.put(example("hall-light-at-night.rule.json"));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    w.preset(
        "d_hall_motion",
        "main",
        "illuminance_measurement",
        "illuminance",
        Data::Number(12.0),
    );
    motion(&mut w, true);
    assert!(w.sent().is_empty());
    let t = w.last_trace("hall_light_at_night");
    assert_eq!(t.condition.unwrap().result, Some(false));
    assert!(t.steps.is_empty());
    assert!(
        w.ended().is_empty(),
        "a condition that does not hold is not a run"
    );
    assert!(
        w.engine
            .state(DocKind::Rule, "hall_light_at_night")
            .unwrap()
            .last_run
            .is_none()
    );
}

#[test]
fn a_value_without_a_reading_makes_the_condition_false() {
    let mut w = World::new(NIGHT);
    w.put(example("hall-light-at-night.rule.json"));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    w.preset(
        "d_hall_motion",
        "main",
        "illuminance_measurement",
        "illuminance",
        Data::Number(12.0),
    );
    w.home.quality(
        "d_hall_motion",
        "main",
        "illuminance_measurement",
        "illuminance",
        Quality::Unavailable,
    );
    motion(&mut w, true);
    assert!(w.sent().is_empty());
    let c = w.last_trace("hall_light_at_night").condition.unwrap();
    assert_eq!(c.result, None);
    assert_eq!(c.values["/args/0/args/0"], json!({ "missing": "unavailable" }));
}

#[test]
fn leak_alert() {
    let mut w = World::new(NIGHT);
    w.put(example("leak-alert.rule.json"));
    w.preset("d_kitchen_leak", "main", "water_leak", "leak", Data::Bool(false));
    w.change("d_kitchen_leak", "main", "water_leak", "leak", Data::Bool(true));
    let n = w.notifications();
    let Output::Notify {
        to,
        title,
        message,
        importance,
        ..
    } = &n[0]
    else {
        panic!()
    };
    assert_eq!(to, &vec!["u_amy".to_owned(), "u_ben".to_owned()]);
    assert_eq!(title.as_deref(), Some("Water detected"));
    assert_eq!(message, "The sensor under the kitchen sink found water at 21:00.");
    assert_eq!(importance, "high");
    let mut flashes = Vec::new();
    for _ in 0..12 {
        flashes.extend(w.confirm_all());
        w.advance(SECOND);
    }
    let names: Vec<String> = flashes.iter().map(|s| s.command.clone()).collect();
    assert_eq!(names, ["turn_on", "turn_off"].repeat(3));
    let t = w.last_trace("leak_alert");
    assert_eq!(t.result, "finished");
    let flash = t.steps.iter().find(|s| s.id == "flash").unwrap();
    assert_eq!(flash.note.as_deref(), Some("ran 3 times"));
}

#[test]
fn bedside_button_runs_the_routine_with_its_argument() {
    let mut w = World::new(NIGHT).with_examples();
    w.put(example("bedside-button.rule.json"));
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let sent = w.confirm_all();
    assert_eq!(
        sent.iter().map(short).collect::<Vec<_>>(),
        vec!["d_bedside_lamp.onoff.toggle"]
    );
    // A double press runs good_night with 30 s.
    w.event(
        "d_bedside_button",
        "main",
        "button",
        "multi_pressed",
        &[("count", Data::Number(2.0))],
    );
    let dim = w.confirm_all();
    assert_eq!(dim.len(), 5, "every light with a level in the home: {dim:?}");
    assert!(dim.iter().all(|s| s.args["level"] == Data::Number(10.0)));
    assert!(dim.iter().all(|s| s.cause.by == CauseBy::Routine));
    w.advance(29 * SECOND);
    assert!(w.sent().is_empty());
    w.advance(2 * SECOND);
    let off = w.confirm_all();
    assert_eq!(off.len(), 7);
    assert!(off.iter().all(|s| s.command == "turn_off"));
    let n = w.notifications();
    let Output::Notify { to, message, .. } = n.last().unwrap() else {
        panic!()
    };
    assert_eq!(to, &vec!["u_amy".to_owned()], "everyone at home");
    assert_eq!(message, "A door or window is still open.");
    let r = w.traces(DocKind::Routine, "good_night");
    assert_eq!(r[0].result, "finished");
    assert_eq!(w.last_trace("bedside_button").result, "finished");
    // A triple press is not this rule's event data.
    w.event(
        "d_bedside_button",
        "main",
        "button",
        "multi_pressed",
        &[("count", Data::Number(3.0))],
    );
    assert!(w.sent().is_empty());
}

#[test]
fn evening_at_sunset_applies_the_scene() {
    let mut w = World::new("2026-11-07T11:00:00Z").with_examples();
    w.put(example("evening-at-sunset.rule.json"));
    let wake = w.engine.next_wake().unwrap();
    // 20 minutes before sunset, about 16:04 UTC.
    assert!(
        format_rfc3339(wake).starts_with("2026-11-07T16:0"),
        "{}",
        format_rfc3339(wake)
    );
    w.advance(wake - w.now);
    let sent = w.sent();
    let names: Vec<String> = sent.iter().map(short).collect();
    assert_eq!(
        names,
        vec![
            "d_living_ceiling.level.set_level",
            "d_living_ceiling.color_temperature.set_color_temperature",
            "d_tv_strip.light_effect.set_effect",
            "d_hall_lamp.onoff.turn_off"
        ]
    );
    assert_eq!(sent[0].args["transition"], Data::Text("PT10S".into()));
    assert_eq!(sent[1].args["kelvin"], Data::Number(2700.0));
    assert_eq!(sent[2].args["effect"], Data::Text("candle".into()));
    assert!(!sent[3].args.contains_key("transition"));
    // One part does not follow: the step's outcome is the worst.
    w.outcome(&sent[0].op, Outcome::Confirmed);
    w.outcome(&sent[1].op, Outcome::Confirmed);
    w.outcome(&sent[2].op, Outcome::Failed);
    w.outcome(&sent[3].op, Outcome::Sent);
    let t = w.last_trace("evening_at_sunset");
    assert_eq!(t.result, "finished_with_problems");
    assert_eq!(t.steps[0].result.as_deref(), Some("failed"));
    assert_eq!(t.trigger.id.as_deref(), Some("sunset"));
    // Ben comes home after dark: the presence trigger, and the sun is down.
    w.advance_to("2026-11-07T19:00:00Z");
    w.presence("u_ben", true);
    assert_eq!(w.sent().len(), 4);
}

// --- triggers

#[test]
fn value_changes_from_to_and_for() {
    let mut w = World::new(NIGHT);
    let mut t = changes("d_front_door", "contact", "open");
    t["from"] = json!({ "bool": false });
    t["to"] = json!({ "bool": true });
    t["for"] = json!("PT10M");
    w.put(rule("door_left_open", json!([t]), json!([on("d_hall_lamp")])));
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(false));
    w.change("d_front_door", "main", "contact", "open", Data::Bool(true));
    w.advance(9 * MINUTE);
    w.change("d_front_door", "main", "contact", "open", Data::Bool(false));
    w.advance(5 * MINUTE);
    assert!(w.sent().is_empty(), "closed before ten minutes");
    w.change("d_front_door", "main", "contact", "open", Data::Bool(true));
    // The same value reported again does not restart the count.
    w.advance(5 * MINUTE);
    w.change("d_front_door", "main", "contact", "open", Data::Bool(true));
    w.advance(5 * MINUTE);
    let sent = w.sent();
    assert_eq!(sent.len(), 1);
    let t = w.last_trace("door_left_open");
    assert_eq!(t.trigger.facts["previous_value"], json!({ "bool": false }));
    assert!(t.trigger.facts.contains_key("since"));
}

#[test]
fn a_first_reading_or_an_unavailable_value_does_not_fire() {
    let mut w = World::new(NIGHT);
    let mut t = changes("d_front_door", "contact", "open");
    t["to"] = json!({ "bool": true });
    w.put(rule("door", json!([t]), json!([on("d_hall_lamp")])));
    w.change("d_front_door", "main", "contact", "open", Data::Bool(true));
    assert!(w.sent().is_empty(), "from no reading is not a change");
    w.change("d_front_door", "main", "contact", "open", Data::Bool(false));
    w.home
        .set("d_front_door", "main", "contact", "open", Data::Bool(true), w.now);
    w.home
        .quality("d_front_door", "main", "contact", "open", Quality::Unavailable);
    w.engine.on_value(
        &w.home,
        w.now,
        "d_front_door",
        "main",
        "contact",
        "open",
        Some(&Data::Bool(false)),
        &Data::Bool(true),
        None,
    );
    w.collect();
    assert!(w.sent().is_empty());
}

#[test]
fn a_pending_for_survives_a_restart() {
    let mut w = World::new(NIGHT);
    let mut t = changes("d_front_door", "contact", "open");
    t["to"] = json!({ "bool": true });
    t["for"] = json!("PT10M");
    let doc = rule("door_left_open", json!([t]), json!([on("d_hall_lamp")]));
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    // Opened six minutes before the core started.
    w.home
        .values
        .values_mut()
        .for_each(|c| c.since = w.now - 6 * MINUTE);
    w.engine.load(doc, &w.home, w.now);
    w.engine.recheck_all(&w.home, w.now);
    w.advance(3 * MINUTE);
    assert!(w.sent().is_empty());
    w.advance(MINUTE + SECOND);
    assert_eq!(w.sent().len(), 1);
}

#[test]
fn becomes_true_with_units_and_for() {
    let mut w = World::new(NIGHT);
    let hot = json!({ "op": "gt", "args": [
        { "value": { "device": "d_living_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" } },
        { "number": 77, "unit": "fahrenheit" }
    ] });
    w.put(rule(
        "too_warm",
        json!([{ "id": "hot", "kind": "becomes_true", "expr": hot, "for": "PT5M" }]),
        json!([on("d_hall_lamp")]),
    ));
    w.change(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(24.0),
    );
    w.change(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(25.5),
    );
    w.advance(3 * MINUTE);
    w.change(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(24.9),
    );
    w.change(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(26.0),
    );
    w.advance(4 * MINUTE);
    assert!(
        w.sent().is_empty(),
        "25 °C is 77 °F; 24.9 °C reset the five minutes"
    );
    w.advance(MINUTE + SECOND);
    assert_eq!(w.sent().len(), 1);
    // Staying true does not fire again; falling and rising does.
    w.change(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(27.0),
    );
    w.advance(10 * MINUTE);
    assert!(w.sent().is_empty());
}

#[test]
fn becomes_true_wakes_at_the_moment_a_time_is_reached() {
    let mut w = World::new("2026-11-07T20:00:00Z");
    // After 22:00 local time (21:00 UTC), with no value changing.
    let late = json!({ "op": "gt", "args": [{ "fn": "now" }, { "fn": "today_at", "args": [{ "time_of_day": "22:00" }] }] });
    w.put(rule(
        "late",
        json!([{ "id": "late", "kind": "becomes_true", "expr": late }]),
        json!([on("d_hall_lamp")]),
    ));
    assert_eq!(
        format_rfc3339(w.engine.next_wake().unwrap()),
        "2026-11-07T22:00:00.001Z"
    );
    w.advance(2 * HOUR + SECOND);
    assert_eq!(w.sent().len(), 1);
    // At midnight it turns false again, and fires the next evening.
    w.advance(24 * HOUR);
    assert_eq!(w.sent().len(), 1);
}

#[test]
fn unchanged_for_crosses_without_a_change() {
    let mut w = World::new(NIGHT);
    let quiet = json!({ "op": "ge", "args": [
        { "about": "unchanged_for", "of": { "device": "d_hall_motion", "part": "main", "capability": "occupancy", "value": "occupied" } },
        { "duration": "PT15M" }
    ] });
    w.preset("d_hall_motion", "main", "occupancy", "occupied", Data::Bool(true));
    w.put(rule(
        "quiet",
        json!([{ "id": "q", "kind": "becomes_true", "expr": quiet }]),
        json!([on("d_hall_lamp")]),
    ));
    motion(&mut w, false);
    w.advance(14 * MINUTE);
    assert!(w.sent().is_empty());
    w.advance(MINUTE + SECOND);
    assert_eq!(w.sent().len(), 1);
}

#[test]
fn time_trigger_on_weekdays() {
    // Saturday 7 November 2026.
    let mut w = World::new("2026-11-07T06:00:00Z");
    w.put(rule(
        "workday",
        json!([{ "id": "t", "kind": "time", "at": "07:00", "days": ["mon", "tue", "wed", "thu", "fri"] }]),
        json!([on("d_bedside_lamp")]),
    ));
    assert_eq!(
        format_rfc3339(w.engine.next_wake().unwrap()),
        "2026-11-09T07:00:00.000Z"
    );
    w.advance(3 * 24 * HOUR);
    assert_eq!(w.sent().len(), 1);
    let t = w.last_trace("workday");
    assert_eq!(t.trigger.facts["at"], json!("2026-11-09T07:00:00.000Z"));
}

#[test]
fn time_trigger_across_daylight_saving_in_london() {
    let mut w = World::new("2026-03-27T13:00:00Z");
    w.put(rule(
        "at_seven",
        json!([{ "id": "t", "kind": "time", "at": "07:00" }]),
        json!([on("d_bedside_lamp")]),
    ));
    w.put(rule(
        "at_half_one",
        json!([{ "id": "t", "kind": "time", "at": "01:30" }]),
        json!([on("d_hall_lamp")]),
    ));
    let mut fired = Vec::new();
    for _ in 0..(4 * 24 * 4) {
        w.advance(15 * MINUTE);
        for s in w.sent() {
            fired.push((s.device.clone(), format_rfc3339(w.now)));
            w.outcome(&s.op, Outcome::Confirmed);
        }
    }
    let at = |d: &str| -> Vec<String> {
        fired
            .iter()
            .filter(|(x, _)| x == d)
            .map(|(_, t)| t[..16].to_owned())
            .collect()
    };
    // 07:00 GMT is 07:00 UTC; from 29 March 07:00 BST is 06:00 UTC.
    assert_eq!(
        at("d_bedside_lamp"),
        vec![
            "2026-03-28T07:00",
            "2026-03-29T06:00",
            "2026-03-30T06:00",
            "2026-03-31T06:00"
        ]
    );
    // 01:30 does not exist on 29 March: it fires at 02:30 summer time.
    assert_eq!(
        at("d_hall_lamp"),
        vec![
            "2026-03-28T01:30",
            "2026-03-29T01:30",
            "2026-03-30T00:30",
            "2026-03-31T00:30"
        ]
    );

    // In October 01:30 happens twice: it fires once.
    let mut w = World::new("2026-10-24T13:00:00Z");
    w.put(rule(
        "at_half_one",
        json!([{ "id": "t", "kind": "time", "at": "01:30" }]),
        json!([on("d_hall_lamp")]),
    ));
    let mut times = Vec::new();
    for _ in 0..(2 * 24 * 4) {
        w.advance(15 * MINUTE);
        for s in w.sent() {
            times.push(format_rfc3339(w.now)[..16].to_owned());
            w.outcome(&s.op, Outcome::Confirmed);
        }
    }
    assert_eq!(times, vec!["2026-10-25T00:30", "2026-10-26T01:30"]);
}

#[test]
fn a_new_time_zone_or_location_reaches_the_triggers_and_waits_at_once() {
    // Saturday 7 November 2026, 13:00 in London.
    let mut w = World::new("2026-11-07T13:00:00Z");
    w.put(rule(
        "evening",
        json!([{ "id": "t", "kind": "time", "at": "18:00" }]),
        json!([on("d_hall_lamp")]),
    ));
    let night =
        json!({ "fn": "in_time_range", "args": [{ "time_of_day": "20:00" }, { "time_of_day": "06:00" }] });
    w.put(rule(
        "night",
        json!([{ "id": "n", "kind": "becomes_true", "expr": night.clone() }]),
        json!([on("d_bedside_lamp")]),
    ));
    w.put(rule(
        "until_night",
        json!([motion_to(true)]),
        json!([{ "id": "w", "do": "wait_until", "expr": night, "timeout": "PT12H" }, on("d_kitchen_light")]),
    ));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    assert!(w.sent().is_empty(), "13:00 is not night in London");
    // 18:00 in London is 17:00 UTC.
    assert_eq!(w.engine.next_wake(), Some(ms("2026-11-07T18:00:00Z")));

    // The home's time zone becomes Tokyo's: it is 21:00 there. The waiting
    // run and the night trigger see night at once; 18:00 is tomorrow's,
    // 09:00 UTC.
    w.home.tz = TimeZone::named("Asia/Tokyo").unwrap();
    w.engine.time_changed(&w.home, w.now);
    let mut sent: Vec<String> = w.sent().iter().map(short).collect();
    sent.sort();
    assert_eq!(
        sent,
        vec!["d_bedside_lamp.onoff.turn_on", "d_kitchen_light.onoff.turn_on"]
    );
    w.advance(5 * HOUR);
    assert!(w.sent().is_empty(), "17:00 UTC is no longer 18:00");
    w.advance_to("2026-11-08T10:00:30Z");
    assert_eq!(
        w.sent().iter().map(short).collect::<Vec<_>>(),
        vec!["d_hall_lamp.onoff.turn_on"]
    );

    // A sunrise trigger follows the home's location: Tokyo's sunrise is
    // about 21:00 UTC, London's about 06:00 UTC.
    w.put(rule(
        "sunrise",
        json!([{ "id": "s", "kind": "sun", "event": "sunrise" }]),
        json!([on("d_tv_strip")]),
    ));
    w.home.location = Some((35.68, 139.69));
    w.engine.time_changed(&w.home, w.now);
    w.advance_to("2026-11-08T23:00:00Z");
    let at = w.engine.traces(DocKind::Rule, "sunrise")[0].trigger.facts["at"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(at.starts_with("2026-11-08T21:"), "{at}");
}

#[test]
fn sun_trigger_across_daylight_saving() {
    let mut w = World::new("2026-03-27T13:00:00Z");
    w.put(rule(
        "sunrise",
        json!([{ "id": "s", "kind": "sun", "event": "sunrise", "offset": "PT30M" }]),
        json!([on("d_hall_lamp")]),
    ));
    let mut times = Vec::new();
    for _ in 0..3 {
        w.advance(24 * HOUR);
        for s in w.sent() {
            times.push(w.engine.traces(DocKind::Rule, "sunrise")[0].trigger.facts["at"].clone());
            w.outcome(&s.op, Outcome::Confirmed);
        }
    }
    // Sunrise in London is about 05:45 UTC at the end of March; the
    // clocks changing does not move it in UTC.
    assert_eq!(times.len(), 3);
    for t in &times {
        let s = t.as_str().unwrap();
        assert!(s[11..13] == *"06", "{s}");
    }
}

#[test]
fn event_from_any_button_in_a_place_and_the_part_that_fired() {
    let mut w = World::new(NIGHT);
    w.home.add(
        "d_wall_button",
        "Wall button",
        "remote",
        "p_bedroom",
        vec![cap("button", &[]), cap("identify", &[])],
    );
    w.put(rule(
        "any_button",
        json!([{ "id": "b", "kind": "event", "target": { "place": "p_bedroom", "kind": "remote" }, "capability": "button", "event": "pressed" }]),
        json!([
            { "id": "show", "do": "command", "target": { "trigger": "part" }, "capability": "identify", "command": "identify" },
            { "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "text": "Pressed: " }, { "expr": { "trigger": "device" } }] }
        ]),
    ));
    w.event("d_wall_button", "main", "button", "pressed", &[]);
    let sent = w.confirm_all();
    assert_eq!(
        sent.iter().map(short).collect::<Vec<_>>(),
        vec!["d_wall_button.identify.identify"]
    );
    let Output::Notify { message, .. } = &w.notifications()[0] else {
        panic!()
    };
    assert_eq!(message, "Pressed: Wall button");
    // The bedside button has no identify: the step fails, the run goes on.
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let t = w.last_trace("any_button");
    assert_eq!(t.result, "finished_with_problems");
    assert_eq!(t.steps[0].result.as_deref(), Some("failed"));
    // A button elsewhere does not start it.
    w.home.add(
        "d_hall_button",
        "Hall button",
        "remote",
        "p_hall",
        vec![cap("button", &[])],
    );
    w.event("d_hall_button", "main", "button", "pressed", &[]);
    assert_eq!(w.traces(DocKind::Rule, "any_button").len(), 2);
}

#[test]
fn turn_off_only_the_lamp_that_was_turned_on() {
    let mut w = World::new(NIGHT);
    let mut a = changes("d_hall_light", "onoff", "on");
    a["id"] = json!("a");
    a["to"] = json!({ "bool": true });
    let mut b = changes("d_kitchen_light", "onoff", "on");
    b["id"] = json!("b");
    b["to"] = json!({ "bool": true });
    let mut doc = rule(
        "auto_off",
        json!([a, b]),
        json!([
            { "id": "wait", "do": "delay", "for": { "duration": "PT1H" } },
            { "id": "off", "do": "command", "target": { "trigger": "part" }, "capability": "onoff", "command": "turn_off" }
        ]),
    );
    doc["mode"] = json!({ "kind": "parallel" });
    w.put(doc);
    w.preset("d_hall_light", "main", "onoff", "on", Data::Bool(false));
    w.preset("d_kitchen_light", "main", "onoff", "on", Data::Bool(false));
    w.change("d_kitchen_light", "main", "onoff", "on", Data::Bool(true));
    w.advance(HOUR + SECOND);
    let sent = w.confirm_all();
    assert_eq!(
        sent.iter().map(short).collect::<Vec<_>>(),
        vec!["d_kitchen_light.onoff.turn_off"]
    );
}

#[test]
fn presence_anyone_and_everyone() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "last_out",
        json!([{ "id": "p", "kind": "presence", "who": "everyone", "change": "leaves", "place": "p_home" }]),
        json!([{ "id": "off", "do": "command", "target": { "place": "p_home", "kind": "light", "include_inner_places": true }, "capability": "onoff", "command": "turn_off" }]),
    ));
    w.put(rule(
        "amy_home",
        json!([{ "id": "p", "kind": "presence", "who": ["u_amy"], "change": "arrives", "place": "p_home" }]),
        json!([on("d_hall_lamp")]),
    ));
    w.presence("u_ben", true);
    w.presence("u_ben", false);
    assert!(w.sent().is_empty(), "Amy is still home");
    w.presence("u_amy", false);
    assert_eq!(w.sent().len(), 7, "the last one left");
    w.presence("u_amy", true);
    let s = w.sent();
    assert_eq!(
        s.iter().map(short).collect::<Vec<_>>(),
        vec!["d_hall_lamp.onoff.turn_on"]
    );
    assert_eq!(w.last_trace("amy_home").trigger.facts["person"], json!("u_amy"));
}

#[test]
fn system_events() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "zigbee_down",
        json!([{ "id": "s", "kind": "system", "event": "module_failed", "module": "zigbee" }]),
        json!([{ "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "Zigbee stopped" }] }]),
    ));
    w.put(rule(
        "started",
        json!([{ "id": "s", "kind": "system", "event": "started" }]),
        json!([on("d_hall_lamp")]),
    ));
    w.engine
        .on_system(&w.home, w.now, SystemEvent::ModuleFailed("wled".into()));
    w.collect();
    assert!(w.notifications().is_empty());
    w.engine
        .on_system(&w.home, w.now, SystemEvent::ModuleFailed("zigbee".into()));
    w.engine.on_system(&w.home, w.now, SystemEvent::Started);
    w.collect();
    assert_eq!(w.notifications().len(), 1);
    assert_eq!(w.sent().len(), 1);
}

#[test]
fn webhooks() {
    let mut w = World::new(NIGHT);
    let hook = "w_0123456789abcdefXYZ";
    w.put(rule(
        "hook",
        json!([{ "id": "h", "kind": "webhook", "webhook": hook }]),
        json!([on("d_hall_lamp")]),
    ));
    assert_eq!(w.engine.webhooks(), vec![hook.to_owned()]);
    assert!(
        !w.engine
            .on_webhook(&w.home, w.now, "w_nothing_waits_for_this", &json!({}))
    );
    assert!(
        w.engine
            .on_webhook(&w.home, w.now, hook, &json!({ "from": "doorbell" }))
    );
    w.collect();
    assert_eq!(w.sent().len(), 1);
    let t = w.last_trace("hook");
    assert_eq!(t.trigger.facts["body"], json!({ "from": "doorbell" }));
    assert!(
        !serde_json::to_string(&t).unwrap().contains(hook),
        "the secret is not in the trace"
    );
}

// --- steps

#[test]
fn wait_for_an_event_with_a_timeout() {
    let mut w = World::new(NIGHT);
    let doc = rule(
        "confirm",
        json!([motion_to(true)]),
        json!([
            { "id": "press", "do": "wait_for", "timeout": "PT1M", "on_timeout": "stop",
              "trigger": { "id": "btn", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" } },
            on("d_hall_lamp")
        ]),
    );
    w.put(doc);
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    w.advance(30 * SECOND);
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(w.confirm_all().len(), 1);
    assert_eq!(
        w.last_trace("confirm").steps[0].result.as_deref(),
        Some("triggered")
    );
    motion(&mut w, false);
    motion(&mut w, true);
    w.advance(61 * SECOND + SECOND);
    assert!(w.sent().is_empty());
    let t = w.last_trace("confirm");
    assert_eq!(t.result, "stopped");
    assert_eq!(t.steps[0].result.as_deref(), Some("timed_out"));
}

#[test]
fn wait_for_a_value_and_a_time() {
    let mut w = World::new(NIGHT);
    let mut door = changes("d_front_door", "contact", "open");
    door["id"] = json!("door");
    door["to"] = json!({ "bool": false });
    w.put(rule(
        "close_then_lamp",
        json!([motion_to(true)]),
        json!([
            { "id": "closed", "do": "wait_for", "timeout": "PT1H", "trigger": door },
            { "id": "at", "do": "wait_for", "timeout": "PT1H", "trigger": { "id": "half", "kind": "time", "at": "21:30" } },
            on("d_hall_lamp")
        ]),
    ));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    w.preset("d_front_door", "main", "contact", "open", Data::Bool(true));
    motion(&mut w, true);
    w.advance(5 * MINUTE);
    w.change("d_front_door", "main", "contact", "open", Data::Bool(false));
    w.advance(20 * MINUTE);
    assert!(w.sent().is_empty());
    w.advance(10 * MINUTE);
    assert_eq!(w.sent().len(), 1);
}

#[test]
fn wait_until_times_out_and_goes_on() {
    let mut w = World::new(NIGHT);
    let warm = json!({ "op": "gt", "args": [
        { "value": { "device": "d_living_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" } },
        { "number": 21, "unit": "celsius" }
    ] });
    w.put(rule(
        "warm_up",
        json!([motion_to(true)]),
        json!([{ "id": "w", "do": "wait_until", "expr": warm, "timeout": "PT10M" }, on("d_hall_lamp")]),
    ));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    w.preset(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(19.0),
    );
    motion(&mut w, true);
    w.advance(9 * MINUTE);
    assert!(w.sent().is_empty());
    w.advance(MINUTE + SECOND);
    assert_eq!(w.confirm_all().len(), 1);
    let t = w.last_trace("warm_up");
    assert_eq!(t.steps[0].result.as_deref(), Some("timed_out"));
    assert_eq!(t.result, "finished");
}

#[test]
fn variables_repeat_parallel_and_stop() {
    let mut w = World::new(NIGHT);
    let mut doc = rule(
        "count_up",
        json!([motion_to(true)]),
        json!([
            { "id": "loop", "do": "repeat", "while": { "op": "lt", "args": [{ "var": "n" }, { "number": 4 }] }, "max": 10, "steps": [
                { "id": "inc", "do": "set", "variable": "n", "value": { "op": "add", "args": [{ "var": "n" }, { "number": 1 }] } }
            ] },
            { "id": "each", "do": "repeat", "for_each": { "items": { "list": [{ "text": "a" }, { "text": "b" }] }, "as": "item" }, "steps": [
                { "id": "say", "do": "notify", "to": ["u_amy"], "message": [{ "expr": { "var": "item" } }, { "text": " " }, { "expr": { "var": "n" } }] }
            ] },
            { "id": "until", "do": "repeat", "until": { "bool": false }, "max": 3, "steps": [
                { "id": "noop", "do": "set", "variable": "n", "value": { "var": "n" } }
            ] },
            { "id": "both", "do": "parallel", "branches": [
                [{ "id": "short", "do": "delay", "for": { "duration": "PT1M" } }, on("d_hall_lamp")],
                [{ "id": "long", "do": "delay", "for": { "duration": "PT2M" } }, on("d_bedside_lamp")]
            ] },
            { "id": "check", "do": "if", "branches": [
                { "when": { "op": "eq", "args": [{ "var": "n" }, { "number": 4 }] }, "then": [{ "id": "end", "do": "stop", "reason": "done counting", "error": true }] }
            ] },
            on("d_kitchen_light")
        ]),
    );
    doc["variables"] = json!([{ "name": "n", "type": "integer", "initial": { "number": 0 } }]);
    w.put(doc);
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    let said: Vec<String> = w
        .notifications()
        .iter()
        .map(|n| match n {
            Output::Notify { message, .. } => message.clone(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(said, vec!["a 4", "b 4"]);
    w.advance(MINUTE);
    assert_eq!(
        w.confirm_all().iter().map(short).collect::<Vec<_>>(),
        vec!["d_hall_lamp.onoff.turn_on"]
    );
    w.advance(MINUTE);
    assert_eq!(
        w.confirm_all().iter().map(short).collect::<Vec<_>>(),
        vec!["d_bedside_lamp.onoff.turn_on"]
    );
    let t = w.last_trace("count_up");
    assert_eq!(t.result, "error", "stop with error");
    let note = |id: &str| t.steps.iter().find(|s| s.id == id).and_then(|s| s.note.clone());
    assert_eq!(note("loop").as_deref(), Some("ran 4 times"));
    assert_eq!(
        note("until").as_deref(),
        Some("ran 3 times, and stopped at its most, 3")
    );
    assert_eq!(note("end").as_deref(), Some("done counting"));
    assert!(
        t.steps
            .iter()
            .any(|s| s.id == "check" && s.result.as_deref() == Some("branch_1"))
    );
    assert!(!t.steps.iter().any(|s| s.id == "on_d_kitchen_light"));
}

#[test]
fn a_disabled_step_is_skipped() {
    let mut w = World::new(NIGHT);
    let mut skip = on("d_hall_lamp");
    skip["enabled"] = json!(false);
    w.put(rule(
        "skip",
        json!([motion_to(true)]),
        json!([skip, on("d_bedside_lamp")]),
    ));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    assert_eq!(
        w.confirm_all().iter().map(short).collect::<Vec<_>>(),
        vec!["d_bedside_lamp.onoff.turn_on"]
    );
    assert_eq!(w.last_trace("skip").steps[0].result.as_deref(), Some("skipped"));
}

#[test]
fn snapshot_and_restore() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "flash",
        json!([{ "id": "bell", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }]),
        json!([
            { "id": "keep", "do": "snapshot", "targets": [{ "place": "p_hall", "kind": "light" }], "capabilities": ["onoff", "level", "color_temperature"], "into": "before" },
            { "id": "bright", "do": "command", "target": { "place": "p_hall", "kind": "light" }, "capability": "level", "command": "set_level", "args": { "level": { "number": 100, "unit": "percent" } } },
            { "id": "pause", "do": "delay", "for": { "duration": "PT2S" } },
            { "id": "back", "do": "restore", "from": "before", "transition": "PT1S" }
        ]),
    ));
    w.preset("d_hall_light", "main", "onoff", "on", Data::Bool(true));
    w.preset("d_hall_light", "main", "level", "level", Data::Number(30.0));
    w.preset(
        "d_hall_light",
        "main",
        "color_temperature",
        "kelvin",
        Data::Number(2700.0),
    );
    w.preset("d_hall_light_2", "main", "onoff", "on", Data::Bool(false));
    w.preset("d_hall_light_2", "main", "level", "level", Data::Number(80.0));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(w.confirm_all().len(), 2);
    w.advance(3 * SECOND);
    let back = w.confirm_all();
    let shown: Vec<String> = back
        .iter()
        .map(|s| format!("{} {}", short(s), args_of(s)))
        .collect();
    assert_eq!(
        shown,
        vec![
            "d_hall_light.onoff.turn_on {}",
            r#"d_hall_light.level.set_level {"level":30.0,"transition":"PT1S"}"#,
            r#"d_hall_light.color_temperature.set_color_temperature {"kelvin":2700.0,"transition":"PT1S"}"#,
            r#"d_hall_light_2.level.set_level {"level":80.0,"transition":"PT1S"}"#,
            "d_hall_light_2.onoff.turn_off {}",
        ]
    );
    let t = w.last_trace("flash");
    assert_eq!(t.result, "finished");
    assert_eq!(t.steps[0].note.as_deref(), Some("kept 5 settings in before"));
}

fn args_of(s: &Sent) -> String {
    serde_json::to_string(&s.args).unwrap()
}

#[test]
fn notify_and_wait_for_the_answer() {
    let mut w = World::new(NIGHT);
    let mut doc = rule(
        "washing",
        json!([motion_to(true)]),
        json!([
            { "id": "ask", "do": "notify", "to": "everyone_home", "message": [{ "text": "The washing is done. Remind me later?" }],
              "actions": [{ "label": "Later", "answer": "later" }, { "label": "No", "answer": "no" }, { "label": "Lights", "routine": "lights" }],
              "wait": "PT10M", "answer_into": "choice" },
            { "id": "which", "do": "if", "branches": [
                { "when": { "op": "eq", "args": [{ "var": "choice" }, { "option": "later" }] }, "then": [on("d_hall_lamp")] }
            ], "else": [on("d_bedside_lamp")] }
        ]),
    );
    doc["mode"] = json!({ "kind": "queue" });
    w.put(json!({ "format": 1, "type": "routine", "id": "lights", "name": "Lights", "steps": [on("d_kitchen_light")] }));
    w.put(doc);
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    let Output::Notify { id, to, actions, .. } = w.notifications()[0].clone() else {
        panic!()
    };
    assert_eq!(to, vec!["u_amy".to_owned()]);
    assert_eq!(actions[2].id, "routine.lights");
    assert!(id.starts_with("n_"));
    w.advance(MINUTE);
    // Whoever answers is the run's person, named by being in its `to`.
    let amy = homesm_rules::Answerer {
        person: "u_amy".into(),
        at_home: true,
    };
    w.engine.on_answer_by(&w.home, w.now, &id, "later", Some(&amy));
    w.collect();
    let sent = w.confirm_all();
    assert_eq!(
        sent.iter().map(short).collect::<Vec<_>>(),
        vec!["d_hall_lamp.onoff.turn_on"]
    );
    assert_eq!(
        sent[0].person,
        Some(homesm_rules::RunPerson {
            person: Some("u_amy".into()),
            at_home: true,
            named: true
        })
    );
    // No answer: the variable has no value, so the else branch.
    motion(&mut w, false);
    motion(&mut w, true);
    w.advance(11 * MINUTE);
    assert_eq!(
        w.confirm_all().iter().map(short).collect::<Vec<_>>(),
        vec!["d_bedside_lamp.onoff.turn_on"]
    );
    assert_eq!(
        w.last_trace("washing").steps[0].result.as_deref(),
        Some("no_answer")
    );
    // The routine button runs the routine, with whoever pressed it as its person.
    let ben = homesm_rules::Answerer {
        person: "u_ben".into(),
        at_home: false,
    };
    w.engine
        .on_answer_by(&w.home, w.now, &id, "routine.lights", Some(&ben));
    w.collect();
    let sent = w.confirm_all();
    assert_eq!(
        sent.iter().map(short).collect::<Vec<_>>(),
        vec!["d_kitchen_light.onoff.turn_on"]
    );
    assert_eq!(
        sent[0].person,
        Some(homesm_rules::RunPerson {
            person: Some("u_ben".into()),
            at_home: false,
            named: false
        })
    );
    assert_eq!(w.traces(DocKind::Routine, "lights")[0].result, "finished");
}

#[test]
fn command_outcomes_and_on_failure() {
    let mut w = World::new(NIGHT);
    let mut must = on("d_hall_lamp");
    must["on_failure"] = json!("stop");
    w.put(rule(
        "strict",
        json!([motion_to(true)]),
        json!([must, on("d_bedside_lamp")]),
    ));
    let mut patient = on("d_hall_lamp");
    patient["timeout"] = json!("PT5S");
    w.put(rule(
        "lenient",
        json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }]),
        json!([patient, on("d_bedside_lamp")]),
    ));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    let s = w.sent();
    w.outcome(&s[0].op, Outcome::Failed);
    assert!(w.sent().is_empty());
    let t = w.last_trace("strict");
    assert_eq!(t.result, "error");
    assert_eq!(t.steps[0].result.as_deref(), Some("failed"));
    assert_eq!(
        t.steps[0].operation.as_ref().unwrap()["evidence"],
        "the test said so"
    );
    // No outcome within the timeout: unknown, and the run goes on.
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(w.sent().len(), 1);
    w.advance(7 * SECOND);
    let next = w.sent();
    assert_eq!(
        next.iter().map(short).collect::<Vec<_>>(),
        vec!["d_bedside_lamp.onoff.turn_on"]
    );
    w.outcome(&next[0].op, Outcome::Confirmed);
    let t = w.last_trace("lenient");
    assert_eq!(t.steps[0].result.as_deref(), Some("unknown"));
    assert_eq!(t.result, "finished_with_problems");
}

#[test]
fn not_waiting_for_the_outcome() {
    let mut w = World::new(NIGHT);
    let mut quick = on("d_hall_lamp");
    quick["wait_for_outcome"] = json!(false);
    w.put(rule(
        "quick",
        json!([motion_to(true)]),
        json!([quick, on("d_bedside_lamp")]),
    ));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    assert_eq!(w.sent().len(), 2, "both at once");
}

// --- modes

#[test]
fn mode_ignore_queue_and_parallel() {
    let mut w = World::new(NIGHT);
    let steps = json!([{ "id": "wait", "do": "delay", "for": { "duration": "PT1M" } }, on("d_hall_lamp")]);
    let button = json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }]);
    w.put(rule("ignoring", button.clone(), steps.clone()));
    let mut q = rule("queueing", button.clone(), steps.clone());
    q["mode"] = json!({ "kind": "queue", "max": 1 });
    w.put(q);
    let mut p = rule("parallel", button, steps);
    p["mode"] = json!({ "kind": "parallel", "max": 2 });
    w.put(p);
    for _ in 0..3 {
        w.event("d_bedside_button", "main", "button", "pressed", &[]);
    }
    let ign = w.traces(DocKind::Rule, "ignoring");
    assert_eq!(ign.len(), 2, "one run, and the ignored ones in one trace");
    assert_eq!(ign[1].result, "ignored");
    assert_eq!(ign[1].trigger.facts["times"], json!(2));
    assert_eq!(w.engine.state(DocKind::Rule, "parallel").unwrap().running, 2);
    assert_eq!(w.traces(DocKind::Rule, "queueing")[0].result, "running");
    assert_eq!(
        w.traces(DocKind::Rule, "queueing")[1].result,
        "ignored",
        "the queue holds one"
    );
    w.advance(MINUTE + SECOND);
    let first = w.confirm_all();
    assert_eq!(first.len(), 4, "ignoring, queueing and two parallel");
    w.advance(MINUTE + SECOND);
    let second = w.confirm_all();
    assert_eq!(second.len(), 1, "the queued run");
    assert_eq!(second[0].cause.id.as_deref(), Some("queueing"));
}

// --- loop protection

#[test]
fn a_rule_does_not_trigger_itself() {
    let mut w = World::new(NIGHT);
    // Keep two lamps in step: either one turning on turns the other on.
    let mut a = changes("d_hall_light", "onoff", "on");
    a["id"] = json!("a");
    let mut b = changes("d_hall_light_2", "onoff", "on");
    b["id"] = json!("b");
    let mut doc = rule(
        "in_step",
        json!([a, b]),
        json!([{ "id": "if", "do": "if", "branches": [
            { "when": { "op": "eq", "args": [{ "trigger": "id" }, { "text": "a" }] }, "then": [
                { "id": "to_b", "do": "command", "target": { "device": "d_hall_light_2", "part": "main" }, "capability": "onoff", "command": "toggle" }
            ] }
        ], "else": [
            { "id": "to_a", "do": "command", "target": { "device": "d_hall_light", "part": "main" }, "capability": "onoff", "command": "toggle" }
        ] }]),
    );
    doc["mode"] = json!({ "kind": "parallel" });
    w.put(doc);
    w.preset("d_hall_light", "main", "onoff", "on", Data::Bool(false));
    w.preset("d_hall_light_2", "main", "onoff", "on", Data::Bool(false));
    w.change("d_hall_light", "main", "onoff", "on", Data::Bool(true));
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1, "toggled once, not back and forth: {sent:?}");
    let t = w.traces(DocKind::Rule, "in_step");
    assert_eq!(t.len(), 2);
    assert!(t.iter().any(|t| t.result == "finished"));
    let ignored = t.iter().find(|t| t.result == "ignored").unwrap();
    assert_eq!(ignored.trigger.id.as_deref(), Some("b"));
    assert!(
        ignored.trigger.facts["note"]
            .as_str()
            .unwrap()
            .contains("own run")
    );
}

#[test]
fn rules_do_not_trigger_each_other_in_a_circle() {
    let mut w = World::new(NIGHT);
    let flip = |id: &str, from: &str, to: &str| {
        rule(
            id,
            json!([changes(from, "onoff", "on")]),
            json!([{ "id": "t", "do": "command", "target": { "device": to, "part": "main" }, "capability": "onoff", "command": "toggle" }]),
        )
    };
    w.put(flip("a_to_b", "d_hall_light", "d_kitchen_light"));
    w.put(flip("b_to_a", "d_kitchen_light", "d_hall_light"));
    w.preset("d_hall_light", "main", "onoff", "on", Data::Bool(false));
    w.preset("d_kitchen_light", "main", "onoff", "on", Data::Bool(false));
    w.change("d_hall_light", "main", "onoff", "on", Data::Bool(true));
    let sent = w.confirm_all();
    assert_eq!(
        sent.len(),
        2,
        "a turns b, b turns a, and a does not go again: {sent:?}"
    );
    assert_eq!(w.traces(DocKind::Rule, "a_to_b")[0].result, "ignored");
    // A person's change still starts it.
    assert_eq!(
        w.home.get("d_hall_light", "main", "onoff", "on"),
        Some(Data::Bool(false))
    );
    w.change_by(
        "d_hall_light",
        "main",
        "onoff",
        "on",
        Data::Bool(true),
        Some(Cause::new(CauseBy::Person, "u_amy")),
    );
    assert_eq!(w.sent().len(), 1);
}

// --- limits, dry runs, run now

#[test]
fn runs_in_progress_are_limited() {
    let mut w = World::with(
        NIGHT,
        Limits {
            runs: 2,
            ..Limits::default()
        },
    );
    let mut doc = rule(
        "slow",
        json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }]),
        json!([{ "id": "wait", "do": "delay", "for": { "duration": "PT1H" } }]),
    );
    doc["mode"] = json!({ "kind": "parallel", "max": 10 });
    w.put(doc);
    for _ in 0..3 {
        w.event("d_bedside_button", "main", "button", "pressed", &[]);
    }
    let t = w.traces(DocKind::Rule, "slow");
    assert_eq!(t.iter().filter(|t| t.result == "running").count(), 2);
    assert!(t.iter().any(|t| {
        t.result == "ignored"
            && t.trigger.facts["note"]
                .as_str()
                .unwrap()
                .contains("the most there may be")
    }));
}

#[test]
fn a_run_that_steps_too_much_ends() {
    let mut w = World::with(
        NIGHT,
        Limits {
            steps_per_run: 50,
            ..Limits::default()
        },
    );
    let mut doc = rule(
        "busy",
        json!([motion_to(true)]),
        json!([{ "id": "loop", "do": "repeat", "count": { "number": 1000 }, "steps": [
            { "id": "inc", "do": "set", "variable": "n", "value": { "op": "add", "args": [{ "var": "n" }, { "number": 1 }] } }
        ] }]),
    );
    doc["variables"] = json!([{ "name": "n", "type": "integer", "initial": { "number": 0 } }]);
    w.put(doc);
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    let t = w.last_trace("busy");
    assert_eq!(t.result, "error");
    assert!(t.steps.len() <= 100, "a trace keeps at most 100 steps");
}

#[test]
fn traces_are_kept_twenty_per_document() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "often",
        json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }]),
        json!([{ "id": "s", "do": "stop" }]),
    ));
    for _ in 0..30 {
        w.event("d_bedside_button", "main", "button", "pressed", &[]);
        w.advance(SECOND);
    }
    let t = w.traces(DocKind::Rule, "often");
    assert_eq!(t.len(), 20);
    assert!(t[0].started > t[19].started, "newest first");
    // A trace serialises as the API's Trace.
    let v = serde_json::to_value(&t[0]).unwrap();
    assert!(v["started"].as_str().unwrap().ends_with('Z'));
    assert_eq!(v["result"], "stopped");
    assert!(v["run"].as_str().unwrap().starts_with("op_run_"));
    assert!(v.get("dry").is_none());
    let st = serde_json::to_value(w.engine.state(DocKind::Rule, "often").unwrap()).unwrap();
    assert_eq!(st["running"], 0);
    assert_eq!(st["last_result"], "stopped");
    assert_eq!(st["needs_internet"], false);
    assert_eq!(st["runs_on"], "this machine");
    assert!(st.get("problems").is_none());
}

#[test]
fn a_dry_run_sends_nothing() {
    let mut w = World::new(NIGHT).with_examples();
    w.put(example("hall-light-at-night.rule.json"));
    let run = w
        .engine
        .run_now(
            &w.home,
            w.now,
            DocKind::Rule,
            "hall_light_at_night",
            None,
            true,
            Cause::new(CauseBy::Person, "u_amy"),
        )
        .unwrap();
    w.collect();
    assert!(w.sent().is_empty());
    let t = w.last_trace("hall_light_at_night");
    assert_eq!(t.run, run);
    assert!(t.dry);
    assert_eq!(t.result, "finished");
    let note = t.steps[0].note.clone().unwrap();
    assert!(note.contains("would send level.set_level"), "{note}");
    assert!(note.contains("d_hall_light_2"), "{note}");
    assert_eq!(t.steps[1].result.as_deref(), Some("dry"));
    assert!(
        w.engine
            .state(DocKind::Rule, "hall_light_at_night")
            .unwrap()
            .last_run
            .is_none()
    );
    // The routine, dry, with an argument as plain JSON.
    w.engine
        .run_now(
            &w.home,
            w.now,
            DocKind::Routine,
            "good_night",
            Some(&json!({ "lights_off_after": "PT10S" })),
            true,
            Cause::system(),
        )
        .unwrap();
    w.collect();
    assert!(w.sent().is_empty());
    let r = &w.traces(DocKind::Routine, "good_night")[0];
    assert!(r.dry);
    assert_eq!(r.steps[1].note.as_deref(), Some("would wait 10 s"));
}

#[test]
fn run_now_a_routine_and_a_scene() {
    let mut w = World::new(NIGHT).with_examples();
    let bad = w.engine.run_now(
        &w.home,
        w.now,
        DocKind::Routine,
        "good_night",
        Some(&json!({ "lights_off_after": 5 })),
        false,
        Cause::system(),
    );
    assert!(bad.unwrap_err().contains("lights_off_after"));
    let unknown = w.engine.run_now(
        &w.home,
        w.now,
        DocKind::Routine,
        "nope",
        None,
        false,
        Cause::system(),
    );
    assert!(unknown.is_err());
    // Without the argument, the parameter's initial value: a minute.
    w.engine
        .run_now(
            &w.home,
            w.now,
            DocKind::Routine,
            "good_night",
            None,
            false,
            Cause::system(),
        )
        .unwrap();
    w.collect();
    assert_eq!(w.confirm_all().len(), 5);
    w.advance(59 * SECOND);
    assert!(w.sent().is_empty());
    w.advance(2 * SECOND);
    assert_eq!(w.confirm_all().len(), 7);
    // A scene, applied on its own.
    let run = w
        .engine
        .run_now(
            &w.home,
            w.now,
            DocKind::Scene,
            "evening",
            None,
            false,
            Cause::system(),
        )
        .unwrap();
    w.collect();
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 4);
    assert!(
        sent.iter()
            .all(|s| s.cause.by == CauseBy::Scene && s.cause.parent.as_deref() == Some(run.as_str()))
    );
    let t = &w.traces(DocKind::Scene, "evening")[0];
    assert_eq!(t.result, "finished");
    assert_eq!(t.steps[0].id, "apply");
    assert_eq!(t.steps[0].result.as_deref(), Some("confirmed"));
}

#[test]
fn replacing_a_rule_stops_its_runs() {
    let mut w = World::new(NIGHT);
    let doc = rule(
        "slow",
        json!([motion_to(true)]),
        json!([{ "id": "wait", "do": "delay", "for": { "duration": "PT1H" } }, on("d_hall_lamp")]),
    );
    w.put(doc.clone());
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    assert_eq!(w.engine.state(DocKind::Rule, "slow").unwrap().running, 1);
    w.put(doc);
    assert_eq!(w.engine.state(DocKind::Rule, "slow").unwrap().running, 0);
    assert_eq!(w.last_trace("slow").result, "stopped");
    w.advance(2 * HOUR);
    assert!(w.sent().is_empty());
    assert!(w.engine.next_wake().is_none(), "nothing left to wake for");
}

#[test]
fn waiting_runs_survive_a_restart() {
    let mut w = World::new(NIGHT);
    let hall = example("hall-light-at-night.rule.json");
    let slow = rule(
        "slow",
        json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }]),
        json!([{ "id": "wait", "do": "delay", "for": { "duration": "PT1H" } }, on("d_bedside_lamp")]),
    );
    let changed = rule(
        "changed",
        json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }]),
        json!([{ "id": "wait", "do": "delay", "for": { "duration": "PT1H" } }]),
    );
    w.put(hall.clone());
    w.put(slow.clone());
    w.put(changed.clone());
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    w.preset(
        "d_hall_motion",
        "main",
        "illuminance_measurement",
        "illuminance",
        Data::Number(5.0),
    );
    motion(&mut w, true);
    w.confirm_all();
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    w.advance(10 * MINUTE);
    let saved = w.engine.save_runs();
    assert_eq!(saved["runs"].as_array().unwrap().len(), 3);

    // The core stops for twenty minutes, then starts with the same documents
    // (one of them edited meanwhile).
    let mut after = World::new(NIGHT);
    after.now = w.now + 20 * MINUTE;
    after.home = w.home.clone();
    after.engine.load(hall, &after.home, after.now);
    after.engine.load(slow, &after.home, after.now);
    let mut edited = changed;
    edited["name"] = json!("Changed meanwhile");
    after.engine.load(edited, &after.home, after.now);
    after.engine.recheck_all(&after.home, after.now);
    assert_eq!(after.engine.restore_runs(&saved, &after.home, after.now), 2);
    assert_eq!(after.traces(DocKind::Rule, "changed")[0].result, "stopped");
    // The hall rule still waits until the hall is empty for five minutes.
    after.change(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    after.advance(5 * MINUTE + SECOND);
    assert_eq!(after.confirm_all().len(), 3);
    assert_eq!(after.last_trace("hall_light_at_night").result, "finished");
    // The delay counted the time the core was stopped: it ends an hour after
    // the press, 25 minutes from now.
    after.advance(24 * MINUTE);
    assert!(after.sent().is_empty());
    after.advance(2 * MINUTE);
    assert_eq!(
        after.confirm_all().iter().map(short).collect::<Vec<_>>(),
        vec!["d_bedside_lamp.onoff.turn_on"]
    );
}

#[test]
fn expressions_history_count_random_and_time_ranges() {
    let mut w = World::new(NIGHT);
    w.home.history.insert(
        (
            (
                "d_living_climate".into(),
                "main".into(),
                "temperature_measurement".into(),
                "temperature".into(),
            ),
            "mean".into(),
        ),
        22.5,
    );
    let cond = json!({ "op": "and", "args": [
        { "op": "gt", "args": [
            { "history": "mean", "of": { "device": "d_living_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" }, "over": "PT1H" },
            { "number": 22, "unit": "celsius" }
        ] },
        { "op": "eq", "args": [
            { "count": { "place": "p_hall", "kind": "light" }, "capability": "onoff", "value": "on" },
            { "number": 2 }
        ] },
        { "op": "between", "args": [
            { "fn": "random", "args": [{ "duration": "PT1M" }, { "duration": "PT2M" }] },
            { "duration": "PT1M" }, { "duration": "PT2M" }
        ] },
        { "fn": "in_time_range", "args": [{ "time_of_day": "20:00" }, { "time_of_day": "06:00" }] },
        { "op": "not", "args": [{ "fn": "is_weekday" }] },
        { "fn": "person_home", "args": [{ "person": "u_amy" }] },
        { "op": "eq", "args": [
            { "op": "round", "args": [{ "op": "div", "args": [{ "number": 10 }, { "number": 3 }] }, { "number": 1 }] },
            { "number": 3.3 }
        ] },
        { "op": "lt", "args": [
            { "op": "add", "args": [{ "number": 20, "unit": "celsius" }, { "number": 9, "unit": "fahrenheit" }] },
            { "number": 25.1, "unit": "celsius" }
        ] }
    ] });
    let mut doc = rule(
        "all_of_it",
        json!([motion_to(true)]),
        json!([on("d_bedside_lamp")]),
    );
    doc["if"] = cond;
    w.put(doc);
    w.preset("d_hall_light", "main", "onoff", "on", Data::Bool(true));
    w.preset("d_hall_light_2", "main", "onoff", "on", Data::Bool(true));
    w.preset("d_hall_lamp", "main", "onoff", "on", Data::Bool(false));
    w.preset(
        "d_hall_motion",
        "main",
        "occupancy",
        "occupied",
        Data::Bool(false),
    );
    motion(&mut w, true);
    let t = w.last_trace("all_of_it");
    let c = t.condition.unwrap();
    assert_eq!(c.result, Some(true), "{:#?}", c.values);
    assert_eq!(c.values["/args/1/args/0"], json!({ "number": 2 }));
}

fn presence(id: &str, who: Value, which: Option<&str>, change: &str) -> Value {
    let mut t = json!({ "id": id, "kind": "presence", "who": who, "change": change, "place": "p_home" });
    if let Some(w) = which {
        t["which"] = json!(w);
    }
    t
}

/// Who fired each rule, in order: the rule's id and `trigger.person`.
fn fired(w: &mut World, rules: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for r in rules {
        for t in w.engine.traces(DocKind::Rule, r).iter().rev() {
            if t.result != "ignored" && t.condition.as_ref().is_none_or(|c| c.result == Some(true)) {
                out.push((
                    (*r).to_owned(),
                    t.trigger.facts["person"].as_str().unwrap_or("").to_owned(),
                ));
            }
        }
    }
    out.sort();
    out
}

fn visitor(w: &mut World, id: &str, name: &str) {
    w.home.people.insert(
        id.into(),
        homesm_rules::PersonInfo {
            id: id.into(),
            name: name.into(),
            home: Some(false),
            asleep: false,
            role: homesm_rules::Role::Visitor,
            tracked: true,
            signs_in: false,
            zone: None,
        },
    );
}

#[test]
fn presence_first_last_visitors_and_lists() {
    let mut w = World::new(NIGHT);
    // Amy is home, Ben away; Cleo visits.
    visitor(&mut w, "u_cleo", "Cleo");
    w.put(rule(
        "first",
        json!([presence("p", json!("anyone"), Some("first"), "arrives")]),
        json!([on("d_hall_lamp")]),
    ));
    w.put(rule(
        "last",
        json!([presence("p", json!("anyone"), Some("last"), "leaves")]),
        json!([on("d_hall_lamp")]),
    ));
    w.put(rule(
        "all_in",
        json!([presence("p", json!("everyone"), None, "arrives")]),
        json!([on("d_hall_lamp")]),
    ));
    w.put(rule(
        "guest",
        json!([presence("p", json!("visitors"), None, "arrives")]),
        json!([on("d_hall_lamp")]),
    ));
    w.put(rule(
        "each",
        json!([presence("p", json!("anyone"), None, "arrives")]),
        json!([on("d_hall_lamp")]),
    ));
    w.put(rule(
        "pair_out",
        json!([presence("p", json!(["u_amy", "u_ben"]), Some("last"), "leaves")]),
        json!([on("d_hall_lamp")]),
    ));
    let all = ["first", "last", "all_in", "guest", "each", "pair_out"];
    // A visitor arriving is no resident's arrival.
    w.presence("u_cleo", true);
    assert_eq!(fired(&mut w, &all), vec![("guest".into(), "u_cleo".into())]);
    // Ben arrives: not the first (Amy is home), the last of everyone.
    w.presence("u_ben", true);
    assert_eq!(
        fired(&mut w, &all),
        vec![
            ("all_in".into(), "u_ben".into()),
            ("each".into(), "u_ben".into()),
            ("guest".into(), "u_cleo".into())
        ]
    );
    // Both leave; the visitor still home does not keep the home occupied.
    w.presence("u_amy", false);
    w.presence("u_ben", false);
    let f = fired(&mut w, &all);
    assert!(f.contains(&("last".into(), "u_ben".into())), "{f:?}");
    assert!(f.contains(&("pair_out".into(), "u_ben".into())), "{f:?}");
    assert!(!f.contains(&("last".into(), "u_amy".into())), "{f:?}");
    // The first to come back.
    w.presence("u_amy", true);
    assert!(fired(&mut w, &["first"]).contains(&("first".into(), "u_amy".into())));
}

#[test]
fn presence_the_last_asleep_and_the_first_awake() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "night",
        json!([presence("p", json!("anyone"), Some("last"), "falls_asleep")]),
        json!([on("d_hall_lamp")]),
    ));
    w.put(rule(
        "morning",
        json!([presence("p", json!("anyone"), Some("first"), "wakes_up")]),
        json!([on("d_hall_lamp")]),
    ));
    w.presence("u_ben", true);
    w.sleep("u_amy", true);
    assert!(fired(&mut w, &["night"]).is_empty(), "Ben is still up");
    w.sleep("u_ben", true);
    assert_eq!(fired(&mut w, &["night"]), vec![("night".into(), "u_ben".into())]);
    w.sleep("u_amy", false);
    w.sleep("u_ben", false);
    assert_eq!(
        fired(&mut w, &["morning"]),
        vec![("morning".into(), "u_amy".into())]
    );
    // The functions read the household.
    w.put(rule(
        "check",
        json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }]),
        json!([{ "id": "if", "do": "if", "branches": [{ "when": { "op": "and", "args": [ { "fn": "everyone_home" }, { "op": "eq", "args": [ { "fn": "people_home" }, { "number": 2 } ] } ] }, "then": [on("d_kitchen_light")] }] }]),
    ));
    w.sent();
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert!(w.sent().iter().any(|s| s.device == "d_kitchen_light"));
}

#[test]
fn presence_step_and_the_unlock_after_an_arrival() {
    let mut w = World::new(NIGHT);
    w.put(rule(
        "good_night",
        json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }]),
        json!([{ "id": "sleep", "do": "presence", "person": "everyone_home", "set": "asleep" }]),
    ));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let marked: Vec<_> = w
        .log
        .iter()
        .filter_map(|o| match o {
            Output::Presence { people, set, .. } => Some((people.clone(), *set)),
            _ => None,
        })
        .collect();
    assert_eq!(
        marked,
        vec![(vec!["u_amy".to_owned()], homesm_rules::PresenceSet::Asleep)]
    );
    // An unlock in a run an arrival started waits for the arriving person.
    w.put(rule(
        "unlock",
        json!([presence("p", json!(["u_ben"]), None, "arrives")]),
        json!([{ "id": "open", "do": "command", "target": { "device": "d_front_lock", "part": "main" }, "capability": "lock", "command": "unlock" },
               { "id": "light", "do": "command", "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" }]),
    ));
    w.presence("u_ben", true);
    let s = w.sent();
    assert_eq!(
        s[0].confirm.as_deref(),
        Some("u_ben"),
        "{:?}",
        s.iter().map(short).collect::<Vec<_>>()
    );
    w.outcome(&s[0].op, Outcome::Failed);
    let s = w.sent();
    assert_eq!(s[0].confirm, None, "a lamp needs no confirmation");
    // Someone who cannot confirm: the check says so.
    visitor(&mut w, "u_mia", "Mia");
    let p = w.refused(rule(
        "kids",
        json!([presence("p", json!(["u_mia"]), None, "arrives")]),
        json!([{ "id": "open", "do": "command", "target": { "device": "d_front_lock", "part": "main" }, "capability": "lock", "command": "unlock" }]),
    ));
    assert!(p.iter().any(|x| x.at == "/when/0/who"), "{p:?}");
    // everyone takes no which.
    let p = w.refused(rule(
        "bad",
        json!([presence("p", json!("everyone"), Some("first"), "arrives")]),
        json!([on("d_hall_lamp")]),
    ));
    assert!(p.iter().any(|x| x.at == "/when/0/which"), "{p:?}");
}
