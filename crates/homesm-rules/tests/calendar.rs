//! Calendars in rules (rules.md, "Calendars in rules"): moments planned as
//! timers across summer time, catch-up after a restart and the durable
//! fired mark, no run after a resync, the stores' changes with their causes,
//! the write cap, levels, trusted calendars for protected rules, the check
//! against sending someone else's calendar text, day types, busy and free,
//! the calendar functions, the preview and Try with this event, and traces
//! that keep references, never calendar text (the canary's trace path).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use homesm_base::time::{DAY, HOUR, MINUTE, days_from_civil, format_rfc3339};
use homesm_base::{Cause, CauseBy};
use homesm_rules::calendar::{Detail, Status};
use homesm_rules::doc::Moment;
use homesm_rules::{
    CalInfo, CalItem, DayType, DocKind, Engine, FiredMark, Limits, Marks, Output, ProblemCode, Reader,
};
use homesm_rules::{StoreChange, StoreMoment};
use serde_json::{Value, json};

/// The canary: a title that must never reach a trace.
const CANARY: &str = "Canary therapy 7f3a";

#[derive(Clone, Default)]
struct FakeMarks(Arc<Mutex<Vec<FiredMark>>>);

impl Marks for FakeMarks {
    fn write(&mut self, mark: &FiredMark) -> Result<(), String> {
        self.0.lock().unwrap().push(mark.clone());
        Ok(())
    }
}

fn add_calendar(w: &mut World, id: &str, name: &str, owner: Option<&str>, trusted: bool) {
    let mut c = cap("calendar", &["event", "next_event", "next_starts", "today"]);
    for f in ["write", "change", "track"] {
        c = with_feature(c, f);
    }
    w.home.add(id, name, "calendar", "p_home", vec![c]);
    let order = w.home.cal.list.len() as u32;
    w.home.cal.list.push(CalInfo {
        id: id.into(),
        name: name.into(),
        owner: owner.map(str::to_owned),
        features: vec!["write".into(), "change".into(), "track".into()],
        trusted,
        order,
        level: Some(Detail::Full),
        writable: true,
        ..CalInfo::default()
    });
}

/// A home with the family's calendar (trusted), Amy's own and a holiday layer.
fn world(at: &str) -> World {
    let mut w = World::new(at);
    add_calendar(&mut w, "d_family", "Family", None, true);
    add_calendar(&mut w, "d_amy_cal", "Amy's calendar", Some("u_amy"), false);
    w.home.cal.list.push(CalInfo {
        id: "holidays:GB".into(),
        name: "Holidays in the United Kingdom".into(),
        layer: true,
        order: 9,
        level: Some(Detail::Full),
        ..CalInfo::default()
    });
    w
}

fn item(cal: &str, id: &str, title: &str, starts: &str, ends: &str) -> CalItem {
    CalItem {
        calendar: cal.into(),
        event: id.into(),
        occurrence: id.into(),
        uid: Some(format!("{id}@homesm")),
        starts: ms(starts),
        ends: ms(ends),
        title: Some(title.into()),
        busy: true,
        detail: Detail::Full,
        ..CalItem::default()
    }
}

fn add_event(w: &mut World, i: CalItem) {
    let cal = i.calendar.clone();
    w.home.cal.items.push(i);
    w.engine.calendars_changed(&w.home, w.now, &[cal]);
    w.collect();
}

fn rule(id: &str, trigger: Value, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "when": [trigger], "then": then })
}

fn tell(message: Value) -> Value {
    json!([{ "id": "tell", "do": "notify", "to": ["u_amy"], "message": message }])
}

fn put_as(w: &mut World, doc: Value, person: &str) {
    if let Err(p) = w.engine.put_as(doc, &w.home, w.now, Some(person.into())) {
        panic!("refused: {p:#?}");
    }
    w.collect();
}

fn refused_as(w: &mut World, doc: Value, person: &str) -> Vec<homesm_rules::Problem> {
    match w.engine.put_as(doc, &w.home, w.now, Some(person.into())) {
        Ok(_) => panic!("expected problems"),
        Err(p) => p,
    }
}

fn runs(w: &World, id: &str) -> usize {
    w.engine
        .traces(DocKind::Rule, id)
        .iter()
        .filter(|t| t.result != "ignored" && !t.steps.is_empty())
        .count()
}

fn started_at(w: &World, id: &str) -> Vec<String> {
    let mut v: Vec<String> = w
        .engine
        .traces(DocKind::Rule, id)
        .iter()
        .filter(|t| !t.steps.is_empty())
        .map(|t| format_rfc3339(t.started))
        .collect();
    v.sort();
    v
}

#[test]
fn offsets_and_day_moments_across_summer_time() {
    // Sunday 25 October 2026 the clocks go back (03:00 BST is 02:00 GMT).
    let mut w = world("2026-10-20T11:00:00Z");
    add_event(
        &mut w,
        item(
            "d_family",
            "lunch",
            "Lunch",
            "2026-10-25T12:00:00Z",
            "2026-10-25T13:00:00Z",
        ),
    );
    put_as(
        &mut w,
        rule(
            "a_day_early",
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "offset": "-P1D", "calendars": ["d_family"] }),
            tell(json!([{ "text": "tomorrow" }])),
        ),
        "u_amy",
    );
    put_as(
        &mut w,
        rule(
            "the_day_before",
            json!({ "id": "t", "kind": "calendar", "moment": "day", "day": -1, "at": "12:00", "calendars": ["d_family"] }),
            tell(json!([{ "text": "tomorrow" }])),
        ),
        "u_amy",
    );
    put_as(
        &mut w,
        rule(
            "an_hour_after",
            json!({ "id": "t", "kind": "calendar", "moment": "ends", "offset": "PT1H", "calendars": ["d_family"] }),
            tell(json!([{ "text": "done" }])),
        ),
        "u_amy",
    );
    w.advance_to("2026-10-26T01:00:00Z");
    // 24 hours before 12:00 GMT is 13:00 BST: an offset is a stretch of time.
    assert_eq!(started_at(&w, "a_day_early"), vec!["2026-10-24T12:00:00.000Z"]);
    // The day before at 12:00 is 12:00 BST: a day moment follows the clock.
    assert_eq!(started_at(&w, "the_day_before"), vec!["2026-10-24T11:00:00.000Z"]);
    assert_eq!(started_at(&w, "an_hour_after"), vec!["2026-10-25T14:00:00.000Z"]);

    // Sunday 29 March 2026 the clocks go forward.
    let mut w = world("2026-03-25T11:00:00Z");
    add_event(
        &mut w,
        item(
            "d_family",
            "dentist",
            "Dentist",
            "2026-03-30T07:00:00Z",
            "2026-03-30T08:00:00Z",
        ),
    );
    put_as(
        &mut w,
        rule(
            "two_days",
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "offset": "-P2D" }),
            tell(json!([{ "text": "soon" }])),
        ),
        "u_amy",
    );
    put_as(
        &mut w,
        rule(
            "evening_before",
            json!({ "id": "t", "kind": "calendar", "moment": "day", "day": -1, "at": "19:00" }),
            tell(json!([{ "text": "tomorrow" }])),
        ),
        "u_amy",
    );
    w.advance_to("2026-03-31T01:00:00Z");
    // 48 hours before 08:00 BST is 07:00 GMT.
    assert_eq!(started_at(&w, "two_days"), vec!["2026-03-28T07:00:00.000Z"]);
    // The day before at 19:00, in summer time.
    assert_eq!(started_at(&w, "evening_before"), vec!["2026-03-29T18:00:00.000Z"]);
}

#[test]
fn two_events_at_the_same_moment_both_run_in_queue() {
    let mut w = world("2026-11-25T07:00:00Z");
    add_event(
        &mut w,
        item(
            "d_family",
            "a",
            "School run",
            "2026-11-25T08:00:00Z",
            "2026-11-25T08:30:00Z",
        ),
    );
    add_event(
        &mut w,
        item(
            "d_family",
            "b",
            "Bins out",
            "2026-11-25T08:00:00Z",
            "2026-11-25T08:10:00Z",
        ),
    );
    let doc = rule(
        "at_seven",
        json!({ "id": "t", "kind": "calendar", "moment": "starts" }),
        json!([
            { "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "expr": { "trigger": "event_title" } }] },
            { "id": "wait", "do": "delay", "for": { "duration": "PT1M" } }
        ]),
    );
    put_as(&mut w, doc, "u_amy");
    w.advance_to("2026-11-25T08:05:00Z");
    let msgs: Vec<String> = w
        .notifications()
        .iter()
        .filter_map(|o| match o {
            Output::Notify { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(msgs.len(), 2, "both ran: {msgs:?}");
    assert!(msgs.contains(&"School run".to_owned()) && msgs.contains(&"Bins out".to_owned()));
}

/// A rule that tells Amy at the start of the family's events.
fn starts_rule(id: &str, catch_up: Option<Value>) -> Value {
    let mut t = json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_family"] });
    if let Some(c) = catch_up {
        t["catch_up"] = c;
    }
    rule(id, t, tell(json!([{ "text": "now" }])))
}

/// A core that was stopped: a new engine with the same documents and the
/// marks its store kept, started at `at`.
fn restart(w: &mut World, at: &str, marks: &FakeMarks, docs: &[Value]) {
    w.engine = Engine::new(Limits::default());
    w.now = ms(at);
    w.engine.set_marks(Box::new(marks.clone()));
    let kept: Vec<(FiredMark, i64)> = marks
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|m| (m.clone(), m.planned))
        .collect();
    w.engine.restore_marks(kept, w.now);
    for d in docs {
        w.engine
            .set_saver(DocKind::Rule, d["id"].as_str().unwrap(), Some("u_amy".into()));
        w.engine.load(d.clone(), &w.home, w.now);
    }
    w.engine.recheck_all(&w.home, w.now);
    w.engine
        .on_system(&w.home, w.now, homesm_rules::SystemEvent::Started);
    w.collect();
    w.advance(0);
}

#[test]
fn catch_up_after_a_restart_late_within_or_skip() {
    let docs = vec![
        starts_rule("late_default", None),
        starts_rule("late_30", Some(json!({ "policy": "late", "within": "PT30M" }))),
        starts_rule("skip", Some(json!({ "policy": "skip" }))),
    ];
    let marks = FakeMarks::default();
    let mut w = world("2026-11-25T08:00:00Z");
    w.home.cal.items.push(item(
        "d_family",
        "e",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    // Stopped from 07:00 to 08:20: 20 minutes after the moment.
    restart(&mut w, "2026-11-25T09:20:00Z", &marks, &docs);
    assert_eq!(runs(&w, "late_default"), 0, "15 minutes have passed");
    assert_eq!(started_at(&w, "late_30"), vec!["2026-11-25T09:20:00.000Z"]);
    let t = w.last_trace("late_30");
    let note = t.trigger.facts["catch_up"].as_str().unwrap();
    assert!(
        note.contains("late by 20 min") && note.contains("catch_up late"),
        "{note}"
    );
    assert_eq!(t.trigger.facts["planned"], json!("2026-11-25T09:00:00.000Z"));
    assert_eq!(runs(&w, "skip"), 0);
    let skipped = w.last_trace("skip");
    assert_eq!(skipped.result, "ignored");
    assert!(
        skipped.trigger.facts["note"]
            .as_str()
            .unwrap()
            .contains("catch_up skip")
    );

    // Stopped over the moment, back within 15 minutes: the default runs it late.
    let marks = FakeMarks::default();
    let mut w = world("2026-11-25T08:00:00Z");
    w.home.cal.items.push(item(
        "d_family",
        "e",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    restart(&mut w, "2026-11-25T09:10:00Z", &marks, &docs);
    assert_eq!(runs(&w, "late_default"), 1);
    assert_eq!(
        marks.0.lock().unwrap().len(),
        2,
        "each run's mark was written: {:?}",
        marks.0.lock().unwrap()
    );
}

#[test]
fn a_crash_right_after_a_run_does_not_run_it_twice() {
    let docs = vec![starts_rule("piano", None)];
    let marks = FakeMarks::default();
    let mut w = world("2026-11-25T08:00:00Z");
    w.engine.set_marks(Box::new(marks.clone()));
    w.home.cal.items.push(item(
        "d_family",
        "e",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    for d in &docs {
        put_as(&mut w, d.clone(), "u_amy");
    }
    w.advance_to("2026-11-25T09:00:00Z");
    assert_eq!(runs(&w, "piano"), 1);
    // The mark is written before the run's first step: the notification
    // came after it.
    assert_eq!(marks.0.lock().unwrap().len(), 1);
    // The core dies 30 seconds later and is back a minute after the run.
    restart(&mut w, "2026-11-25T09:01:00Z", &marks, &docs);
    w.advance_to("2026-11-25T09:30:00Z");
    assert_eq!(runs(&w, "piano"), 0, "no second run after the restart");
    assert_eq!(marks.0.lock().unwrap().len(), 1);
}

#[test]
fn a_resync_or_a_full_sync_fires_nothing() {
    let mut w = world("2026-11-25T08:00:00Z");
    w.home.cal.items.push(item(
        "d_family",
        "e",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    put_as(&mut w, starts_rule("piano", None), "u_amy");
    put_as(
        &mut w,
        rule(
            "added",
            json!({ "id": "t", "kind": "calendar", "moment": "added" }),
            tell(json!([{ "text": "new" }])),
        ),
        "u_amy",
    );
    w.advance_to("2026-11-25T09:00:30Z");
    assert_eq!(runs(&w, "piano"), 1);
    // A full sync: every item goes and comes again, the index says so.
    let all = std::mem::take(&mut w.home.cal.items);
    w.engine.calendars_changed(&w.home, w.now, &["d_family".into()]);
    w.home.cal.items = all;
    w.engine.calendars_changed(&w.home, w.now, &["d_family".into()]);
    // A new event that came into the index (the midnight slide, a sync)
    // without a change of the store.
    add_event(
        &mut w,
        item(
            "d_family",
            "f",
            "Swim",
            "2026-11-25T09:00:00Z",
            "2026-11-25T10:00:00Z",
        ),
    );
    w.advance_to("2026-11-25T09:30:00Z");
    assert_eq!(runs(&w, "piano"), 1, "the moment fired once");
    assert_eq!(runs(&w, "added"), 0, "an item entering the index is no added");
}

#[test]
fn an_event_that_moves_fires_once_at_its_new_time() {
    let mut w = world("2026-11-25T08:00:00Z");
    w.home.cal.items.push(item(
        "d_family",
        "e",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    put_as(&mut w, starts_rule("piano", None), "u_amy");
    w.advance_to("2026-11-25T08:30:00Z");
    w.home.cal.items[0].starts = ms("2026-11-25T09:30:00Z");
    w.engine.calendars_changed(&w.home, w.now, &["d_family".into()]);
    w.advance_to("2026-11-25T11:00:00Z");
    assert_eq!(started_at(&w, "piano"), vec!["2026-11-25T09:30:00.000Z"]);
}

#[test]
fn a_change_that_comes_after_a_moment_before_its_timer_keeps_it() {
    let mut w = world("2026-11-25T08:00:00Z");
    w.home.cal.items.push(item(
        "d_family",
        "e",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    put_as(&mut w, starts_rule("piano", None), "u_amy");
    w.advance_to("2026-11-25T08:59:59Z");
    // 08:00 has come, its timer has not had its turn yet, and a change of
    // another event of the calendar comes first: the trigger is planned
    // again from now.
    w.now = ms("2026-11-25T09:00:00.400Z");
    w.home.cal.items.push(item(
        "d_family",
        "f",
        "Swim",
        "2026-11-25T11:00:00Z",
        "2026-11-25T12:00:00Z",
    ));
    w.engine.calendars_changed(&w.home, w.now, &["d_family".into()]);
    w.collect();
    w.advance_to("2026-11-25T13:00:00Z");
    assert_eq!(
        started_at(&w, "piano"),
        vec!["2026-11-25T09:00:00.400Z", "2026-11-25T11:00:00.000Z"],
        "the moment due at 08:00 still ran, once"
    );
}

#[test]
fn a_moment_before_a_synced_calendar_comes_in_after_a_start_is_caught_up() {
    let docs = vec![
        starts_rule("late_default", None),
        starts_rule("skip", Some(json!({ "policy": "skip" }))),
    ];
    let marks = FakeMarks::default();
    let mut w = world("2026-11-25T08:00:00Z");
    // The core starts at 07:59:50 with no events yet: the calendar's index
    // comes from its module 30 seconds later, after Piano's 08:00.
    restart(&mut w, "2026-11-25T08:59:50Z", &marks, &docs);
    w.advance_to("2026-11-25T09:00:20Z");
    w.home.cal.items.push(item(
        "d_family",
        "e",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    w.engine.calendars_changed(&w.home, w.now, &["d_family".into()]);
    w.collect();
    w.advance_to("2026-11-25T09:30:00Z");
    assert_eq!(started_at(&w, "late_default"), vec!["2026-11-25T09:00:20.000Z"]);
    assert_eq!(runs(&w, "skip"), 0);
    let skipped = w.last_trace("skip");
    assert_eq!(skipped.result, "ignored");
    let note = skipped.trigger.facts["note"].as_str().unwrap();
    assert!(
        note.contains("before its calendar came in") && note.contains("catch_up skip"),
        "{note}"
    );
    // Once: the calendar coming in again plans nothing twice.
    w.engine.calendars_changed(&w.home, w.now, &["d_family".into()]);
    w.advance_to("2026-11-25T10:30:00Z");
    assert_eq!(runs(&w, "late_default"), 1);
    assert_eq!(
        w.engine
            .traces(DocKind::Rule, "skip")
            .iter()
            .filter(|t| t.result == "ignored")
            .count(),
        1
    );
}

fn change(w: &World, moment: StoreMoment, i: &CalItem, fields: &[&str], cause: Option<Cause>) -> StoreChange {
    let seen = w
        .engine
        .calendar_readers()
        .into_iter()
        .map(|r| {
            let it = homesm_rules::Home::calendar_item(&w.home, &r, &i.calendar, &i.occurrence)
                .or_else(|| (r.person.as_deref() == Some("u_amy")).then(|| i.clone()));
            (r, it)
        })
        .collect();
    StoreChange {
        moment,
        calendar: i.calendar.clone(),
        occurrence: i.occurrence.clone(),
        seen,
        fields: fields.iter().map(|f| (*f).to_owned()).collect(),
        cause,
    }
}

#[test]
fn the_stores_changes_fire_with_their_causes_and_loop_guards() {
    let mut w = world("2026-11-25T08:00:00Z");
    // When an event is added to the family's calendar, add a reminder event
    // to Amy's: a rule that writes events.
    let doc = rule(
        "copy_to_amy",
        json!({ "id": "t", "kind": "calendar", "moment": "added", "calendars": ["d_family"], "skip": "none" }),
        json!([{ "id": "add", "do": "command", "target": { "device": "d_family", "part": "main" }, "capability": "calendar", "command": "add_event",
                 "args": { "title": { "trigger": "event_title" }, "starts": { "trigger": "event_starts" }, "unique": { "bool": true } } }]),
    );
    put_as(&mut w, doc, "u_amy");
    put_as(
        &mut w,
        rule(
            "changed_times",
            json!({ "id": "t", "kind": "calendar", "moment": "changed", "fields": ["starts", "ends"] }),
            tell(json!([{ "text": "moved" }])),
        ),
        "u_amy",
    );
    let i = item(
        "d_family",
        "e",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    );
    w.home.cal.items.push(i.clone());
    // A person added it: the rule runs.
    let c = change(&w, StoreMoment::Added, &i, &[], None);
    w.engine.on_calendar_change(&w.home, w.now, &c);
    w.collect();
    let sent = w.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(short(&sent[0]), "d_family.calendar.add_event");
    w.outcome(&sent[0].op, homesm_base::Outcome::Confirmed);
    // The event its command added comes back with the command's cause: the
    // rule does not start itself again.
    let echo = item(
        "d_family",
        "e2",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    );
    w.home.cal.items.push(echo.clone());
    let c = change(&w, StoreMoment::Added, &echo, &[], Some(sent[0].cause.clone()));
    w.engine.on_calendar_change(&w.home, w.now, &c);
    w.collect();
    assert!(w.sent().is_empty());
    let ignored: Vec<String> = w
        .engine
        .traces(DocKind::Rule, "copy_to_amy")
        .iter()
        .filter(|t| t.result == "ignored")
        .filter_map(|t| t.trigger.facts["note"].as_str().map(str::to_owned))
        .collect();
    assert!(ignored.iter().any(|n| n.contains("own run")), "{ignored:?}");
    // A person's change through another rule's run is not this rule's own.
    let other = Cause::new(CauseBy::Rule, "someone_else").with_parent(None);
    let c = change(&w, StoreMoment::Added, &echo, &[], Some(other));
    w.engine.on_calendar_change(&w.home, w.now, &c);
    w.collect();
    assert_eq!(w.sent().len(), 1, "another rule's write starts it");
    // `changed` only for the fields named.
    let c = change(&w, StoreMoment::Changed, &i, &["title"], None);
    w.engine.on_calendar_change(&w.home, w.now, &c);
    let c = change(&w, StoreMoment::Changed, &i, &["starts"], None);
    w.engine.on_calendar_change(&w.home, w.now, &c);
    w.collect();
    assert_eq!(runs(&w, "changed_times"), 1);
}

#[test]
fn a_rule_writes_at_most_20_events_an_hour() {
    let mut w = world("2026-11-25T08:00:00Z");
    let doc = json!({ "format": 1, "type": "rule", "id": "writer", "name": "Writer", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "add", "do": "command", "target": { "device": "d_family", "part": "main" }, "capability": "calendar", "command": "add_event",
                   "args": { "title": { "text": "Pressed" }, "starts": { "fn": "now" } } }] });
    put_as(&mut w, doc, "u_amy");
    let mut sent = 0;
    for _ in 0..21 {
        w.event("d_bedside_button", "main", "button", "pressed", &[]);
        let s = w.sent();
        for x in &s {
            w.outcome(&x.op, homesm_base::Outcome::Confirmed);
        }
        sent += s.len();
        w.advance(MINUTE);
    }
    assert_eq!(sent, 20);
    let t = w.last_trace("writer");
    assert_eq!(t.steps[0].result.as_deref(), Some("failed"));
    assert!(
        t.steps[0]
            .note
            .as_deref()
            .unwrap()
            .contains("20 events in the last hour"),
        "{:?}",
        t.steps[0].note
    );
    // An hour later it writes again.
    w.advance(HOUR);
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    assert_eq!(w.sent().len(), 1);
}

#[test]
fn a_routine_a_rule_runs_writes_against_the_rules_20_an_hour() {
    let mut w = world("2026-11-25T08:00:00Z");
    let routine = json!({ "format": 1, "type": "routine", "id": "adder", "name": "Adder", "mode": { "kind": "parallel" },
        "steps": [{ "id": "add", "do": "command", "target": { "device": "d_family", "part": "main" }, "capability": "calendar", "command": "add_event",
                    "args": { "title": { "text": "Pressed" }, "starts": { "fn": "now" } } }] });
    put_as(&mut w, routine, "u_amy");
    // Two rules run the routine, one waiting for it and one not: their
    // writes count against each rule, by the run's root.
    for (id, wait) in [("by_button", true), ("by_button_no_wait", false)] {
        let doc = json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true,
            "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
            "then": [{ "id": "go", "do": "run_routine", "routine": "adder", "wait": wait }] });
        put_as(&mut w, doc, "u_amy");
    }
    let mut sent = 0;
    for _ in 0..15 {
        w.event("d_bedside_button", "main", "button", "pressed", &[]);
        let s = w.sent();
        for x in &s {
            w.outcome(&x.op, homesm_base::Outcome::Confirmed);
        }
        sent += s.len();
        w.advance(MINUTE);
    }
    // Each rule's 15 presses ran the routine: 20 writes each, no more.
    assert_eq!(sent, 15 + 15, "15 a rule so far");
    for _ in 0..10 {
        w.event("d_bedside_button", "main", "button", "pressed", &[]);
        let s = w.sent();
        for x in &s {
            w.outcome(&x.op, homesm_base::Outcome::Confirmed);
        }
        sent += s.len();
        w.advance(MINUTE);
    }
    assert_eq!(sent, 20 + 20);
    let t = w
        .engine
        .traces(DocKind::Routine, "adder")
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(t.steps[0].result.as_deref(), Some("failed"));
    assert!(
        t.steps[0]
            .note
            .as_deref()
            .unwrap()
            .contains("20 events in the last hour"),
        "{:?}",
        t.steps[0].note
    );
    // A person running the routine by hand is no rule's write.
    w.engine
        .run_now(
            &w.home,
            w.now,
            DocKind::Routine,
            "adder",
            None,
            false,
            Cause::new(CauseBy::Person, "u_amy"),
        )
        .unwrap();
    w.collect();
    assert_eq!(w.sent().len(), 1);
}

#[test]
fn rules_read_at_their_savers_level_and_traces_keep_references() {
    let mut w = world("2026-11-25T08:00:00Z");
    // Amy's own calendar: Ben sees it at busy, a rule nobody saved not at all.
    w.home
        .cal
        .levels
        .insert((Some("u_ben".into()), "d_amy_cal".into()), Some(Detail::Busy));
    let mut canary = item(
        "d_amy_cal",
        "c",
        CANARY,
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    );
    canary.place = Some("Clinic".into());
    w.home.cal.items.push(canary);
    let doc = |id: &str, words: Option<Value>| {
        let mut t = json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_amy_cal"] });
        if let Some(wd) = words {
            t["words"] = wd;
        }
        json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "when": [t],
            "if": { "op": "contains", "args": [{ "trigger": "event_title" }, { "text": "therapy" }] },
            "then": [{ "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "expr": { "trigger": "event_title" } }, { "text": " at " }, { "expr": { "trigger": "event_place" } }] }] })
    };
    put_as(
        &mut w,
        doc("anas", Some(json!({ "match": "any", "words": ["therapy"] }))),
        "u_amy",
    );
    // Ben sees it at busy: a words filter never matches there.
    put_as(
        &mut w,
        doc("bens", Some(json!({ "match": "none", "words": ["x"] }))),
        "u_ben",
    );
    // A rule nobody saved does not read a personal calendar at all.
    let refused = w.refused(doc("nobodys", None));
    assert!(
        has(&refused, "/when/0/calendars/0", ProblemCode::UnknownId),
        "{refused:#?}"
    );
    w.advance_to("2026-11-25T09:01:00Z");
    assert_eq!(runs(&w, "anas"), 1);
    assert_eq!(runs(&w, "bens"), 0, "at busy, words never match");
    // Amy's notification has her title: the run reads at her level.
    let n = w.notifications();
    assert!(matches!(&n[0], Output::Notify { message, .. } if message == &format!("{CANARY} at Clinic")));
    // canary_trace: the trace holds references, never the text.
    let t = w.last_trace("anas");
    let text = serde_json::to_string(&t).unwrap();
    assert!(!text.contains("Canary"), "{text}");
    assert!(!text.contains("Clinic"), "{text}");
    assert_eq!(t.trigger.facts["calendar_item"]["occurrence"], json!("c"));
    let cond = &t.condition.as_ref().unwrap().values;
    assert_eq!(
        cond["/args/0"],
        json!({ "calendar_item": { "calendar": "d_amy_cal", "occurrence": "c", "field": "title" } })
    );
    assert_eq!(cond[""], json!({ "bool": true }));
}

#[test]
fn canary_trace_of_a_dry_run_and_a_saved_run() {
    let mut w = world("2026-11-25T08:00:00Z");
    let mut canary = item(
        "d_family",
        "c",
        CANARY,
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    );
    canary.place = Some("Clinic".into());
    w.home.cal.items.push(canary.clone());
    let doc = rule(
        "slow",
        json!({ "id": "t", "kind": "calendar", "moment": "starts" }),
        json!([
            { "id": "wait", "do": "delay", "for": { "duration": "PT10M" } },
            { "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "expr": { "trigger": "event_title" } }, { "text": ", " }, { "expr": { "fn": "events", "args": [{ "calendars": [] }, { "fn": "now" }, { "trigger": "event_ends" }] } }] }
        ]),
    );
    put_as(&mut w, doc, "u_amy");
    // Try with this event: a dry run, its notes without the text.
    let run = w
        .engine
        .try_with_event(&w.home, w.now, "slow", None, canary.clone(), Moment::Starts)
        .unwrap();
    w.advance(MINUTE);
    let dry = w
        .engine
        .traces(DocKind::Rule, "slow")
        .into_iter()
        .find(|t| t.run == run)
        .unwrap();
    assert!(dry.dry);
    let text = serde_json::to_string(&dry).unwrap();
    assert!(!text.contains("Canary") && !text.contains("Clinic"), "{text}");
    assert!(text.contains("{event_title}"), "{text}");
    // A run waiting when the core stops keeps no text in what it saves.
    w.advance_to("2026-11-25T09:01:00Z");
    let saved = w.engine.save_runs();
    let s = saved.to_string();
    assert!(s.contains("op_run_"), "a run is waiting");
    assert!(!s.contains("Canary") && !s.contains("Clinic"), "{s}");
    // Back after a restart, the run reads the event again at its saver's level.
    let mut e = Engine::new(Limits::default());
    e.set_saver(DocKind::Rule, "slow", Some("u_amy".into()));
    let docs: Vec<Value> = w.engine.list(DocKind::Rule).iter().map(|d| d.to_json()).collect();
    for d in docs {
        e.load(d, &w.home, w.now);
    }
    e.recheck_all(&w.home, w.now);
    assert_eq!(e.restore_runs(&saved, &w.home, w.now), 1);
    w.engine = e;
    w.advance_to("2026-11-25T09:15:00Z");
    let n = w.notifications();
    assert!(
        n.iter()
            .any(|o| matches!(o, Output::Notify { message, .. } if message.starts_with(CANARY))),
        "{n:?}"
    );
}

#[test]
fn a_protected_rule_reads_only_trusted_calendars() {
    let mut w = world("2026-11-25T08:00:00Z");
    let unlock = |cals: Option<Value>| {
        let mut t = json!({ "id": "t", "kind": "calendar", "moment": "starts" });
        if let Some(c) = cals {
            t["calendars"] = c;
        }
        rule(
            "cleaner",
            t,
            json!([{ "id": "open", "do": "command", "target": { "device": "d_front_lock", "part": "main" }, "capability": "lock", "command": "unlock" }]),
        )
    };
    let p = refused_as(&mut w, unlock(Some(json!(["d_amy_cal"]))), "u_amy");
    assert!(
        has(&p, "/when/0/calendars/0", ProblemCode::UntrustedCalendar),
        "{p:#?}"
    );
    let p = refused_as(&mut w, unlock(None), "u_amy");
    assert!(
        has(&p, "/when/0/calendars", ProblemCode::UntrustedCalendar),
        "{p:#?}"
    );
    put_as(&mut w, unlock(Some(json!(["d_family", "holidays:GB"]))), "u_amy");
    // The family's calendar loses its trust: the run leaves it out, and
    // rule health says so.
    w.home.cal.items.push(item(
        "d_family",
        "e",
        "Cleaner",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    w.home.cal.list[0].trusted = false;
    w.engine.calendars_changed(&w.home, w.now, &["d_family".into()]);
    w.advance_to("2026-11-25T09:30:00Z");
    assert!(w.sent().is_empty(), "no unlock from an untrusted calendar");
    let health = w.engine.calendar_health(&w.home, DocKind::Rule, "cleaner");
    assert!(
        health
            .iter()
            .any(|(c, d, _)| *c == "calendar_untrusted" && d == "d_family"),
        "{health:?}"
    );
}

#[test]
fn someone_elses_calendar_text_is_not_sent_where_others_see_it() {
    let mut w = world("2026-11-25T08:00:00Z");
    w.home
        .cal
        .levels
        .insert((Some("u_ben".into()), "d_amy_cal".into()), Some(Detail::Full));
    let doc = |to: Value| {
        rule(
            "tell_all",
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_amy_cal"] }),
            json!([{ "id": "tell", "do": "notify", "to": to, "message": [{ "expr": { "trigger": "event_title" } }] }]),
        )
    };
    // Ben may read Amy's calendar in full, but may not send its text to others.
    let p = refused_as(&mut w, doc(json!("everyone")), "u_ben");
    assert!(has(&p, "/then/0", ProblemCode::CalendarText), "{p:#?}");
    // To himself, he may.
    put_as(&mut w, doc(json!(["u_ben"])), "u_ben");
    // Amy sends her own calendar's text to everyone.
    put_as(&mut w, doc(json!("everyone")), "u_amy");
    // Said on a speaker, Ben's is refused too.
    let say = rule(
        "say_it",
        json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_amy_cal"] }),
        json!([{ "id": "say", "do": "say", "voice": { "device": "d_speaker", "part": "main" }, "on": [{ "device": "d_speaker", "part": "main" }], "text": [{ "expr": { "trigger": "event_title" } }] }]),
    );
    let p = refused_as(&mut w, say, "u_ben");
    assert!(p.iter().any(|x| x.code == ProblemCode::CalendarText), "{p:#?}");
}

#[test]
fn day_types_in_time_triggers_and_the_day_type_moment() {
    let mut w = world("2026-11-25T13:00:00Z");
    // Monday 8 December 2026 is a public holiday in this home; Saturday
    // 5 December is a weekend.
    let dec8 = days_from_civil(2026, 12, 8);
    w.home
        .cal
        .day_types
        .insert((dec8, None), vec![DayType::PublicHoliday]);
    put_as(
        &mut w,
        json!({ "format": 1, "type": "rule", "id": "lie_in", "name": "Lie in", "enabled": true,
            "when": [{ "id": "t", "kind": "time", "at": "08:00", "days": ["sat", "public_holiday"] }],
            "then": [{ "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "text": "morning" }] }] }),
        "u_amy",
    );
    put_as(
        &mut w,
        rule(
            "holiday_tomorrow",
            json!({ "id": "t", "kind": "calendar", "moment": "day_type", "to": "public_holiday" }),
            tell(json!([{ "text": "free" }])),
        ),
        "u_amy",
    );
    w.advance_to("2026-12-10T01:00:00Z");
    assert_eq!(
        started_at(&w, "lie_in"),
        vec![
            "2026-11-28T08:00:00.000Z",
            "2026-12-05T08:00:00.000Z",
            "2026-12-08T08:00:00.000Z"
        ]
    );
    assert_eq!(
        started_at(&w, "holiday_tomorrow"),
        vec!["2026-12-08T00:00:00.000Z"]
    );
    let t = w.last_trace("holiday_tomorrow");
    assert_eq!(t.trigger.facts["day_type"], json!("public_holiday"));
}

#[test]
fn a_person_becomes_busy_and_free() {
    let mut w = world("2026-11-25T08:00:00Z");
    let mut a = item(
        "d_family",
        "a",
        "Work",
        "2026-11-25T09:00:00Z",
        "2026-11-25T11:00:00Z",
    );
    a.people = vec!["u_amy".into()];
    let mut b = a.clone();
    b.event = "b".into();
    b.occurrence = "b".into();
    b.uid = Some("b@homesm".into());
    b.starts = ms("2026-11-25T11:10:00Z");
    b.ends = ms("2026-11-25T12:00:00Z");
    w.home.cal.items.push(a);
    w.home.cal.items.push(b);
    put_as(
        &mut w,
        rule(
            "free",
            json!({ "id": "t", "kind": "calendar", "moment": "free", "person": "u_amy", "gap": "PT15M" }),
            tell(json!([{ "text": "free" }])),
        ),
        "u_amy",
    );
    put_as(
        &mut w,
        rule(
            "busy",
            json!({ "id": "t", "kind": "calendar", "moment": "busy", "person": "u_amy" }),
            tell(json!([{ "text": "busy" }])),
        ),
        "u_amy",
    );
    w.advance_to("2026-11-25T13:00:00Z");
    // The 10 minutes between are shorter than the gap: free once, at 11:00.
    assert_eq!(started_at(&w, "free"), vec!["2026-11-25T12:00:00.000Z"]);
    assert_eq!(
        started_at(&w, "busy"),
        vec!["2026-11-25T09:00:00.000Z", "2026-11-25T11:10:00.000Z"]
    );
    assert_eq!(w.last_trace("free").trigger.facts["person"], json!("u_amy"));
}

#[test]
fn the_calendar_and_day_functions() {
    let mut w = world("2026-11-25T08:00:00Z");
    let mut a = item(
        "d_family",
        "a",
        "School run",
        "2026-11-25T08:00:00Z",
        "2026-11-25T08:30:00Z",
    );
    a.people = vec!["u_amy".into()];
    w.home.cal.items.push(a);
    w.home.cal.items.push(item(
        "d_family",
        "b",
        "Dentist",
        "2026-11-25T15:30:00Z",
        "2026-11-25T16:30:00Z",
    ));
    let mut c = item(
        "d_family",
        "c",
        "Cancelled thing",
        "2026-11-25T17:00:00Z",
        "2026-11-25T18:00:00Z",
    );
    c.status = Status::Cancelled;
    w.home.cal.items.push(c);
    let fam = json!({ "calendars": ["d_family"] });
    let today_end = json!({ "add": "unused" });
    let _ = today_end;
    let checks = json!([
        { "op": "eq", "args": [{ "fn": "calendar_has", "args": [fam, { "fn": "now" }, { "fn": "today_at", "args": [{ "time_of_day": "23:59" }] }, { "text": "DENTIST" }] }, { "bool": true }] },
        { "op": "eq", "args": [{ "fn": "events", "args": [fam, { "fn": "today_at", "args": [{ "time_of_day": "00:00" }] }, { "fn": "today_at", "args": [{ "time_of_day": "23:59" }] }] }, { "text": "08:00 School run, 15:30 Dentist" }] },
        { "op": "eq", "args": [{ "fn": "next_event", "args": [fam] }, { "fn": "today_at", "args": [{ "time_of_day": "15:30" }] }] },
        { "op": "eq", "args": [{ "fn": "busy", "args": [{ "person": "u_amy" }] }, { "bool": true }] },
        { "op": "eq", "args": [{ "fn": "free_between", "args": [{ "person": "u_amy" }, { "fn": "today_at", "args": [{ "time_of_day": "09:00" }] }, { "fn": "today_at", "args": [{ "time_of_day": "10:00" }] }] }, { "bool": true }] },
        { "op": "eq", "args": [{ "fn": "day_type", "args": [{ "fn": "now" }] }, { "option": "workday" }] },
        { "op": "eq", "args": [{ "fn": "is_workday", "args": [{ "fn": "now" }] }, { "bool": true }] },
        { "op": "eq", "args": [{ "fn": "public_holiday", "args": [{ "fn": "now" }] }, { "bool": false }] },
        { "op": "eq", "args": [{ "fn": "day_is", "args": [{ "option": "weekend" }, { "fn": "now" }] }, { "bool": false }] },
        { "op": "eq", "args": [{ "fn": "school_day", "args": [{ "fn": "now" }, { "person": "u_amy" }] }, { "bool": true }] }
    ]);
    let doc = json!({ "format": 1, "type": "rule", "id": "funcs", "name": "Functions", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "if": { "op": "and", "args": checks },
        "then": [{ "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "text": "all hold" }] }] });
    put_as(&mut w, doc, "u_amy");
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let t = w.last_trace("funcs");
    let cond = t.condition.clone().unwrap();
    assert_eq!(cond.result, Some(true), "{:#?}", cond.values);
    // The text of events() is kept as a reference too.
    assert_eq!(
        cond.values["/args/1/args/0"]["calendar_item"]["field"],
        json!("text")
    );
}

#[test]
fn the_preview_of_the_next_14_days_at_the_lower_level() {
    let mut w = world("2026-11-25T08:00:00Z");
    w.home
        .cal
        .levels
        .insert((Some("u_ben".into()), "d_family".into()), Some(Detail::Busy));
    for d in 0..20 {
        let s = ms("2026-11-25T09:00:00Z") + d * DAY;
        let mut i = item(
            "d_family",
            &format!("e{d}"),
            "Training",
            "2026-11-25T09:00:00Z",
            "2026-11-25T10:00:00Z",
        );
        i.starts = s;
        i.ends = s + HOUR;
        w.home.cal.items.push(i);
    }
    put_as(&mut w, starts_rule("training", None), "u_amy");
    let (m, more) = w.engine.moments(
        &w.home,
        w.now,
        DocKind::Rule,
        "training",
        14,
        &Reader::person("u_amy"),
    );
    assert!(!more);
    assert_eq!(m.len(), 14, "a moment a day for 14 days");
    assert_eq!(m[0].2.as_deref(), Some("Training"));
    // Ben sees the family's calendar at busy: no titles in his preview.
    let (m, _) = w.engine.moments(
        &w.home,
        w.now,
        DocKind::Rule,
        "training",
        14,
        &Reader::person("u_ben"),
    );
    assert_eq!(m.len(), 14);
    assert!(m.iter().all(|x| x.2.is_none()));
}

#[test]
fn the_check_of_a_calendar_trigger() {
    let mut w = world("2026-11-25T08:00:00Z");
    let bad = |t: Value| rule("bad", t, tell(json!([{ "text": "x" }])));
    for (t, at, code) in [
        (
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "offset": "-P31D" }),
            "/when/0/offset",
            ProblemCode::OutOfRange,
        ),
        (
            json!({ "id": "t", "kind": "calendar", "moment": "ends", "offset": "PT25H" }),
            "/when/0/offset",
            ProblemCode::OutOfRange,
        ),
        (
            json!({ "id": "t", "kind": "calendar", "moment": "day", "day": -31, "at": "19:00" }),
            "/when/0/day",
            ProblemCode::OutOfRange,
        ),
        (
            json!({ "id": "t", "kind": "calendar", "moment": "day" }),
            "/when/0",
            ProblemCode::MissingArgument,
        ),
        (
            json!({ "id": "t", "kind": "calendar", "moment": "busy" }),
            "/when/0",
            ProblemCode::MissingArgument,
        ),
        (
            json!({ "id": "t", "kind": "calendar", "moment": "free", "person": "u_amy", "gap": "PT3H" }),
            "/when/0/gap",
            ProblemCode::OutOfRange,
        ),
        (
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "catch_up": { "policy": "late", "within": "PT121M" } }),
            "/when/0/catch_up/within",
            ProblemCode::OutOfRange,
        ),
        (
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "fields": ["title"] }),
            "/when/0/fields",
            ProblemCode::Shape,
        ),
        (
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_nothing"] }),
            "/when/0/calendars/0",
            ProblemCode::UnknownId,
        ),
        (
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "words": { "match": "any", "words": ["a","b","c","d","e","f","g","h","i","j","k"] } }),
            "/when/0/words/words",
            ProblemCode::Limit,
        ),
    ] {
        let p = refused_as(&mut w, bad(t.clone()), "u_amy");
        assert!(has(&p, at, code), "{t}: {p:#?}");
    }
    // copy_of is the core's own; a removal by id needs no title.
    let p = refused_as(
        &mut w,
        rule(
            "copier",
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_family"] }),
            json!([{ "id": "add", "do": "command", "target": { "device": "d_family", "part": "main" }, "capability": "calendar", "command": "add_event",
                     "args": { "title": { "text": "x" }, "starts": { "fn": "now" }, "copy_of": { "text": "e1" } } }]),
        ),
        "u_amy",
    );
    assert!(has(&p, "/then/0/args/copy_of", ProblemCode::Shape), "{p:#?}");
    put_as(
        &mut w,
        rule(
            "remover",
            json!({ "id": "t", "kind": "calendar", "moment": "ends", "calendars": ["d_family"] }),
            json!([{ "id": "rm", "do": "command", "target": { "trigger": "part" }, "capability": "calendar", "command": "remove_event",
                     "args": { "event": { "trigger": "event_id" }, "occurrence": { "trigger": "event_occurrence" } } }]),
        ),
        "u_amy",
    );
    // A calendar its saver may not change.
    w.home
        .cal
        .read_only
        .push((Some("u_ben".into()), "d_family".into()));
    let p = refused_as(
        &mut w,
        rule(
            "ben_writes",
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_family"] }),
            json!([{ "id": "add", "do": "command", "target": { "device": "d_family", "part": "main" }, "capability": "calendar", "command": "add_event",
                     "args": { "title": { "text": "x" }, "starts": { "fn": "now" } } }]),
        ),
        "u_ben",
    );
    assert!(has(&p, "/then/0/target", ProblemCode::UnknownCommand), "{p:#?}");
    // The run mode is queue by default.
    let d = w.engine.get(DocKind::Rule, "remover").unwrap();
    assert!(d.mode().is_none());
    // A rule that writes into a calendar its own trigger watches: rule health.
    let health = w.engine.calendar_health(&w.home, DocKind::Rule, "remover");
    assert!(health.iter().any(|(c, _, _)| *c == "starts_itself"), "{health:?}");
}

#[test]
fn an_event_two_calendars_hold_fires_once() {
    let mut w = world("2026-11-25T08:00:00Z");
    let a = item(
        "d_family",
        "e",
        "Concert",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    );
    let mut b = a.clone();
    b.calendar = "d_amy_cal".into();
    b.event = "g1".into();
    b.occurrence = "g1".into();
    w.home.cal.items.push(a);
    w.home.cal.items.push(b);
    // A copy of a HomeSM event in a synced calendar has no moments.
    let mut copy = item(
        "d_amy_cal",
        "copy",
        "Copy",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    );
    copy.copy = true;
    copy.uid = Some("other".into());
    w.home.cal.items.push(copy);
    put_as(
        &mut w,
        rule(
            "concert",
            json!({ "id": "t", "kind": "calendar", "moment": "starts" }),
            tell(json!([{ "text": "x" }])),
        ),
        "u_amy",
    );
    w.advance_to("2026-11-25T09:30:00Z");
    assert_eq!(runs(&w, "concert"), 1);
    assert_eq!(
        w.last_trace("concert").trigger.facts["calendar_item"]["calendar"],
        json!("d_family")
    );
}

#[test]
fn reminders_fire_at_the_events_own_reminders() {
    let mut w = world("2026-11-25T07:00:00Z");
    let mut a = item(
        "d_family",
        "e",
        "Piano",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    );
    a.reminders = vec![10, 60];
    w.home.cal.items.push(a);
    put_as(
        &mut w,
        rule(
            "remind",
            json!({ "id": "t", "kind": "calendar", "moment": "reminder" }),
            tell(json!([{ "text": "x" }])),
        ),
        "u_amy",
    );
    w.advance_to("2026-11-25T09:00:00Z");
    assert_eq!(
        started_at(&w, "remind"),
        vec!["2026-11-25T08:00:00.000Z", "2026-11-25T08:50:00.000Z"]
    );

    // An all-day event's reminder of 1,740 minutes is 2 days before at
    // 19:00 on the home's clock, across the summer-time change of Sunday
    // 29 March 2026: 19:00 GMT, not the 18:00 that 29 hours back gives.
    let mut w = world("2026-03-27T11:00:00Z");
    let mut trip = item(
        "d_family",
        "trip",
        "Trip",
        "2026-03-29T23:00:00Z",
        "2026-03-30T23:00:00Z",
    );
    trip.all_day = true;
    trip.reminders = vec![1740];
    w.home.cal.items.push(trip);
    put_as(
        &mut w,
        rule(
            "remind",
            json!({ "id": "t", "kind": "calendar", "moment": "reminder" }),
            tell(json!([{ "text": "x" }])),
        ),
        "u_amy",
    );
    w.advance_to("2026-03-30T01:00:00Z");
    assert_eq!(started_at(&w, "remind"), vec!["2026-03-28T19:00:00.000Z"]);
}

#[test]
fn at_each_run_the_text_goes_only_to_those_who_see_it() {
    let mut w = world("2026-11-25T08:00:00Z");
    w.home.cal.items.push(item(
        "d_family",
        "e",
        "Surprise party",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    let doc = rule(
        "tell_ben",
        json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_family"] }),
        json!([
            { "id": "tell", "do": "notify", "to": ["u_ben"], "message": [{ "expr": { "trigger": "event_title" } }] },
            { "id": "after", "do": "notify", "to": ["u_ben"], "message": [{ "text": "something starts now" }] }
        ]),
    );
    put_as(&mut w, doc.clone(), "u_amy");
    // Since it was saved, Ben sees the family's calendar at busy only: the
    // save would be refused now, and the run checks again.
    w.home
        .cal
        .levels
        .insert((Some("u_ben".into()), "d_family".into()), Some(Detail::Busy));
    let p = refused_as(&mut w, doc, "u_amy");
    assert!(p.iter().any(|p| p.code == ProblemCode::CalendarText), "{p:#?}");
    w.advance_to("2026-11-25T09:01:00Z");
    let t = w.last_trace("tell_ben");
    assert_eq!(t.steps[0].result.as_deref(), Some("failed"));
    assert!(
        t.steps[0].note.as_deref().unwrap().contains("calendar_text"),
        "{:?}",
        t.steps[0].note
    );
    assert!(
        !w.notifications()
            .iter()
            .any(|o| matches!(o, Output::Notify { message, .. } if message.contains("Surprise"))),
        "the title never left"
    );
}

/// A protected rule reads an untrusted calendar through nothing: not its
/// values in a condition or a value trigger, not a generic event trigger.
/// No rule reads the values or events of a calendar its saver sees hidden,
/// and a generic event trigger on a calendar filters by nothing that
/// carries the event's text.
#[test]
fn calendar_values_and_events_are_calendar_inputs() {
    let mut w = world("2026-11-25T08:00:00Z");
    let unlock = json!([{ "id": "open", "do": "command", "target": { "device": "d_front_lock", "part": "main" }, "capability": "lock", "command": "unlock" }]);
    let on_value = |cal: &str| {
        json!({ "format": 1, "type": "rule", "id": "v", "name": "v", "enabled": true,
                "when": [{ "id": "t", "kind": "value_changes", "value": { "device": cal, "part": "main", "capability": "calendar", "value": "event" } }],
                "then": unlock.clone() })
    };
    let p = refused_as(&mut w, on_value("d_amy_cal"), "u_amy");
    assert!(
        p.iter().any(|x| x.code == ProblemCode::UntrustedCalendar),
        "{p:#?}"
    );
    put_as(&mut w, on_value("d_family"), "u_amy");
    let in_condition = json!({ "format": 1, "type": "rule", "id": "c", "name": "c", "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": "08:00" }],
        "if": { "op": "eq", "args": [{ "value": { "device": "d_amy_cal", "part": "main", "capability": "calendar", "value": "event" } }, { "text": "Cleaner" }] },
        "then": unlock.clone() });
    let p = refused_as(&mut w, in_condition, "u_amy");
    assert!(
        p.iter().any(|x| x.code == ProblemCode::UntrustedCalendar),
        "{p:#?}"
    );
    let on_event = |cal: &str, data: Value| {
        json!({ "format": 1, "type": "rule", "id": "e", "name": "e", "enabled": true,
                "when": [{ "id": "t", "kind": "event", "target": { "device": cal, "part": "main" }, "capability": "calendar", "event": "started", "data": data }],
                "then": tell(json!([{ "text": "started" }])) })
    };
    // Ben sees Amy's calendar hidden: it is not there for his rules.
    w.home
        .cal
        .levels
        .insert((Some("u_ben".into()), "d_amy_cal".into()), None);
    let p = refused_as(&mut w, on_event("d_amy_cal", json!({})), "u_ben");
    assert!(
        p.iter()
            .any(|x| x.code == ProblemCode::UnknownId && x.at == "/when/0/target"),
        "{p:#?}"
    );
    let p = refused_as(&mut w, on_value("d_amy_cal"), "u_ben");
    assert!(p.iter().any(|x| x.code == ProblemCode::UnknownId), "{p:#?}");
    // A title filter on a generic event trigger: refused, pointing to the
    // calendar trigger; a filter on its times is fine.
    let p = refused_as(
        &mut w,
        on_event("d_family", json!({ "text": { "text": "Dentist" } })),
        "u_amy",
    );
    assert!(
        p.iter()
            .any(|x| x.code == ProblemCode::Shape && x.at == "/when/0/data/text"),
        "{p:#?}"
    );
    put_as(
        &mut w,
        on_event("d_family", json!({ "all_day": { "bool": true } })),
        "u_amy",
    );
}

/// The check against sending calendar text covers every text a calendar
/// gives a run, not only the trigger's event: `events()` and
/// `next_event()` of a home calendar the recipient (Ben) may not see, and a
/// message to a chat, which leaves the home; a holiday layer is
/// everyone's. Checked when the rule is saved and again at each run.
#[test]
fn every_calendar_text_of_a_run_goes_only_where_it_may() {
    let mut w = world("2026-11-25T07:00:00Z");
    add_calendar(&mut w, "d_parents", "Parents", None, false);
    w.home.add(
        "d_family_telegram",
        "Family chat",
        "message_channel",
        "p_home",
        vec![cap("messaging", &[])],
    );
    w.home.cal.items.push(item(
        "d_parents",
        "s",
        "Surprise for Kid",
        "2026-11-25T15:00:00Z",
        "2026-11-25T16:00:00Z",
    ));
    let parents = json!({ "calendars": ["d_parents"] });
    let today = json!([{ "fn": "events", "args": [parents, { "fn": "today_at", "args": [{ "time_of_day": "00:00" }] }, { "fn": "today_at", "args": [{ "time_of_day": "23:59" }] }] }]);
    let next = json!([{ "text": "next: " }, { "expr": { "fn": "next_event", "args": [parents] } }]);
    let at_seven = json!({ "id": "t", "kind": "time", "at": "08:00" });
    let docs = [
        rule(
            "ben_today",
            at_seven.clone(),
            json!([{ "id": "tell", "do": "notify", "to": ["u_ben"], "message": [{ "expr": today[0] }] }]),
        ),
        rule(
            "ben_next",
            at_seven.clone(),
            json!([{ "id": "tell", "do": "notify", "to": ["u_ben"], "message": next }]),
        ),
        rule(
            "chat_today",
            at_seven.clone(),
            json!([{ "id": "tell", "do": "command", "target": { "device": "d_family_telegram", "part": "main" }, "capability": "messaging", "command": "send",
                     "args": { "text": today[0] } }]),
        ),
        rule(
            "holidays_to_ben",
            at_seven.clone(),
            json!([{ "id": "tell", "do": "notify", "to": ["u_ben"], "message": [{ "expr": { "fn": "events", "args": [{ "calendars": ["holidays:GB"] }, { "fn": "now" }, { "fn": "today_at", "args": [{ "time_of_day": "23:59" }] }] } }] }]),
        ),
    ];
    // Saved while everyone saw Parents whole.
    for d in &docs {
        put_as(&mut w, d.clone(), "u_amy");
    }
    // Now Parents is for Amy and Ben alone: hidden from Ben and from the
    // household as a whole.
    for who in [Some("u_ben"), None] {
        w.home
            .cal
            .levels
            .insert((who.map(str::to_owned), "d_parents".into()), None);
    }
    // Saved now, each would be refused.
    for d in &docs[..3] {
        let p = refused_as(&mut w, d.clone(), "u_amy");
        assert!(p.iter().any(|p| p.code == ProblemCode::CalendarText), "{p:#?}");
    }
    w.advance_to("2026-11-25T08:01:00Z");
    for id in ["ben_today", "ben_next", "chat_today"] {
        let t = w.last_trace(id);
        assert_eq!(t.steps[0].result.as_deref(), Some("failed"), "{id}: {t:#?}");
        assert!(
            t.steps[0].note.as_deref().unwrap().contains("calendar_text"),
            "{id}: {:?}",
            t.steps[0].note
        );
    }
    assert!(w.sent().is_empty(), "nothing went to the chat");
    assert!(
        !w.notifications()
            .iter()
            .any(|o| matches!(o, Output::Notify { message, .. } if message.contains("Surprise") || message.starts_with("next"))),
        "nothing of Parents reached Ben"
    );
    let t = w.last_trace("holidays_to_ben");
    assert_ne!(t.steps[0].result.as_deref(), Some("failed"), "{t:#?}");
}

/// A write a synced calendar's module holds durably ends `stored`: a
/// success, shown as it is in the trace, worse than `sent` and better than
/// `unknown` among a group's outcomes.
#[test]
fn a_stored_write_is_a_success_shown_as_stored() {
    let mut w = world("2026-11-25T08:00:00Z");
    let doc = json!({ "format": 1, "type": "rule", "id": "writer", "name": "Writer", "enabled": true,
        "when": [{ "id": "b", "kind": "event", "target": { "device": "d_bedside_button", "part": "main" }, "capability": "button", "event": "pressed" }],
        "then": [{ "id": "add", "do": "command", "target": { "device": "d_family", "part": "main" }, "capability": "calendar", "command": "add_event",
                   "args": { "title": { "text": "Pressed" }, "starts": { "fn": "now" } } }] });
    put_as(&mut w, doc, "u_amy");
    w.event("d_bedside_button", "main", "button", "pressed", &[]);
    let s = w.sent();
    assert_eq!(s.len(), 1);
    w.outcome(&s[0].op, homesm_base::Outcome::Stored);
    let t = w.last_trace("writer");
    assert_eq!(t.steps[0].result.as_deref(), Some("stored"), "{t:#?}");
    assert_eq!(t.result, "finished", "a success: {t:#?}");
    assert_eq!(homesm_base::Outcome::Stored.as_str(), "stored");
}

/// A notification to a group of people is checked when it is saved against
/// the group's people now, as each run checks it (rules.md, "Levels"): the
/// title of a home calendar goes to Parents, who all see it, and not to a
/// group that holds someone who may not see that calendar.
#[test]
fn a_notification_to_a_group_of_people_is_checked_against_its_people() {
    let mut w = world("2026-11-25T08:00:00Z");
    add_calendar(&mut w, "d_parents", "Parents", None, false);
    w.home.group("g_parents", "Parents", &["u_amy", "u_ben"]);
    w.home.group("g_all", "All of us", &["u_amy", "u_ben", "u_kid"]);
    w.home
        .cal
        .levels
        .insert((Some("u_kid".into()), "d_parents".into()), None);
    let doc = |id: &str, to: &str| {
        rule(
            id,
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_parents"] }),
            json!([{ "id": "tell", "do": "notify", "to": [to], "message": [{ "expr": { "trigger": "event_title" } }] }]),
        )
    };
    put_as(&mut w, doc("to_parents", "g_parents"), "u_amy");
    let p = refused_as(&mut w, doc("to_all", "g_all"), "u_amy");
    assert!(has(&p, "/then/0", ProblemCode::CalendarText), "{p:#?}");
}

/// A `send_message` sends text where others see it (rules.md, "Levels"):
/// when it is saved it is checked as for a group of recipients, the
/// household as a whole, and at each run against the members its
/// conversation has then. A home calendar's title goes in while every
/// member sees it; once the conversation has a member who may not see that
/// calendar, the step fails with `calendar_text` and writes nothing.
#[test]
fn calendar_text_goes_into_a_conversation_only_where_every_member_sees_it() {
    let mut w = world("2026-11-25T08:00:00Z");
    w.home.chat_on();
    w.home.conversation("cv_parents", "Parents", false);
    w.home.members("cv_parents", &["u_amy", "u_ben"]);
    add_calendar(&mut w, "d_parents", "Parents", None, false);
    for (id, title, starts, ends) in [
        (
            "s1",
            "Surprise for Kid",
            "2026-11-25T09:00:00Z",
            "2026-11-25T10:00:00Z",
        ),
        (
            "s2",
            "Cake for Kid",
            "2026-11-25T11:00:00Z",
            "2026-11-25T12:00:00Z",
        ),
    ] {
        w.home.cal.items.push(item("d_parents", id, title, starts, ends));
    }
    let doc = |id: &str| {
        rule(
            id,
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_parents"] }),
            json!([{ "id": "tell", "do": "send_message", "to": "cv_parents",
                     "text": [{ "text": "Today: " }, { "expr": { "trigger": "event_title" } }] }]),
        )
    };
    // Saved while the household sees Parents whole.
    put_as(&mut w, doc("tell_parents"), "u_amy");
    // Where the household sees it only as busy, a save is refused, as for
    // a group of recipients.
    w.home
        .cal
        .levels
        .insert((None, "d_parents".into()), Some(Detail::Busy));
    let p = refused_as(&mut w, doc("tell_again"), "u_amy");
    assert!(has(&p, "/then/0", ProblemCode::CalendarText), "{p:#?}");
    // Its first run: Amy and Ben see Parents whole, so the title goes in
    // (stored within the seconds a step waits for chat).
    w.advance_to("2026-11-25T09:00:01Z");
    let out = w.store_all();
    assert_eq!(out.len(), 1, "{out:#?}");
    let Output::Message { parts, .. } = &out[0] else {
        panic!("{out:#?}")
    };
    assert!(
        parts
            .iter()
            .any(|p| matches!(p, homesm_rules::MessagePart::Text(t) if t == "Surprise for Kid")),
        "{parts:#?}"
    );
    assert_eq!(
        w.last_trace("tell_parents").steps[0].result.as_deref(),
        Some("sent")
    );
    // Kid joins the conversation and may not see Parents: the next run
    // leaves the title out of it.
    w.home.members("cv_parents", &["u_amy", "u_ben", "u_kid"]);
    w.home
        .cal
        .levels
        .insert((Some("u_kid".into()), "d_parents".into()), None);
    w.advance_to("2026-11-25T11:00:01Z");
    assert!(w.messages().is_empty(), "nothing written: {:#?}", w.messages());
    let t = w.last_trace("tell_parents");
    assert_eq!(t.steps[0].result.as_deref(), Some("failed"), "{t:#?}");
    assert!(
        t.steps[0].note.as_deref().unwrap().contains("calendar_text"),
        "{:?}",
        t.steps[0].note
    );
    assert!(
        !serde_json::to_string(&t).unwrap().contains("Cake for Kid"),
        "the trace keeps no calendar text: {t:#?}"
    );
}

/// A list's items that a `send_message` reads go into a conversation only
/// where every member it then has sees the list (rules.md, "Levels"):
/// named in the step, a list that not everyone in the home sees is refused
/// when it is saved, as for a group of recipients; linked by the event that
/// started the run, a list a member may not see fails the step with
/// `list_text`, and nothing is written.
#[test]
fn a_lists_items_go_into_a_conversation_only_where_every_member_sees_the_list() {
    let mut w = world("2026-11-25T07:00:00Z");
    w.home.chat_on();
    w.home.conversation("cv_parents", "Parents", false);
    w.home.members("cv_parents", &["u_amy", "u_ben"]);
    for (id, name, text, by) in [
        ("d_shopping", "Shopping", "Milk, Bread", None),
        (
            "d_errands",
            "Amy's errands",
            "Return the parcel",
            Some(vec!["u_amy".to_owned()]),
        ),
    ] {
        w.home.add(id, name, "list", "p_home", vec![cap("list", &[])]);
        w.home.lists.insert(
            id.into(),
            FakeList {
                text: text.into(),
                seen_by: by,
            },
        );
    }
    let write = |m: Value| json!([{ "id": "tell", "do": "send_message", "to": "cv_parents", "text": [{ "expr": m }] }]);
    let items = |list: &str| json!({ "fn": "list_items", "args": [{ "text": list }] });
    let at_eight = json!({ "id": "t", "kind": "time", "at": "08:00" });
    let p = refused_as(
        &mut w,
        rule("errands_in", at_eight.clone(), write(items("d_errands"))),
        "u_amy",
    );
    assert!(has(&p, "/then/0", ProblemCode::ListText), "{p:#?}");
    put_as(
        &mut w,
        rule("shopping_in", at_eight, write(items("d_shopping"))),
        "u_amy",
    );
    let mut e = item(
        "d_family",
        "store",
        "Go to the store",
        "2026-11-25T10:00:00Z",
        "2026-11-25T11:00:00Z",
    );
    e.lists = vec!["d_errands".into()];
    w.home.cal.items.push(e);
    let event_lists = json!({ "fn": "list_items", "args": [{ "trigger": "event_lists" }] });
    put_as(
        &mut w,
        rule(
            "store_in",
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_family"] }),
            write(event_lists),
        ),
        "u_amy",
    );
    w.engine
        .calendars_changed(&w.home, w.now, &["d_family".to_owned()]);
    // Shopping, which everyone sees, goes in (08:00 in London).
    w.advance_to("2026-11-25T08:00:01Z");
    let out = w.store_all();
    assert_eq!(out.len(), 1, "{out:#?}");
    let t = w.last_trace("shopping_in");
    assert_eq!(t.steps[0].result.as_deref(), Some("sent"), "{t:#?}");
    // Amy's errands, which the event links and Ben may not see, do not.
    w.advance_to("2026-11-25T10:00:01Z");
    assert!(w.messages().is_empty(), "nothing written: {:#?}", w.messages());
    let t = w.last_trace("store_in");
    assert_eq!(t.steps[0].result.as_deref(), Some("failed"), "{t:#?}");
    assert!(
        t.steps[0].note.as_deref().unwrap().contains("list_text"),
        "{:?}",
        t.steps[0].note
    );
}

/// Every text a command writes is checked like a message's: a step that
/// copies the title of Amy's calendar into Family (Ben saved it), puts a
/// home calendar's title on a list the household sees, or writes it into a
/// calendar more people see, is refused when the rule is saved and fails at
/// its run; a removal's title, which only finds the event, sends nothing.
#[test]
fn every_text_a_command_writes_goes_only_where_it_may() {
    let mut w = world("2026-11-25T08:00:00Z");
    add_calendar(&mut w, "d_parents", "Parents", None, false);
    w.home
        .add("d_shopping", "Shopping", "list", "p_home", vec![cap("list", &[])]);
    w.home.cal.items.push(item(
        "d_parents",
        "p",
        "Surprise for Kid",
        "2026-11-25T09:00:00Z",
        "2026-11-25T10:00:00Z",
    ));
    // Ben may read Amy's calendar in full.
    w.home
        .cal
        .levels
        .insert((Some("u_ben".into()), "d_amy_cal".into()), Some(Detail::Full));
    let on = |cal: &str| json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": [cal] });
    let add_to = |cal: &str| {
        json!([{ "id": "copy", "do": "command", "target": { "device": cal, "part": "main" }, "capability": "calendar", "command": "add_event",
                 "args": { "title": { "trigger": "event_title" }, "starts": { "fn": "now" } } }])
    };
    let to_list = json!([{ "id": "list", "do": "command", "target": { "device": "d_shopping", "part": "main" }, "capability": "list", "command": "add",
                           "args": { "text": { "trigger": "event_title" } } }]);
    // Someone else's personal calendar never goes into another calendar.
    let p = refused_as(
        &mut w,
        rule("copy_amy", on("d_amy_cal"), add_to("d_family")),
        "u_ben",
    );
    assert!(has(&p, "/then/0", ProblemCode::CalendarText), "{p:#?}");
    // Amy copies her own; anyone copies within the same calendar.
    put_as(
        &mut w,
        rule("copy_mine", on("d_amy_cal"), add_to("d_family")),
        "u_amy",
    );
    put_as(
        &mut w,
        rule("copy_same", on("d_amy_cal"), add_to("d_amy_cal")),
        "u_ben",
    );
    // A removal by the trigger's title sends nothing.
    let remove = json!([{ "id": "rm", "do": "command", "target": { "device": "d_family", "part": "main" }, "capability": "calendar", "command": "remove_event",
                          "args": { "title": { "trigger": "event_title" } } }]);
    put_as(&mut w, rule("remove_amy", on("d_amy_cal"), remove), "u_ben");
    // Saved while everyone saw Parents whole.
    put_as(
        &mut w,
        rule("parents_family", on("d_parents"), add_to("d_family")),
        "u_amy",
    );
    put_as(
        &mut w,
        rule("parents_list", on("d_parents"), to_list.clone()),
        "u_amy",
    );
    // Now Parents is for Amy alone: Ben and the household see its time only.
    for who in [Some("u_ben"), None] {
        w.home
            .cal
            .levels
            .insert((who.map(str::to_owned), "d_parents".into()), Some(Detail::Busy));
    }
    for d in [
        rule("parents_family", on("d_parents"), add_to("d_family")),
        rule("parents_list", on("d_parents"), to_list),
    ] {
        let p = refused_as(&mut w, d, "u_amy");
        assert!(p.iter().any(|p| p.code == ProblemCode::CalendarText), "{p:#?}");
    }
    w.advance_to("2026-11-25T09:01:00Z");
    for id in ["parents_family", "parents_list"] {
        let t = w.last_trace(id);
        assert_eq!(t.steps[0].result.as_deref(), Some("failed"), "{id}: {t:#?}");
        assert!(
            t.steps[0].note.as_deref().unwrap().contains("calendar_text"),
            "{id}: {:?}",
            t.steps[0].note
        );
    }
    assert!(
        !w.sent()
            .iter()
            .any(|s| s.args.values().any(|v| format!("{v:?}").contains("Surprise"))),
        "the title went into no calendar and no list"
    );
}

/// The lists `list_items()` reads go only to people who may see them
/// (rules.md, "Levels"): Amy's errands, which only she sees, never reach
/// Ben or a speaker, named in the step (refused when saved) or linked by
/// the event that started the run (the step fails at its run); which lists
/// an event links follows its title, so a person who sees its calendar at
/// `busy` gets none of them; and an evaluation without a reader (a
/// routine's arguments given by nobody) reads no list, while a person who
/// runs a routine by hand reads lists as themselves.
#[test]
fn a_lists_items_go_only_to_people_who_see_the_list() {
    let mut w = world("2026-11-25T07:00:00Z");
    for (id, name, text, by) in [
        ("d_shopping", "Shopping", "Milk, Bread", None),
        (
            "d_errands",
            "Amy's errands",
            "Return the parcel",
            Some(vec!["u_amy".to_owned()]),
        ),
    ] {
        w.home.add(id, name, "list", "p_home", vec![cap("list", &[])]);
        w.home.lists.insert(
            id.into(),
            FakeList {
                text: text.into(),
                seen_by: by,
            },
        );
    }
    let items = |list: &str| json!({ "fn": "list_items", "args": [{ "text": list }] });
    let at_seven = json!({ "id": "t", "kind": "time", "at": "08:00" });
    let to_ben =
        |m: Value| json!([{ "id": "tell", "do": "notify", "to": ["u_ben"], "message": [{ "expr": m }] }]);
    w.home.add(
        "d_family_telegram",
        "Family chat",
        "message_channel",
        "p_home",
        vec![cap("messaging", &[])],
    );
    let say = |m: Value| {
        json!([{ "id": "say", "do": "command", "target": { "device": "d_family_telegram", "part": "main" }, "capability": "messaging", "command": "send",
                 "args": { "text": m } }])
    };
    // Named in the step: refused when saved, for Ben and for a chat.
    let p = refused_as(
        &mut w,
        rule("errands_ben", at_seven.clone(), to_ben(items("d_errands"))),
        "u_amy",
    );
    assert!(p.iter().any(|x| x.code == ProblemCode::ListText), "{p:#?}");
    let p = refused_as(
        &mut w,
        rule("errands_say", at_seven.clone(), say(items("d_errands"))),
        "u_amy",
    );
    assert!(p.iter().any(|x| x.code == ProblemCode::ListText), "{p:#?}");
    // Shopping, which everyone sees, goes anywhere; Amy's errands to Amy.
    put_as(
        &mut w,
        rule("shopping_ben", at_seven.clone(), to_ben(items("d_shopping"))),
        "u_amy",
    );
    put_as(
        &mut w,
        rule("shopping_say", at_seven.clone(), say(items("d_shopping"))),
        "u_amy",
    );
    put_as(
        &mut w,
        rule(
            "errands_amy",
            at_seven,
            json!([{ "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "expr": items("d_errands") }] }]),
        ),
        "u_amy",
    );
    // Linked by the event: checked at the run.
    let mut e = item(
        "d_family",
        "store",
        "Go to the store",
        "2026-11-25T10:00:00Z",
        "2026-11-25T11:00:00Z",
    );
    e.lists = vec!["d_shopping".into(), "d_errands".into()];
    w.home.cal.items.push(e);
    let event_lists = json!({ "fn": "list_items", "args": [{ "trigger": "event_lists" }] });
    let on_store = json!({ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_family"] });
    put_as(
        &mut w,
        rule("store_ben", on_store.clone(), to_ben(event_lists.clone())),
        "u_amy",
    );
    w.engine
        .calendars_changed(&w.home, w.now, &["d_family".to_owned()]);
    w.advance_to("2026-11-25T10:01:00Z");
    let t = w.last_trace("store_ben");
    assert_eq!(t.steps[0].result.as_deref(), Some("failed"), "{t:#?}");
    assert!(
        t.steps[0].note.as_deref().unwrap().contains("list_text"),
        "{:?}",
        t.steps[0].note
    );
    for id in ["shopping_ben", "shopping_say", "errands_amy"] {
        let t = w.last_trace(id);
        assert_ne!(t.steps[0].result.as_deref(), Some("failed"), "{id}: {t:#?}");
    }
    assert!(
        !w.notifications().iter().any(
            |o| matches!(o, Output::Notify { message, to, .. } if message.contains("parcel") && to.iter().any(|p| p == "u_ben"))
        ),
        "Amy's errands never reached Ben"
    );
    // Ben sees Family at busy: which lists its events link is not his to
    // read, refused when saved.
    w.home
        .cal
        .levels
        .insert((Some("u_ben".into()), "d_family".into()), Some(Detail::Busy));
    let p = refused_as(&mut w, rule("store_ben2", on_store, to_ben(event_lists)), "u_amy");
    assert!(p.iter().any(|x| x.code == ProblemCode::CalendarText), "{p:#?}");
    // A routine's argument: read as the person who runs it by hand, and as
    // nobody when nobody does.
    put_as(
        &mut w,
        json!({ "format": 1, "type": "routine", "id": "tell_list", "name": "Tell a list",
            "parameters": [{ "name": "what", "type": "text", "title": "What" }],
            "steps": [{ "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "expr": { "var": "what" } }] }] }),
        "u_amy",
    );
    let args = json!({ "what": items("d_errands") });
    let by = |p: &str| Cause {
        by: CauseBy::Person,
        id: Some(p.into()),
        parent: None,
    };
    let run = |w: &mut World, cause: Cause| {
        w.engine.run_now(
            &w.home,
            w.now,
            DocKind::Routine,
            "tell_list",
            Some(&args),
            false,
            cause,
        )
    };
    assert!(run(&mut w, by("u_amy")).is_ok(), "Amy sees her errands");
    let ben = run(&mut w, by("u_ben")).unwrap_err();
    assert!(ben.contains("what"), "{ben}");
    let nobody = run(&mut w, Cause::system()).unwrap_err();
    assert!(nobody.contains("what"), "{nobody}");
}

/// A rule whose events are weeks apart (the evening before school holidays)
/// has no moment in the preview's 14 days: the preview then names the
/// first one within the index's horizon (37 days), at the asker's level.
#[test]
fn the_preview_names_the_next_moment_beyond_its_days() {
    let mut w = world("2026-11-25T08:00:00Z");
    w.home.cal.items.push(item(
        "d_family",
        "xmas",
        "Christmas holidays",
        "2026-12-21T01:00:00Z",
        "2027-01-03T01:00:00Z",
    ));
    put_as(&mut w, starts_rule("before_break", None), "u_amy");
    let amy = Reader::person("u_amy");
    let (m, _) = w
        .engine
        .moments(&w.home, w.now, DocKind::Rule, "before_break", 14, &amy);
    assert!(m.is_empty(), "{m:?}");
    let next = w
        .engine
        .next_moment(&w.home, w.now, DocKind::Rule, "before_break", &amy)
        .expect("the first moment within the horizon");
    assert_eq!(format_rfc3339(next.1.at), "2026-12-21T01:00:00.000Z");
    assert_eq!(next.2.as_deref(), Some("Christmas holidays"));
    // Beyond the horizon, none.
    w.now = ms("2026-11-10T08:00:00Z");
    assert!(
        w.engine
            .next_moment(&w.home, w.now, DocKind::Rule, "before_break", &amy)
            .is_none()
    );
}
