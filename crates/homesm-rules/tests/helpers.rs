//! The core's helpers in rules: a time trigger at the time a date and time
//! helper holds, a text within its length, a button on the screen, a
//! counter, times of day as values, and formulas.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::{DAY, MINUTE};
use homesm_rules::{Gives, ProblemCode, check_formula};
use serde_json::{Value, json};

/// Monday, 06:00 in the home's time zone.
const MORNING: &str = "2026-11-09T06:00:00Z";

fn rule(id: &str, when: Value, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "when": when, "then": then })
}

fn lamp_on() -> Value {
    json!({ "id": "on", "do": "command", "target": { "device": "d_hall_lamp", "part": "main" }, "capability": "onoff", "command": "turn_on" })
}

fn reference(d: &str, c: &str, v: &str) -> Value {
    json!({ "device": d, "part": "main", "capability": c, "value": v })
}

fn val(d: &str, c: &str, v: &str) -> Value {
    json!({ "value": reference(d, c, v) })
}

fn at_value(d: &str, c: &str, v: &str, days: Option<Value>) -> Value {
    let mut t = json!({ "id": "at", "kind": "time", "at": reference(d, c, v) });
    if let Some(days) = days {
        t["days"] = days;
    }
    rule("at", json!([t]), json!([lamp_on()]))
}

fn problems(w: &World, v: &Value) -> Vec<homesm_rules::Problem> {
    w.engine.check(v, &w.home).err().unwrap_or_default()
}

#[test]
fn a_rule_starts_at_the_time_a_helper_holds() {
    let mut w = World::new(MORNING);
    w.preset(
        "d_alarm_time",
        "main",
        "date_time",
        "time",
        Data::Text("06:30".into()),
    );
    w.put(at_value("d_alarm_time", "date_time", "time", None));
    w.advance(29 * MINUTE);
    assert!(w.confirm_all().is_empty());
    w.advance(2 * MINUTE);
    assert_eq!(w.confirm_all().len(), 1, "at 06:30");
    assert_eq!(w.last_trace("at").trigger.facts["time"], json!("06:30"));
    // Moved later the same morning: it starts again then, once.
    w.change(
        "d_alarm_time",
        "main",
        "date_time",
        "time",
        Data::Text("07:00".into()),
    );
    w.advance_to("2026-11-09T06:59:00Z");
    assert!(w.confirm_all().is_empty());
    w.advance_to("2026-11-09T07:01:00Z");
    assert_eq!(w.confirm_all().len(), 1, "at 07:00");
    w.advance(DAY);
    assert_eq!(w.confirm_all().len(), 1, "the next day at 07:00");
    // With no reading it waits for one.
    w.change("d_alarm_time", "main", "date_time", "time", Data::Null);
    w.advance(DAY);
    assert!(w.confirm_all().is_empty());
}

#[test]
fn a_rule_starts_once_at_the_instant_a_helper_holds() {
    let mut w = World::new(MORNING);
    w.preset(
        "d_holiday_starts",
        "main",
        "date_time",
        "at",
        Data::Text("2026-11-09T09:00:00.000Z".into()),
    );
    w.put(at_value("d_holiday_starts", "date_time", "at", None));
    w.advance_to("2026-11-09T08:59:00Z");
    assert!(w.confirm_all().is_empty());
    w.advance_to("2026-11-09T09:01:00Z");
    assert_eq!(w.confirm_all().len(), 1);
    w.advance(2 * DAY);
    assert!(w.confirm_all().is_empty(), "an instant happens once");
    w.change(
        "d_holiday_starts",
        "main",
        "date_time",
        "at",
        Data::Text("2026-11-12T09:00:00.000Z".into()),
    );
    w.advance_to("2026-11-12T09:01:00Z");
    assert_eq!(w.confirm_all().len(), 1, "set again, it starts again");
}

#[test]
fn a_time_trigger_needs_a_time_of_day_or_an_instant() {
    let w = World::new(MORNING);
    assert!(
        problems(
            &w,
            &at_value("d_alarm_time", "date_time", "time", Some(json!(["mon"])))
        )
        .is_empty()
    );
    let count = at_value("d_coffees", "counter", "count", None);
    assert!(has(&problems(&w, &count), "/when/0/at", ProblemCode::WrongType));
    let days = at_value("d_holiday_starts", "date_time", "at", Some(json!(["mon"])));
    assert!(has(&problems(&w, &days), "/when/0/days", ProblemCode::Shape));
    let missing = at_value("d_nothing", "date_time", "time", None);
    assert!(has(
        &problems(&w, &missing),
        "/when/0/at/device",
        ProblemCode::UnknownId
    ));
}

#[test]
fn a_time_of_day_compares_and_is_set() {
    let mut w = World::new(MORNING);
    w.preset(
        "d_alarm_time",
        "main",
        "date_time",
        "time",
        Data::Text("06:45".into()),
    );
    let mut r = rule(
        "set",
        json!([{ "id": "p", "kind": "event", "target": { "device": "d_doorbell_button", "part": "main" }, "capability": "push_button", "event": "pressed" }]),
        json!([
            { "id": "t", "do": "command", "target": { "device": "d_alarm_time", "part": "main" }, "capability": "date_time", "command": "set", "args": { "time": { "time_of_day": "07:15" } } },
            { "id": "a", "do": "command", "target": { "device": "d_holiday_starts", "part": "main" }, "capability": "date_time", "command": "set", "args": { "at": { "fn": "today_at", "args": [{ "time_of_day": "08:00" }] } } },
            { "id": "c", "do": "command", "target": { "device": "d_coffees", "part": "main" }, "capability": "counter", "command": "increment", "args": { "by": { "number": 2 } } }
        ]),
    );
    r["if"] =
        json!({ "op": "lt", "args": [val("d_alarm_time", "date_time", "time"), { "time_of_day": "07:00" }] });
    w.put(r);
    w.event("d_doorbell_button", "main", "push_button", "pressed", &[]);
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0].args["time"], Data::Text("07:15".into()));
    // Instants travel as text: 08:00 in London in November.
    assert_eq!(sent[1].args["at"], Data::Text("2026-11-09T08:00:00.000Z".into()));
    assert_eq!(sent[2].args["by"], Data::Number(2.0));
    // A time of day is not a number.
    let mut bad = rule(
        "bad",
        json!([{ "id": "p", "kind": "event", "target": { "device": "d_doorbell_button", "part": "main" }, "capability": "push_button", "event": "pressed" }]),
        json!([lamp_on()]),
    );
    bad["if"] = json!({ "op": "lt", "args": [val("d_alarm_time", "date_time", "time"), { "number": 7 }] });
    assert!(has(&problems(&w, &bad), "/if", ProblemCode::WrongType));
}

#[test]
fn a_text_is_set_within_its_length() {
    let w = World::new(MORNING);
    let set = |text: &str| {
        rule(
            "note",
            json!([{ "id": "p", "kind": "event", "target": { "device": "d_doorbell_button", "part": "main" }, "capability": "push_button", "event": "pressed" }]),
            json!([{ "id": "s", "do": "command", "target": { "device": "d_note", "part": "main" }, "capability": "text", "command": "set_text", "args": { "text": { "text": text } } }]),
        )
    };
    assert!(problems(&w, &set("Pizza tonight")).is_empty());
    assert!(has(
        &problems(&w, &set("A note far longer than twenty")),
        "/then/0/args/text/text",
        ProblemCode::OutOfRange
    ));
}

#[test]
fn formulas_read_values_and_counts() {
    let mut w = World::new(MORNING);
    w.preset(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(21.5),
    );
    w.preset("d_hall_light", "main", "onoff", "on", Data::Bool(true));
    w.preset("d_hall_light_2", "main", "onoff", "on", Data::Bool(false));
    // A number of a quantity, in the unit asked for.
    let warmer = json!({ "op": "add", "args": [val("d_living_climate", "temperature_measurement", "temperature"), { "number": 9, "unit": "fahrenheit" }] });
    let f = check_formula(&warmer, &w.home).unwrap();
    assert_eq!(f.gives, Gives::Number(Some("temperature")));
    assert_eq!(f.eval(&w.home, Some("celsius")), Data::Number(26.5));
    assert_eq!(f.values().len(), 1);
    // A count of parts: a plain number.
    let on = json!({ "count": { "place": "p_hall", "kind": "light" }, "capability": "onoff", "value": "on" });
    let f = check_formula(&on, &w.home).unwrap();
    assert_eq!(f.gives, Gives::Number(None));
    assert_eq!(f.eval(&w.home, None), Data::Number(1.0));
    assert_eq!(f.counted(), vec![("onoff".to_owned(), "on".to_owned())]);
    // True or false; without a reading, no result.
    let cold = json!({ "op": "lt", "args": [val("d_living_climate", "temperature_measurement", "temperature"), { "number": 19, "unit": "celsius" }] });
    let f = check_formula(&cold, &w.home).unwrap();
    assert_eq!(f.gives, Gives::Bool);
    assert_eq!(f.eval(&w.home, None), Data::Bool(false));
    w.preset(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Null,
    );
    assert_eq!(f.eval(&w.home, None), Data::Null);
    // Nothing that changes with time, history or presence; types are checked.
    for bad in [
        json!({ "op": "gt", "args": [{ "fn": "now" }, { "fn": "today_at", "args": [{ "time_of_day": "07:00" }] }] }),
        json!({ "history": "mean", "of": reference("d_living_climate", "temperature_measurement", "temperature"), "over": "PT1H" }),
        json!({ "about": "unchanged_for", "of": reference("d_hall_light", "onoff", "on") }),
        json!({ "var": "x" }),
        json!({ "number": 3 }),
        val("d_alarm_time", "date_time", "time"),
    ] {
        assert!(check_formula(&bad, &w.home).is_err(), "{bad}");
    }
    let wrong = json!({ "op": "add", "args": [val("d_living_climate", "temperature_measurement", "temperature"), { "number": 1, "unit": "lux" }] });
    let p = check_formula(&wrong, &w.home).unwrap_err();
    assert_eq!(p[0].code, ProblemCode::WrongUnit);
}
