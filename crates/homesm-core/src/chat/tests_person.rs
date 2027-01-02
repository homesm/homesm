//! A person's own chat settings through the API (docs/contracts/api.md,
//! "Chat kept in HomeSM", "A person's own chat settings"): the person's
//! alone, while chat is off too; kept in `chat_person`; the notice of who
//! else set their password until they acknowledge it; and a person who
//! shows no marks gives none and gets none.

use axum::http::StatusCode;
use serde_json::{Value as Json, json};

use super::person::{self, Own};
use super::tests_rights::{House, house};
use crate::api::tests::{Answer, As, PASSWORD, call, session, token};
use crate::core::lock;
use crate::model::Rights;

const HERE: Option<&str> = Some("127.0.0.1");

async fn ask(x: &House, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    let s = session(x.core(), who);
    call(x.core(), As::Cookie(&s), HERE, method, path, body, &[]).await
}

async fn row(x: &House, who: &str) -> Option<String> {
    let who = who.to_owned();
    x.core()
        .db
        .call(move |d| {
            Ok(d.home
                .query_row("SELECT doc FROM chat_person WHERE person = ?1", [who], |r| {
                    r.get(0)
                })
                .ok())
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_persons_chat_settings_are_theirs_alone_and_kept_while_chat_is_off_too() {
    let x = house().await;
    let p = "/people/u_ted/chat";
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(
        (r.status, &r.json),
        (StatusCode::OK, &json!({ "show_marks": true }))
    );
    assert_eq!(row(&x, "u_ted").await, None, "no row until they change one");
    // No administrator reads or changes them, nor any token.
    let r = ask(&x, "u_amy", "GET", p, None).await;
    assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "forbidden"));
    let r = ask(&x, "u_amy", "PATCH", p, Some(json!({ "show_marks": false }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let t = token(x.core(), "u_ted", "tool", Rights::administrator());
    let r = call(x.core(), As::Bearer(&t), HERE, "GET", p, None, &[]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Chat off: still answered and changed.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    let r = ask(
        &x,
        "u_ted",
        "PATCH",
        p,
        Some(json!({ "show_marks": false, "view": "bubbles" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Bubbles is what the answer leaves out; the row keeps it as chosen.
    assert_eq!(r.json, json!({ "show_marks": false }));
    let doc: Own = serde_json::from_str(&row(&x, "u_ted").await.unwrap()).unwrap();
    assert_eq!(
        (doc.format, doc.show_marks, doc.view.as_deref()),
        (1, false, Some(person::BUBBLES))
    );
    let r = ask(&x, "u_ted", "PATCH", p, Some(json!({ "view": "standard" }))).await;
    assert_eq!(r.json, json!({ "show_marks": false, "view": "standard" }));
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(r.json, json!({ "show_marks": false, "view": "standard" }));
    // What is refused.
    for (body, field) in [
        (json!({ "view": "cards" }), "/view"),
        (json!({ "reset_seen": "yesterday" }), "/reset_seen"),
        (
            json!({ "channel": { "device": "d_telegram", "part": "amy" } }),
            "/channel",
        ),
    ] {
        let r = ask(&x, "u_ted", "PATCH", p, Some(body)).await;
        assert_eq!(
            (r.status, r.json["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(field))
        );
    }
    let r = ask(&x, "u_ted", "PATCH", p, Some(json!({ "channel": null }))).await;
    assert_eq!(r.status, StatusCode::OK);
    // Read again at start as the row keeps it.
    let back = x.core().db.call(|d| person::load(&d.home)).await.unwrap();
    assert_eq!(back.get("u_ted").map(|o| o.show_marks), Some(false));
    assert_eq!(lock(&x.core().model).chat.people.get("u_ted"), back.get("u_ted"));
    // A person removed takes their settings with them, on the disk and in
    // memory.
    let r = call(x.core(), x.me(), None, "DELETE", "/people/u_ted", None, &[]).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    assert_eq!(row(&x, "u_ted").await, None);
    assert!(!lock(&x.core().model).chat.people.contains_key("u_ted"));
}

/// Writes a person's row as an earlier core may have left it, and reads
/// every row into memory again, as at a start.
async fn kept_row(x: &House, who: &str, doc: &str) {
    let (who, doc) = (who.to_owned(), doc.to_owned());
    let back = x
        .core()
        .db
        .call(move |d| {
            d.home
                .execute(
                    "INSERT OR REPLACE INTO chat_person (person, doc) VALUES (?1, ?2)",
                    [who, doc],
                )
                .map_err(|e| e.to_string())?;
            person::load(&d.home)
        })
        .await
        .unwrap();
    lock(&x.core().model).chat.people = back;
}

#[tokio::test]
async fn a_person_has_bubbles_until_they_choose_and_keeps_the_view_they_chose() {
    let x = house().await;
    let p = "/people/u_ted/chat";
    // Never chose: Bubbles, which the answer leaves out.
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(r.json, json!({ "show_marks": true }));
    // Standard chosen: kept in the row and answered, also after a start.
    let r = ask(&x, "u_ted", "PATCH", p, Some(json!({ "view": "standard" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json, json!({ "show_marks": true, "view": "standard" }));
    let doc: Own = serde_json::from_str(&row(&x, "u_ted").await.unwrap()).unwrap();
    assert_eq!(doc.view.as_deref(), Some(person::STANDARD));
    let back = x.core().db.call(|d| person::load(&d.home)).await.unwrap();
    assert_eq!(
        back.get("u_ted").and_then(|o| o.view.as_deref()),
        Some("standard")
    );
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(r.json, json!({ "show_marks": true, "view": "standard" }));
    // Each person's own: Gran, who never chose, still has Bubbles.
    let r = ask(&x, "u_gran", "GET", "/people/u_gran/chat", None).await;
    assert_eq!(r.json, json!({ "show_marks": true }));
    // Another setting changed keeps the view.
    let r = ask(&x, "u_ted", "PATCH", p, Some(json!({ "show_marks": false }))).await;
    assert_eq!(r.json, json!({ "show_marks": false, "view": "standard" }));
    // Bubbles chosen after Standard: kept in the row as chosen, left out of
    // the answer.
    let r = ask(&x, "u_ted", "PATCH", p, Some(json!({ "view": "bubbles" }))).await;
    assert_eq!(r.json, json!({ "show_marks": false }));
    let doc: Own = serde_json::from_str(&row(&x, "u_ted").await.unwrap()).unwrap();
    assert_eq!(doc.view.as_deref(), Some(person::BUBBLES));
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(r.json, json!({ "show_marks": false }));
    // A row that keeps `bubbles` reads as Bubbles, and stays so when another
    // setting changes; a row that keeps no view reads as Bubbles.
    kept_row(&x, "u_ted", r#"{"format":1,"view":"bubbles"}"#).await;
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(r.json, json!({ "show_marks": true }));
    let r = ask(&x, "u_ted", "PATCH", p, Some(json!({ "show_marks": false }))).await;
    assert_eq!(r.json, json!({ "show_marks": false }));
    kept_row(&x, "u_ted", r#"{"format":1,"show_marks":false}"#).await;
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(r.json, json!({ "show_marks": false }));
}

/// A person's choice of view is stored as they made it, Bubbles too, so
/// that a later change of the default never takes it away; the answer
/// still leaves Bubbles out.
#[tokio::test]
async fn choosing_bubbles_stores_it() {
    let x = house().await;
    let p = "/people/u_ted/chat";
    let r = ask(&x, "u_ted", "PATCH", p, Some(json!({ "view": "bubbles" }))).await;
    assert_eq!(
        (r.status, &r.json),
        (StatusCode::OK, &json!({ "show_marks": true }))
    );
    let doc: Own = serde_json::from_str(&row(&x, "u_ted").await.unwrap()).unwrap();
    assert_eq!(doc.view.as_deref(), Some(person::BUBBLES));
    // Chosen again after Standard, and kept when another setting changes
    // and after a start.
    for body in [
        json!({ "view": "standard" }),
        json!({ "view": "bubbles" }),
        json!({ "show_marks": false }),
    ] {
        let r = ask(&x, "u_ted", "PATCH", p, Some(body)).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let doc: Own = serde_json::from_str(&row(&x, "u_ted").await.unwrap()).unwrap();
    assert_eq!(doc.view.as_deref(), Some(person::BUBBLES));
    let back = x.core().db.call(|d| person::load(&d.home)).await.unwrap();
    assert_eq!(
        back.get("u_ted").and_then(|o| o.view.as_deref()),
        Some(person::BUBBLES)
    );
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(r.json, json!({ "show_marks": false }));
}

#[tokio::test]
async fn who_else_set_a_persons_password_is_told_until_they_acknowledge_it() {
    let x = house().await;
    let p = "/people/u_ted/chat";
    // Amy sets Ted's password: recorded, and Ted's settings say so.
    x.put("PATCH", "/people/u_ted", json!({ "password": PASSWORD }))
        .await;
    let r = call(x.core(), x.me(), None, "GET", "/changes", None, &[])
        .await
        .json;
    let first = &r["entries"][0];
    let set: Vec<&Json> = r["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["what"] == json!("person.password_set"))
        .collect();
    assert!(!set.is_empty(), "{first}");
    assert_eq!(
        (set[0]["by"].clone(), set[0]["subject"]["id"].clone()),
        (json!("u_amy"), json!("u_ted"))
    );
    let r = ask(&x, "u_ted", "GET", p, None).await;
    let reset = r.json["reset"].clone();
    assert_eq!(
        (
            reset["what"].clone(),
            reset["by"].clone(),
            reset["by_name"].clone()
        ),
        (json!("password"), json!("u_amy"), json!("amy"))
    );
    // Acknowledged: no more.
    let r = ask(
        &x,
        "u_ted",
        "PATCH",
        p,
        Some(json!({ "reset_seen": reset["at"] })),
    )
    .await;
    assert!(r.json.get("reset").is_none(), "{}", r.json);
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert!(r.json.get("reset").is_none(), "{}", r.json);
    // Until someone else sets it again.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    x.put("PATCH", "/people/u_ted", json!({ "password": PASSWORD }))
        .await;
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(r.json["reset"]["what"], json!("password"), "{}", r.json);
    // One's own is not told.
    let amy = ask(&x, "u_amy", "GET", "/people/u_amy/chat", None).await;
    assert!(amy.json.get("reset").is_none());
}

#[tokio::test]
async fn the_notice_is_kept_until_acknowledged_however_the_record_of_changes_is_trimmed() {
    let x = house().await;
    let p = "/people/u_ted/chat";
    x.put("PATCH", "/people/u_ted", json!({ "password": PASSWORD }))
        .await;
    let kept = lock(&x.core().model)
        .chat
        .people
        .get("u_ted")
        .and_then(|o| o.reset.clone());
    assert_eq!(
        kept.as_ref().map(|k| (k.what.as_str(), k.by.as_str())),
        Some(("password", "u_amy"))
    );
    // The record of changes trimmed: Ted is told still, from his own row.
    x.core()
        .db
        .call(|d| {
            d.home
                .execute_batch(
                    "DELETE FROM change_version WHERE change IN
                       (SELECT id FROM change WHERE what = 'person.password_set');
                     DELETE FROM change WHERE what = 'person.password_set';",
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let r = ask(&x, "u_ted", "GET", p, None).await;
    assert_eq!(
        (r.json["reset"]["what"].clone(), r.json["reset"]["by"].clone()),
        (json!("password"), json!("u_amy")),
        "{}",
        r.json
    );
    let back = x.core().db.call(|d| person::load(&d.home)).await.unwrap();
    assert_eq!(back.get("u_ted").and_then(|o| o.reset.clone()), kept);
    // Acknowledged: gone from the row too.
    let r = ask(
        &x,
        "u_ted",
        "PATCH",
        p,
        Some(json!({ "reset_seen": r.json["reset"]["at"] })),
    )
    .await;
    assert!(r.json.get("reset").is_none(), "{}", r.json);
    assert!(row(&x, "u_ted").await.is_some_and(|d| !d.contains("\"reset\"")));
    // While chat is off nothing of chat's own is written: the record of
    // changes still tells it.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    x.put("PATCH", "/people/u_mia", json!({ "password": PASSWORD }))
        .await;
    assert_eq!(row(&x, "u_mia").await, None);
    let r = ask(&x, "u_mia", "GET", "/people/u_mia/chat", None).await;
    assert_eq!(r.json["reset"]["what"], json!("password"), "{}", r.json);
}

#[test]
fn reset_reads_the_newest_change_by_someone_else() {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    c.execute_batch("CREATE TABLE change (id INTEGER PRIMARY KEY, at INTEGER NOT NULL, by TEXT, what TEXT NOT NULL, subject TEXT)")
        .unwrap();
    let put = |at: i64, by: &str, what: &str| {
        c.execute(
            "INSERT INTO change (at, by, what, subject) VALUES (?1, ?2, ?3, 'u_ted')",
            rusqlite::params![at, by, what],
        )
        .unwrap();
    };
    put(1, "u_amy", person::PASSWORD_SET);
    put(2, "u_amy", person::SECOND_STEP_OFF);
    put(3, "u_ted", person::PASSWORD_SET);
    put(4, "u_amy", "person.changed");
    let r = person::reset_of(&c, "u_ted").unwrap().unwrap();
    assert_eq!((r.what, r.by.as_str(), r.at), ("second_step", "u_amy", 2));
    assert_eq!(person::reset_of(&c, "u_amy").unwrap(), None);
}

#[tokio::test]
async fn a_person_who_shows_no_marks_gives_none_and_gets_none() {
    let x = house().await;
    let r = ask(&x, "u_amy", "GET", "/chat/conversations", None).await;
    let fam = r.json[0]["id"].as_str().unwrap().to_owned();
    let p = format!("/chat/conversations/{fam}");
    let seen = |v: &Json| -> Vec<String> {
        v["read"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|x| x["person"].as_str().unwrap_or_default().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let r = ask(&x, "u_amy", "GET", &p, None).await;
    assert!(seen(&r.json).contains(&"u_mia".to_owned()), "{}", r.json);
    ask(
        &x,
        "u_mia",
        "PATCH",
        "/people/u_mia/chat",
        Some(json!({ "show_marks": false })),
    )
    .await;
    let r = ask(&x, "u_amy", "GET", &p, None).await;
    assert!(!seen(&r.json).contains(&"u_mia".to_owned()), "{}", r.json);
    assert!(seen(&r.json).contains(&"u_amy".to_owned()));
    let r = ask(&x, "u_mia", "GET", &p, None).await;
    assert!(r.json.get("read").is_none(), "{}", r.json);
    assert!(r.json["my_read"].is_number(), "their own mark stays theirs");
}
