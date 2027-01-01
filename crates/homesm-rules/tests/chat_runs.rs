//! Chat in the engine: a message that starts a rule, the step
//! `send_message` with its key, parts, wait and answers, the person behind a
//! run carried and lost, the pace of the home's messages, the mark under a
//! message said to the home, a run kept across a restart, and words that are
//! never written anywhere (docs/contracts/rules.md, "Chat", "Causes and
//! loops", "Traces").
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::time::{MINUTE, SECOND};
use homesm_base::{Cause, CauseBy, Data, Outcome};
use homesm_rules::{
    DocKind, Engine, HomeHears, Limits, MessageKey, MessagePart, MessageReplyTo, MessageValue, Output,
    PretendStep, RunPerson, STORE_BY_MS, STORE_LIMIT_MS, StepPretend, Stored, Taken, cause_has_person,
    lost_cause, run_of_cause,
};
use serde_json::{Value, json};

const AT: &str = "2026-11-24T12:00:00Z";
/// A word no note, trace or kept run may hold.
const SECRET: &str = "xylophone";

fn rule(id: &str, when: Value, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "when": when, "then": then })
}

fn said(extra: Value) -> Value {
    let mut t = json!({ "id": "said", "kind": "message", "in": "home" });
    if let (Some(t), Some(e)) = (t.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            t.insert(k.clone(), v.clone());
        }
    }
    json!([t])
}

fn button() -> Value {
    json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" },
             "capability": "button", "event": "pressed" }])
}

fn press_button(w: &mut World) {
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
}

fn on(device: &str) -> Value {
    json!({ "id": format!("on_{device}"), "do": "command", "target": { "device": device, "part": "main" },
            "capability": "onoff", "command": "turn_on" })
}

fn tell() -> Value {
    json!({ "id": "n", "do": "notify", "to": "everyone", "message": [{ "text": "heard" }] })
}

fn write(id: &str, to: &str, text: Value) -> Value {
    json!({ "id": id, "do": "send_message", "to": to, "text": text })
}

fn ask(wait: &str) -> Value {
    json!({ "id": "ask", "do": "send_message", "to": "home",
            "text": [{ "text": "Who hangs up the washing?" }],
            "actions": [{ "label": "I will", "answer": "mine" }, { "label": "Later", "answer": "later" },
                        { "label": "Porch light", "routine": "porch_light_10_min" }],
            "wait": wait, "answer_into": "answer", "answered_by_into": "who" })
}

fn step<'a>(t: &'a homesm_rules::Trace, id: &str) -> &'a homesm_rules::TraceStep {
    t.steps
        .iter()
        .rev()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("no step {id} in {t:#?}"))
}

fn person(p: &str, named: bool) -> Option<RunPerson> {
    Some(RunPerson {
        person: Some(p.into()),
        at_home: true,
        named,
    })
}

/// Everything the engine writes about runs, as text: traces, kept runs.
fn written(w: &World, ids: &[&str]) -> String {
    let mut out = serde_json::to_string(&w.engine.save_runs()).unwrap();
    for id in ids {
        for kind in [DocKind::Rule, DocKind::Routine] {
            out.push_str(&serde_json::to_string(&w.engine.traces(kind, id)).unwrap());
        }
    }
    out
}

// --- the trigger

#[test]
fn the_good_night_example_runs_as_its_writer() {
    let mut w = chat_world_at(AT);
    w.put(example("chat-good-night-to-home.rule.json"));
    let text = format!("Good  night, {SECRET}");
    let h = w.hear(&message("m_1", "home", "u_amy", &text));
    assert_eq!(h.runs, 1);
    // The routine dims the lights as Amy; the rule does not name her.
    let dims = w.sent();
    assert!(!dims.is_empty());
    assert!(
        dims.iter().all(|s| s.person == person("u_amy", false)),
        "{dims:#?}"
    );
    assert!(
        dims.iter()
            .all(|s| s.cause.parent.as_deref().is_some_and(cause_has_person))
    );
    for s in &dims {
        w.outcome(&s.op, Outcome::Confirmed);
    }
    // The routine's delay is the run's first wait: the mark is set.
    assert_eq!(
        w.marks(),
        vec![("m_1".into(), "done", Some("good_night_to_home".into()))]
    );
    w.advance(MINUTE);
    let off = w.sent();
    for s in &off {
        w.outcome(&s.op, Outcome::Confirmed);
    }
    let lock = w.sent();
    assert_eq!(lock.len(), 1, "{lock:#?}");
    assert_eq!(short(&lock[0]), "d_front_door.lock.lock");
    assert_eq!(lock[0].person, person("u_amy", false));
    w.outcome(&lock[0].op, Outcome::Confirmed);
    let msgs = w.messages();
    assert_eq!(msgs.len(), 1);
    let Output::Message {
        conversation,
        parts,
        reply_to,
        quiet,
        key,
        ..
    } = &msgs[0]
    else {
        panic!()
    };
    assert_eq!(conversation, "home");
    assert_eq!(*reply_to, Some(MessageReplyTo::Message("m_1".into())));
    assert!(*quiet);
    assert_eq!(parts[0], MessagePart::Text("Good night. ".into()));
    assert!(matches!(
        parts[1],
        MessagePart::Value(MessageValue::Number { unit: None, .. })
    ));
    assert_eq!(key.step, "answer");
    assert_eq!(key.pass, 1);
    w.store_all();
    let t = w.last_trace("good_night_to_home");
    assert_eq!(t.result, "finished", "{t:#?}");
    assert_eq!(step(&t, "answer").result.as_deref(), Some("sent"));
    let f = &t.trigger.facts;
    assert_eq!(f["person"], json!("u_amy"));
    assert_eq!(f["conversation"], json!("home"));
    assert_eq!(f["text"], json!("‹message, 22 characters›"));
    assert_eq!(f["matched"], json!("contains"));
    // The mark is told once.
    assert_eq!(w.marks().len(), 1);
    assert!(!written(&w, &["good_night_to_home", "good_night"]).contains(SECRET));
}

#[test]
fn only_what_the_home_hears_starts_a_rule() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", said(json!({})), json!([tell()])));
    // Not said to the home, where it hears only what is said to it.
    let mut m = message("m_1", "home", "u_amy", "hello");
    m.said_to_home = false;
    assert_eq!(w.hear(&m).runs, 0);
    assert!(w.marks().is_empty());
    // Where it hears everything: it starts the rule, and gets no mark.
    w.home.conversations.get_mut("home").unwrap().hears = HomeHears::Everything;
    assert_eq!(w.hear(&m).runs, 1);
    assert!(w.marks().is_empty());
    // The home's own messages, a wall panel's, and with chat off: nothing.
    let mut own = message("m_2", "home", "u_amy", "hello");
    own.writer = None;
    assert_eq!(w.hear(&own).runs, 0);
    let mut panel = message("m_3", "home", "u_amy", "hello");
    panel.at_panel = true;
    assert_eq!(w.hear(&panel).runs, 0);
    w.home.chat = false;
    assert_eq!(w.hear(&message("m_4", "home", "u_amy", "hello")).runs, 0);
    w.home.chat = true;
    assert!(w.marks().is_empty());
    // A message that waited more than 10 minutes came too late.
    let mut late = message("m_5", "home", "u_amy", "hello");
    late.waited_ms = 10 * MINUTE + 1;
    assert_eq!(w.hear(&late).runs, 0);
    assert_eq!(w.marks(), vec![("m_5".into(), "too_late", None)]);
    let mut in_time = message("m_6", "home", "u_amy", "hello");
    in_time.waited_ms = 10 * MINUTE;
    assert_eq!(w.hear(&in_time).runs, 1);
}

#[test]
fn who_where_which_words_and_a_picture() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "kids",
        said(json!({ "from": ["g_kids"], "words": { "starts_with": ["buy"] } })),
        json!([tell()]),
    ));
    w.put(rule(
        "exactly",
        said(json!({ "words": { "equals": ["good night"] }, "with_picture": false })),
        json!([tell()]),
    ));
    w.put(rule(
        "trip",
        json!([{ "id": "said", "kind": "message", "in": "cv_trip", "with_picture": true }]),
        json!([tell()]),
    ));
    assert_eq!(w.hear(&message("m_1", "home", "u_amy", "buy milk")).runs, 0);
    assert_eq!(w.hear(&message("m_2", "home", "u_ben", "Buy milk")).runs, 1);
    assert_eq!(
        w.hear(&message("m_3", "home", "u_ben", "please buy milk")).runs,
        0
    );
    assert_eq!(w.hear(&message("m_4", "home", "u_amy", "Good  Night")).runs, 1);
    assert_eq!(
        w.hear(&message("m_5", "home", "u_amy", "good night, all")).runs,
        0
    );
    let mut pic = message("m_6", "home", "u_amy", "good night");
    pic.picture = true;
    assert_eq!(w.hear(&pic).runs, 0);
    assert_eq!(w.hear(&message("m_7", "cv_trip", "u_amy", "look")).runs, 0);
    let mut pic = message("m_8", "cv_trip", "u_amy", "look");
    pic.picture = true;
    assert_eq!(w.hear(&pic).runs, 1);
    // What no rule took has nothing for it.
    let marks = w.marks();
    assert!(marks.contains(&("m_1".into(), "nothing", None)), "{marks:?}");
    assert!(
        marks.contains(&("m_2".into(), "done", Some("kids".into()))),
        "{marks:?}"
    );
}

#[test]
fn a_rule_is_started_by_messages_at_most_20_times_a_minute() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", said(json!({})), json!([tell()])));
    for n in 0..20 {
        assert_eq!(w.hear(&message(&format!("m_{n}"), "home", "u_amy", "hi")).runs, 1);
    }
    assert_eq!(w.hear(&message("m_20", "home", "u_amy", "hi")).runs, 0);
    let t = w.last_trace("r");
    assert_eq!(t.result, "ignored");
    let note = t.trigger.facts["note"].as_str().unwrap();
    assert!(
        note.starts_with("limit_reached: messages started it 20 times"),
        "{note}"
    );
    assert_eq!(
        w.engine.chat_issue_of(DocKind::Rule, "r").map(|x| x.0),
        Some("limit_reached")
    );
    assert_eq!(w.marks().last().unwrap().1, "nothing");
    w.advance(MINUTE);
    assert_eq!(w.hear(&message("m_21", "home", "u_amy", "hi")).runs, 1);
}

#[test]
fn a_rule_whose_saver_left_the_conversation_hears_nothing() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", said(json!({})), json!([tell()])));
    w.put(rule(
        "any",
        json!([{ "id": "said", "kind": "message", "in": "any" }]),
        json!([tell()]),
    ));
    w.home.saver_left("r", "home");
    w.home.saver_left("any", "home");
    assert_eq!(w.hear(&message("m_1", "home", "u_amy", "hi")).runs, 0);
    let t = w.last_trace("r");
    assert_eq!(t.result, "ignored");
    assert!(
        t.trigger.facts["note"]
            .as_str()
            .unwrap()
            .starts_with("not_member")
    );
    assert_eq!(
        w.engine.chat_issue_of(DocKind::Rule, "r").map(|x| x.0),
        Some("not_member")
    );
    // `any` is only the conversations its saver is in: no trace for the others.
    assert!(w.traces(DocKind::Rule, "any").is_empty());
    assert_eq!(w.hear(&message("m_2", "cv_trip", "u_amy", "hi")).runs, 1);
    // Saved again by a member: Rule health no longer shows it.
    w.home.saver_out.clear();
    w.put(rule("r", said(json!({})), json!([tell()])));
    assert_eq!(w.engine.chat_issue_of(DocKind::Rule, "r"), None);
}

#[test]
fn the_homes_own_message_and_its_own_change_start_nothing() {
    let mut w = chat_world_at(AT);
    // A rule that answers what is said, and is started by its own lamp too.
    let mut doc = rule(
        "r",
        said(json!({})),
        json!([on("d_hall_lamp"), write("w", "reply", json!([{ "text": "hi" }]))]),
    );
    doc["when"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "lamp", "kind": "value_changes",
            "value": { "device": "d_hall_lamp", "part": "main", "capability": "onoff", "value": "on" } }));
    w.put(doc);
    w.preset("d_hall_lamp", "main", "onoff", "on", Data::Bool(false));
    assert_eq!(w.hear(&message("m_1", "home", "u_amy", "hi")).runs, 1);
    w.confirm_all();
    let ts = w.traces(DocKind::Rule, "r");
    assert!(
        ts.iter().any(|t| t.result == "ignored"
            && t.trigger.facts["note"]
                == json!("the change that started it was caused by this rule's own run")),
        "the lamp's change was the rule's own: {ts:#?}"
    );
    let msgs = w.store_all();
    assert_eq!(msgs.len(), 1);
    // The home's message, as the core gives it back, starts nothing.
    let mut own = message("m_home0", "home", "u_amy", "hi");
    own.writer = None;
    assert_eq!(w.hear(&own).runs, 0);
}

// --- the step

#[test]
fn the_text_is_handed_over_as_parts_with_typed_values() {
    let mut w = chat_world_at(AT);
    w.preset(
        "d_living_climate",
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(21.5),
    );
    w.preset(
        "d_living_thermostat",
        "main",
        "thermostat",
        "mode",
        Data::Text("heat".into()),
    );
    w.put(rule(
        "r",
        button(),
        json!([write("w", "home", json!([
            { "text": "It is " },
            { "expr": { "value": { "device": "d_living_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" } } },
            { "text": ", " },
            { "expr": { "value": { "device": "d_living_thermostat", "part": "main", "capability": "thermostat", "value": "mode" } } },
            { "text": ", " },
            { "expr": { "person": "u_ben" } },
            { "expr": { "duration": "PT90M" } },
            { "expr": { "value": { "device": "d_living_climate", "part": "main", "capability": "humidity_measurement", "value": "humidity" } } },
            { "expr": { "bool": true } }
        ]))]),
    ));
    press_button(&mut w);
    let msgs = w.messages();
    let Output::Message { parts, .. } = &msgs[0] else {
        panic!()
    };
    assert_eq!(parts[0], MessagePart::Text("It is ".into()));
    assert_eq!(
        parts[1],
        MessagePart::Value(MessageValue::Number {
            number: 21.5,
            unit: Some("celsius".into())
        })
    );
    assert_eq!(
        parts[3],
        MessagePart::Value(MessageValue::Option {
            option: "heat".into(),
            capability: Some("thermostat".into()),
            field: Some("mode".into())
        })
    );
    assert_eq!(
        parts[5],
        MessagePart::Person {
            id: "u_ben".into(),
            name: "Ben".into()
        }
    );
    assert_eq!(parts[6], MessagePart::Value(MessageValue::Duration(90 * MINUTE)));
    // No result is "–"; true or false are words.
    assert_eq!(parts[7], MessagePart::Text("–".into()));
    assert_eq!(parts[8], MessagePart::Text("yes".into()));
    // Not stored yet: the step waits for chat.
    assert!(w.last_trace("r").steps[0].ended.is_none());
    w.store_all();
    let t = w.last_trace("r");
    assert_eq!(t.result, "finished");
    assert_eq!(t.steps[0].result.as_deref(), Some("sent"));
}

#[test]
fn a_wait_ends_with_an_answer_from_someone_whose_answer_counts() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", button(), json!([ask("PT30M"), on("d_hall_lamp")])));
    press_button(&mut w);
    let msgs = w.messages();
    let Output::Message {
        actions,
        wait_until,
        key,
        ..
    } = &msgs[0]
    else {
        panic!()
    };
    assert_eq!(*wait_until, Some(w.now + 30 * MINUTE));
    assert_eq!(actions[2].id, "routine.porch_light_10_min");
    let key = key.clone();
    // Nothing waits for an answer before chat stored it.
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::NotWaiting);
    w.store_all();
    assert!(
        w.log.iter().any(|o| matches!(o, Output::SaveRuns)),
        "kept when the wait starts"
    );
    // A routine's button runs its routine as whoever pressed it, and the wait goes on.
    let ran = w.press(&key, "routine.porch_light_10_min", "u_ben");
    assert!(matches!(ran, Taken::Routine(Ok(_))), "{ran:?}");
    let porch = w.sent();
    assert_eq!(short(&porch[0]), "d_porch_light.onoff.turn_on");
    assert_eq!(porch[0].person, person("u_ben", false));
    // Someone who is not a member, and a button the message does not have.
    assert_eq!(w.press(&key, "mine", "u_zed"), Taken::Refused);
    assert_eq!(w.press(&key, "never", "u_ben"), Taken::Refused);
    assert_eq!(w.press(&key, "routine.good_night", "u_ben"), Taken::Refused);
    assert!(w.sent().is_empty());
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::Answered);
    let lamp = w.sent();
    assert_eq!(short(&lamp[0]), "d_hall_lamp.onoff.turn_on");
    assert_eq!(
        lamp[0].person,
        person("u_ben", false),
        "not named: no answer_from"
    );
    assert!(
        w.log
            .iter()
            .any(|o| matches!(o, Output::MessageWaitOver { key: k } if *k == key))
    );
    assert_eq!(w.press(&key, "later", "u_amy"), Taken::NotWaiting);
    w.outcome(&lamp[0].op, Outcome::Confirmed);
    let t = w.last_trace("r");
    let s = step(&t, "ask");
    assert_eq!(s.result.as_deref(), Some("answered"));
    assert!(
        s.note.as_deref().unwrap().contains("answer: mine, by u_ben"),
        "{s:?}"
    );
}

#[test]
fn answer_from_names_and_limits_who_may_answer() {
    let mut w = chat_world_at(AT);
    let mut a = ask("PT30M");
    a["answer_from"] = json!(["g_kids"]);
    w.put(rule("r", button(), json!([a, on("d_hall_lamp")])));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.store_all();
    assert_eq!(w.press(&key, "mine", "u_amy"), Taken::Refused);
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::Answered);
    assert_eq!(w.sent()[0].person, person("u_ben", true));
}

#[test]
fn with_no_answer_the_variables_have_no_value() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        button(),
        json!([ask("PT30M"), { "id": "which", "do": "if", "branches": [
            { "when": { "op": "eq", "args": [{ "var": "answer" }, { "option": "mine" }] }, "then": [on("d_hall_lamp")] }
        ], "else": [on("d_kitchen_light")] }]),
    ));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.store_all();
    w.advance(30 * MINUTE);
    assert_eq!(short(&w.sent()[0]), "d_kitchen_light.onoff.turn_on");
    assert_eq!(
        step(&w.last_trace("r"), "ask").result.as_deref(),
        Some("no_answer")
    );
    assert!(
        w.log
            .iter()
            .any(|o| matches!(o, Output::MessageWaitOver { key: k } if *k == key))
    );
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::NotWaiting);
}

#[test]
fn a_reply_in_words_is_the_answer_and_starts_nothing() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        button(),
        json!([{ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "Where are you?" }],
                 "wait": "PT10M", "reply_into": "words", "answered_by_into": "who", "answer_from": ["u_amy"] },
               write("back", "home", json!([{ "expr": { "var": "who" } }, { "text": " says: " }, { "expr": { "var": "words" } }]))]),
    ));
    w.put(rule("listen", said(json!({})), json!([tell()])));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.store_all();
    // From someone whose answer does not count: an ordinary message.
    let mut other = message("m_1", "home", "u_ben", "I am here");
    other.reply_to = Some(key.clone());
    assert_eq!(w.hear(&other).runs, 1);
    let text = format!("on my way, {SECRET}");
    let mut reply = message("m_2", "home", "u_amy", &text);
    reply.reply_to = Some(key.clone());
    let h = w.hear(&reply);
    assert!(h.reply);
    assert_eq!(h.runs, 0, "a reply a wait takes starts nothing");
    let msgs = w.messages();
    let Output::Message { parts, source, .. } = &msgs[0] else {
        panic!()
    };
    assert_eq!(
        parts[0],
        MessagePart::Person {
            id: "u_amy".into(),
            name: "Amy".into()
        }
    );
    assert_eq!(
        parts[2],
        MessagePart::Words(homesm_rules::PartWords(text.clone()))
    );
    assert_eq!(*source, Some(("u_amy".into(), "m_2".into())));
    // Its Debug is the placeholder too.
    assert!(!format!("{msgs:?}").contains(SECRET));
    w.store_all();
    let t = w.last_trace("r");
    let s = step(&t, "ask");
    assert_eq!(s.result.as_deref(), Some("replied"));
    assert!(!written(&w, &["r", "listen"]).contains(SECRET));
}

#[test]
fn nobody_and_no_message() {
    let mut w = chat_world_at(AT);
    w.home.members("cv_garden", &[]);
    let mut doc = rule(
        "r",
        said(json!({})),
        json!([
            write("w", "cv_garden", json!([{ "text": "hi" }])),
            write("x", "reply", json!([{ "text": "hi" }]))
        ]),
    );
    doc["when"]
        .as_array_mut()
        .unwrap()
        .extend(button().as_array().unwrap().clone());
    w.put(doc);
    // Started by the button: no message to reply to.
    press_button(&mut w);
    let t = w.last_trace("r");
    assert_eq!(step(&t, "w").result.as_deref(), Some("nobody"));
    assert_eq!(step(&t, "x").result.as_deref(), Some("no_message"));
    assert_eq!(t.result, "finished");
    assert!(w.messages().is_empty());
}

#[test]
fn a_steps_trace_records_the_conversation_it_writes_in() {
    let mut w = chat_world_at(AT);
    let mut doc = rule(
        "r",
        said(json!({ "in": "cv_trip" })),
        json!([
            write("f", "home", json!([{ "text": "to Family" }])),
            write("t", "cv_trip", json!([{ "text": "to Trip" }])),
            write("x", "reply", json!([{ "text": "back" }])),
            on("d_porch_light")
        ]),
    );
    doc["when"]
        .as_array_mut()
        .unwrap()
        .extend(button().as_array().unwrap().clone());
    w.put(doc);
    let store = |w: &mut World| {
        for _ in 0..3 {
            w.store_all();
        }
        w.confirm_all();
    };
    // Started by a message in Trip: Family as a document names it, Trip,
    // and a reply in Trip; another kind of step records none.
    assert_eq!(w.hear(&message("m_1", "cv_trip", "u_amy", "porch")).runs, 1);
    store(&mut w);
    let t = w.last_trace("r");
    assert_eq!(t.result, "finished");
    let at = |t: &homesm_rules::Trace, id: &str| step(t, id).conversation.clone();
    assert_eq!(at(&t, "f").as_deref(), Some("home"));
    assert_eq!(at(&t, "t").as_deref(), Some("cv_trip"));
    assert_eq!(at(&t, "x").as_deref(), Some("cv_trip"));
    assert_eq!(at(&t, "on_d_porch_light"), None);
    // As the API's Trace: `conversation` on the step, left out where none.
    let v = serde_json::to_value(&t).unwrap();
    assert_eq!(v["steps"][1]["conversation"], json!("cv_trip"), "{v}");
    assert!(v["steps"][3].get("conversation").is_none(), "{v}");
    // Started by the button: a reply writes nowhere and records none.
    press_button(&mut w);
    store(&mut w);
    let t = w.last_trace("r");
    assert_eq!(step(&t, "x").result.as_deref(), Some("no_message"));
    assert_eq!(at(&t, "x"), None);
    assert_eq!(at(&t, "t").as_deref(), Some("cv_trip"));
    // Recorded where nothing is written too, as the step knows where it
    // would: chat off.
    w.home.chat = false;
    press_button(&mut w);
    let t = w.last_trace("r");
    assert!(step(&t, "f").note.as_deref().unwrap().starts_with("chat_off"));
    assert_eq!(at(&t, "f").as_deref(), Some("home"));
    assert_eq!(at(&t, "t").as_deref(), Some("cv_trip"));
}

#[test]
fn nobody_whose_answer_counts_ends_the_wait() {
    let mut w = chat_world_at(AT);
    let mut a = ask("PT30M");
    a["answer_from"] = json!(["u_ben"]);
    w.put(rule("r", button(), json!([a])));
    w.home.members("home", &["u_amy"]);
    press_button(&mut w);
    let msgs = w.messages();
    let Output::Message { wait_until, .. } = &msgs[0] else {
        panic!()
    };
    assert_eq!(*wait_until, None, "written, without a wait");
    w.store_all();
    assert_eq!(step(&w.last_trace("r"), "ask").result.as_deref(), Some("nobody"));
    // While it waits, the last one whose answer counts leaves.
    w.home.members("home", &["u_amy", "u_ben"]);
    press_button(&mut w);
    w.store_all();
    w.home.members("home", &["u_amy"]);
    w.engine.on_conversation_changed(&w.home, w.now, "home");
    w.collect();
    let t = w.last_trace("r");
    assert_eq!(step(&t, "ask").result.as_deref(), Some("nobody"));
    assert_eq!(t.result, "finished");
}

#[test]
fn failures_write_nothing_and_run_the_failed_steps() {
    let mut w = chat_world_at(AT);
    let mut s = write("w", "home", json!([{ "text": "hi" }]));
    s["failed"] = json!([on("d_kitchen_light")]);
    w.put(rule("r", button(), json!([s, on("d_hall_lamp")])));
    // Chat could not store it.
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.log.clear();
    w.stored(
        &key,
        Stored::Refused {
            code: "storage_low".into(),
            why: "chat's share of the disk is full".into(),
        },
    );
    let names: Vec<String> = w.confirm_all().iter().map(short).collect();
    assert_eq!(
        names,
        vec!["d_kitchen_light.onoff.turn_on", "d_hall_lamp.onoff.turn_on"]
    );
    let t = w.last_trace("r");
    assert_eq!(t.result, "finished_with_problems");
    assert!(
        step(&t, "w")
            .note
            .as_deref()
            .unwrap()
            .ends_with("failed: storage_low: chat's share of the disk is full")
    );
    // Chat does not answer in time.
    press_button(&mut w);
    w.advance(STORE_LIMIT_MS);
    assert_eq!(w.confirm_all().len(), 2);
    assert!(
        step(&w.last_trace("r"), "w")
            .note
            .as_deref()
            .unwrap()
            .contains("failed: chat did not say")
    );
    // Chat is off; then the saver left the conversation.
    w.log.clear();
    w.home.chat = false;
    press_button(&mut w);
    assert_eq!(w.confirm_all().len(), 2);
    assert!(
        step(&w.last_trace("r"), "w")
            .note
            .as_deref()
            .unwrap()
            .starts_with("chat_off")
    );
    w.home.chat = true;
    w.home.saver_left("r", "home");
    press_button(&mut w);
    assert_eq!(w.confirm_all().len(), 2);
    assert!(
        step(&w.last_trace("r"), "w")
            .note
            .as_deref()
            .unwrap()
            .starts_with("not_member")
    );
    assert_eq!(
        w.engine.chat_issue_of(DocKind::Rule, "r").map(|x| x.0),
        Some("not_member")
    );
    assert!(w.messages().is_empty());
}

#[test]
fn a_message_too_long_with_its_values_fails() {
    let mut w = chat_world_at(AT);
    // 3,999 characters of its own, and five of a value.
    let mut text: Vec<Value> = (0..7).map(|_| json!({ "text": "a".repeat(500) })).collect();
    text.push(json!({ "text": "a".repeat(499) }));
    text.push(json!({ "expr": { "number": 12345 } }));
    w.put(rule(
        "r",
        button(),
        json!([write("w", "home", Value::Array(text))]),
    ));
    press_button(&mut w);
    assert!(w.messages().is_empty());
    let t = w.last_trace("r");
    assert!(
        t.steps[0]
            .note
            .as_deref()
            .unwrap()
            .starts_with("failed: the message is 4004 characters"),
        "{t:#?}"
    );
}

#[test]
fn each_pass_of_a_step_has_its_own_key() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        button(),
        json!([{ "id": "loop", "do": "repeat", "count": { "number": 3 },
                 "steps": [write("w", "home", json!([{ "text": "hi" }]))] }]),
    ));
    press_button(&mut w);
    let mut passes = Vec::new();
    for _ in 0..3 {
        let msgs = w.store_all();
        passes.extend(msgs.iter().map(|m| key_of(m).pass));
    }
    assert_eq!(passes, vec![1, 2, 3]);
    let k = MessageKey {
        run: "op_run_abc".into(),
        step: "w".into(),
        pass: 2,
    };
    assert_eq!(MessageKey::parse(&k.as_text()), Some(k));
}

// --- pace

fn writer_every(gap: &str, n: u32, mention: Option<Value>) -> Value {
    let mut s = write("w", "home", json!([{ "text": "hi" }]));
    if let Some(m) = mention {
        s["mention"] = m;
    }
    rule(
        "r",
        button(),
        json!([{ "id": "loop", "do": "repeat", "count": { "number": n },
                 "steps": [s, { "id": "gap", "do": "delay", "for": { "duration": gap } }] }]),
    )
}

/// Runs the repeat to its end, storing what it writes; gives how many
/// messages were written.
fn run_out(w: &mut World, gap_ms: i64, n: u32) -> usize {
    let mut written = 0;
    for _ in 0..n {
        written += w.store_all().len();
        w.advance(gap_ms);
    }
    written
}

#[test]
fn ten_messages_a_minute_into_a_conversation() {
    let mut w = chat_world_at(AT);
    w.put(writer_every("PT1S", 11, None));
    press_button(&mut w);
    assert_eq!(run_out(&mut w, SECOND, 11), 10);
    let t = w.last_trace("r");
    assert_eq!(t.result, "finished_with_problems");
    let fails: Vec<&str> = t
        .steps
        .iter()
        .filter(|s| s.id == "w" && s.result.as_deref() == Some("failed"))
        .filter_map(|s| s.note.as_deref())
        .collect();
    assert_eq!(fails.len(), 1);
    assert!(
        fails[0].starts_with("limit_reached: automations wrote 10 messages"),
        "{fails:?}"
    );
    assert_eq!(
        w.engine.chat_issue_of(DocKind::Rule, "r").map(|x| x.0),
        Some("limit_reached")
    );
}

#[test]
fn sixty_messages_an_hour_from_one_rule() {
    let mut w = chat_world_at(AT);
    w.put(writer_every("PT7S", 61, None));
    press_button(&mut w);
    assert_eq!(run_out(&mut w, 7 * SECOND, 61), 60);
}

#[test]
fn three_hundred_messages_a_day_in_a_home() {
    let mut w = chat_world_at(AT);
    w.put(writer_every("PT61S", 301, None));
    press_button(&mut w);
    assert_eq!(run_out(&mut w, 61 * SECOND, 301), 300);
}

#[test]
fn one_mention_of_everyone_in_ten_minutes() {
    let mut w = chat_world_at(AT);
    w.put(writer_every("PT1M", 11, Some(json!("everyone"))));
    press_button(&mut w);
    // The first, then the one ten minutes later.
    assert_eq!(run_out(&mut w, MINUTE, 11), 2);
}

#[test]
fn what_chat_did_not_store_gives_its_pace_back() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        button(),
        json!([write("w", "home", json!([{ "text": "Hello" }]))]),
    ));
    let result = |w: &World| {
        let t = w.last_trace("r");
        let s = step(&t, "w");
        (
            s.result.clone().unwrap_or_default(),
            s.note.clone().unwrap_or_default(),
        )
    };
    // Ten in a minute, none stored: chat refused it, there was nobody, or
    // chat did not say in time that it stored it.
    for i in 0..10 {
        press_button(&mut w);
        let key = key_of(w.messages().last().unwrap());
        match i % 3 {
            0 => w.stored(
                &key,
                Stored::Refused {
                    code: "failed".into(),
                    why: "storage_low: chat's share of the disk is full".into(),
                },
            ),
            1 => w.stored(&key, Stored::Nobody),
            _ => w.advance(STORE_LIMIT_MS),
        }
        assert_ne!(result(&w).0, "sent", "{i}");
    }
    // Nothing was written, so the pace has room for ten more in that minute.
    for i in 0..10 {
        press_button(&mut w);
        w.store_all();
        assert_eq!(result(&w).0, "sent", "{i}: {:?}", result(&w));
    }
    press_button(&mut w);
    let (r, note) = result(&w);
    assert_eq!(r, "failed");
    assert!(note.starts_with("limit_reached"), "{note}");
}

// --- the mark

#[test]
fn the_mark_is_not_allowed_when_a_command_is_left_out() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", said(json!({})), json!([on("d_hall_lamp")])));
    w.hear(&message("m_1", "home", "u_ben", "lamp"));
    let s = w.sent();
    assert_eq!(s[0].person, person("u_ben", false));
    w.engine.on_command_outcome(
        &w.home,
        w.now,
        &s[0].op,
        Outcome::Failed,
        Some("not_allowed: Ben may not control Hall lamp"),
    );
    w.collect();
    assert_eq!(w.marks(), vec![("m_1".into(), "not_allowed", Some("r".into()))]);
}

#[test]
fn a_command_left_out_after_the_first_wait_turns_the_mark() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        said(json!({})),
        json!([{ "id": "d", "do": "delay", "for": { "duration": "PT1M" } }, on("d_hall_lamp")]),
    ));
    w.hear(&message("m_1", "home", "u_ben", "lamp"));
    assert_eq!(w.marks(), vec![("m_1".into(), "done", Some("r".into()))]);
    w.advance(MINUTE);
    let s = w.sent();
    w.engine
        .on_command_outcome(&w.home, w.now, &s[0].op, Outcome::Failed, Some("not_allowed: no"));
    w.collect();
    assert_eq!(w.marks().last().unwrap().1, "not_allowed");
    assert_eq!(w.marks().len(), 2);
}

#[test]
fn a_routine_the_run_runs_turns_the_mark_too() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        said(json!({ "from": ["u_ben"] })),
        json!([{ "id": "porch", "do": "run_routine", "routine": "porch_light_10_min" }]),
    ));
    w.hear(&message("m_1", "home", "u_ben", "porch"));
    let s = w.sent();
    // The routine keeps the person, named by the rule that runs it.
    assert_eq!(s[0].person, person("u_ben", true));
    w.engine
        .on_command_outcome(&w.home, w.now, &s[0].op, Outcome::Failed, Some("not_allowed: no"));
    w.collect();
    // The routine's delay is the first wait.
    assert_eq!(w.marks(), vec![("m_1".into(), "not_allowed", Some("r".into()))]);
}

#[test]
fn a_condition_that_does_not_hold_has_nothing_for_it() {
    let mut w = chat_world_at(AT);
    let mut doc = rule("r", said(json!({})), json!([tell()]));
    doc["if"] = json!({ "op": "contains", "args": [{ "trigger": "text" }, { "text": "milk" }] });
    w.put(doc);
    w.hear(&message("m_1", "home", "u_amy", "bread"));
    w.hear(&message("m_2", "home", "u_amy", "Milk"));
    assert_eq!(
        w.marks(),
        vec![
            ("m_1".into(), "nothing", None),
            ("m_2".into(), "done", Some("r".into()))
        ]
    );
    // The comparison's result is kept, not the words.
    let t = &w.traces(DocKind::Rule, "r")[1];
    let values = serde_json::to_string(&t.condition).unwrap();
    assert!(values.contains("‹message, 5 characters›"), "{values}");
    assert!(!values.contains("bread"));
}

// --- the person behind a run

fn lamp_follows(w: &mut World, hold: Option<&str>) {
    let mut t = json!({ "id": "lamp", "kind": "value_changes", "to": { "bool": true },
        "value": { "device": "d_hall_lamp", "part": "main", "capability": "onoff", "value": "on" } });
    if let Some(h) = hold {
        t["for"] = json!(h);
    }
    w.put(rule("follows", json!([t]), json!([on("d_kitchen_light")])));
    w.preset("d_hall_lamp", "main", "onoff", "on", Data::Bool(false));
}

#[test]
fn the_person_goes_into_the_rules_its_changes_start_without_the_naming() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        said(json!({ "from": ["u_amy"] })),
        json!([on("d_hall_lamp")]),
    ));
    lamp_follows(&mut w, None);
    w.hear(&message("m_1", "home", "u_amy", "lamp"));
    let all = w.confirm_all();
    assert_eq!(all[0].person, person("u_amy", true));
    assert_eq!(short(&all[1]), "d_kitchen_light.onoff.turn_on");
    assert_eq!(all[1].person, person("u_amy", false));
}

/// Limits with a ring of one ended run, and a rule that `filler` messages
/// start and that ends at once, to push runs out of the ring.
fn small_ring() -> World {
    let limits = Limits {
        ended_runs: 1,
        ..Limits::default()
    };
    let mut w = chat_world_with(AT, limits);
    w.put(rule(
        "filler",
        said(json!({ "words": { "contains": ["filler"] } })),
        json!([tell()]),
    ));
    w
}

fn push_out_of_the_ring(w: &mut World, n: u32) {
    for i in 0..2 {
        w.hear(&message(&format!("m_filler_{n}_{i}"), "home", "u_ben", "filler"));
    }
}

#[test]
fn a_long_for_whose_run_left_the_ring_keeps_the_person_it_resolved() {
    let mut w = small_ring();
    w.put(rule(
        "r",
        said(json!({ "words": { "contains": ["lamp"] } })),
        json!([on("d_hall_lamp")]),
    ));
    lamp_follows(&mut w, Some("PT10M"));
    w.hear(&message("m_1", "home", "u_amy", "lamp"));
    // The change arrives while the run is in progress: its person is worked out now.
    let first = w.confirm_all();
    assert!(cause_has_person(first[0].cause.parent.as_deref().unwrap()));
    // The run leaves the ring long before the `for` has lasted.
    push_out_of_the_ring(&mut w, 1);
    w.advance(10 * MINUTE);
    let s = w.sent();
    assert_eq!(short(&s[0]), "d_kitchen_light.onoff.turn_on");
    assert_eq!(s[0].person, person("u_amy", false));
}

#[test]
fn a_change_whose_run_with_a_person_is_no_longer_found_has_no_right() {
    let mut w = small_ring();
    w.put(rule(
        "r",
        said(json!({ "words": { "contains": ["lamp"] } })),
        json!([on("d_hall_lamp")]),
    ));
    lamp_follows(&mut w, None);
    w.hear(&message("m_1", "home", "u_amy", "lamp"));
    let s = w.sent();
    let cause = s[0].cause.clone();
    // The run's own id has no mark; the cause carries it.
    let run = w.traces(DocKind::Rule, "r")[0].run.clone();
    assert!(!cause_has_person(&run));
    assert_eq!(cause.parent.as_deref().map(run_of_cause), Some(run.as_str()));
    w.outcome(&s[0].op, Outcome::Confirmed);
    push_out_of_the_ring(&mut w, 1);
    // The device reports the change late, after the run left the ring.
    w.change_by(
        "d_hall_lamp",
        "main",
        "onoff",
        "on",
        Data::Bool(true),
        Some(cause),
    );
    let s = w.sent();
    assert_eq!(short(&s[0]), "d_kitchen_light.onoff.turn_on");
    assert_eq!(s[0].person, Some(RunPerson::lost()));
}

#[test]
fn a_question_nobody_answered_leaves_its_run_without_a_person_after_the_ring_too() {
    let mut w = small_ring();
    w.put(notify_and_lamp());
    lamp_follows(&mut w, None);
    press_button(&mut w);
    // Nobody answers: the run has no person, and its commands carry its plain id.
    w.advance(10 * MINUTE);
    let s = w.sent();
    assert_eq!(short(&s[0]), "d_hall_lamp.onoff.turn_on");
    assert_eq!(s[0].person, None);
    let cause = s[0].cause.clone();
    assert!(!cause_has_person(cause.parent.as_deref().unwrap()));
    w.outcome(&s[0].op, Outcome::Confirmed);
    push_out_of_the_ring(&mut w, 1);
    w.change_by(
        "d_hall_lamp",
        "main",
        "onoff",
        "on",
        Data::Bool(true),
        Some(cause),
    );
    let s = w.sent();
    assert_eq!(short(&s[0]), "d_kitchen_light.onoff.turn_on");
    // It runs as any rule does: nobody behind it.
    assert_eq!(s[0].person, None);
    assert_eq!(w.last_trace("follows").result, "running");
}

#[test]
fn a_question_answered_whose_run_left_the_ring_has_no_right() {
    let mut w = small_ring();
    w.put(notify_and_lamp());
    lamp_follows(&mut w, None);
    press_button(&mut w);
    let id = notification_id(&w);
    let amy = homesm_rules::Answerer {
        person: "u_amy".into(),
        at_home: true,
    };
    w.engine.on_answer_by(&w.home, w.now, &id, "yes", Some(&amy));
    w.collect();
    let s = w.sent();
    assert_eq!(s[0].person, person("u_amy", true));
    let cause = s[0].cause.clone();
    assert!(cause_has_person(cause.parent.as_deref().unwrap()));
    w.outcome(&s[0].op, Outcome::Confirmed);
    push_out_of_the_ring(&mut w, 1);
    w.change_by(
        "d_hall_lamp",
        "main",
        "onoff",
        "on",
        Data::Bool(true),
        Some(cause),
    );
    let s = w.sent();
    assert_eq!(short(&s[0]), "d_kitchen_light.onoff.turn_on");
    assert_eq!(s[0].person, Some(RunPerson::lost()));
}

#[test]
fn after_a_restart_a_for_that_counts_again_finds_the_person_in_the_kept_ring() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", said(json!({})), json!([on("d_hall_lamp")])));
    lamp_follows(&mut w, Some("PT10M"));
    w.hear(&message("m_1", "home", "u_amy", "lamp"));
    w.confirm_all();
    // The runs kept at a stop hold the ring of ended runs.
    let kept = w.engine.save_runs();
    restart(&mut w, &kept, &["r", "follows"]);
    w.advance(10 * MINUTE);
    let s = w.sent();
    assert_eq!(s.len(), 1, "{s:#?}");
    assert_eq!(s[0].person, person("u_amy", false));
}

#[test]
fn after_a_restart_a_change_of_a_run_with_a_person_has_no_right() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", said(json!({})), json!([on("d_hall_lamp")])));
    lamp_follows(&mut w, Some("PT10M"));
    w.hear(&message("m_1", "home", "u_amy", "lamp"));
    w.confirm_all();
    // A new engine: the ring of ended runs is gone, the `for` counts again.
    let docs: Vec<Value> = ["r", "follows"]
        .iter()
        .map(|id| serde_json::to_value(w.engine.get(DocKind::Rule, id).unwrap()).unwrap())
        .collect();
    w.engine = Engine::new(Limits::default());
    w.put(example("good-night.routine.json"));
    w.put(example("porch-light-10-min.routine.json"));
    for d in docs {
        w.engine.load(d, &w.home, w.now);
    }
    w.engine.recheck_all(&w.home, w.now);
    w.advance(10 * MINUTE);
    let s = w.sent();
    assert_eq!(s.len(), 1, "{s:#?}");
    assert_eq!(s[0].person, Some(RunPerson::lost()));
}

#[test]
fn after_a_restart_a_for_on_a_value_whose_cause_was_let_go_has_no_right() {
    let mut w = chat_world_at(AT);
    lamp_follows(&mut w, Some("PT10M"));
    // The core let the lamp's cause go to keep its bound: a person stood
    // behind the change, whose run it no longer knows.
    w.change_by(
        "d_hall_lamp",
        "main",
        "onoff",
        "on",
        Data::Bool(true),
        Some(lost_cause()),
    );
    let doc = serde_json::to_value(w.engine.get(DocKind::Rule, "follows").unwrap()).unwrap();
    w.engine = Engine::new(Limits::default());
    w.engine.load(doc, &w.home, w.now);
    w.engine.recheck_all(&w.home, w.now);
    w.advance(10 * MINUTE);
    let s = w.sent();
    assert_eq!(s.len(), 1, "{s:#?}");
    assert_eq!(s[0].person, Some(RunPerson::lost()), "never as from nobody");
}

#[test]
fn a_run_with_nobody_behind_it_carries_nobody() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", button(), json!([on("d_hall_lamp")])));
    lamp_follows(&mut w, None);
    press_button(&mut w);
    let all = w.confirm_all();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|s| s.person.is_none()));
    assert!(!cause_has_person(all[0].cause.parent.as_deref().unwrap()));
}

#[test]
fn a_wait_for_a_message_makes_its_writer_the_runs_person() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        button(),
        json!([{ "id": "wf", "do": "wait_for", "timeout": "PT10M",
                 "trigger": { "id": "said", "kind": "message", "in": "home", "from": ["g_kids"] } },
               on("d_hall_lamp")]),
    ));
    press_button(&mut w);
    // Not from a kid; then the saver is no longer in the conversation.
    w.hear(&message("m_1", "home", "u_amy", "now"));
    w.home.saver_left("r", "home");
    w.hear(&message("m_2", "home", "u_ben", "now"));
    assert!(w.sent().is_empty());
    w.home.saver_out.clear();
    w.hear(&message("m_3", "home", "u_ben", &format!("now {SECRET}")));
    let s = w.sent();
    assert_eq!(s[0].person, person("u_ben", true));
    let t = w.last_trace("r");
    assert_eq!(step(&t, "wf").result.as_deref(), Some("triggered"));
    assert!(!written(&w, &["r"]).contains(SECRET));
}

// --- notifications (rules.md, "Notifications"): whoever answers is the run's person

fn notify_and_lamp() -> Value {
    rule(
        "n",
        button(),
        json!([{ "id": "ask", "do": "notify", "to": ["u_amy"], "message": [{ "text": "Lamp?" }],
                 "actions": [{ "label": "Yes", "answer": "yes" }, { "label": "Porch", "routine": "porch_light_10_min" }],
                 "wait": "PT10M", "answer_into": "a" },
               on("d_hall_lamp")]),
    )
}

fn notification_id(w: &World) -> String {
    match w.notifications().last() {
        Some(Output::Notify { id, .. }) => id.clone(),
        _ => panic!("no notification"),
    }
}

#[test]
fn whoever_answers_a_notification_is_the_runs_person_named_by_to() {
    let mut w = chat_world_at(AT);
    w.put(notify_and_lamp());
    press_button(&mut w);
    assert!(w.log.iter().any(|o| matches!(o, Output::SaveRuns)));
    let id = notification_id(&w);
    let amy = homesm_rules::Answerer {
        person: "u_amy".into(),
        at_home: false,
    };
    w.engine.on_answer_by(&w.home, w.now, &id, "yes", Some(&amy));
    w.collect();
    let s = w.sent();
    assert_eq!(
        s[0].person,
        Some(RunPerson {
            person: Some("u_amy".into()),
            at_home: false,
            named: true
        })
    );
    w.outcome(&s[0].op, Outcome::Confirmed);
    // Someone it was not sent to is not named.
    press_button(&mut w);
    let id = notification_id(&w);
    let ben = homesm_rules::Answerer {
        person: "u_ben".into(),
        at_home: true,
    };
    w.engine.on_answer_by(&w.home, w.now, &id, "yes", Some(&ben));
    w.collect();
    let s = w.sent();
    assert_eq!(short(&s[0]), "d_hall_lamp.onoff.turn_on");
    assert_eq!(s[0].person, person("u_ben", false));
    w.outcome(&s[0].op, Outcome::Confirmed);
    // A routine's button runs its routine as whoever pressed it; on a
    // notification it ends the wait with nothing, and the run keeps its person.
    press_button(&mut w);
    let id = notification_id(&w);
    w.engine
        .on_answer_by(&w.home, w.now, &id, "routine.porch_light_10_min", Some(&ben));
    w.collect();
    let s = w.sent();
    let porch = s.iter().find(|x| x.device == "d_porch_light").unwrap();
    assert_eq!(porch.person, person("u_ben", false));
    let lamp = s.iter().find(|x| x.device == "d_hall_lamp").unwrap();
    assert_eq!(lamp.person, None);
}

#[test]
fn an_answer_from_someone_not_known_has_no_right_and_dismissing_gives_no_person() {
    let mut w = chat_world_at(AT);
    w.put(notify_and_lamp());
    press_button(&mut w);
    let id = notification_id(&w);
    w.engine.on_answer(&w.home, w.now, &id, "yes");
    w.collect();
    let s = w.sent();
    assert_eq!(s[0].person, Some(RunPerson::lost()));
    w.outcome(&s[0].op, Outcome::Confirmed);
    press_button(&mut w);
    let id = notification_id(&w);
    w.engine.on_answer(&w.home, w.now, &id, "dismissed");
    w.collect();
    assert_eq!(w.sent()[0].person, None);
}

/// What the engine said since the last call about questions whose wait is
/// over: each one's id and answer.
fn overs(w: &mut World) -> Vec<(String, Option<String>)> {
    let out = w
        .log
        .iter()
        .filter_map(|o| match o {
            Output::NotifyWaitOver { id, answer } => Some((id.clone(), answer.clone())),
            _ => None,
        })
        .collect();
    w.log.clear();
    out
}

/// Whichever way a `notify` stops waiting, its question is said over, once;
/// one that waits for nothing never is.
#[test]
fn a_notifications_wait_that_ends_is_said_once_however_it_ended() {
    let mut w = chat_world_at(AT);
    let mut doc = notify_and_lamp();
    doc["then"].as_array_mut().unwrap().truncate(1);
    w.put(doc.clone());
    let asked = |w: &mut World| {
        press_button(w);
        let id = notification_id(w);
        assert!(w.engine.waits_on(&id));
        assert_eq!(overs(w), vec![]);
        id
    };
    for a in ["yes", "dismissed", "routine.porch_light_10_min"] {
        let id = asked(&mut w);
        w.engine.on_answer(&w.home, w.now, &id, a);
        w.collect();
        assert!(!w.engine.waits_on(&id));
        assert_eq!(overs(&mut w), vec![(id.clone(), Some(a.to_owned()))]);
        // A second answer comes too late.
        w.engine.on_answer(&w.home, w.now, &id, "yes");
        w.collect();
        assert_eq!(overs(&mut w), vec![]);
    }
    let id = asked(&mut w);
    w.advance(11 * MINUTE);
    assert_eq!(overs(&mut w), vec![(id, None)]);
    let id = asked(&mut w);
    let by = Cause::new(CauseBy::Person, "u_amy");
    w.engine.stop(&w.home, w.now, DocKind::Rule, "n", None, &by, None);
    w.collect();
    assert_eq!(overs(&mut w), vec![(id, None)]);
    let id = asked(&mut w);
    doc["then"][0]["wait"] = json!("PT20M");
    w.put(doc);
    w.collect();
    assert_eq!(overs(&mut w), vec![(id, None)]);
    let id = asked(&mut w);
    w.engine.remove(DocKind::Rule, "n").unwrap();
    w.collect();
    assert_eq!(overs(&mut w), vec![(id, None)]);
    // Without `wait` nobody waits, and nothing is over.
    w.put(rule("t", button(), json!([tell()])));
    press_button(&mut w);
    w.advance(11 * MINUTE);
    assert!(matches!(
        w.notifications().last(),
        Some(Output::Notify { waits: false, .. })
    ));
    assert_eq!(overs(&mut w), vec![]);
}

// --- kept across a restart

/// The engine kept at this moment, then a new one given it back, as after a
/// restart or a power cut.
fn restart(w: &mut World, kept: &Value, docs: &[&str]) {
    let docs: Vec<Value> = docs
        .iter()
        .map(|id| serde_json::to_value(w.engine.get(DocKind::Rule, id).unwrap()).unwrap())
        .collect();
    w.engine = Engine::new(Limits::default());
    w.put(example("good-night.routine.json"));
    w.put(example("porch-light-10-min.routine.json"));
    for d in docs {
        w.engine.load(d, &w.home, w.now);
    }
    w.engine.recheck_all(&w.home, w.now);
    w.engine.restore_runs(kept, &w.home, w.now);
    w.collect();
}

#[test]
fn an_answer_after_a_restart_in_the_middle_of_a_wait_is_taken() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", button(), json!([ask("PT30M"), on("d_hall_lamp")])));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.store_all();
    // A power cut: what was kept when the wait started is all there is.
    assert!(w.log.iter().any(|o| matches!(o, Output::SaveRuns)));
    let kept = w.engine.save_runs();
    w.advance(5 * MINUTE);
    restart(&mut w, &kept, &["r"]);
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::Answered);
    let s = w.sent();
    assert_eq!(short(&s[0]), "d_hall_lamp.onoff.turn_on");
    assert_eq!(s[0].person, person("u_ben", false));
}

#[test]
fn an_answer_that_ends_the_run_is_kept_at_once_and_a_power_cut_after_it_brings_back_nothing() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", button(), json!([ask("PT30M")])));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.store_all();
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::Answered);
    assert_eq!(w.last_trace("r").result, "finished");
    // A power cut before anything else is kept: the copy taken at the
    // answer holds no run of it.
    let kept = w.copy.clone();
    let text = serde_json::to_string(&kept).unwrap();
    assert!(!text.contains("\"doc_id\":\"r\""), "{text}");
    w.advance(MINUTE);
    restart(&mut w, &kept, &["r"]);
    w.advance(31 * MINUTE);
    assert!(
        w.traces(DocKind::Rule, "r").is_empty(),
        "no wait came back to run out: {:#?}",
        w.traces(DocKind::Rule, "r")
    );
    // And the rule is not held by a run in progress.
    press_button(&mut w);
    assert_eq!(w.messages().len(), 1);
}

/// A kept run is kept again when it leaves a wait for an answer and when it
/// ends, not after each command's outcome: a run of three commands after
/// its answer asks for the copy once more, at its end.
#[test]
fn a_kept_run_of_several_commands_is_kept_once_more_at_its_end_not_after_each_outcome() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        button(),
        json!([
            ask("PT30M"),
            on("d_hall_lamp"),
            on("d_kitchen_light"),
            on("d_porch_light")
        ]),
    ));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.store_all();
    let saves = |w: &World| w.log.iter().filter(|o| matches!(o, Output::SaveRuns)).count();
    let before = saves(&w);
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::Answered);
    assert_eq!(saves(&w), before + 1, "kept as it leaves the wait for its answer");
    let at_answer = saves(&w);
    for _ in 0..3 {
        let s = w.sent();
        assert_eq!(s.len(), 1, "{s:#?}");
        w.outcome(&s[0].op, Outcome::Confirmed);
    }
    assert_eq!(w.last_trace("r").result, "finished");
    assert_eq!(saves(&w) - at_answer, 1, "kept once more, as it ended");
    assert!(
        !serde_json::to_string(&w.copy)
            .unwrap()
            .contains("\"doc_id\":\"r\""),
        "the copy taken at its end holds no run of it"
    );
}

/// A reply in words that a waiting step took stays that step's answer when
/// chat hands it over again (after a power cut, its work not yet cleared
/// on the disk): heard by nothing, with no mark, whether the run that took
/// it still goes on or has ended, also from the copy kept across a restart.
#[test]
fn a_message_a_wait_took_is_heard_no_more_when_it_is_handed_over_again() {
    let mut w = chat_world_at(AT);
    let mut asking = ask("PT30M");
    asking["reply_into"] = json!("words");
    w.put(rule("r", button(), json!([asking, on("d_hall_lamp")])));
    w.put(rule("heard", said(json!({})), json!([tell()])));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.store_all();
    let mut reply = message("m_9", "home", "u_ben", "tomorrow");
    reply.reply_to = Some(key.clone());
    let h = w.hear(&reply);
    assert!(h.reply, "{h:?}");
    // Handed over again while the run goes on: nothing.
    let marks = |w: &World| {
        w.log
            .iter()
            .filter(|o| matches!(o, Output::MessageMark { .. }))
            .count()
    };
    let (m0, n0) = (marks(&w), w.notifications().len());
    let h = w.hear(&reply);
    assert_eq!((h.reply, h.wait_for, h.runs), (false, false, 0), "{h:?}");
    assert!(w.traces(DocKind::Rule, "heard").is_empty());
    // The run ends; the copy kept then is all a power cut leaves.
    let s = w.sent();
    w.outcome(&s[0].op, Outcome::Confirmed);
    assert_eq!(w.last_trace("r").result, "finished");
    let kept = w.copy.clone();
    restart(&mut w, &kept, &["r", "heard"]);
    let h = w.hear(&reply);
    assert_eq!((h.reply, h.wait_for, h.runs), (false, false, 0), "{h:?}");
    assert!(
        w.traces(DocKind::Rule, "heard").is_empty(),
        "the reply started nothing"
    );
    assert_eq!((marks(&w), w.notifications().len()), (m0, n0), "and got no mark");
}

#[test]
fn an_answer_after_which_the_run_waits_again_is_kept_as_it_is_then() {
    let mut w = chat_world_at(AT);
    let delay = json!({ "id": "later", "do": "delay", "for": { "duration": "PT10M" } });
    w.put(rule(
        "r",
        button(),
        json!([ask("PT30M"), delay, on("d_kitchen_light")]),
    ));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.store_all();
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::Answered);
    let kept = w.copy.clone();
    w.advance(MINUTE);
    restart(&mut w, &kept, &["r"]);
    // It goes on from the answer: Bob is behind it, the delay runs out.
    w.advance(9 * MINUTE);
    let s = w.sent();
    assert_eq!(s.len(), 1, "{s:#?}");
    assert_eq!(short(&s[0]), "d_kitchen_light.onoff.turn_on");
    assert_eq!(s[0].person, person("u_ben", false));
    let t = w.last_trace("r");
    assert_eq!(step(&t, "ask").result.as_deref(), Some("answered"), "{t:#?}");
    // Its end is kept too: nothing of it comes back after another cut.
    w.outcome(&s[0].op, Outcome::Confirmed);
    let t = w.last_trace("r");
    assert_eq!(t.result, "finished", "{t:#?}");
    assert!(
        !serde_json::to_string(&w.copy)
            .unwrap()
            .contains("\"doc_id\":\"r\"")
    );
}

#[test]
fn a_notifications_answer_is_kept_at_once_and_a_power_cut_after_it_never_brings_back_its_wait() {
    let mut w = chat_world_at(AT);
    w.put(notify_and_lamp());
    press_button(&mut w);
    let id = notification_id(&w);
    let amy = homesm_rules::Answerer {
        person: "u_amy".into(),
        at_home: true,
    };
    w.engine.on_answer_by(&w.home, w.now, &id, "yes", Some(&amy));
    w.collect();
    let lamp = w.sent();
    assert_eq!(short(&lamp[0]), "d_hall_lamp.onoff.turn_on");
    let kept = w.copy.clone();
    restart(&mut w, &kept, &["n"]);
    w.advance(11 * MINUTE);
    let t = w.last_trace("n");
    assert_eq!(step(&t, "ask").result.as_deref(), Some("answered"), "{t:#?}");
    assert!(w.sent().is_empty(), "the lamp is not sent again");
}

#[test]
fn only_runs_that_waited_for_an_answer_are_in_the_copy_kept_at_once() {
    let mut w = chat_world_at(AT);
    let delay = json!({ "id": "d", "do": "delay", "for": { "duration": "PT5M" } });
    w.put(rule(
        "slow",
        said(json!({})),
        json!([delay, on("d_kitchen_light")]),
    ));
    w.put(rule("r", button(), json!([ask("PT30M")])));
    w.hear(&message("m_1", "home", "u_amy", "slow"));
    press_button(&mut w);
    w.store_all();
    let text = serde_json::to_string(&w.copy).unwrap();
    assert!(text.contains("\"doc_id\":\"r\""), "{text}");
    // The rule in its delay is kept only at an orderly stop, as before: a
    // power cut never brings it back to run its steps a second time.
    assert!(!text.contains("\"doc_id\":\"slow\""), "{text}");
    assert!(
        serde_json::to_string(&w.engine.save_runs())
            .unwrap()
            .contains("\"doc_id\":\"slow\"")
    );
}

#[test]
fn a_restart_before_chat_stored_the_message_writes_it_again_with_the_same_key() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", button(), json!([ask("PT30M"), on("d_hall_lamp")])));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    let kept = w.engine.save_runs();
    w.log.clear();
    restart(&mut w, &kept, &["r"]);
    let again = w.messages();
    assert_eq!(again.len(), 1);
    assert_eq!(key_of(&again[0]), key);
    w.store_all();
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::Answered);
}

#[test]
fn a_step_written_again_after_a_restart_waits_until_its_stored_buttons_end() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", button(), json!([ask("PT30M"), on("d_hall_lamp")])));
    press_button(&mut w);
    let first = w.messages()[0].clone();
    let Output::Message { wait_until, .. } = &first else {
        panic!()
    };
    let (key, at, until) = (key_of(&first), w.now, wait_until.unwrap());
    // Chat stored it with buttons until then; the core stopped before it
    // told the engine, and starts again 3 minutes later.
    let kept = w.engine.save_runs();
    w.log.clear();
    w.advance(3 * MINUTE);
    restart(&mut w, &kept, &["r"]);
    assert_eq!(key_of(&w.messages()[0]), key, "written again with its key");
    w.stored(
        &key,
        Stored::Again {
            id: "m_home0".into(),
            at,
            until: Some(until),
        },
    );
    // The wait ends when the buttons stop working, not 30 minutes from now.
    w.advance(until - w.now - 1);
    assert!(w.last_trace("r").ended.is_none());
    w.advance(1);
    let t = w.last_trace("r");
    assert_eq!(step(&t, "ask").result.as_deref(), Some("no_answer"), "{t:#?}");
    // A message without buttons waits from when it was written.
    let mut w = chat_world_at(AT);
    let mut doc = rule(
        "r",
        button(),
        json!([{ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "When?" }],
                 "wait": "PT30M", "reply_into": "words" }]),
    );
    doc["variables"] = json!([{ "name": "words", "type": "text" }]);
    w.put(doc);
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    let at = w.now;
    let kept = w.engine.save_runs();
    w.advance(3 * MINUTE);
    restart(&mut w, &kept, &["r"]);
    w.stored(
        &key,
        Stored::Again {
            id: "m_home0".into(),
            at,
            until: None,
        },
    );
    w.advance(at + 30 * MINUTE - w.now);
    let t = w.last_trace("r");
    assert_eq!(step(&t, "ask").result.as_deref(), Some("no_answer"), "{t:#?}");
}

#[test]
fn a_notifications_wait_kept_at_its_start_takes_an_answer_after_a_restart() {
    let mut w = chat_world_at(AT);
    w.put(notify_and_lamp());
    press_button(&mut w);
    let id = notification_id(&w);
    let kept = w.engine.save_runs();
    restart(&mut w, &kept, &["n"]);
    let amy = homesm_rules::Answerer {
        person: "u_amy".into(),
        at_home: true,
    };
    w.engine.on_answer_by(&w.home, w.now, &id, "yes", Some(&amy));
    w.collect();
    assert_eq!(w.sent()[0].person, person("u_amy", true));
}

#[test]
fn a_run_kept_across_a_restart_holds_no_words_and_says_so() {
    let mut w = chat_world_at(AT);
    let mut doc = rule(
        "r",
        said(json!({})),
        json!([{ "id": "keep", "do": "set", "variable": "x", "value": { "trigger": "text" } },
               { "id": "d", "do": "delay", "for": { "duration": "PT1M" } },
               write("w", "reply", json!([{ "expr": { "var": "x" } }, { "text": " / " }, { "expr": { "trigger": "text" } }]))]),
    );
    doc["variables"] = json!([{ "name": "x", "type": "text" }]);
    w.put(doc);
    w.hear(&message("m_1", "home", "u_amy", &format!("remember {SECRET}")));
    let kept = w.engine.save_runs();
    let kept_text = serde_json::to_string(&kept).unwrap();
    assert!(!kept_text.contains(SECRET), "{kept_text}");
    assert!(kept_text.contains("‹message, 18 characters›"));
    let note = step(&w.engine.traces(DocKind::Rule, "r")[0], "keep")
        .note
        .clone()
        .unwrap();
    assert_eq!(note, "x = {\"words\":\"‹message, 18 characters›\"}");
    restart(&mut w, &kept, &["r"]);
    w.advance(MINUTE);
    let msgs = w.messages();
    let Output::Message { parts, .. } = &msgs[0] else {
        panic!()
    };
    assert_eq!(parts[0], MessagePart::Text("–".into()));
    assert_eq!(parts[2], MessagePart::Text("–".into()));
    let t = &w.engine.traces(DocKind::Rule, "r")[0];
    let n = t.trigger.facts["note"].as_str().unwrap();
    assert!(n.contains("no value for trigger.text, x"), "{n}");
    assert!(!written(&w, &["r"]).contains(SECRET));
}

#[test]
fn a_run_that_waited_its_turn_across_a_restart_says_its_words_were_not_kept() {
    let mut w = chat_world_at(AT);
    let mut doc = rule(
        "r",
        said(json!({})),
        json!([{ "id": "d", "do": "delay", "for": { "duration": "PT1M" } }]),
    );
    doc["mode"] = json!({ "kind": "queue" });
    w.put(doc);
    assert_eq!(w.hear(&message("m_1", "home", "u_amy", "first")).runs, 1);
    let second = format!("second {SECRET}");
    assert_eq!(w.hear(&message("m_2", "home", "u_amy", &second)).runs, 1);
    let kept = w.engine.save_runs();
    assert!(!serde_json::to_string(&kept).unwrap().contains(SECRET));
    restart(&mut w, &kept, &["r"]);
    w.advance(MINUTE);
    w.advance(MINUTE);
    let ts = w.engine.traces(DocKind::Rule, "r");
    assert_eq!(ts.len(), 2, "{ts:#?}");
    for t in &ts {
        let n = t.trigger.facts["note"].as_str().unwrap_or("");
        assert!(n.contains("no value for trigger.text"), "{t:#?}");
    }
    assert_eq!(ts[0].trigger.facts["text"], json!("‹message, 16 characters›"));
    assert!(!written(&w, &["r"]).contains(SECRET));
}

#[test]
fn a_wait_whose_message_chat_did_not_store_in_time_settles_its_buttons() {
    let mut w = chat_world_at(AT);
    w.put(rule("r", button(), json!([ask("PT30M")])));
    press_button(&mut w);
    let key = key_of(&w.messages()[0]);
    w.advance(STORE_LIMIT_MS);
    let t = w.last_trace("r");
    assert_eq!(step(&t, "ask").result.as_deref(), Some("failed"), "{t:#?}");
    assert!(
        w.log
            .iter()
            .any(|o| matches!(o, Output::MessageWaitOver { key: k } if *k == key)),
        "a message chat stores late asks nothing"
    );
    // Chat's late word is not taken.
    w.stored(&key, Stored::Stored("m_late".into()));
    assert_eq!(w.press(&key, "mine", "u_ben"), Taken::NotWaiting);
}

// --- dry runs and replays

#[test]
fn a_dry_run_writes_nothing_and_may_be_told_the_answer() {
    let mut w = chat_world_at(AT);
    let mut a = ask("PT30M");
    a["reply_into"] = json!("words");
    w.put(rule(
        "r",
        button(),
        json!([
            a,
            on("d_hall_lamp"),
            write("back", "home", json!([{ "expr": { "var": "words" } }]))
        ]),
    ));
    let try_it = |w: &mut World, outcome: StepPretend| {
        w.engine
            .try_run(
                &w.home,
                w.now,
                DocKind::Rule,
                "r",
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
        w.engine.traces(DocKind::Rule, "r")[0].clone()
    };
    let t = try_it(&mut w, StepPretend::AnswerBy("mine".into(), "u_ben".into()));
    assert!(t.dry);
    assert_eq!(step(&t, "ask").result.as_deref(), Some("answered"));
    // Where it would write is recorded on the step, as a real run's is.
    assert_eq!(step(&t, "ask").conversation.as_deref(), Some("home"));
    assert!(
        step(&t, "ask")
            .note
            .as_deref()
            .unwrap()
            .starts_with("would write in Family: Who hangs up the washing?")
    );
    let t = try_it(&mut w, StepPretend::Replied(format!("on my way {SECRET}")));
    assert_eq!(step(&t, "ask").result.as_deref(), Some("replied"));
    let back = step(&t, "back").note.clone().unwrap();
    assert_eq!(back, "would write in Family: ‹message, 19 characters›");
    assert!(w.messages().is_empty());
    assert!(w.sent().is_empty());
    assert!(!written(&w, &["r"]).contains(SECRET));
}

#[test]
fn a_replay_hears_no_message_and_writes_none() {
    let mut w = chat_world_at(AT);
    w.engine = Engine::for_replay(Limits::default());
    w.put(rule("m", said(json!({})), json!([tell()])));
    w.put(rule(
        "r",
        button(),
        json!([write("w", "home", json!([{ "text": "hi" }]))]),
    ));
    assert_eq!(w.hear(&message("m_1", "home", "u_amy", "hi")).runs, 0);
    assert!(w.marks().is_empty());
    press_button(&mut w);
    assert!(w.messages().is_empty());
    let t = w.last_trace("r");
    assert_eq!(t.steps[0].result.as_deref(), Some("dry"));
    assert_eq!(t.steps[0].conversation.as_deref(), Some("home"));
}

// --- words a conversation allows to be passed on

#[test]
fn words_passed_on_are_named_for_the_activity_log_and_kept_out_of_notes() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "buy",
        json!([{ "id": "said", "kind": "message", "in": "cv_trip" }]),
        json!([{ "id": "add", "do": "command", "target": { "device": "d_to_do", "part": "main" },
                 "capability": "list", "command": "add", "args": { "text": { "trigger": "text" } } },
               { "id": "n", "do": "notify", "to": "everyone", "message": [{ "text": "Added " }, { "expr": { "trigger": "text" } }] }]),
    ));
    let text = format!("milk and {SECRET}");
    w.hear(&message("m_1", "cv_trip", "u_amy", &text));
    let s = w.sent();
    assert_eq!(s[0].args["text"], Data::Text(text.clone()));
    assert_eq!(s[0].words, vec!["text".to_owned()]);
    w.outcome(&s[0].op, Outcome::Confirmed);
    // In a dry run, the note holds the placeholder.
    w.engine
        .try_run(
            &w.home,
            w.now,
            DocKind::Rule,
            "buy",
            None,
            true,
            Cause::new(CauseBy::Person, "u_amy"),
            None,
            &[],
            &[],
        )
        .unwrap();
    w.collect();
    assert!(!written(&w, &["buy"]).contains(SECRET));
}

// --- chat in the engine: what a run answers, waits for and leaves

#[test]
fn a_message_a_wait_for_takes_starts_nothing_and_gets_no_mark() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        button(),
        json!([{ "id": "wf", "do": "wait_for", "timeout": "PT10M",
                 "trigger": { "id": "said", "kind": "message", "in": "home" } },
               on("d_hall_lamp")]),
    ));
    w.put(rule("other", said(json!({})), json!([tell()])));
    press_button(&mut w);
    let h = w.hear(&message("m_1", "home", "u_ben", "now"));
    assert!(h.wait_for);
    assert_eq!(h.runs, 0);
    assert!(w.marks().is_empty(), "{:?}", w.marks());
    assert!(w.traces(DocKind::Rule, "other").is_empty());
    assert_eq!(short(&w.sent()[0]), "d_hall_lamp.onoff.turn_on");
    // With nothing waiting, the next message starts the other rule as before.
    let h = w.hear(&message("m_2", "home", "u_ben", "now"));
    assert!(!h.wait_for);
    assert_eq!(h.runs, 1);
}

#[test]
fn one_message_starts_a_rule_once_by_its_first_trigger_that_matches() {
    let mut w = chat_world_at(AT);
    let mut doc = rule(
        "r",
        json!([{ "id": "first", "kind": "message", "in": "home" },
               { "id": "second", "kind": "message", "in": "home", "words": { "contains": ["lamp"] } }]),
        json!([tell()]),
    );
    doc["mode"] = json!({ "kind": "parallel" });
    w.put(doc);
    let h = w.hear(&message("m_1", "home", "u_amy", "lamp"));
    assert_eq!(h.runs, 1);
    let ts = w.traces(DocKind::Rule, "r");
    assert_eq!(ts.len(), 1, "{ts:#?}");
    assert_eq!(ts[0].trigger.id.as_deref(), Some("first"));
}

#[test]
fn only_starts_that_ran_or_queued_count_in_the_pace_of_starts() {
    let mut w = chat_world_at(AT);
    let mut doc = rule("r", said(json!({})), json!([tell()]));
    doc["if"] = json!({ "op": "contains", "args": [{ "trigger": "text" }, { "text": "go" }] });
    w.put(doc);
    // Thirty messages whose condition does not hold start nothing and count nothing.
    for i in 0..30 {
        assert_eq!(
            w.hear(&message(&format!("m_no{i}"), "home", "u_amy", "stay"))
                .runs,
            0
        );
    }
    for i in 0..20 {
        assert_eq!(
            w.hear(&message(&format!("m_go{i}"), "home", "u_amy", "go")).runs,
            1,
            "start {i}"
        );
    }
    // The twenty-first that would run is beyond the pace.
    assert_eq!(w.hear(&message("m_go_more", "home", "u_amy", "go")).runs, 0);
    let t = &w.traces(DocKind::Rule, "r")[0];
    assert_eq!(t.result, "ignored");
    assert!(
        t.trigger.facts["note"]
            .as_str()
            .unwrap_or("")
            .starts_with("limit_reached")
            || serde_json::to_string(t).unwrap().contains("limit_reached"),
        "{t:#?}"
    );
}

#[test]
fn a_command_left_out_that_does_not_wait_turns_the_mark() {
    let mut w = chat_world_at(AT);
    let mut c = on("d_hall_lamp");
    c["wait_for_outcome"] = json!(false);
    w.put(rule("r", said(json!({})), json!([c])));
    w.hear(&message("m_1", "home", "u_ben", "lamp"));
    // The run sent it without waiting and ended: the mark is done.
    assert_eq!(w.marks(), vec![("m_1".into(), "done", Some("r".into()))]);
    let s = w.sent();
    let run = s[0].cause.parent.clone().unwrap();
    assert!(cause_has_person(&run));
    // The core left it out: it says so, and the mark turns.
    w.engine.on_command_left_out(&w.home, w.now, &run);
    w.collect();
    assert_eq!(w.marks().last().unwrap().1, "not_allowed");
    // Told once.
    w.engine.on_command_left_out(&w.home, w.now, &run);
    w.collect();
    assert_eq!(w.marks().len(), 2);
}

#[test]
fn a_command_left_out_while_the_run_goes_on_turns_the_mark_when_it_is_told() {
    let mut w = chat_world_at(AT);
    let mut c = on("d_hall_lamp");
    c["wait_for_outcome"] = json!(false);
    w.put(rule(
        "r",
        said(json!({})),
        json!([c, { "id": "d", "do": "delay", "for": { "duration": "PT1M" } }]),
    ));
    w.hear(&message("m_1", "home", "u_ben", "lamp"));
    // The delay told it already: done; a left-out command turns it.
    assert_eq!(w.marks(), vec![("m_1".into(), "done", Some("r".into()))]);
    let run = w.sent()[0].cause.parent.clone().unwrap();
    w.engine.on_command_left_out(&w.home, w.now, &run);
    w.collect();
    assert_eq!(
        w.marks().last().unwrap(),
        &("m_1".into(), "not_allowed", Some("r".into()))
    );
    w.advance(MINUTE);
    assert_eq!(w.marks().len(), 2);
}

#[test]
fn a_queued_run_that_holds_the_mark_and_never_starts_has_nothing_for_it() {
    let mut w = chat_world_at(AT);
    let mut doc = rule(
        "r",
        said(json!({})),
        json!([{ "id": "d", "do": "delay", "for": { "duration": "PT1M" } }]),
    );
    doc["mode"] = json!({ "kind": "queue" });
    w.put(doc);
    assert_eq!(w.hear(&message("m_1", "home", "u_amy", "first")).runs, 1);
    assert_eq!(w.hear(&message("m_2", "home", "u_amy", "second")).runs, 1);
    assert_eq!(w.marks(), vec![("m_1".into(), "done", Some("r".into()))]);
    // Stopped with its queue: the queued run never starts.
    w.engine.stop(
        &w.home,
        w.now,
        DocKind::Rule,
        "r",
        None,
        &Cause::new(CauseBy::Person, "u_amy"),
        None,
    );
    w.collect();
    assert_eq!(
        w.marks(),
        vec![
            ("m_1".into(), "done", Some("r".into())),
            ("m_2".into(), "nothing", None)
        ]
    );
}

#[test]
fn a_message_is_handed_over_with_the_instant_until_which_it_may_be_stored() {
    let mut w = chat_world_at(AT);
    w.put(rule(
        "r",
        button(),
        json!([write("w", "home", json!([{ "text": "hi" }]))]),
    ));
    press_button(&mut w);
    let msgs = w.messages();
    let Output::Message { store_by, .. } = &msgs[0] else {
        panic!()
    };
    assert_eq!(*store_by, w.now + STORE_BY_MS);
    const { assert!(STORE_BY_MS < STORE_LIMIT_MS) };
}

#[test]
fn a_dry_run_may_pretend_that_a_send_message_fails() {
    let mut w = chat_world_at(AT);
    let mut s = write("w", "home", json!([{ "text": "hi" }]));
    s["failed"] = json!([on("d_hall_lamp")]);
    w.put(rule("r", button(), json!([s])));
    w.engine
        .try_run(
            &w.home,
            w.now,
            DocKind::Rule,
            "r",
            None,
            true,
            Cause::new(CauseBy::Person, "u_amy"),
            None,
            &[],
            &[PretendStep {
                step: "w".into(),
                outcome: StepPretend::Failed,
            }],
        )
        .unwrap();
    w.collect();
    let t = w.engine.traces(DocKind::Rule, "r")[0].clone();
    assert_eq!(step(&t, "w").result.as_deref(), Some("failed"), "{t:#?}");
    // Its failed steps run, as a dry run's do: noted, not sent.
    assert_eq!(step(&t, "on_d_hall_lamp").result.as_deref(), Some("dry"));
    assert!(w.messages().is_empty());
    assert!(w.sent().is_empty());
}

#[test]
fn the_written_form_of_every_output_hides_a_persons_words() {
    let mut w = chat_world_at(AT);
    w.home.add(
        "d_voice",
        "House voice",
        "voice",
        "p_home",
        vec![with_limits(
            cap("speech", &["voice"]),
            "voice",
            None,
            None,
            &["Rachel"],
        )],
    );
    w.home.internet.push("d_voice".into());
    w.home.add(
        "d_kitchen_speaker",
        "Kitchen speaker",
        "speaker",
        "p_kitchen",
        vec![
            with_feature(cap("media_playback", &["state"]), "play_url"),
            cap("volume", &["volume"]),
        ],
    );
    let text = json!({ "trigger": "text" });
    w.put(rule(
        "pass",
        json!([{ "id": "said", "kind": "message", "in": "cv_trip" }]),
        json!([{ "id": "add", "do": "command", "target": { "device": "d_to_do", "part": "main" },
                 "capability": "list", "command": "add", "args": { "text": text }, "wait_for_outcome": false },
               { "id": "n", "do": "notify", "to": "everyone", "title": [{ "expr": text }],
                 "message": [{ "text": "Added " }, { "expr": text }] },
               write("w", "reply", json!([{ "text": "Noted: " }, { "expr": text }])),
               { "id": "say", "do": "say", "text": [{ "expr": text }],
                 "voice": { "device": "d_voice", "part": "main" },
                 "on": [{ "device": "d_kitchen_speaker", "part": "main" }] }]),
    ));
    let m = message("m_1", "cv_trip", "u_amy", &format!("milk and {SECRET}"));
    let mut all: Vec<Output> = Vec::new();
    w.engine.on_message(&w.home, w.now, &m);
    all.extend(w.engine.take_outputs());
    let key = all.iter().find_map(|o| match o {
        Output::Message { key, .. } => Some(key.clone()),
        _ => None,
    });
    let key = key.expect("a message");
    w.engine
        .on_message_stored(&w.home, w.now, &key, Stored::Stored("m_home".into()));
    all.extend(w.engine.take_outputs());
    for kind in ["Command", "Notify", "Message", "Say"] {
        assert!(
            all.iter().any(|o| format!("{o:?}").starts_with(kind)),
            "no {kind} in {all:#?}"
        );
    }
    // The outputs hold the words, for the core to carry out.
    assert!(
        all.iter()
            .any(|o| matches!(o, Output::Notify { message, words: true, .. } if message.contains(SECRET)))
    );
    assert!(
        all.iter()
            .any(|o| matches!(o, Output::Say { text, words: true, .. } if text.contains(SECRET)))
    );
    for o in &all {
        let shown = format!("{o:?}");
        assert!(!shown.contains(SECRET), "{shown}");
        let pretty = format!("{o:#?}");
        assert!(!pretty.contains(SECRET), "{pretty}");
    }
    assert!(!format!("{m:?}").contains(SECRET));
    // Without words, the written form shows the text.
    w.put(rule(
        "plain",
        button(),
        json!([{ "id": "n", "do": "notify", "to": "everyone", "message": [{ "text": "Plain words" }] }]),
    ));
    press_button(&mut w);
    let n = w.notifications();
    assert!(format!("{:?}", n.last().unwrap()).contains("Plain words"));
}

// --- chat in the engine: what a run answers, waits for and leaves

#[test]
fn a_trigger_that_names_the_conversation_matches_and_is_ignored_for_its_saver_and_the_later_ones_are_not_tried()
 {
    let mut w = chat_world_at(AT);
    let mut doc = rule(
        "r",
        json!([{ "id": "first", "kind": "message", "in": "home" },
               { "id": "second", "kind": "message", "in": "any" }]),
        json!([tell()]),
    );
    doc["mode"] = json!({ "kind": "parallel" });
    w.put(doc);
    w.home.saver_left("r", "home");
    assert_eq!(w.hear(&message("m_1", "home", "u_amy", "hi")).runs, 0);
    let ts = w.traces(DocKind::Rule, "r");
    assert_eq!(ts.len(), 1, "one trace: the later trigger was not tried: {ts:#?}");
    assert_eq!(ts[0].result, "ignored");
    assert_eq!(ts[0].trigger.id.as_deref(), Some("first"));
    assert!(
        ts[0].trigger.facts["note"]
            .as_str()
            .unwrap()
            .starts_with("not_member"),
        "{ts:#?}"
    );
}

#[test]
fn a_trigger_in_any_does_not_match_where_its_saver_is_no_member() {
    let mut w = chat_world_at(AT);
    let mut doc = rule(
        "r",
        json!([{ "id": "first", "kind": "message", "in": "any" },
               { "id": "second", "kind": "message", "in": "home" }]),
        json!([tell()]),
    );
    doc["mode"] = json!({ "kind": "parallel" });
    w.put(doc);
    w.home.saver_left("r", "home");
    assert_eq!(w.hear(&message("m_1", "home", "u_amy", "hi")).runs, 0);
    // `any` did not match: the trigger that did, and was ignored, is the second.
    let ts = w.traces(DocKind::Rule, "r");
    assert_eq!(ts.len(), 1, "{ts:#?}");
    assert_eq!(ts[0].trigger.id.as_deref(), Some("second"));
    // A rule with `any` alone hears nothing there, and keeps no trace of it.
    w.put(rule(
        "only_any",
        json!([{ "id": "a", "kind": "message", "in": "any" }]),
        json!([tell()]),
    ));
    w.home.saver_left("only_any", "home");
    w.hear(&message("m_2", "home", "u_amy", "hi"));
    assert!(w.traces(DocKind::Rule, "only_any").is_empty());
}

#[test]
fn every_waiting_wait_for_takes_the_message_not_only_the_oldest() {
    let mut w = chat_world_at(AT);
    let mut doc = rule(
        "r",
        button(),
        json!([{ "id": "wf", "do": "wait_for", "timeout": "PT10M",
                 "trigger": { "id": "said", "kind": "message", "in": "home" } },
               on("d_hall_lamp")]),
    );
    doc["mode"] = json!({ "kind": "parallel" });
    w.put(doc);
    press_button(&mut w);
    w.advance(SECOND);
    press_button(&mut w);
    assert!(w.sent().is_empty(), "both wait");
    let h = w.hear(&message("m_1", "home", "u_ben", "now"));
    assert!(h.wait_for);
    let sent = w.sent();
    assert_eq!(sent.len(), 2, "both runs took it: {sent:?}");
    assert!(sent.iter().all(|s| s.person == person("u_ben", false)));
}

#[test]
fn a_sayings_text_that_carries_words_is_hidden_in_the_written_form() {
    let mut w = chat_world_at(AT);
    w.home.add(
        "d_voice",
        "House voice",
        "voice",
        "p_home",
        vec![cap("speech", &["voice"])],
    );
    w.home.add(
        "d_kitchen_speaker",
        "Kitchen speaker",
        "speaker",
        "p_kitchen",
        vec![
            with_feature(cap("media_playback", &["state"]), "play_url"),
            cap("volume", &["volume"]),
        ],
    );
    w.put(rule(
        "say",
        json!([{ "id": "said", "kind": "message", "in": "cv_trip" }]),
        json!([{ "id": "say", "do": "say", "text": [{ "text": "You said " }, { "expr": { "trigger": "text" } }],
                 "voice": { "device": "d_voice", "part": "main" },
                 "on": [{ "device": "d_kitchen_speaker", "part": "main" }] }]),
    ));
    w.engine
        .on_message(&w.home, w.now, &message("m_1", "cv_trip", "u_amy", SECRET));
    let out = w.engine.take_outputs();
    let say = out
        .iter()
        .find(|o| matches!(o, Output::Say { .. }))
        .unwrap_or_else(|| panic!("no saying in {out:#?}"));
    assert!(matches!(say, Output::Say { text, words: true, .. } if text.contains(SECRET)));
    // The writer is behind its run: the core judges each player by them.
    assert!(
        matches!(say, Output::Say { person, .. } if *person == self::person("u_amy", false)),
        "{say:?}"
    );
    let shown = format!("{say:?} {say:#?}");
    assert!(!shown.contains(SECRET), "{shown}");
    assert!(shown.contains("‹message, "), "{shown}");
}

#[test]
fn the_ended_runs_kept_are_the_limit_rules_md_lists() {
    assert_eq!(Limits::default().ended_runs, 256);
    let page = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/contracts/rules.md"
    ))
    .unwrap();
    let limits = page.split("### Limits").nth(1).unwrap();
    assert!(
        limits
            .lines()
            .any(|l| l.starts_with("| Runs that ended") && l.contains("the last 256")),
        "rules.md's limits name the 256 ended runs"
    );
}

#[test]
fn whether_a_press_counts_is_asked_before_it_is_taken() {
    let mut w = chat_world_at(AT);
    let mut ask = ask("PT30M");
    ask["answer_from"] = json!(["u_ben"]);
    w.put(rule("r", button(), json!([ask])));
    let k = MessageKey {
        run: "op_run_none".into(),
        step: "ask".into(),
        pass: 1,
    };
    // Nothing waits: an answer has nobody to ask, a routine's button counts.
    assert_eq!(w.engine.answer_counts(&w.home, &k, "mine", "u_ben"), None);
    assert_eq!(
        w.engine
            .answer_counts(&w.home, &k, "routine.porch_light_10_min", "u_amy"),
        Some(true)
    );
    press_button(&mut w);
    // Its message on the disk before chat said so: no answer counts yet,
    // and its step still asks.
    let k = key_of(&w.messages()[0]);
    assert_eq!(w.engine.answer_counts(&w.home, &k, "mine", "u_ben"), Some(false));
    let k = key_of(&w.store_all()[0]);
    assert_eq!(w.engine.answer_counts(&w.home, &k, "mine", "u_ben"), Some(true));
    assert_eq!(w.engine.answer_counts(&w.home, &k, "mine", "u_amy"), Some(false));
    assert_eq!(w.engine.answer_counts(&w.home, &k, "nope", "u_ben"), Some(false));
    assert_eq!(
        w.engine.answer_counts(&w.home, &k, "routine.other", "u_amy"),
        Some(false),
        "while it waits, only its own routine's button"
    );
    // Asking takes nothing: the wait goes on until the press is taken.
    assert_eq!(w.press(&k, "mine", "u_ben"), Taken::Answered);
}
