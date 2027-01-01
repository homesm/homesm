//! To-do lists and chores (lists/todo.rs): who an item is for and the
//! shares of several people, repeating in place, Important, icons, parts of
//! the day and notes kept on disk, Today and Mine, and the reminders.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, civil_from_days, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde_json::{Value as Json, json};

use super::todo::{self, Repeat};
use super::*;
use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

/// A day as the API writes it.
fn day(d: i64) -> String {
    let (y, m, dd) = civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

/// The home's today, in its time zone.
fn today() -> i64 {
    TimeZone::named("Europe/London").unwrap().local_day(now_ms())
}

/// A home with Amy (an administrator), Bo (who may control) and Cy (who
/// may only see), and a list of chores.
async fn household() -> (crate::api::tests::Home, String, String, String) {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    person(
        &h.core,
        "bo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    person(
        &h.core,
        "cy",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    let s = session(&h.core, &amy);
    let bo = session(&h.core, "u_bo");
    let r = req(
        &h.core,
        &s,
        "POST",
        "/lists",
        Some(json!({ "name": "Chores", "kind": "chores" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let id = r.json["id"].as_str().unwrap().to_owned();
    (h, s, bo, id)
}

async fn add(c: &Arc<Core>, s: &str, list: &str, body: Json) -> Answer {
    req(c, s, "POST", &format!("/lists/{list}/items"), Some(body)).await
}

async fn patch(c: &Arc<Core>, s: &str, list: &str, item: &str, body: Json) -> Answer {
    req(c, s, "PATCH", &format!("/lists/{list}/items/{item}"), Some(body)).await
}

fn id_of(a: &Answer) -> String {
    a.json["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", a.json))
        .to_owned()
}

#[tokio::test]
async fn one_item_for_several_people_is_done_when_each_has_ticked_their_share() {
    let (h, s, bo, list) = household().await;
    let c = &h.core;
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Tidy your room", "for": ["u_amy", "u_bo", "u_amy"] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["for"], json!(["u_amy", "u_bo"]), "each person once");
    let it = id_of(&r);
    let r = patch(c, &s, &list, &it, json!({ "done": true })).await;
    assert_eq!(r.json["done"], json!(false), "Bo's share is still to do");
    assert_eq!(r.json["shares"][0]["person"], "u_amy");
    assert!(r.json["undo"].is_string(), "a share is undone like a tick");
    assert!(last_event_text(c, &list).contains("item_done"));
    // Amy's share again changes nothing; Cy is not one of them.
    let r = patch(c, &s, &list, &it, json!({ "done": true })).await;
    assert_eq!(r.json["shares"].as_array().unwrap().len(), 1);
    let r = patch(c, &s, &list, &it, json!({ "done": true, "who": "u_cy" })).await;
    assert_eq!(r.json["error"]["field"], "/who", "{}", r.json);
    let r = patch(c, &bo, &list, &it, json!({ "done": true })).await;
    assert_eq!(r.json["done"], json!(true), "{}", r.json);
    assert_eq!(r.json["done_by"]["id"], "u_bo");
    // Bo puts his share back: the item is to do, Amy's share stays.
    let r = patch(c, &bo, &list, &it, json!({ "done": false })).await;
    assert_eq!(
        (r.json["done"].as_bool(), r.json["shares"][0]["person"].as_str()),
        (Some(false), Some("u_amy"))
    );
    // A wall panel asks who did it.
    let p = req(c, &s, "POST", "/panels", Some(json!({ "name": "Hall" }))).await;
    let panel = id_of(&p);
    let r = patch(c, &s, &list, &it, json!({ "done": true, "by": panel })).await;
    assert_eq!(r.json["error"]["field"], "/who", "{}", r.json);
    let r = patch(
        c,
        &s,
        &list,
        &it,
        json!({ "done": true, "by": panel, "who": "u_bo" }),
    )
    .await;
    assert_eq!(
        (r.json["done"].as_bool(), r.json["done_by"]["id"].as_str()),
        (Some(true), Some("u_bo"))
    );
    // Who it is for changes: the shares start again.
    let r = patch(c, &s, &list, &it, json!({ "for": ["u_bo", "u_cy"] })).await;
    assert!(r.json.get("shares").is_none(), "{}", r.json);
    // For one person: the first tick counts, whoever ticks.
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Water the plants", "for": ["u_bo"] }),
    )
    .await;
    let r = patch(c, &s, &list, &id_of(&r), json!({ "done": true })).await;
    assert_eq!(
        (r.json["done"].as_bool(), r.json["done_by"]["id"].as_str()),
        (Some(true), Some("u_amy"))
    );
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Feed the cat", "for": ["u_nobody"] }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/for/0", "{}", r.json);
    let many: Vec<String> = (0..11).map(|i| format!("u_{i}")).collect();
    let r = add(c, &s, &list, json!({ "text": "Feed the cat", "for": many })).await;
    assert_eq!(r.json["error"]["field"], "/for", "{}", r.json);
}

fn last_event_text(c: &Core, list: &str) -> String {
    lock(&c.model).devices[list]
        .last_events
        .get("main")
        .map(Json::to_string)
        .unwrap_or_default()
}

#[test]
fn the_next_due_date_of_a_repeat() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let at = |s: &str| parse_rfc3339(s).unwrap();
    let weekly = Repeat {
        rule: "FREQ=WEEKLY;BYDAY=MO".into(),
        after_done: false,
    };
    // Due Monday 9 November, ticked off early on Saturday the 7th: the next
    // Monday after it.
    let mon = Due::parse("2026-11-09").unwrap();
    let next = todo::next_due(&weekly, Some(mon), at("2026-11-07T11:00:00Z"), &tz);
    assert_eq!(next.map(|d| d.text()), Some("2026-11-16".into()));
    // Ticked off late, on Wednesday the 18th: the Monday after that day.
    let next = todo::next_due(&weekly, Some(mon), at("2026-11-18T11:00:00Z"), &tz);
    assert_eq!(next.map(|d| d.text()), Some("2026-11-23".into()));
    // A time of day stays (17:00 in London).
    let five = Due::parse("2026-11-09T17:00:00Z").unwrap();
    let next = todo::next_due(&weekly, Some(five), at("2026-11-09T18:00:00Z"), &tz);
    assert_eq!(next.map(|d| d.text()), Some("2026-11-16T17:00:00.000Z".into()));
    // Two weeks after it was done, from the day it was done.
    let after = Repeat {
        rule: "FREQ=WEEKLY;INTERVAL=2".into(),
        after_done: true,
    };
    let next = todo::next_due(&after, None, at("2026-11-11T21:00:00Z"), &tz);
    assert_eq!(next.map(|d| d.text()), Some("2026-11-25".into()));
    // A repeat by the calendar needs its date; one that has ended has none.
    assert_eq!(
        todo::next_due(&weekly, None, at("2026-11-11T21:00:00Z"), &tz),
        None
    );
    let ended = Repeat {
        rule: "FREQ=DAILY;UNTIL=20261110".into(),
        after_done: false,
    };
    assert_eq!(
        todo::next_due(&ended, Some(mon), at("2026-11-11T11:00:00Z"), &tz),
        None
    );
    // The rules an item takes.
    assert!(todo::check_rule("FREQ=MONTHLY;BYDAY=-1FR", false).is_ok());
    assert!(todo::check_rule("FREQ=DAILY;COUNT=3", false).is_err());
    assert!(todo::check_rule("FREQ=WEEKLY;BYDAY=MO", true).is_err());
    assert!(todo::check_rule("FREQ=MONTHLY;INTERVAL=3", true).is_ok());
    assert!(todo::check_rule("FREQ=MINUTELY", false).is_err());
    assert!(todo::check_rule(&format!("FREQ=DAILY;X={}", "a".repeat(260)), false).is_err());
}

#[tokio::test]
async fn a_repeating_item_moves_on_in_place() {
    let (h, s, _, list) = household().await;
    let c = &h.core;
    let t = today();
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Bins out", "repeat": { "rule": "FREQ=WEEKLY" } }),
    )
    .await;
    assert_eq!(
        r.json["error"]["field"], "/repeat",
        "a repeat by the calendar needs a date: {}",
        r.json
    );
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Bins out", "due": day(t - 1), "repeat": { "rule": "FREQ=WEEKLY" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        r.json["repeat"],
        json!({ "rule": "FREQ=WEEKLY", "after_done": false })
    );
    let it = id_of(&r);
    let r = patch(c, &s, &list, &it, json!({ "done": true })).await;
    assert_eq!(r.json["done"], json!(false), "it stays to do: {}", r.json);
    assert_eq!(r.json["due"], json!(day(t + 6)), "a week after yesterday");
    assert_eq!(r.json["done_by"]["id"], "u_amy", "who and when it was last done");
    assert!(r.json["done_at"].is_string());
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    assert!(last_event_text(c, &list).contains("item_done"));
    // The list holds one item, not a copy.
    let l = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(l.json["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        (l.json["open"].as_i64(), l.json["due"].as_i64()),
        (Some(1), Some(0))
    );
    // Undo puts its date back.
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{list}/undo"),
        Some(json!({ "undo": undo })),
    )
    .await;
    assert_eq!(r.json["items"][0]["due"], json!(day(t - 1)), "{}", r.json);
    assert!(r.json["items"][0].get("done_at").is_none());
    // A tick sent late, made before the last time it was done, is passed over.
    patch(c, &s, &list, &it, json!({ "done": true })).await;
    let early = format_rfc3339(now_ms() - 60_000);
    let r = patch(c, &s, &list, &it, json!({ "done": true, "at": early })).await;
    assert_eq!(r.json["due"], json!(day(t + 6)), "{}", r.json);
    // Two weeks after it was done.
    let r = patch(
        c,
        &s,
        &list,
        &it,
        json!({ "repeat": { "rule": "FREQ=WEEKLY;INTERVAL=2", "after_done": true } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = patch(
        c,
        &s,
        &list,
        &it,
        json!({ "done": true, "at": format_rfc3339(now_ms() + DAY) }),
    )
    .await;
    assert_eq!(r.json["due"], json!(day(t + 14)), "{}", r.json);
    // Its repeat removed, a tick is a tick.
    let r = patch(c, &s, &list, &it, json!({ "repeat": null })).await;
    assert!(r.json.get("repeat").is_none());
    let r = patch(c, &s, &list, &it, json!({ "done": true })).await;
    assert_eq!(r.json["done"], json!(true), "{}", r.json);
    // The rules it takes.
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Water", "due": day(t), "repeat": { "rule": "FREQ=DAILY;COUNT=2" } }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/repeat/rule", "{}", r.json);
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Water", "repeat": { "rule": "FREQ=DAILY", "every": 2 } }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/repeat", "{}", r.json);
    // A repeat by the calendar keeps its date.
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Water", "due": day(t), "repeat": { "rule": "FREQ=DAILY" } }),
    )
    .await;
    let water = id_of(&r);
    let r = patch(c, &s, &list, &water, json!({ "due": null })).await;
    assert_eq!(r.json["error"]["field"], "/repeat", "{}", r.json);
}

#[tokio::test]
async fn important_icons_parts_of_the_day_and_notes() {
    let (h, s, _, list) = household().await;
    let c = &h.core;
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Make the bed", "icon": "🛏️", "part": "morning", "important": true, "note": "Sheets: https://example.com/a\r\nand the pillows" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        (
            r.json["icon"].as_str(),
            r.json["part"].as_str(),
            r.json["important"].as_bool(),
            r.json["has_note"].as_bool()
        ),
        (Some("🛏️"), Some("morning"), Some(true), Some(true))
    );
    assert!(
        r.json.get("note").is_none(),
        "a list's items do not carry their notes"
    );
    let it = id_of(&r);
    // The note is on disk, not in memory.
    let held = lock(&c.lists).items[&list][0].clone();
    assert!(held.more.noted);
    assert!(!format!("{:?}", held.more).contains("Sheets"));
    let r = req(c, &s, "GET", &format!("/lists/{list}/items/{it}"), None).await;
    assert_eq!(
        r.json["note"], "Sheets: https://example.com/a\nand the pillows",
        "{}",
        r.json
    );
    // Another change keeps it.
    patch(
        c,
        &s,
        &list,
        &it,
        json!({ "text": "Make your bed", "important": false, "part": "evening" }),
    )
    .await;
    let r = req(c, &s, "GET", &format!("/lists/{list}/items/{it}"), None).await;
    assert_eq!(
        (
            r.json["text"].as_str(),
            r.json["part"].as_str(),
            r.json.get("important"),
            r.json["note"].as_str()
        ),
        (
            Some("Make your bed"),
            Some("evening"),
            None,
            Some("Sheets: https://example.com/a\nand the pillows")
        )
    );
    // Removed and brought back with Undo: the note comes too.
    let r = req(c, &s, "DELETE", &format!("/lists/{list}/items/{it}"), None).await;
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    req(
        c,
        &s,
        "POST",
        &format!("/lists/{list}/undo"),
        Some(json!({ "undo": undo })),
    )
    .await;
    let r = req(c, &s, "GET", &format!("/lists/{list}/items/{it}"), None).await;
    assert_eq!(
        r.json["note"].as_str(),
        Some("Sheets: https://example.com/a\nand the pillows"),
        "{}",
        r.json
    );
    // Ticked off and "Remove what is done" undone: still there.
    patch(c, &s, &list, &it, json!({ "done": true })).await;
    let r = req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    req(
        c,
        &s,
        "POST",
        &format!("/lists/{list}/undo"),
        Some(json!({ "undo": undo })),
    )
    .await;
    let r = req(c, &s, "GET", &format!("/lists/{list}/items/{it}"), None).await;
    assert!(r.json["note"].is_string(), "{}", r.json);
    // Removed with null; too long; an icon with a space.
    let r = patch(c, &s, &list, &it, json!({ "note": null, "icon": null })).await;
    assert!(
        r.json.get("has_note").is_none() && r.json.get("icon").is_none(),
        "{}",
        r.json
    );
    let r = req(c, &s, "GET", &format!("/lists/{list}/items/{it}"), None).await;
    assert!(r.json.get("note").is_none());
    let r = patch(c, &s, &list, &it, json!({ "note": "x".repeat(501) })).await;
    assert_eq!(r.json["error"]["field"], "/note");
    let r = patch(c, &s, &list, &it, json!({ "icon": "a b" })).await;
    assert_eq!(r.json["error"]["field"], "/icon");
    let r = patch(c, &s, &list, &it, json!({ "part": "night" })).await;
    assert_eq!(r.json["error"]["field"], "/part");
    // The core started again reads the flag, not the note.
    let rows =
        c.db.call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM list_item WHERE more IS NOT NULL", [], |r| {
                    r.get::<_, i64>(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 1, "part of the day kept");
    assert!(More::read(Some(r#"{"note":"x","todo":{"important":true}}"#)).noted);
    assert_eq!(
        More::read(Some(r#"{"note":"x","todo":{"important":true}}"#))
            .text()
            .as_deref(),
        Some(r#"{"todo":{"important":true}}"#)
    );
}

#[tokio::test]
async fn today_and_mine_across_lists() {
    let (h, s, bo, chores) = household().await;
    let c = &h.core;
    let t = today();
    let jobs = id_of(
        &req(
            c,
            &s,
            "POST",
            "/lists",
            Some(json!({ "name": "Jobs", "kind": "todo" })),
        )
        .await,
    );
    add(c, &s, &chores, json!({ "text": "Overdue", "due": day(t - 2) })).await;
    add(c, &s, &jobs, json!({ "text": "Today", "due": day(t) })).await;
    add(c, &s, &jobs, json!({ "text": "Tomorrow", "due": day(t + 1) })).await;
    add(c, &s, &jobs, json!({ "text": "Bo's", "for": ["u_bo"] })).await;
    let both = id_of(
        &add(
            c,
            &s,
            &chores,
            json!({ "text": "Both", "for": ["u_amy", "u_bo"] }),
        )
        .await,
    );
    // The soonest due first; those without a date after them, here by text.
    let texts = |a: &Answer| -> Vec<String> {
        let mut v: Vec<String> = a.json["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["text"].as_str().unwrap().to_owned())
            .collect();
        v[2..].sort();
        v
    };
    let r = req(c, &s, "GET", "/lists/today", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(texts(&r), vec!["Overdue", "Today", "Both"]);
    assert_eq!(r.json["items"][0]["list"], json!(chores));
    assert_eq!(r.json["lists"].as_array().unwrap().len(), 2);
    let r = req(c, &bo, "GET", "/lists/today", None).await;
    assert_eq!(texts(&r), vec!["Overdue", "Today", "Bo's", "Both"]);
    // Bo's share ticked off: no longer his.
    patch(c, &bo, &chores, &both, json!({ "done": true })).await;
    let r = req(c, &bo, "GET", "/lists/today", None).await;
    assert_eq!(texts(&r), vec!["Overdue", "Today", "Bo's"]);
    // Cy sees what is due; nothing is hers.
    let cy = session(c, "u_cy");
    let r = req(c, &cy, "GET", "/lists/today", None).await;
    assert_eq!(texts(&r), vec!["Overdue", "Today"]);
}

#[tokio::test]
async fn reminders_go_to_the_person_concerned_else_to_who_may_change_the_list() {
    let (h, s, _, list) = household().await;
    let c = &h.core;
    let a = id_of(&add(c, &s, &list, json!({ "text": "Hoover", "for": ["u_bo", "u_cy"] })).await);
    let b = id_of(&add(c, &s, &list, json!({ "text": "Bins out" })).await);
    let c2 = id_of(&add(c, &s, &list, json!({ "text": "Dust" })).await);
    let held = |id: &str| {
        lock(&c.lists).items[&list]
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .unwrap()
    };
    lock(&c.model).people.get_mut("u_bo").unwrap().region.language = Some("de".into());
    let due = vec![
        (list.clone(), held(&a)),
        (list.clone(), held(&b)),
        (list.clone(), held(&c2)),
    ];
    let before = lock(&c.notifications).len();
    todo::remind(c, &due);
    let sent: Vec<(String, String, String)> = lock(&c.notifications)
        .iter()
        .skip(before)
        .map(|n| {
            (
                n.person.clone(),
                n.body["title"].as_str().unwrap_or_default().to_owned(),
                n.body["message"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    // Bo and Cy for Hoover; Amy and Bo (who may change the list) for the
    // rest; each in their language, Bo's German.
    assert_eq!(
        sent,
        vec![
            (
                "u_amy".into(),
                "Due now on Chores".into(),
                "Bins out · Dust".into()
            ),
            (
                "u_bo".into(),
                "Jetzt fällig in „Chores“".into(),
                "Hoover · Bins out · Dust".into()
            ),
            ("u_cy".into(), "Due now on Chores".into(), "Hoover".into()),
        ]
    );
    // More than three are counted.
    let more: Vec<(String, Item)> = ["A", "B", "C", "D", "E"]
        .iter()
        .map(|x| {
            let mut it = held(&b);
            it.text = (*x).into();
            (list.clone(), it)
        })
        .collect();
    todo::remind(c, &more);
    let last = lock(&c.notifications).back().map(|n| n.body["message"].clone());
    assert_eq!(
        last,
        Some(json!("A · B · C · und 2 weitere")),
        "Bo's, the last, in German"
    );
    // A date is reminded of in the morning of its day, a time at its time.
    let tz = TimeZone::named("Europe/London").unwrap();
    assert_eq!(
        format_rfc3339(todo::remind_at(Due::parse("2026-11-12").unwrap(), &tz)),
        "2026-11-12T09:00:00.000Z"
    );
    let at = Due::parse("2026-11-12T17:30:00Z").unwrap();
    assert_eq!(todo::remind_at(at, &tz), at.moment(&tz));
}

#[test]
fn a_package_brings_who_an_item_is_for_under_new_ids() {
    let more = json!({ "note": "n", "todo": { "for": ["u_a", "u_b"], "shares": [{ "p": "u_a", "at": 1 }] } });
    let m = todo::moved(&more, |old| format!("{old}2"));
    assert_eq!(m["todo"]["for"], json!(["u_a2", "u_b2"]));
    assert_eq!(m["todo"]["shares"][0]["p"], "u_a2");
    assert_eq!(m["note"], "n");
}

#[tokio::test]
async fn the_reminder_comes_when_the_item_falls_due() {
    let (h, s, _, list) = household().await;
    let c = &h.core;
    let soon = format_rfc3339(now_ms() + 300);
    add(
        c,
        &s,
        &list,
        json!({ "text": "Pasta on", "due": soon, "for": ["u_bo"] }),
    )
    .await;
    let mut got = None;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        got = lock(&c.notifications)
            .iter()
            .find(|n| n.person == "u_bo")
            .map(|n| n.body["message"].clone());
        if got.is_some() {
            break;
        }
    }
    assert_eq!(got, Some(json!("Pasta on")));
    assert!(
        !lock(&c.notifications).iter().any(|n| n.person == "u_amy"),
        "it is Bo's"
    );
}

#[tokio::test]
async fn on_a_shopping_list_an_item_for_several_people_is_bought_once() {
    let (h, s, _, _) = household().await;
    let c = &h.core;
    let r = req(
        c,
        &s,
        "POST",
        "/lists",
        Some(json!({ "name": "Shopping", "kind": "shopping" })),
    )
    .await;
    let shop = id_of(&r);
    let it = id_of(&add(c, &s, &shop, json!({ "text": "Cake", "for": ["u_bo", "u_cy"] })).await);
    let r = patch(c, &s, &shop, &it, json!({ "done": true })).await;
    assert_eq!(r.json["done"], json!(true), "{}", r.json);
    assert!(r.json.get("shares").is_none(), "{}", r.json);
    assert_eq!(r.json["for"], json!(["u_bo", "u_cy"]));
    // Null leaves it for anyone.
    let r = patch(c, &s, &shop, &it, json!({ "for": null })).await;
    assert!(r.json.get("for").is_none(), "{}", r.json);
}
