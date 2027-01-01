//! Saying a text on speakers: the `say` step's check, the order the engine
//! gives the core (the voice, the text with its values, every player that
//! plays addresses once), its outcomes in the trace, trying again, and the
//! steps for when it still does not succeed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::{Cause, CauseBy, Outcome};
use homesm_rules::{DocKind, Output, ProblemCode};
use serde_json::{Value, json};

const DAY: &str = "2026-11-10T12:04:00Z";

/// A voice from ElevenLabs, a kitchen speaker and a living room speaker
/// that play addresses, beside the living room's old speaker that does not.
fn speakers(w: &mut World) {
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
            &["Rachel", "Adam"],
        )],
    );
    w.home.internet.push("d_voice".into());
    w.home
        .add("d_doorbell", "Doorbell", "doorbell", "p_hall", Vec::new());
    w.home
        .devices
        .get_mut("d_doorbell")
        .unwrap()
        .parts
        .push(homesm_rules::PartInfo {
            id: "button".into(),
            kind: None,
            capabilities: vec![cap("button", &[])],
        });
    for (id, name, place) in [
        ("d_kitchen_speaker", "Kitchen speaker", "p_kitchen"),
        ("d_living_speaker", "Living room speaker", "p_living"),
    ] {
        w.home.add(
            id,
            name,
            "speaker",
            place,
            vec![
                with_feature(cap("media_playback", &["state"]), "play_url"),
                cap("volume", &["volume"]),
            ],
        );
    }
}

fn says(w: &World) -> Vec<Output> {
    w.log
        .iter()
        .filter(|o| matches!(o, Output::Say { .. }))
        .cloned()
        .collect()
}

/// Answers a saying as the core does: the clip, then every player.
fn answer(w: &mut World, o: &Output, clip: Outcome, players: Outcome) {
    let Output::Say {
        clip_op, players: p, ..
    } = o
    else {
        panic!("not a saying: {o:?}");
    };
    w.engine.on_command_outcome(
        &w.home,
        w.now,
        clip_op,
        clip,
        Some("ElevenLabs spoke 41 characters."),
    );
    w.collect();
    for (op, _, _) in p {
        let ev = if players == Outcome::Confirmed {
            "It played the clip (3.1 s); the volume is back at 25 %"
        } else {
            "it did not play the clip: The device could not play the address."
        };
        w.engine.on_command_outcome(&w.home, w.now, op, players, Some(ev));
        w.collect();
    }
}

fn rule(step: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": "r", "name": "R", "enabled": true,
        "when": [{ "id": "rang", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [step] })
}

fn say(extra: Value) -> Value {
    let mut s = json!({ "id": "say", "do": "say", "text": [{ "text": "Hello." }],
        "voice": { "device": "d_voice", "part": "main" },
        "on": [{ "device": "d_kitchen_speaker", "part": "main" }] });
    for (k, v) in extra.as_object().unwrap() {
        s[k] = v.clone();
    }
    s
}

#[test]
fn the_example_says_it_on_every_speaker_that_plays_addresses() {
    let mut w = World::new(DAY);
    speakers(&mut w);
    let doc = w.put(example("say-at-the-door.rule.json"));
    let st = w.engine.state(doc.kind(), doc.id()).unwrap();
    assert!(st.problems.is_empty(), "{:#?}", st.problems);
    assert!(st.needs_internet, "the voice is on the internet");
    w.event("d_doorbell", "button", "button", "pressed", &[]);
    let s = says(&w);
    assert_eq!(s.len(), 1, "{:#?}", w.log);
    let Output::Say {
        voice,
        text,
        voice_name,
        players,
        volume,
        cause,
        ..
    } = &s[0]
    else {
        unreachable!()
    };
    assert_eq!(voice, &("d_voice".to_owned(), "main".to_owned()));
    assert_eq!(text, "Someone is at the front door. It is 12:04.");
    assert_eq!(voice_name, &None);
    let on: Vec<&str> = players.iter().map(|(_, d, _)| d.as_str()).collect();
    assert_eq!(
        on,
        ["d_kitchen_speaker", "d_living_speaker"],
        "the old speaker plays no addresses"
    );
    assert_eq!(*volume, Some(40.0));
    assert_eq!(
        (cause.by, cause.id.as_deref()),
        (CauseBy::Rule, Some("say_at_the_door"))
    );
    // The trace says what it does, and what it left out.
    let t = w.last_trace("say_at_the_door");
    let note = t.steps[0].note.clone().unwrap_or_default();
    assert!(
        note.contains("left out, as they do not play addresses: Speaker"),
        "{note}"
    );
    assert!(
        note.contains("saying “Someone is at the front door. It is 12:04.” in House voice on Kitchen speaker, Living room speaker at 40 %"),
        "{note}"
    );
    // Said everywhere: the step is confirmed, each part with its evidence.
    answer(&mut w, &s[0], Outcome::Confirmed, Outcome::Confirmed);
    assert_eq!(w.ended(), [("say_at_the_door".to_owned(), "finished".to_owned())]);
    let t = w.last_trace("say_at_the_door");
    assert_eq!(t.steps[0].result.as_deref(), Some("confirmed"));
    let op = t.steps[0].operation.clone().unwrap();
    assert_eq!(op["kind"], "group_command");
    let parts = op["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 3);
    assert_eq!(
        (parts[0]["capability"].as_str(), parts[0]["command"].as_str()),
        (Some("speech"), Some("speak"))
    );
    assert_eq!(parts[0]["evidence"], "ElevenLabs spoke 41 characters.");
    assert_eq!(parts[1]["command"], "play_url");
    assert_eq!(
        parts[2]["evidence"],
        "It played the clip (3.1 s); the volume is back at 25 %"
    );
    assert!(w.notifications().is_empty());
}

#[test]
fn a_saying_that_fails_is_tried_again_then_its_own_steps_run() {
    let mut w = World::new(DAY);
    speakers(&mut w);
    w.home.person_home("u_amy", true);
    w.put(example("say-at-the-door.rule.json"));
    w.event("d_doorbell", "button", "button", "pressed", &[]);
    let first = says(&w).pop().unwrap();
    answer(&mut w, &first, Outcome::Confirmed, Outcome::Failed);
    assert!(w.ended().is_empty(), "it tries again");
    assert_eq!(says(&w).len(), 1);
    w.advance(5_000);
    let again = says(&w);
    assert_eq!(again.len(), 2, "said again after 5 s");
    // The clip is not made the second time: nothing plays, the steps for
    // when it does not succeed tell everyone at home instead.
    answer(&mut w, &again[1], Outcome::Failed, Outcome::Failed);
    let n = w.notifications();
    assert_eq!(n.len(), 1, "{:#?}", w.log);
    assert_eq!(
        w.ended(),
        [("say_at_the_door".to_owned(), "finished_with_problems".to_owned())]
    );
    let t = w.last_trace("say_at_the_door");
    let said: Vec<_> = t.steps.iter().filter(|s| s.id == "say").collect();
    let notes: Vec<String> = said.iter().map(|s| s.note.clone().unwrap_or_default()).collect();
    assert!(notes[0].contains("trying again in 5 s, try 2 of 2"), "{notes:#?}");
    assert!(
        notes[0].contains("d_kitchen_speaker main: failed (it did not play the clip"),
        "{notes:#?}"
    );
    let last = said.last().unwrap();
    assert_eq!(last.result.as_deref(), Some("failed"), "{said:#?}");
    assert!(
        last.note
            .as_deref()
            .unwrap_or_default()
            .contains("d_voice main: failed"),
        "{said:#?}"
    );
}

#[test]
fn a_voice_or_player_that_cannot_say_it_is_refused() {
    let mut w = World::new(DAY);
    speakers(&mut w);
    // The voice is a part with speech, and one device's part.
    let p = w.refused(rule(say(
        json!({ "voice": { "device": "d_kitchen_speaker", "part": "main" } }),
    )));
    assert!(has(&p, "/then/0/voice", ProblemCode::WrongType), "{p:#?}");
    let p = w.refused(rule(say(
        json!({ "voice": { "place": "p_home", "kind": "voice" } }),
    )));
    assert!(!p.is_empty(), "{p:#?}");
    // A voice it has, by name.
    w.put(rule(say(json!({ "voice_name": "Adam" }))));
    let p = w.refused(rule(say(json!({ "voice_name": "Bob" }))));
    assert!(has(&p, "/then/0/voice_name", ProblemCode::OutOfRange), "{p:#?}");
    // A player that plays addresses.
    let p = w.refused(rule(say(
        json!({ "on": [{ "device": "d_speaker", "part": "main" }] }),
    )));
    assert!(has(&p, "/then/0/on/0", ProblemCode::WrongType), "{p:#?}");
    let p = w.refused(rule(say(
        json!({ "on": [{ "device": "d_hall_light", "part": "main" }] }),
    )));
    assert!(has(&p, "/then/0/on/0", ProblemCode::WrongType), "{p:#?}");
    // At most 1,000 characters, a volume of percent, up to eight players.
    let long = "a".repeat(400);
    let p = w.refused(rule(say(
        json!({ "text": [{ "text": long }, { "text": long }, { "text": long }] }),
    )));
    assert!(has(&p, "/then/0/text", ProblemCode::Limit), "{p:#?}");
    assert!(!w.refused(rule(say(json!({ "volume": 120 })))).is_empty());
    let nine: Vec<Value> = (0..9)
        .map(|_| json!({ "device": "d_kitchen_speaker", "part": "main" }))
        .collect();
    assert!(!w.refused(rule(say(json!({ "on": nine })))).is_empty());
    // A text that is not given.
    assert!(!w.refused(rule(say(json!({ "text": [] })))).is_empty());
}

#[test]
fn a_dry_run_says_what_it_would_say() {
    let mut w = World::new(DAY);
    speakers(&mut w);
    w.put(rule(say(json!({ "voice_name": "Adam", "volume": 30 }))));
    let r = w.engine.try_run(
        &w.home,
        w.now,
        DocKind::Rule,
        "r",
        None,
        true,
        Cause::new(CauseBy::Person, "u_amy"),
        None,
        &[],
        &[],
    );
    w.collect();
    assert!(r.is_ok(), "{r:?}");
    assert!(says(&w).is_empty(), "nothing is said in a dry run");
    let t = w.last_trace("r");
    assert_eq!(t.steps[0].result.as_deref(), Some("dry"));
    assert_eq!(
        t.steps[0].note.as_deref(),
        Some("would say “Hello.” in House voice's voice Adam on Kitchen speaker at 30 %")
    );
}

#[test]
fn a_text_too_long_once_its_values_are_in_is_cut() {
    let mut w = World::new(DAY);
    speakers(&mut w);
    w.preset(
        "d_note",
        "main",
        "text",
        "text",
        homesm_base::Data::Text("x".repeat(990)),
    );
    w.put(rule(say(json!({ "text": [{ "text": "Note: " }, { "expr": { "value": { "device": "d_note", "part": "main", "capability": "text", "value": "text" } } }, { "text": " and more." }] }))));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let Output::Say { text, .. } = says(&w).pop().unwrap() else {
        unreachable!()
    };
    assert_eq!(text.chars().count(), 1000);
    let note = w.last_trace("r").steps[0].note.clone().unwrap_or_default();
    assert!(
        note.contains("the text was cut from 1006 to 1000 characters"),
        "{note}"
    );
}

#[test]
fn no_outcome_in_time_is_unknown() {
    let mut w = World::new(DAY);
    speakers(&mut w);
    w.put(rule(say(json!({}))));
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(says(&w).len(), 1);
    w.advance(homesm_rules::SAY_LIMIT_MS + 2_000);
    assert_eq!(w.ended(), [("r".to_owned(), "finished_with_problems".to_owned())]);
    let t = w.last_trace("r");
    assert_eq!(t.steps[0].result.as_deref(), Some("unknown"));
}
