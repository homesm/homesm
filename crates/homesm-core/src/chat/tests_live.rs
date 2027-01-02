//! Chat on real event connections (docs/contracts/api.md, "Chat kept in
//! HomeSM", "Live", "Alerts", and "The event connection"): two people with
//! a page each, a
//! message, a writing mark, a read mark, an alert and its clear; being out;
//! a bare number for a member who joined later and `reset`; a muted
//! conversation and quiet hours; a person who shows no marks; an alert on
//! every connection whatever it holds; a message written at a wall
//! panel naming who was chosen; a page in panel mode with no alert,
//! clear, overview, count or mark; a message of the home replying to
//! a person, and an edit counting a read mark that waits; the
//! topics' gate and chat turned off; the pointer form of a large message;
//! the bus's one event a change; the first state's 64 KiB and an alert's
//! 300 characters; the overview's queue overflowing and the topic alone
//! loading again; an outside channel told without the words, seen through
//! a stand-in channel and in no activity entry; what the night takes
//! away, the home's chat erased and one's own erased reaching the pages; a
//! connection holding chat's topics told 1001 at the core's stop, on the
//! home's listener and through the tunnel door.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use homesm_base::time::now_ms;
use serde_json::{Value as Json, json};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::tests_rights::{House, house};
use crate::api::tests::{Answer, As, call, events, next_json, session, token};
use crate::core::{Core, lock};
use crate::events::Topic;

pub(super) type Ws = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

const HERE: Option<&str> = Some("127.0.0.1");

async fn ask(x: &House, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    let s = session(x.core(), who);
    call(x.core(), As::Cookie(&s), HERE, method, path, body, &[]).await
}

pub(super) fn key() -> String {
    homesm_base::ids::random(32)
        .chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { 'a' })
        .collect()
}

/// A group conversation Amy runs, with these people.
pub(super) async fn group(x: &House, name: &str, people: &[&str]) -> String {
    let members: Vec<Json> = people
        .iter()
        .map(|p| json!({ "kind": "person", "id": p }))
        .collect();
    let r = ask(
        x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(json!({ "kind": "group", "client_id": key(), "name": name, "members": members })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["id"].as_str().unwrap().to_owned()
}

/// Writes a message; it is stored new.
pub(super) async fn say(x: &House, who: &str, cv: &str, parts: Json) -> Json {
    let r = ask(
        x,
        who,
        "POST",
        &format!("/chat/conversations/{cv}/messages"),
        Some(json!({ "client_id": key(), "parts": parts })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json.clone()
}

pub(super) fn text(s: &str) -> Json {
    json!([{ "kind": "text", "text": s }])
}

pub(super) async fn op(ws: &mut Ws, v: Json) {
    ws.send(WsMessage::Text(v.to_string().into())).await.unwrap();
}

/// A connection of a person's session, subscribed to `topics`, once every
/// one of them has its state.
pub(super) async fn open(x: &House, who: &str, topics: &[&str]) -> Ws {
    let s = session(x.core(), who);
    let mut ws = events(x.core(), &s).await;
    op(&mut ws, json!({ "op": "sub", "topics": topics })).await;
    let mut want: Vec<String> = topics.iter().map(|t| (*t).to_owned()).collect();
    while !want.is_empty() {
        let v = next_json(&mut ws).await;
        assert_ne!(v["type"], json!("error"), "{v}");
        if v["type"] == json!("state")
            && let Some(i) = want.iter().position(|t| v["topic"] == json!(t))
        {
            want.remove(i);
        }
    }
    ws
}

pub(super) fn is(v: &Json, kind: &str, topic: Option<&str>) -> bool {
    v["type"] == json!(kind) && topic.is_none_or(|t| v["topic"] == json!(t))
}

/// Frames until one matches: that one.
pub(super) async fn until(ws: &mut Ws, what: &str, f: impl Fn(&Json) -> bool) -> Json {
    for _ in 0..200 {
        let v = next_json(ws).await;
        if f(&v) {
            return v;
        }
    }
    panic!("{what}: not seen");
}

/// Frames until each of `what` was seen once, in whatever order they come:
/// the frame each matched.
type Wanted<'a> = (&'a str, &'a dyn Fn(&Json) -> bool);

async fn each(ws: &mut Ws, what: &[Wanted<'_>]) -> Vec<Json> {
    let mut got: Vec<Option<Json>> = vec![None; what.len()];
    for _ in 0..200 {
        if got.iter().all(Option::is_some) {
            break;
        }
        let v = next_json(ws).await;
        if let Some(i) = (0..what.len()).find(|i| got[*i].is_none() && (what[*i].1)(&v)) {
            got[i] = Some(v);
        }
    }
    got.into_iter()
        .zip(what)
        .map(|(g, (name, _))| g.unwrap_or_else(|| panic!("{name}: not seen")))
        .collect()
}

/// An event connection with a token, not a session.
async fn events_bearer(c: &Arc<Core>, secret: &str) -> Ws {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .route("/ws/v1/events", axum::routing::get(crate::ws::events))
        .with_state(c.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    let mut req = format!("ws://{addr}/ws/v1/events").into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {secret}").parse().unwrap());
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    tokio_tungstenite::client_async(req, stream).await.unwrap().0
}

/// What arrives within `ms`.
async fn within(ws: &mut Ws, ms: u64) -> Vec<Json> {
    let mut out = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_millis(ms), ws.next()).await {
            Ok(Some(Ok(WsMessage::Text(t)))) => out.push(serde_json::from_str(t.as_str()).unwrap()),
            Ok(Some(Ok(_))) => {}
            _ => return out,
        }
    }
}

pub(super) fn topic(cv: &str) -> String {
    format!("chat:{cv}")
}

// ------------------------------------------------------------------ two people

#[tokio::test]
async fn two_people_a_message_a_writing_mark_a_read_mark_an_alert_and_a_clear() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    let mut amy = open(&x, "u_amy", &[&t]).await;
    let mut pat = open(&x, "u_pat", &[&t, "chats", "chat_count"]).await;
    // Pat's phone, which has the conversation not open.
    let mut phone = open(&x, "u_pat", &["chats"]).await;

    let w = say(&x, "u_amy", &cv, text("Train at 9")).await;
    let m = &w["message"];
    let epoch = w["epoch"].as_str().unwrap().to_owned();
    // Pat's page: the change with its number, the overview, the badge.
    let got = each(
        &mut pat,
        &[
            ("the change", &|v: &Json| is(v, "changed", Some(&t))),
            ("the summary", &|v: &Json| is(v, "changed", Some("chats"))),
            ("the badge", &|v: &Json| is(v, "changed", Some("chat_count"))),
            ("the alert", &|v: &Json| is(v, "chat_alert", None)),
        ],
    )
    .await;
    let (c, s, n) = (&got[0], &got[1], &got[2]);
    assert_eq!(c["data"]["seq"], m["rev"]);
    assert_eq!(c["data"]["epoch"], json!(epoch));
    assert_eq!(c["data"]["message"]["parts"][0]["alt"], json!("Train at 9"));
    assert!(
        c["data"]["message"].get("client_id").is_none(),
        "the key goes to its writer only"
    );
    assert_eq!(
        (
            s["data"]["id"].clone(),
            s["data"]["unread"].clone(),
            s["data"]["last"]["line"].clone()
        ),
        (json!(cv), json!(1), json!("Train at 9"))
    );
    assert_eq!(n["data"], json!({ "unread": 1, "mentions": 0 }));
    // Amy's own page gets her message with its key.
    let c = until(&mut amy, "her own change", |v| is(v, "changed", Some(&t))).await;
    assert_eq!(c["data"]["message"]["client_id"], m["client_id"]);
    // Every connection of Pat's is alerted, whatever topics it holds:
    // the page that has it open leaves out its own browser alert.
    let a = until(&mut phone, "the alert", |v| is(v, "chat_alert", None)).await;
    let d = &a["data"];
    assert_eq!(
        (
            d["home"].clone(),
            d["conversation"].clone(),
            d["name"].clone(),
            d["kind"].clone(),
            d["author_name"].clone(),
            d["text"].clone(),
            d["why"].clone(),
            d["picture"].clone()
        ),
        (
            json!("p_home"),
            json!(cv),
            json!("Trip"),
            json!("group"),
            json!("amy"),
            json!("Train at 9"),
            json!("all"),
            json!(false)
        ),
        "{a}"
    );
    assert_eq!(
        (d["message"].clone(), d["place"].clone()),
        (m["id"].clone(), m["place"].clone())
    );
    assert!(d.get("quiet").is_none());
    assert_eq!(got[3], a, "the same alert on the page that holds it");

    // A writing mark reaches Pat's page, once in three seconds.
    op(&mut amy, json!({ "op": "typing", "conversation": cv })).await;
    let ty = until(&mut pat, "the writing mark", |v| is(v, "typing", None)).await;
    assert_eq!(
        ty["data"],
        json!({ "conversation": cv, "by": "u_amy", "ttl_ms": 6000 })
    );
    op(&mut amy, json!({ "op": "typing", "conversation": cv })).await;
    assert!(
        !within(&mut pat, 300).await.iter().any(|v| is(v, "typing", None)),
        "a second within three seconds is dropped"
    );
    assert!(
        !within(&mut phone, 100)
            .await
            .iter()
            .any(|v| is(v, "typing", None)),
        "not to a page that has it not open"
    );

    // Pat reads it: Amy's page sees the mark, the phone's alert is settled,
    // the badge goes down.
    let r = ask(
        &x,
        "u_pat",
        "POST",
        &format!("/chat/conversations/{cv}/read"),
        Some(json!({ "seq": m["rev"], "epoch": epoch })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let rd = until(&mut amy, "the read mark", |v| is(v, "read", None)).await;
    assert_eq!(
        rd["data"],
        json!({ "conversation": cv, "epoch": epoch, "by": "u_pat", "seq": m["rev"] })
    );
    let cl = until(&mut phone, "the clear", |v| is(v, "chat_clear", None)).await;
    assert_eq!(
        cl["data"],
        json!({ "home": "p_home", "conversation": cv, "epoch": epoch, "up_to": m["rev"] })
    );
    let n = until(&mut pat, "the badge", |v| is(v, "changed", Some("chat_count"))).await;
    assert_eq!(n["data"], json!({ "unread": 0, "mentions": 0 }));
    // Writing marks never go on the bus.
    let mut bus = x.core().bus.subscribe();
    op(&mut pat, json!({ "op": "typing", "conversation": cv })).await;
    until(&mut amy, "Pat's writing mark", |v| is(v, "typing", None)).await;
    assert!(
        chat_events(&mut bus).is_empty(),
        "nothing on the bus for a writing mark"
    );

    // A mention of Pat alerts as a mention; a reply to Pat as a reply.
    say(
        &x,
        "u_amy",
        &cv,
        json!([{ "kind": "person", "person": "u_pat" }, { "kind": "text", "text": " look" }]),
    )
    .await;
    let a = until(&mut phone, "a mention", |v| is(v, "chat_alert", None)).await;
    assert_eq!(
        (a["data"]["why"].clone(), a["data"]["text"].clone()),
        (json!("mention"), json!("@pat look"))
    );
    let mine = say(&x, "u_pat", &cv, text("Me too")).await;
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/messages"),
        Some(json!({ "client_id": key(), "parts": text("Great"), "reply_to": mine["message"]["id"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let a = until(&mut phone, "a reply", |v| {
        is(v, "chat_alert", None) && v["data"]["message"] == r.json["message"]["id"]
    })
    .await;
    assert_eq!(a["data"]["why"], json!("reply"));
}

// ------------------------------------------------------------------ being out

#[tokio::test]
async fn being_out_is_the_last_frame_and_subscribing_again_is_refused() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat", "u_gran"]).await;
    let t = topic(&cv);
    let mut pat = open(&x, "u_pat", &[&t, "chats"]).await;
    let mut phone = open(&x, "u_pat", &["chat_count"]).await;
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/chat/conversations/{cv}/members?member=u_pat"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let got = each(
        &mut pat,
        &[
            ("being out", &|v: &Json| is(v, "changed", Some(&t))),
            ("out of the overview", &|v: &Json| is(v, "changed", Some("chats"))),
        ],
    )
    .await;
    assert_eq!(got[0]["data"]["out"], json!(true), "{}", got[0]);
    assert_eq!(got[1]["data"], json!({ "id": cv, "removed": true }));
    until(&mut phone, "the clear", |v| is(v, "chat_clear", None)).await;
    // The topic ended: nothing more of it, and asking again is refused.
    say(&x, "u_amy", &cv, text("Without Pat")).await;
    assert!(!within(&mut pat, 300).await.iter().any(|v| v["topic"] == json!(t)));
    op(&mut pat, json!({ "op": "sub", "topics": [t] })).await;
    let e = until(&mut pat, "the refusal", |v| is(v, "error", Some(&t))).await;
    assert_eq!(e["error"]["code"], json!("not_member"));
}

#[tokio::test]
async fn a_conversation_held_and_loaded_anew_is_left_and_subscribed_again_and_answered_whole() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    say(&x, "u_amy", &cv, text("One")).await;
    let mut pat = open(&x, "u_pat", &[&t]).await;
    // A second subscription to a topic held is passed over.
    op(&mut pat, json!({ "op": "sub", "topics": [t] })).await;
    assert!(!within(&mut pat, 300).await.iter().any(|v| v["topic"] == json!(t)));
    // A page whose copy is of another epoch leaves it and subscribes again
    // without since: the topic's whole state, then its changes.
    op(&mut pat, json!({ "op": "unsub", "topics": [t] })).await;
    op(&mut pat, json!({ "op": "sub", "topics": [t] })).await;
    let s = until(&mut pat, "the whole state", |v| is(v, "state", Some(&t))).await;
    assert!(s["data"].get("upto").is_none(), "{s}");
    assert!(
        s["data"]["messages"]
            .as_array()
            .is_some_and(|m| m.iter().any(|m| m["parts"][0]["text"] == json!("One"))),
        "{s}"
    );
    say(&x, "u_amy", &cv, text("Two")).await;
    let c = until(&mut pat, "the change", |v| is(v, "changed", Some(&t))).await;
    assert_eq!(c["data"]["message"]["parts"][0]["text"], json!("Two"));
}

// ------------------------------------------------------------------ numbers

#[tokio::test]
async fn a_member_who_joined_later_gets_a_bare_number_and_a_number_that_cannot_be_caught_up_is_reset() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    let early = say(&x, "u_amy", &cv, text("Before Gran")).await["message"].clone();
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_gran" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut gran = open(&x, "u_gran", &[&t]).await;
    let mut pat = open(&x, "u_pat", &[&t]).await;
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &format!(
            "/chat/conversations/{cv}/messages/{}",
            early["id"].as_str().unwrap()
        ),
        Some(json!({ "parts": text("Before Gran, edited"), "wording": early["wording"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let seq = r.json["message"]["rev"].clone();
    let bare = until(&mut gran, "the bare number", |v| is(v, "changed", Some(&t))).await;
    assert_eq!(bare["data"]["seq"], seq);
    assert!(bare["data"].get("message").is_none(), "{bare}");
    let whole = until(&mut pat, "the change", |v| is(v, "changed", Some(&t))).await;
    assert_eq!(
        whole["data"]["message"]["parts"][0]["alt"],
        json!("Before Gran, edited")
    );
    // A page that holds a number above the newest is answered reset.
    let s = session(x.core(), "u_gran");
    let mut other = events(x.core(), &s).await;
    op(
        &mut other,
        json!({ "op": "sub", "topics": [t], "since": { t.clone(): 9_999 } }),
    )
    .await;
    let st = until(&mut other, "the state", |v| is(v, "state", Some(&t))).await;
    assert_eq!(st["data"]["reset"], json!(true), "{st}");
    // A since it can be caught up from: only what changed after it.
    let new = say(&x, "u_amy", &cv, text("After")).await["message"].clone();
    op(&mut gran, json!({ "op": "resync", "topic": t, "since": seq })).await;
    let st = until(&mut gran, "the resync", |v| is(v, "state", Some(&t))).await;
    let ids: Vec<Json> = st["data"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].clone())
        .collect();
    assert_eq!(ids, [new["id"].clone()]);
    assert_eq!(st["data"]["upto"], new["rev"]);
}

// ------------------------------------------------------------------ mute, quiet hours

#[tokio::test]
async fn a_muted_conversation_alerts_nobody_and_quiet_hours_make_an_alert_silent() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let mut phone = open(&x, "u_pat", &["chats"]).await;
    let r = ask(
        &x,
        "u_pat",
        "PATCH",
        &format!("/chat/conversations/{cv}/mine"),
        Some(json!({ "muted": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let s = until(&mut phone, "the overview says muted", |v| {
        is(v, "changed", Some("chats"))
    })
    .await;
    assert_eq!(s["data"]["muted"], json!(true));
    say(
        &x,
        "u_amy",
        &cv,
        json!([{ "kind": "person", "person": "u_pat" }, { "kind": "text", "text": " now" }]),
    )
    .await;
    until(&mut phone, "the summary", |v| is(v, "changed", Some("chats"))).await;
    assert!(
        !within(&mut phone, 300)
            .await
            .iter()
            .any(|v| is(v, "chat_alert", None)),
        "muted: not even a mention"
    );
    ask(
        &x,
        "u_pat",
        "PATCH",
        &format!("/chat/conversations/{cv}/mine"),
        Some(json!({ "muted": false })),
    )
    .await;
    // Quiet hours now, which silence the home's notifications.
    {
        let mut m = lock(&x.core().model);
        let tz = m.tz_of("p_home").clone();
        let h = tz.civil(now_ms()).hour;
        m.quiet.homes.insert(
            "p_home".into(),
            crate::quiet::Settings {
                on: true,
                from: format!("{:02}:00", (h + 23) % 24),
                until: format!("{:02}:00", (h + 2) % 24),
                ..Default::default()
            },
        );
    }
    say(&x, "u_amy", &cv, text("Good night")).await;
    let a = until(&mut phone, "a silent alert", |v| is(v, "chat_alert", None)).await;
    assert_eq!(
        (a["data"]["text"].clone(), a["data"]["quiet"].clone()),
        (json!("Good night"), json!(true))
    );
}

// ------------------------------------------------------------------ marks

#[tokio::test]
async fn a_person_who_shows_no_marks_gives_and_gets_none() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    let r = ask(
        &x,
        "u_pat",
        "PATCH",
        "/people/u_pat/chat",
        Some(json!({ "show_marks": false })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut amy = open(&x, "u_amy", &[&t]).await;
    let mut pat = open(&x, "u_pat", &[&t]).await;
    let mut pat2 = open(&x, "u_pat", &[&t]).await;
    let m = say(&x, "u_amy", &cv, text("Hi")).await;
    until(&mut pat, "the change", |v| is(v, "changed", Some(&t))).await;
    op(&mut amy, json!({ "op": "typing", "conversation": cv })).await;
    op(&mut pat, json!({ "op": "typing", "conversation": cv })).await;
    let r = ask(
        &x,
        "u_pat",
        "POST",
        &format!("/chat/conversations/{cv}/read"),
        Some(json!({ "seq": m["message"]["rev"], "epoch": m["epoch"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // Pat's own other page follows Pat's own mark.
    let own = until(&mut pat2, "one's own mark", |v| is(v, "read", None)).await;
    assert_eq!(own["data"]["by"], json!("u_pat"));
    let seen_amy = within(&mut amy, 400).await;
    assert!(
        !seen_amy
            .iter()
            .any(|v| is(v, "read", None) || is(v, "typing", None)),
        "Amy sees neither Pat's mark nor Pat writing: {seen_amy:?}"
    );
    let seen_pat = within(&mut pat, 200).await;
    assert!(
        !seen_pat.iter().any(|v| is(v, "typing", None)),
        "Pat gets no one's"
    );
}

// ------------------------------------------------------------------ the panel

/// An event connection of a person's session opened with `query` in its
/// address, as a page in panel mode opens it (`panel=pn_…`).
async fn events_at(c: &Arc<Core>, who: &str, query: &str) -> Ws {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .route("/ws/v1/events", axum::routing::get(crate::ws::events))
        .with_state(c.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    let mut req = format!("ws://{addr}/ws/v1/events?{query}")
        .into_client_request()
        .unwrap();
    let s = session(c, who);
    req.headers_mut()
        .insert("cookie", format!("{}={s}", crate::api::COOKIE).parse().unwrap());
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    tokio_tungstenite::client_async(req, stream).await.unwrap().0
}

/// A wall panel of the home with a PIN: its id.
async fn kitchen_panel(x: &House) -> String {
    let p = x.put("POST", "/panels", json!({ "name": "Kitchen" })).await;
    let panel = p["id"].as_str().unwrap().to_owned();
    x.put("PUT", &format!("/panels/{panel}/pin"), json!({ "pin": "4711" }))
        .await;
    panel
}

#[tokio::test]
async fn a_wall_panel_message_alerts_the_others_naming_who_was_chosen_and_never_its_sign_in() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat", "u_leo"]).await;
    let t = topic(&cv);
    let panel = kitchen_panel(&x).await;
    // The wall panel shows the conversation on Amy's sign-in.
    let mut wall = open(&x, "u_amy", &[&t]).await;
    let mut amy_phone = open(&x, "u_amy", &["chats"]).await;
    let mut pat = open(&x, "u_pat", &["chats"]).await;
    let mut leo = open(&x, "u_leo", &["chats"]).await;
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/messages"),
        Some(
            json!({ "client_id": key(), "parts": text("Milk is in the fridge"), "via": { "panel": panel, "as": "u_leo" } }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let a = until(&mut pat, "the alert", |v| is(v, "chat_alert", None)).await;
    assert_eq!(a["data"]["text"], json!("Milk is in the fridge"));
    // Named as the message shows its writer: the one chosen under "Who is
    // writing?", the sign-in's person its author.
    assert_eq!(
        (a["data"]["author_name"].clone(), a["data"]["author"].clone()),
        (json!("leo"), json!({ "kind": "person", "id": "u_amy" }))
    );
    let c = until(&mut wall, "the change", |v| is(v, "changed", Some(&t))).await;
    assert_eq!(c["data"]["message"]["via"]["panel"], json!(panel));
    assert!(
        !within(&mut wall, 300)
            .await
            .iter()
            .any(|v| is(v, "chat_alert", None))
    );
    assert!(
        !within(&mut amy_phone, 100)
            .await
            .iter()
            .any(|v| is(v, "chat_alert", None)),
        "never to the sign-in it was written on"
    );
    assert!(
        !within(&mut leo, 100)
            .await
            .iter()
            .any(|v| is(v, "chat_alert", None)),
        "nor to the one chosen, whom it shows as its writer (A60)"
    );
}

#[tokio::test]
async fn a_page_in_panel_mode_gets_no_alert_clear_overview_or_count_and_passes_no_mark() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    let panel = kitchen_panel(&x).await;
    let mut amy = open(&x, "u_amy", &[&t]).await;
    let mut phone = open(&x, "u_pat", &["chats"]).await;
    // Pat's sign-in on the wall: the conversation, and nothing else of chat.
    let mut wall = events_at(x.core(), "u_pat", &format!("panel={panel}")).await;
    op(
        &mut wall,
        json!({ "op": "sub", "topics": [t, "chats", "chat_count"] }),
    )
    .await;
    let got = each(
        &mut wall,
        &[
            ("the conversation", &|v: &Json| is(v, "state", Some(&t))),
            ("no overview", &|v: &Json| is(v, "error", Some("chats"))),
            ("no count", &|v: &Json| is(v, "error", Some("chat_count"))),
        ],
    )
    .await;
    assert_eq!(
        (&got[1]["error"]["code"], &got[2]["error"]["code"]),
        (&json!("forbidden"), &json!("forbidden"))
    );
    // A message: the panel's page shows it, and gets no alert; Pat's phone
    // does.
    let m = say(&x, "u_amy", &cv, text("Dinner at 7")).await;
    until(&mut wall, "the change", |v| is(v, "changed", Some(&t))).await;
    until(&mut phone, "the alert", |v| is(v, "chat_alert", None)).await;
    assert!(
        !within(&mut wall, 300)
            .await
            .iter()
            .any(|v| is(v, "chat_alert", None)),
        "no alert at a wall panel"
    );
    // No writing mark passes from it; one from Pat's own page does.
    op(&mut wall, json!({ "op": "typing", "conversation": cv })).await;
    assert!(
        !within(&mut amy, 300).await.iter().any(|v| is(v, "typing", None)),
        "none from a wall panel"
    );
    let mut page = open(&x, "u_pat", &[&t]).await;
    op(&mut page, json!({ "op": "typing", "conversation": cv })).await;
    until(&mut amy, "Pat's writing mark from a page", |v| {
        is(v, "typing", None)
    })
    .await;
    // It moves no read mark: refused before anything is read, also from a
    // page in panel mode the hub does not know as a panel (`?panel=`).
    let epoch = m["epoch"].clone();
    for q in [format!("?panel={panel}"), "?panel=".to_owned()] {
        let r = ask(
            &x,
            "u_pat",
            "POST",
            &format!("/chat/conversations/{cv}/read{q}"),
            Some(json!({ "seq": m["message"]["rev"], "epoch": epoch })),
        )
        .await;
        assert_eq!(
            (r.status, r.json["error"]["code"].clone()),
            (StatusCode::FORBIDDEN, json!("forbidden")),
            "{q}: {}",
            r.json
        );
    }
    // Read on Pat's own page: the phone's alert is settled, the panel gets
    // no clear.
    let r = ask(
        &x,
        "u_pat",
        "POST",
        &format!("/chat/conversations/{cv}/read"),
        Some(json!({ "seq": m["message"]["rev"], "epoch": epoch })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    until(&mut phone, "the clear", |v| is(v, "chat_clear", None)).await;
    assert!(
        !within(&mut wall, 300)
            .await
            .iter()
            .any(|v| is(v, "chat_clear", None)),
        "no clear at a wall panel"
    );
    // A panel that is no panel of this home reaches no topic of chat; the
    // connection stays for the rest.
    let mut wrong = events_at(x.core(), "u_pat", "panel=pn_nosuch").await;
    op(&mut wrong, json!({ "op": "sub", "topics": [t, "system"] })).await;
    let got = each(
        &mut wrong,
        &[
            ("refused", &|v: &Json| is(v, "error", Some(&t))),
            ("the rest", &|v: &Json| is(v, "state", Some("system"))),
        ],
    )
    .await;
    assert_eq!(got[0]["error"]["code"], json!("invalid"), "{}", got[0]);
    // A page in panel mode in a browser the hub does not know as a panel
    // names none (`?panel=`): chat serves it no topic and sends it
    // nothing.
    let mut unknown = events_at(x.core(), "u_pat", "panel=").await;
    op(
        &mut unknown,
        json!({ "op": "sub", "topics": [t, "chats", "chat_count", "system"] }),
    )
    .await;
    let got = each(
        &mut unknown,
        &[
            ("no conversation", &|v: &Json| is(v, "error", Some(&t))),
            ("no overview", &|v: &Json| is(v, "error", Some("chats"))),
            ("no count", &|v: &Json| is(v, "error", Some("chat_count"))),
            ("the rest", &|v: &Json| is(v, "state", Some("system"))),
        ],
    )
    .await;
    for g in &got[..3] {
        assert_eq!(g["error"]["code"], json!("invalid"), "{g}");
    }
    say(&x, "u_amy", &cv, text("Bring a coat")).await;
    until(&mut phone, "the alert", |v| is(v, "chat_alert", None)).await;
    assert!(
        !within(&mut unknown, 300)
            .await
            .iter()
            .any(|v| v["type"].as_str().is_some_and(|k| k.starts_with("chat")) || is(v, "changed", Some(&t))),
        "nothing of chat"
    );
}

#[tokio::test]
async fn a_message_of_the_home_that_replies_to_a_person_alerts_them_as_a_reply() {
    let x = house().await;
    let cv = group(&x, "Door", &["u_pat"]).await;
    x.put(
        "POST",
        &format!("/chat/conversations/{cv}/members"),
        json!({ "members": [{ "kind": "home" }] }),
    )
    .await;
    let mut phone = open(&x, "u_pat", &["chats"]).await;
    let asked = say(&x, "u_pat", &cv, text("Is the door locked?")).await;
    let now = now_ms();
    let d = super::write::HomeDraft {
        key: homesm_rules::MessageKey {
            run: "op_run_lock".into(),
            step: "answer".into(),
            pass: 1,
        },
        conversation: cv.clone(),
        parts: json!([{ "kind": "text", "text": "It is." }]),
        mention: None,
        reply_to: Some(homesm_rules::MessageReplyTo::Message(
            asked["message"]["id"].as_str().unwrap().to_owned(),
        )),
        still: None,
        buttons: Vec::new(),
        wait_until: None,
        quiet: false,
        source: None,
        store_by: now + 8_000,
        saver: Some("u_amy".into()),
    };
    let stored = super::write::home_message(x.core(), "p_home", d, now).await;
    let homesm_rules::Stored::Stored(id) = stored else {
        panic!("not stored: {stored:?}");
    };
    let a = until(&mut phone, "the home's reply", |v| {
        is(v, "chat_alert", None) && v["data"]["message"] == json!(id)
    })
    .await;
    assert_eq!(
        (
            a["data"]["why"].clone(),
            a["data"]["author"].clone(),
            a["data"]["author_name"].clone()
        ),
        (json!("reply"), json!({ "kind": "home" }), json!("Home"))
    );
}

#[tokio::test]
async fn an_edit_that_newly_mentions_someone_counts_their_read_mark_that_waits() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let mut phone = open(&x, "u_pat", &["chats"]).await;
    let first = say(&x, "u_amy", &cv, text("One")).await;
    let second = say(&x, "u_amy", &cv, text("Two")).await;
    let third = say(&x, "u_amy", &cv, text("Three")).await;
    let epoch = first["epoch"].clone();
    // Pat reads: the first mark is written, the next within ten seconds
    // waits to be written.
    for m in [&first, &second] {
        let r = ask(
            &x,
            "u_pat",
            "POST",
            &format!("/chat/conversations/{cv}/read"),
            Some(json!({ "seq": m["message"]["rev"], "epoch": epoch })),
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    }
    let edit = |m: &Json| json!({ "wording": m["message"]["wording"], "parts": [{ "kind": "person", "person": "u_pat" }, { "kind": "text", "text": " look" }] });
    // An edit of what Pat read, the mark still waiting: no alert.
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &format!(
            "/chat/conversations/{cv}/messages/{}",
            second["message"]["id"].as_str().unwrap()
        ),
        Some(edit(&second)),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // One of what Pat has not read: alerted, as a mention.
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &format!(
            "/chat/conversations/{cv}/messages/{}",
            third["message"]["id"].as_str().unwrap()
        ),
        Some(edit(&third)),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mentions: Vec<Json> = within(&mut phone, 600)
        .await
        .into_iter()
        .filter(|v| is(v, "chat_alert", None) && v["data"]["why"] == json!("mention"))
        .collect();
    assert_eq!(mentions.len(), 1, "{mentions:?}");
    assert_eq!(mentions[0]["data"]["message"], third["message"]["id"]);
}

// ------------------------------------------------------------------ the stop

/// A connection that holds chat's topics (a conversation, the overview and
/// the badge, a message of it just told) ends at the core's stop as every
/// event connection does, on the home's listener and through the tunnel
/// door alike: a close frame 1001 (going away), at the stop itself.
#[tokio::test]
async fn a_connection_holding_chats_topics_ends_at_the_stop_with_going_away() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    for through_door in [false, true] {
        let x = house().await;
        let core = x.core().clone();
        let cv = group(&x, "Stop", &["u_pat"]).await;
        let t = topic(&cv);
        let (mut door, mut home) = (None, None);
        let (at, line) = if through_door {
            let serving = crate::tunnel_door::start(&core, crate::app(core.clone()), &crate::tunnel_door::AT)
                .await
                .unwrap();
            let at = serving.at;
            door = Some(serving);
            (at, "PROXY TCP4 10.8.0.2 10.8.0.1 51000 80\r\n")
        } else {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let at = l.local_addr().unwrap();
            let l = crate::proxy::Listener::new(l).unwrap();
            let c = core.clone();
            home = Some(tokio::spawn(async move {
                crate::serve_home(&c, l, crate::app(c.clone())).await
            }));
            (at, "")
        };
        let mut stream = tokio::net::TcpStream::connect(at).await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stream, line.as_bytes())
            .await
            .unwrap();
        let mut req = format!("ws://{at}/ws/v1/events").into_client_request().unwrap();
        let s = session(&core, "u_pat");
        req.headers_mut()
            .insert("cookie", format!("{}={s}", crate::api::COOKIE).parse().unwrap());
        let mut ws = tokio_tungstenite::client_async(req, stream).await.unwrap().0;
        op(
            &mut ws,
            json!({ "op": "sub", "topics": [t.clone(), "chats", "chat_count"] }),
        )
        .await;
        each(
            &mut ws,
            &[
                ("the conversation", &|v: &Json| is(v, "state", Some(&t))),
                ("the overview", &|v: &Json| is(v, "state", Some("chats"))),
                ("the badge", &|v: &Json| is(v, "state", Some("chat_count"))),
            ],
        )
        .await;
        say(&x, "u_amy", &cv, text("Lights off at ten")).await;
        until(&mut ws, "the change", |v| is(v, "changed", Some(&t))).await;
        let asked = tokio::time::Instant::now();
        if through_door {
            core.stop.notify_waiters();
        } else {
            core.quit.notify_one();
        }
        let close = loop {
            match tokio::time::timeout(Duration::from_secs(3), ws.next()).await {
                Ok(Some(Ok(WsMessage::Close(f)))) => break f,
                Ok(Some(Ok(_))) => continue,
                other => panic!("door {through_door}: no close frame: {other:?}"),
            }
        };
        assert_eq!(
            close.map(|f| f.code),
            Some(CloseCode::Away),
            "door {through_door}"
        );
        assert!(
            asked.elapsed() < Duration::from_secs(2),
            "door {through_door}: {:?}",
            asked.elapsed()
        );
        drop(ws);
        let within = crate::cutoff::STOP_WAIT + Duration::from_secs(3);
        if let Some(d) = door {
            tokio::time::timeout(within, d.stop()).await.unwrap();
        }
        if let Some(h) = home {
            tokio::time::timeout(within, h).await.unwrap().unwrap().unwrap();
        }
    }
}

// ------------------------------------------------------------------ the gate

#[tokio::test]
async fn chat_topics_take_a_session_and_chat_on_and_end_when_it_is_turned_off() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    // A tool's token: forbidden on every topic of chat.
    let tool = token(x.core(), "u_amy", "tool", crate::model::Rights::administrator());
    let mut ws = events_bearer(x.core(), &tool).await;
    op(
        &mut ws,
        json!({ "op": "sub", "topics": [t, "chats", "chat_count"] }),
    )
    .await;
    for _ in 0..3 {
        let e = until(&mut ws, "a refusal", |v| is(v, "error", None)).await;
        assert_eq!(e["error"]["code"], json!("forbidden"), "{e}");
    }
    // Someone not in it.
    let mut gran = events(x.core(), &session(x.core(), "u_gran")).await;
    op(&mut gran, json!({ "op": "sub", "topics": [t] })).await;
    let e = until(&mut gran, "not a member", |v| is(v, "error", Some(&t))).await;
    assert_eq!(e["error"]["code"], json!("not_member"));
    op(&mut gran, json!({ "op": "sub", "topics": ["chat:cv_nosuch"] })).await;
    let e = until(&mut gran, "no such", |v| is(v, "error", None)).await;
    assert_eq!(
        e["error"]["code"],
        json!("not_member"),
        "the same whether it exists or not"
    );
    // Turned off: every topic of chat ends with chat_off, and is refused.
    let mut pat = open(&x, "u_pat", &[&t, "chats", "chat_count"]).await;
    x.put("PUT", "/chat", json!({ "on": false })).await;
    let mut codes = std::collections::BTreeSet::new();
    for _ in 0..3 {
        let e = until(&mut pat, "an end", |v| is(v, "error", None)).await;
        codes.insert((
            e["topic"].as_str().unwrap().to_owned(),
            e["error"]["code"].as_str().unwrap().to_owned(),
        ));
    }
    let off = |t: &str| (t.to_owned(), "chat_off".to_owned());
    assert_eq!(codes, [off("chat_count"), off("chats"), off(&t)].into());
    op(&mut pat, json!({ "op": "sub", "topics": ["chats"] })).await;
    let e = until(&mut pat, "refused while off", |v| is(v, "error", Some("chats"))).await;
    assert_eq!(e["error"]["code"], json!("chat_off"));
}

// ------------------------------------------------------------------ the bus

/// The chat events the bus carried.
fn chat_events(
    rx: &mut tokio::sync::broadcast::Receiver<Arc<crate::events::Event>>,
) -> Vec<Arc<super::live::Change>> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let Topic::Chat(c) = &ev.topic {
            out.push(c.clone());
        }
    }
    out
}

#[tokio::test]
async fn one_small_event_a_change_and_the_pointer_form_for_a_large_message_told_beside_the_bus() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    let mut pat = open(&x, "u_pat", &[&t]).await;
    let mut rx = x.core().bus.subscribe();
    let small = say(&x, "u_amy", &cv, text("Short")).await["message"].clone();
    let evs = chat_events(&mut rx);
    assert_eq!(evs.len(), 1, "one event for the change");
    assert!(evs[0].pointer.is_none() && evs[0].bytes() <= super::live::EVENT_BYTES);
    assert_eq!(evs[0].seq, small["rev"].as_i64().unwrap());
    until(&mut pat, "the short one", |v| is(v, "changed", Some(&t))).await;
    // 4,000 characters: the event is its number and size, and the page gets
    // the frame made on the writer beside the bus, nothing read from the
    // disk for it.
    let long = "x".repeat(4_000);
    let reads = x.core().chat_readers.reads();
    let big = say(&x, "u_amy", &cv, text(&long)).await["message"].clone();
    let evs = chat_events(&mut rx);
    assert_eq!(evs.len(), 1);
    assert!(
        evs[0].pointer.is_some_and(|n| n > super::live::EVENT_BYTES),
        "{:?}",
        evs[0].pointer
    );
    assert!(evs[0].bytes() <= super::live::EVENT_BYTES);
    let c = until(&mut pat, "the large change", |v| {
        is(v, "changed", Some(&t)) || is(v, "state", Some(&t))
    })
    .await;
    assert_eq!(c["type"], json!("changed"), "{c}");
    assert_eq!(
        (
            c["data"]["message"]["id"].clone(),
            c["data"]["message"]["parts"][0]["text"].clone()
        ),
        (big["id"].clone(), json!(long))
    );
    assert_eq!(c["data"]["seq"], big["rev"]);
    assert_eq!(x.core().chat_readers.reads(), reads, "nothing read from the disk");
    // Then live again, by the frame.
    say(&x, "u_amy", &cv, text("Short again")).await;
    let c = until(&mut pat, "live again", |v| is(v, "changed", Some(&t))).await;
    assert_eq!(c["data"]["message"]["parts"][0]["alt"], json!("Short again"));
}

/// The frames of conversations' changes made so far.
pub(super) fn made(x: &House) -> u64 {
    x.core()
        .chat_live
        .frames_made
        .load(std::sync::atomic::Ordering::Relaxed)
}

#[tokio::test]
async fn eight_pages_each_of_two_people_share_one_frame_and_the_writers_pages_one_of_their_own() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat", "u_gran"]).await;
    let t = topic(&cv);
    // Gran reads German: a message of plain words says none of chat's own.
    lock(&x.core().model)
        .people
        .get_mut("u_gran")
        .unwrap()
        .region
        .language = Some("de".into());
    let mut pages = Vec::new();
    for who in ["u_pat", "u_gran"] {
        for _ in 0..crate::ws::MAX_CONNECTIONS {
            pages.push((who, open(&x, who, &[&t]).await));
        }
    }
    let mut rx = x.core().bus.subscribe();
    // Amy writes: Pat and Gran see it alike, one frame for their 16 pages.
    let before = made(&x);
    let m = say(&x, "u_amy", &cv, text("Tickets booked")).await["message"].clone();
    assert_eq!(made(&x) - before, 1, "one frame made for both");
    let evs = chat_events(&mut rx);
    assert_eq!((evs.len(), evs[0].frames.len()), (1, 1));
    let mut people = evs[0].frames[0].people.clone();
    people.sort();
    assert_eq!(people, ["u_gran", "u_pat"]);
    for (who, ws) in &mut pages {
        let c = until(ws, "Amy's message", |v| is(v, "changed", Some(&t))).await;
        assert_eq!(c["data"]["message"]["id"], m["id"], "{who}");
        assert_eq!(c["data"]["message"]["parts"][0]["alt"], json!("Tickets booked"));
        assert!(c["data"]["message"].get("client_id").is_none(), "{who}: {c}");
    }
    // Pat writes: his pages get its key back, Gran's do not: two frames.
    let before = made(&x);
    let m = say(&x, "u_pat", &cv, text("Thanks")).await["message"].clone();
    assert_eq!(made(&x) - before, 2, "at most two for two people");
    let evs = chat_events(&mut rx);
    assert_eq!(evs[0].frames.len(), 2);
    for (who, ws) in &mut pages {
        let c = until(ws, "Pat's message", |v| is(v, "changed", Some(&t))).await;
        assert_eq!(c["data"]["message"]["id"], m["id"], "{who}");
        assert_eq!(
            c["data"]["message"].get("client_id").is_some(),
            *who == "u_pat",
            "{who}: {c}"
        );
    }
}

/// The first alert that waits for a connection of chat's, within a few
/// seconds.
pub(super) async fn alert_of(s: &super::live::Side) -> super::live::Text {
    for _ in 0..100 {
        if let Some(f) = s
            .drain()
            .0
            .into_iter()
            .find(|f| f.contains(r#""type":"chat_alert""#))
        {
            return f;
        }
        let _ = tokio::time::timeout(Duration::from_millis(100), s.ready()).await;
    }
    panic!("{}: no alert", s.person);
}

#[tokio::test]
async fn an_alert_is_made_once_for_those_who_read_it_alike_and_its_own_for_one_it_mentions() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat", "u_gran", "u_leo"]).await;
    let here = Some("127.0.0.1".parse().unwrap());
    let live = &x.core().chat_live;
    let mut sides = Vec::new();
    for who in ["u_pat", "u_pat", "u_gran", "u_leo"] {
        sides.push(live.join(who, "p_home", here, false));
    }
    let parts = json!([
        { "kind": "text", "text": "Tickets for us, " },
        { "kind": "person", "person": "u_leo" },
    ]);
    say(&x, "u_amy", &cv, parts).await;
    let mut got = Vec::new();
    for s in &sides {
        got.push(alert_of(s).await);
    }
    // Pat's two pages and Gran's: one alert, the same text in memory.
    assert_eq!(got[0].as_ptr(), got[1].as_ptr(), "one person's pages");
    assert_eq!(got[0].as_ptr(), got[2].as_ptr(), "two people alike");
    let v: Json = serde_json::from_str(&got[2]).unwrap();
    assert_eq!(v["data"]["why"], json!("all"));
    // Leo is mentioned: his own.
    assert_ne!(got[3].as_ptr(), got[0].as_ptr());
    let v: Json = serde_json::from_str(&got[3]).unwrap();
    assert_eq!(v["data"]["why"], json!("mention"));
    for s in &sides {
        live.leave(s.id);
    }
}

#[tokio::test]
async fn readers_whose_rights_differ_each_get_what_they_may_see_of_one_change() {
    let x = house().await;
    // Mia is in Football; Gran is not and sees no group of it.
    let cv = group(&x, "Training", &["u_mia", "u_gran"]).await;
    let t = topic(&cv);
    let mut pages = Vec::new();
    for who in ["u_amy", "u_mia", "u_mia", "u_gran", "u_gran"] {
        pages.push((who, open(&x, who, &[&t]).await));
    }
    let before = made(&x);
    let parts = json!([
        { "kind": "text", "text": "Practice moved, " },
        { "kind": "group", "group": x.football },
    ]);
    let m = say(&x, "u_amy", &cv, parts).await["message"].clone();
    assert_eq!(
        made(&x) - before,
        3,
        "Amy's own, Mia's who sees Football, Gran's who does not"
    );
    for (who, ws) in &mut pages {
        let c = until(ws, "the message", |v| is(v, "changed", Some(&t))).await;
        let v = &c["data"]["message"];
        assert_eq!(v["id"], m["id"], "{who}");
        let g = &v["parts"][1];
        if *who == "u_gran" {
            assert!(g.get("group").is_none(), "{who}: {g}");
            assert_eq!(g["alt"], json!("a group"), "{who}");
        } else {
            assert_eq!(g["group"], json!(x.football), "{who}");
            assert_eq!(g["alt"], json!("@Football"), "{who}");
        }
        assert_eq!(v.get("client_id").is_some(), *who == "u_amy", "{who}: {v}");
    }
    // A picture-free message of plain words to the same three: Amy's and
    // the others' alike.
    let before = made(&x);
    say(&x, "u_amy", &cv, text("See you")).await;
    assert_eq!(made(&x) - before, 2);
}

#[tokio::test]
async fn a_message_of_4000_characters_to_many_connections_reads_nothing_from_the_disk_for_them() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat", "u_gran"]).await;
    let t = topic(&cv);
    // Pages of two people, six of each, holding the conversation.
    let mut pages = Vec::new();
    for who in ["u_pat", "u_gran"] {
        for _ in 0..6 {
            pages.push(open(&x, who, &[&t]).await);
        }
    }
    let reads = x.core().chat_readers.reads();
    let mut rx = x.core().bus.subscribe();
    for i in 0..3 {
        let long = format!("{i} {}", "z".repeat(3_998));
        let m = say(&x, "u_amy", &cv, text(&long)).await["message"].clone();
        for p in &mut pages {
            let c = until(p, "the large change", |v| {
                is(v, "changed", Some(&t)) || is(v, "state", Some(&t))
            })
            .await;
            assert_eq!(c["type"], json!("changed"), "{c}");
            assert_eq!(c["data"]["message"]["id"], m["id"]);
        }
    }
    let evs = chat_events(&mut rx);
    assert!(
        evs.iter()
            .all(|e| e.pointer.is_some() && e.bytes() <= super::live::EVENT_BYTES),
        "the bus carries the pointer of at most 2 KiB"
    );
    assert_eq!(
        x.core().chat_readers.reads(),
        reads,
        "no page read the disk for a change it was told"
    );
    // What waited beside the bus was taken: nothing is left in any side.
    for s in x.core().chat_live.sides() {
        assert_eq!(s.with(|st| st.inbox.large_waiting()), 0);
    }
}

#[tokio::test]
async fn a_first_state_holds_at_most_64_kib_and_an_alert_cuts_the_words_to_300_characters() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    let mut phone = open(&x, "u_pat", &["chats"]).await;
    let long = "y".repeat(4_000);
    for _ in 0..20 {
        say(&x, "u_amy", &cv, text(&long)).await;
    }
    let a = until(&mut phone, "an alert", |v| is(v, "chat_alert", None)).await;
    assert_eq!(
        a["data"]["text"].as_str().unwrap().chars().count(),
        super::alerts::TEXT
    );
    let mut page = events(x.core(), &session(x.core(), "u_pat")).await;
    op(&mut page, json!({ "op": "sub", "topics": [t] })).await;
    let st = until(&mut page, "the first state", |v| is(v, "state", Some(&t))).await;
    let messages = st["data"]["messages"].as_array().unwrap();
    let words: usize = messages
        .iter()
        .map(|m| m["parts"][0]["text"].as_str().map_or(0, str::len))
        .sum();
    assert_eq!(st["data"]["more"], json!(true));
    assert!(
        (1..20).contains(&messages.len()) && words <= super::sync::FIRST_BYTES,
        "{} messages, {words} bytes of words",
        messages.len()
    );
}

// ------------------------------------------------------------------ the side queue

#[tokio::test]
async fn an_overview_that_overflows_its_queue_loads_again_alone() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    let mut pat = open(&x, "u_pat", &[&t, "chats", "chat_count"]).await;
    // More summaries than its queue holds, before the page's task takes any.
    let side = x
        .core()
        .chat_live
        .sides()
        .into_iter()
        .find(|s| s.person == "u_pat")
        .unwrap();
    side.with(|st| {
        for n in 0..=super::inbox::TOPIC_FRAMES {
            st.topic(
                super::inbox::Slot::Summary(format!("cv_x{n}")),
                r#"{"type":"changed","topic":"chats","data":{}}"#.into(),
            );
        }
    });
    let r = until(&mut pat, "the reload", |v| is(v, "reload", None)).await;
    assert_eq!(r, json!({ "type": "reload", "topic": "chats" }));
    // The other topics stay; the overview is held no more until asked again.
    say(&x, "u_amy", &cv, text("Still here")).await;
    let got = within(&mut pat, 500).await;
    assert!(got.iter().any(|v| is(v, "changed", Some(&t))), "{got:?}");
    assert!(
        got.iter()
            .any(|v| is(v, "changed", Some("chat_count"))
                && v["data"] == json!({ "unread": 1, "mentions": 0 })),
        "{got:?}"
    );
    assert!(
        !got.iter().any(|v| v["topic"] == json!("chats")),
        "nothing of the overview until it is asked for again: {got:?}"
    );
    op(&mut pat, json!({ "op": "sub", "topics": ["chats"] })).await;
    let st = until(&mut pat, "the overview again", |v| is(v, "state", Some("chats"))).await;
    let s = st["data"]["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(cv))
        .cloned()
        .unwrap();
    assert_eq!(s["unread"], json!(1));
}

// ------------------------------------------------------------------ outside

/// What a stand-in channel was sent: each command whole, as its module got
/// it.
type Sent = Arc<std::sync::Mutex<Vec<Json>>>;

/// The messages module stood in at its socket, as the service manager would
/// run it (the pattern of messaging.rs's tests): one Telegram chat, every
/// command it is sent kept and confirmed. The chat's device id.
async fn stand_in(x: &House) -> (String, Sent) {
    use homesm_protocol::transport::{Listener, endpoint_for, ws_server};
    use homesm_protocol::{Incoming, method, rpc};
    let c = x.core();
    let run_dir = x.h.dir.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    lock(&c.adding).hint("messages", "telegram_abc123", crate::model::FIRST_HOME);
    let sent: Sent = Arc::default();
    let log = sent.clone();
    let mut listener = Listener::bind(&endpoint_for(&run_dir, "messages")).unwrap();
    tokio::spawn(async move {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        let cursor = json!({ "session": "s1", "seq": 1 });
        let devices = json!([{ "device": "telegram_abc123",
            "identifiers": [{ "scheme": "vendor", "value": "messages:telegram_abc123" }],
            "availability": "online", "kind": "message_channel",
            "parts": [{ "part": "main", "capabilities": [{ "capability": "messaging", "features": ["buttons", "replies"] }] }] }]);
        while let Some(Ok(msg)) = ws.next().await {
            let WsMessage::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let result = match method.as_str() {
                method::HELLO => {
                    json!({ "protocol": 1, "module": { "id": "messages", "name": "Messages", "version": "1", "offers": [] } })
                }
                method::INVENTORY_SNAPSHOT => json!({ "cursor": cursor, "devices": devices }),
                method::VALUES_SNAPSHOT => json!({ "cursor": cursor, "readings": [] }),
                method::HEALTH => json!({ "state": "ok" }),
                _ => json!({}),
            };
            ws.send(WsMessage::text(rpc::response(id, &result)))
                .await
                .unwrap();
            if method == method::COMMAND {
                log.lock().unwrap().push(params.clone());
                let op = json!({ "op": params["op"], "state": "confirmed", "evidence": "Sent.", "at": 1 });
                ws.send(WsMessage::text(rpc::notification(method::OPERATION_UPDATED, &op)))
                    .await
                    .unwrap();
            }
        }
    });
    crate::host::Host::start(c, "messages");
    for _ in 0..400 {
        let id = lock(&c.model)
            .device_id_for("messages", "telegram_abc123")
            .cloned();
        if let Some(id) = id.filter(|_| c.host.is_running("messages")) {
            return (id, sent);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the stand-in channel never came");
}

/// What the stand-in channel was told: each `send`'s text, as its module
/// got it.
fn told(sent: &Sent) -> Vec<String> {
    sent.lock()
        .unwrap()
        .iter()
        .filter(|c| c["command"] == json!("send"))
        .map(|c| c["args"]["text"].as_str().unwrap_or_default().to_owned())
        .collect()
}

async fn told_soon(sent: &Sent, n: usize) -> Vec<String> {
    for _ in 0..100 {
        let t = told(sent);
        if t.len() >= n {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    told(sent)
}

/// A person's words a rule passes on into a notification, where the
/// conversation allows it: the outside channel is given them, and the
/// activity log keeps the placeholder in their place
/// (docs/contracts/rules.md, "Saved nowhere").
#[tokio::test]
async fn words_passed_on_into_a_notification_reach_its_outside_channel_and_no_activity_entry() {
    const SECRET: &str = "xylophone";
    let x = super::tests_rights::house_with(vec!["messages".into()]).await;
    let (chat, sent) = stand_in(&x).await;
    x.put(
        "PATCH",
        "/people/u_pat",
        json!({ "rights": { "home": "control" } }),
    )
    .await;
    x.put(
        "PUT",
        "/people/u_pat/channels",
        json!({ "channels": [{ "device": chat, "part": "main" }] }),
    )
    .await;
    let cv = group(&x, "Shop", &["u_pat"]).await;
    x.put(
        "POST",
        &format!("/chat/conversations/{cv}/members"),
        json!({ "members": [{ "kind": "home" }] }),
    )
    .await;
    x.put(
        "PATCH",
        &format!("/chat/conversations/{cv}"),
        json!({ "pass_on": true }),
    )
    .await;
    x.put(
        "POST",
        "/automation/rules",
        json!({ "format": 1, "type": "rule", "id": "remind", "name": "Remind", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": cv }],
            "then": [{ "id": "n", "do": "notify", "to": ["u_pat"],
                       "title": [{ "expr": { "trigger": "text" } }],
                       "message": [{ "text": "Remember: " }, { "expr": { "trigger": "text" } }] }] }),
    )
    .await;
    let words = format!("take the {SECRET}");
    say(
        &x,
        "u_amy",
        &cv,
        json!([{ "kind": "home" }, { "kind": "text", "text": format!(" {words}") }]),
    )
    .await;
    let t = told_soon(&sent, 1).await;
    assert_eq!(t, [format!("Remember: {words}")], "the channel gets the words");
    x.core().flush(true).await;
    let a = ask(&x, "u_amy", "GET", "/history/activity?limit=500", None).await;
    let log = a.json.to_string();
    assert!(!log.contains(SECRET), "{log}");
    let entry = a.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["data"]["command"] == json!("send"))
        .unwrap_or_else(|| panic!("no entry of the channel's command: {log}"))
        .clone();
    let held = |s: &str| json!(homesm_rules::words_placeholder(s.chars().count()));
    assert_eq!(
        entry["data"]["args"]["text"],
        held(&format!("Remember: {words}")),
        "{entry}"
    );
    assert_eq!(entry["data"]["args"]["title"], held(&words), "{entry}");
}

#[tokio::test]
async fn an_outside_channel_is_told_without_the_words_when_no_page_is_open_once_in_ten_minutes() {
    let x = super::tests_rights::house_with(vec!["messages".into()]).await;
    let (chat, sent) = stand_in(&x).await;
    // What administrators follow of operations.
    let mut ops = open(&x, "u_amy", &["operations"]).await;
    // Pat may control the home's devices, the channel among them.
    x.put(
        "PATCH",
        "/people/u_pat",
        json!({ "rights": { "home": "control" } }),
    )
    .await;
    x.put(
        "PUT",
        "/people/u_pat/channels",
        json!({ "channels": [{ "device": chat, "part": "main" }] }),
    )
    .await;
    let r = ask(
        &x,
        "u_pat",
        "PATCH",
        "/people/u_pat/chat",
        Some(json!({ "channel": { "device": chat, "part": "main" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let cv = group(&x, "Trip", &["u_pat"]).await;
    // Not a mention, in a group: not told.
    say(&x, "u_amy", &cv, text("Secret plans")).await;
    // A mention: told, without the words.
    say(
        &x,
        "u_amy",
        &cv,
        json!([{ "kind": "person", "person": "u_pat" }, { "kind": "text", "text": " the secret code is 1234" }]),
    )
    .await;
    let t = told_soon(&sent, 1).await;
    assert_eq!(t, ["amy wrote to you in Trip"]);
    // The channel got the whole line; no activity entry names it, and its
    // operation carries no text.
    let o = until(&mut ops, "the operation of the send", |v| {
        is(v, "operation", None) && v["data"]["cause"]["id"] == json!(super::alerts::CAUSE_ID)
    })
    .await;
    assert!(!o.to_string().contains("Trip"), "{o}");
    let sent_op = lock(&x.core().ops)
        .iter()
        .find(|op| op.cause.id.as_deref() == Some(super::alerts::CAUSE_ID))
        .map(|op| op.args.clone());
    assert_eq!(sent_op, Some(Some(json!({}))), "the operation keeps no text");
    let send = sent.lock().unwrap()[0].clone();
    assert_eq!(
        (&send["cause"]["by"], &send["cause"]["id"]),
        (&json!("system"), &json!(super::alerts::CAUSE_ID))
    );
    let logged = || {
        lock(&x.core().history)
            .recent_activity()
            .filter(|a| {
                a.device.as_deref() == Some(chat.as_str())
                    || a.data.as_deref().is_some_and(|d| d.contains("Trip"))
            })
            .count()
    };
    assert_eq!(logged(), 0, "nothing in the activity log");
    // Again within ten minutes: not told again.
    say(&x, "u_amy", &cv, json!([{ "kind": "person", "person": "u_pat" }])).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(told(&sent).len(), 1);
    // A page open that could show it: none.
    let other = group(&x, "Dinner", &["u_pat"]).await;
    let page = open(&x, "u_pat", &["chats"]).await;
    say(
        &x,
        "u_amy",
        &other,
        json!([{ "kind": "person", "person": "u_pat" }]),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(told(&sent).len(), 1);
    drop(page);
    // Pat's page closed: a direct message is told, in Pat's language.
    tokio::time::sleep(Duration::from_millis(200)).await;
    lock(&x.core().model)
        .people
        .get_mut("u_pat")
        .unwrap()
        .region
        .language = Some("de".into());
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(
            json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": "u_pat" }] }),
        ),
    )
    .await;
    let direct = r.json["id"].as_str().unwrap().to_owned();
    say(&x, "u_amy", &direct, text("Private words")).await;
    let t = told_soon(&sent, 2).await;
    assert_eq!(t.len(), 2, "{t:?}");
    assert!(t.contains(&"amy hat dir in amy geschrieben".to_owned()), "{t:?}");
    assert!(t.iter().all(|s| !s.contains("secret") && !s.contains("Private")));
    // A page in panel mode on Pat's sign-in could have shown nothing: told
    // as with no page open.
    let panel = kitchen_panel(&x).await;
    let wall = events_at(x.core(), "u_pat", &format!("panel={panel}")).await;
    let kitchen = group(&x, "Kitchen", &["u_pat"]).await;
    say(
        &x,
        "u_amy",
        &kitchen,
        json!([{ "kind": "person", "person": "u_pat" }]),
    )
    .await;
    assert_eq!(told_soon(&sent, 3).await.len(), 3);
    drop(wall);
    // Held to the home network: judged as away, told nothing.
    lock(&x.core().model)
        .people
        .get_mut("u_pat")
        .unwrap()
        .rights
        .home_network_only = true;
    let third = group(&x, "Garden", &["u_pat"]).await;
    say(
        &x,
        "u_amy",
        &third,
        json!([{ "kind": "person", "person": "u_pat" }]),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(told(&sent).len(), 3);
    assert_eq!(logged(), 0, "nothing in the activity log at all");
    drop(ops);
}

/// An event connection of a person's session that the core pings after
/// `ws::TEST_PING` of silence, and ends when it answers nothing for
/// `ws::TEST_PONG_WAIT` after.
async fn events_pinged(c: &Arc<Core>, who: &str) -> Ws {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .route("/ws/v1/events", axum::routing::get(crate::ws::events_pinged))
        .with_state(c.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    let mut req = format!("ws://{addr}/ws/v1/events").into_client_request().unwrap();
    let s = session(c, who);
    req.headers_mut()
        .insert("cookie", format!("{}={s}", crate::api::COOKIE).parse().unwrap());
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    tokio_tungstenite::client_async(req, stream).await.unwrap().0
}

/// [`events_pinged`] over a connection whose buffers hold little, the
/// core's for what it sends and the page's for what it receives, so that a
/// page that reads nothing fills them with a few frames.
async fn events_pinged_tight(c: &Arc<Core>, who: &str) -> Ws {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    const ROOM: u32 = 4096;
    let server = tokio::net::TcpSocket::new_v4().unwrap();
    // The connections it accepts are made with it.
    server.set_send_buffer_size(ROOM).unwrap();
    server.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = server.listen(16).unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .route("/ws/v1/events", axum::routing::get(crate::ws::events_pinged))
        .with_state(c.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    let mut req = format!("ws://{addr}/ws/v1/events").into_client_request().unwrap();
    let s = session(c, who);
    req.headers_mut()
        .insert("cookie", format!("{}={s}", crate::api::COOKIE).parse().unwrap());
    let client = tokio::net::TcpSocket::new_v4().unwrap();
    client.set_recv_buffer_size(ROOM).unwrap();
    let stream = client.connect(addr).await.unwrap();
    tokio_tungstenite::client_async(req, stream).await.unwrap().0
}

/// A page that reads nothing while frames are pushed to it (a phone gone
/// from the home's Wi-Fi while its page held a busy topic): once its
/// connection's buffers are full, a frame the core cannot write within the
/// wait for a ping's answer ends the connection, and its person is no longer counted as
/// connected. Without that bound the write would wait as long as TCP holds
/// the connection, and the core's ping behind it would never go.
#[tokio::test]
async fn a_page_that_reads_nothing_while_frames_are_pushed_to_it_is_ended_within_the_write_time() {
    let x = house().await;
    let core = x.core().clone();
    let mut page = events_pinged_tight(&core, "u_pat").await;
    op(&mut page, json!({ "op": "sub", "topics": ["screens"] })).await;
    let v = next_json(&mut page).await;
    assert!(is(&v, "state", Some("screens")), "{v}");
    assert!(counted(&core, "u_pat", true).await);
    // From now on the page reads nothing; frames of 16 KiB each are pushed
    // at it, many times what its connection holds.
    let pad = "x".repeat(16 * 1024);
    let started = tokio::time::Instant::now();
    let mut pushed = 0;
    while core.chat_live.has("u_pat") && started.elapsed() < crate::ws::TEST_PING * 15 {
        core.bus.send(
            Topic::Screens {
                home: "p_home".into(),
            },
            json!({ "pad": pad }),
        );
        pushed += 1;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !core.chat_live.has("u_pat"),
        "a connection whose frames are not written in time is let go ({pushed} frames pushed)"
    );
    // Within the time a frame is written in, and the wait of the next turn.
    assert!(
        started.elapsed() < crate::ws::TEST_PING * 5,
        "{:?}",
        started.elapsed()
    );
    drop(page);
}

/// Whether the core counts a connection of the person's as open, within a
/// few seconds once it is to.
async fn counted(core: &Core, who: &str, open: bool) -> bool {
    for _ in 0..200 {
        if core.chat_live.has(who) == open {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

/// A connection that answers the core's pings holds the outside channel
/// back; one that goes silent (a phone gone from the home's Wi-Fi without
/// a word) is ended a ping's time and its wait after, its person counted as without
/// it, and their mention then goes to the outside channel.
#[tokio::test]
async fn a_silent_event_connection_is_ended_and_holds_the_outside_channel_back_no_more() {
    let x = super::tests_rights::house_with(vec!["messages".into()]).await;
    let (chat, sent) = stand_in(&x).await;
    x.put(
        "PATCH",
        "/people/u_pat",
        json!({ "rights": { "home": "control" } }),
    )
    .await;
    x.put(
        "PUT",
        "/people/u_pat/channels",
        json!({ "channels": [{ "device": chat, "part": "main" }] }),
    )
    .await;
    let r = ask(
        &x,
        "u_pat",
        "PATCH",
        "/people/u_pat/chat",
        Some(json!({ "channel": { "device": chat, "part": "main" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mention = json!([{ "kind": "person", "person": "u_pat" }]);
    // A ping and its unanswered end take the ping's time and the wait for
    // its answer; a ping's time more for a runtime that stalls.
    let quiet = crate::ws::TEST_PING * 2 + crate::ws::TEST_PONG_WAIT;
    // A page that is read answers the core's pings by itself: it stays.
    let mut page = events_pinged(x.core(), "u_pat").await;
    assert!(counted(x.core(), "u_pat", true).await);
    let reading = tokio::spawn(async move { while let Some(Ok(_)) = page.next().await {} });
    tokio::time::sleep(quiet).await;
    assert!(x.core().chat_live.has("u_pat"), "answered: still open");
    let trip = group(&x, "Trip", &["u_pat"]).await;
    say(&x, "u_amy", &trip, mention.clone()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(told(&sent).is_empty(), "a page open could show it");
    reading.abort();
    let _ = reading.await;
    assert!(counted(x.core(), "u_pat", false).await, "closed: let go");
    // A page that goes silent, its connection still there: ended.
    let silent = events_pinged(x.core(), "u_pat").await;
    assert!(counted(x.core(), "u_pat", true).await);
    tokio::time::sleep(quiet).await;
    assert!(
        counted(x.core(), "u_pat", false).await,
        "a connection that answers no ping is let go"
    );
    let garden = group(&x, "Garden", &["u_pat"]).await;
    say(&x, "u_amy", &garden, mention).await;
    assert_eq!(told_soon(&sent, 1).await, ["amy wrote to you in Garden"]);
    drop(silent);
}

/// The two times on a live connection: the core pings a connection it heard
/// nothing from after the silence (`ws::TEST_PING`), not after the wait for
/// an answer, and ends it the wait (`ws::TEST_PONG_WAIT`) after a ping that
/// went unanswered, not a silence's time after.
#[tokio::test]
async fn a_silent_connection_is_pinged_after_the_silence_and_ended_the_wait_after_its_ping() {
    let x = house().await;
    let mut page = events_pinged(x.core(), "u_pat").await;
    let opened = tokio::time::Instant::now();
    assert!(counted(x.core(), "u_pat", true).await);
    // Read up to the core's ping and nothing after it: the pong a WebSocket
    // client sends by itself goes only with its next read.
    let ping = tokio::time::timeout(crate::ws::TEST_PING * 3, async {
        loop {
            match page.next().await {
                Some(Ok(WsMessage::Ping(_))) => return true,
                Some(Ok(_)) => continue,
                _ => return false,
            }
        }
    })
    .await;
    let pinged = tokio::time::Instant::now();
    assert_eq!(ping, Ok(true), "the core pings a silent connection");
    let silence = pinged - opened;
    assert!(
        silence >= crate::ws::TEST_PING / 2,
        "pinged after the silence, not the wait: {silence:?}"
    );
    // Halfway between the wait and a silence's time after the ping: ended.
    tokio::time::sleep((crate::ws::TEST_PING + crate::ws::TEST_PONG_WAIT) / 2).await;
    assert!(
        !x.core().chat_live.has("u_pat"),
        "ended the wait after an unanswered ping"
    );
    drop(page);
}

/// A frame whose write begins while a ping is out does not put off that
/// ping's end: a page that never answers the core's ping and reads nothing
/// while frames are pushed to it (a phone gone from the home's Wi-Fi as its
/// connection's buffers fill) is ended at the ping's end, within
/// `ws::TEST_PONG_WAIT` after the ping, not that wait after the write that
/// blocked began. So a connection gone without a word is gone within the
/// silence and the wait of its last frame, busy topics or not.
#[tokio::test]
async fn a_frame_written_while_a_ping_is_out_does_not_put_off_the_pings_end() {
    let x = house().await;
    let core = x.core().clone();
    let mut page = events_pinged_tight(&core, "u_pat").await;
    op(&mut page, json!({ "op": "sub", "topics": ["screens"] })).await;
    let v = next_json(&mut page).await;
    assert!(is(&v, "state", Some("screens")), "{v}");
    // Read up to the core's ping and nothing after it: it goes unanswered.
    let ping = tokio::time::timeout(crate::ws::TEST_PING * 3, async {
        loop {
            match page.next().await {
                Some(Ok(WsMessage::Ping(_))) => return true,
                Some(Ok(_)) => continue,
                _ => return false,
            }
        }
    })
    .await;
    let pinged = tokio::time::Instant::now();
    assert_eq!(ping, Ok(true), "the core pings a silent connection");
    // Halfway through the wait for the answer, frames of 16 KiB each are
    // pushed at the page, many times what its connection holds: the core
    // begins a write that cannot end.
    tokio::time::sleep_until(pinged + crate::ws::TEST_PONG_WAIT / 2).await;
    assert_eq!(core.events_open.of("u_pat"), 1, "open while its ping is out");
    let pad = "x".repeat(16 * 1024);
    for _ in 0..8 {
        core.bus.send(
            Topic::Screens {
                home: "p_home".into(),
            },
            json!({ "pad": pad }),
        );
    }
    // Just after the ping's end, well before the wait from the write's
    // beginning: ended, its person counted without it.
    tokio::time::sleep_until(pinged + crate::ws::TEST_PONG_WAIT + crate::ws::TEST_PONG_WAIT / 10).await;
    assert_eq!(
        core.events_open.of("u_pat"),
        0,
        "ended at the ping's end, not the wait after the blocked write began"
    );
    assert!(!core.chat_live.has("u_pat"));
    drop(page);
}

#[tokio::test]
async fn a_new_conversation_and_a_new_member_are_told_live() {
    let x = house().await;
    let trip = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&trip);
    let mut pat = open(&x, "u_pat", &[&t, "chats"]).await;
    // A conversation Pat is put in appears in Pat's overview.
    let dinner = group(&x, "Dinner", &["u_pat"]).await;
    let s = until(&mut pat, "the new conversation", |v| {
        is(v, "changed", Some("chats")) && v["data"]["id"] == json!(dinner)
    })
    .await;
    assert_eq!(s["data"]["name"], json!("Dinner"));
    // Someone added: the line and the header, by the next number.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{trip}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_gran" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let c = until(&mut pat, "the joining", |v| v["topic"] == json!(t)).await;
    let (line, header) = if is(&c, "changed", None) {
        (c["data"]["message"].clone(), c["data"]["conversation"].clone())
    } else {
        // Read from the disk, as a resync is answered.
        let d = &c["data"];
        (
            d["messages"].as_array().unwrap().last().cloned().unwrap(),
            d["conversation"].clone(),
        )
    };
    assert_eq!(line["system"]["event"], json!("joined"), "{c}");
    assert_eq!(line["system"]["person"], json!("u_gran"));
    assert!(
        header["people"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == json!("u_gran")),
        "{header}"
    );
}

// ------------------------------------------------------------------ the night and an erase

#[tokio::test]
async fn what_the_night_takes_away_and_an_erase_of_the_homes_chat_reach_the_pages() {
    let x = house().await;
    let core = x.core();
    let fam = ask(&x, "u_amy", "GET", "/chat/conversations", None).await.json[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    say(&x, "u_amy", &fam, text("old")).await;
    let t = topic(&fam);
    core.db
        .call(|d| {
            let f = d
                .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                .unwrap();
            f.conn
                .execute("UPDATE message SET at = at - ?1", [400 * homesm_base::time::DAY])
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    let mut amy = open(&x, "u_amy", &[&t, "chats"]).await;
    super::night::night(core, "p_home", now_ms(), super::night::steady_ms())
        .await
        .unwrap();
    // The page that holds the conversation drops what it holds from before
    // it: told as a change with its number, or read from the disk.
    let v = until(&mut amy, "expired_before", |v| {
        v["topic"] == json!(t) && v["data"]["expired_before"].as_i64().is_some_and(|e| e > 1)
    })
    .await;
    if is(&v, "changed", None) {
        assert_eq!(
            v["data"]["expired_before"],
            v["data"]["conversation"]["expired_before"]
        );
    }
    // The home's chat erased with chat on: every topic of chat loads again.
    let r = ask(&x, "u_amy", "POST", "/chat/erase", None).await;
    let at = homesm_base::time::parse_rfc3339(r.json["at"].as_str().unwrap()).unwrap();
    super::night::run_due(core, "p_home", at, super::night::steady_ms())
        .await
        .unwrap();
    let reload = |topic: &'static str| move |v: &Json| is(v, "reload", Some(topic));
    let chats = reload("chats");
    let t2 = t.clone();
    let mine = move |v: &Json| is(v, "reload", Some(&t2));
    each(&mut amy, &[("the conversation", &mine), ("the overview", &chats)]).await;
    // Subscribing again: the conversation is no more, the overview's epoch
    // another.
    op(&mut amy, json!({ "op": "sub", "topics": [t, "chats"] })).await;
    let gone = until(&mut amy, "not_member", |v| is(v, "error", Some(&topic(&fam)))).await;
    assert_eq!(gone["error"]["code"], json!("not_member"), "{gone}");
}

#[tokio::test]
async fn erasing_ones_own_settles_the_alerts_they_gave_and_the_pages_drop_their_words() {
    let x = house().await;
    let cv = group(&x, "Trip", &["u_pat"]).await;
    let t = topic(&cv);
    let mut pat = open(&x, "u_pat", &[&t]).await;
    // Pat's phone, which has the conversation not open, is alerted.
    let mut phone = open(&x, "u_pat", &["chats"]).await;
    let w = say(&x, "u_amy", &cv, text("Train at 9")).await;
    let m = w["message"].clone();
    until(&mut phone, "the alert", |v| {
        is(v, "chat_alert", None) && v["data"]["message"] == m["id"]
    })
    .await;
    until(&mut pat, "the change", |v| is(v, "changed", Some(&t))).await;
    // Amy erases her own: the page gets the mark in its place, the phone's
    // alert is settled up to it.
    let r = ask(&x, "u_amy", "DELETE", "/chat/mine", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let c = until(&mut pat, "the erased mark", |v| {
        is(v, "changed", Some(&t)) && v["data"]["message"]["id"] == m["id"]
    })
    .await;
    let mark = &c["data"]["message"];
    assert_eq!(mark["removed"]["erased"], json!(true), "{c}");
    assert!(mark.get("parts").is_none(), "{c}");
    let cl = until(&mut phone, "the clear", |v| is(v, "chat_clear", None)).await;
    assert_eq!(
        (cl["data"]["conversation"].clone(), cl["data"]["up_to"].clone()),
        (json!(cv), m["place"].clone()),
        "{cl}"
    );
}

#[tokio::test]
async fn a_change_of_the_header_that_writes_no_line_takes_a_number_that_every_page_applies() {
    let x = house().await;
    // Cousins: Mia alone, who is in the trip by name already.
    let cousins = x
        .put(
            "POST",
            "/people/groups",
            json!({ "name": "Cousins", "rights": { "home": "none" }, "role": "resident" }),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    x.put(
        "PATCH",
        "/people/u_mia",
        json!({ "groups": ["g_young_ones", x.football, cousins] }),
    )
    .await;
    let trip = group(&x, "Trip", &["u_mia", "u_ted"]).await;
    let t = topic(&trip);
    let mut amy = open(&x, "u_amy", &[&t]).await;
    let mut mia = open(&x, "u_mia", &[&t]).await;
    let seq = |r: &Answer| r.json["seq"].as_i64().unwrap();
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{trip}"), None).await;
    let before = seq(&r);
    // The change each page gets of the trip: its number and its header.
    async fn change(ws: &mut Ws, t: &str) -> Json {
        let got: Vec<Json> = within(ws, 1_500)
            .await
            .into_iter()
            .filter(|v| v["topic"] == json!(t))
            .collect();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(is(&got[0], "changed", Some(t)), "{got:?}");
        got[0]["data"].clone()
    }
    let has = |d: &Json, g: &str| {
        d["conversation"]["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == json!(g))
    };
    // Cousins added: all its people are in it already, so it writes no
    // line, and takes a number of its own.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{trip}/members"),
        Some(json!({ "members": [{ "kind": "group", "id": cousins }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(seq(&r), before + 1, "{}", r.json);
    for ws in [&mut amy, &mut mia] {
        let d = change(ws, &t).await;
        assert_eq!(d["seq"], json!(before + 1), "{d}");
        assert!(d.get("message").is_none(), "{d}");
        assert!(has(&d, &cousins), "{d}");
    }
    // Cousins removed from the home: Mia stays in by her own membership,
    // no line again, and another number.
    let r = call(
        x.core(),
        x.me(),
        HERE,
        "DELETE",
        &format!("/people/groups/{cousins}"),
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    for ws in [&mut amy, &mut mia] {
        let d = change(ws, &t).await;
        assert_eq!(d["seq"], json!(before + 2), "{d}");
        assert!(!has(&d, &cousins), "{d}");
    }
    let r = ask(&x, "u_mia", "GET", &format!("/chat/conversations/{trip}"), None).await;
    assert_eq!(seq(&r), before + 2, "{}", r.json);
    assert_eq!(r.json["people"].as_array().unwrap().len(), 3, "{}", r.json);
}

/// A group or a person renamed in the home: each conversation whose header
/// shows the name takes a number of its own, and every page that holds it
/// gets its header with the new name, on each of two event connections.
#[tokio::test]
async fn a_group_or_a_person_renamed_reaches_the_pages_that_hold_their_conversations() {
    let x = house().await;
    let cousins = x
        .put(
            "POST",
            "/people/groups",
            json!({ "name": "Cousins", "rights": { "home": "none" }, "role": "resident" }),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    x.put(
        "PATCH",
        "/people/u_mia",
        json!({ "groups": ["g_young_ones", x.football, cousins] }),
    )
    .await;
    let trip = group(&x, "Trip", &["u_ted"]).await;
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{trip}/members"),
        Some(json!({ "members": [{ "kind": "group", "id": cousins }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t = topic(&trip);
    let mut amy = open(&x, "u_amy", &[&t]).await;
    let mut mia = open(&x, "u_mia", &[&t]).await;
    let seq = || async {
        ask(&x, "u_amy", "GET", &format!("/chat/conversations/{trip}"), None)
            .await
            .json["seq"]
            .as_i64()
            .unwrap()
    };
    let before = seq().await;
    async fn change(ws: &mut Ws, t: &str) -> Json {
        let got: Vec<Json> = within(ws, 1_500)
            .await
            .into_iter()
            .filter(|v| v["topic"] == json!(t))
            .collect();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(is(&got[0], "changed", Some(t)), "{got:?}");
        got[0]["data"].clone()
    }
    // The group renamed: its new name among the members.
    x.put(
        "PATCH",
        &format!("/people/groups/{cousins}"),
        json!({ "name": "Family abroad" }),
    )
    .await;
    for ws in [&mut amy, &mut mia] {
        let d = change(ws, &t).await;
        assert_eq!(d["seq"], json!(before + 1), "{d}");
        assert!(d.get("message").is_none(), "no line: {d}");
        let g = d["conversation"]["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == json!(cousins))
            .cloned();
        assert_eq!(g.map(|g| g["name"].clone()), Some(json!("Family abroad")), "{d}");
    }
    // A person renamed: their new name among the people.
    x.put("PATCH", "/people/u_mia", json!({ "name": "Mia Rose" }))
        .await;
    for ws in [&mut amy, &mut mia] {
        let d = change(ws, &t).await;
        assert_eq!(d["seq"], json!(before + 2), "{d}");
        let p = d["conversation"]["people"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == json!("u_mia"))
            .cloned();
        assert_eq!(p.map(|p| p["name"].clone()), Some(json!("Mia Rose")), "{d}");
    }
    assert_eq!(seq().await, before + 2);
}

/// In a home nobody counts what a page says on its connection: only a demo
/// does.
#[tokio::test]
async fn a_page_of_a_home_says_as_much_as_it_likes() {
    let x = house().await;
    let mut page = events_at(x.core(), "u_pat", "").await;
    for _ in 0..40 {
        for _ in 0..100 {
            op(&mut page, json!({ "op": "ping" })).await;
        }
        for _ in 0..100 {
            let v = next_json(&mut page).await;
            assert!(is(&v, "pong", None), "{v}");
        }
    }
}
