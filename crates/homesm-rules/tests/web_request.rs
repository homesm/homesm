//! The step `web_request`: a method, an address and a body with values go
//! to a web service as `web_request.request`, each value written for where
//! it goes; the run waits for the outcome and puts the answer's body in a
//! text variable; a failure runs the `failed` steps, then `on_failure`; a
//! dry run sends nothing; the check refuses what does not fit.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeMap;

use common::*;
use homesm_base::{Cause, CauseBy, Data, Outcome};
use homesm_rules::{DocKind, Output};
use serde_json::{Value, json};

const NOON: &str = "2026-11-07T12:00:00Z";

fn web_home(w: &mut World) {
    w.home.add(
        "d_api",
        "Garden API",
        "web_service",
        "p_home",
        vec![cap("web_request", &["last_status"])],
    );
    w.home.internet.push("d_api".into());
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

fn rule(step: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": "report", "name": "Report", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [step, { "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "Answer: " }, { "expr": { "var": "reply" } }] }] })
}

fn request() -> Value {
    json!({ "id": "send", "do": "web_request", "service": { "device": "d_api", "part": "main" },
        "method": "POST", "path": [{ "text": "/rooms/Living room/" }, { "expr": { "text": "a b/c" } }],
        "headers": [{ "name": "X-Room", "value": [{ "text": "living" }] }],
        "body": [{ "text": "{\"room\": \"" }, { "expr": { "text": "the \"big\" one" } }, { "text": "\", \"t\": " }, temperature(), { "text": "}" }],
        "into": "reply",
        "failed": [{ "id": "sorry", "do": "notify", "to": "everyone", "message": [{ "text": "It did not go." }] }] })
}

fn press(w: &mut World) {
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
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

fn step(w: &World, id: &str) -> (Option<String>, String) {
    let t = w.last_trace("report");
    let s = t
        .steps
        .iter()
        .find(|s| s.id == id)
        .expect("the step in the trace");
    (s.result.clone(), s.note.clone().unwrap_or_default())
}

#[test]
fn the_request_goes_with_its_values_and_its_answer_comes_back() {
    let mut w = World::new(NOON);
    web_home(&mut w);
    let doc = w.put(rule(request()));
    let st = w.engine.state(doc.kind(), doc.id()).unwrap();
    assert!(st.problems.is_empty(), "{:#?}", st.problems);
    assert!(st.needs_internet);
    press(&mut w);
    let sent = w.sent();
    assert_eq!(sent.len(), 1);
    let s = &sent[0];
    assert_eq!(short(s), "d_api.web_request.request");
    assert_eq!(s.args["method"], Data::Text("post".into()));
    // Its own text as written; the value percent-encoded.
    assert_eq!(s.args["path"], Data::Text("/rooms/Living room/a%20b%2Fc".into()));
    let body = s.args["body"].as_str().unwrap();
    assert_eq!(body, "{\"room\": \"the \\\"big\\\" one\", \"t\": 21.5 °C}");
    assert_eq!(s.args["content_type"], Data::Text("application/json".into()));
    assert_eq!(s.args["headers"], Data::Text("X-Room: living".into()));
    w.engine.on_command_result(
        &w.home,
        w.now,
        &s.op,
        Outcome::Confirmed,
        Some("the service answered 200"),
        Some(&BTreeMap::from([(
            "body".to_owned(),
            Data::Text("{\"ok\":true}".into()),
        )])),
    );
    w.collect();
    assert_eq!(messages(&w), vec!["Answer: {\"ok\":true}"]);
    let (result, note) = step(&w, "send");
    assert_eq!(result.as_deref(), Some("confirmed"));
    assert!(
        note.starts_with("sent POST «/rooms/Living room/a%20b%2Fc»"),
        "{note}"
    );
}

#[test]
fn a_refused_request_runs_its_failed_steps() {
    let mut w = World::new(NOON);
    web_home(&mut w);
    let mut r = request();
    r["on_failure"] = json!("stop");
    w.put(rule(r));
    press(&mut w);
    let s = w.sent().remove(0);
    w.engine.on_command_result(
        &w.home,
        w.now,
        &s.op,
        Outcome::Failed,
        Some("the service answered 503"),
        None,
    );
    w.collect();
    assert_eq!(step(&w, "send").0.as_deref(), Some("failed"));
    assert_eq!(messages(&w), vec!["It did not go."]);
    assert_eq!(w.last_trace("report").result, "error");
}

#[test]
fn a_dry_run_sends_nothing() {
    let mut w = World::new(NOON);
    web_home(&mut w);
    w.put(rule(request()));
    w.engine
        .try_run(
            &w.home,
            w.now,
            DocKind::Rule,
            "report",
            None,
            true,
            Cause::new(CauseBy::Person, "u_amy"),
            None,
            &[],
            &[],
        )
        .unwrap();
    w.collect();
    assert!(w.sent().is_empty());
    let (result, note) = step(&w, "send");
    assert_eq!(result.as_deref(), Some("dry"));
    assert!(note.starts_with("would send d_api main POST"), "{note}");
}

#[test]
fn the_check_refuses_what_does_not_fit() {
    let mut w = World::new(NOON);
    web_home(&mut w);
    for (change, at) in [
        (
            json!({ "service": { "device": "d_living_climate", "part": "main" } }),
            "/then/0/service",
        ),
        (json!({ "method": "TRACE" }), "/then/0/method"),
        (
            json!({ "headers": [{ "name": "Content-Type", "value": [{ "text": "x" }] }] }),
            "/then/0/headers/0/name",
        ),
        (json!({ "into": "Reply" }), "/then/0/into"),
        (json!({ "timeout": "PT5M" }), "/then/0/timeout"),
    ] {
        let mut r = request();
        for (k, v) in change.as_object().unwrap() {
            r[k] = v.clone();
        }
        let problems = w.refused(rule(r));
        assert!(
            problems.iter().any(|p| p.at.starts_with(at)),
            "{at}: {problems:#?}"
        );
    }
}
