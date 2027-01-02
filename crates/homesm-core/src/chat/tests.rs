//! Chat's ground: a home that never turned chat on costs nothing (no file,
//! no row, no open file); turning it on makes the file, Family and its
//! first line; turning it off closes the file and keeps it; the record of
//! changes and its undo; who may; vacant flats and the common areas; the
//! demo; the keeping times; the writer's files (at most 4 open, idle ones
//! closed, their settings and format); the reader off the writer.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use homesm_base::time::DAY;
use rusqlite::Connection;
use serde_json::{Value as Json, json};

use super::settings::{Keep, SHORTER_AFTER_MS, Settings};
use super::*;
use crate::api::tests::{As, call, home, person, session, token};
use crate::core::lock;
use crate::db::{CHAT_FORMAT, ChatOpen, Db, EPOCH_LEN, MAX_CHAT_OPEN, chat_path};
use crate::model::Rights;

fn chat_dir(h: &crate::api::tests::Home, home: &str) -> std::path::PathBuf {
    h.dir.join("chat").join(home)
}

async fn rows(core: &Arc<Core>) -> i64 {
    core.db
        .call(|d| {
            d.home
                .query_row("SELECT count(*) FROM chat_home", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
}

async fn is_open(core: &Arc<Core>, home: &str) -> bool {
    let h = home.to_owned();
    core.db.call(move |d| Ok(d.chat_is_open(&h))).await.unwrap()
}

#[tokio::test]
async fn a_home_that_never_turned_chat_on_has_no_file_no_row_and_nothing_open() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let me = As::Cookie(&s);
    let r = call(core, me, None, "GET", "/chat", None, &[]).await;
    assert_eq!((r.status, &r.json), (StatusCode::OK, &json!({ "on": false })));
    // Staying off writes nothing.
    let r = call(core, me, None, "PUT", "/chat", Some(json!({ "on": false })), &[]).await;
    assert_eq!((r.status, &r.json), (StatusCode::OK, &json!({ "on": false })));
    // The routes that need chat on answer chat_off.
    let r = call(core, me, None, "GET", "/chat/people", None, &[]).await;
    assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "chat_off"));
    // Pages are told nothing of chat.
    let r = call(core, me, None, "GET", "/system", None, &[]).await;
    assert!(r.json.get("chat").is_none(), "{}", r.json);
    let r = call(core, me, None, "GET", "/session", None, &[]).await;
    assert!(r.json.get("chat").is_none(), "{}", r.json);
    // No file, no folder, no row, nothing held or open.
    assert!(!h.dir.join("chat").exists());
    assert_eq!(rows(core).await, 0);
    assert!(lock(&core.model).chat.homes.is_empty());
    assert_eq!(core.db.chat_files_open(), 0);
    // The minute costs nothing: no file to close.
    assert!(
        idle::minute(core, homesm_base::time::now_ms() + DAY)
            .await
            .is_empty()
    );
    assert!(!h.dir.join("chat").exists());
}

#[tokio::test]
async fn turning_chat_on_makes_the_file_family_and_its_first_line() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let me = As::Cookie(&s);
    let r = call(core, me, None, "PUT", "/chat", Some(json!({ "on": true })), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let epoch = r.json["epoch"].as_str().unwrap().to_owned();
    assert_eq!(epoch.len(), EPOCH_LEN);
    assert!(
        epoch
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    );
    assert_eq!(
        r.json,
        json!({ "on": true, "epoch": epoch, "keep": { "messages": 365, "people_pictures": 90, "home_pictures": 30 } })
    );
    assert!(chat_dir(&h, "p_home").join("chat.db").is_file());
    assert!(chat_dir(&h, "p_home").join("pictures").is_dir());
    assert_eq!(rows(core).await, 1);
    // In the file: its format and epoch, Family with the home and the
    // residents, and the line `welcome` by the home, which alerts nobody.
    let c = Connection::open(chat_path(&h.dir, "p_home").unwrap()).unwrap();
    let one = |sql: &str| -> String { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        one("SELECT value FROM meta WHERE key = 'format'"),
        CHAT_FORMAT.to_string()
    );
    assert_eq!(one("SELECT value FROM meta WHERE key = 'epoch'"), epoch);
    assert_eq!(one("SELECT group_concat(kind) FROM conversation"), "home");
    assert_eq!(
        one("SELECT group_concat(kind || ':' || id, ' ') FROM (SELECT * FROM member ORDER BY kind)"),
        "home:home person:u_amy residents:residents"
    );
    // Amy lives here: in through `residents`, reading from the welcome.
    assert_eq!(
        one("SELECT through || ' ' || start FROM member WHERE kind = 'person'"),
        "residents 1"
    );
    let (place, id, kind, author, system, todo): (i64, String, String, String, String, Option<String>) = c
        .query_row(
            "SELECT place, id, kind, author_kind, system, todo FROM message",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .unwrap();
    assert_eq!((place, kind.as_str(), author.as_str()), (1, "system", "home"));
    assert_eq!(ids::place_of(&id), Some(1));
    assert_eq!(
        serde_json::from_str::<Json>(&system).unwrap(),
        json!({ "event": "welcome" })
    );
    assert_eq!(todo, None, "the first line alerts nobody");
    // Every page knows, and the person has chat.
    let r = call(core, me, None, "GET", "/system", None, &[]).await;
    assert_eq!(r.json["chat"], json!(true));
    crate::groups::apply(&mut lock(&core.model));
    let r = call(core, me, None, "GET", "/session", None, &[]).await;
    assert_eq!(r.json["chat"], json!(true));
    assert_eq!(
        r.json["rights"]["chat"],
        json!({}),
        "nobody set a level: chat's own check gives it"
    );
    // A stranger is not told.
    let r = call(core, As::Nobody, None, "GET", "/system", None, &[]).await;
    assert!(r.json.get("chat").is_none());
    // GET answers the same.
    let r = call(core, me, None, "GET", "/chat", None, &[]).await;
    assert_eq!(r.json["epoch"], json!(epoch));
    // Turned on again it makes no second Family.
    let r = call(core, me, None, "PUT", "/chat", Some(json!({ "on": true })), &[]).await;
    assert_eq!(r.json["epoch"], json!(epoch));
    assert_eq!(one("SELECT CAST(count(*) AS TEXT) FROM message"), "1");
}

#[tokio::test]
async fn turning_chat_off_closes_the_file_and_keeps_it_and_undo_turns_it_off() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let me = As::Cookie(&s);
    let r = call(core, me, None, "PUT", "/chat", Some(json!({ "on": true })), &[]).await;
    let epoch = r.json["epoch"].clone();
    assert!(is_open(core, "p_home").await);
    let r = call(core, me, None, "PUT", "/chat", Some(json!({ "on": false })), &[]).await;
    assert_eq!(r.json, json!({ "on": false, "kept": true }), "its file stays");
    assert!(!is_open(core, "p_home").await, "closed");
    // Anyone of the home reads that the file is kept, and nothing opens it.
    let r = call(core, me, None, "GET", "/chat", None, &[]).await;
    assert_eq!(r.json, json!({ "on": false, "kept": true }));
    assert!(!is_open(core, "p_home").await);
    assert_eq!(core.db.chat_files_open(), 0);
    assert!(chat_path(&h.dir, "p_home").unwrap().is_file(), "kept");
    assert!(
        lock(&core.model).chat.homes["p_home"].live.is_none(),
        "nothing held while off"
    );
    let r = call(core, me, None, "GET", "/chat/people", None, &[]).await;
    assert_eq!(r.code(), "chat_off");
    // On again: the same file, the same epoch.
    let r = call(core, me, None, "PUT", "/chat", Some(json!({ "on": true })), &[]).await;
    assert_eq!(r.json["epoch"], epoch);
    assert!(lock(&core.model).chat.homes["p_home"].live.is_some());
    // The record of changes: each a change of the home, the last undone.
    let r = call(core, me, None, "GET", "/changes?subject=p_home", None, &[]).await;
    let entries = r.json["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3, "{}", r.json);
    assert!(
        entries
            .iter()
            .all(|e| e["what"] == "chat.changed" && e["subject"]["kind"] == "chat")
    );
    let last = entries[0]["id"].as_str().unwrap().to_owned();
    let r = call(core, me, None, "GET", &format!("/changes/{last}"), None, &[]).await;
    assert_eq!(r.json["before"]["on"], json!(false), "{}", r.json);
    assert_eq!(r.json["after"]["on"], json!(true));
    assert_eq!(r.json["after"]["format"], json!(1));
    let r = call(
        core,
        me,
        None,
        "POST",
        &format!("/changes/{last}/undo"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        !lock(&core.model).chat.on("p_home"),
        "undoing the turn-on turns chat off"
    );
    assert!(
        chat_path(&h.dir, "p_home").unwrap().is_file(),
        "and keeps the file"
    );
    assert!(!is_open(core, "p_home").await);
    // The settings come back from home.db as they were written.
    let back = core.db.call(|d| settings::load(&d.home)).await.unwrap();
    assert!(!back.on("p_home") && back.settings("p_home").is_some());
}

#[tokio::test]
async fn only_an_administrator_with_a_session_turns_chat_on() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let bob = person(
        core,
        "bob",
        Rights {
            home: crate::model::Right::Configure,
            ..Default::default()
        },
    )
    .await;
    let bs = session(core, &bob);
    let r = call(
        core,
        As::Cookie(&bs),
        None,
        "PUT",
        "/chat",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Tokens are refused on every chat route, even an administrator's.
    for kind in ["tool", crate::homes::KIND] {
        let t = token(core, &amy, kind, Rights::administrator());
        for (m, body) in [("GET", None), ("PUT", Some(json!({ "on": true })))] {
            let r = call(core, As::Bearer(&t), None, m, "/chat", body, &[]).await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{kind} {m}"
            );
        }
        let r = call(core, As::Bearer(&t), None, "GET", "/chat/people", None, &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{kind}");
    }
    let t = token(core, &amy, crate::mcp::KIND, Rights::administrator());
    let r = call(core, As::Bearer(&t), None, "GET", "/chat", None, &[]).await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "an AI connection does not reach the API"
    );
    assert!(!h.dir.join("chat").exists());
    // Times out of their bounds are refused.
    let s = session(core, &amy);
    for (keep, field) in [
        (
            json!({ "messages": 0, "people_pictures": 90, "home_pictures": 30 }),
            "/keep/messages",
        ),
        (
            json!({ "messages": 365, "people_pictures": 366, "home_pictures": 30 }),
            "/keep/people_pictures",
        ),
    ] {
        let r = call(
            core,
            As::Cookie(&s),
            None,
            "PUT",
            "/chat",
            Some(json!({ "on": true, "keep": keep })),
            &[],
        )
        .await;
        assert_eq!(
            (r.status, r.json["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(field))
        );
    }
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PUT",
        "/chat",
        Some(json!({ "on": true, "colour": "red" })),
        &[],
    )
    .await;
    assert!(r.status.is_client_error());
    assert!(!h.dir.join("chat").exists());
}

#[tokio::test]
async fn chat_is_not_turned_on_in_a_vacant_flat_or_the_common_areas() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let me = As::Cookie(&s);
    let here = Some("127.0.0.1");
    let r = call(
        core,
        me,
        here,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(core, me, here, "PUT", "/chat", Some(json!({ "on": true })), &[]).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "the common areas"
    );
    let r = call(
        core,
        me,
        here,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat 1", "kind": "residence" })),
        &[],
    )
    .await;
    let flat = r.json["id"].as_str().unwrap().to_owned();
    let f = |p: &str| format!("/homes/{flat}/api{p}");
    let r = call(
        core,
        me,
        here,
        "PUT",
        &f("/chat"),
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "a vacant flat"
    );
    assert!(!h.dir.join("chat").exists());
    // A member of the flat runs it, and turns chat on there.
    let r = call(core, me, here, "GET", &f("/people/groups"), None, &[]).await;
    let hosts = r.json[0]["id"].as_str().unwrap().to_owned();
    let r = call(
        core,
        me,
        here,
        "POST",
        &f("/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": crate::api::tests::PASSWORD, "rights": { "home": "none" }, "groups": [hosts] })),
        &[],
    )
    .await;
    let rita = r.json["id"].as_str().unwrap().to_owned();
    let rs = session(core, &rita);
    let r = call(
        core,
        As::Cookie(&rs),
        here,
        "PUT",
        &f("/chat"),
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["keep_longest"], json!(365));
    assert!(chat_dir(&h, &flat).join("chat.db").is_file());
    assert!(!chat_dir(&h, "p_home").exists(), "each flat decides for itself");
    // The building's administrator sees nothing of the flat's chat.
    let r = call(core, me, here, "GET", &f("/chat/people"), None, &[]).await;
    assert!(r.status.is_client_error(), "{} {}", r.status, r.json);
    let r = call(core, me, here, "GET", &f("/chat"), None, &[]).await;
    assert!(r.json.get("epoch").is_none(), "{} {}", r.status, r.json);
    let r = call(
        core,
        me,
        here,
        "PUT",
        &f("/chat"),
        Some(json!({ "on": false })),
        &[],
    )
    .await;
    assert!(r.status.is_client_error(), "{} {}", r.status, r.json);
    let r = call(core, me, here, "GET", &f("/system"), None, &[]).await;
    assert!(r.json.get("chat").is_none(), "{} {}", r.status, r.json);
    // A flat holds at most 50 conversations: Family and 48 more are 49, the
    // next is the 50th, and one more is refused.
    let r = call(
        core,
        As::Cookie(&rs),
        here,
        "POST",
        &f("/people"),
        Some(json!({ "name": "Sam", "user": "sam", "password": crate::api::tests::PASSWORD, "rights": { "home": "none" }, "groups": [hosts] })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    let sam = r.json["id"].as_str().unwrap().to_owned();
    let flat2 = flat.clone();
    core.db
        .call(move |d| {
            let fl = d.chat(&flat2, ChatOpen::Existing, 0)?.unwrap();
            for i in 0..48 {
                fl.conn
                    .execute(
                        "INSERT INTO conversation (id, kind, made) VALUES (?1, 'group', 0)",
                        [format!("cv_filler{i}")],
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let start = |k: &str| json!({ "kind": "group", "client_id": k.repeat(32), "members": [{ "kind": "person", "id": sam }] });
    let r = call(
        core,
        As::Cookie(&rs),
        here,
        "POST",
        &f("/chat/conversations"),
        Some(start("a")),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "the 50th: {}", r.json);
    let r = call(
        core,
        As::Cookie(&rs),
        here,
        "POST",
        &f("/chat/conversations"),
        Some(start("b")),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("chat_conversations")),
        "{}",
        r.json
    );
    assert!(
        r.json["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("50"),
        "{}",
        r.json
    );
}

#[test]
fn in_a_demo_every_chat_route_answers_chat_off() {
    for (m, p) in [
        (Method::GET, "/api/v1/chat"),
        (Method::PUT, "/api/v1/chat"),
        (Method::GET, "/api/v1/chat/people"),
        (Method::POST, "/api/v1/chat/conversations/cv_x/messages"),
        (Method::GET, "/api/v1/people/u_amy/chat"),
        (Method::PATCH, "/api/v1/people/u_amy/chat"),
    ] {
        let e = crate::demo::refusal(&m, p, false).unwrap();
        assert_eq!((e.status, e.code), (StatusCode::CONFLICT, "chat_off"), "{m} {p}");
    }
    assert!(crate::demo::refusal(&Method::GET, "/api/v1/people/u_amy", false).is_none());
    assert!(crate::demo::refusal(&Method::GET, "/api/v1/chatter", false).is_none());
    assert_eq!(
        crate::demo::refusal(&Method::PUT, "/api/v1/people/u_amy/chatty", false)
            .unwrap()
            .code,
        crate::demo::CODE
    );
}

#[test]
fn a_shorter_keeping_time_waits_seven_days_and_a_longer_one_holds_at_once() {
    let now = 1_000_000;
    let on = Settings::default().changed(true, None, now);
    assert_eq!((on.keep, on.keep_from), (Keep::default(), None));
    let short = Keep {
        messages: 90,
        people_pictures: 120,
        home_pictures: 30,
    };
    let s = on.changed(true, Some(short), now);
    assert_eq!(s.keep, short);
    assert_eq!(s.keep_from, Some(now + SHORTER_AFTER_MS));
    // Until then the longer of each holds: the old messages', the new pictures'.
    let holds = Keep {
        messages: 365,
        people_pictures: 120,
        home_pictures: 30,
    };
    assert_eq!(s.keep_at(now + SHORTER_AFTER_MS - 1), holds);
    assert_eq!(s.keep_at(now + SHORTER_AFTER_MS), short);
    // The same again leaves the wait as it is; turning off keeps it too.
    let again = s.changed(false, Some(short), now + DAY);
    assert_eq!((again.keep_from, again.on), (s.keep_from, false));
    // Longer than what holds: at once, and the wait goes.
    let longer = Keep {
        messages: 365,
        people_pictures: 120,
        home_pictures: 60,
    };
    let long = s.changed(true, Some(longer), now + DAY);
    assert_eq!((long.keep, long.keep_from, long.kept), (longer, None, None));
}

#[tokio::test]
async fn a_shorter_keeping_time_is_answered_with_when_it_takes_effect() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let me = As::Cookie(&s);
    call(core, me, None, "PUT", "/chat", Some(json!({ "on": true })), &[]).await;
    let keep = json!({ "messages": 30, "people_pictures": 30, "home_pictures": 30 });
    let r = call(
        core,
        me,
        None,
        "PUT",
        "/chat",
        Some(json!({ "on": true, "keep": keep })),
        &[],
    )
    .await;
    assert_eq!(r.json["keep"], keep);
    let from = homesm_base::time::parse_rfc3339(r.json["keep_from"].as_str().unwrap()).unwrap();
    let left = from - homesm_base::time::now_ms();
    assert!(
        left > SHORTER_AFTER_MS - DAY && left <= SHORTER_AFTER_MS,
        "{}",
        r.json
    );
    // Left out, the times stay as they are.
    let r = call(core, me, None, "PUT", "/chat", Some(json!({ "on": true })), &[]).await;
    assert_eq!(r.json["keep"], keep);
    assert!(r.json.get("keep_from").is_some());
}

fn temp_db() -> (Db, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("homesm-chat-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    (Db::open(&dir).unwrap(), dir)
}

#[tokio::test]
async fn at_most_four_chat_files_are_open_and_a_fifth_closes_the_oldest() {
    let (db, dir) = temp_db();
    assert!(
        !dir.join("chat").exists(),
        "the writer makes no chat folder of its own"
    );
    let homes = ["p_a", "p_b", "p_c", "p_d", "p_e"];
    for (i, h) in homes.iter().enumerate() {
        let h = (*h).to_owned();
        db.call(move |d| d.chat(&h, ChatOpen::Make, 1_000 + i as i64).map(|f| f.is_some()))
            .await
            .unwrap();
        assert_eq!(db.chat_files_open(), (i + 1).min(MAX_CHAT_OPEN));
    }
    let open: Vec<bool> = db
        .call(move |d| Ok(homes.iter().map(|h| d.chat_is_open(h)).collect()))
        .await
        .unwrap();
    assert_eq!(
        open,
        [false, true, true, true, true],
        "the one used longest ago went"
    );
    // Used again, p_b is not the next to go.
    db.call(|d| d.chat("p_b", ChatOpen::Existing, 2_000).map(|_| ()))
        .await
        .unwrap();
    db.call(|d| {
        d.chat("p_a", ChatOpen::Existing, 2_001)
            .map(|f| assert!(f.is_some(), "still on the disk"))
    })
    .await
    .unwrap();
    let open: Vec<bool> = db
        .call(move |d| Ok(homes.iter().map(|h| d.chat_is_open(h)).collect()))
        .await
        .unwrap();
    assert_eq!(open, [true, true, false, true, true]);
    // One that is not there is not made by reading it, nor is a bad id.
    let none = db
        .call(|d| d.chat("p_zz", ChatOpen::Existing, 3_000).map(|f| f.is_none()))
        .await
        .unwrap();
    assert!(none && !dir.join("chat").join("p_zz").exists());
    assert!(
        db.call(|d| d.chat("../x", ChatOpen::Make, 0).map(|_| ()))
            .await
            .is_err()
    );
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn idle_chat_files_are_closed_at_the_minute_and_kept() {
    let h = home().await;
    let core = &h.core;
    let t0 = 10 * DAY;
    core.db
        .call(move |d| d.chat("p_home", ChatOpen::Make, t0).map(|_| ()))
        .await
        .unwrap();
    assert!(idle::minute(core, t0 + IDLE_MS - 1).await.is_empty());
    assert!(is_open(core, "p_home").await);
    // A use moves it on.
    core.db
        .call(move |d| {
            d.chat_touch("p_home", t0 + IDLE_MS - 1);
            Ok(())
        })
        .await
        .unwrap();
    assert!(idle::minute(core, t0 + IDLE_MS).await.is_empty());
    assert_eq!(idle::minute(core, t0 + 2 * IDLE_MS).await, ["p_home"]);
    assert_eq!(core.db.chat_files_open(), 0);
    assert!(chat_path(&h.dir, "p_home").unwrap().is_file());
}

#[tokio::test]
async fn a_home_whose_file_closed_lets_its_roster_go_and_makes_it_again_when_used() {
    let x = super::tests_rights::house().await;
    let core = x.core();
    let held = |core: &Core| {
        lock(&core.model)
            .chat
            .homes
            .get("p_home")
            .and_then(|h| h.live.as_ref())
            .is_some_and(|l| l.roster.is_some())
    };
    let first = roster::get(&mut lock(&core.model), "p_home");
    assert!(held(core));
    // Its file closes once nothing used it: the roster goes with it.
    let later = homesm_base::time::now_ms() + 2 * IDLE_MS;
    assert_eq!(idle::minute(core, later).await, ["p_home"]);
    assert!(!held(core), "let go with the file");
    let again = roster::get(&mut lock(&core.model), "p_home");
    assert!(held(core));
    assert_eq!(
        again.people.keys().collect::<Vec<_>>(),
        first.people.keys().collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_chat_file_is_fully_durable_with_a_small_cache_and_a_format_of_its_own() {
    let (db, dir) = temp_db();
    let (sync, cache, journal, epoch) = db
        .call(|d| {
            let f = d.chat("p_home", ChatOpen::Make, 0)?.ok_or("made")?;
            let q = |s: &str| -> Result<String, String> {
                f.conn
                    .query_row(s, [], |r| r.get::<_, rusqlite::types::Value>(0))
                    .map(|v| format!("{v:?}"))
                    .map_err(|e| e.to_string())
            };
            Ok((
                q("PRAGMA synchronous")?,
                q("PRAGMA cache_size")?,
                q("PRAGMA journal_mode")?,
                f.epoch.clone(),
            ))
        })
        .await
        .unwrap();
    assert_eq!(
        (sync.as_str(), cache.as_str()),
        ("Integer(2)", "Integer(-64)"),
        "FULL, 64 KiB"
    );
    assert_eq!(journal, "Text(\"wal\")");
    // Closed and opened again, it keeps its epoch.
    let again = db
        .call(|d| {
            d.chat_close("p_home");
            Ok(d.chat("p_home", ChatOpen::Existing, 1)?
                .ok_or("there")?
                .epoch
                .clone())
        })
        .await
        .unwrap();
    assert_eq!(again, epoch);
    // A file of a newer format is not opened.
    db.call(|d| {
        d.chat_close("p_home");
        Ok(())
    })
    .await
    .unwrap();
    {
        let c = Connection::open(chat_path(&dir, "p_home").unwrap()).unwrap();
        c.execute("UPDATE meta SET value = '2' WHERE key = 'format'", [])
            .unwrap();
        c.execute_batch("DROP INDEX message_todo;").unwrap();
    }
    let e = db
        .call(|d| d.chat("p_home", ChatOpen::Existing, 2).map(|_| ()))
        .await
        .unwrap_err();
    assert!(e.contains("newer"), "{e}");
    {
        // Nothing of this format is made in it.
        let c = Connection::open(chat_path(&dir, "p_home").unwrap()).unwrap();
        let n: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'message_todo'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "a newer file is left as it is");
    }
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_stored_format_takes_every_field_and_its_lookups_hold_what_they_should() {
    let (db, dir) = temp_db();
    db.call(|d| {
        let f = d.chat("p_home", ChatOpen::Make, 0)?.ok_or("made")?;
        let cv = family::make(&f.conn, 0)?;
        let e = |e: rusqlite::Error| e.to_string();
        // A message with every field, of kinds no release knows yet.
        f.conn
            .execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, written, edited, kind,
                    author_kind, author_id, via, origin, cause, source, thread, reply_to, parts, system,
                    attachment, reactions, buttons, handled, key, todo, removed)
                 VALUES (?1, 2, 'm_abcdefgh2', 2, 2, 5, 4, NULL, 'voice', 'assistant', 'u_amy',
                    '{}', '{}', '{}', '{}', 1, 1, '[]', NULL, '{\"kind\":\"file\"}', '[]', '[]', '{}',
                    '9f86d081884c7d659a2feaa0c55ad015', '{\"alert\":true}', NULL)",
                [&cv],
            )
            .map_err(e)?;
        f.conn
            .execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind)
                 VALUES (?1, 3, 'm_abcdefgh3', 3, 3, 6, 'text', 'home')",
                [&cv],
            )
            .map_err(e)?;
        f.conn
            .execute("UPDATE message SET rev = 4 WHERE conversation = ?1 AND place = 1", [&cv])
            .map_err(e)?;
        for (sql, n) in [
            // Only the changed message is in the lookup by rev.
            ("SELECT count(*) FROM message INDEXED BY message_changed WHERE conversation = ?1 AND rev > place", 1),
            ("SELECT count(*) FROM message INDEXED BY message_key WHERE conversation = ?1 AND author_id = 'u_amy' AND key IS NOT NULL", 1),
            ("SELECT count(*) FROM message INDEXED BY message_todo WHERE todo IS NOT NULL AND at >= 0 AND ?1 IS NOT NULL", 1),
        ] {
            let got: i64 = f.conn.query_row(sql, [&cv], |r| r.get(0)).map_err(e)?;
            assert_eq!(got, n, "{sql}");
        }
        // Members, mentions, pins, hides and pictures of kinds to come.
        f.conn
            .execute_batch(&format!(
                "INSERT INTO member (conversation, kind, id, role, since, own, through, start, read, alerts, muted)
                    VALUES ('{cv}', 'panel', 'pn_hall', 'reader', 0, 0, 'g_x', 1, 1, 'none', -1);
                 INSERT INTO mention (person, conversation, place) VALUES ('u_amy', '{cv}', 2);
                 INSERT INTO pin (conversation, place, by, at, until) VALUES ('{cv}', 2, 'u_amy', 0, NULL);
                 INSERT INTO hidden (person, conversation, place) VALUES ('u_amy', '{cv}', 3);
                 INSERT INTO picture (id, kind, type, by, at, bytes, small) VALUES ('cp_x', 'person', 'jpeg', 'u_amy', 0, 10, 2);"
            ))
            .map_err(e)?;
        // One direct conversation for each pair, and one for a key.
        f.conn
            .execute_batch(
                "INSERT INTO conversation (id, kind, made, pair, made_by, made_key) VALUES ('cv_a', 'direct', 0, 'u_a u_b', 'u_a', 'k1');",
            )
            .map_err(e)?;
        assert!(f
            .conn
            .execute_batch("INSERT INTO conversation (id, kind, made, pair) VALUES ('cv_b', 'direct', 0, 'u_a u_b');")
            .is_err());
        assert!(f
            .conn
            .execute_batch("INSERT INTO conversation (id, kind, made, made_by, made_key) VALUES ('cv_c', 'group', 0, 'u_a', 'k1');")
            .is_err());
        // Taking a conversation away takes its members.
        f.conn.execute("DELETE FROM conversation WHERE id = ?1", [&cv]).map_err(e)?;
        let left: i64 = f.conn.query_row("SELECT count(*) FROM member", [], |r| r.get(0)).map_err(e)?;
        assert_eq!(left, 0);
        Ok(())
    })
    .await
    .unwrap();
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn reading_off_the_writer_takes_a_small_cache_and_at_most_two_readers() {
    let h = home().await;
    let core = &h.core;
    assert_eq!(core.chat_readers.free(), read::READERS);
    let none = read::read(core, "p_home", |_| Ok(())).await.unwrap();
    assert!(none.is_none(), "a home without a chat file");
    assert!(!h.dir.join("chat").exists());
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    call(
        core,
        As::Cookie(&s),
        None,
        "PUT",
        "/chat",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let now = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let reads = (0..6).map(|_| {
        let (now, most) = (now.clone(), most.clone());
        read::read(core, "p_home", move |c| {
            // Each read lasts a while, so that the others would overlap it.
            let n = now.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(40));
            now.fetch_sub(1, Ordering::SeqCst);
            let cache: i64 = c
                .query_row("PRAGMA cache_size", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let n: i64 = c
                .query_row("SELECT count(*) FROM conversation", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            assert!(
                c.execute("DELETE FROM conversation", []).is_err(),
                "it only reads"
            );
            Ok((cache, n))
        })
    });
    for r in futures_util::future::join_all(reads).await {
        assert_eq!(r.unwrap(), Some((-64, 1)));
    }
    assert_eq!(
        most.load(Ordering::SeqCst),
        read::READERS,
        "at most two read at once, and two do"
    );
    assert_eq!(core.chat_readers.free(), read::READERS);
    // A closed file is read as well.
    call(
        core,
        As::Cookie(&s),
        None,
        "PUT",
        "/chat",
        Some(json!({ "on": false })),
        &[],
    )
    .await;
    let n = read::read(core, "p_home", |c| {
        c.query_row("SELECT count(*) FROM message", [], |r| r.get::<_, i64>(0))
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    assert_eq!(n, Some(1));
    assert!(
        !is_open(core, "p_home").await,
        "reading does not open it on the writer"
    );
}

#[tokio::test]
async fn every_open_page_follows_the_switch_on_the_topic_system() {
    use futures_util::SinkExt;
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let mut page = crate::api::tests::events(core, &s).await;
    page.send(tokio_tungstenite::tungstenite::Message::Text(
        json!({ "op": "sub", "topics": ["system"] }).to_string().into(),
    ))
    .await
    .unwrap();
    let first = crate::api::tests::next_json(&mut page).await;
    assert_eq!(first["type"], "state");
    assert!(first["data"].get("chat").is_none(), "{first}");
    call(
        core,
        As::Cookie(&s),
        None,
        "PUT",
        "/chat",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    let on = crate::api::tests::next_json(&mut page).await;
    assert_eq!(
        (&on["topic"], &on["data"]["chat"]),
        (&json!("system"), &json!(true)),
        "{on}"
    );
    call(
        core,
        As::Cookie(&s),
        None,
        "PUT",
        "/chat",
        Some(json!({ "on": false })),
        &[],
    )
    .await;
    let off = crate::api::tests::next_json(&mut page).await;
    assert!(off["data"].get("chat").is_none(), "{off}");
}

#[tokio::test]
async fn two_changes_of_the_settings_that_race_end_in_memory_as_the_disk_says() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    for round in 0..8 {
        let (a, b) = tokio::join!(
            call(
                core,
                As::Cookie(&s),
                None,
                "PUT",
                "/chat",
                Some(json!({ "on": true })),
                &[]
            ),
            call(
                core,
                As::Cookie(&s),
                None,
                "PUT",
                "/chat",
                Some(json!({ "on": false })),
                &[]
            ),
        );
        assert_eq!(
            (a.status, b.status),
            (StatusCode::OK, StatusCode::OK),
            "round {round}"
        );
        let disk: Option<Settings> = core
            .db
            .call(|d| {
                Ok(d.home
                    .query_row("SELECT doc FROM chat_home WHERE home = 'p_home'", [], |r| {
                        r.get::<_, String>(0)
                    })
                    .ok()
                    .and_then(|x| serde_json::from_str(&x).ok()))
            })
            .await
            .unwrap();
        let disk = disk.map(|x| x.on).unwrap_or(false);
        let m = lock(&core.model).chat.on("p_home");
        assert_eq!(m, disk, "round {round}: memory as the disk");
        let open = is_open(core, "p_home").await;
        assert!(!open || disk, "round {round}: a file open only while on");
    }
}
