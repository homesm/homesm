//! What the joined branch answers that its parts did not (the contract's
//! additions of the joining stage): the overview says
//! whether the home is in a conversation and what it hears, search names
//! its writers, the home's settings say a file is kept while chat is off,
//! pictures leave no stored copy, a body too large is `too_large`; a
//! message of the home written after its source went is stored removed at
//! once; a reply to a step's message older than the key is written without
//! it; a direct conversation's people hold its other person removed from
//! the home, gone, in a building also one who left the flat for another;
//! removing a home that keeps chat is refused in the step that
//! would take it, and the end of a move away takes it; from that step
//! to the removal's end, `DELETE`'s and a move away's alike, chat is not
//! turned on there. Erasing the home's chat with chat on and
//! what a trace hides are in `tests_rules.rs`, with the rules.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, now_ms};
use homesm_rules::{MessageKey, MessageReplyTo};
use rusqlite::{Connection, params};
use serde_json::{Value as Json, json};

use super::night;
use super::tests_night::{ask, family, file, say, text};
use super::tests_rights::{House, house};
use super::write::{self, HomeDraft, HomeStored};
use crate::api::tests::{As, call, session};
use crate::core::{Core, lock};

const HOME: &str = "p_home";

fn key() -> String {
    homesm_base::ids::random(32)
        .chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { 'a' })
        .collect()
}

/// The asker's summary of one conversation in the overview.
async fn summary(x: &House, who: &str, cv: &str) -> Json {
    let r = ask(x, who, "GET", "/chat/conversations", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!(cv))
        .cloned()
        .unwrap_or_else(|| panic!("{cv} is not in {}", r.json))
}

#[tokio::test]
async fn the_overview_says_whether_the_home_is_in_a_conversation_and_what_it_hears() {
    let x = house().await;
    let fam = family(&x).await;
    let s = summary(&x, "u_amy", &fam).await;
    assert_eq!(
        (s["home"].clone(), s["home_hears"].clone(), s["pass_on"].clone()),
        (json!(true), json!("mentions"), json!(false)),
        "{s}"
    );
    // A group without the home says nothing of what it hears.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(json!({ "kind": "group", "client_id": key(), "name": "Trip",
            "members": [{ "kind": "person", "id": "u_gran" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let trip = r.json["id"].as_str().unwrap().to_owned();
    let s = summary(&x, "u_gran", &trip).await;
    for k in ["home", "home_hears", "pass_on"] {
        assert!(s.get(k).is_none(), "{k}: {s}");
    }
    // The home added, hearing everything, words passed on: so it says.
    let p = format!("/chat/conversations/{trip}");
    x.put(
        "POST",
        &format!("{p}/members"),
        json!({ "members": [{ "kind": "home" }] }),
    )
    .await;
    x.put(
        "PATCH",
        &p,
        json!({ "home_hears": "everything", "pass_on": true }),
    )
    .await;
    let s = summary(&x, "u_gran", &trip).await;
    assert_eq!(
        (s["home"].clone(), s["home_hears"].clone(), s["pass_on"].clone()),
        (json!(true), json!("everything"), json!(true)),
        "{s}"
    );
    // While chat is off a summary is its id, kind, name and epoch only.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    let s = summary(&x, "u_gran", &trip).await;
    assert!(s.get("home").is_none() && s.get("pass_on").is_none(), "{s}");
}

#[tokio::test]
async fn search_names_its_writers_once_and_those_no_longer_here_by_the_name_kept() {
    let x = house().await;
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "buy milk").await;
    say(&x, "u_ted", &fam, "buy bread").await;
    say(&x, "u_ted", &fam, "buy eggs").await;
    say(&x, "u_mia", &fam, "nothing to find").await;
    let r = ask(&x, "u_mia", "GET", "/chat/search?q=buy", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["results"].as_array().unwrap().len(), 3, "{}", r.json);
    let people = r.json["people"].as_array().unwrap().clone();
    let ids: Vec<&str> = people.iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["u_ted", "u_amy"], "each writer once, newest first");
    assert_eq!(people[0]["name"], json!("ted"));
    assert!(
        people
            .iter()
            .all(|p| p.get("gone").is_none() && p["colour"].is_string())
    );
    // Nothing found: no writers, said all the same.
    let r = ask(&x, "u_mia", "GET", "/chat/search?q=xylophone", None).await;
    assert_eq!(r.json["people"], json!([]), "{}", r.json);
    // Ted is removed; his messages stay under the name the file keeps.
    let r = ask(&x, "u_amy", "DELETE", "/people/u_ted", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = ask(&x, "u_mia", "GET", "/chat/search?q=buy", None).await;
    let people = r.json["people"].as_array().unwrap().clone();
    let ted = people.iter().find(|p| p["id"] == json!("u_ted")).unwrap();
    assert_eq!(
        (ted["name"].clone(), ted["gone"].clone()),
        (json!("ted"), json!(true)),
        "{}",
        r.json
    );
}

#[tokio::test]
async fn the_homes_settings_say_while_chat_is_off_whether_a_chat_file_is_kept() {
    let x = house().await;
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "before").await;
    let r = ask(&x, "u_amy", "PUT", "/chat", Some(json!({ "on": false }))).await;
    assert_eq!(r.json, json!({ "on": false, "kept": true }));
    // To anyone of the home, without opening the file.
    let r = ask(&x, "u_ted", "GET", "/chat", None).await;
    assert_eq!(r.json, json!({ "on": false, "kept": true }));
    assert_eq!(x.core().db.chat_files_open(), 0);
    // Once erased, nothing is kept.
    let r = ask(&x, "u_amy", "POST", "/chat/erase", None).await;
    let at = homesm_base::time::parse_rfc3339(r.json["at"].as_str().unwrap()).unwrap();
    night::run_due(x.core(), HOME, at, night::steady_ms())
        .await
        .unwrap();
    let r = ask(&x, "u_ted", "GET", "/chat", None).await;
    assert_eq!(r.json, json!({ "on": false }));
    let r = ask(&x, "u_amy", "PUT", "/chat", Some(json!({ "on": false }))).await;
    assert_eq!(r.json, json!({ "on": false }));
}

#[tokio::test]
async fn a_body_beyond_what_a_request_carries_is_too_large() {
    let x = house().await;
    // More than any body a request may carry, as JSON.
    let big = json!({ "on": true, "pad": "x".repeat(3 * 1024 * 1024) });
    let r = ask(&x, "u_amy", "PUT", "/chat", Some(big)).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
        "{}",
        r.json
    );
}

#[tokio::test]
async fn a_body_read_as_it_came_beyond_what_a_request_carries_is_too_large_too() {
    let x = house().await;
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "Pin me").await;
    let m = m["id"].as_str().unwrap().to_owned();
    // A route that reads its body itself (a person's picture) refuses one
    // beyond 1 MiB as every route does, in the API's shape, and
    // so does a pin's.
    let big = json!({ "pad": "x".repeat(2 * 1024 * 1024) });
    for path in [
        "/people/u_amy/picture".to_owned(),
        format!("/chat/conversations/{fam}/messages/{m}/pin"),
    ] {
        let r = ask(&x, "u_amy", "PUT", &path, Some(big.clone())).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
            "{path}: {}",
            r.json
        );
    }
    // Within it, the route's own answer: a pin until someone takes it down.
    let r = ask(
        &x,
        "u_amy",
        "PUT",
        &format!("/chat/conversations/{fam}/messages/{m}/pin"),
        Some(json!({})),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
}

#[tokio::test]
async fn a_picture_and_its_small_form_are_served_leaving_no_stored_copy() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let cp = super::tests_pictures::kept(core, "u_amy").await;
    let r = super::tests_pictures::with_picture(core, "u_amy", &fam, &cp).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    for path in [
        format!("/chat/pictures/{cp}"),
        format!("/chat/pictures/{cp}/small"),
    ] {
        let r = super::tests_pictures::get(core, "u_ted", &path).await;
        assert_eq!(r.status, StatusCode::OK, "{path}");
        assert_eq!(r.header("cache-control"), "private, no-store", "{path}");
    }
}

// ------------------------------------------------------------------ the home's messages

/// A message of the home as the rules' side writes it, with a key of its
/// own run: its row.
fn draft(words: &str, source: Option<(&str, &str)>, reply_to: Option<MessageReplyTo>) -> HomeDraft {
    HomeDraft {
        key: MessageKey {
            run: format!("op_run_{}", homesm_base::ids::random(6)),
            step: "say".into(),
            pass: 0,
        },
        conversation: "home".into(),
        parts: text(words),
        mention: None,
        reply_to,
        still: None,
        buttons: Vec::new(),
        wait_until: None,
        quiet: true,
        source: source.map(|(p, m)| (p.to_owned(), m.to_owned())),
        store_by: now_ms() + 8_000,
        saver: Some("u_amy".into()),
    }
}

async fn stored(core: &Arc<Core>, d: HomeDraft) -> super::message::Row {
    match write::submit_home(core, HOME, d).await.unwrap() {
        HomeStored::Stored { row, .. } => *row,
        HomeStored::Nobody => panic!("nobody to write to"),
    }
}

/// A message's number, mark and words as stored.
fn row(c: &Connection, cv: &str, place: i64) -> (i64, Option<Json>, Option<String>, Option<i64>) {
    c.query_row(
        "SELECT rev, removed, parts, source_place FROM message WHERE conversation = ?1 AND place = ?2",
        params![cv, place],
        |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<String>>(1)?
                    .and_then(|s| serde_json::from_str(&s).ok()),
                r.get(2)?,
                r.get(3)?,
            ))
        },
    )
    .unwrap()
}

#[tokio::test]
async fn a_homes_message_written_after_its_source_was_removed_is_stored_removed_with_its_mark() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    // Removed first, then the rule's message holding its words comes.
    let m = say(&x, "u_amy", &fam, "@Home buy milk").await;
    let id = m["id"].as_str().unwrap().to_owned();
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/chat/conversations/{fam}/messages/{id}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let source_mark = r.json["message"]["removed"].clone();
    let removed_at = r.json["message"]["rev"].as_i64().unwrap();
    let h = stored(core, draft("Added: buy milk", Some(("u_amy", &id)), None)).await;
    // The engine is told it is stored: it has its id.
    assert!(h.id.starts_with("m_"));
    let f2 = fam.clone();
    let (rev, mark, parts, source) = file(core, move |c| row(c, &f2, h.place)).await;
    assert_eq!(rev, h.place, "its own number");
    assert!(rev > removed_at);
    assert_eq!(parts, None, "none of the words");
    assert_eq!(source, None);
    let mark = mark.expect("stored removed");
    assert_eq!(
        mark["by"],
        json!({ "kind": "person", "id": "u_amy" }),
        "the source's mark"
    );
    assert!(mark.get("erased").is_none());
    assert_eq!(
        ask(
            &x,
            "u_mia",
            "GET",
            &format!("/chat/conversations/{fam}/messages/{}", h.id),
            None
        )
        .await
        .json["message"]["removed"]["by"],
        source_mark["by"]
    );
    // The other order: written first, it goes when its source does.
    let m = say(&x, "u_amy", &fam, "@Home buy bread").await;
    let id = m["id"].as_str().unwrap().to_owned();
    let h = stored(core, draft("Added: buy bread", Some(("u_amy", &id)), None)).await;
    let f2 = fam.clone();
    assert!(file(core, move |c| row(c, &f2, h.place)).await.1.is_none());
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/chat/conversations/{fam}/messages/{id}"),
        None,
    )
    .await;
    let removed_at = r.json["message"]["rev"].as_i64().unwrap();
    let f2 = fam.clone();
    let (rev, mark, ..) = file(core, move |c| row(c, &f2, h.place)).await;
    assert_eq!((rev, mark.is_some()), (removed_at + 1, true));
}

#[tokio::test]
async fn a_homes_message_written_after_its_source_was_erased_is_stored_erased() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let m = say(&x, "u_mia", &fam, "@Home buy milk").await;
    let id = m["id"].as_str().unwrap().to_owned();
    let r = ask(&x, "u_mia", "DELETE", "/chat/mine", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let op = r.json["id"].as_str().unwrap().to_owned();
    for _ in 0..500 {
        if lock(&core.ops).get(&op).is_some_and(|o| o.is_final()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let h = stored(core, draft("Added: buy milk", Some(("u_mia", &id)), None)).await;
    let f2 = fam.clone();
    let (_, mark, parts, _) = file(core, move |c| row(c, &f2, h.place)).await;
    let mark = mark.expect("stored removed");
    assert_eq!((mark["erased"].clone(), parts), (json!(true), None), "{mark}");
}

#[tokio::test]
async fn a_reply_to_a_steps_message_older_than_its_key_is_written_without_the_reply() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let first = draft("Who hangs up the washing?", None, None);
    let k = first.key.clone();
    let asked = stored(core, first).await;
    // A reply to it while its key holds.
    let mut d = draft("Thank you.", None, Some(MessageReplyTo::Key(k.clone())));
    d.key.run.clone_from(&k.run);
    d.key.step = "thanks".into();
    let r = stored(core, d).await;
    assert_eq!(r.reply_to, Some(asked.place));
    // Written more than 8 days before: no reply, the message all the same.
    let (f2, p) = (fam.clone(), asked.place);
    file(core, move |c| {
        c.execute(
            "UPDATE message SET at = at - ?3 WHERE conversation = ?1 AND place = ?2",
            params![f2, p, 8 * DAY + 1],
        )
        .unwrap();
    })
    .await;
    let mut d = draft("Later.", None, Some(MessageReplyTo::Key(k.clone())));
    d.key.run.clone_from(&k.run);
    d.key.step = "later".into();
    let r = stored(core, d).await;
    assert_eq!(r.reply_to, None, "written without the reply");
    assert_eq!(r.parts, Some(text("Later.")));
}

// ------------------------------------------------------------------ removed people, removed homes

/// The people of a conversation's header by id, with whether they are gone.
fn people_of(header: &Json) -> Vec<(String, bool)> {
    header["people"]
        .as_array()
        .unwrap_or_else(|| panic!("no people in {header}"))
        .iter()
        .map(|p| (p["id"].as_str().unwrap().to_owned(), p["gone"] == json!(true)))
        .collect()
}

#[tokio::test]
async fn a_direct_conversations_people_hold_its_other_person_removed_gone_by_the_name_kept() {
    let x = house().await;
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": "u_gran" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let fam = family(&x).await;
    say(&x, "u_gran", &cv, "Lunch on Sunday?").await;
    let header = |who: &'static str, path: String| {
        let x = &x;
        async move {
            let r = ask(x, who, "GET", &path, None).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            r.json
        }
    };
    let page = format!("/chat/conversations/{cv}");
    let h = header("u_amy", page.clone()).await;
    assert_eq!(
        people_of(&h),
        [("u_amy".to_owned(), false), ("u_gran".to_owned(), false)]
    );
    let r = ask(&x, "u_amy", "DELETE", "/people/u_gran", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    // Its page names her as the overview does: gone, by the name kept.
    let h = header("u_amy", page.clone()).await;
    assert_eq!(
        people_of(&h),
        [("u_amy".to_owned(), false), ("u_gran".to_owned(), true)]
    );
    let gran = h["people"][1].clone();
    assert_eq!(
        (gran["name"].clone(), gran["colour"].is_string()),
        (json!("gran"), true),
        "{h}"
    );
    assert!(
        gran.get("admin").is_none() && gran.get("through").is_none(),
        "{h}"
    );
    assert_eq!(summary(&x, "u_amy", &cv).await["faces"], json!([gran]));
    // It stays only to read, for good: Amy writes nothing more into it.
    assert_eq!(h["read_only"], json!(true), "{h}");
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("{page}/messages"),
        Some(json!({ "client_id": key(), "parts": text("Are you there?") })),
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    // A page of its messages carries the same header, as the state of the
    // topic `chat:<cv>` does (both are `sync::answer`'s).
    let m = header("u_amy", format!("{page}/messages")).await;
    assert_eq!(m["conversation"]["people"], h["people"], "{m}");
    // Nobody removed is among Family's people: only a direct conversation
    // names them.
    let f = header("u_amy", format!("/chat/conversations/{fam}")).await;
    assert!(
        people_of(&f).iter().all(|(id, gone)| id != "u_gran" && !gone),
        "{f}"
    );
}

#[tokio::test]
async fn in_a_building_a_direct_conversation_names_one_who_left_the_flat_gone_by_their_name_now() {
    use crate::api::tests::{As, PASSWORD, call, home, person, session};
    const HERE: Option<&str> = Some("127.0.0.1");
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", crate::model::Rights::administrator()).await;
    let s = session(core, &amy);
    let a = |m: &'static str, p: String, b: Option<Json>| {
        let s = s.clone();
        async move { call(core, As::Cookie(&s), HERE, m, &p, b, &[]).await }
    };
    let r = a(
        "PATCH",
        "/installation".into(),
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut flats = Vec::new();
    for name in ["Flat 1", "Flat 2"] {
        let r = a(
            "POST",
            "/installation/homes".into(),
            Some(json!({ "name": name, "kind": "residence" })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        flats.push(r.json["id"].as_str().unwrap().to_owned());
    }
    let (one, two) = (flats[0].clone(), flats[1].clone());
    // Nina moves into the first flat and runs it.
    let r = a(
        "POST",
        format!("/installation/homes/{one}/invitations"),
        Some(json!({ "name": "Nina" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = call(
        core,
        As::Nobody,
        Some("192.168.1.30"),
        "POST",
        "/invitations/accept",
        Some(json!({ "code": r.json["code"], "user": "nina", "password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let nina = r.cookie.unwrap();
    let at = |p: &str| format!("/homes/{one}/api{p}");
    let n = |m: &'static str, p: String, b: Option<Json>| {
        let nina = nina.clone();
        async move { call(core, As::Cookie(&nina), HERE, m, &p, b, &[]).await }
    };
    // Olga is of both flats.
    let r = n(
        "POST",
        at("/people"),
        Some(json!({ "name": "Olga", "user": "olga", "password": PASSWORD,
            "rights": { "home": "see", "chat": { "level": "full" } } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let olga = r.json["id"].as_str().unwrap().to_owned();
    crate::building::set_member(core, &two, &olga, crate::model::Rights::administrator())
        .await
        .unwrap();
    let r = n("PUT", at("/chat"), Some(json!({ "on": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = n(
        "POST",
        at("/chat/conversations"),
        Some(json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": olga }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let olga_s = session(core, &olga);
    let r = call(
        core,
        As::Cookie(&olga_s),
        HERE,
        "POST",
        &at(&format!("/chat/conversations/{cv}/messages")),
        Some(json!({ "client_id": key(), "parts": text("See you on the stairs") })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // Her membership of the first flat ends; she lives on in the second.
    let r = n("DELETE", at(&format!("/people/{olga}")), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    {
        let m = lock(&core.model);
        assert!(m.people.contains_key(&olga));
        assert!(m.building.membership(&one, &olga).is_none());
        assert!(m.building.membership(&two, &olga).is_some());
    }
    // Renamed since, she is named by her name now in the overview's faces
    // and in the conversation's people, gone in both.
    lock(&core.model).people.get_mut(&olga).unwrap().name = "Olga B.".into();
    let r = n("GET", at("/chat/conversations"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let s = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!(cv))
        .cloned()
        .unwrap();
    let faces = s["faces"].as_array().unwrap();
    assert_eq!(faces.len(), 1, "{s}");
    assert_eq!(
        (&faces[0]["id"], &faces[0]["name"], &faces[0]["gone"]),
        (&json!(olga), &json!("Olga B."), &json!(true)),
        "{s}"
    );
    let r = n("GET", at(&format!("/chat/conversations/{cv}")), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let her = r.json["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == json!(olga))
        .cloned()
        .unwrap_or_else(|| panic!("{}", r.json));
    assert_eq!(
        (her["name"].clone(), her["gone"].clone()),
        (json!("Olga B."), json!(true)),
        "{}",
        r.json
    );
    assert_eq!(people_of(&r.json).len(), 2, "{}", r.json);
}

#[tokio::test]
async fn a_flats_direct_conversation_is_to_read_while_one_is_out_of_the_flat_and_had_again_once_back() {
    use crate::api::tests::{As, PASSWORD, call, home, person, session};
    const HERE: Option<&str> = Some("127.0.0.1");
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", crate::model::Rights::administrator()).await;
    let s = session(core, &amy);
    let r = call(
        core,
        As::Cookie(&s),
        HERE,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut flats = Vec::new();
    for name in ["Flat 1", "Flat 2"] {
        let r = call(
            core,
            As::Cookie(&s),
            HERE,
            "POST",
            "/installation/homes",
            Some(json!({ "name": name, "kind": "residence" })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        flats.push(r.json["id"].as_str().unwrap().to_owned());
    }
    let (flat, other) = (flats[0].clone(), flats[1].clone());
    // Nina moves in and runs the first flat; Olga is a member of it too, and
    // of the second.
    let r = call(
        core,
        As::Cookie(&s),
        HERE,
        "POST",
        &format!("/installation/homes/{flat}/invitations"),
        Some(json!({ "name": "Nina" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = call(
        core,
        As::Nobody,
        Some("192.168.1.30"),
        "POST",
        "/invitations/accept",
        Some(json!({ "code": r.json["code"], "user": "nina", "password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let nina = r.cookie.unwrap();
    let at = |p: &str| format!("/homes/{flat}/api{p}");
    let n = |m: &'static str, p: String, b: Option<Json>| {
        let nina = nina.clone();
        async move { call(core, As::Cookie(&nina), HERE, m, &p, b, &[]).await }
    };
    let rights = json!({ "home": "see", "chat": { "level": "full" } });
    let r = n(
        "POST",
        at("/people"),
        Some(json!({ "name": "Olga", "user": "olga", "password": PASSWORD, "rights": rights })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let olga = r.json["id"].as_str().unwrap().to_owned();
    crate::building::set_member(core, &other, &olga, crate::model::Rights::administrator())
        .await
        .unwrap();
    let r = n("PUT", at("/chat"), Some(json!({ "on": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = n(
        "POST",
        at("/chat/conversations"),
        Some(json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": olga }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let page = at(&format!("/chat/conversations/{cv}"));
    let write = |words: &'static str| {
        n(
            "POST",
            format!("{page}/messages"),
            Some(json!({ "client_id": key(), "parts": text(words) })),
        )
    };
    let r = write("Bins out tonight").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // Olga's membership of the flat ends: Nina reads it and writes nothing
    // into it.
    let r = n("DELETE", at(&format!("/people/{olga}")), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = n("GET", page.clone(), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["read_only"], json!(true), "{}", r.json);
    let r = write("Are you still here?").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    // She is a member of the flat again: in it again, as she was.
    crate::building::set_member(core, &flat, &olga, serde_json::from_value(rights).unwrap())
        .await
        .unwrap();
    crate::groups::changed(core);
    let r = n("GET", page.clone(), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.get("read_only").is_none(), "{}", r.json);
    let people = people_of(&r.json);
    assert_eq!(people.len(), 2, "{}", r.json);
    assert!(people.iter().all(|(_, gone)| !gone), "{}", r.json);
    assert!(people.iter().any(|(id, _)| *id == olga), "{}", r.json);
    let olga_s = session(core, &olga);
    let r = call(
        core,
        As::Cookie(&olga_s),
        HERE,
        "GET",
        &format!("{page}/messages"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.to_string().contains("Bins out tonight"), "{}", r.json);
    let r = write("Welcome back").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
}

#[tokio::test]
async fn removing_a_home_that_keeps_chat_is_refused_in_the_step_that_takes_it_and_a_move_away_takes_it() {
    use super::gone::Kept;
    let x = house().await;
    let core = x.core();
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Shed" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let shed = r.json["id"].as_str().unwrap().to_owned();
    // Chat turned on after DELETE's first check found none: the removal's
    // own step refuses it, and nothing of the home or its chat goes.
    let r = ask(
        &x,
        "u_amy",
        "PUT",
        &format!("/homes/{shed}/api/chat"),
        Some(json!({ "on": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/homes/{shed}/api/automation/routines"),
        Some(
            json!({ "format": 1, "type": "routine", "id": "tidy", "name": "Tidy",
            "steps": [{ "id": "wait", "do": "delay", "for": { "duration": "PT1S" } }] }),
        ),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let dir = crate::db::chat_dir(&x.h.dir, &shed).unwrap();
    let e = crate::installation::remove_empty(core, "u_amy", &shed, Kept::Refused)
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.code),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        e.message
    );
    assert!(dir.join("chat.db").is_file(), "the chat stays");
    {
        let m = lock(&core.model);
        assert!(m.is_home(&shed), "the home stays");
        assert!(m.chat.on(&shed), "chat stays on");
    }
    assert!(
        lock(&core.auto)
            .get(&shed, homesm_rules::DocKind::Routine, "tidy")
            .is_some(),
        "its documents stay"
    );
    let r = ask(&x, "u_amy", "GET", &format!("/homes/{shed}/api/chat"), None).await;
    assert_eq!(r.json["on"], json!(true), "{}", r.json);
    // Once its chat is erased, with its 7 days, it is removed so, the
    // settings of its chat with it.
    let at = |p: &str| format!("/homes/{shed}/api{p}");
    let r = ask(&x, "u_amy", "PUT", &at("/chat"), Some(json!({ "on": false }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(&x, "u_amy", "POST", &at("/chat/erase"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    super::erase::run_home(core, &shed, now_ms() + 8 * DAY)
        .await
        .unwrap();
    assert!(!dir.join("chat.db").exists());
    assert!(lock(&core.model).chat.settings(&shed).is_some());
    crate::installation::remove_empty(core, "u_amy", &shed, Kept::Refused)
        .await
        .unwrap();
    {
        let m = lock(&core.model);
        assert!(!m.is_home(&shed));
        assert!(m.chat.settings(&shed).is_none());
    }
    // A home that keeps chat at the end of a move away (turned on again
    // while it ran) has it taken with it.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Barn" })),
    )
    .await;
    let barn = r.json["id"].as_str().unwrap().to_owned();
    let r = ask(
        &x,
        "u_amy",
        "PUT",
        &format!("/homes/{barn}/api/chat"),
        Some(json!({ "on": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let dir = crate::db::chat_dir(&x.h.dir, &barn).unwrap();
    assert!(dir.join("chat.db").is_file());
    let shed = barn;
    // The end of a move away still takes the chat with the home.
    crate::installation::remove_empty(core, "u_amy", &shed, Kept::Taken)
        .await
        .unwrap();
    assert!(!dir.exists(), "its chat went with it");
    let m = lock(&core.model);
    assert!(!m.is_home(&shed));
    assert!(m.chat.settings(&shed).is_none());
}

#[tokio::test]
async fn a_message_written_at_a_wall_panel_as_someone_chosen_counts_as_read_for_them() {
    let x = house().await;
    let fam = family(&x).await;
    let p = x.put("POST", "/panels", json!({ "name": "Kitchen" })).await;
    let panel = p["id"].as_str().unwrap().to_owned();
    x.put("PUT", &format!("/panels/{panel}/pin"), json!({ "pin": "4711" }))
        .await;
    // Amy's sign-in at the kitchen's panel, Ted chosen under "Who is
    // writing?", mentioning Ted and Mia.
    let parts = |words: &str| {
        json!([
            { "kind": "person", "person": "u_ted" },
            { "kind": "person", "person": "u_mia" },
            { "kind": "text", "text": words }
        ])
    };
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{fam}/messages"),
        Some(
            json!({ "client_id": key(), "parts": parts(" milk is in the fridge"),
            "via": { "panel": panel, "as": "u_ted" } }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let m = r.json["message"].clone();
    let counts = |s: Json| (s["unread"].clone(), s["mentions"].clone());
    // The person chosen: it shows them as its writer, so it is neither
    // unread nor a mention for them; nor for the sign-in's person.
    assert_eq!(counts(summary(&x, "u_ted", &fam).await), (json!(0), json!(0)));
    assert_eq!(counts(summary(&x, "u_amy", &fam).await), (json!(0), json!(0)));
    // Anyone else counts it, and their mention.
    assert_eq!(counts(summary(&x, "u_mia", &fam).await), (json!(1), json!(1)));
    let (fam2, place) = (fam.clone(), m["place"].as_i64().unwrap());
    let mentioned = move |c: &Connection| -> Vec<String> {
        let mut st = c
            .prepare("SELECT person FROM mention WHERE conversation = ?1 AND place = ?2 ORDER BY person")
            .unwrap();
        st.query_map(params![fam2, place], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let m2 = mentioned.clone();
    assert_eq!(file(x.core(), move |c| m2(c)).await, ["u_mia"]);
    // An edit there within its 5 minutes keeps the person chosen out of its
    // mentions too.
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &format!(
            "/chat/conversations/{fam}/messages/{}?panel={panel}",
            m["id"].as_str().unwrap()
        ),
        Some(json!({ "parts": parts(" milk is gone"), "wording": m["wording"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(file(x.core(), move |c| mentioned(c)).await, ["u_mia"]);
    assert_eq!(counts(summary(&x, "u_ted", &fam).await), (json!(0), json!(0)));
    // A message of Amy's own, not at a panel, is Ted's to read as before.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{fam}/messages"),
        Some(json!({ "client_id": key(), "parts": parts(" dinner at six") })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(counts(summary(&x, "u_ted", &fam).await), (json!(1), json!(1)));
    assert_eq!(counts(summary(&x, "u_mia", &fam).await), (json!(2), json!(2)));
}

#[tokio::test]
async fn a_home_being_removed_turns_no_chat_on_and_its_removal_refused_names_chat() {
    use super::gone::{self, Kept, Removing};
    let x = house().await;
    let core = x.core();
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Shed" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let shed = r.json["id"].as_str().unwrap().to_owned();
    let at = |p: &str| format!("/homes/{shed}/api{p}");
    let marked = |h: &str| lock(&core.model).chat.removing.contains(h);
    let file = crate::db::chat_dir(&x.h.dir, &shed).unwrap().join("chat.db");
    // The test makes the order: the removal's mark set, chat
    // turned on then is refused and makes no file; another home's chat and
    // turning it off are not touched.
    let mark = Removing::mark(core, &shed);
    assert!(marked(&shed));
    let r = ask(&x, "u_amy", "PUT", &at("/chat"), Some(json!({ "on": true }))).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert_eq!(r.json["error"]["code"], json!("conflict"), "{}", r.json);
    assert!(!file.exists(), "no chat file is made");
    assert!(!lock(&core.model).chat.on(&shed));
    let r = ask(&x, "u_amy", "PUT", &at("/chat"), Some(json!({ "on": false }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(&x, "u_amy", "PUT", "/chat", Some(json!({ "on": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "another home: {}", r.json);
    // The mark cleared, chat is turned on there.
    drop(mark);
    assert!(!marked(&shed));
    let r = ask(&x, "u_amy", "PUT", &at("/chat"), Some(json!({ "on": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(file.is_file());
    // Removing it now is refused with the field `/chat`, at once and
    // in the removal's own step, and the mark goes on that path too.
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/installation/homes/{shed}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert_eq!(
        (r.json["error"]["code"].clone(), r.json["error"]["field"].clone()),
        (json!("conflict"), json!("/chat")),
        "{}",
        r.json
    );
    let e = crate::installation::remove_empty(core, "u_amy", &shed, Kept::Refused)
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.code, e.field.as_deref()),
        (StatusCode::CONFLICT, "conflict", Some("/chat"))
    );
    assert!(!marked(&shed), "the mark goes when the removal fails");
    assert!(file.is_file(), "the chat stays");
    // A second removal at once leaves the mark to the first; only a home of
    // the installation is marked, so the marks are at most its homes.
    let first = Removing::mark(core, &shed);
    drop(Removing::mark(core, &shed));
    assert!(marked(&shed));
    drop(first);
    assert!(!marked(&shed));
    drop(Removing::mark(core, "p_nowhere"));
    assert!(lock(&core.model).chat.removing.is_empty());
    // Erased with its 7 days, the home is removed; the mark is gone, and no
    // chat is turned on for a home that is no more.
    let r = ask(&x, "u_amy", "PUT", &at("/chat"), Some(json!({ "on": false }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(&x, "u_amy", "POST", &at("/chat/erase"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    super::erase::run_home(core, &shed, now_ms() + 8 * DAY)
        .await
        .unwrap();
    crate::installation::remove_empty(core, "u_amy", &shed, Kept::Refused)
        .await
        .unwrap();
    let m = lock(&core.model);
    assert!(!m.is_home(&shed));
    assert!(m.chat.removing.is_empty());
    assert!(gone::being_removed(&m, &shed));
    assert!(!gone::being_removed(&m, HOME));
}

#[tokio::test]
async fn chat_turned_on_behind_a_removals_chat_step_is_refused_and_no_file_is_left() {
    use super::gone::Kept;
    let x = house().await;
    let core = x.core().clone();
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Barn" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let barn = r.json["id"].as_str().unwrap().to_owned();
    let dir = crate::db::chat_dir(&x.h.dir, &barn).unwrap();
    // The writer held, so that the test makes the order: the removal's
    // chat step reaches it first, then a request to turn chat on.
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let c = core.clone();
    let held = tokio::spawn(async move {
        c.db.call(move |_| {
            let _ = wait.recv();
            Ok(())
        })
        .await
    });
    let (c, b) = (core.clone(), barn.clone());
    let removal =
        tokio::spawn(async move { crate::installation::remove_empty(&c, "u_amy", &b, Kept::Refused).await });
    tokio::task::yield_now().await;
    assert!(
        lock(&core.model).chat.removing.contains(&barn),
        "marked from its chat step on"
    );
    let (c, s, path) = (
        core.clone(),
        session(&core, "u_amy"),
        format!("/homes/{barn}/api/chat"),
    );
    let turn_on = tokio::spawn(async move {
        let r = call(
            &c,
            As::Cookie(&s),
            Some("127.0.0.1"),
            "PUT",
            &path,
            Some(json!({ "on": true })),
            &[],
        )
        .await;
        (r.status, r.json)
    });
    tokio::task::yield_now().await;
    go.send(()).unwrap();
    held.await.unwrap().unwrap();
    removal.await.unwrap().unwrap();
    let (status, body) = turn_on.await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], json!("conflict"), "{body}");
    let m = lock(&core.model);
    assert!(!m.is_home(&barn));
    assert!(m.chat.settings(&barn).is_none());
    assert!(m.chat.removing.is_empty(), "the mark went at the end");
    assert!(!dir.exists(), "no chat is left for a home that is no more");
}

/// The end of a move away (`installation::remove_empty` with
/// `Kept::Taken`, as `moving/away.rs` ends) started and held on the writer
/// at its chat step, so that the test makes the order: the
/// writer held once, the removal's step that takes its documents waits
/// behind it, and is seen unmarked there; held again behind that step, the
/// removal goes on to its chat step, which waits behind the second hold.
/// The removal, the sender that lets the second hold go, and that hold.
async fn a_move_aways_end_held_at_its_chat_step(
    core: &Arc<Core>,
    home: &str,
) -> (
    tokio::task::JoinHandle<Result<(), crate::api::ApiError>>,
    std::sync::mpsc::Sender<()>,
    tokio::task::JoinHandle<Result<(), String>>,
) {
    use super::gone::Kept;
    let hold = |wait: std::sync::mpsc::Receiver<()>, at: Option<tokio::sync::oneshot::Sender<()>>| {
        let c = core.clone();
        tokio::spawn(async move {
            c.db.call(move |_| {
                if let Some(at) = at {
                    let _ = at.send(());
                }
                let _ = wait.recv();
                Ok(())
            })
            .await
        })
    };
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let first = hold(wait, None);
    tokio::task::yield_now().await;
    let (c, h) = (core.clone(), home.to_owned());
    let removal =
        tokio::spawn(async move { crate::installation::remove_empty(&c, "u_amy", &h, Kept::Taken).await });
    tokio::task::yield_now().await;
    assert!(
        !lock(&core.model).chat.removing.contains(home),
        "not marked while its documents go"
    );
    let (go2, wait2) = std::sync::mpsc::channel::<()>();
    let (at, reached) = tokio::sync::oneshot::channel::<()>();
    let second = hold(wait2, Some(at));
    tokio::task::yield_now().await;
    go.send(()).unwrap();
    // The second hold has begun, so the documents' step is done; the
    // removal, woken before it, goes on to its chat step at the next turn.
    reached.await.unwrap();
    first.await.unwrap().unwrap();
    tokio::task::yield_now().await;
    (removal, go2, second)
}

#[tokio::test]
async fn chat_turned_on_behind_a_move_aways_chat_step_is_refused_and_no_file_is_left() {
    let x = house().await;
    let core = x.core().clone();
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Barn" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let barn = r.json["id"].as_str().unwrap().to_owned();
    let dir = crate::db::chat_dir(&x.h.dir, &barn).unwrap();
    let marked = |h: &str| lock(&core.model).chat.removing.contains(h);
    // At the end of a move away the home is marked just before the chat
    // step that takes its file, and a request to turn chat on that reaches
    // the writer behind that step, while the home is still there, is
    // refused.
    let (removal, go, held) = a_move_aways_end_held_at_its_chat_step(&core, &barn).await;
    assert!(marked(&barn), "marked from its chat step on");
    let (c, s, path) = (
        core.clone(),
        session(&core, "u_amy"),
        format!("/homes/{barn}/api/chat"),
    );
    let turn_on = tokio::spawn(async move {
        let r = call(
            &c,
            As::Cookie(&s),
            Some("127.0.0.1"),
            "PUT",
            &path,
            Some(json!({ "on": true })),
            &[],
        )
        .await;
        (r.status, r.json)
    });
    tokio::task::yield_now().await;
    go.send(()).unwrap();
    held.await.unwrap().unwrap();
    removal.await.unwrap().unwrap();
    let (status, body) = turn_on.await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], json!("conflict"), "{body}");
    {
        let m = lock(&core.model);
        assert!(!m.is_home(&barn));
        assert!(m.chat.settings(&barn).is_none());
        assert!(m.chat.removing.is_empty(), "the mark went at the end");
    }
    assert!(!dir.exists(), "no chat is left for a home that is no more");
    // A move's end given up at its chat step takes its mark away too.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Shed" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let shed = r.json["id"].as_str().unwrap().to_owned();
    let (removal, go, held) = a_move_aways_end_held_at_its_chat_step(&core, &shed).await;
    assert!(marked(&shed));
    removal.abort();
    assert!(removal.await.unwrap_err().is_cancelled());
    assert!(!marked(&shed), "the mark goes when the removal is given up");
    go.send(()).unwrap();
    held.await.unwrap().unwrap();
    assert!(lock(&core.model).chat.removing.is_empty());
}

// ------------------------------------------------------------------ the switch

/// Holds the core's writer until the sender is used: what reaches it
/// meanwhile waits behind, in the order it came. The sender, and the hold.
pub(super) async fn hold_writer(
    core: &Arc<Core>,
) -> (
    std::sync::mpsc::Sender<()>,
    tokio::task::JoinHandle<Result<(), String>>,
) {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (at, reached) = tokio::sync::oneshot::channel::<()>();
    let c = core.clone();
    let held = tokio::spawn(async move {
        c.db.call(move |_| {
            let _ = at.send(());
            let _ = wait.recv();
            Ok(())
        })
        .await
    });
    reached.await.unwrap();
    (go, held)
}

/// Waits until `n` steps wait for the writer behind its hold.
pub(super) async fn behind(core: &Core, n: usize) {
    for _ in 0..1_000 {
        if core.db.waiting() >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("{n} steps never reached the writer");
}

/// A step for the writer that tells `ran` once the writer reached it, so
/// that a test on the runtime's one thread can wait there, without letting
/// any task of the runtime go on, until the writer ran every step before it.
pub(super) fn mark_writer(
    core: &Arc<Core>,
) -> (
    std::sync::mpsc::Receiver<()>,
    tokio::task::JoinHandle<Result<(), String>>,
) {
    let (past, ran) = std::sync::mpsc::channel::<()>();
    let c = core.clone();
    let after = tokio::spawn(async move {
        c.db.call(move |_| {
            let _ = past.send(());
            Ok(())
        })
        .await
    });
    (ran, after)
}

/// A request of `who`'s session through the API, in a task of its own:
/// its status and body. The session is one used just now, whose use is not
/// written again, so that the request's own step is the only one it gives
/// the writer.
pub(super) fn request(
    core: &Arc<Core>,
    who: &str,
    method: &'static str,
    path: String,
    body: Option<Json>,
) -> tokio::task::JoinHandle<(StatusCode, Json)> {
    let (c, s) = (core.clone(), session(core, who));
    for t in lock(&core.tokens).values_mut() {
        t.last_used = Some(now_ms());
    }
    tokio::spawn(async move {
        let r = call(&c, As::Cookie(&s), Some("127.0.0.1"), method, &path, body, &[]).await;
        (r.status, r.json)
    })
}

/// Rows of a table in the home's chat file, read from the disk without
/// opening it on the writer.
fn rows(dir: &std::path::Path, sql: &str) -> i64 {
    let c = crate::db::open_read(&crate::db::chat_path(dir, HOME).unwrap()).unwrap();
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// Whether the home's chat file is open on the writer.
async fn open_now(core: &Arc<Core>) -> bool {
    core.db.call(|d| Ok(d.chat_is_open(HOME))).await.unwrap()
}

/// A message and a read mark whose routes looked at chat while it was on,
/// and whose steps reach the writer behind the step that turns it off,
/// write nothing and open nothing: `chat_off`.
#[tokio::test]
async fn a_message_or_a_read_mark_behind_the_switch_writes_nothing_while_chat_is_off() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    let first = say(&x, "u_ted", &fam, "Before").await;
    let epoch = ask(&x, "u_amy", "GET", "/chat", None).await.json["epoch"].clone();
    let messages = "SELECT count(*) FROM message WHERE kind = 'text'";
    let steps: [(&str, String, Json); 2] = [
        (
            "message",
            format!("/chat/conversations/{fam}/messages"),
            json!({ "client_id": key(), "parts": text("After") }),
        ),
        (
            "read mark",
            format!("/chat/conversations/{fam}/read"),
            json!({ "seq": first["place"], "epoch": epoch }),
        ),
    ];
    for (what, path, body) in steps {
        x.put("PUT", "/chat", json!({ "on": true })).await;
        let (go, held) = hold_writer(&core).await;
        let off = request(
            &core,
            "u_amy",
            "PUT",
            "/chat".into(),
            Some(json!({ "on": false })),
        );
        behind(&core, 1).await;
        let step = request(&core, "u_amy", "POST", path, Some(body));
        behind(&core, 2).await;
        go.send(()).unwrap();
        held.await.unwrap().unwrap();
        let (status, json) = off.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{json}");
        let (status, json) = step.await.unwrap();
        assert_eq!(
            (status, json["error"]["code"].clone()),
            (StatusCode::CONFLICT, json!("chat_off")),
            "{what}: {json}"
        );
        assert!(!open_now(&core).await, "{what}: the file stays closed");
    }
    assert_eq!(rows(&x.h.dir, messages), 1, "nothing stored while off");
}

/// An edit that newly mentions someone, and the step that turns chat off
/// right behind the edit's own on the writer, before the edit's alert is
/// given over: the work is noted in the edit's step, so the switch clears
/// it as it closes the file, and a start with chat on again does not
/// alert a second time.
#[tokio::test]
async fn a_switch_right_behind_an_edits_step_clears_its_work_as_the_file_closes() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "Milk").await;
    let id = m["id"].as_str().unwrap().to_owned();
    // The message's own work is cleared on the disk first: its clearing,
    // held until then, would clear the edit's too as the file closes.
    super::idle::minute(&core, now_ms()).await;
    let left = format!("SELECT count(*) FROM message WHERE conversation = '{fam}' AND todo IS NOT NULL");
    assert_eq!(rows(&x.h.dir, &left), 0);
    let (go, held) = hold_writer(&core).await;
    let edit = request(
        &core,
        "u_amy",
        "PATCH",
        format!("/chat/conversations/{fam}/messages/{id}"),
        Some(
            json!({ "parts": [{ "kind": "text", "text": "Milk " }, { "kind": "person", "person": "u_ted" }],
            "wording": m["wording"] }),
        ),
    );
    behind(&core, 1).await;
    let off = request(
        &core,
        "u_amy",
        "PUT",
        "/chat".into(),
        Some(json!({ "on": false })),
    );
    behind(&core, 2).await;
    let (ran, after) = mark_writer(&core);
    behind(&core, 3).await;
    go.send(()).unwrap();
    // The test's runtime has one thread, held here: the edit cannot give its
    // work over before the writer ran the switch.
    ran.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    held.await.unwrap().unwrap();
    after.await.unwrap().unwrap();
    assert_eq!(off.await.unwrap().0, StatusCode::OK);
    let (status, json) = edit.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(!open_now(&core).await, "no file opens while chat is off");
    assert_eq!(rows(&x.h.dir, &left), 0, "cleared as the file closed");
}

/// At start, the step that reads a message's work to hand it over, and the
/// step that turns chat off right behind it on the writer, before that work
/// is given: the work is noted in the reading step, so the switch clears it
/// as it closes the file, and a later start does not hand it over a
/// second time.
#[tokio::test]
async fn a_switch_right_behind_the_starts_step_clears_its_work_as_the_file_closes() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Milk").await;
    // Left to do, as after a stop before it was cleared.
    let fam2 = fam.clone();
    file(&core, move |c| {
        c.execute(
            "UPDATE message SET todo = '{\"alert\":true}' WHERE conversation = ?1 AND kind = 'text'",
            [&fam2],
        )
        .unwrap()
    })
    .await;
    let left = format!("SELECT count(*) FROM message WHERE conversation = '{fam}' AND todo IS NOT NULL");
    assert_eq!(rows(&x.h.dir, &left), 1);
    let (go, held) = hold_writer(&core).await;
    let c = core.clone();
    let start = tokio::spawn(async move { super::todo::at_start(&c, now_ms() + 60_000).await });
    // Its first step, what is left, and a second hold behind it.
    behind(&core, 1).await;
    let c = core.clone();
    let second = tokio::spawn(async move { hold_writer(&c).await });
    behind(&core, 2).await;
    go.send(()).unwrap();
    held.await.unwrap().unwrap();
    let (go, held) = second.await.unwrap();
    // Its second step, the messages read whole to be handed over.
    behind(&core, 1).await;
    let off = request(
        &core,
        "u_amy",
        "PUT",
        "/chat".into(),
        Some(json!({ "on": false })),
    );
    behind(&core, 2).await;
    let (ran, after) = mark_writer(&core);
    behind(&core, 3).await;
    go.send(()).unwrap();
    // The test's runtime has one thread, held here: the start cannot give
    // the work over before the writer ran the switch.
    ran.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    held.await.unwrap().unwrap();
    after.await.unwrap().unwrap();
    assert_eq!(off.await.unwrap().0, StatusCode::OK);
    start.await.unwrap();
    assert!(!open_now(&core).await, "no file opens while chat is off");
    assert_eq!(rows(&x.h.dir, &left), 0, "cleared as the file closed");
}

/// Why each chat alert a connection was given for a message alerts, and
/// nothing more waits for it after.
fn alerts_for(side: &super::live::Side, id: &str) -> Vec<Json> {
    side.drain()
        .0
        .iter()
        .map(|f| serde_json::from_str::<Json>(f).unwrap())
        .filter(|v| v["type"] == json!("chat_alert") && v["data"]["message"] == json!(id))
        .map(|v| v["data"]["why"].clone())
        .collect()
}

/// An edit of `m` that newly mentions Mia.
fn mention_mia(m: &Json) -> Json {
    json!({ "parts": [{ "kind": "text", "text": "Milk " }, { "kind": "person", "person": "u_mia" }],
        "wording": m["wording"] })
}

/// An edit that newly mentions someone, whose read after its step fails:
/// the work its step noted is still given over before the error goes back,
/// so the person it newly mentions is alerted, and the work is cleared after
/// as any edit's is; neither left to a switch's close to clear unseen nor to
/// the next start.
#[tokio::test]
async fn an_edits_new_mention_is_given_over_when_the_read_after_its_step_fails() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "Milk").await;
    let id = m["id"].as_str().unwrap().to_owned();
    // The message's own work is cleared on the disk first.
    super::idle::minute(&core, now_ms()).await;
    let left = format!("SELECT count(*) FROM message WHERE conversation = '{fam}' AND todo IS NOT NULL");
    assert_eq!(rows(&x.h.dir, &left), 0);
    let mia = core.chat_live.join("u_mia", HOME, None, false);
    *super::change::FAIL_DONE.lock().unwrap() = Some(fam.clone());
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &format!("/chat/conversations/{fam}/messages/{id}"),
        Some(mention_mia(&m)),
    )
    .await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
    assert_eq!(*super::change::FAIL_DONE.lock().unwrap(), None, "the read failed");
    let edited = format!(
        "SELECT count(*) FROM mention WHERE conversation = '{fam}' AND person = 'u_mia' AND place = {}",
        m["place"]
    );
    assert_eq!(rows(&x.h.dir, &edited), 1, "the edit's step is on the disk");
    assert_eq!(alerts_for(&mia, &id), [json!("mention")], "given over");
    // Cleared after, as any edit's work: nothing is left noted for a switch
    // or to do at a start.
    assert!(
        lock(&core.model)
            .chat
            .homes
            .get(HOME)
            .is_some_and(|h| h.given.is_empty())
    );
    super::idle::minute(&core, now_ms()).await;
    assert_eq!(rows(&x.h.dir, &left), 0, "cleared once given over");
    core.chat_live.leave(mia.id);
}

/// An edit that newly mentions someone, whose read of the row it leaves
/// fails: that read is in the edit's own step, which is taken back whole, so
/// no edit is stored whose work is neither given nor noted; the edit sent
/// again is stored and alerts.
#[tokio::test]
async fn an_edit_whose_read_of_its_row_fails_is_taken_back_whole() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "Milk").await;
    let id = m["id"].as_str().unwrap().to_owned();
    super::idle::minute(&core, now_ms()).await;
    let left = format!("SELECT count(*) FROM message WHERE conversation = '{fam}' AND todo IS NOT NULL");
    assert_eq!(rows(&x.h.dir, &left), 0);
    let mia = core.chat_live.join("u_mia", HOME, None, false);
    let path = format!("/chat/conversations/{fam}/messages/{id}");
    *super::change::FAIL_EDITED.lock().unwrap() = Some(fam.clone());
    let r = ask(&x, "u_amy", "PATCH", &path, Some(mention_mia(&m))).await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
    assert_eq!(
        *super::change::FAIL_EDITED.lock().unwrap(),
        None,
        "the read failed"
    );
    let edited = format!(
        "SELECT count(*) FROM mention WHERE conversation = '{fam}' AND person = 'u_mia' AND place = {}",
        m["place"]
    );
    assert_eq!(rows(&x.h.dir, &edited), 0, "the edit's step is taken back");
    assert_eq!(rows(&x.h.dir, &left), 0, "no work is left unseen on the disk");
    assert_eq!(alerts_for(&mia, &id), Vec::<Json>::new());
    let r = ask(&x, "u_amy", "PATCH", &path, Some(mention_mia(&m))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(alerts_for(&mia, &id), [json!("mention")], "sent again, it alerts");
    core.chat_live.leave(mia.id);
}

/// A message's clearing that waits on the writer for the minute, an edit of
/// that message newly mentioning someone, the minute writing the clearing
/// right behind the edit's step, and a crash before the edit gives its work
/// over: the clearing takes only the work written before it, so the edit's
/// stays on the disk and is handed over at the next start, never lost.
#[tokio::test]
async fn a_messages_clearing_written_behind_an_edit_leaves_the_edits_work_to_the_next_start() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "Milk").await;
    let id = m["id"].as_str().unwrap().to_owned();
    // The message's work was given and its clearing reached the writer,
    // which holds it for the minute.
    core.db.call(|_| Ok(())).await.unwrap();
    assert!(
        lock(&core.model)
            .chat
            .homes
            .get(HOME)
            .is_some_and(|h| h.given.is_empty())
    );
    let left = format!("SELECT count(*) FROM message WHERE conversation = '{fam}' AND todo IS NOT NULL");
    assert_eq!(rows(&x.h.dir, &left), 1, "the clearing waits");
    let mia = core.chat_live.join("u_mia", HOME, None, false);
    let (go, held) = hold_writer(&core).await;
    let edit = request(
        &core,
        "u_amy",
        "PATCH",
        format!("/chat/conversations/{fam}/messages/{id}"),
        Some(mention_mia(&m)),
    );
    behind(&core, 1).await;
    let c = core.clone();
    let minute = tokio::spawn(async move { super::idle::minute(&c, now_ms()).await });
    behind(&core, 2).await;
    let (ran, after) = mark_writer(&core);
    behind(&core, 3).await;
    go.send(()).unwrap();
    // The test's runtime has one thread, held here until the writer ran the
    // edit's step and the minute: the edit has not given its work over.
    ran.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    // The crash: the edit goes no further.
    edit.abort();
    held.await.unwrap().unwrap();
    after.await.unwrap().unwrap();
    minute.await.unwrap();
    assert!(edit.await.unwrap_err().is_cancelled());
    assert_eq!(alerts_for(&mia, &id), Vec::<Json>::new(), "nothing given yet");
    assert_eq!(rows(&x.h.dir, &left), 1, "the edit's work is still on the disk");
    let own = format!(
        "SELECT count(*) FROM message WHERE conversation = '{fam}' AND todo = '{{\"alert\":[\"u_mia\"]}}'"
    );
    assert_eq!(
        rows(&x.h.dir, &own),
        1,
        "the edit's own work alone: the message's was handed over"
    );
    // What a crash loses: what the writer held with the file and the notes.
    lock(&core.model).chat.homes.get_mut(HOME).unwrap().given.clear();
    file(&core, |_| ()).await;
    // The next start hands it over, and it is cleared after.
    super::todo::at_start(&core, now_ms() + 60_000).await;
    assert_eq!(alerts_for(&mia, &id), [json!("mention")]);
    super::idle::minute(&core, now_ms()).await;
    assert_eq!(rows(&x.h.dir, &left), 0, "cleared once handed over");
    core.chat_live.leave(mia.id);
}

/// An edit that newly mentions nobody, while a message's clearing waits on
/// the writer for the minute: the message's work was handed over and the
/// edit adds none, so nothing is left to do, neither before the minute nor
/// after it, and a start hands nothing over a second time.
#[tokio::test]
async fn an_edit_newly_mentioning_nobody_while_a_messages_clearing_waits_leaves_nothing_to_do() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "Milk").await;
    let id = m["id"].as_str().unwrap().to_owned();
    core.db.call(|_| Ok(())).await.unwrap();
    let left = format!("SELECT count(*) FROM message WHERE conversation = '{fam}' AND todo IS NOT NULL");
    assert_eq!(rows(&x.h.dir, &left), 1, "the clearing waits");
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &format!("/chat/conversations/{fam}/messages/{id}"),
        Some(json!({ "parts": text("Milk, two"), "wording": m["wording"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(rows(&x.h.dir, &left), 0, "the edit writes none");
    super::idle::minute(&core, now_ms()).await;
    assert_eq!(rows(&x.h.dir, &left), 0);
}

/// What the bus told of conversation `cv` for `who`, frame by frame: the
/// changes the writer made for the connections that hold it.
fn told_to(
    rx: &mut tokio::sync::broadcast::Receiver<Arc<crate::events::Event>>,
    cv: &str,
    who: &str,
) -> Vec<Json> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let crate::events::Topic::Chat(c) = &ev.topic
            && c.conversation == cv
            && let Some(f) = c.frame_for(who)
        {
            out.push(serde_json::from_str::<Json>(&f.text).unwrap());
        }
    }
    out
}

/// A reaction and a pin whose step is on the disk and whose read for the
/// answer fails after it: the asker is answered with the fault, and the
/// change is still told live for another connection that holds the
/// conversation, as the rules still follow it, before the error goes back.
#[tokio::test]
async fn a_change_whose_answer_cannot_be_read_after_its_step_is_still_told_live() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "Milk").await;
    let id = m["id"].as_str().unwrap().to_owned();
    // Mia's other device holds Family, its state read.
    let mia = core.chat_live.join("u_mia", HOME, None, false);
    mia.with(|st| st.open.insert(fam.clone(), 3));
    let mut bus = core.bus.subscribe();
    let path = format!("/chat/conversations/{fam}/messages/{id}");
    // A reaction.
    *super::change::FAIL_DONE.lock().unwrap() = Some(fam.clone());
    let r = ask(
        &x,
        "u_amy",
        "PUT",
        &format!("{path}/reactions"),
        Some(json!({ "emoji": "👍" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
    assert_eq!(*super::change::FAIL_DONE.lock().unwrap(), None, "the read failed");
    let told = told_to(&mut bus, &fam, "u_mia");
    assert_eq!(told.len(), 1, "told live once: {told:?}");
    assert_eq!(told[0]["topic"], json!(format!("chat:{fam}")));
    assert_eq!(
        told[0]["data"]["message"]["reactions"][0]["emoji"],
        json!("👍"),
        "{}",
        told[0]
    );
    // A pin until tonight: told live with the conversation's pins, and
    // chat's timer knows its end.
    let pin_end = || lock(&core.model).chat.homes.get(HOME).and_then(|h| h.night.pin);
    assert_eq!(pin_end(), None);
    *super::change::FAIL_DONE.lock().unwrap() = Some(fam.clone());
    let r = ask(
        &x,
        "u_amy",
        "PUT",
        &format!("{path}/pin"),
        Some(json!({ "until": "tonight" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
    assert_eq!(*super::change::FAIL_DONE.lock().unwrap(), None, "the read failed");
    let told = told_to(&mut bus, &fam, "u_mia");
    assert!(
        told.iter()
            .any(|v| v["data"]["conversation"]["pins"][0]["message"] == json!(id)),
        "the pin is told live: {told:?}"
    );
    assert!(pin_end().is_some_and(|t| t > now_ms()), "the timer knows its end");
    // Read again, both are stored as told.
    let again = ask(&x, "u_mia", "GET", &path, None).await;
    assert_eq!(again.json["message"]["reactions"][0]["emoji"], json!("👍"));
    core.chat_live.leave(mia.id);
}

/// A picture whose upload was let in while chat was on, and whose row
/// reaches the writer behind the step that turns it off, is not kept.
#[tokio::test]
async fn a_pictures_row_behind_the_switch_is_not_written_while_chat_is_off() {
    use super::scan::tests::webp;
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Before").await;
    let (go, held) = hold_writer(&core).await;
    let c = core.clone();
    let upload = tokio::spawn(async move {
        super::tests_pictures::upload(&c, "u_amy", &webp(1600, 1200), &webp(320, 240)).await
    });
    behind(&core, 1).await;
    let off = request(
        &core,
        "u_amy",
        "PUT",
        "/chat".into(),
        Some(json!({ "on": false })),
    );
    behind(&core, 2).await;
    go.send(()).unwrap();
    held.await.unwrap().unwrap();
    assert_eq!(off.await.unwrap().0, StatusCode::OK);
    let r = upload.await.unwrap();
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json());
    assert_eq!(r.json()["error"]["code"], json!("chat_off"));
    assert_eq!(rows(&x.h.dir, "SELECT count(*) FROM picture"), 0, "no row");
    let left = std::fs::read_dir(crate::db::chat_dir(&x.h.dir, HOME).unwrap().join("pictures"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(left, 0, "no file of it is left");
    assert!(!open_now(&core).await);
}

/// Chat turned off and on again at once while a message's step waits
/// behind: the message is not stored while chat is off, and the messages
/// after are each stored once (that the drain of what chat held before
/// ends with it is `write.rs`'s test).
#[tokio::test]
async fn off_and_on_again_at_once_stores_nothing_between_and_one_drain_serves_the_home() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Before").await;
    let live = |c: &Core| lock(&c.model).chat.homes[HOME].live.as_ref().map(|l| l.id);
    let was = live(&core);
    let (go, held) = hold_writer(&core).await;
    let off = request(
        &core,
        "u_amy",
        "PUT",
        "/chat".into(),
        Some(json!({ "on": false })),
    );
    behind(&core, 1).await;
    let between = request(
        &core,
        "u_ted",
        "POST",
        format!("/chat/conversations/{fam}/messages"),
        Some(json!({ "client_id": key(), "parts": text("Between") })),
    );
    behind(&core, 2).await;
    let on = request(&core, "u_amy", "PUT", "/chat".into(), Some(json!({ "on": true })));
    behind(&core, 3).await;
    go.send(()).unwrap();
    held.await.unwrap().unwrap();
    assert_eq!(off.await.unwrap().0, StatusCode::OK);
    let (status, json) = between.await.unwrap();
    assert_eq!(
        (status, json["error"]["code"].clone()),
        (StatusCode::CONFLICT, json!("chat_off")),
        "{json}"
    );
    assert_eq!(on.await.unwrap().0, StatusCode::OK);
    let now = live(&core);
    assert!(
        now.is_some() && now != was,
        "what chat holds while on is made anew"
    );
    for n in 0..3 {
        say(&x, "u_ted", &fam, &format!("After {n}")).await;
    }
    assert_eq!(
        rows(&x.h.dir, "SELECT count(*) FROM message WHERE kind = 'text'"),
        4,
        "each once, nothing between"
    );
}

/// The home's chat settings read by a `GET /chat` whose route saw chat on,
/// and whose step reaches the writer behind the step that turns it off,
/// answer as off, with the file kept: never `chat_off`, which `GET /chat`
/// does not answer.
#[tokio::test]
async fn the_settings_read_behind_the_switch_answer_as_off() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Before").await;
    let (go, held) = hold_writer(&core).await;
    let off = request(
        &core,
        "u_amy",
        "PUT",
        "/chat".into(),
        Some(json!({ "on": false })),
    );
    behind(&core, 1).await;
    let read = request(&core, "u_ted", "GET", "/chat".into(), None);
    behind(&core, 2).await;
    go.send(()).unwrap();
    held.await.unwrap().unwrap();
    assert_eq!(off.await.unwrap().0, StatusCode::OK);
    let (status, json) = read.await.unwrap();
    assert_eq!(
        (status, json),
        (StatusCode::OK, json!({ "on": false, "kept": true }))
    );
    assert!(!open_now(&core).await, "the file stays closed");
}

/// The overview read by a `GET /chat/conversations` whose route saw chat
/// on, and whose step reaches the writer behind the step that turns it off,
/// answers what the contract gives while chat is off: each conversation's
/// id, kind, name and epoch, never `chat_off`.
#[tokio::test]
async fn the_overview_read_behind_the_switch_answers_the_names_as_while_off() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Before").await;
    let (go, held) = hold_writer(&core).await;
    let off = request(
        &core,
        "u_amy",
        "PUT",
        "/chat".into(),
        Some(json!({ "on": false })),
    );
    behind(&core, 1).await;
    let read = request(&core, "u_ted", "GET", "/chat/conversations".into(), None);
    behind(&core, 2).await;
    go.send(()).unwrap();
    held.await.unwrap().unwrap();
    assert_eq!(off.await.unwrap().0, StatusCode::OK);
    let (status, json) = read.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{json}");
    let list = json.as_array().unwrap();
    let f = list
        .iter()
        .find(|s| s["id"] == json!(fam))
        .unwrap_or_else(|| panic!("{json}"));
    let mut keys: Vec<&str> = f.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["epoch", "id", "kind", "name"], "{f}");
}
