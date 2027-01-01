//! The buttons of a message of the home (docs/contracts/api.md, "Chat kept
//! in HomeSM", "Buttons"): at most 3, each giving an answer
//! or running a routine; who answered and with which. Kept in the message's
//! row (`buttons`) as `{ list, until, run, step, answers, no_longer_asked,
//! went }`: the buttons (`ChatButton`), when they stop working, the run and
//! the step that wait for them, the answers, whether they were settled
//! because the run no longer waits, and the answers' buttons that went
//! while a routine's stayed.
//!
//! Whose answer counts and what an answer does (ending a wait, running a
//! routine with the person who pressed it) are the rules' side:
//! `super::rules::may_answer`, which also says when a press finds its step
//! no longer waiting, and `super::rules::answered`. Buttons whose run no
//! longer waits are settled ([`without_answers`]) when one is pressed, also
//! after a restart; nothing looks for them at start.

use homesm_base::time::format_rfc3339;
use serde_json::{Value as Json, json};

/// Answers kept on one message: one for each person of the home.
pub const MAX_ANSWERS: usize = 100;

/// Whether a button's id is one: an answer's id, or `routine.<routine id>`.
pub fn id_ok(id: &str) -> bool {
    fn word(s: &str, max: usize) -> bool {
        let mut b = s.bytes();
        b.next().is_some_and(|c| c.is_ascii_lowercase())
            && s.len() <= max
            && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    }
    match id.strip_prefix("routine.") {
        Some(r) => word(r, 64),
        None => word(id, 32),
    }
}

/// A button of the message, by its id.
pub fn find<'a>(b: &'a Json, id: &str) -> Option<&'a Json> {
    b.get("list")?.as_array()?.iter().find(|x| x["id"] == json!(id))
}

/// Whether the buttons work no more at `now`: their wait ended, their seven
/// days passed, or they were settled as no longer asked with no routine's
/// button left.
pub fn gone(b: &Json, now: i64) -> bool {
    let settled = b.get("no_longer_asked") == Some(&json!(true)) && !has_routine(b);
    settled || b.get("until").and_then(Json::as_i64).is_none_or(|u| u <= now)
}

fn is_routine(x: &Json) -> bool {
    x["id"].as_str().is_some_and(|i| i.starts_with("routine."))
}

fn has_routine(b: &Json) -> bool {
    b.get("list")
        .and_then(Json::as_array)
        .is_some_and(|l| l.iter().any(is_routine))
}

/// The buttons once nothing waits for an answer to them, at `now`: those
/// that answer go; a routine's stay, working until 7 days after the
/// message's time `at`, as on a message nothing waits for; with none of
/// those, all of them end at `now`. `no_longer_asked`: settled because the run that
/// waited for them no longer waits (a press found its step no longer
/// waiting, or its run did not survive a restart). The answers stay.
pub fn without_answers(b: &Json, at: i64, now: i64, no_longer_asked: bool) -> Json {
    if !b.is_object() {
        return b.clone();
    }
    let mut b = b.clone();
    let routines: Vec<Json> = b["list"]
        .as_array()
        .map(|l| l.iter().filter(|x| is_routine(x)).cloned().collect())
        .unwrap_or_default();
    if routines.is_empty() {
        b["until"] = json!(now);
    } else {
        // The answers' buttons that went, so that a press of one is told
        // its buttons work no more: at most a message's 3.
        let mut went: Vec<Json> = b["went"].as_array().cloned().unwrap_or_default();
        for x in b["list"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|x| !is_routine(x))
        {
            if went.len() < super::write::MAX_BUTTONS && !went.contains(&x["id"]) {
                went.push(x["id"].clone());
            }
        }
        if !went.is_empty() {
            b["went"] = Json::Array(went);
        }
        b["list"] = Json::Array(routines);
        b["until"] = json!(at + super::write::BUTTONS_MS);
    }
    if no_longer_asked {
        b["no_longer_asked"] = json!(true);
    }
    b
}

/// Whether `button` was an answer's button of the message that went when
/// nothing waited for it any more, its routine's buttons left.
pub fn went(b: &Json, button: &str) -> bool {
    b.get("went")
        .and_then(Json::as_array)
        .is_some_and(|w| w.iter().any(|x| x == button))
}

/// Whether a person's press of an answer's button repeats an answer they
/// gave: they answered already, which answers the message as it is. A
/// routine's button is no answer (it ends no wait): pressing one first
/// leaves the person's answer to count, and every press of it runs the
/// routine ([`pressed`]).
pub fn answered(b: &Json, person: &str, button: &str) -> bool {
    !button.starts_with("routine.") && answer_of(b, person).is_some()
}

/// Whether a person pressed this routine's button before: the press runs
/// the routine again, and the message shows it once.
pub fn pressed(b: &Json, person: &str, button: &str) -> bool {
    button.starts_with("routine.")
        && b.get("answers").and_then(Json::as_array).is_some_and(|a| {
            a.iter()
                .any(|x| x["by"] == json!(person) && x["button"] == json!(button))
        })
}

/// The button of a person's answer stored on the message, a routine's
/// button left out.
pub fn answer_of<'a>(b: &'a Json, person: &str) -> Option<&'a str> {
    b.get("answers")?.as_array()?.iter().find_map(|x| {
        let id = x["button"].as_str()?;
        (x["by"] == json!(person) && !id.starts_with("routine.")).then_some(id)
    })
}

/// The buttons with one more answer; none when [`MAX_ANSWERS`] are kept.
pub fn with_answer(b: &Json, person: &str, button: &Json) -> Option<Json> {
    let mut b = b.clone();
    let list = b.get_mut("answers").and_then(Json::as_array_mut);
    let answer = json!({ "by": person, "button": button["id"], "label": button["label"] });
    match list {
        Some(l) if l.len() >= MAX_ANSWERS => return None,
        Some(l) => l.push(answer),
        None => b["answers"] = json!([answer]),
    }
    Some(b)
}

/// What a message answers of its buttons at `now`.
pub fn view(v: &mut Json, b: &Json, now: i64) {
    if !gone(b, now)
        && let Some(list) = b
            .get("list")
            .filter(|l| l.as_array().is_some_and(|l| !l.is_empty()))
    {
        v["buttons"] = list.clone();
    }
    if let Some(u) = b.get("until").and_then(Json::as_i64) {
        v["buttons_until"] = json!(format_rfc3339(u));
    }
    if b.get("no_longer_asked") == Some(&json!(true)) {
        v["no_longer_asked"] = json!(true);
    }
    if let Some(a) = b
        .get("answers")
        .filter(|a| a.as_array().is_some_and(|a| !a.is_empty()))
    {
        v["answers"] = a.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buttons_id_and_its_answers() {
        for ok in ["mine", "a", "later_1", "routine.porch_light_10_min"] {
            assert!(id_ok(ok), "{ok}");
        }
        for bad in ["", "Mine", "1st", "routine.", "routine.X", "x-y", &"a".repeat(33)] {
            assert!(!id_ok(bad), "{bad}");
        }
        let b = json!({ "list": [{ "id": "mine", "label": "I will" }], "until": 1_000 });
        assert!(!gone(&b, 999) && gone(&b, 1_000));
        let b2 = with_answer(&b, "u_bob", find(&b, "mine").unwrap()).unwrap();
        assert!(answered(&b2, "u_bob", "mine") && answered(&b2, "u_bob", "later"));
        assert!(!answered(&b2, "u_amy", "mine"));
        // A routine's button is no answer: an answer after it counts, and
        // the same routine's button again runs it again, shown once.
        let lamp = json!({ "id": "routine.lamp", "label": "Lamp" });
        let b3 = with_answer(&b, "u_bob", &lamp).unwrap();
        assert!(!answered(&b3, "u_bob", "mine"));
        assert!(!answered(&b3, "u_bob", "routine.lamp"));
        assert!(pressed(&b3, "u_bob", "routine.lamp"));
        assert!(!pressed(&b3, "u_bob", "routine.other") && !pressed(&b3, "u_amy", "routine.lamp"));
        assert!(!pressed(&b2, "u_bob", "mine"), "an answer is no routine's press");
        assert!(
            !answered(&b2, "u_bob", "routine.lamp"),
            "an answer leaves a routine's button"
        );
        let mut v = json!({});
        view(&mut v, &b2, 999);
        assert_eq!(
            v["answers"],
            json!([{ "by": "u_bob", "button": "mine", "label": "I will" }])
        );
        assert_eq!(v["buttons"][0]["id"], json!("mine"));
        let mut v = json!({});
        view(&mut v, &b2, 1_000);
        assert!(v.get("buttons").is_none(), "gone with their wait");
        let mut full = b.clone();
        full["answers"] = json!(
            (0..MAX_ANSWERS)
                .map(|i| json!({ "by": format!("u_{i}") }))
                .collect::<Vec<_>>()
        );
        assert!(with_answer(&full, "u_x", find(&b, "mine").unwrap()).is_none());
    }

    #[test]
    fn buttons_no_longer_asked_keep_a_routines_for_its_seven_days() {
        let lamp = json!({ "id": "routine.lamp", "label": "Lamp", "routine": true });
        let b = json!({ "list": [{ "id": "mine", "label": "I will" }, lamp], "until": 5_000,
            "answers": [{ "by": "u_bob", "button": "routine.lamp", "label": "Lamp" }] });
        let s = without_answers(&b, 100, 2_000, true);
        assert_eq!(s["list"], json!([lamp]), "the answer's button goes");
        assert_eq!(s["until"], json!(100 + super::super::write::BUTTONS_MS));
        assert_eq!(s["answers"], b["answers"], "who answered stays");
        assert!(went(&s, "mine") && !went(&s, "routine.lamp") && !went(&b, "mine"));
        assert!(!gone(&s, 2_001), "a routine's button works on");
        let mut v = json!({});
        view(&mut v, &s, 2_001);
        assert_eq!(
            (v["no_longer_asked"].clone(), v["buttons"].clone()),
            (json!(true), json!([lamp]))
        );
        // With answers only, nothing is left to press.
        let only = json!({ "list": [{ "id": "mine", "label": "I will" }], "until": 5_000 });
        let s = without_answers(&only, 100, 2_000, true);
        assert!(gone(&s, 2_000));
        let mut v = json!({});
        view(&mut v, &s, 2_000);
        assert!(v.get("buttons").is_none() && v["no_longer_asked"] == json!(true));
        // A wait that ended in order is not "no longer asked".
        assert!(
            without_answers(&only, 100, 2_000, false)
                .get("no_longer_asked")
                .is_none()
        );
    }
}
