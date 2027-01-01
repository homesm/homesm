//! Chat in rules, as documents and their check: the trigger `message`, the
//! step `send_message`, groups of people in a notification's `to`, the
//! problems `chat_off`, `not_member` and `words_stay`, what a recipe may not
//! name, and the fold of words a trigger matches with.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Cause;
use homesm_rules::doc::{self, Words};
use homesm_rules::{DocKind, FOLD_LIMIT, ProblemCode, fold, words_match};
use serde_json::{Value, json};

const AT: &str = "2026-11-24T12:00:00Z";

/// The test home with chat on: Family, a conversation Trip that allows
/// passing on and Garden that does not, two groups of people, and what the
/// three examples name.
fn chat_world() -> World {
    chat_world_at(AT)
}

fn problems_in(w: &World, v: Value) -> Vec<homesm_rules::Problem> {
    match w.engine.check(&v, &w.home) {
        Ok(_) => Vec::new(),
        Err(p) => p,
    }
}

fn problems(v: Value) -> Vec<homesm_rules::Problem> {
    problems_in(&chat_world(), v)
}

#[track_caller]
fn refused_at(v: Value, at: &str, code: ProblemCode) {
    let p = problems(v);
    assert!(has(&p, at, code), "expected {code:?} at {at}, got {p:#?}");
}

#[track_caller]
fn passes(v: Value) {
    let p = problems(v);
    assert!(p.is_empty(), "expected no problems, got {p:#?}");
}

fn rule(when: Value, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": "r", "name": "R", "enabled": true, "when": when, "then": then })
}

fn routine(steps: Value) -> Value {
    json!({ "format": 1, "type": "routine", "id": "rt", "name": "Rt", "steps": steps })
}

fn said(in_: &str) -> Value {
    json!({ "id": "said", "kind": "message", "in": in_ })
}

fn said_in(in_: &str) -> Value {
    json!([said(in_)])
}

fn button() -> Value {
    json!([{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" },
             "capability": "button", "event": "pressed" }])
}

fn write(to: &str, text: Value) -> Value {
    json!({ "id": "w", "do": "send_message", "to": to, "text": text })
}

fn hi(to: &str) -> Value {
    write(to, json!([{ "text": "hi" }]))
}

fn text_of(e: Value) -> Value {
    json!([{ "text": "You said: " }, { "expr": e }])
}

fn words() -> Value {
    json!({ "trigger": "text" })
}

fn tell(message: Value) -> Value {
    json!({ "id": "n", "do": "notify", "to": "everyone", "message": message })
}

// --- the examples

#[test]
fn the_three_examples_pass_with_family() {
    let mut w = chat_world();
    for name in [
        "chat-washing-who-hangs-it-up.rule.json",
        "chat-good-night-to-home.rule.json",
        "chat-doorbell-picture.rule.json",
    ] {
        let doc = w.put(example(name));
        let state = w.engine.state(doc.kind(), doc.id()).unwrap();
        assert!(state.problems.is_empty(), "{name}: {:#?}", state.problems);
    }
}

#[test]
fn with_chat_off_the_examples_show_chat_off_and_still_run() {
    let mut w = chat_world();
    w.home.chat = false;
    let p = problems_in(&w, example("chat-good-night-to-home.rule.json"));
    assert!(has(&p, "/when/0", ProblemCode::ChatOff), "{p:#?}");
    assert!(has(&p, "/then/2", ProblemCode::ChatOff), "{p:#?}");
    assert!(p.iter().all(|x| x.code == ProblemCode::ChatOff), "{p:#?}");
    // Loaded as at a start: not broken, Rule health shows it.
    w.engine
        .load(example("chat-washing-who-hangs-it-up.rule.json"), &w.home, w.now);
    let state = w.engine.state(DocKind::Rule, "washing_who_hangs_it_up").unwrap();
    assert!(!state.broken);
    assert!(state.problems.iter().all(|x| x.code == ProblemCode::ChatOff));
    assert!(!state.problems.is_empty());
}

#[test]
fn while_chat_is_off_a_rule_that_uses_chat_may_only_be_turned_on_or_off_or_archived() {
    let mut w = chat_world();
    let doc = rule(said_in("home"), json!([hi("home")]));
    w.put(doc.clone());
    w.home.chat = false;
    w.engine.recheck_all(&w.home, w.now);
    // An ordinary save is refused, as for any problem.
    let mut renamed = doc.clone();
    renamed["name"] = json!("Renamed");
    let p = w.engine.put(renamed.clone(), &w.home, w.now).unwrap_err();
    assert!(p.iter().all(|x| x.code == ProblemCode::ChatOff), "{p:#?}");
    // A save that changes more than on, off or the archive is refused too.
    let p = w.engine.put_switch(renamed, &w.home, w.now).unwrap_err();
    assert!(has(&p, "/when/0", ProblemCode::ChatOff), "{p:#?}");
    // Turned off, archived, and on again: accepted, its problems kept.
    let mut off = doc.clone();
    off["enabled"] = json!(false);
    let d = w.engine.put_switch(off.clone(), &w.home, w.now).unwrap();
    assert!(matches!(&d, homesm_rules::Document::Rule(r) if !r.enabled));
    let state = w.engine.state(DocKind::Rule, "r").unwrap();
    assert!(!state.broken);
    assert!(state.problems.iter().any(|x| x.code == ProblemCode::ChatOff));
    let mut archived = off.clone();
    archived["archived"] = json!(true);
    w.engine.put_switch(archived, &w.home, w.now).unwrap();
    w.engine.put_switch(doc.clone(), &w.home, w.now).unwrap();
    // A document not stored yet is an ordinary save.
    let mut other = doc.clone();
    other["id"] = json!("r2");
    assert!(w.engine.put_switch(other, &w.home, w.now).is_err());
    // A problem that breaks it is refused, whatever changes.
    let mut broken = doc.clone();
    broken["then"] = json!([hi("home"), { "id": "x", "do": "run_routine", "routine": "no_such" }]);
    broken["enabled"] = json!(false);
    assert!(w.engine.put_switch(broken, &w.home, w.now).is_err());
    // Not a member: the same.
    w.home.chat = true;
    w.home.conversations.remove("cv_garden");
    let g = json!({ "format": 1, "type": "rule", "id": "g", "name": "G", "enabled": true,
                    "when": said_in("home"), "then": [hi("home")] });
    w.put(g.clone());
    w.home.conversations.remove("home");
    w.engine.recheck_all(&w.home, w.now);
    let mut g_off = g.clone();
    g_off["enabled"] = json!(false);
    assert!(w.engine.put(g_off.clone(), &w.home, w.now).is_err());
    let d = w.engine.put_switch(g_off, &w.home, w.now).unwrap();
    assert!(matches!(&d, homesm_rules::Document::Rule(r) if !r.enabled));
    // Deleting is never refused.
    assert!(w.engine.remove(DocKind::Rule, "g").is_ok());
}

#[test]
fn the_examples_read_back_with_every_field() {
    let d = doc::parse(&example("chat-washing-who-hangs-it-up.rule.json")).unwrap();
    let back = serde_json::to_value(&d).unwrap();
    assert_eq!(back["then"][0]["answered_by_into"], json!("who"));
    assert_eq!(
        back["then"][1]["branches"][0]["then"][0]["reply_to"],
        json!({ "step": "ask" })
    );
    let d = doc::parse(&example("chat-good-night-to-home.rule.json")).unwrap();
    let back = serde_json::to_value(&d).unwrap();
    assert_eq!(back["when"][0]["in"], json!("home"));
    assert_eq!(back["when"][0]["words"], json!({ "contains": ["good night"] }));
    assert_eq!(back["then"][2]["reply_to"], json!("trigger"));
}

#[test]
fn every_field_of_the_step_reads_and_writes_back() {
    let v = rule(
        json!([{ "id": "said", "kind": "message", "in": "cv_trip", "from": ["u_amy", "g_hosts"],
                 "words": { "starts_with": ["buy"] }, "with_picture": false }]),
        json!([{ "id": "ask", "do": "send_message", "to": "reply", "text": [{ "text": "Which?" }],
                 "mention": ["u_ben", "g_kids"], "reply_to": "trigger",
                 "picture": { "device": "d_front_door", "part": "main" },
                 "actions": [{ "label": "Yes", "answer": "yes" }, { "label": "Light", "routine": "porch_light_10_min" }],
                 "wait": "PT1H", "answer_into": "a", "answered_by_into": "who", "reply_into": "words",
                 "answer_from": ["g_hosts"], "quiet": true, "on_failure": "stop",
                 "failed": [{ "id": "f", "do": "notify", "to": ["g_hosts"], "message": [{ "text": "no chat" }] }] },
               { "id": "everyone", "do": "send_message", "to": "cv_trip", "text": [{ "text": "x" }], "mention": "everyone" }]),
    );
    let d = doc::parse(&v).unwrap();
    assert_eq!(normalise(&serde_json::to_value(&d).unwrap()), normalise(&v));
    passes(v);
}

// --- the shape

#[test]
fn shape_problems_of_the_trigger() {
    let r = |t: Value| rule(json!([t]), json!([hi("home")]));
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "own" })),
        "/when/0/in",
        ProblemCode::Shape,
    );
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "cv_Trip" })),
        "/when/0/in",
        ProblemCode::Shape,
    );
    refused_at(
        r(json!({ "id": "s", "kind": "message" })),
        "/when/0",
        ProblemCode::Shape,
    );
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "home", "colour": "red" })),
        "/when/0/colour",
        ProblemCode::Shape,
    );
    let many: Vec<String> = (0..21).map(|i| format!("u_p{i}")).collect();
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "home", "from": many })),
        "/when/0/from",
        ProblemCode::Limit,
    );
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "home", "from": ["u_amy", "u_amy"] })),
        "/when/0/from/1",
        ProblemCode::Shape,
    );
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "home", "from": ["d_lamp"] })),
        "/when/0/from/0",
        ProblemCode::Shape,
    );
    refused_at(
        r(
            json!({ "id": "s", "kind": "message", "in": "home", "words": { "contains": ["a"], "equals": ["b"] } }),
        ),
        "/when/0/words",
        ProblemCode::Shape,
    );
    let eleven: Vec<String> = (0..11).map(|i| format!("w{i}")).collect();
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "home", "words": { "contains": eleven } })),
        "/when/0/words/contains",
        ProblemCode::Limit,
    );
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "home", "words": { "equals": ["x".repeat(41)] } })),
        "/when/0/words/equals/0",
        ProblemCode::Shape,
    );
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "home", "words": { "equals": [""] } })),
        "/when/0/words/equals/0",
        ProblemCode::Shape,
    );
    refused_at(
        r(json!({ "id": "s", "kind": "message", "in": "home", "with_picture": "yes" })),
        "/when/0/with_picture",
        ProblemCode::Shape,
    );
    // 40 characters, 10 texts and 20 people are within the limits.
    let ten: Vec<String> = (0..10).map(|i| format!("w{i}")).collect();
    let twenty: Vec<String> = (0..20).map(|i| format!("u_p{i}")).collect();
    let d = doc::parse(&r(json!({ "id": "s", "kind": "message", "in": "home",
        "from": twenty, "words": { "contains": ten } })));
    assert!(d.is_ok(), "{d:?}");
    let d = doc::parse(&r(json!({ "id": "s", "kind": "message", "in": "home",
        "words": { "equals": ["x".repeat(40)] } })));
    assert!(d.is_ok(), "{d:?}");
}

#[test]
fn shape_problems_of_the_step() {
    let r = |s: Value| rule(said_in("home"), json!([s]));
    refused_at(r(hi("family")), "/then/0/to", ProblemCode::Shape);
    refused_at(
        r(json!({ "id": "w", "do": "send_message", "to": "home" })),
        "/then/0",
        ProblemCode::Shape,
    );
    let mut s = hi("home");
    s["mention"] = json!("all");
    refused_at(r(s), "/then/0/mention", ProblemCode::Shape);
    let mut s = hi("home");
    s["mention"] = json!((0..11).map(|i| format!("u_p{i}")).collect::<Vec<_>>());
    refused_at(r(s), "/then/0/mention", ProblemCode::Limit);
    let mut s = hi("home");
    s["answer_from"] = json!((0..21).map(|i| format!("g_p{i}")).collect::<Vec<_>>());
    refused_at(r(s), "/then/0/answer_from", ProblemCode::Limit);
    let mut s = hi("home");
    s["reply_to"] = json!({ "step": "Bad Id" });
    refused_at(r(s), "/then/0/reply_to/step", ProblemCode::Shape);
    let mut s = hi("home");
    s["reply_to"] = json!("previous");
    refused_at(r(s), "/then/0/reply_to", ProblemCode::Shape);
    let mut s = hi("home");
    s["actions"] = json!([{ "label": "a", "answer": "a" }, { "label": "b", "answer": "b" },
                          { "label": "c", "answer": "c" }, { "label": "d", "answer": "d" }]);
    refused_at(r(s), "/then/0/actions", ProblemCode::Limit);
    let mut s = hi("home");
    s["actions"] = json!([{ "label": "x".repeat(31), "answer": "a" }]);
    refused_at(r(s), "/then/0/actions/0/label", ProblemCode::Shape);
    let mut s = hi("home");
    s["picture"] = json!({ "place": "p_hall", "kind": "camera" });
    refused_at(r(s), "/then/0/picture", ProblemCode::Shape);
    refused_at(
        r(write(
            "home",
            json!((0..21).map(|_| json!({ "text": "a" })).collect::<Vec<_>>()),
        )),
        "/then/0/text",
        ProblemCode::Limit,
    );
    let mut s = hi("home");
    s["quiet"] = json!("yes");
    refused_at(r(s), "/then/0/quiet", ProblemCode::Shape);
    let mut s = hi("home");
    s["answer_into"] = json!("Bad");
    refused_at(r(s), "/then/0/answer_into", ProblemCode::Shape);
    let mut s = hi("home");
    s["importance"] = json!("high");
    refused_at(r(s), "/then/0/importance", ProblemCode::Shape);
}

#[test]
fn a_notification_goes_to_groups_of_people() {
    passes(rule(
        button(),
        json!([{ "id": "n", "do": "notify", "to": ["g_kids", "u_amy", "g_hosts"], "message": [{ "text": "hi" }] }]),
    ));
    refused_at(
        rule(
            button(),
            json!([{ "id": "n", "do": "notify", "to": ["g_nobody"], "message": [{ "text": "hi" }] }]),
        ),
        "/then/0/to/0",
        ProblemCode::UnknownId,
    );
    refused_at(
        rule(
            button(),
            json!([{ "id": "n", "do": "notify", "to": ["p_hall"], "message": [{ "text": "hi" }] }]),
        ),
        "/then/0/to/0",
        ProblemCode::Shape,
    );
    // Groups of people work with chat off too.
    let mut w = chat_world();
    w.home.chat = false;
    let p = problems_in(
        &w,
        rule(
            button(),
            json!([{ "id": "n", "do": "notify", "to": ["g_kids"], "message": [{ "text": "hi" }] }]),
        ),
    );
    assert!(p.is_empty(), "{p:#?}");
}

// --- the check

#[test]
fn chat_off_is_a_problem_of_every_use() {
    let mut w = chat_world();
    w.home.chat = false;
    let p = problems_in(&w, rule(said_in("home"), json!([hi("home")])));
    assert!(has(&p, "/when/0", ProblemCode::ChatOff), "{p:#?}");
    assert!(has(&p, "/then/0", ProblemCode::ChatOff), "{p:#?}");
    let p = problems_in(
        &w,
        routine(json!([{ "id": "wait", "do": "wait_for", "trigger": said("home"), "timeout": "PT1H" }])),
    );
    assert!(has(&p, "/steps/0/trigger", ProblemCode::ChatOff), "{p:#?}");
    assert!(!ProblemCode::ChatOff.breaks());
    assert!(!ProblemCode::NotMember.breaks());
    assert!(ProblemCode::WordsStay.breaks());
    assert_eq!(ProblemCode::ChatOff.as_str(), "chat_off");
    assert_eq!(ProblemCode::NotMember.as_str(), "not_member");
    assert_eq!(ProblemCode::WordsStay.as_str(), "words_stay");
}

#[test]
fn the_home_must_be_a_member_of_the_conversation() {
    refused_at(
        rule(said_in("cv_secret"), json!([hi("reply")])),
        "/when/0/in",
        ProblemCode::NotMember,
    );
    refused_at(
        rule(button(), json!([hi("cv_secret")])),
        "/then/0/to",
        ProblemCode::NotMember,
    );
    passes(rule(said_in("cv_trip"), json!([hi("cv_trip")])));
    passes(rule(said_in("any"), json!([hi("reply")])));
    // A wait_for of a message, as the trigger.
    let wait =
        |in_: &str| json!([{ "id": "wait", "do": "wait_for", "trigger": said(in_), "timeout": "PT1H" }]);
    passes(rule(button(), wait("cv_trip")));
    passes(routine(wait("home")));
    refused_at(
        rule(button(), wait("cv_secret")),
        "/then/0/trigger/in",
        ProblemCode::NotMember,
    );
    // Chat on, and no Family: the home is in none.
    let mut w = chat_world();
    w.home.conversations.remove("home");
    let p = problems_in(&w, rule(said_in("home"), json!([hi("home")])));
    assert!(has(&p, "/when/0/in", ProblemCode::NotMember), "{p:#?}");
    assert!(has(&p, "/then/0/to", ProblemCode::NotMember), "{p:#?}");
    // Loaded: shown, not broken.
    w.engine
        .load(rule(button(), json!([hi("cv_secret")])), &w.home, w.now);
    let state = w.engine.state(DocKind::Rule, "r").unwrap();
    assert!(!state.broken);
    assert!(has(&state.problems, "/then/0/to", ProblemCode::NotMember));
}

#[test]
fn people_and_groups_must_exist() {
    let t = |from: Value| {
        rule(
            json!([{ "id": "s", "kind": "message", "in": "home", "from": from }]),
            json!([hi("home")]),
        )
    };
    passes(t(json!(["u_amy", "g_kids"])));
    refused_at(t(json!(["g_nobody"])), "/when/0/from/0", ProblemCode::UnknownId);
    refused_at(
        t(json!(["u_amy", "u_nobody"])),
        "/when/0/from/1",
        ProblemCode::UnknownId,
    );
    let mut s = hi("home");
    s["mention"] = json!(["g_nobody"]);
    refused_at(
        rule(said_in("home"), json!([s])),
        "/then/0/mention/0",
        ProblemCode::UnknownId,
    );
    let mut s = hi("home");
    s["answer_from"] = json!(["u_nobody"]);
    refused_at(
        rule(said_in("home"), json!([s])),
        "/then/0/answer_from/0",
        ProblemCode::UnknownId,
    );
}

#[test]
fn a_reply_needs_a_message_that_started_the_run() {
    refused_at(
        rule(button(), json!([hi("reply")])),
        "/then/0/to",
        ProblemCode::UnknownId,
    );
    refused_at(
        routine(json!([hi("reply")])),
        "/steps/0/to",
        ProblemCode::UnknownId,
    );
    let mut s = hi("home");
    s["reply_to"] = json!("trigger");
    refused_at(
        rule(button(), json!([s.clone()])),
        "/then/0/reply_to",
        ProblemCode::UnknownId,
    );
    refused_at(routine(json!([s])), "/steps/0/reply_to", ProblemCode::UnknownId);
    // A rule with a message trigger and another: it may reply.
    let mut when = button();
    when.as_array_mut().unwrap().push(said("home"));
    passes(rule(when, json!([hi("reply")])));
}

#[test]
fn a_reply_is_in_the_same_conversation() {
    let reply = |to: &str| {
        let mut s = hi(to);
        s["reply_to"] = json!("trigger");
        s
    };
    passes(rule(said_in("home"), json!([reply("reply")])));
    passes(rule(said_in("home"), json!([reply("home")])));
    passes(rule(said_in("cv_trip"), json!([reply("cv_trip")])));
    refused_at(
        rule(said_in("cv_trip"), json!([reply("home")])),
        "/then/0/reply_to",
        ProblemCode::WrongType,
    );
    refused_at(
        rule(said_in("any"), json!([reply("home")])),
        "/then/0/reply_to",
        ProblemCode::WrongType,
    );
    passes(rule(said_in("any"), json!([reply("reply")])));
    let two = json!([said("home"), { "id": "trip", "kind": "message", "in": "cv_trip" }]);
    refused_at(
        rule(two.clone(), json!([reply("home")])),
        "/then/0/reply_to",
        ProblemCode::WrongType,
    );
    passes(rule(two, json!([reply("reply")])));

    // A reply to a message that a step of this run wrote.
    let ask = json!({ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "?" }] });
    let mut again = hi("home");
    again["reply_to"] = json!({ "step": "ask" });
    passes(rule(button(), json!([ask.clone(), again.clone()])));
    let mut elsewhere = hi("cv_trip");
    elsewhere["reply_to"] = json!({ "step": "ask" });
    refused_at(
        rule(button(), json!([ask, elsewhere])),
        "/then/1/reply_to/step",
        ProblemCode::WrongType,
    );
    refused_at(
        rule(button(), json!([again.clone()])),
        "/then/0/reply_to/step",
        ProblemCode::UnknownId,
    );
    refused_at(
        rule(
            button(),
            json!([{ "id": "ask", "do": "delay", "for": { "duration": "PT1M" } }, again]),
        ),
        "/then/1/reply_to/step",
        ProblemCode::WrongType,
    );
}

#[test]
fn what_the_wait_needs() {
    let ask = |extra: Value| {
        let mut s = json!({ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "Who?" }],
                            "actions": [{ "label": "Me", "answer": "me" }] });
        for (k, v) in extra.as_object().unwrap() {
            s[k] = v.clone();
        }
        rule(button(), json!([s]))
    };
    passes(ask(
        json!({ "wait": "P7D", "answer_into": "a", "answered_by_into": "who" }),
    ));
    refused_at(ask(json!({ "wait": "P8D" })), "/then/0/wait", ProblemCode::Limit);
    for key in ["answer_into", "answered_by_into", "reply_into"] {
        refused_at(
            ask(json!({ key: "x" })),
            &format!("/then/0/{key}"),
            ProblemCode::MissingArgument,
        );
    }
    // A button that answers needs a wait; a routine's button needs none.
    refused_at(ask(json!({})), "/then/0/wait", ProblemCode::MissingArgument);
    passes(rule(
        button(),
        json!([{ "id": "porch", "do": "send_message", "to": "home", "text": [{ "text": "Someone rang." }],
                 "actions": [{ "label": "Porch light", "routine": "porch_light_10_min" }] }]),
    ));
    // A wait that nothing could end.
    refused_at(
        rule(
            button(),
            json!([{ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "?" }], "wait": "PT1H" }]),
        ),
        "/then/0/wait",
        ProblemCode::MissingArgument,
    );
    passes(rule(
        button(),
        json!([{ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "?" }], "wait": "PT1H", "reply_into": "r" }]),
    ));
    // The step's variables have their types.
    refused_at(
        rule(
            button(),
            json!([{ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "?" }],
                     "actions": [{ "label": "Me", "answer": "me" }], "wait": "PT1H", "answer_into": "a" },
                   { "id": "if", "do": "if", "branches": [{ "when": { "op": "eq", "args": [{ "var": "a" }, { "option": "you" }] },
                     "then": [hi("home")] }] }]),
        ),
        "/then/1/branches/0/when/args/1/option",
        ProblemCode::OutOfRange,
    );
    passes(rule(
        button(),
        json!([{ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "?" }],
                 "actions": [{ "label": "Me", "answer": "me" }], "wait": "PT1H", "answered_by_into": "who" },
               { "id": "if", "do": "if", "branches": [{ "when": { "fn": "person_home", "args": [{ "var": "who" }] },
                 "then": [hi("home")] }] }]),
    ));
    refused_at(
        rule(
            button(),
            json!([{ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "?" }],
                     "wait": "PT1H", "reply_into": "r" },
                   { "id": "if", "do": "if", "branches": [{ "when": { "fn": "person_home", "args": [{ "var": "r" }] },
                     "then": [hi("home")] }] }]),
        ),
        "/then/1/branches/0/when/args/0",
        ProblemCode::WrongType,
    );
}

#[test]
fn the_text_buttons_and_picture() {
    let long: Vec<Value> = (0..9).map(|_| json!({ "text": "x".repeat(500) })).collect();
    refused_at(
        rule(button(), json!([write("home", json!(long))])),
        "/then/0/text",
        ProblemCode::Limit,
    );
    let fits: Vec<Value> = (0..8).map(|_| json!({ "text": "x".repeat(500) })).collect();
    passes(rule(button(), json!([write("home", json!(fits))])));
    let mut s = hi("home");
    s["actions"] = json!([{ "label": "Go", "routine": "no_such_routine" }]);
    refused_at(
        rule(button(), json!([s])),
        "/then/0/actions/0/routine",
        ProblemCode::UnknownId,
    );
    let mut s = hi("home");
    s["picture"] = json!({ "device": "d_old_camera", "part": "main" });
    refused_at(
        rule(button(), json!([s])),
        "/then/0/picture",
        ProblemCode::WrongType,
    );
    refused_at(
        rule(
            button(),
            json!([write("home", text_of(json!({ "var": "nothing" })))]),
        ),
        "/then/0/text/1/expr/var",
        ProblemCode::UnknownId,
    );
}

#[test]
fn the_facts_of_a_message() {
    passes(rule(
        said_in("home"),
        json!([tell(
            json!([{ "expr": { "trigger": "person" } }, { "expr": { "trigger": "conversation" } },
                           { "expr": { "trigger": "at" } }])
        )]),
    ));
    passes(rule(
        json!([said("home"), { "id": "trip", "kind": "message", "in": "cv_trip" }]),
        json!([{ "id": "if", "do": "if", "branches": [{ "when": { "op": "eq", "args": [{ "trigger": "conversation" }, { "text": "home" }] },
                 "then": [hi("home")] }] }]),
    ));
    refused_at(
        rule(button(), json!([hi("home"), tell(text_of(words()))])),
        "/then/1/message/1/expr/trigger",
        ProblemCode::UnknownId,
    );
    refused_at(
        rule(
            button(),
            json!([tell(text_of(json!({ "trigger": "conversation" })))]),
        ),
        "/then/0/message/1/expr/trigger",
        ProblemCode::UnknownId,
    );
    refused_at(
        routine(json!([hi("home"), write("home", text_of(words()))])),
        "/steps/1/text/1/expr/trigger",
        ProblemCode::UnknownId,
    );
    // A wait_for of a message gives no facts to the steps.
    refused_at(
        rule(
            button(),
            json!([{ "id": "wait", "do": "wait_for", "trigger": said("home"), "timeout": "PT1H" },
                   write("home", text_of(words()))]),
        ),
        "/then/1/text/1/expr/trigger",
        ProblemCode::UnknownId,
    );
}

#[test]
fn words_must_have_something_to_match() {
    refused_at(
        rule(
            json!([{ "id": "s", "kind": "message", "in": "home", "words": { "contains": ["milk", "   "] } }]),
            json!([hi("home")]),
        ),
        "/when/0/words/contains/1",
        ProblemCode::Shape,
    );
}

// --- recipes

/// A recipe of the rule with these triggers and steps, and one blank of its
/// own (a pause at the end), as a recipe has.
fn recipe(parts: Value) -> Value {
    let mut then = parts["then"].clone();
    then.as_array_mut()
        .unwrap()
        .push(json!({ "id": "pause", "do": "delay", "for": { "blank": "after" } }));
    let mut r = rule(parts["when"].clone(), then);
    r["id"] = json!("rc");
    json!({ "format": 1, "type": "recipe", "id": "rc", "name": "Rc",
            "blanks": [{ "id": "after", "title": "After", "type": "duration", "default": { "duration": "PT1M" } }],
            "rule": r })
}

#[test]
fn a_recipe_names_only_home_and_reply() {
    let w = chat_world();
    let ok = recipe(json!({ "when": said_in("home"), "then": [hi("reply"),
        { "id": "w2", "do": "send_message", "to": "home", "text": [{ "text": "hi" }] }] }));
    let p = problems_in(&w, ok.clone());
    assert!(p.is_empty(), "{p:#?}");
    // A recipe is checked without the home: no chat_off for it.
    let p = homesm_rules::share::portable(&ok);
    assert!(p.is_empty(), "{p:#?}");
    let p = problems_in(
        &w,
        recipe(json!({ "when": said_in("cv_trip"), "then": [hi("cv_trip")] })),
    );
    assert!(has(&p, "/rule/when/0/in", ProblemCode::WrongType), "{p:#?}");
    assert!(has(&p, "/rule/then/0/to", ProblemCode::WrongType), "{p:#?}");
    let p = problems_in(
        &w,
        recipe(json!({
            "when": [{ "id": "s", "kind": "message", "in": "home", "from": ["g_kids"] }],
            "then": [
                { "id": "w", "do": "send_message", "to": "home", "text": [{ "text": "hi" }],
                  "mention": ["g_kids"], "answer_from": ["g_hosts"], "wait": "PT1H",
                  "actions": [{ "label": "Ok", "answer": "ok" }] },
                { "id": "n", "do": "notify", "to": ["g_kids"], "message": [{ "text": "hi" }] }
            ]
        })),
    );
    for at in [
        "/rule/when/0/from/0",
        "/rule/then/0/mention/0",
        "/rule/then/0/answer_from/0",
        "/rule/then/1/to/0",
    ] {
        assert!(has(&p, at, ProblemCode::WrongType), "{at}: {p:#?}");
    }
    // A reply to a message a step of the recipe's rule wrote.
    let p = problems_in(
        &w,
        recipe(json!({ "when": said_in("home"), "then": [
            { "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "?" }] },
            { "id": "again", "do": "send_message", "to": "home", "text": [{ "text": "!" }], "reply_to": { "step": "ask" } }
        ] })),
    );
    assert!(p.is_empty(), "{p:#?}");
    // Words in a recipe go nowhere but into the very conversation.
    let p = problems_in(
        &w,
        recipe(json!({ "when": said_in("home"), "then": [tell(text_of(words()))] })),
    );
    assert!(
        has(&p, "/rule/then/0/message/1/expr", ProblemCode::WordsStay),
        "{p:#?}"
    );
}

// --- words stay where they were written

#[test]
fn words_go_back_into_the_very_conversation() {
    passes(rule(said_in("home"), json!([write("reply", text_of(words()))])));
    passes(rule(said_in("home"), json!([write("home", text_of(words()))])));
    passes(rule(
        said_in("cv_garden"),
        json!([write("cv_garden", text_of(words()))]),
    ));
    passes(rule(said_in("any"), json!([write("reply", text_of(words()))])));
    refused_at(
        rule(said_in("any"), json!([write("home", text_of(words()))])),
        "/then/0/text/1/expr",
        ProblemCode::WordsStay,
    );
    refused_at(
        rule(said_in("cv_garden"), json!([write("home", text_of(words()))])),
        "/then/0/text/1/expr",
        ProblemCode::WordsStay,
    );
    let two = json!([said("home"), { "id": "garden", "kind": "message", "in": "cv_garden" }]);
    refused_at(
        rule(two.clone(), json!([write("home", text_of(words()))])),
        "/then/0/text/1/expr",
        ProblemCode::WordsStay,
    );
    passes(rule(two, json!([write("reply", text_of(words()))])));
}

#[test]
fn every_other_place_refuses_words() {
    let at = |v: Value, at: &str| refused_at(rule(said_in("home"), json!([v])), at, ProblemCode::WordsStay);
    let w = || json!({ "expr": words() });
    at(tell(json!([w()])), "/then/0/message/0/expr");
    at(
        json!({ "id": "n", "do": "notify", "to": "everyone", "title": [w()], "message": [{ "text": "x" }] }),
        "/then/0/title/0/expr",
    );
    at(
        json!({ "id": "say", "do": "say", "text": [w()], "voice": { "device": "d_speaker", "part": "main" },
                "on": [{ "device": "d_speaker", "part": "main" }] }),
        "/then/0/text/0/expr",
    );
    at(
        json!({ "id": "ai", "do": "ask_ai", "ai": { "device": "d_ai", "part": "main" }, "prompt": [w()], "into": "answer" }),
        "/then/0/prompt/0/expr",
    );
    let web = json!({ "id": "web", "do": "web_request", "service": { "device": "d_web", "part": "main" }, "method": "POST",
                      "path": [w()], "headers": [{ "name": "X-Note", "value": [w()] }], "body": [w()] });
    for p in [
        "/then/0/path/0/expr",
        "/then/0/headers/0/value/0/expr",
        "/then/0/body/0/expr",
    ] {
        at(web.clone(), p);
    }
    at(
        json!({ "id": "add", "do": "command", "target": { "device": "d_note", "part": "main" }, "capability": "text",
                "command": "set_text", "args": { "text": words() } }),
        "/then/0/args/text",
    );
    at(
        json!({ "id": "run", "do": "run_routine", "routine": "good_night", "args": { "note": words() } }),
        "/then/0/args/note",
    );
    at(write("cv_trip", text_of(words())), "/then/0/text/1/expr");
    // Inside other steps, and in a failure's steps.
    at(
        json!({ "id": "if", "do": "if", "branches": [{ "when": { "bool": true }, "then": [tell(json!([w()]))] }] }),
        "/then/0/branches/0/then/0/message/0/expr",
    );
    let mut s = hi("home");
    s["failed"] = json!([tell(json!([w()]))]);
    at(s, "/then/0/failed/0/message/0/expr");
}

#[test]
fn comparisons_and_counts_carry_no_words() {
    let then = |e: Value| rule(said_in("cv_garden"), json!([tell(json!([{ "expr": e }]))]));
    passes(then(
        json!({ "op": "contains", "args": [words(), { "text": "milk" }] }),
    ));
    passes(then(json!({ "op": "length", "args": [words()] })));
    passes(then(json!({ "op": "eq", "args": [words(), { "text": "hi" }] })));
    passes(then(json!({ "trigger": "person" })));
    passes(then(json!({ "trigger": "conversation" })));
    passes(then(json!({ "trigger": "at" })));
    let refused = |e: Value| refused_at(then(e), "/then/0/message/0/expr", ProblemCode::WordsStay);
    refused(json!({ "op": "lower", "args": [words()] }));
    refused(json!({ "op": "join", "args": [{ "list": [{ "text": "a" }, words()] }] }));
    refused(json!({ "list": [words()] }));
    // A condition reads them freely.
    let mut r = rule(said_in("cv_garden"), json!([tell(json!([{ "text": "milk" }]))]));
    r["if"] = json!({ "op": "starts_with", "args": [words(), { "text": "buy" }] });
    passes(r);
}

#[test]
fn a_variable_carries_words_wherever_it_is_set() {
    let vars = json!([{ "name": "x", "type": "text" }, { "name": "y", "type": "text" }]);
    // y is told before it is set, x is set after y from it: anywhere in the document.
    let mut r = rule(
        said_in("cv_garden"),
        json!([
            tell(json!([{ "expr": { "var": "y" } }])),
            { "id": "sy", "do": "set", "variable": "y", "value": { "var": "x" } },
            { "id": "sx", "do": "set", "variable": "x", "value": words() }
        ]),
    );
    r["variables"] = vars.clone();
    refused_at(r, "/then/0/message/0/expr", ProblemCode::WordsStay);
    // A variable's first value.
    let mut r = rule(
        said_in("cv_garden"),
        json!([tell(json!([{ "expr": { "var": "x" } }]))]),
    );
    r["variables"] = json!([{ "name": "x", "type": "text", "initial": words() }]);
    refused_at(r, "/then/0/message/0/expr", ProblemCode::WordsStay);
    // A for_each over a list that holds them.
    refused_at(
        rule(
            said_in("cv_garden"),
            json!([{ "id": "each", "do": "repeat", "for_each": { "items": { "list": [words()] }, "as": "item" },
                     "steps": [tell(json!([{ "expr": { "var": "item" } }]))] }]),
        ),
        "/then/0/steps/0/message/0/expr",
        ProblemCode::WordsStay,
    );
    // A variable set from a comparison carries nothing.
    let mut r = rule(
        said_in("cv_garden"),
        json!([
            { "id": "sx", "do": "set", "variable": "b", "value": { "op": "contains", "args": [words(), { "text": "milk" }] } },
            tell(json!([{ "expr": { "var": "b" } }]))
        ]),
    );
    r["variables"] = json!([{ "name": "b", "type": "boolean" }]);
    passes(r);
}

#[test]
fn a_long_chain_of_variables_carries_words_to_its_end() {
    // A routine has up to 20 parameters and 50 variables, all of which a
    // `set` may change: a chain through all 70, written back to front, needs
    // a pass of the fixed point for each link.
    let names: Vec<String> = (0..70).map(|i| format!("n{i}")).collect();
    let params: Vec<Value> = names[..20]
        .iter()
        .map(|n| json!({ "name": n, "type": "text" }))
        .collect();
    let vars: Vec<Value> = names[20..]
        .iter()
        .map(|n| json!({ "name": n, "type": "text" }))
        .collect();
    let mut steps = vec![
        json!({ "id": "ask", "do": "send_message", "to": "home", "text": [{ "text": "What shall I buy?" }],
                "wait": "PT1H", "reply_into": "r" }),
        tell(json!([{ "expr": { "var": "n0" } }])),
    ];
    for i in 0..69 {
        steps.push(json!({ "id": format!("s{i}"), "do": "set", "variable": names[i],
                           "value": { "var": names[i + 1] } }));
    }
    steps.push(json!({ "id": "last", "do": "set", "variable": "n69", "value": { "var": "r" } }));
    let mut r = routine(json!(steps));
    r["parameters"] = json!(params);
    r["variables"] = json!(vars);
    refused_at(r, "/steps/1/message/0/expr", ProblemCode::WordsStay);
}

#[test]
fn with_chat_off_a_rule_that_passes_words_on_shows_only_chat_off() {
    let mut w = chat_world();
    w.home.chat = false;
    let p = problems_in(&w, rule(said_in("cv_trip"), json!([tell(text_of(words()))])));
    assert!(!p.is_empty());
    assert!(p.iter().all(|x| x.code == ProblemCode::ChatOff), "{p:#?}");
    // Loaded as at a start: not broken; once chat is on again it checks as
    // before, and where passing on is not allowed it breaks.
    w.engine.load(
        rule(said_in("cv_garden"), json!([tell(text_of(words()))])),
        &w.home,
        w.now,
    );
    assert!(!w.engine.state(DocKind::Rule, "r").unwrap().broken);
    w.home.chat = true;
    w.engine.recheck_all(&w.home, w.now);
    let state = w.engine.state(DocKind::Rule, "r").unwrap();
    assert!(state.broken);
    assert!(has(
        &state.problems,
        "/then/0/message/1/expr",
        ProblemCode::WordsStay
    ));
}

#[test]
fn a_reply_in_words_goes_back_where_it_was_asked() {
    let ask = |to: &str| {
        json!({ "id": "ask", "do": "send_message", "to": to, "text": [{ "text": "What shall I buy?" }],
                "wait": "PT1H", "reply_into": "answer" })
    };
    let back = |to: &str| write(to, text_of(json!({ "var": "answer" })));
    passes(rule(button(), json!([ask("cv_garden"), back("cv_garden")])));
    refused_at(
        rule(button(), json!([ask("cv_garden"), back("home")])),
        "/then/1/text/1/expr",
        ProblemCode::WordsStay,
    );
    refused_at(
        rule(
            button(),
            json!([ask("cv_garden"), tell(json!([{ "expr": { "var": "answer" } }]))]),
        ),
        "/then/1/message/0/expr",
        ProblemCode::WordsStay,
    );
    // Asked where passing on is allowed: the answer may go on.
    passes(rule(
        button(),
        json!([ask("cv_trip"), tell(json!([{ "expr": { "var": "answer" } }]))]),
    ));
    // In a routine too.
    refused_at(
        routine(json!([
            ask("home"),
            tell(json!([{ "expr": { "var": "answer" } }]))
        ])),
        "/steps/1/message/0/expr",
        ProblemCode::WordsStay,
    );
    passes(routine(json!([ask("home"), back("home")])));
    // Asked with to: reply, the reply goes back with to: reply only, or
    // where the message trigger's conversations allow passing on.
    passes(rule(said_in("home"), json!([ask("reply"), back("reply")])));
    refused_at(
        rule(said_in("home"), json!([ask("reply"), back("home")])),
        "/then/1/text/1/expr",
        ProblemCode::WordsStay,
    );
    passes(rule(
        said_in("cv_trip"),
        json!([ask("reply"), tell(json!([{ "expr": { "var": "answer" } }]))]),
    ));
}

#[test]
fn passing_on_needs_every_conversation_to_allow_it() {
    let out = || json!([tell(text_of(words()))]);
    passes(rule(said_in("cv_trip"), out()));
    refused_at(
        rule(said_in("cv_garden"), out()),
        "/then/0/message/1/expr",
        ProblemCode::WordsStay,
    );
    refused_at(
        rule(said_in("home"), out()),
        "/then/0/message/1/expr",
        ProblemCode::WordsStay,
    );
    // Several conversations: each must allow it.
    let mut w = chat_world();
    w.home.conversation("cv_club", "Club", true);
    let two = |a: &str, b: &str| {
        rule(
            json!([said(a), { "id": "other", "kind": "message", "in": b }]),
            out(),
        )
    };
    assert!(problems_in(&w, two("cv_trip", "cv_club")).is_empty());
    let p = problems_in(&w, two("cv_trip", "cv_garden"));
    assert!(
        has(&p, "/then/0/message/1/expr", ProblemCode::WordsStay),
        "{p:#?}"
    );
    assert!(
        p[0].message.contains("Garden") && !p[0].message.contains("Trip"),
        "{p:#?}"
    );
    // any never does, even where every conversation allows it.
    w.home.conversations.get_mut("home").unwrap().pass_on = true;
    w.home.conversations.get_mut("cv_garden").unwrap().pass_on = true;
    let p = problems_in(&w, rule(said_in("any"), out()));
    assert!(
        has(&p, "/then/0/message/1/expr", ProblemCode::WordsStay),
        "{p:#?}"
    );
    // A rule that passes words on breaks when the setting goes off.
    w.put(rule(said_in("cv_trip"), out()));
    w.home.conversations.get_mut("cv_trip").unwrap().pass_on = false;
    w.engine.recheck_all(&w.home, w.now);
    let state = w.engine.state(DocKind::Rule, "r").unwrap();
    assert!(state.broken);
    assert!(has(
        &state.problems,
        "/then/0/message/1/expr",
        ProblemCode::WordsStay
    ));
}

// --- the engine, with chat off

#[test]
fn with_chat_off_a_send_message_ends_chat_off_and_its_failed_steps_run() {
    let mut w = chat_world();
    w.home.chat = false;
    let mut s = hi("home");
    s["failed"] = json!([tell(json!([{ "text": "chat is off" }]))]);
    let doc = rule(button(), json!([s]));
    w.engine.load(doc, &w.home, w.now);
    w.engine
        .run_now(
            &w.home,
            w.now,
            DocKind::Rule,
            "r",
            None,
            false,
            Cause::new(homesm_base::CauseBy::Person, "u_amy"),
        )
        .unwrap();
    w.collect();
    assert_eq!(w.notifications().len(), 1);
    let t = w.last_trace("r");
    assert_eq!(t.result, "finished_with_problems");
    let step = t.steps.iter().find(|s| s.id == "w").unwrap();
    assert_eq!(step.result.as_deref(), Some("failed"));
    assert!(
        step.note.as_deref().unwrap_or("").starts_with("chat_off"),
        "{step:?}"
    );
}

// --- the fold

fn contains(w: &[&str]) -> Words {
    Words::Contains(w.iter().map(|s| (*s).to_owned()).collect())
}
fn starts(w: &[&str]) -> Words {
    Words::StartsWith(w.iter().map(|s| (*s).to_owned()).collect())
}
fn equals(w: &[&str]) -> Words {
    Words::Equals(w.iter().map(|s| (*s).to_owned()).collect())
}

#[test]
fn the_fold_in_english() {
    assert_eq!(fold("  Good   NIGHT,\tall \n"), "good night, all");
    assert!(words_match(&contains(&["good night"]), "Good  night, all"));
    assert!(words_match(&contains(&["late"]), "I'll be later"));
    assert!(!words_match(&contains(&["late"]), "a plate of chips"));
    assert!(words_match(&contains(&["late"]), "(late) again"));
    assert!(words_match(&contains(&["milk", "bread"]), "buy BREAD please"));
    assert!(words_match(&equals(&["good night"]), " Good  night"));
    assert!(!words_match(&equals(&["good night"]), " good night, all"));
    assert!(words_match(&starts(&["buy"]), "  Buy milk"));
    assert!(!words_match(&starts(&["milk"]), "buy milk"));
    assert!(!words_match(&contains(&["   "]), "anything at all"));
    assert!(!words_match(&equals(&[""]), ""));
}

#[test]
fn the_fold_in_german() {
    assert_eq!(fold("Gute Nacht, Jürgen! ÄÖÜ"), "gute nacht, jurgen! aou");
    assert!(words_match(&contains(&["gruse"]), "Grüse aus Wien"));
    assert!(words_match(&contains(&["über"]), "Ich bin übermüde"));
    assert!(!words_match(&contains(&["mude"]), "Ich bin übermüde"));
    // ß is a letter of its own, not an accented one.
    assert_eq!(fold("Straße"), "straße");
    assert!(words_match(&equals(&["GUTE NACHT"]), "gute   nacht"));
}

#[test]
fn the_fold_in_czech() {
    assert_eq!(fold("Večeře JE, Žofie a Šárko"), "vecere je, zofie a sarko");
    assert!(words_match(&contains(&["večeře je"]), "Vecere je hotová"));
    assert!(words_match(&starts(&["kup"]), "Kup mléko a chléb"));
    assert!(words_match(&contains(&["čaj"]), "uvař caj"));
    assert!(!words_match(&contains(&["caj"]), "občaj"));
    // Đ and Ć as written in names.
    assert_eq!(fold("Đurđa Ćirić"), "durda ciric");
}

#[test]
fn the_fold_in_cyrillic() {
    assert_eq!(fold("Добраніч,  Анно"), "добраніч, анно");
    assert!(words_match(&contains(&["добраніч"]), "ДОБРАНІЧ усім"));
    // A stress mark written over a vowel goes.
    assert!(words_match(&equals(&["молоко"]), "моло\u{301}ко"));
    // Й and Ї are letters of their own.
    assert_eq!(fold("Їжак Йде"), "їжак йде");
    assert!(!words_match(&equals(&["иде"]), "йде"));
    assert!(words_match(&contains(&["купи"]), "Будь ласка, купи хліб"));
    assert!(!words_match(&contains(&["пи"]), "купи хліб"));
}

#[test]
fn combining_marks_and_the_limit_of_the_fold() {
    assert_eq!(fold("Cafe\u{301} cre\u{300}me"), "cafe creme");
    assert_eq!(fold("Café"), fold("Cafe\u{301}"));
    let long = format!("{}needle", "a ".repeat(FOLD_LIMIT));
    assert!(fold(&long).chars().count() <= FOLD_LIMIT);
    assert!(!words_match(&contains(&["needle"]), &long));
    let near = format!("{}needle", "a ".repeat(FOLD_LIMIT / 2 - 10));
    assert!(words_match(&contains(&["needle"]), &near));
}

#[test]
fn a_notification_to_groups_tells_each_person_once() {
    let mut w = chat_world();
    w.home.group("g_empty", "Nobody yet", &[]);
    w.put(rule(
        button(),
        json!([{ "id": "n", "do": "notify", "to": ["g_kids", "u_amy", "g_hosts"], "message": [{ "text": "hi" }] }]),
    ));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let to: Vec<Vec<String>> = w
        .notifications()
        .into_iter()
        .filter_map(|o| match o {
            homesm_rules::Output::Notify { to, .. } => Some(to),
            _ => None,
        })
        .collect();
    assert_eq!(to, vec![vec!["u_ben".to_owned(), "u_amy".to_owned()]]);
    // An empty group tells nobody.
    w.put(rule(
        button(),
        json!([{ "id": "n", "do": "notify", "to": ["g_empty"], "message": [{ "text": "hi" }] }]),
    ));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let t = w.last_trace("r");
    assert_eq!(t.steps[0].result.as_deref(), Some("nobody"));
}
