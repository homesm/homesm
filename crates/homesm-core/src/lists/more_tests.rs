//! More options for lists (lists/more.rs): steps kept on disk and counted
//! in memory, tags, items kept out of sight until nearer their date, stars
//! and rewards, rotations, prices, photos as files, store orders, saved
//! views, templates, and what a home's package carries of them.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, civil_from_days, now_ms};
use homesm_base::tz::TimeZone;
use serde_json::{Value as Json, json};

use super::more::{self, Every, Rotate};
use super::*;
use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

fn day(d: i64) -> String {
    let (y, m, dd) = civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

fn today() -> i64 {
    TimeZone::named("Europe/London").unwrap().local_day(now_ms())
}

/// A home with Amy (an administrator) and Bo (who may control), and a list
/// of the kind given.
async fn household(kind: &str) -> (crate::api::tests::Home, String, String, String) {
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
    let s = session(&h.core, &amy);
    let bo = session(&h.core, "u_bo");
    let r = req(
        &h.core,
        &s,
        "POST",
        "/lists",
        Some(json!({ "name": "Ours", "kind": kind })),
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

async fn one(c: &Arc<Core>, s: &str, list: &str, item: &str) -> Json {
    let r = req(c, s, "GET", &format!("/lists/{list}/items/{item}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
}

async fn list(c: &Arc<Core>, s: &str, list: &str) -> Json {
    let r = req(c, s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
}

fn id_of(a: &Answer) -> String {
    a.json["id"].as_str().unwrap().to_owned()
}

/// What the item's row keeps in `more`.
async fn row_more(c: &Arc<Core>, item: &str) -> Json {
    let id = item.to_owned();
    let s: Option<String> =
        c.db.call(move |dbs| {
            dbs.home
                .query_row("SELECT more FROM list_item WHERE id = ?1", [id], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    s.map(|s| serde_json::from_str(&s).unwrap()).unwrap_or(Json::Null)
}

#[tokio::test]
async fn steps_are_counted_in_memory_and_kept_on_disk() {
    let (h, s, _, l) = household("todo").await;
    let c = &h.core;
    let it = id_of(
        &add(
            c,
            &s,
            &l,
            json!({ "text": "Paint the fence", "note": "Green paint" }),
        )
        .await,
    );
    let steps = json!([{ "text": "Buy paint", "done": true }, { "text": "Sand it" }, { "text": "Paint" }]);
    let r = patch(c, &s, &l, &it, json!({ "step_list": steps })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["steps"], json!({ "done": 1, "all": 3 }));
    // Only the counts are held; the texts are in the row.
    let held = lock(&c.lists).items[&l][0].more.extra.clone().unwrap();
    assert_eq!(held.steps.map(|s| (s.done, s.all)), Some((1, 3)));
    let o = one(c, &s, &l, &it).await;
    assert_eq!(
        o["step_list"],
        json!([{ "text": "Buy paint", "done": true }, { "text": "Sand it", "done": false }, { "text": "Paint", "done": false }])
    );
    // Other writes keep the steps and the note.
    patch(
        c,
        &s,
        &l,
        &it,
        json!({ "text": "Paint the garden fence", "important": true }),
    )
    .await;
    let o = one(c, &s, &l, &it).await;
    assert_eq!(o["step_list"].as_array().unwrap().len(), 3);
    assert_eq!(o["note"], json!("Green paint"));
    assert_eq!(o["steps"]["done"], json!(1));
    // A step in two lines is one; more than 20 are refused; null removes them.
    let many: Vec<Json> = (0..21).map(|i| json!({ "text": format!("Step {i}") })).collect();
    let r = patch(c, &s, &l, &it, json!({ "step_list": many })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = patch(c, &s, &l, &it, json!({ "step_list": [{ "text": "" }] })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = patch(c, &s, &l, &it, json!({ "step_list": null })).await;
    assert!(r.json.get("steps").is_none(), "{}", r.json);
    let m = row_more(c, &it).await;
    assert!(
        m.get("steps").is_none() && m["note"] == json!("Green paint"),
        "{m}"
    );
}

#[tokio::test]
async fn a_repeat_starts_its_steps_again_and_undo_puts_them_back() {
    let (h, s, _, l) = household("chores").await;
    let c = &h.core;
    let it = id_of(
        &add(
            c,
            &s,
            &l,
            json!({ "text": "Evening routine", "due": day(today()), "repeat": { "rule": "FREQ=DAILY" } }),
        )
        .await,
    );
    patch(
        c,
        &s,
        &l,
        &it,
        json!({ "step_list": [{ "text": "Teeth", "done": true }, { "text": "Pyjamas", "done": true }] }),
    )
    .await;
    let r = patch(c, &s, &l, &it, json!({ "done": true })).await;
    assert_eq!(r.json["done"], json!(false), "it repeats: {}", r.json);
    assert_eq!(r.json["steps"], json!({ "done": 0, "all": 2 }));
    let o = one(c, &s, &l, &it).await;
    assert!(
        o["step_list"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["done"] == json!(false)),
        "{o}"
    );
    // Undo: the steps are done again.
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/undo"),
        Some(json!({ "undo": undo })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let o = one(c, &s, &l, &it).await;
    assert_eq!(o["steps"], json!({ "done": 2, "all": 2 }));
    assert!(
        o["step_list"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["done"] == json!(true)),
        "{o}"
    );
    // Ticked off again later, and a step ticked after that counts.
    patch(c, &s, &l, &it, json!({ "done": true })).await;
    let r = patch(
        c,
        &s,
        &l,
        &it,
        json!({ "step_list": [{ "text": "Teeth", "done": true }, { "text": "Pyjamas" }] }),
    )
    .await;
    assert_eq!(r.json["steps"], json!({ "done": 1, "all": 2 }));
    assert_eq!(one(c, &s, &l, &it).await["step_list"][0]["done"], json!(true));
}

#[tokio::test]
async fn removed_items_bring_their_steps_back_with_undo() {
    let (h, s, _, l) = household("todo").await;
    let c = &h.core;
    let it = id_of(&add(c, &s, &l, json!({ "text": "Move house" })).await);
    patch(
        c,
        &s,
        &l,
        &it,
        json!({ "step_list": [{ "text": "Boxes" }, { "text": "Van", "done": true }] }),
    )
    .await;
    let r = req(c, &s, "DELETE", &format!("/lists/{l}/items/{it}"), None).await;
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/undo"),
        Some(json!({ "undo": undo })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let o = one(c, &s, &l, &it).await;
    assert_eq!(
        o["step_list"],
        json!([{ "text": "Boxes", "done": false }, { "text": "Van", "done": true }])
    );
}

#[tokio::test]
async fn tags_are_words_once_in_any_case() {
    let (h, s, _, l) = household("todo").await;
    let c = &h.core;
    let r = add(
        c,
        &s,
        &l,
        json!({ "text": "Prune the roses", "tags": ["#Garden", "garden", "tools"] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["tags"], json!(["Garden", "tools"]));
    let it = id_of(&r);
    for bad in [
        json!(["two words"]),
        json!([""]),
        json!((0..11).map(|i| format!("t{i}")).collect::<Vec<_>>()),
    ] {
        let r = patch(c, &s, &l, &it, json!({ "tags": bad })).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    }
    let r = patch(c, &s, &l, &it, json!({ "tags": null })).await;
    assert!(r.json.get("tags").is_none());
    // Nothing set leaves no document behind.
    assert!(lock(&c.lists).items[&l][0].more.extra.is_none());
}

#[tokio::test]
async fn an_item_shown_days_before_it_is_due_is_not_mine_before() {
    let (h, s, _, l) = household("todo").await;
    let c = &h.core;
    let it = id_of(
        &add(
            c,
            &s,
            &l,
            json!({ "text": "Renew the passport", "due": day(today() + 10), "for": ["u_amy"], "show_before": 3 }),
        )
        .await,
    );
    let mine = |j: &Json| {
        j["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["id"] == json!(it))
    };
    let r = req(c, &s, "GET", "/lists/today", None).await;
    assert!(!mine(&r.json), "{}", r.json);
    patch(c, &s, &l, &it, json!({ "show_before": 10 })).await;
    let r = req(c, &s, "GET", "/lists/today", None).await;
    assert!(mine(&r.json), "{}", r.json);
    assert_eq!(
        patch(c, &s, &l, &it, json!({ "show_before": 0 })).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        patch(c, &s, &l, &it, json!({ "show_before": 367 })).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Shown from the day so many days before its date begins.
    let tz = TimeZone::named("Europe/London").unwrap();
    let mut x = lock(&c.lists).items[&l][0].clone();
    x.due = Some(Due::Date(today() + 3));
    x.more.extra.as_mut().unwrap().show_before = Some(3);
    let tomorrow = tz.at_day_time(today() + 1, 0);
    assert!(more::shown(&x, tomorrow, &tz));
    x.more.extra.as_mut().unwrap().show_before = Some(2);
    assert!(!more::shown(&x, tomorrow, &tz));
}

#[tokio::test]
async fn stars_go_to_who_did_it_and_back() {
    let (h, s, bo, l) = household("chores").await;
    let c = &h.core;
    let it = id_of(&add(c, &s, &l, json!({ "text": "Feed the cat", "stars": 3 })).await);
    let stars = |j: &Json| j["stars"].clone();
    // Bo ticks it off: his three stars; the undo takes them back.
    let r = patch(c, &bo, &l, &it, json!({ "done": true })).await;
    assert_eq!(stars(&list(c, &s, &l).await), json!({ "u_bo": 3 }));
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    req(
        c,
        &bo,
        "POST",
        &format!("/lists/{l}/undo"),
        Some(json!({ "undo": undo })),
    )
    .await;
    assert_eq!(stars(&list(c, &s, &l).await), Json::Null);
    // Ticked for him on a wall panel's "Who did it?", and put back to do.
    patch(c, &s, &l, &it, json!({ "done": true, "who": "u_bo" })).await;
    assert_eq!(stars(&list(c, &s, &l).await), json!({ "u_bo": 3 }));
    patch(c, &s, &l, &it, json!({ "done": false })).await;
    assert_eq!(stars(&list(c, &s, &l).await), Json::Null);
    // Kept in list.more.
    patch(c, &bo, &l, &it, json!({ "done": true })).await;
    let l2 = l.clone();
    let kept: String =
        c.db.call(move |dbs| {
            dbs.home
                .query_row("SELECT more FROM list WHERE device = ?1", [l2], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Json>(&kept).unwrap()["stars"],
        json!({ "u_bo": 3 })
    );
    for bad in [json!(0), json!(11), json!("3")] {
        assert_eq!(
            patch(c, &s, &l, &it, json!({ "stars": bad })).await.status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
}

async fn claim(c: &Arc<Core>, who: &str, l: &str, rw: &str) -> Answer {
    req(
        c,
        who,
        "POST",
        &format!("/lists/{l}/rewards/{rw}/claim"),
        Some(json!({})),
    )
    .await
}

#[tokio::test]
async fn rewards_are_asked_for_and_given_by_someone_who_may_configure() {
    let (h, s, bo, l) = household("chores").await;
    let c = &h.core;
    let rewards = json!({ "rewards": [{ "name": "Ice cream", "stars": 3, "icon": "🍦" }, { "name": "Film night", "stars": 10 }] });
    let r = req(
        c,
        &bo,
        "PUT",
        &format!("/lists/{l}/rewards"),
        Some(rewards.clone()),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "Bo may only control");
    let r = req(c, &s, "PUT", &format!("/lists/{l}/rewards"), Some(rewards)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ice = r.json["rewards"][0]["id"].as_str().unwrap().to_owned();
    let film = r.json["rewards"][1]["id"].as_str().unwrap().to_owned();
    // Too few stars, then enough.
    assert_eq!(claim(c, &bo, &l, &ice).await.status, StatusCode::CONFLICT);
    let it = id_of(
        &add(
            c,
            &s,
            &l,
            json!({ "text": "Tidy up", "stars": 3, "repeat": { "rule": "FREQ=DAILY" }, "due": day(today()) }),
        )
        .await,
    );
    patch(c, &bo, &l, &it, json!({ "done": true })).await;
    let r = claim(c, &bo, &l, &ice).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["claims"][0]["person"], json!("u_bo"));
    // Waiting: not twice, and its stars are spoken for.
    let r = claim(c, &bo, &l, &ice).await;
    assert_eq!(
        (r.status, r.json["error"]["code"].clone()),
        (StatusCode::CONFLICT, json!("claim_waiting"))
    );
    assert_eq!(
        claim(c, &bo, &l, &film).await.json["error"]["code"],
        json!("too_few_stars")
    );
    let cl = list(c, &s, &l).await["claims"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Bo cannot give it himself; Amy does, and his stars are spent.
    let r = req(
        c,
        &bo,
        "POST",
        &format!("/lists/{l}/claims/{cl}"),
        Some(json!({ "approve": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/claims/{cl}"),
        Some(json!({ "approve": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        r.json.get("claims").is_none() && r.json.get("stars").is_none(),
        "{}",
        r.json
    );
    // He may take back one of his own.
    patch(c, &bo, &l, &it, json!({ "done": true })).await;
    claim(c, &bo, &l, &ice).await;
    let cl = list(c, &s, &l).await["claims"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = req(
        c,
        &bo,
        "POST",
        &format!("/lists/{l}/claims/{cl}"),
        Some(json!({ "approve": false })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["stars"], json!({ "u_bo": 3 }));
    // A reward removed takes its claims with it.
    claim(c, &bo, &l, &ice).await;
    let r = req(
        c,
        &s,
        "PUT",
        &format!("/lists/{l}/rewards"),
        Some(json!({ "rewards": [] })),
    )
    .await;
    assert!(
        r.json.get("claims").is_none() && r.json.get("rewards").is_none(),
        "{}",
        r.json
    );
    // Names once; stars within their range.
    let r = req(
        c,
        &s,
        "PUT",
        &format!("/lists/{l}/rewards"),
        Some(json!({ "rewards": [{ "name": "A", "stars": 1 }, { "name": "a", "stars": 2 }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = req(
        c,
        &s,
        "PUT",
        &format!("/lists/{l}/rewards"),
        Some(json!({ "rewards": [{ "name": "A", "stars": 1000 }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn turns_pass_each_time_it_is_done() {
    let (h, s, bo, l) = household("chores").await;
    let c = &h.core;
    let it = id_of(
        &add(
            c,
            &s,
            &l,
            json!({ "text": "Take the bins out", "due": day(today()), "repeat": { "rule": "FREQ=WEEKLY" } }),
        )
        .await,
    );
    let r = patch(
        c,
        &s,
        &l,
        &it,
        json!({ "rotate": { "people": ["u_amy", "u_bo"], "every": "done" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["for"], json!(["u_amy"]));
    assert_eq!(
        r.json["rotate"],
        json!({ "people": ["u_amy", "u_bo"], "every": "done" })
    );
    let r = patch(c, &s, &l, &it, json!({ "done": true })).await;
    assert_eq!(r.json["for"], json!(["u_bo"]), "{}", r.json);
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/undo"),
        Some(json!({ "undo": undo })),
    )
    .await;
    assert_eq!(one(c, &s, &l, &it).await["for"], json!(["u_amy"]));
    let r = patch(c, &bo, &l, &it, json!({ "done": true })).await;
    assert_eq!(r.json["for"], json!(["u_bo"]));
    let r = patch(c, &bo, &l, &it, json!({ "done": true })).await;
    assert_eq!(r.json["for"], json!(["u_amy"]));
    // People of the home, two at least, each once.
    for bad in [
        json!({ "people": ["u_amy"], "every": "week" }),
        json!({ "people": ["u_amy", "u_x"], "every": "week" }),
        json!({ "people": ["u_amy", "u_amy"], "every": "week" }),
        json!({ "people": ["u_amy", "u_bo"], "every": "year" }),
    ] {
        assert_eq!(
            patch(c, &s, &l, &it, json!({ "rotate": bad })).await.status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    // Removed, it stays for whom it was.
    let r = patch(c, &s, &l, &it, json!({ "rotate": null })).await;
    assert!(r.json.get("rotate").is_none());
    assert_eq!(r.json["for"], json!(["u_amy"]));
}

#[tokio::test]
async fn turns_by_the_calendar_pass_at_the_homes_midnight() {
    let r = Rotate {
        people: vec!["u_a".into(), "u_b".into(), "u_c".into()].into_boxed_slice(),
        every: Every::Week,
        // A Monday: 2026-11-09.
        from: days_from_civil(2026, 11, 9),
        turn: 0,
    };
    let d = |m, dd| days_from_civil(2026, m, dd);
    assert_eq!(more::turn_on(&r, d(11, 15)), Some("u_a"), "Sunday, the same week");
    assert_eq!(more::turn_on(&r, d(11, 16)), Some("u_b"));
    assert_eq!(more::turn_on(&r, d(11, 30)), Some("u_a"));
    assert_eq!(more::turn_on(&r, d(11, 8)), Some("u_c"), "the week before");
    let m = Rotate {
        every: Every::Month,
        ..r.clone()
    };
    assert_eq!(more::turn_on(&m, d(11, 30)), Some("u_a"));
    assert_eq!(more::turn_on(&m, d(12, 1)), Some("u_b"));
    let dd = Rotate {
        every: Every::Day,
        ..r
    };
    assert_eq!(more::turn_on(&dd, d(11, 11)), Some("u_c"));
    // The timer gives the item to the person whose turn it is now.
    let (h, s, _, l) = household("chores").await;
    let c = &h.core;
    let it = id_of(&add(c, &s, &l, json!({ "text": "Hoover" })).await);
    let r = patch(
        c,
        &s,
        &l,
        &it,
        json!({ "rotate": { "people": ["u_amy", "u_bo"], "every": "week" } }),
    )
    .await;
    assert_eq!(r.json["for"], json!(["u_amy"]));
    if let Some(x) = lock(&c.lists).items.get_mut(&l).unwrap()[0].more.extra.as_mut() {
        x.rotate.as_mut().unwrap().from -= 7;
    }
    let next = more::tend(c, now_ms()).await;
    assert!(next.is_some_and(|n| n > now_ms() && n <= now_ms() + DAY + 3_600_000));
    assert_eq!(one(c, &s, &l, &it).await["for"], json!(["u_bo"]));
}

#[tokio::test]
async fn prices_are_kept_to_a_thousandth() {
    let (h, s, _, l) = household("shopping").await;
    let c = &h.core;
    let r = add(c, &s, &l, json!({ "text": "Coffee", "price": 4.4999 })).await;
    assert_eq!(r.json["price"], json!(4.5), "{}", r.json);
    let it = id_of(&r);
    for bad in [json!(-1), json!(1_000_001), json!("4,50")] {
        assert_eq!(
            patch(c, &s, &l, &it, json!({ "price": bad })).await.status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let r = patch(c, &s, &l, &it, json!({ "price": 0 })).await;
    assert_eq!(r.json["price"], json!(0.0));
    let r = patch(c, &s, &l, &it, json!({ "price": null })).await;
    assert!(r.json.get("price").is_none());
}

/// A WebP's first bytes and a little more: the core reads only its kind.
fn webp() -> Vec<u8> {
    let mut b = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();
    b.extend_from_slice(&[7u8; 24]);
    b
}

async fn put_photo(c: &Arc<Core>, s: &str, list: &str, item: &str, body: Vec<u8>) -> (StatusCode, Json) {
    let app = axum::Router::new()
        .nest("/api/v1", crate::api::routes())
        .with_state(c.clone());
    let req = axum::http::Request::builder()
        .method("PUT")
        .uri(format!("/api/v1/lists/{list}/items/{item}/photo"))
        .header("x-requested-with", "test")
        .header("cookie", format!("{}={s}", crate::api::COOKIE))
        .header("content-type", "image/webp")
        .body(axum::body::Body::from(body))
        .unwrap();
    let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let status = r.status();
    let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Json::Null))
}

#[tokio::test]
async fn photos_are_files_served_for_keeping_and_capped() {
    let (h, s, _, l) = household("shopping").await;
    let c = &h.core;
    let it = id_of(&add(c, &s, &l, json!({ "text": "Oat milk" })).await);
    assert_eq!(
        put_photo(c, &s, &l, &it, b"hello".to_vec()).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut big = webp();
    big.resize(crate::pictures::MAX_BYTES + 1, 0);
    assert_eq!(
        put_photo(c, &s, &l, &it, big).await.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let (status, j) = put_photo(c, &s, &l, &it, webp()).await;
    assert_eq!(status, StatusCode::OK, "{j}");
    assert!(j["photo"].is_string(), "{j}");
    // A file of the data folder, not in home.db.
    let file = h.dir.join(more::PHOTOS).join(&it);
    assert_eq!(std::fs::read(&file).unwrap(), webp());
    assert!(row_more(c, &it).await["extra"]["photo"].is_i64());
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/lists/{l}/items/{it}/photo"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    // Removed: the file stays while the undo may bring it back, then goes.
    let r = req(c, &s, "DELETE", &format!("/lists/{l}/items/{it}"), None).await;
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    more::tend(c, now_ms()).await;
    assert!(file.exists());
    req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/undo"),
        Some(json!({ "undo": undo })),
    )
    .await;
    more::tend(c, now_ms() + UNDO_FOR + 2_000).await;
    assert!(file.exists(), "the undo brought the item back");
    req(c, &s, "DELETE", &format!("/lists/{l}/items/{it}"), None).await;
    more::tend(c, now_ms() + UNDO_FOR + 2_000).await;
    assert!(!file.exists());
    // Removed on its own.
    let it = id_of(&add(c, &s, &l, json!({ "text": "Bread" })).await);
    put_photo(c, &s, &l, &it, webp()).await;
    let r = req(c, &s, "DELETE", &format!("/lists/{l}/items/{it}/photo"), None).await;
    assert!(r.json.get("photo").is_none(), "{}", r.json);
    assert!(!h.dir.join(more::PHOTOS).join(&it).exists());
    // At most 200 in a home.
    {
        let mut ls = lock(&c.lists);
        let items = ls.items.get_mut(&l).unwrap();
        for i in 0..more::MAX_PHOTOS {
            let mut x = items[0].clone();
            x.id = format!("i_photo{i}");
            x.position += 10 + i as i64;
            x.more.extra = Some(Box::new(more::Extra {
                photo: Some(1),
                ..more::Extra::default()
            }));
            items.push(x);
        }
    }
    let (status, j) = put_photo(c, &s, &l, &it, webp()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{j}");
}

#[tokio::test]
async fn photos_no_item_has_are_removed_when_the_core_starts() {
    let (h, _, _, _) = household("shopping").await;
    let dir = h.dir.join(more::PHOTOS);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("i_nobody"), webp()).unwrap();
    more::start(&h.core).await;
    assert!(!dir.join("i_nobody").exists());
}

#[tokio::test]
async fn stores_order_the_sections_and_a_trip_chooses_one() {
    let (h, s, _, l) = household("shopping").await;
    let c = &h.core;
    let body =
        json!({ "stores": [{ "name": "Market", "order": ["produce", "dairy"] }, { "name": "Corner shop" }] });
    let r = req(c, &s, "PUT", &format!("/lists/{l}/stores"), Some(body)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["stores"][0]["order"], json!(["produce", "dairy"]));
    let market = r.json["stores"][0]["id"].as_str().unwrap().to_owned();
    assert!(r.json["sections"].is_array());
    for (bad, status) in [
        (
            json!({ "stores": [{ "name": "A", "order": ["nowhere"] }] }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "stores": [{ "name": "A", "order": ["dairy", "dairy"] }] }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "stores": [{ "name": "A" }, { "name": " a " }] }),
            StatusCode::CONFLICT,
        ),
    ] {
        assert_eq!(
            req(c, &s, "PUT", &format!("/lists/{l}/stores"), Some(bad))
                .await
                .status,
            status
        );
    }
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/trip"),
        Some(json!({ "store": "st_nowhere" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/trip"),
        Some(json!({ "store": market })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["trip"]["store"], json!(market));
    assert_eq!(list(c, &s, &l).await["stores"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn saved_views_are_checked() {
    let (h, s, _, l) = household("todo").await;
    let c = &h.core;
    let body = json!({ "views": [{ "name": "Garden this week", "for": "me", "tags": ["#garden"], "due": "week" }, { "name": "Bo's", "for": "u_bo" }] });
    let r = req(c, &s, "PUT", &format!("/lists/{l}/views"), Some(body)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["views"][0]["tags"], json!(["garden"]));
    assert!(r.json["views"][1]["id"].as_str().unwrap().starts_with("vw_"));
    for bad in [
        json!({ "views": [{ "name": "X", "for": "u_nobody" }] }),
        json!({ "views": [{ "name": "X", "due": "soon" }] }),
        json!({ "views": [{ "name": "" }] }),
        json!({ "views": (0..11).map(|i| json!({ "name": format!("V{i}") })).collect::<Vec<_>>() }),
    ] {
        assert_eq!(
            req(c, &s, "PUT", &format!("/lists/{l}/views"), Some(bad))
                .await
                .status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let r = req(
        c,
        &s,
        "PUT",
        &format!("/lists/{l}/views"),
        Some(json!({ "views": [] })),
    )
    .await;
    assert!(r.json.get("views").is_none());
}

#[tokio::test]
async fn templates_are_kept_on_disk_and_fill_a_list() {
    let (h, s, bo, l) = household("todo").await;
    let c = &h.core;
    let body = json!({ "name": "Packing", "items": [{ "text": "Passport", "tags": ["papers"], "important": true }, { "text": "Charger" }, { "text": "Sun cream", "quantity": "1 bottle" }] });
    let r = req(c, &s, "POST", &format!("/lists/{l}/templates"), Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let tp = r.json["id"].as_str().unwrap().to_owned();
    // Kept in list.more, not in memory.
    let l2 = l.clone();
    let n: i64 =
        c.db.call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT json_array_length(more, '$.templates') FROM list WHERE device = ?1",
                    [l2],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert!(list(c, &s, &l).await.get("templates").is_none());
    let r = req(c, &bo, "GET", "/lists/templates", None).await;
    assert_eq!(
        r.json,
        json!([{ "list": l, "id": tp, "name": "Packing", "items": 3 }])
    );
    // A new list starts from it; an item there already stays as it is.
    let trip = req(
        c,
        &s,
        "POST",
        "/lists",
        Some(json!({ "name": "Holiday", "kind": "todo" })),
    )
    .await;
    let trip = id_of(&trip);
    add(c, &s, &trip, json!({ "text": "charger" })).await;
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{trip}/fill"),
        Some(json!({ "list": l, "template": tp })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["items"].as_array().unwrap().len(), 3);
    let items = list(c, &s, &trip).await["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 3);
    let passport = items
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["text"] == json!("Passport"))
        .unwrap();
    assert_eq!(
        (passport["tags"].clone(), passport["important"].clone()),
        (json!(["papers"]), json!(true))
    );
    // Items given whole, as the UI's own templates are.
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{trip}/fill"),
        Some(json!({ "items": [{ "text": "Hat" }] })),
    )
    .await;
    assert_eq!(r.json["items"][0]["text"], json!("Hat"));
    // Renamed, read, removed; names once; at most 10.
    let r = req(
        c,
        &s,
        "PUT",
        &format!("/lists/{l}/templates/{tp}"),
        Some(json!({ "name": "Packing for the sea", "items": [{ "text": "Towel" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "GET", &format!("/lists/{l}/templates/{tp}"), None).await;
    assert_eq!(r.json["items"], json!([{ "text": "Towel" }]));
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/templates"),
        Some(json!({ "name": "packing FOR the sea", "items": [] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    for i in 0..9 {
        let r = req(
            c,
            &s,
            "POST",
            &format!("/lists/{l}/templates"),
            Some(json!({ "name": format!("T{i}"), "items": [] })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED);
    }
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/templates"),
        Some(json!({ "name": "One too many", "items": [] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    let r = req(c, &s, "DELETE", &format!("/lists/{l}/templates/{tp}"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = req(c, &s, "GET", &format!("/lists/{l}/templates/{tp}"), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{l}/templates"),
        Some(json!({ "name": "Bad", "items": [{ "text": "x", "stars": 11 }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[test]
fn a_package_leaves_photos_and_claims_behind_and_moves_people() {
    let item = json!({ "extra": { "photo": 5, "tags": ["a"], "rotate": { "people": ["u_a", "u_b"], "every": "week", "from": 1 } } });
    assert_eq!(more::packed(item.clone())["extra"].get("photo"), None);
    assert_eq!(more::packed(json!({ "extra": { "photo": 5 } })), json!({}));
    let moved = more::moved_item(&item, |old| format!("{old}_new"));
    assert_eq!(moved["extra"]["rotate"]["people"], json!(["u_a_new", "u_b_new"]));
    let mut list =
        json!({ "claims": [{}], "stars": { "u_a": 3 }, "views": [{ "for": "me" }, { "for": "u_b" }] });
    more::packed_list(list.as_object_mut().unwrap());
    assert!(list.get("claims").is_none());
    let moved = more::moved_list(&list, |old| format!("{old}_new"));
    assert_eq!(moved["stars"], json!({ "u_a_new": 3 }));
    assert_eq!(moved["views"], json!([{ "for": "me" }, { "for": "u_b_new" }]));
}

// ------------------------------------------------------------------ stars and claims by reader

/// A home for stars read by each person: Amy (an administrator), Pat (a
/// parent who may configure), Mia and Leo (children who may control, in
/// Young ones, named to the kitchen's panel by their calendar), Sam (who may
/// only see) and Kitchen (the kitchen's wall panel's own person, who may
/// control), each with a session; and a list of chores with three jobs that
/// give stars (3, 2 and 1), Mia's 3 and Leo's 2 earned.
struct Kids {
    h: crate::api::tests::Home,
    amy: String,
    pat: String,
    mia: String,
    leo: String,
    sam: String,
    kitchen: String,
    list: String,
    /// The job of one star, not done yet.
    water: String,
}

async fn kids() -> Kids {
    let h = home().await;
    let c = &h.core;
    let at = |home: Right| Rights {
        home,
        ..Rights::default()
    };
    let amy = person(c, "amy", Rights::administrator()).await;
    for (who, r) in [
        ("pat", Right::Configure),
        ("mia", Right::Control),
        ("leo", Right::Control),
        ("sam", Right::See),
        ("kitchen", Right::Control),
    ] {
        person(c, who, at(r)).await;
    }
    let amy = session(c, &amy);
    let [pat, mia, leo, sam, kitchen] =
        ["u_pat", "u_mia", "u_leo", "u_sam", "u_kitchen"].map(|p| session(c, p));
    let r = req(
        c,
        &amy,
        "POST",
        "/panels",
        Some(json!({ "name": "Kitchen", "person": "u_kitchen" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // The children are children of the home, whom their calendar names to
    // the kitchen's panel.
    crate::groups::settle(c).await.unwrap();
    for who in ["u_mia", "u_leo"] {
        let r = req(
            c,
            &amy,
            "PATCH",
            &format!("/people/{who}"),
            Some(json!({ "groups": ["g_young_ones"] })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let r = req(
        c,
        &amy,
        "POST",
        "/calendars",
        Some(json!({ "name": "Kids", "owner": "u_amy", "people": ["u_mia", "u_leo"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(
        c,
        &amy,
        "POST",
        "/lists",
        Some(json!({ "name": "Chores", "kind": "chores" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let list = id_of(&r);
    let feed = id_of(&add(c, &amy, &list, json!({ "text": "Feed the cat", "stars": 3 })).await);
    let tidy = id_of(&add(c, &amy, &list, json!({ "text": "Tidy up", "stars": 2 })).await);
    let water = id_of(&add(c, &amy, &list, json!({ "text": "Water the plants", "stars": 1 })).await);
    patch(c, &mia, &list, &feed, json!({ "done": true })).await;
    patch(c, &leo, &list, &tidy, json!({ "done": true })).await;
    assert_eq!(
        list_stars(c, &amy, &list).await,
        json!({ "u_mia": 3, "u_leo": 2 })
    );
    Kids {
        h,
        amy,
        pat,
        mia,
        leo,
        sam,
        kitchen,
        list,
        water,
    }
}

async fn list_stars(c: &Arc<Core>, s: &str, l: &str) -> Json {
    list(c, s, l).await.get("stars").cloned().unwrap_or(Json::Null)
}

async fn list_claims(c: &Arc<Core>, s: &str, l: &str) -> Vec<String> {
    list(c, s, l).await["claims"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["person"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn each_reader_gets_their_own_stars_and_one_who_may_configure_every_ones() {
    let k = kids().await;
    let (c, l) = (&k.h.core, &k.list);
    // A child reads their own count, never a sibling's.
    assert_eq!(list_stars(c, &k.mia, l).await, json!({ "u_mia": 3 }));
    assert_eq!(list_stars(c, &k.leo, l).await, json!({ "u_leo": 2 }));
    // A parent who may configure the list, and an administrator, read both.
    for s in [&k.pat, &k.amy] {
        assert_eq!(list_stars(c, s, l).await, json!({ "u_mia": 3, "u_leo": 2 }));
    }
    // Someone who may only see, or control, and has none reads none.
    for s in [&k.sam, &k.kitchen] {
        let v = list(c, s, l).await;
        assert!(v.get("stars").is_none(), "{v}");
    }
    // Every answer that carries the list's parts says the same: an undo's
    // (Leo's tick of the job of one star, undone) and a change of its
    // views (the list without its items, as the topic sends it).
    let r = patch(c, &k.leo, l, &k.water, json!({ "done": true })).await;
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &k.leo,
        "POST",
        &format!("/lists/{l}/undo"),
        Some(json!({ "undo": undo })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["stars"], json!({ "u_leo": 2 }), "{}", r.json);
    let views = json!({ "views": [{ "name": "Mine", "for": "me" }] });
    let r = req(
        c,
        &k.mia,
        "PUT",
        &format!("/lists/{l}/views"),
        Some(views.clone()),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["stars"], json!({ "u_mia": 3 }), "{}", r.json);
    let r = req(c, &k.pat, "PUT", &format!("/lists/{l}/views"), Some(views)).await;
    assert_eq!(r.json["stars"], json!({ "u_mia": 3, "u_leo": 2 }), "{}", r.json);
}

#[tokio::test]
async fn a_claim_is_read_by_the_one_who_asked_and_by_one_who_may_configure() {
    let k = kids().await;
    let (c, l) = (&k.h.core, &k.list);
    let r = req(
        c,
        &k.pat,
        "PUT",
        &format!("/lists/{l}/rewards"),
        Some(json!({ "rewards": [{ "name": "Ice cream", "stars": 2 }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ice = r.json["rewards"][0]["id"].as_str().unwrap().to_owned();
    let r = claim(c, &k.mia, l, &ice).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["claims"].as_array().map(Vec::len), Some(1), "{}", r.json);
    // Her brother does not read that she asked; a parent does.
    let v = list(c, &k.leo, l).await;
    assert!(v.get("claims").is_none(), "{v}");
    assert_eq!(list_claims(c, &k.pat, l).await, ["u_mia"]);
    let r = claim(c, &k.leo, l, &ice).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["claims"][0]["person"], json!("u_leo"), "{}", r.json);
    assert_eq!(r.json["claims"].as_array().map(Vec::len), Some(1), "{}", r.json);
    assert_eq!(list_claims(c, &k.mia, l).await, ["u_mia"]);
    assert_eq!(list_claims(c, &k.leo, l).await, ["u_leo"]);
    for s in [&k.pat, &k.amy] {
        assert_eq!(list_claims(c, s, l).await, ["u_mia", "u_leo"]);
    }
    for s in [&k.sam, &k.kitchen] {
        assert!(list_claims(c, s, l).await.is_empty());
    }
}

/// Runs a test's body on a thread of its own with a runtime of its own, and
/// fails the test when the body has not ended within `secs`: a lock of the
/// core taken twice hangs that thread, never the test run.
fn within<F, Fut>(secs: u64, body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    let (tx, rx) = std::sync::mpsc::channel();
    let run = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(body());
        let _ = tx.send(());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(secs)) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            if let Err(e) = run.join() {
                std::panic::resume_unwind(e);
            }
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("the test did not end within {secs} s: a lock taken twice?")
        }
    }
}

#[test]
fn too_few_stars_says_no_count_for_someone_else_to_one_who_may_not_configure() {
    // Asking with `who` once took the model's lock twice, which hung the
    // core: within a minute, or the test fails.
    within(60, || async {
        let k = kids().await;
        let (c, l) = (&k.h.core, &k.list);
        let r = req(
            c,
            &k.pat,
            "PUT",
            &format!("/lists/{l}/rewards"),
            Some(json!({ "rewards": [{ "name": "Film night", "stars": 10 }] })),
        )
        .await;
        let film = r.json["rewards"][0]["id"].as_str().unwrap().to_owned();
        let path = format!("/lists/{l}/rewards/{film}/claim");
        let ask = async |s: &str, who: Option<&str>| {
            let body = who.map_or(json!({}), |w| json!({ "who": w }));
            req(c, s, "POST", &path, Some(body)).await
        };
        // Leo's face tried on the wall panel: no numbers.
        let r = ask(&k.kitchen, Some("u_leo")).await;
        assert_eq!(r.code(), "too_few_stars", "{}", r.json);
        let msg = r.json["error"]["message"].as_str().unwrap_or_default();
        assert_eq!(msg, "not enough stars yet");
        assert!(!msg.chars().any(|x| x.is_ascii_digit()), "{msg}");
        // His sister names him from her own phone: refused before anything
        // is said of his stars.
        let r = ask(&k.mia, Some("u_leo")).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
        // His own, and a parent's for him: as before, with the numbers.
        for (s, who) in [(&k.leo, None), (&k.leo, Some("u_leo")), (&k.pat, Some("u_leo"))] {
            let r = ask(s, who).await;
            assert_eq!(r.code(), "too_few_stars", "{}", r.json);
            assert_eq!(
                r.json["error"]["message"],
                json!("10 stars are needed, 2 are there")
            );
        }
    });
}

#[tokio::test]
async fn another_is_named_only_on_the_wall_panel_or_by_one_who_may_configure() {
    let k = kids().await;
    let (c, l) = (&k.h.core, &k.list);
    let r = req(
        c,
        &k.pat,
        "PUT",
        &format!("/lists/{l}/rewards"),
        Some(json!({ "rewards": [{ "name": "Ice cream", "stars": 2 }] })),
    )
    .await;
    let ice = r.json["rewards"][0]["id"].as_str().unwrap().to_owned();
    let path = format!("/lists/{l}/rewards/{ice}/claim");
    // Leo asks in his sister's name from his own phone: refused, and nothing
    // is asked for.
    let r = req(c, &k.leo, "POST", &path, Some(json!({ "who": "u_mia" }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    assert!(list_claims(c, &k.pat, l).await.is_empty());
    // Mia picked on the kitchen's wall panel: asked for her. The panel's own
    // answer shows no request and no stars; hers and a parent's show it.
    let r = req(c, &k.kitchen, "POST", &path, Some(json!({ "who": "u_mia" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.get("claims").is_none(), "{}", r.json);
    assert!(r.json.get("stars").is_none(), "{}", r.json);
    assert!(list_claims(c, &k.kitchen, l).await.is_empty());
    assert_eq!(list_claims(c, &k.mia, l).await, ["u_mia"]);
    assert_eq!(list_claims(c, &k.pat, l).await, ["u_mia"]);
    assert!(list_claims(c, &k.leo, l).await.is_empty());
    // One who may configure the list names Leo.
    let r = req(c, &k.pat, "POST", &path, Some(json!({ "who": "u_leo" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(list_claims(c, &k.leo, l).await, ["u_leo"]);
}

/// On a wall panel only a child of the home whom the panel's person sees is
/// named on a claim: never a parent, another adult or a child the
/// panel does not see; one who may configure the list names anyone of the
/// home.
#[tokio::test]
async fn on_a_wall_panel_only_a_child_it_sees_is_named_on_a_claim() {
    let k = kids().await;
    let (c, l) = (&k.h.core, &k.list);
    // Pat has stars enough of his own, so that only the naming is refused.
    let r = add(c, &k.amy, l, json!({ "text": "Mow the lawn", "stars": 5 })).await;
    let mow = id_of(&r);
    patch(c, &k.pat, l, &mow, json!({ "done": true })).await;
    let r = req(
        c,
        &k.pat,
        "PUT",
        &format!("/lists/{l}/rewards"),
        Some(json!({ "rewards": [{ "name": "Ice cream", "stars": 2 }] })),
    )
    .await;
    let ice = r.json["rewards"][0]["id"].as_str().unwrap().to_owned();
    let path = format!("/lists/{l}/rewards/{ice}/claim");
    // Zoe is a child of the home whom no calendar names to the panel.
    person(
        c,
        "zoe",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let r = req(
        c,
        &k.amy,
        "PATCH",
        "/people/u_zoe",
        Some(json!({ "groups": ["g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    for who in ["u_pat", "u_sam", "u_zoe", "u_nobody"] {
        let r = req(c, &k.kitchen, "POST", &path, Some(json!({ "who": who }))).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{who}: {}", r.json);
    }
    assert!(list_claims(c, &k.amy, l).await.is_empty(), "nothing asked for");
    // A child it sees, as before.
    let r = req(c, &k.kitchen, "POST", &path, Some(json!({ "who": "u_mia" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // One who may configure the list names a parent.
    let r = req(c, &k.amy, "POST", &path, Some(json!({ "who": "u_pat" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(list_claims(c, &k.amy, l).await, ["u_mia", "u_pat"]);
}

#[tokio::test]
async fn one_who_may_only_see_the_list_reads_their_own_stars() {
    let k = kids().await;
    let (c, l) = (&k.h.core, &k.list);
    // A job for Sam and Mia, Sam's share ticked by a parent: Sam's stars.
    let r = add(
        c,
        &k.pat,
        l,
        json!({ "text": "Sweep", "stars": 2, "for": ["u_sam", "u_mia"] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let sweep = id_of(&r);
    let r = patch(c, &k.pat, l, &sweep, json!({ "done": true, "who": "u_sam" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(list_stars(c, &k.sam, l).await, json!({ "u_sam": 2 }));
    assert_eq!(
        list_stars(c, &k.pat, l).await,
        json!({ "u_mia": 3, "u_leo": 2, "u_sam": 2 })
    );
}

/// The next frame of a connection's topic that is the list without its
/// items (a change of its parts), past the items that changed.
async fn next_head(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Json {
    for _ in 0..20 {
        let v = crate::api::tests::next_json(ws).await;
        if v["type"] == "changed" && v["data"].is_object() {
            return v["data"].clone();
        }
    }
    panic!("no change of the list's parts came");
}

#[tokio::test]
async fn the_topic_sends_each_connection_its_own_stars_from_first_frame_to_change() {
    use futures_util::SinkExt;
    let k = kids().await;
    let (c, l) = (&k.h.core, &k.list);
    let r = req(
        c,
        &k.pat,
        "PUT",
        &format!("/lists/{l}/rewards"),
        Some(json!({ "rewards": [{ "name": "Ice cream", "stars": 2 }] })),
    )
    .await;
    let ice = r.json["rewards"][0]["id"].as_str().unwrap().to_owned();
    let readers = [
        (&k.mia, json!({ "u_mia": 3 }), json!({ "u_mia": 4 })),
        (&k.leo, json!({ "u_leo": 2 }), json!({ "u_leo": 2 })),
        (
            &k.pat,
            json!({ "u_mia": 3, "u_leo": 2 }),
            json!({ "u_mia": 4, "u_leo": 2 }),
        ),
        (&k.sam, Json::Null, Json::Null),
    ];
    let mut pages = Vec::new();
    for (s, first, _) in &readers {
        let mut ws = crate::api::tests::events(c, s).await;
        ws.send(tokio_tungstenite::tungstenite::Message::Text(
            json!({ "op": "sub", "topics": [format!("list:{l}")] })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let v = crate::api::tests::next_json(&mut ws).await;
        assert_eq!(v["type"], "state", "{v}");
        assert_eq!(
            v["data"].get("stars").cloned().unwrap_or(Json::Null),
            *first,
            "{v}"
        );
        pages.push(ws);
    }
    // One change, a star Mia earns: one frame for all, each its own.
    patch(c, &k.mia, l, &k.water, json!({ "done": true })).await;
    for (ws, (_, _, then)) in pages.iter_mut().zip(&readers) {
        let v = next_head(ws).await;
        assert_eq!(v.get("stars").cloned().unwrap_or(Json::Null), *then, "{v}");
    }
    // Mia asks for a reward: her request reaches her and the parent, never
    // her brother or Sam, in the same one frame for all.
    assert_eq!(claim(c, &k.mia, l, &ice).await.status, StatusCode::OK);
    let asked = [vec!["u_mia"], vec![], vec!["u_mia"], vec![]];
    for (ws, want) in pages.iter_mut().zip(asked) {
        let v = next_head(ws).await;
        let got: Vec<&str> = v["claims"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x["person"].as_str()).collect())
            .unwrap_or_default();
        assert_eq!(got, want, "{v}");
    }
}
