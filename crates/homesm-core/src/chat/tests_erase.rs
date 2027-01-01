//! Removing and erasing through the program as it serves them
//! (docs/contracts/api.md, "Chat kept in HomeSM", "Erasing"):
//! the home's message that holds a person's words goes
//! with its source, removed or erased, with its own mark and number; erasing
//! one's own messages is an operation in steps that says how far it came,
//! works while chat is off and goes on after a restart where it stopped;
//! erasing the home's chat waits 7 days, is told to every member, can be
//! taken back, and leaves the switch as it is: with chat on a new file and
//! epoch, with chat off nothing.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use homesm_base::time::{DAY, now_ms};
use homesm_rules::MessageKey;
use rusqlite::{Connection, params};
use serde_json::{Value as Json, json};

use super::night;
use super::tests_night::{ask, family, file, say, text};
use super::tests_rights::house;
use super::write::{self, HomeDraft, HomeStored};
use crate::core::{Core, lock};

const HOME: &str = "p_home";

/// A message of the home that holds a person's words, as the rules' side
/// writes it: its place.
async fn home_message(core: &Arc<Core>, words: &str, source: Option<(&str, &str)>) -> i64 {
    let d = HomeDraft {
        key: MessageKey {
            run: format!("op_run_{}", homesm_base::ids::random(6)),
            step: "say".into(),
            pass: 0,
        },
        conversation: "home".into(),
        parts: text(words),
        mention: None,
        reply_to: None,
        still: None,
        buttons: Vec::new(),
        wait_until: None,
        quiet: true,
        source: source.map(|(p, m)| (p.to_owned(), m.to_owned())),
        store_by: now_ms() + 8_000,
        saver: Some("u_amy".into()),
    };
    match write::submit_home(core, HOME, d).await.unwrap() {
        HomeStored::Stored { row, .. } => row.place,
        HomeStored::Nobody => panic!("nobody to write to"),
    }
}

/// A message as stored.
fn row(c: &Connection, cv: &str, place: i64) -> (i64, Option<Json>, Option<i64>) {
    c.query_row(
        "SELECT rev, removed, source_place FROM message WHERE conversation = ?1 AND place = ?2",
        params![cv, place],
        |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<String>>(1)?
                    .and_then(|s| serde_json::from_str(&s).ok()),
                r.get(2)?,
            ))
        },
    )
    .unwrap()
}

#[tokio::test]
async fn the_homes_message_that_holds_a_persons_words_goes_with_its_source() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "@Home buy milk").await;
    let (id, place) = (m["id"].as_str().unwrap().to_owned(), m["place"].as_i64().unwrap());
    let held = home_message(core, "Added to Shopping: buy milk", Some(("u_amy", &id))).await;
    let other = home_message(core, "The washing is done.", None).await;
    // Another's words name no source here: a message of the home naming a
    // source in no message of its writer's stores no place.
    let stray = home_message(core, "?", Some(("u_gran", &id))).await;
    let f2 = fam.clone();
    let (a, b) = file(core, move |c| (row(c, &f2, held).2, row(c, &f2, stray).2)).await;
    assert_eq!(
        (a, b),
        (Some(place), None),
        "the place of its source, with a lookup"
    );
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/chat/conversations/{fam}/messages/{id}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let removed_at = r.json["message"]["rev"].as_i64().unwrap();
    let f2 = fam.clone();
    let (h, o, s) = file(core, move |c| {
        (row(c, &f2, held), row(c, &f2, other), row(c, &f2, stray))
    })
    .await;
    // In the same step, with a mark and a number of its own.
    assert_eq!(h.0, removed_at + 1);
    let mark = h.1.unwrap();
    assert_eq!(mark["by"], json!({ "kind": "person", "id": "u_amy" }));
    assert!(mark.get("erased").is_none(), "removed, not erased");
    assert_eq!(h.2, None);
    assert!(o.1.is_none() && s.1.is_none(), "the others stay");
    // A catching up sees both marks.
    let path = format!("/chat/conversations/{fam}/messages?since={}", removed_at - 1);
    let r = ask(&x, "u_mia", "GET", &path, None).await;
    let msgs = r.json["messages"].as_array().unwrap().clone();
    assert_eq!(msgs.len(), 2, "{}", r.json);
    assert!(
        msgs.iter()
            .all(|m| m["removed"].is_object() && m.get("parts").is_none())
    );
}

#[tokio::test]
async fn every_message_of_the_home_that_holds_its_words_goes_with_a_message_more_than_one_read_of_them() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "@Home buy milk").await;
    let (id, place) = (m["id"].as_str().unwrap().to_owned(), m["place"].as_i64().unwrap());
    // More of the home's messages holding her words than one read takes,
    // written straight into the file after what it holds.
    let (f2, id2) = (fam.clone(), id.clone());
    let held: Vec<i64> = file(core, move |c| {
        let base = super::held::counted(c, &f2).unwrap();
        let source = json!({ "person": "u_amy", "message": id2 }).to_string();
        (1..=70)
            .map(|i| {
                let p = base + i;
                c.execute(
                    "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, parts, source, source_place)
                     VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'home', ?5, ?6, ?7)",
                    params![f2, p, super::ids::message(p), now_ms(), text("Noted.").to_string(), source, place],
                )
                .unwrap();
                p
            })
            .collect()
    })
    .await;
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/chat/conversations/{fam}/messages/{id}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let removed_at = r.json["message"]["rev"].as_i64().unwrap();
    let f2 = fam.clone();
    let revs: Vec<(i64, bool, Option<i64>)> = file(core, move |c| {
        held.iter()
            .map(|p| {
                let (rev, mark, source) = row(c, &f2, *p);
                (rev, mark.is_some(), source)
            })
            .collect()
    })
    .await;
    // All in the same step, each with its mark and a number of its own.
    assert!(revs.iter().all(|(_, marked, source)| *marked && source.is_none()));
    let mut numbers: Vec<i64> = revs.iter().map(|r| r.0).collect();
    numbers.sort_unstable();
    assert_eq!(
        numbers,
        ((removed_at + 1)..=(removed_at + 70)).collect::<Vec<_>>()
    );
    assert_eq!(
        ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None)
            .await
            .json["seq"],
        json!(removed_at + 70)
    );
}

/// Amy's `n` messages written straight into a conversation after what it
/// holds: their places.
async fn many(core: &Arc<Core>, cv: &str, n: i64) -> Vec<i64> {
    let cv = cv.to_owned();
    file(core, move |c| {
        let base = super::held::counted(c, &cv).unwrap();
        let now = now_ms();
        (1..=n)
            .map(|i| {
                let p = base + i;
                c.execute(
                    "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, author_id, parts, key)
                     VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'person', 'u_amy', ?5, ?6)",
                    params![cv, p, super::ids::message(p), now, text("mine").to_string(), format!("{p:032}")],
                )
                .unwrap();
                p
            })
            .collect()
    })
    .await
}

/// Waits for an operation to end: its last state.
async fn ended(core: &Core, id: &str) -> Json {
    for _ in 0..500 {
        if let Some(op) = lock(&core.ops).get(id)
            && op.is_final()
        {
            return op.json();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{id} did not end");
}

fn erased(c: &Connection, cv: &str, place: i64) -> bool {
    row(c, cv, place).1.is_some_and(|m| m["erased"] == json!(true))
}

#[tokio::test]
async fn erasing_ones_own_is_an_operation_in_steps_that_takes_the_homes_messages_with_their_words() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    // Six hundred of Amy's: the walk takes two steps in Family.
    let mine = many(core, &fam, 600).await;
    let first = file(core, {
        let f = fam.clone();
        let p = mine[0];
        move |c| -> String {
            c.query_row(
                "SELECT id FROM message WHERE conversation = ?1 AND place = ?2",
                params![f, p],
                |r| r.get(0),
            )
            .unwrap()
        }
    })
    .await;
    let held = home_message(core, "Noted.", Some(("u_amy", &first))).await;
    let gran = say(&x, "u_mia", &fam, "mine stays").await["place"]
        .as_i64()
        .unwrap();
    let mut bus = core.bus.subscribe();
    let r = ask(&x, "u_amy", "DELETE", "/chat/mine", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    assert_eq!(r.json["kind"], json!("chat_erase_mine"));
    let id = r.json["id"].as_str().unwrap().to_owned();
    // Asked again while it runs: the same operation.
    let again = ask(&x, "u_amy", "DELETE", "/chat/mine", None).await;
    let op = ended(core, &id).await;
    assert!(again.json["id"] == json!(id) || again.json["state"] == json!("done"));
    assert_eq!(
        (op["state"].clone(), op["progress"].clone()),
        (json!("done"), json!(100.0))
    );
    // It said how far it came on the topic `operations`, to her alone.
    let mut said = Vec::new();
    while let Ok(e) = bus.try_recv() {
        if let crate::events::Topic::Operations { person } = &e.topic
            && e.data["id"] == json!(id)
        {
            assert_eq!(person.as_deref(), Some("u_amy"));
            said.push(e.data["progress"].as_f64().unwrap_or(-1.0));
        }
    }
    assert!(said.iter().any(|p| *p > 0.0 && *p < 100.0), "{said:?}");
    assert_eq!(said.last(), Some(&100.0));
    let f2 = fam.clone();
    let (all, home, theirs, kept) = file(core, move |c| {
        let all = mine.iter().all(|p| erased(c, &f2, *p));
        let kept: Option<String> = c
            .query_row("SELECT value FROM meta WHERE key = 'erase_mine:u_amy'", [], |r| {
                r.get(0)
            })
            .ok();
        (all, erased(c, &f2, held), row(c, &f2, gran).1, kept)
    })
    .await;
    assert!(all, "each with the mark a removed one leaves");
    assert!(home, "the home's message that held her words with them");
    assert!(theirs.is_none(), "another's stays");
    assert_eq!(kept, None, "nothing left to go on with");
    // A page that catches up drops the words: each erased one is a mark.
    let r = ask(
        &x,
        "u_mia",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    let msgs = r.json["messages"].as_array().unwrap().clone();
    assert!(
        msgs.iter()
            .filter(|m| m["author"]["id"] == json!("u_amy"))
            .all(|m| m["removed"]["erased"] == json!(true) && m.get("parts").is_none())
    );
    assert!(core.ops.lock().is_ok());
}

#[tokio::test]
async fn erasing_ones_own_goes_on_after_a_restart_where_it_stopped_and_works_while_chat_is_off() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let mine = many(core, &fam, 600).await;
    let mid = mine[299];
    // As a stop left it: under way, half through Family.
    let f2 = fam.clone();
    let now = now_ms();
    file(core, move |c| {
        let made: i64 = c
            .query_row("SELECT made FROM conversation WHERE id = ?1", [&f2], |r| r.get(0))
            .unwrap();
        let v =
            json!({ "op": "op_erase_left_off", "asked": now - 1_000, "made": made, "cv": f2, "place": mid });
        c.execute(
            "INSERT INTO meta (key, value) VALUES ('erase_mine:u_amy', ?1)",
            [v.to_string()],
        )
        .unwrap();
    })
    .await;
    // Chat is off meanwhile: erasing one's own works while it is off.
    let r = ask(&x, "u_amy", "PUT", "/chat", Some(json!({ "on": false }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(core.db.chat_files_open(), 0);
    // The start's look takes it up again, as its operation with its id.
    if let Some(c) = lock(&core.model).chat.homes.get_mut(HOME) {
        c.night = night::Due::default();
    }
    night::look(core, HOME, now).await.unwrap();
    let op = ended(core, "op_erase_left_off").await;
    assert_eq!(op["state"], json!("done"));
    let f2 = fam.clone();
    let (before, after) = file(core, move |c| {
        (
            mine.iter()
                .filter(|p| **p <= mid)
                .filter(|p| erased(c, &f2, **p))
                .count(),
            mine.iter()
                .filter(|p| **p > mid)
                .filter(|p| erased(c, &f2, **p))
                .count(),
        )
    })
    .await;
    assert_eq!((before, after), (0, 300), "from where it stopped");
    // Off costs no open file once it is done.
    core.db
        .call(|d| {
            d.chat_close(HOME);
            Ok(())
        })
        .await
        .unwrap();
    let r = ask(&x, "u_ted", "DELETE", "/chat/mine", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let op = ended(core, r.json["id"].as_str().unwrap()).await;
    assert_eq!(op["state"], json!("done"));
    for _ in 0..100 {
        if core.db.chat_files_open() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(core.db.chat_files_open(), 0, "closed again while chat is off");
    // A token is no person: refused.
    let r = crate::api::tests::call(
        core,
        crate::api::tests::As::Bearer("nope"),
        None,
        "DELETE",
        "/chat/mine",
        None,
        &[],
    )
    .await;
    assert!(r.status.is_client_error());
}

#[tokio::test]
async fn erasing_ones_own_asked_twice_at_once_is_one_operation() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let mine = many(core, &fam, 600).await;
    // Two asks at once, as a double press or two devices send them.
    let now = now_ms();
    let (a, b) = tokio::join!(
        super::erase::start_mine(core, HOME, "u_amy", now),
        super::erase::start_mine(core, HOME, "u_amy", now)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a["id"], b["id"], "the second is answered with the one under way");
    let id = a["id"].as_str().unwrap().to_owned();
    assert_eq!(ended(core, &id).await["state"], json!("done"));
    let ops = lock(&core.ops)
        .iter()
        .filter(|o| o.json()["kind"] == json!(super::erase::OP_KIND))
        .count();
    assert_eq!(ops, 1, "one operation");
    let f2 = fam.clone();
    assert!(file(core, move |c| mine.iter().all(|p| erased(c, &f2, *p))).await);
}

/// How many notifications say `what`.
async fn told(core: &Arc<Core>, what: &'static str) -> i64 {
    core.db
        .call(move |d| {
            d.home
                .query_row(
                    "SELECT count(*) FROM notification WHERE body LIKE ?1",
                    [format!("%{what}%")],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
}

fn events(core: &Core, event: &str) -> usize {
    lock(&core.history)
        .recent_activity()
        .filter(|a| a.what == "chat" && a.data.as_deref().is_some_and(|d| d.contains(event)))
        .count()
}

#[tokio::test]
async fn the_homes_chat_is_erased_seven_days_later_unless_taken_back_and_starts_anew_with_chat_on() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "before").await;
    let epoch = ask(&x, "u_amy", "GET", "/chat", None).await.json["epoch"].clone();
    let r = ask(&x, "u_gran", "POST", "/chat/erase", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "an administrator's");
    let r = ask(&x, "u_amy", "GET", "/chat/erase", None).await;
    assert_eq!(r.json, json!({}), "none coming");
    let r = ask(&x, "u_amy", "POST", "/chat/erase", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let at = homesm_base::time::parse_rfc3339(r.json["at"].as_str().unwrap()).unwrap();
    let asked = homesm_base::time::parse_rfc3339(r.json["asked"].as_str().unwrap()).unwrap();
    assert_eq!((at - asked, r.json["by"].clone()), (7 * DAY, json!("u_amy")));
    // Asked again: as it is.
    let r2 = ask(&x, "u_amy", "POST", "/chat/erase", None).await;
    assert_eq!(r2.json, r.json);
    let r3 = ask(&x, "u_ted", "GET", "/chat/erase", None).await;
    assert_eq!(r3.json, r.json, "every member sees it");
    // Every member is told at once; the activity log names who asked.
    let members: i64 = file(core, |c| {
        c.query_row(
            "SELECT count(DISTINCT id) FROM member WHERE kind = 'person' AND left IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
    })
    .await;
    assert_eq!(told(core, "Chat will be erased").await, members);
    assert_eq!(events(core, "erase_asked"), 1);
    assert!(night::next_due(core).is_some_and(|t| t <= at));
    // Taken back.
    let r = ask(&x, "u_amy", "DELETE", "/chat/erase", None).await;
    assert_eq!((r.status, r.json.clone()), (StatusCode::OK, json!({})));
    assert_eq!(ask(&x, "u_ted", "GET", "/chat/erase", None).await.json, json!({}));
    assert_eq!(told(core, "Chat will not be erased").await, members);
    assert_eq!(events(core, "erase_withdrawn"), 1);
    // Asked again, and its day comes: chat stays on with a new file.
    let r = ask(&x, "u_amy", "POST", "/chat/erase", None).await;
    let at = homesm_base::time::parse_rfc3339(r.json["at"].as_str().unwrap()).unwrap();
    let pictures = x.h.dir.join("chat").join(HOME).join("pictures");
    std::fs::write(pictures.join("cp_gone0000001"), b"x").unwrap();
    // Before its day nothing goes.
    night::run_due(core, HOME, at - 1, night::steady_ms())
        .await
        .unwrap();
    assert!(pictures.join("cp_gone0000001").exists());
    night::run_due(core, HOME, at, night::steady_ms()).await.unwrap();
    assert!(!pictures.join("cp_gone0000001").exists(), "its pictures with it");
    // Notifications are left as they are, those that told of it among them.
    assert_eq!(told(core, "Chat will be erased").await, 2 * members);
    assert_eq!(told(core, "Chat will not be erased").await, members);
    let s = ask(&x, "u_amy", "GET", "/chat", None).await.json;
    assert_eq!(s["on"], json!(true), "the switch stays");
    assert_ne!(s["epoch"], epoch, "a new epoch");
    let list = ask(&x, "u_amy", "GET", "/chat/conversations", None).await.json;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_ne!(list[0]["id"], json!(fam), "Family anew");
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.code(), "not_member");
    let msgs = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{}/messages", list[0]["id"].as_str().unwrap()),
        None,
    )
    .await
    .json;
    assert_eq!(
        msgs["messages"][0]["system"]["event"],
        json!("welcome"),
        "its first line"
    );
    assert_eq!(ask(&x, "u_amy", "GET", "/chat/erase", None).await.json, json!({}));
    let d = lock(&core.model).chat.homes[HOME].night.clone();
    assert!(d.file && !d.looked, "the new file is looked at anew");
}

#[tokio::test]
async fn with_chat_off_erasing_leaves_nothing_and_no_timer() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "before").await;
    ask(&x, "u_amy", "PUT", "/chat", Some(json!({ "on": false }))).await;
    let r = ask(&x, "u_amy", "POST", "/chat/erase", None).await;
    assert_eq!(r.status, StatusCode::OK, "while chat is off too: {}", r.json);
    let at = homesm_base::time::parse_rfc3339(r.json["at"].as_str().unwrap()).unwrap();
    night::run_due(core, HOME, at, night::steady_ms()).await.unwrap();
    assert!(!x.h.dir.join("chat").join(HOME).exists(), "nothing is left");
    assert_eq!(core.db.chat_files_open(), 0);
    assert_eq!(night::next_due(core), None, "no timer of chat's");
    let r = ask(&x, "u_amy", "GET", "/chat", None).await;
    assert_eq!(r.json, json!({ "on": false }), "the switch stays off");
    // Nothing to erase now.
    let r = ask(&x, "u_amy", "POST", "/chat/erase", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // Turned on again, a home starts anew.
    let r = ask(&x, "u_amy", "PUT", "/chat", Some(json!({ "on": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(x.h.dir.join("chat").join(HOME).join("chat.db").is_file());
}

#[tokio::test]
async fn an_erase_a_stop_left_half_done_ends_at_the_next_look() {
    let x = house().await;
    let core = x.core();
    ask(&x, "u_amy", "PUT", "/chat", Some(json!({ "on": false }))).await;
    let r = ask(&x, "u_amy", "POST", "/chat/erase", None).await;
    let at = homesm_base::time::parse_rfc3339(r.json["at"].as_str().unwrap()).unwrap();
    // The stop came after the file went and before the rest.
    let folder = x.h.dir.join("chat").join(HOME);
    for f in ["chat.db", "chat.db-wal", "chat.db-shm"] {
        let _ = std::fs::remove_file(folder.join(f));
    }
    assert!(folder.join("pictures").exists());
    if let Some(c) = lock(&core.model).chat.homes.get_mut(HOME) {
        c.night = night::Due::default();
    }
    night::run_due(core, HOME, at, night::steady_ms()).await.unwrap();
    assert!(!folder.exists(), "the rest goes");
    assert_eq!(ask(&x, "u_amy", "GET", "/chat/erase", None).await.json, json!({}));
    assert_eq!(night::next_due(core), None);
}
