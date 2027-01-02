//! The step `ask_ai`: a question with values in it goes to an AI model as
//! `language_model.ask`, the run waits for the answer and puts it in a text
//! variable; no answer in time, a failed one or none at all runs its
//! `failed` steps, then `on_failure`. A dry run asks nothing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeMap;

use common::*;
use homesm_base::time::SECOND;
use homesm_base::{Cause, CauseBy, Data, Outcome};
use homesm_rules::{
    DeviceInfo, DocKind, Output, PartInfo, PretendStep, ProblemCode, StepPretend, instantiate,
};
use serde_json::{Value, json};

const NOON: &str = "2026-11-07T12:00:00Z";

/// Claude as the online services module describes it, and a text helper.
fn ai_home(w: &mut World) {
    w.home.add(
        "d_claude",
        "Claude",
        "ai_model",
        "p_home",
        vec![cap(
            "language_model",
            &[
                "answer",
                "model",
                "requests_today",
                "daily_limit",
                "input_tokens_today",
                "output_tokens_today",
            ],
        )],
    );
    w.home
        .add("d_note", "Note", "helper", "p_home", vec![cap("text", &["text"])]);
    w.home.internet.push("d_claude".into());
    w.preset(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(21.5),
    );
}

fn temperature() -> Value {
    json!({ "expr": { "value": { "device": "d_living_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" } } })
}

/// Asks on a press of the bedside button, then tells everyone the answer.
fn rule(ask: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": "advice", "name": "Advice", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [ask, { "id": "tell", "do": "notify", "to": "everyone", "message": [{ "expr": { "var": "advice" } }] }] })
}

fn ask() -> Value {
    json!({ "id": "ask", "do": "ask_ai", "ai": { "device": "d_claude", "part": "main" },
        "prompt": [{ "text": "It is " }, temperature(), { "text": " in the living room. Open a window?" }],
        "max_words": 20, "into": "advice" })
}

fn with_failed(mut a: Value) -> Value {
    a["failed"] =
        json!([{ "id": "sorry", "do": "notify", "to": "everyone", "message": [{ "text": "No advice." }] }]);
    a
}

fn press(w: &mut World) {
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
}

fn answer(text: &str) -> BTreeMap<String, Data> {
    BTreeMap::from([("answer".to_owned(), Data::Text(text.into()))])
}

fn messages(w: &World) -> Vec<String> {
    w.notifications()
        .iter()
        .map(|o| match o {
            Output::Notify { message, .. } => message.clone(),
            _ => unreachable!(),
        })
        .collect()
}

fn step_trace(w: &World, id: &str) -> (Option<String>, String) {
    let t = w.last_trace("advice");
    let s = t
        .steps
        .iter()
        .find(|s| s.id == id)
        .expect("the step in the trace");
    (s.result.clone(), s.note.clone().unwrap_or_default())
}

#[test]
fn the_answer_goes_into_the_variable_and_on_into_the_message() {
    let mut w = World::new(NOON);
    ai_home(&mut w);
    let doc = w.put(rule(ask()));
    let st = w.engine.state(doc.kind(), doc.id()).unwrap();
    assert!(st.problems.is_empty(), "{:#?}", st.problems);
    assert!(st.needs_internet, "an AI model needs the internet");
    press(&mut w);
    let sent = w.sent();
    assert_eq!(sent.len(), 1);
    let s = &sent[0];
    assert_eq!(short(s), "d_claude.language_model.ask");
    let prompt = s.args["prompt"].as_str().unwrap();
    assert!(
        prompt.starts_with("It is 21.5") && prompt.ends_with("Open a window?"),
        "{prompt}"
    );
    assert_eq!(s.args["max_words"], Data::Number(20.0));
    assert_eq!(s.cause.by, CauseBy::Rule);
    // Nothing goes on before the answer.
    assert!(w.notifications().is_empty());
    w.engine.on_command_result(
        &w.home,
        w.now,
        &s.op,
        Outcome::Confirmed,
        Some("Claude Haiku 5.5 answered in 1.2 s"),
        Some(&answer("Yes, for ten minutes.")),
    );
    w.collect();
    assert_eq!(messages(&w), vec!["Yes, for ten minutes."]);
    let (result, note) = step_trace(&w, "ask");
    assert_eq!(result.as_deref(), Some("confirmed"));
    assert!(note.starts_with("asked «It is 21.5"), "{note}");
    assert!(note.ends_with("answered «Yes, for ten minutes.»"), "{note}");
    assert_eq!(w.last_trace("advice").result, "finished");
}

#[test]
fn no_answer_in_time_runs_the_failed_steps() {
    let mut w = World::new(NOON);
    ai_home(&mut w);
    w.put(rule(with_failed(ask())));
    press(&mut w);
    assert_eq!(w.sent().len(), 1);
    // 30 s and the engine's grace of a second: no outcome came.
    w.advance(30 * SECOND);
    assert!(w.notifications().is_empty());
    w.advance(SECOND + 1);
    let (result, note) = step_trace(&w, "ask");
    assert_eq!(result.as_deref(), Some("unknown"));
    assert!(note.contains("no outcome came in time"), "{note}");
    // The failed steps, then the run goes on: the variable has no answer.
    assert_eq!(messages(&w)[0], "No advice.");
    assert_eq!(messages(&w).len(), 2);
    assert_eq!(w.last_trace("advice").result, "finished_with_problems");
}

#[test]
fn a_failed_question_or_one_without_an_answer_fails_the_step() {
    for (outcome, result) in [
        (Outcome::Failed, None),
        (Outcome::Confirmed, None),
        (Outcome::Sent, None),
        (Outcome::Confirmed, Some(answer("   "))),
    ] {
        let mut w = World::new(NOON);
        ai_home(&mut w);
        let mut a = with_failed(ask());
        a["on_failure"] = json!("stop");
        w.put(rule(a));
        press(&mut w);
        let s = w.sent().remove(0);
        w.engine.on_command_result(
            &w.home,
            w.now,
            &s.op,
            outcome,
            Some("Anthropic is overloaded (529)"),
            result.as_ref(),
        );
        w.collect();
        let (r, _) = step_trace(&w, "ask");
        assert_eq!(r.as_deref(), Some("failed"), "{outcome:?}");
        // Its failed steps, then on_failure: the run stops before telling.
        assert_eq!(messages(&w), vec!["No advice."], "{outcome:?}");
        assert_eq!(w.last_trace("advice").result, "error", "{outcome:?}");
    }
}

#[test]
fn a_question_too_long_with_its_values_is_not_sent() {
    let mut w = World::new(NOON);
    ai_home(&mut w);
    w.preset("d_note", "main", "text", "text", Data::Text("x".repeat(4000)));
    let mut a = with_failed(ask());
    a["prompt"] = json!([{ "text": "Read this: " }, { "expr": { "value": { "device": "d_note", "part": "main", "capability": "text", "value": "text" } } }]);
    w.put(rule(a));
    press(&mut w);
    assert!(w.sent().is_empty());
    let (r, note) = step_trace(&w, "ask");
    assert_eq!(r.as_deref(), Some("failed"));
    assert!(
        note.contains("4011 characters long with its values, at most 4000"),
        "{note}"
    );
    assert_eq!(messages(&w)[0], "No advice.");
}

#[test]
fn a_dry_run_asks_nothing() {
    let mut w = World::new(NOON);
    ai_home(&mut w);
    w.put(rule(ask()));
    w.engine
        .try_run(
            &w.home,
            w.now,
            DocKind::Rule,
            "advice",
            None,
            true,
            Cause::new(CauseBy::Person, "u_amy"),
            None,
            &[],
            &[],
        )
        .unwrap();
    w.collect();
    assert!(w.sent().is_empty(), "nothing goes to the AI model");
    let t = w.last_trace("advice");
    assert!(t.dry);
    let s = &t.steps[0];
    assert_eq!(s.result.as_deref(), Some("dry"));
    let note = s.note.clone().unwrap();
    assert!(
        note.starts_with("would ask d_claude main «It is 21.5") && note.ends_with("; nothing was sent"),
        "{note}"
    );
}

#[test]
fn the_check_wants_an_ai_model_and_a_text_variable() {
    let mut w = World::new(NOON);
    ai_home(&mut w);
    // Not an AI model.
    let mut a = ask();
    a["ai"] = json!({ "device": "d_hall_lamp", "part": "main" });
    let p = w.refused(rule(a));
    assert!(has(&p, "/then/0/ai", ProblemCode::WrongType), "{p:#?}");
    // A group or the part that fired is refused as it is read.
    for t in [
        json!({ "place": "p_home", "kind": "ai_model" }),
        json!({ "trigger": "part" }),
    ] {
        let mut a = ask();
        a["ai"] = t;
        let p = w.refused(rule(a));
        assert!(has(&p, "/then/0/ai", ProblemCode::Shape), "{p:#?}");
    }
    // The answer is text: a number variable cannot take it.
    let mut r = rule(ask());
    r["variables"] = json!([{ "name": "advice", "type": "number", "unit": "count" }]);
    let p = w.refused(r);
    assert!(p.iter().any(|x| x.code == ProblemCode::WrongType), "{p:#?}");
    // Declared as text, it is the step's.
    let mut r = rule(ask());
    r["variables"] = json!([{ "name": "advice", "type": "text" }]);
    w.put(r);
    // A limit beyond a command's, too many words, too long a question.
    let mut a = ask();
    a["timeout"] = json!("PT2M");
    let p = w.refused(rule(a));
    assert!(has(&p, "/then/0/timeout", ProblemCode::Limit), "{p:#?}");
    let mut a = ask();
    a["max_words"] = json!(301);
    let p = w.refused(rule(a));
    assert!(has(&p, "/then/0/max_words", ProblemCode::Shape), "{p:#?}");
    let mut a = ask();
    a["prompt"] = json!(
        (0..9)
            .map(|_| json!({ "text": "y".repeat(500) }))
            .collect::<Vec<_>>()
    );
    let p = w.refused(rule(a));
    assert!(has(&p, "/then/0/prompt", ProblemCode::Limit), "{p:#?}");
    // A value in the question that is not one.
    let mut a = ask();
    a["prompt"][1] = json!({ "expr": { "value": { "device": "d_gone", "part": "main", "capability": "text", "value": "text" } } });
    let p = w.refused(rule(a));
    assert!(p.iter().any(|x| x.at.starts_with("/then/0/prompt/1")), "{p:#?}");
}

#[test]
fn the_example_asks_about_the_washing_weather() {
    let mut w = World::new(NOON);
    ai_home(&mut w);
    let part = |id: &str, values: &[&str]| PartInfo {
        id: id.into(),
        kind: None,
        capabilities: vec![cap("weather", values)],
    };
    w.home.devices.insert(
        "d_weather".into(),
        DeviceInfo {
            id: "d_weather".into(),
            name: "Weather".into(),
            kind: "weather".into(),
            place: Some("p_home".into()),
            parts: vec![
                part("now", &["temperature", "humidity", "wind_speed"]),
                part("today", &["precipitation"]),
            ],
            online: true,
            firmware_too_old: false,
        },
    );
    let doc = w.put(example("washing-weather.rule.json"));
    let st = w.engine.state(doc.kind(), doc.id()).unwrap();
    assert!(st.problems.is_empty(), "{:#?}", st.problems);
    assert!(st.needs_internet);
}

#[test]
fn a_recipe_asks_which_ai_model() {
    let mut w = World::new(NOON);
    ai_home(&mut w);
    let mut a = ask();
    a["ai"] = json!({ "blank": "model" });
    let recipe = json!({ "format": 1, "type": "recipe", "id": "advice_recipe", "name": "Advice",
        "blanks": [{ "id": "model", "title": "Which AI model", "type": "part", "capability": "language_model" }],
        "rule": rule(a) });
    let recipe = w.put(recipe);
    let made = instantiate(
        &recipe,
        &json!({ "model": { "device": "d_claude", "part": "main" } }),
        "advice",
        "Advice",
    )
    .unwrap();
    assert_eq!(
        made["then"][0]["ai"],
        json!({ "device": "d_claude", "part": "main" })
    );
    w.put(made);
}

#[test]
fn a_dry_run_can_pretend_the_answer_or_a_failure() {
    let mut w = World::new(NOON);
    ai_home(&mut w);
    let mut a = ask();
    a["failed"] = json!([{ "id": "no_advice", "do": "notify", "to": "everyone", "message": [{ "text": "No advice" }] }]);
    w.put(rule(a));
    let try_with = |w: &mut World, outcome: StepPretend| {
        w.engine
            .try_run(
                &w.home,
                w.now,
                DocKind::Rule,
                "advice",
                None,
                true,
                Cause::new(CauseBy::Person, "u_amy"),
                None,
                &[],
                &[PretendStep {
                    step: "ask".into(),
                    outcome,
                }],
            )
            .unwrap();
        w.collect();
    };
    try_with(&mut w, StepPretend::Answer("Take an umbrella".into()));
    assert!(w.sent().is_empty());
    let s = &w.last_trace("advice").steps[0];
    assert_eq!(s.result.as_deref(), Some("answered"));
    assert!(
        s.note
            .clone()
            .unwrap()
            .ends_with("pretended: answered «Take an umbrella»"),
        "{:?}",
        s.note
    );
    try_with(&mut w, StepPretend::Failed);
    let ids: Vec<String> = w
        .last_trace("advice")
        .steps
        .iter()
        .map(|s| s.id.clone())
        .collect();
    assert_eq!(ids[..2], ["ask".to_owned(), "no_advice".to_owned()]);
}

#[test]
fn a_question_may_name_mcp_servers_whose_tools_it_may_use() {
    let mut w = World::new(NOON);
    ai_home(&mut w);
    w.home.add(
        "d_notes",
        "Notes",
        "mcp_server",
        "p_home",
        vec![cap("mcp_tools", &["tools", "names"])],
    );
    let mut a = ask();
    a["tools"] = json!(["d_notes"]);
    let doc = w.put(rule(a.clone()));
    let st = w.engine.state(doc.kind(), doc.id()).unwrap();
    assert!(st.problems.is_empty(), "{:#?}", st.problems);
    press(&mut w);
    let sent = w.sent();
    assert_eq!(sent[0].args["tools"], Data::Text("d_notes".into()));
    // A device that is no server, one that is not there, the same twice, too many.
    for (tools, at, code) in [
        (json!(["d_claude"]), "/then/0/tools/0", ProblemCode::WrongType),
        (json!(["d_gone"]), "/then/0/tools/0", ProblemCode::UnknownId),
        (json!(["d_notes", "d_notes"]), "/then/0/tools", ProblemCode::Shape),
        (
            json!(["d_a", "d_b", "d_c", "d_d", "d_e"]),
            "/then/0/tools",
            ProblemCode::Shape,
        ),
    ] {
        let mut a = ask();
        a["tools"] = tools;
        let p = w.refused(rule(a));
        assert!(has(&p, at, code), "{p:#?}");
    }
    // A recipe names none: the home that uses it adds its own.
    a["ai"] = json!({ "blank": "model" });
    let recipe = json!({ "format": 1, "type": "recipe", "id": "notes_recipe", "name": "Notes",
        "blanks": [{ "id": "model", "title": "Which AI model", "type": "part", "capability": "language_model" }],
        "rule": rule(a) });
    let p = w.refused(recipe);
    assert!(p.iter().any(|x| x.at.ends_with("/tools")), "{p:#?}");
}
