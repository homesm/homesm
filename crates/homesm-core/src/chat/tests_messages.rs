//! Messages through the API as the program serves it (docs/contracts/api.md,
//! "Chat kept in HomeSM", "A message" and "Order, catching up, sending
//! once"): writing with a key that
//! a retry repeats nothing with, for 8 days; replies; what the door refuses;
//! two writers keeping one order; a time never earlier than the newest;
//! editing and its conflict; removing and who may; "Remove for me";
//! reactions, pins and buttons with their limits; catching up after 1,000
//! changes; a member who joined later; the epoch and `reset`; read marks;
//! unread and mentions; pace; pages; search; what a message writes; what was
//! left to do at start; a wall panel.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, MINUTE, now_ms};
use rusqlite::{Connection, params};
use serde_json::{Value as Json, json};

use super::held::Held;
use super::tests_rights::{House, house};
use crate::api::tests::{Answer, As, call, session};
use crate::core::{Core, lock};

const HERE: Option<&str> = Some("127.0.0.1");

async fn ask(x: &House, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    let s = session(x.core(), who);
    call(x.core(), As::Cookie(&s), HERE, method, path, body, &[]).await
}

/// A fresh key, as a client makes one.
fn key() -> String {
    let r = homesm_base::ids::random(32);
    r.chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { 'a' })
        .collect()
}

fn text(s: &str) -> Json {
    json!([{ "kind": "text", "text": s }])
}

async fn family(x: &House) -> String {
    let r = ask(x, "u_amy", "GET", "/chat/conversations", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json[0]["id"].as_str().unwrap().to_owned()
}

async fn send(x: &House, who: &str, cv: &str, body: Json) -> Answer {
    ask(
        x,
        who,
        "POST",
        &format!("/chat/conversations/{cv}/messages"),
        Some(body),
    )
    .await
}

/// Writes a message and answers it, which must be stored new.
async fn say(x: &House, who: &str, cv: &str, words: &str) -> Json {
    let r = send(x, who, cv, json!({ "client_id": key(), "parts": text(words) })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["message"].clone()
}

/// Runs `f` on the home's chat file on the writer; the counters are worked
/// out again after it, since it may write rows directly.
async fn file<T: Send + 'static>(
    core: &Arc<Core>,
    f: impl FnOnce(&Connection, &mut Held) -> T + Send + 'static,
) -> T {
    core.db
        .call(move |d| {
            let fl = d
                .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                .unwrap();
            let crate::db::ChatFile { conn, held, .. } = fl;
            let out = f(conn, held);
            *held = Held::default();
            Ok(out)
        })
        .await
        .unwrap()
}

/// A message of the home written directly, as the rules' side writes one:
/// its place.
async fn home_message(
    core: &Arc<Core>,
    cv: &str,
    words: &str,
    buttons: Option<Json>,
    source: Option<&str>,
) -> (i64, String) {
    let (cv, words, source) = (cv.to_owned(), words.to_owned(), source.map(str::to_owned));
    file(core, move |c, h| {
        let place = h.next(c, &cv).unwrap();
        let id = super::ids::message(place);
        c.execute(
            "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, parts, buttons, source)
             VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'home', ?5, ?6, ?7)",
            params![
                cv,
                place,
                id,
                now_ms(),
                text(&words).to_string(),
                buttons.map(|b| b.to_string()),
                source.map(|p| json!({ "person": p, "message": "m_aaaaaaaa1" }).to_string()),
            ],
        )
        .unwrap();
        (place, id)
    })
    .await
}

fn path(cv: &str, m: &str, rest: &str) -> String {
    format!("/chat/conversations/{cv}/messages/{m}{rest}")
}

// ------------------------------------------------------------------ writing

#[tokio::test]
async fn a_message_is_stored_once_and_a_retry_within_eight_days_answers_it() {
    let x = house().await;
    let fam = family(&x).await;
    let k = key();
    let body = json!({
        "client_id": k,
        "parts": [{ "kind": "person", "person": "u_mia" }, { "kind": "text", "text": " dinner is ready" }],
        "waited": "PT2M",
    });
    let r = send(&x, "u_amy", &fam, body.clone()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let m = &r.json["message"];
    let epoch = r.json["epoch"].as_str().unwrap().to_owned();
    assert_eq!(epoch.len(), crate::db::EPOCH_LEN);
    assert_eq!(
        (m["place"].clone(), m["rev"].clone(), m["wording"].clone()),
        (json!(2), json!(2), json!(2))
    );
    assert_eq!(m["kind"], json!("text"));
    assert_eq!(m["author"], json!({ "kind": "person", "id": "u_amy" }));
    assert_eq!(m["client_id"], json!(k), "its key to its writer");
    assert_eq!(
        m["parts"][0],
        json!({ "kind": "person", "person": "u_mia", "alt": "@mia" })
    );
    assert_eq!(m["parts"][1]["alt"], json!(" dinner is ready"));
    let at = homesm_base::time::parse_rfc3339(m["at"].as_str().unwrap()).unwrap();
    let written = homesm_base::time::parse_rfc3339(m["written"].as_str().unwrap()).unwrap();
    assert!(
        (at - written - 2 * MINUTE).abs() < 5_000,
        "written is now less how long it waited"
    );
    // The mention alerts Mia, and is kept.
    let (id, fam2) = (m["id"].as_str().unwrap().to_owned(), fam.clone());
    let mentioned: Vec<String> = file(x.core(), move |c, _| {
        let mut st = c
            .prepare("SELECT person FROM mention WHERE conversation = ?1")
            .unwrap();
        st.query_map([&fam2], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    })
    .await;
    assert_eq!(mentioned, ["u_mia"]);
    // Others do not get its key.
    let r = ask(&x, "u_mia", "GET", &path(&fam, &id, ""), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json["message"].get("client_id").is_none());
    // A retry answers the message stored, and stores nothing.
    let r = send(&x, "u_amy", &fam, body.clone()).await;
    assert_eq!(
        (r.status, r.json["message"]["id"].clone()),
        (StatusCode::OK, json!(id))
    );
    // Six days later still.
    let (fam2, k2) = (fam.clone(), k.clone());
    file(x.core(), move |c, _| {
        c.execute(
            "UPDATE message SET at = at - ?3 WHERE conversation = ?1 AND key = ?2",
            params![fam2, k2, 6 * DAY],
        )
        .unwrap();
    })
    .await;
    let mut b = body.clone();
    b["waited"] = json!("P6D");
    let r = send(&x, "u_amy", &fam, b.clone()).await;
    assert_eq!(
        (r.status, r.json["message"]["id"].clone()),
        (StatusCode::OK, json!(id))
    );
    // Nine days later: refused as too old.
    let (fam2, k2) = (fam.clone(), k.clone());
    file(x.core(), move |c, _| {
        c.execute(
            "UPDATE message SET at = at - ?3 WHERE conversation = ?1 AND key = ?2",
            params![fam2, k2, 3 * DAY],
        )
        .unwrap();
    })
    .await;
    let r = send(&x, "u_amy", &fam, b).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    // A key never stored that waited more than 7 days is refused too.
    let r = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": key(), "parts": text("late"), "waited": "P8D" }),
    )
    .await;
    assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "conflict"));
    let fam2 = fam.clone();
    let n: i64 = file(x.core(), move |c, _| {
        c.query_row(
            "SELECT count(*) FROM message WHERE conversation = ?1 AND kind = 'text'",
            [fam2],
            |r| r.get(0),
        )
        .unwrap()
    })
    .await;
    assert_eq!(n, 1, "stored once");
    // The same key from another writer is another message.
    let r = send(&x, "u_mia", &fam, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
}

/// `written` is stored only for a message that waited on the device a
/// second or more: one sent at once (no `waited`, or less than a second)
/// shows its time alone, never the same time twice.
#[tokio::test]
async fn written_is_stored_only_for_a_wait_of_a_second_or_more() {
    let x = house().await;
    let fam = family(&x).await;
    for (waited, kept) in [
        (None, false),
        (Some("PT0S"), false),
        (Some("PT0.999S"), false),
        (Some("PT1S"), true),
        (Some("PT35M"), true),
    ] {
        let mut b = json!({ "client_id": key(), "parts": text("hello") });
        if let Some(w) = waited {
            b["waited"] = json!(w);
        }
        let r = send(&x, "u_amy", &fam, b).await;
        assert_eq!(r.status, StatusCode::CREATED, "{waited:?}: {}", r.json);
        let m = &r.json["message"];
        assert_eq!(m.get("written").is_some(), kept, "{waited:?}: {m}");
        // As others read it, and as the disk holds it.
        let id = m["id"].as_str().unwrap();
        let o = ask(
            &x,
            "u_mia",
            "GET",
            &format!("/chat/conversations/{fam}/messages/{id}"),
            None,
        )
        .await;
        assert_eq!(o.json["message"].get("written").is_some(), kept, "{waited:?}");
        let (fam2, place) = (fam.clone(), m["place"].as_i64().unwrap());
        let on_disk: Option<i64> = file(x.core(), move |c, _| {
            c.query_row(
                "SELECT written FROM message WHERE conversation = ?1 AND place = ?2",
                params![fam2, place],
                |r| r.get(0),
            )
            .unwrap()
        })
        .await;
        assert_eq!(on_disk.is_some(), kept, "{waited:?}");
    }
}

/// A home that keeps its messages for a day: a retry's key answers for that
/// day, not 8, and a retry that waited longer is refused as too old, so
/// that a message the night took with its key is never stored twice.
#[tokio::test]
async fn a_retry_past_the_homes_keeping_time_is_refused_and_never_stored_twice() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    // Messages kept 1 day, its 7 days long over.
    let c2 = core.clone();
    core.db
        .call(move |d| {
            let mut s = super::settings::read(&d.home, "p_home").unwrap();
            s.keep.messages = 1;
            super::settings::write(&d.home, "p_home", &s)?;
            lock(&c2.model).chat.set("p_home", s);
            Ok(())
        })
        .await
        .unwrap();
    let count = |k: String| {
        let fam = fam.clone();
        file(core, move |c, _| {
            c.query_row(
                "SELECT count(*) FROM message WHERE conversation = ?1 AND key = ?2",
                params![fam, k],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        })
    };
    let older = |k: Option<String>, by: i64| {
        let fam = fam.clone();
        file(core, move |c, _| {
            c.execute(
                "UPDATE message SET at = at - ?3 WHERE conversation = ?1 AND (?2 IS NULL OR key = ?2)",
                params![fam, k, by],
            )
            .unwrap();
        })
    };
    // Stored, its answer lost; two days later the night took it, with all
    // that was written before it.
    let k = key();
    let body = json!({ "client_id": k, "parts": text("sent once"), "waited": "PT1M" });
    assert_eq!(send(&x, "u_amy", &fam, body).await.status, StatusCode::CREATED);
    older(None, 2 * DAY).await;
    super::night::night(core, "p_home", now_ms(), super::night::steady_ms())
        .await
        .unwrap();
    assert_eq!(count(k.clone()).await, 0, "the night took it with its key");
    // Its retry, two days later: too old, and not stored again.
    let again = json!({ "client_id": k, "parts": text("sent once"), "waited": "P2D" });
    let r = send(&x, "u_amy", &fam, again).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    assert_eq!(count(k).await, 0, "never stored twice");
    // A key still stored, older than the day: refused as too old too.
    let k = key();
    let body = json!({ "client_id": k, "parts": text("a day and more"), "waited": "PT1M" });
    assert_eq!(
        send(&x, "u_amy", &fam, body.clone()).await.status,
        StatusCode::CREATED
    );
    older(Some(k.clone()), DAY + MINUTE).await;
    let r = send(&x, "u_amy", &fam, body).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    // Within the day a retry answers the message, and one that waited an
    // hour is stored.
    let k = key();
    let body = json!({ "client_id": k, "parts": text("within the day"), "waited": "PT1H" });
    assert_eq!(
        send(&x, "u_amy", &fam, body.clone()).await.status,
        StatusCode::CREATED
    );
    assert_eq!(send(&x, "u_amy", &fam, body).await.status, StatusCode::OK);
    assert_eq!(count(k).await, 1);
}

#[tokio::test]
async fn a_reply_names_a_stored_message_or_one_that_waited_with_it() {
    let x = house().await;
    let fam = family(&x).await;
    let first = say(&x, "u_mia", &fam, "Who takes the dog out?\nIt rains.").await;
    let fid = first["id"].as_str().unwrap();
    let r = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": key(), "parts": text("Me"), "reply_to": fid }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["message"]["reply_to"], json!(fid));
    assert_eq!(
        r.json["message"]["reply"],
        json!({ "author": { "kind": "person", "id": "u_mia" }, "line": "Who takes the dog out?" })
    );
    // A reply to one that waited on the same device, by its key.
    let k = key();
    let w = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": k, "parts": text("one"), "waited": "PT1H" }),
    )
    .await;
    let r = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": key(), "parts": text("two"), "reply_to_key": k }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["message"]["reply_to"], w.json["message"]["id"]);
    // Someone else's key names nothing of theirs.
    let r = send(
        &x,
        "u_mia",
        &fam,
        json!({ "client_id": key(), "parts": text("x"), "reply_to_key": k }),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!("/reply_to_key"))
    );
    for bad in ["m_aaaaaaaa999", "m_zzzzzzzz2"] {
        let r = send(
            &x,
            "u_amy",
            &fam,
            json!({ "client_id": key(), "parts": text("x"), "reply_to": bad }),
        )
        .await;
        assert_eq!(r.json["error"]["field"], json!("/reply_to"), "{bad}");
    }
    // A reply to a removed message says so and keeps none of its words.
    let r = ask(&x, "u_mia", "DELETE", &path(&fam, fid, ""), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let id = r.json["message"]["id"].as_str().unwrap().to_owned();
    assert!(r.json["message"]["removed"].is_object());
    let page = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    let me = page.json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["reply_to"] == json!(id))
        .unwrap();
    assert_eq!(
        me["reply"],
        json!({ "author": { "kind": "person", "id": "u_mia" }, "removed": true })
    );
}

#[tokio::test]
async fn the_door_refuses_what_a_person_may_not_write() {
    let x = house().await;
    let fam = family(&x).await;
    let cases = [
        (
            json!([{ "kind": "value", "value": { "number": 3 } }]),
            None,
            "/parts/0/kind",
        ),
        (text(&"a".repeat(4_001)), None, "/parts"),
        (
            json!([{ "kind": "person", "person": "u_nobody" }]),
            None,
            "/parts",
        ),
        // Ted sees only his own groups.
        (
            json!([{ "kind": "group", "group": "g_hosts" }]),
            Some("u_ted"),
            "/parts",
        ),
        (json!([]), None, "/parts"),
    ];
    for (parts, who, field) in cases {
        let r = send(
            &x,
            who.unwrap_or("u_amy"),
            &fam,
            json!({ "client_id": key(), "parts": parts.clone() }),
        )
        .await;
        assert_eq!(
            (r.status, r.json["error"]["field"].clone()),
            (StatusCode::UNPROCESSABLE_ENTITY, json!(field)),
            "{parts}: {}",
            r.json
        );
    }
    // A picture is refused until the pictures' part takes uploads.
    let r = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": key(), "parts": [], "picture": "cp_abc" }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/picture"));
    // A body beyond its size is refused before it is parsed.
    let r = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": key(), "parts": text(&"a".repeat(70_000)) }),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!("/parts"))
    );
    // @Home in a conversation without the home.
    let g = ask(
        &x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(
            json!({ "kind": "group", "client_id": key(), "members": [{ "kind": "person", "id": "u_gran" }] }),
        ),
    )
    .await;
    let gid = g.json["id"].as_str().unwrap();
    let r = send(
        &x,
        "u_amy",
        gid,
        json!({ "client_id": key(), "parts": [{ "kind": "home" }] }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/parts"));
    let r = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": "nothex", "parts": text("x") }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/client_id"));
    // Not a member: Gran is not in Family.
    let r = send(
        &x,
        "u_gran",
        &fam,
        json!({ "client_id": key(), "parts": text("x") }),
    )
    .await;
    assert_eq!((r.status, r.code()), (StatusCode::NOT_FOUND, "not_member"));
    // Nothing of it was stored.
    let fam2 = fam.clone();
    let n: i64 = file(x.core(), move |c, _| {
        c.query_row(
            "SELECT count(*) FROM message WHERE conversation = ?1",
            [fam2],
            |r| r.get(0),
        )
        .unwrap()
    })
    .await;
    assert_eq!(n, 1, "the welcome only");
}

#[tokio::test]
async fn two_writers_at_once_keep_one_order_and_a_time_never_earlier_than_the_newest() {
    let x = Arc::new(house().await);
    let fam = family(&x).await;
    let mut tasks = Vec::new();
    for who in ["u_amy", "u_mia", "u_ted"] {
        let (x, fam) = (x.clone(), fam.clone());
        tasks.push(tokio::spawn(async move {
            let mut places = Vec::new();
            for i in 0..15 {
                let m = say(&x, who, &fam, &format!("{who} {i}")).await;
                places.push(m["place"].as_i64().unwrap());
            }
            places
        }));
    }
    let mut all = Vec::new();
    for t in tasks {
        let p = t.await.unwrap();
        assert!(
            p.windows(2).all(|w| w[0] < w[1]),
            "each writer's in the order they sent"
        );
        all.extend(p);
    }
    all.sort_unstable();
    assert_eq!(all, (2..=46).collect::<Vec<i64>>(), "one number each, no hole");
    let fam2 = fam.clone();
    let ats: Vec<i64> = file(x.core(), move |c, _| {
        let mut st = c
            .prepare("SELECT at FROM message WHERE conversation = ?1 ORDER BY place")
            .unwrap();
        st.query_map([&fam2], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    })
    .await;
    assert!(ats.windows(2).all(|w| w[0] <= w[1]));
    // The newest message's time is ahead of the clock: a new one is not
    // stored before it.
    let ahead = now_ms() + 3_600_000;
    let fam2 = fam.clone();
    file(x.core(), move |c, _| {
        c.execute(
            "UPDATE message SET at = ?2 WHERE conversation = ?1 AND place = 46",
            params![fam2, ahead],
        )
        .unwrap();
    })
    .await;
    let m = say(&x, "u_amy", &fam, "later").await;
    assert_eq!(
        homesm_base::time::parse_rfc3339(m["at"].as_str().unwrap()),
        Some(ahead)
    );
}

// ------------------------------------------------------------------ changing

#[tokio::test]
async fn an_edit_names_its_wording_and_only_a_change_of_words_meanwhile_is_a_conflict() {
    let x = house().await;
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "Milk").await;
    let id = m["id"].as_str().unwrap().to_owned();
    let p = path(&fam, &id, "");
    // A reaction in between refuses nothing.
    let r = ask(
        &x,
        "u_mia",
        "PUT",
        &path(&fam, &id, "/reactions"),
        Some(json!({ "emoji": "👍" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["message"]["rev"], json!(3));
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &p,
        Some(json!({ "parts": [{ "kind": "text", "text": "Milk and eggs " }, { "kind": "person", "person": "u_ted" }], "wording": 2 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let e = &r.json["message"];
    assert_eq!(
        (e["rev"].clone(), e["wording"].clone(), e["place"].clone()),
        (json!(4), json!(4), json!(2))
    );
    assert!(e["edited"].is_string());
    assert_eq!(e["reactions"], json!([{ "emoji": "👍", "people": ["u_mia"] }]));
    // Another device still at wording 2: the words changed meanwhile.
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &p,
        Some(json!({ "parts": text("Bread"), "wording": 2 })),
    )
    .await;
    assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "conflict"));
    assert_eq!(r.json["error"]["current"]["wording"], json!(4));
    assert_eq!(
        r.json["error"]["current"]["parts"][0]["text"],
        json!("Milk and eggs ")
    );
    // The wording it has answers it as it is, whatever it was made from.
    let same = json!({ "parts": [{ "kind": "text", "text": "Milk and eggs " }, { "kind": "person", "person": "u_ted" }], "wording": 2 });
    let r = ask(&x, "u_amy", "PATCH", &p, Some(same)).await;
    assert_eq!(
        (r.status, r.json["message"]["rev"].clone()),
        (StatusCode::OK, json!(4))
    );
    // Only its writer edits it.
    let r = ask(
        &x,
        "u_mia",
        "PATCH",
        &p,
        Some(json!({ "parts": text("x"), "wording": 4 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // An edit has a new message's sizes: words of spaces only are none,
    // and a message without a picture keeps its words.
    for parts in [text("   \n "), json!([])] {
        let r = ask(
            &x,
            "u_amy",
            "PATCH",
            &p,
            Some(json!({ "parts": parts, "wording": 4 })),
        )
        .await;
        assert_eq!(
            (r.status, r.json["error"]["field"].clone()),
            (StatusCode::UNPROCESSABLE_ENTITY, json!("/parts")),
            "{}",
            r.json
        );
    }
    // The edit alerted only whom it newly mentions: Ted.
    let fam2 = fam.clone();
    let mentioned: Vec<String> = file(x.core(), move |c, _| {
        let mut st = c
            .prepare("SELECT person FROM mention WHERE conversation = ?1")
            .unwrap();
        st.query_map([&fam2], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    })
    .await;
    assert_eq!(mentioned, ["u_ted"]);
}

#[tokio::test]
async fn removing_leaves_a_mark_by_whom_may_remove() {
    let x = house().await;
    let fam = family(&x).await;
    let amy = say(&x, "u_amy", &fam, "Amy's").await;
    let mia = say(&x, "u_mia", &fam, "Mia's").await;
    let (aid, mid) = (amy["id"].as_str().unwrap(), mia["id"].as_str().unwrap());
    let r = ask(&x, "u_mia", "PUT", &path(&fam, mid, "/pin"), Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Mia does not run Family: she removes only her own.
    let r = ask(&x, "u_mia", "DELETE", &path(&fam, aid, ""), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Amy runs it and removes Mia's.
    let r = ask(&x, "u_amy", "DELETE", &path(&fam, mid, ""), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mark = r.json["message"].clone();
    assert_eq!(mark["removed"]["by"], json!({ "kind": "person", "id": "u_amy" }));
    for gone in ["parts", "reactions", "attachment", "wording"] {
        assert!(mark.get(gone).is_none(), "{gone}");
    }
    // Removing what is removed answers the mark, and takes no number.
    let r = ask(&x, "u_mia", "DELETE", &path(&fam, mid, ""), None).await;
    assert_eq!(r.json["message"]["rev"], mark["rev"]);
    // A retry of it answers the mark, with its key for its writer.
    let k = mia["client_id"].clone();
    let r = send(
        &x,
        "u_mia",
        &fam,
        json!({ "client_id": k, "parts": text("Mia's") }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        (
            r.json["message"]["id"].as_str(),
            r.json["message"]["client_id"].clone()
        ),
        (Some(mid), k)
    );
    assert!(r.json["message"]["removed"].is_object());
    // Its pin went with it.
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.json["pins"], json!([]));
    // Lines of the conversation are not removed.
    let r = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    let welcome = r.json["messages"][0]["id"].as_str().unwrap().to_owned();
    let r = ask(&x, "u_amy", "DELETE", &path(&fam, &welcome, ""), None).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_message_of_the_home_hidden_for_one_and_removed_by_an_administrator_or_its_source() {
    let x = house().await;
    let fam = family(&x).await;
    let (_, hid) = home_message(x.core(), &fam, "The washing is done", None, None).await;
    let (_, sid) = home_message(x.core(), &fam, "Ted said: buy bread", None, Some("u_ted")).await;
    let r = ask(&x, "u_mia", "PUT", &path(&fam, &hid, "/hidden"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = ask(&x, "u_mia", "GET", &path(&fam, &hid, ""), None).await;
    assert_eq!(r.json["message"]["hidden"], json!(true));
    assert!(r.json["message"].get("parts").is_none());
    let r = ask(&x, "u_ted", "GET", &path(&fam, &hid, ""), None).await;
    assert!(r.json["message"].get("hidden").is_none() && r.json["message"]["parts"].is_array());
    // Again is nothing new; back again.
    let r = ask(&x, "u_mia", "PUT", &path(&fam, &hid, "/hidden"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = ask(&x, "u_mia", "DELETE", &path(&fam, &hid, "/hidden"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = ask(&x, "u_mia", "GET", &path(&fam, &hid, ""), None).await;
    assert!(r.json["message"].get("hidden").is_none());
    // A person's message is not removed for oneself.
    let m = say(&x, "u_amy", &fam, "hi").await;
    let r = ask(
        &x,
        "u_mia",
        "PUT",
        &path(&fam, m["id"].as_str().unwrap(), "/hidden"),
        None,
    )
    .await;
    assert_eq!(r.code(), "invalid");
    // Mia is no administrator: the home's message stays.
    let r = ask(&x, "u_mia", "DELETE", &path(&fam, &hid, ""), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // The person whose words it holds removes it; an administrator who is a
    // member removes any.
    let r = ask(&x, "u_ted", "DELETE", &path(&fam, &sid, ""), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(&x, "u_amy", "DELETE", &path(&fam, &hid, ""), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

#[tokio::test]
async fn reactions_and_pins_and_their_limits() {
    let x = house().await;
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "Party on Saturday").await;
    let id = m["id"].as_str().unwrap().to_owned();
    let rp = path(&fam, &id, "/reactions");
    for i in 0..12u32 {
        let e = char::from_u32(0x1F600 + i).unwrap().to_string();
        let r = ask(&x, "u_mia", "PUT", &rp, Some(json!({ "emoji": e }))).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let r = ask(&x, "u_mia", "PUT", &rp, Some(json!({ "emoji": "🙏" }))).await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].clone()),
        (StatusCode::TOO_MANY_REQUESTS, json!("chat_reactions"))
    );
    let r = ask(&x, "u_mia", "PUT", &rp, Some(json!({ "emoji": "ok" }))).await;
    assert_eq!(r.json["error"]["field"], json!("/emoji"));
    let before = ask(&x, "u_amy", "GET", &path(&fam, &id, ""), None).await.json["message"]["rev"].clone();
    let r = ask(&x, "u_amy", "DELETE", &format!("{rp}?emoji=%F0%9F%99%8F"), None).await;
    assert_eq!(
        (r.status, r.json["message"]["rev"].clone()),
        (StatusCode::OK, before),
        "not there: as it is"
    );
    // Pins: five, with an end; a sixth is refused.
    let mut ids = vec![id.clone()];
    for i in 0..5 {
        ids.push(
            say(&x, "u_amy", &fam, &format!("note {i}")).await["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let r = ask(
        &x,
        "u_mia",
        "PUT",
        &path(&fam, &ids[0], "/pin"),
        Some(json!({ "until": "tonight" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let until = homesm_base::time::parse_rfc3339(r.json["pins"][0]["until"].as_str().unwrap()).unwrap();
    assert!(until > now_ms() && until <= now_ms() + DAY + 3_600_000);
    assert_eq!(r.json["pins"][0]["line"], json!("Party on Saturday"));
    assert_eq!(r.json["pins"][0]["by"], json!("u_mia"));
    for i in &ids[1..5] {
        let r = ask(&x, "u_mia", "PUT", &path(&fam, i, "/pin"), Some(json!({}))).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let r = ask(&x, "u_mia", "PUT", &path(&fam, &ids[5], "/pin"), Some(json!({}))).await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].clone()),
        (StatusCode::TOO_MANY_REQUESTS, json!("chat_pins"))
    );
    let r = ask(
        &x,
        "u_mia",
        "PUT",
        &path(&fam, &ids[1], "/pin"),
        Some(json!({ "until": "2001-01-01" })),
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/until"));
    let r = ask(&x, "u_ted", "DELETE", &path(&fam, &ids[0], "/pin"), None).await;
    assert_eq!(
        (r.status, r.json["pins"].as_array().unwrap().len()),
        (StatusCode::OK, 4)
    );
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(
        r.json["pins"].as_array().unwrap().len(),
        4,
        "the header holds them"
    );
}

#[tokio::test]
async fn a_button_of_the_home_answered_once_by_each_and_never_from_a_wall_panel() {
    let x = house().await;
    let fam = family(&x).await;
    let b = json!({ "list": [{ "id": "mine", "label": "I will" }], "until": now_ms() + DAY, "run": "r_1", "step": "ask" });
    let (_, id) = home_message(x.core(), &fam, "Who hangs up the washing?", Some(b), None).await;
    let ap = path(&fam, &id, "/answer");
    let r = ask(
        &x,
        "u_mia",
        "POST",
        &format!("{ap}?panel=pn_kitchen"),
        Some(json!({ "button": "mine" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = ask(&x, "u_mia", "POST", &ap, Some(json!({ "button": "later" }))).await;
    assert_eq!(r.json["error"]["field"], json!("/button"));
    let r = ask(&x, "u_mia", "POST", &ap, Some(json!({ "button": "mine" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["message"]["answers"],
        json!([{ "by": "u_mia", "button": "mine", "label": "I will" }])
    );
    assert_eq!(r.json["message"]["buttons"][0]["id"], json!("mine"));
    let rev = r.json["message"]["rev"].clone();
    let r = ask(&x, "u_mia", "POST", &ap, Some(json!({ "button": "mine" }))).await;
    assert_eq!(
        r.json["message"]["rev"], rev,
        "a second answer answers it as it is"
    );
    // Buttons whose time passed work no more.
    let old = json!({ "list": [{ "id": "mine", "label": "I will" }], "until": now_ms() - 1 });
    let (_, id2) = home_message(x.core(), &fam, "Old question", Some(old), None).await;
    let r = ask(
        &x,
        "u_ted",
        "POST",
        &path(&fam, &id2, "/answer"),
        Some(json!({ "button": "mine" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = ask(&x, "u_ted", "GET", &path(&fam, &id2, ""), None).await;
    assert!(r.json["message"].get("buttons").is_none() && r.json["message"]["buttons_until"].is_string());
    // A person's message has none.
    let m = say(&x, "u_amy", &fam, "x").await;
    let r = ask(
        &x,
        "u_ted",
        "POST",
        &path(&fam, m["id"].as_str().unwrap(), "/answer"),
        Some(json!({ "button": "mine" })),
    )
    .await;
    assert_eq!(r.code(), "invalid");
}

// ------------------------------------------------------------------ catching up

/// A client's copy of a conversation, with each change applied to it.
#[derive(Default, Debug)]
struct Copy {
    messages: BTreeMap<String, Json>,
    last: i64,
}

impl Copy {
    fn apply(&mut self, list: &Json) {
        for m in list.as_array().unwrap() {
            let id = m["id"].as_str().unwrap().to_owned();
            let rev = m["rev"].as_i64().unwrap();
            if self
                .messages
                .get(&id)
                .is_none_or(|x| x["rev"].as_i64().unwrap() < rev)
            {
                self.messages.insert(id, m.clone());
            }
        }
    }
    /// Catches up with `since` until nothing more is left.
    async fn catch_up(&mut self, x: &House, who: &str, cv: &str, epoch: &str) -> usize {
        let mut asked = 0;
        loop {
            let r = ask(
                x,
                who,
                "GET",
                &format!(
                    "/chat/conversations/{cv}/messages?since={}&epoch={epoch}",
                    self.last
                ),
                None,
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            assert!(r.json.get("reset").is_none(), "{}", r.json);
            asked += 1;
            self.apply(&r.json["messages"]);
            let upto = r.json["upto"].as_i64().unwrap();
            assert!(upto >= self.last, "never back");
            self.last = upto;
            if r.json["more"] != json!(true) {
                return asked;
            }
        }
    }
}

#[tokio::test]
async fn a_client_away_through_a_thousand_changes_catches_up_to_the_state_of_one_that_stayed() {
    let x = house().await;
    lock(&x.core().model).chat.unpaced = true;
    let fam = family(&x).await;
    let first = ask(
        &x,
        "u_mia",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    let epoch = first.json["epoch"].as_str().unwrap().to_owned();
    let mut away = Copy::default();
    away.apply(&first.json["messages"]);
    away.last = first.json["conversation"]["seq"].as_i64().unwrap();
    let mut stayed = Copy {
        messages: away.messages.clone(),
        last: away.last,
    };
    let mut ids: Vec<(String, String)> = Vec::new();
    let mut changes = 0;
    let mut i = 0;
    while changes < 1_000 {
        i += 1;
        match i % 5 {
            // Edits and removals of old messages, and a reaction.
            3 if ids.len() > 10 => {
                let (id, who) = ids[i % ids.len()].clone();
                let cur = ask(&x, &who, "GET", &path(&fam, &id, ""), None).await.json["message"].clone();
                if cur.get("removed").is_none() {
                    let r = ask(
                        &x,
                        &who,
                        "PATCH",
                        &path(&fam, &id, ""),
                        Some(json!({ "parts": text(&format!("edited {i}")), "wording": cur["wording"] })),
                    )
                    .await;
                    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
                }
            }
            4 if ids.len() > 20 && i % 15 == 4 => {
                let (id, who) = ids[(i * 7) % ids.len()].clone();
                let r = ask(&x, &who, "DELETE", &path(&fam, &id, ""), None).await;
                assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            }
            1 if ids.len() > 5 => {
                let (id, _) = ids[(i * 3) % ids.len()].clone();
                let e = if i % 2 == 0 { "👍" } else { "❤️" };
                ask(
                    &x,
                    "u_ted",
                    "PUT",
                    &path(&fam, &id, "/reactions"),
                    Some(json!({ "emoji": e })),
                )
                .await;
            }
            _ => {
                let who = if i % 2 == 0 { "u_amy" } else { "u_mia" };
                let m = say(&x, who, &fam, &format!("message {i}")).await;
                ids.push((m["id"].as_str().unwrap().to_owned(), who.to_owned()));
            }
        }
        changes += 1;
        if changes % 25 == 0 {
            stayed.catch_up(&x, "u_mia", &fam, &epoch).await;
        }
    }
    stayed.catch_up(&x, "u_mia", &fam, &epoch).await;
    let asked = away.catch_up(&x, "u_mia", &fam, &epoch).await;
    assert!(asked >= 2, "more than 500 changes come in parts");
    assert_eq!(away.last, stayed.last);
    assert_eq!(away.messages, stayed.messages, "the same state");
    // And as the file has it now: every message, removed ones as marks.
    let fam2 = fam.clone();
    let (count, removed, seq): (i64, i64, i64) = file(x.core(), move |c, _| {
        (
            c.query_row(
                "SELECT count(*) FROM message WHERE conversation = ?1",
                [&fam2],
                |r| r.get(0),
            )
            .unwrap(),
            c.query_row(
                "SELECT count(*) FROM message WHERE conversation = ?1 AND removed IS NOT NULL",
                [&fam2],
                |r| r.get(0),
            )
            .unwrap(),
            super::held::counted(c, &fam2).unwrap(),
        )
    })
    .await;
    assert_eq!(away.messages.len() as i64, count);
    assert_eq!(
        away.messages
            .values()
            .filter(|m| m.get("removed").is_some())
            .count() as i64,
        removed
    );
    assert!(removed > 0);
    assert_eq!(away.last, seq);
    for m in away.messages.values().filter(|m| m.get("removed").is_some()) {
        assert!(m.get("parts").is_none(), "no words of a removed one");
    }
    // Asking again changes nothing.
    let r = ask(
        &x,
        "u_mia",
        "GET",
        &format!("/chat/conversations/{fam}/messages?since={seq}&epoch={epoch}"),
        None,
    )
    .await;
    assert_eq!(
        (
            r.json["messages"].clone(),
            r.json["upto"].clone(),
            r.json["more"].clone()
        ),
        (json!([]), json!(seq), json!(false))
    );
}

#[tokio::test]
async fn a_member_who_joined_at_five_hundred_gets_no_words_from_before_and_no_endless_asking() {
    let x = house().await;
    let g = ask(
        &x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(
            json!({ "kind": "group", "client_id": key(), "members": [{ "kind": "person", "id": "u_gran" }] }),
        ),
    )
    .await;
    let gid = g.json["id"].as_str().unwrap().to_owned();
    // 500 messages, written as the writer writes them.
    let g2 = gid.clone();
    file(x.core(), move |c, h| {
        let tx = c.unchecked_transaction().unwrap();
        for _ in 0..500 {
            let place = h.next(&tx, &g2).unwrap();
            tx.execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, author_id, parts)
                 VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'person', 'u_amy', ?5)",
                params![g2, place, super::ids::message(place), now_ms(), text("secret before").to_string()],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    })
    .await;
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{gid}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_mia" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mia = ask(
        &x,
        "u_mia",
        "GET",
        &format!("/chat/conversations/{gid}/messages"),
        None,
    )
    .await;
    let start = mia.json["conversation"]["start"].as_i64().unwrap();
    assert!(start > 500, "{start}");
    let epoch = mia.json["epoch"].as_str().unwrap().to_owned();
    assert!(
        mia.json["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["place"].as_i64().unwrap() >= start)
    );
    // Amy edits messages from before Mia joined.
    let page = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{gid}/messages?before=20"),
        None,
    )
    .await;
    for m in page.json["messages"].as_array().unwrap().iter().take(5) {
        let r = ask(
            &x,
            "u_amy",
            "PATCH",
            &path(&gid, m["id"].as_str().unwrap(), ""),
            Some(json!({ "parts": text("still secret"), "wording": m["wording"] })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let seq = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{gid}"), None)
        .await
        .json["seq"]
        .as_i64()
        .unwrap();
    let r = ask(
        &x,
        "u_mia",
        "GET",
        &format!("/chat/conversations/{gid}/messages?since={start}&epoch={epoch}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["messages"], json!([]), "no words of before");
    assert_eq!(
        (r.json["upto"].clone(), r.json["more"].clone()),
        (json!(seq), json!(false)),
        "the numbers are covered"
    );
    // Their live changes reach her as bare numbers.
    let c = super::sync::Changed {
        conversation: gid.clone(),
        seq,
        place: 10,
        only: None,
    };
    assert!(super::sync::bare_for(&c, "u_mia", start));
    // A message from before her start answers nothing.
    let old = page.json["messages"][0]["id"].as_str().unwrap();
    let r = ask(&x, "u_mia", "GET", &path(&gid, old, ""), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn another_epoch_or_a_number_out_of_reach_is_answered_reset_with_the_newest_page() {
    let x = house().await;
    let fam = family(&x).await;
    for i in 0..3 {
        say(&x, "u_amy", &fam, &format!("m{i}")).await;
    }
    let p = |q: String| format!("/chat/conversations/{fam}/messages?{q}");
    let r = ask(&x, "u_mia", "GET", &p(String::new()), None).await;
    let epoch = r.json["epoch"].as_str().unwrap().to_owned();
    assert_eq!(r.json["conversation"]["epoch"], json!(epoch));
    assert_eq!(r.json["expired_before"], json!(0));
    let seq = r.json["conversation"]["seq"].as_i64().unwrap();
    for (q, reset) in [
        (format!("since={seq}&epoch={epoch}"), false),
        (format!("since={seq}&epoch=abcdefgh12345678"), true),
        (format!("since={}&epoch={epoch}", seq + 1), true),
        // Below Mia's start, 1.
        (format!("since=0&epoch={epoch}"), true),
    ] {
        let r = ask(&x, "u_mia", "GET", &p(q.clone()), None).await;
        assert_eq!(r.status, StatusCode::OK, "{q}: {}", r.json);
        assert_eq!(
            r.json.get("reset") == Some(&json!(true)),
            reset,
            "{q}: {}",
            r.json
        );
        if reset {
            assert_eq!(r.json["messages"].as_array().unwrap().len(), 4, "the newest page");
        }
    }
    // Below what was taken away.
    let fam2 = fam.clone();
    file(x.core(), move |c, _| {
        c.execute("UPDATE conversation SET expired_before = 3 WHERE id = ?1", [fam2])
            .unwrap();
    })
    .await;
    let r = ask(&x, "u_mia", "GET", &p(format!("since=2&epoch={epoch}")), None).await;
    assert_eq!(r.json["reset"], json!(true));
    assert_eq!(r.json["expired_before"], json!(3));
}

// ------------------------------------------------------------------ marks and counts

/// A person's read mark as the file has it, without the writer's held ones.
async fn read_on_disk(core: &Arc<Core>, cv: &str, person: &str) -> Option<i64> {
    let (cv, person) = (cv.to_owned(), person.to_owned());
    core.db
        .call(move |d| {
            let f = d
                .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                .unwrap();
            f.conn
                .query_row(
                    "SELECT read FROM member WHERE conversation = ?1 AND kind = 'person' AND id = ?2",
                    [&cv, &person],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
}

async fn first_summary(x: &House, who: &str) -> Json {
    ask(x, who, "GET", "/chat/conversations", None).await.json[0].clone()
}

#[tokio::test]
async fn a_read_mark_only_moves_forward_in_its_epoch_and_is_written_at_the_minute() {
    let x = house().await;
    let fam = family(&x).await;
    for i in 0..4 {
        say(&x, "u_amy", &fam, &format!("m{i}")).await;
    }
    let h = ask(&x, "u_mia", "GET", &format!("/chat/conversations/{fam}"), None)
        .await
        .json;
    let epoch = h["epoch"].as_str().unwrap().to_owned();
    assert_eq!(h["my_read"], json!(1), "from her start");
    let rp = format!("/chat/conversations/{fam}/read");
    let mark = async |seq: i64, ep: &str| {
        let r = ask(&x, "u_mia", "POST", &rp, Some(json!({ "seq": seq, "epoch": ep }))).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
        ask(&x, "u_mia", "GET", &format!("/chat/conversations/{fam}"), None)
            .await
            .json["my_read"]
            .clone()
    };
    assert_eq!(mark(3, &epoch).await, json!(3));
    assert_eq!(mark(2, &epoch).await, json!(3), "only forward");
    assert_eq!(
        mark(5, "abcdefgh12345678").await,
        json!(3),
        "another epoch is dropped"
    );
    assert_eq!(
        mark(99, &epoch).await,
        json!(5),
        "beyond the newest is the newest"
    );
    // Every mark waits on the writer; the minute writes the last.
    assert_eq!(read_on_disk(x.core(), &fam, "u_mia").await, None);
    super::idle::minute(x.core(), now_ms()).await;
    assert_eq!(read_on_disk(x.core(), &fam, "u_mia").await, Some(5));
    // Seen: everyone's marks, in a conversation of at most 20 people.
    let h = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None)
        .await
        .json;
    assert!(
        h["read"]
            .as_array()
            .unwrap()
            .contains(&json!({ "person": "u_mia", "seq": 5 }))
    );
}

#[tokio::test]
async fn unread_and_mentions_are_counted_and_counted_again_after_removals() {
    let x = house().await;
    let fam = family(&x).await;
    say(&x, "u_mia", &fam, "own").await;
    let a = say(&x, "u_amy", &fam, "one").await;
    let r = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": key(), "parts": [{ "kind": "text", "text": "Mia: " }, { "kind": "person", "person": "u_mia" }] }),
    )
    .await;
    let mention = r.json["message"]["id"].as_str().unwrap().to_owned();
    home_message(x.core(), &fam, "Home says hello", None, None).await;
    let s = first_summary(&x, "u_mia").await;
    assert_eq!(
        (s["unread"].clone(), s["mentions"].clone()),
        (json!(3), json!(1)),
        "{s}"
    );
    assert_eq!(s["last"]["line"], json!("Home says hello"));
    assert_eq!(s["last"]["author"], json!({ "kind": "home" }));
    // Removing takes a message and its mention out of the counts.
    ask(&x, "u_amy", "DELETE", &path(&fam, &mention, ""), None).await;
    ask(
        &x,
        "u_amy",
        "DELETE",
        &path(&fam, a["id"].as_str().unwrap(), ""),
        None,
    )
    .await;
    let s = first_summary(&x, "u_mia").await;
    assert_eq!((s["unread"].clone(), s["mentions"].clone()), (json!(1), json!(0)));
    // Reading takes them away.
    let seq = s["seq"].as_i64().unwrap();
    let ep = s["epoch"].as_str().unwrap();
    ask(
        &x,
        "u_mia",
        "POST",
        &format!("/chat/conversations/{fam}/read"),
        Some(json!({ "seq": seq, "epoch": ep })),
    )
    .await;
    let s = first_summary(&x, "u_mia").await;
    assert_eq!((s["unread"].clone(), s["mentions"].clone()), (json!(0), json!(0)));
}

#[tokio::test]
async fn a_persons_pace_is_thirty_messages_a_minute_and_a_retry_costs_nothing() {
    let x = house().await;
    let fam = family(&x).await;
    let k = key();
    for i in 0..30 {
        let b = if i == 0 {
            json!({ "client_id": k, "parts": text("first") })
        } else {
            json!({ "client_id": key(), "parts": text(&format!("m{i}")) })
        };
        let r = send(&x, "u_ted", &fam, b).await;
        assert_eq!(r.status, StatusCode::CREATED, "{i}: {}", r.json);
    }
    // What waited on a device goes at this pace: told when to try again,
    // and no other refusal.
    let r = send(
        &x,
        "u_ted",
        &fam,
        json!({ "client_id": key(), "parts": text("31"), "waited": "PT10M" }),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].clone()),
        (StatusCode::TOO_MANY_REQUESTS, json!("chat_pace"))
    );
    let wait = r.json["error"]["retry_after_s"].as_i64().unwrap();
    assert!((1..=60).contains(&wait));
    // Another person has a pace of their own.
    let r = send(
        &x,
        "u_mia",
        &fam,
        json!({ "client_id": key(), "parts": text("me") }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED);
    // The installation's: 120 a minute of every home together.
    let mut m = lock(&x.core().model);
    let t = now_ms() + 1;
    let mut ok = 0;
    for i in 0..200 {
        if super::pace::take_message(&mut m.chat, "p_home", &format!("u_p{i}"), t).is_ok() {
            ok += 1;
        }
    }
    assert_eq!(ok, 120 - 31);
    let e = super::pace::take_message(&mut m.chat, "p_home", "u_new", t).unwrap_err();
    assert_eq!(e.limit, Some(crate::api::Limit::ChatPace));
    // Nothing is held once the minute has passed.
    m.chat.pace.sweep(t + MINUTE);
    assert!(super::pace::take_message(&mut m.chat, "p_home", "u_new", t + MINUTE).is_ok());
}

// ------------------------------------------------------------------ pages and search

#[tokio::test]
async fn pages_before_a_place_and_around_a_message_within_their_sizes() {
    let x = house().await;
    lock(&x.core().model).chat.unpaced = true;
    let fam = family(&x).await;
    let mut ids = Vec::new();
    for i in 0..30 {
        ids.push(
            say(&x, "u_amy", &fam, &format!("m{i}")).await["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let p = |q: &str| format!("/chat/conversations/{fam}/messages?{q}");
    let r = ask(&x, "u_mia", "GET", &p("limit=10"), None).await;
    let places: Vec<i64> = r.json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["place"].as_i64().unwrap())
        .collect();
    assert_eq!(places, (22..=31).collect::<Vec<_>>());
    assert_eq!(r.json["more"], json!(true));
    let r = ask(&x, "u_mia", "GET", &p("before=5&limit=10"), None).await;
    let places: Vec<i64> = r.json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["place"].as_i64().unwrap())
        .collect();
    assert_eq!(places, [1, 2, 3, 4]);
    assert_eq!(r.json["more"], json!(false));
    let r = ask(
        &x,
        "u_mia",
        "GET",
        &p(&format!("around={}&limit=4", ids[10])),
        None,
    )
    .await;
    let places: Vec<i64> = r.json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["place"].as_i64().unwrap())
        .collect();
    assert_eq!(places, [10, 11, 12, 13]);
    for bad in ["limit=101", "limit=0", "since=1&before=3"] {
        let r = ask(&x, "u_mia", "GET", &p(bad), None).await;
        assert_eq!(r.code(), "invalid", "{bad}");
    }
    // At most 256 KiB in an answer.
    for _ in 0..20 {
        say(&x, "u_amy", &fam, &"😀".repeat(4_000)).await;
    }
    let r = ask(&x, "u_mia", "GET", &p("limit=100"), None).await;
    let n = r.json["messages"].as_array().unwrap().len();
    assert!(n < 20 && n > 1, "{n}");
    assert!(r.json.to_string().len() <= super::sync::MAX_ANSWER + 4_096);
    assert_eq!(r.json["more"], json!(true));
}

#[tokio::test]
async fn search_finds_a_word_or_its_start_newest_first_one_at_a_time() {
    let x = house().await;
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Buy MILK please").await;
    say(&x, "u_mia", &fam, "The buyer came").await;
    say(&x, "u_amy", &fam, "rebuy nothing").await;
    say(&x, "u_amy", &fam, "Café at noon").await;
    let r = ask(&x, "u_mia", "GET", "/chat/search?q=buy", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let words: Vec<String> = r.json["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["parts"][0]["text"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        words,
        ["The buyer came", "Buy MILK please"],
        "newest first, the start of a word"
    );
    assert_eq!(r.json["results"][0]["conversation"], json!(fam));
    assert_eq!(r.json["more"], json!(false));
    assert!(r.json.get("reached").is_none());
    let r = ask(&x, "u_mia", "GET", "/chat/search?q=cafe", None).await;
    assert_eq!(r.json["results"].as_array().unwrap().len(), 1);
    // Gran is in no conversation of these.
    let r = ask(&x, "u_gran", "GET", "/chat/search?q=buy", None).await;
    assert_eq!(r.json["results"], json!([]));
    // One at a time in the installation.
    let held = x.core().chat_readers.search().unwrap();
    let r = ask(&x, "u_mia", "GET", "/chat/search?q=buy", None).await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].clone()),
        (StatusCode::TOO_MANY_REQUESTS, json!("chat_search"))
    );
    drop(held);
    // It stops at its limits and says how far back it looked.
    let fam2 = fam.clone();
    let found = file(x.core(), move |c, _| {
        let convs = [super::search::Conv { id: fam2, start: 0 }];
        let limits = super::search::Limits {
            messages: 2,
            text: usize::MAX,
            time_ms: u128::MAX,
        };
        super::search::find(
            c,
            "u_mia",
            &convs,
            "buy",
            None,
            &BTreeMap::new(),
            &|_| None,
            limits,
        )
        .unwrap()
    })
    .await;
    assert!(found.rows.is_empty() && found.more && found.reached.is_some());
    // A page goes on where the last ended.
    let fam2 = fam.clone();
    let found = file(x.core(), move |c, _| {
        let convs = [super::search::Conv {
            id: fam2.clone(),
            start: 0,
        }];
        let after = super::search::After { cv: fam2, place: 3 };
        super::search::find(
            c,
            "u_mia",
            &convs,
            "buy",
            Some(&after),
            &BTreeMap::new(),
            &|_| None,
            super::search::LIMITS,
        )
        .unwrap()
    })
    .await;
    assert_eq!(found.rows.iter().map(|r| r.place).collect::<Vec<_>>(), [2]);
    let r = ask(&x, "u_mia", "GET", "/chat/search?q=", None).await;
    assert_eq!(r.code(), "invalid");
}

#[tokio::test]
async fn a_search_goes_on_only_from_a_conversation_one_is_in_and_never_from_before_ones_start() {
    let x = house().await;
    let fam = family(&x).await;
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(json!({ "kind": "group", "client_id": key(), "name": "Trip",
            "members": [{ "kind": "person", "id": "u_mia" }, { "kind": "person", "id": "u_ted" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let trip = r.json["id"].as_str().unwrap().to_owned();
    // Mia is taken out; the trip then gets two messages she never reads.
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/chat/conversations/{trip}/members?member=u_mia"),
        None,
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let p = say(&x, "u_amy", &trip, "after Mia").await["place"]
        .as_i64()
        .unwrap();
    say(&x, "u_amy", &trip, "after Mia again").await;
    // Her probes, in Family.
    say(&x, "u_mia", &fam, "zq1").await;
    say(&x, "u_mia", &fam, "zq2").await;
    let r = ask(&x, "u_mia", "GET", "/chat/search?q=zq", None).await;
    assert_eq!(r.json["results"].as_array().unwrap().len(), 2, "{}", r.json);
    // An anchor in a conversation she is not in answers as every request
    // for one does, whether the place is there or not, and whether the
    // conversation is there or not: nothing of it is read.
    for (cv, before) in [
        (trip.as_str(), p + 1),
        (trip.as_str(), p + 50),
        ("cv_nosuchone", 3),
    ] {
        let r = ask(
            &x,
            "u_mia",
            "GET",
            &format!("/chat/search?q=zq&conversation={cv}&before={before}"),
            None,
        )
        .await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::NOT_FOUND, "not_member"),
            "{cv} {before}: {}",
            r.json
        );
    }
    // Gran joins the trip after its messages: an anchor from before her
    // start is answered as a message from before it is, and one at her
    // start goes on.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{trip}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_gran" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(&x, "u_gran", "GET", &format!("/chat/conversations/{trip}"), None).await;
    let start = r.json["start"].as_i64().unwrap();
    assert!(start > p + 1, "{}", r.json);
    let anchored = |before: i64| format!("/chat/search?q=after&conversation={trip}&before={before}");
    let r = ask(&x, "u_gran", "GET", &anchored(p + 1), None).await;
    let m = ask(
        &x,
        "u_gran",
        "GET",
        &path(&trip, &super::ids::message(p + 1), ""),
        None,
    )
    .await;
    assert_eq!((m.status, m.code()), (StatusCode::NOT_FOUND, "not_found"));
    assert_eq!((r.status, r.code()), (m.status, m.code()), "{}", r.json);
    let r = ask(&x, "u_gran", "GET", &anchored(start), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["results"], json!([]), "nothing of before her start");
}

#[tokio::test]
async fn a_message_or_pin_body_that_is_not_json_is_a_bad_request_on_both_listeners() {
    let x = house().await;
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "keep me").await;
    let id = m["id"].as_str().unwrap().to_owned();
    let s = session(x.core(), "u_amy");
    let raw = |from: Option<&'static str>,
               method: &'static str,
               p: String,
               body: Option<(&'static str, &'static str)>| {
        let (core, s) = (x.core().clone(), s.clone());
        async move {
            let body = body.map(|(t, b)| (t, b.as_bytes().to_vec()));
            crate::api::tests::call_raw(&core, As::Cookie(&s), from, method, &p, body, &[]).await
        }
    };
    // Each route that takes a message's body or a pin's, with JSON of
    // another shape than it takes.
    let routes = [
        (
            "POST",
            format!("/chat/conversations/{fam}/messages"),
            r#"{"parts": 3}"#,
        ),
        ("PATCH", path(&fam, &id, ""), r#"{"parts": 3}"#),
        ("PUT", path(&fam, &id, "/pin"), r#"{"until": 5}"#),
    ];
    for from in [HERE, Some("tunnel:203.0.113.9")] {
        for (method, p, shape) in &routes {
            for body in [
                ("text/plain", r#"{"parts": []}"#),
                ("application/json", "not json"),
                ("application/json", "{"),
            ] {
                let r = raw(from, method, p.clone(), Some(body)).await;
                assert_eq!(
                    (r.status, r.code()),
                    (StatusCode::BAD_REQUEST, "bad_request"),
                    "{from:?} {method} {p} {body:?}: {}",
                    r.json
                );
            }
            let r = raw(from, method, p.clone(), Some(("application/json", shape))).await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
                "{from:?} {method} {p}: {}",
                r.json
            );
        }
        // A pin's body is required, as the page always sends one: none is
        // no JSON.
        let r = raw(from, "PUT", path(&fam, &id, "/pin"), None).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::BAD_REQUEST, "bad_request"),
            "{from:?}: {}",
            r.json
        );
    }
    // JSON with its charset named is JSON.
    let r = raw(
        HERE,
        "PUT",
        path(&fam, &id, "/pin"),
        Some(("application/json; charset=utf-8", "{}")),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let edit = json!({ "parts": text("kept"), "wording": m["wording"] }).to_string();
    let r = crate::api::tests::call_raw(
        x.core(),
        As::Cookie(&s),
        HERE,
        "PATCH",
        &path(&fam, &id, ""),
        Some(("application/json; charset=utf-8", edit.into_bytes())),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["message"]["parts"][0]["text"], json!("kept"));
}

// ------------------------------------------------------------------ the disk

#[tokio::test]
async fn what_a_message_writes() {
    let x = house().await;
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "warm up").await;
    let wal = x.h.dir.join("chat").join("p_home").join("chat.db-wal");
    // Empties the log into the file: the bytes the checkpoint writes into
    // the file, at most a page for each frame the log held (SQLite writes
    // each page once, from its newest frame). A full checkpoint says how
    // many frames it copied; the truncating one after it, which answers
    // its counts after the log was emptied, only empties it.
    // What the writer holds with the file stays: the work handed over that
    // the minute clears, and the marks that wait for it.
    let truncate = || async {
        let into_file = x
            .core()
            .db
            .call(|d| {
                let c = &d
                    .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                    .unwrap()
                    .conn;
                let (frames, page): (i64, i64) = (
                    c.query_row("PRAGMA wal_checkpoint(FULL)", [], |r| r.get(2))
                        .unwrap(),
                    c.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap(),
                );
                c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                    .unwrap();
                Ok(u64::try_from(frames.max(0) * page).unwrap())
            })
            .await
            .unwrap();
        assert_eq!(std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0), 0);
        into_file
    };
    let size = || std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
    truncate().await;
    let m = say(&x, "u_amy", &fam, &"a".repeat(200)).await;
    let message = size();
    let message_flash = message + truncate().await;
    send(&x, "u_amy", &fam, json!({ "client_id": key(), "parts": [{ "kind": "person", "person": "u_mia" }, { "kind": "text", "text": "a".repeat(200) }] })).await;
    let mention = size();
    let mention_flash = mention + truncate().await;
    let id = m["id"].as_str().unwrap();
    ask(
        &x,
        "u_amy",
        "PATCH",
        &path(&fam, id, ""),
        Some(json!({ "parts": text(&"b".repeat(200)), "wording": 3 })),
    )
    .await;
    let edit = size();
    let edit_flash = edit + truncate().await;
    ask(
        &x,
        "u_mia",
        "PUT",
        &path(&fam, id, "/reactions"),
        Some(json!({ "emoji": "👍" })),
    )
    .await;
    let reaction = size();
    let reaction_flash = reaction + truncate().await;
    let h = ask(&x, "u_mia", "GET", &format!("/chat/conversations/{fam}"), None)
        .await
        .json;
    // A read mark waits for the core's minute, which writes every mark that
    // waits in one step: one alone, then the marks of each of Family's
    // readers of a message, merged into one minute's step with the message's
    // work cleared (its `todo`).
    super::idle::minute(x.core(), now_ms()).await;
    truncate().await;
    ask(
        &x,
        "u_mia",
        "POST",
        &format!("/chat/conversations/{fam}/read"),
        Some(json!({ "seq": h["seq"], "epoch": h["epoch"] })),
    )
    .await;
    assert_eq!(size(), 0, "nothing written before the minute");
    super::idle::minute(x.core(), now_ms()).await;
    let mark = size();
    let mark_flash = mark + truncate().await;
    let m = say(&x, "u_amy", &fam, &"c".repeat(200)).await;
    truncate().await;
    let readers = ["u_ted", "u_mia", "u_amy"];
    for who in readers {
        ask(
            &x,
            who,
            "POST",
            &format!("/chat/conversations/{fam}/read"),
            Some(json!({ "seq": m["rev"], "epoch": h["epoch"] })),
        )
        .await;
    }
    super::idle::minute(x.core(), now_ms()).await;
    let marks = size();
    let marks_flash = marks + truncate().await;
    println!(
        "what_a_message_writes (bytes added to the write-ahead log, then with the checkpoint that copies them into the file, SQLite {}): \
         a message {message} / {message_flash}, with a mention {mention} / {mention_flash}, an edit {edit} / {edit_flash}, \
         a reaction {reaction} / {reaction_flash}, a read mark at the minute {mark} / {mark_flash}, \
         the marks of {} readers of a message in one minute's step with its work cleared {marks} / {marks_flash}",
        rusqlite::version(),
        readers.len()
    );
    // The same as `key=value` lines, for tools/chat-bench/bench.mjs.
    println!(
        "message_log={message}\nmessage_flash={message_flash}\nmention_log={mention}\nmention_flash={mention_flash}\n\
         edit_log={edit}\nedit_flash={edit_flash}\nreaction_log={reaction}\nreaction_flash={reaction_flash}\n\
         mark_log={mark}\nmark_flash={mark_flash}\nmarks_log={marks}\nmarks_flash={marks_flash}"
    );
    // A page of the log is the page and its frame's header; the log's own
    // header is 32 bytes.
    let page = 4096 + 24;
    // The member rows of the marks, and the message's row and its lookup of
    // work to do.
    assert!(marks <= 3 * page + 32, "the minute's marks in one step: {marks}");
    assert!(message <= 3 * page + 32, "a message: {message}");
    assert!(mention <= 4 * page + 32, "a message with a mention: {mention}");
    assert!(edit <= 4 * page + 32 && reaction <= 3 * page + 32 && mark <= 2 * page + 32);
}

/// A measurement of `tools/chat-bench` (docs/targets.md, "Chat"):
/// the size of a home's chat file after 50,000 messages, how long opening
/// it takes on the writer, and a person's overview with the file closed
/// and open. The messages go through the home's queue as the route stores
/// them, without the route's pace (an installation writes 20,000 a day),
/// into Family and three direct conversations, of 12 to 200 characters.
/// The night, which trims the retry's keys to 8 days, is not in this
/// build: the file is measured as written, compacted, and with no key left.
#[tokio::test]
#[ignore = "a measurement of tools/chat-bench: cargo test -p homesm-core --locked a_chat_file_of_50_000_messages -- --ignored --nocapture"]
async fn a_chat_file_of_50_000_messages() {
    use std::time::{Duration, Instant};

    use super::body::Checked;
    use super::may::Asker;
    use super::write::{Draft, MAX_QUEUED, submit};

    const MESSAGES: usize = 50_000;
    // A family's lengths, cycled: 83 characters on average.
    const LENGTHS: [usize; 4] = [12, 40, 80, 200];
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    let mut cvs = vec![(fam.clone(), vec!["u_amy", "u_ted", "u_mia"])];
    for pair in [["u_amy", "u_ted"], ["u_amy", "u_mia"], ["u_ted", "u_mia"]] {
        let r = ask(
            &x,
            pair[0],
            "POST",
            "/chat/conversations",
            Some(json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": pair[1] }] })),
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
        cvs.push((r.json["id"].as_str().unwrap().to_owned(), pair.to_vec()));
    }
    let asker = |person: &str| {
        let m = lock(&core.model);
        Asker {
            person: person.to_owned(),
            home: "p_home".to_owned(),
            chat: super::rights::of(&m, "p_home", person),
            on: true,
        }
    };
    let words = |i: usize| {
        let fill = format!("{i} The washing is done, who takes the bins out tonight? Bread is in the oven. ");
        fill.repeat(4)
            .chars()
            .take(LENGTHS[i % LENGTHS.len()])
            .collect::<String>()
    };
    let started = Instant::now();
    let mut written = 0;
    while written < MESSAGES {
        let mut set = tokio::task::JoinSet::new();
        let upto = (written + MAX_QUEUED - 16).min(MESSAGES);
        for i in written..upto {
            let (cv, writers) = &cvs[i % cvs.len()];
            let d = Draft {
                asker: asker(writers[(i / cvs.len()) % writers.len()]),
                cv: cv.clone(),
                key: key(),
                body: Checked {
                    parts: text(&words(i)),
                    mentions: Default::default(),
                    things: Default::default(),
                    words: true,
                },
                unseen: Default::default(),
                reply_to: None,
                reply_to_key: None,
                picture: None,
                waited: None,
                via: None,
                at_home: true,
            };
            let core = core.clone();
            set.spawn(async move { submit(&core, "p_home", d).await.map(|_| ()) });
        }
        while let Some(r) = set.join_next().await {
            r.unwrap().unwrap();
        }
        written = upto;
    }
    let writing = started.elapsed();
    let chat_db = x.h.dir.join("chat").join("p_home").join("chat.db");
    let pages = |c: &Connection| {
        let q = |s: &str| c.query_row(s, [], |r| r.get::<_, i64>(0)).unwrap();
        (
            q("PRAGMA page_count") * q("PRAGMA page_size"),
            q("PRAGMA freelist_count"),
        )
    };
    let (stored, written_size, free) = file(&core, move |c, _| {
        c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        let n: i64 = c
            .query_row("SELECT count(*) FROM message WHERE kind = 'text'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let (size, free) = pages(c);
        (n, size, free)
    })
    .await;
    assert_eq!(
        stored,
        i64::try_from(MESSAGES).unwrap(),
        "every message, besides the conversations' own lines"
    );
    assert_eq!(
        std::fs::metadata(&chat_db).unwrap().len(),
        u64::try_from(written_size).unwrap()
    );

    // Opening it on the writer, the file closed first: the median of 5.
    let mut opens = Vec::new();
    for _ in 0..5 {
        let took = core
            .db
            .call(|d| {
                d.chat_close("p_home");
                let t = Instant::now();
                let open = d
                    .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                    .is_some();
                Ok((t.elapsed(), open))
            })
            .await
            .unwrap();
        assert!(took.1);
        opens.push(took.0);
    }
    // A person's overview: the first with the file closed, then again.
    let (mut cold, mut warm) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        core.db
            .call(|d| {
                d.chat_close("p_home");
                Ok(())
            })
            .await
            .unwrap();
        for list in [&mut cold, &mut warm] {
            let t = Instant::now();
            let r = ask(&x, "u_ted", "GET", "/chat/conversations", None).await;
            list.push(t.elapsed());
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            assert_eq!(r.json.as_array().map(Vec::len), Some(3), "Family and Ted's two");
        }
    }
    let median = |v: &mut Vec<Duration>| {
        v.sort();
        v[v.len() / 2].as_secs_f64() * 1000.0
    };
    // Compacted, then with the keys gone as the night leaves those older than 8 days.
    let compacted = file(&core, move |c, _| {
        c.execute_batch("VACUUM").unwrap();
        pages(c).0
    })
    .await;
    let keyless = file(&core, move |c, _| {
        c.execute("UPDATE message SET key = NULL", []).unwrap();
        c.execute_batch("VACUUM").unwrap();
        pages(c).0
    })
    .await;
    println!(
        "a_chat_file_of_50_000_messages ({} build, SQLite {}): {MESSAGES} messages of 83 characters on average in 4 conversations, written in {:.1} s; \
         the file {written_size} B ({:.0} B a message, {free} free pages), compacted {compacted} B, with no key {keyless} B ({:.0} B a message); \
         opening it on the writer: median {:.2} ms; a person's overview with the file closed: median {:.2} ms, open: median {:.2} ms",
        if cfg!(debug_assertions) {
            "test"
        } else {
            "optimised"
        },
        rusqlite::version(),
        writing.as_secs_f64(),
        written_size as f64 / MESSAGES as f64,
        keyless as f64 / MESSAGES as f64,
        median(&mut opens),
        median(&mut cold),
        median(&mut warm),
    );
    // The same as `key=value` lines, for tools/chat-bench/bench.mjs.
    println!(
        "file_bytes={written_size}\nfile_compacted_bytes={compacted}\nfile_keyless_bytes={keyless}\n\
         open_ms_median={:.3}\noverview_closed_ms_median={:.3}\noverview_open_ms_median={:.3}",
        median(&mut opens),
        median(&mut cold),
        median(&mut warm),
    );
}

/// A measurement of `tools/chat-bench` (docs/targets.md, "Chat"),
/// taken first: the time one stored step of chat takes on the flash of the
/// folder the test runs in (`TMPDIR`, which the bench sets to a data folder
/// of its own on the flash that holds the home's data). A message of 200
/// characters goes through the home's queue as the route stores it
/// ([`super::write::submit`]: the writer's step and its commit, with the
/// chat file's full durability, and what the writer tells after it), one
/// at a time with nothing else written, 101 times; and a commit of one page
/// on the same file alone, what the flash takes for it. The other targets
/// of the budget that hang on a step are set from the first figure.
#[tokio::test]
#[ignore = "a measurement of tools/chat-bench: cargo test -p homesm-core --locked a_stored_step_on_this_flash -- --ignored --nocapture"]
async fn a_stored_step_on_this_flash() {
    use std::time::{Duration, Instant};

    use super::body::Checked;
    use super::may::Asker;
    use super::write::{Draft, submit};

    const STEPS: usize = 101;
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "warm up").await;
    let asker = || {
        let m = lock(&core.model);
        Asker {
            person: "u_amy".to_owned(),
            home: "p_home".to_owned(),
            chat: super::rights::of(&m, "p_home", "u_amy"),
            on: true,
        }
    };
    let mut steps = Vec::with_capacity(STEPS);
    for i in 0..STEPS {
        let d = Draft {
            asker: asker(),
            cv: fam.clone(),
            key: key(),
            body: Checked {
                parts: text(&format!("{i} {}", "a".repeat(196))),
                mentions: Default::default(),
                things: Default::default(),
                words: true,
            },
            unseen: Default::default(),
            reply_to: None,
            reply_to_key: None,
            picture: None,
            waited: None,
            via: None,
            at_home: true,
        };
        let t = Instant::now();
        let stored = submit(&core, "p_home", d).await.unwrap();
        steps.push(t.elapsed());
        assert!(!stored.again);
    }
    // A commit of one page on the same file, the flash's part of a step.
    let mut commits: Vec<Duration> = core
        .db
        .call(|d| {
            let c = &d
                .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                .ok_or("the file")?
                .conn;
            let mut out = Vec::with_capacity(STEPS);
            for i in 0..STEPS {
                // A row of its own in the test's file, a new value each time:
                // one page written and committed.
                let t = Instant::now();
                c.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES ('bench_commit', ?1)",
                    [i.to_string()],
                )
                .map_err(|e| e.to_string())?;
                out.push(t.elapsed());
            }
            Ok(out)
        })
        .await
        .unwrap();
    let ms = |v: &mut Vec<Duration>, q: f64| {
        v.sort();
        let i = ((q * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1;
        v[i].as_secs_f64() * 1000.0
    };
    let dir = std::env::temp_dir();
    println!(
        "a_stored_step_on_this_flash ({} build, SQLite {}, in {}): a message of 200 characters stored alone, {STEPS} times: \
         median {:.3} ms, 95 in 100 within {:.3} ms; a commit of one page on the same file: median {:.3} ms, 95 in 100 within {:.3} ms",
        if cfg!(debug_assertions) {
            "test"
        } else {
            "optimised"
        },
        rusqlite::version(),
        dir.display(),
        ms(&mut steps, 0.5),
        ms(&mut steps, 0.95),
        ms(&mut commits, 0.5),
        ms(&mut commits, 0.95),
    );
    println!(
        "step_ms_median={:.3}\nstep_ms_p95={:.3}\ncommit_ms_median={:.3}\ncommit_ms_p95={:.3}\nsteps={STEPS}\nbuild={}",
        ms(&mut steps, 0.5),
        ms(&mut steps, 0.95),
        ms(&mut commits, 0.5),
        ms(&mut commits, 0.95),
        if cfg!(debug_assertions) {
            "test"
        } else {
            "optimised"
        },
    );
}

#[tokio::test]
async fn what_was_left_to_do_at_start_is_done_for_messages_stored_shortly_before_the_stop() {
    let x = house().await;
    let fam = family(&x).await;
    let old = say(&x, "u_amy", &fam, "old").await["place"].as_i64().unwrap();
    let recent = say(&x, "u_amy", &fam, "recent").await["place"].as_i64().unwrap();
    // Both still have something to do; the core stopped just after the
    // recent one, half an hour after the old one.
    let fam2 = fam.clone();
    file(x.core(), move |c, h| {
        *h = Held::default();
        c.execute(
            "UPDATE message SET todo = '{\"alert\":true}' WHERE conversation = ?1 AND kind = 'text'",
            [&fam2],
        )
        .unwrap();
        c.execute(
            "UPDATE message SET at = at + ?3 WHERE conversation = ?1 AND place = ?2",
            params![fam2, recent, 30 * MINUTE],
        )
        .unwrap();
    })
    .await;
    let todo = |x: &House| {
        let fam2 = fam.clone();
        let core = x.core().clone();
        async move {
            core.db
                .call(move |d| {
                    let f = d.chat("p_home", crate::db::ChatOpen::Existing, now_ms())?.unwrap();
                    let mut st = f
                        .conn
                        .prepare("SELECT place, todo FROM message WHERE conversation = ?1 AND kind = 'text' ORDER BY place")
                        .map_err(|e| e.to_string())?;
                    let rows = st
                        .query_map([&fam2], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?.is_some())))
                        .map_err(|e| e.to_string())?;
                    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())
                })
                .await
                .unwrap()
        }
    };
    // The core started again an hour later.
    super::todo::at_start(x.core(), now_ms() + 60 * MINUTE).await;
    // The old one is dropped at once; the recent one was handed over, and
    // is cleared with the writer's next writing of what it holds.
    assert_eq!(todo(&x).await, [(old, false), (recent, true)]);
    super::idle::minute(x.core(), now_ms()).await;
    assert_eq!(todo(&x).await, [(old, false), (recent, false)]);
}

#[tokio::test]
async fn a_message_written_at_a_wall_panel_is_changed_there_for_five_minutes() {
    let x = house().await;
    let fam = family(&x).await;
    let p = x.put("POST", "/panels", json!({ "name": "Kitchen" })).await;
    let panel = p["id"].as_str().unwrap().to_owned();
    // A panel without a PIN takes no message.
    let r = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": key(), "parts": text("x"), "via": { "panel": panel } }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/via/panel"));
    x.put("PUT", &format!("/panels/{panel}/pin"), json!({ "pin": "4711" }))
        .await;
    let r = send(
        &x,
        "u_amy",
        &fam,
        json!({ "client_id": key(), "parts": text("x"), "via": { "panel": panel, "as": "u_gran" } }),
    )
    .await;
    assert_eq!(
        r.json["error"]["field"],
        json!("/via/as"),
        "Gran is not in Family"
    );
    let r = send(&x, "u_amy", &fam, json!({ "client_id": key(), "parts": text("Milk is in the fridge"), "via": { "panel": panel, "as": "u_ted" } })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let m = r.json["message"].clone();
    assert_eq!(
        m["via"],
        json!({ "panel": panel, "panel_name": "Kitchen", "as": "u_ted" })
    );
    let id = m["id"].as_str().unwrap().to_owned();
    // Nothing was said to the home from there.
    let (fam2, place) = (fam.clone(), m["place"].as_i64().unwrap());
    let todo: Option<String> = file(x.core(), move |c, _| {
        c.query_row(
            "SELECT todo FROM message WHERE conversation = ?1 AND place = ?2",
            params![fam2, place],
            |r| r.get(0),
        )
        .unwrap()
    })
    .await;
    assert!(!todo.unwrap_or_default().contains("rules"));
    let edit = json!({ "parts": text("Milk is gone"), "wording": m["wording"] });
    let r = ask(&x, "u_amy", "PATCH", &path(&fam, &id, ""), Some(edit.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "changed only at the panel");
    // A page in panel mode the hub does not know names no panel (`?panel=`):
    // it changes nothing written at one.
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &path(&fam, &id, "?panel="),
        Some(edit.clone()),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "no panel named: {}", r.json);
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &path(&fam, &id, &format!("?panel={panel}")),
        Some(edit),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Another member's request that names the panel gains nothing: only the
    // sign-in that wrote it there changes or removes it there.
    let wording = r.json["message"]["wording"].clone();
    for (method, body) in [
        (
            "PATCH",
            Some(json!({ "parts": text("Ted was here"), "wording": wording })),
        ),
        ("DELETE", None),
    ] {
        let r = ask(
            &x,
            "u_mia",
            method,
            &path(&fam, &id, &format!("?panel={panel}")),
            body,
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method}: {}", r.json);
    }
    let r = ask(&x, "u_amy", "GET", &path(&fam, &id, ""), None).await;
    assert_eq!(r.json["message"]["parts"][0]["text"], json!("Milk is gone"));
    // Five minutes later, not even there; removed then by who runs it.
    let fam2 = fam.clone();
    file(x.core(), move |c, _| {
        c.execute(
            "UPDATE message SET at = at - ?3 WHERE conversation = ?1 AND place = ?2",
            params![fam2, place, 6 * MINUTE],
        )
        .unwrap();
    })
    .await;
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &path(&fam, &id, &format!("?panel={panel}")),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = ask(&x, "u_amy", "DELETE", &path(&fam, &id, ""), None).await;
    assert_eq!(r.status, StatusCode::OK, "Amy runs Family: {}", r.json);
}

#[test]
fn everyone_above_twenty_people_only_by_who_runs_it() {
    use super::may::{Act, Asker, View, may};
    use super::rights::{Chat, Level};
    let a = Asker {
        person: "u_amy".into(),
        home: "p_home".into(),
        chat: Chat {
            level: Level::Full,
            with: None,
            admin: false,
        },
        on: true,
    };
    let v = |runs| View {
        kind: "group".into(),
        member: true,
        runs,
        read_only: false,
    };
    assert!(may(&a, &Act::Everyone { people: 20 }, Some(&v(false))).is_ok());
    let e = may(&a, &Act::Everyone { people: 21 }, Some(&v(false))).unwrap_err();
    assert_eq!(e.code, "forbidden");
    assert!(may(&a, &Act::Everyone { people: 100 }, Some(&v(true))).is_ok());
}
