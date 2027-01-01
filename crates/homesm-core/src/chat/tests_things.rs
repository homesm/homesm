//! The home's own things in a message (docs/contracts/api.md, "Chat kept in
//! HomeSM", "Links to the home's own things"): who may link one; what is
//! stored; and that nothing of a thing goes to a reader who does not see
//! it, by each way a message goes out: an answer, a page, a live change, an
//! alert, a reply's first line, a pin's, the overview's, a search, a saved
//! file. A thing removed is alike for everyone.

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{Value as Json, json};

use super::tests_live::{alert_of, group, is, key, made, open, say, text, topic, until};
use super::tests_night::{ask, file};
use super::tests_pictures::get;
use super::tests_rights::{House, house};
use crate::core::lock;

/// A list of the home, made by Amy.
async fn list(x: &House, name: &str) -> String {
    x.put("POST", "/lists", json!({ "name": name, "kind": "shopping" }))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// A person's rights: to see these devices, nothing else.
async fn sees(x: &House, who: &str, devices: &[&str]) {
    let d: serde_json::Map<String, Json> = devices.iter().map(|d| ((*d).to_owned(), json!("see"))).collect();
    x.put(
        "PATCH",
        &format!("/people/{who}"),
        json!({ "rights": { "home": "none", "devices": d } }),
    )
    .await;
}

fn link(list: &str) -> Json {
    json!({ "kind": "ref", "to": "list", "id": list })
}

/// Amy, Pat who sees the list, Leo who does not, in one conversation; the
/// list is Groceries.
async fn trip() -> (House, String, String) {
    let x = house().await;
    let shop = list(&x, "Groceries").await;
    sees(&x, "u_pat", &[&shop]).await;
    let cv = group(&x, "Trip", &["u_pat", "u_leo"]).await;
    (x, shop, cv)
}

/// Nothing in `v` tells which thing it is.
fn silent(v: &str, list: &str, what: &str) {
    quiet(v, "Groceries", &[list], what);
}

fn quiet(v: &str, name: &str, ids: &[&str], what: &str) {
    assert!(!v.contains(name), "{what}: the name in {v}");
    for id in ids {
        assert!(!v.contains(id), "{what}: the id {id} in {v}");
    }
}

/// A switch of two parts in the home.
fn lamp(x: &House, id: &str, name: &str) {
    let mut m = lock(&x.core().model);
    let mut d = m.devices.values().next().unwrap().clone();
    d.id = id.to_owned();
    d.module_device = id.to_owned();
    d.home = "p_home".to_owned();
    d.module = "sim".to_owned();
    d.name = name.to_owned();
    d.kind = "light".to_owned();
    d.info = serde_json::from_value(json!({
        "device": id, "identifiers": [], "availability": "online",
        "parts": [
            { "part": "left", "label": "Left", "capabilities": [{ "capability": "onoff" }] },
            { "part": "right", "capabilities": [{ "capability": "onoff" }] },
        ],
    }))
    .unwrap();
    m.devices.insert(id.to_owned(), d);
}

async fn calendar(x: &House, name: &str) -> String {
    x.put("POST", "/calendars", json!({ "name": name })).await["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// An event of a calendar, made by Amy: its id.
async fn event(x: &House, calendar: &str, body: Json) -> String {
    x.put("POST", &format!("/calendars/{calendar}/events"), body)
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn event_link(calendar: &str, event: &str, occurrence: Option<&str>) -> Json {
    let mut v = json!({ "kind": "ref", "to": "event", "calendar": calendar, "id": event });
    if let Some(o) = occurrence {
        v["occurrence"] = json!(o);
    }
    v
}

/// A thing of each kind that Pat sees and Leo does not.
struct Linked {
    x: House,
    cv: String,
    /// The part as Amy sends it.
    part: Json,
    /// What it is called, a word of it to search by, and what it is to Leo.
    name: &'static str,
    word: &'static str,
    none: &'static str,
    /// Each id that would tell which it is.
    ids: Vec<String>,
    /// An id of its kind that never was.
    never: &'static str,
}

const KINDS: [&str; 7] = ["list", "device", "event", "place", "routine", "scene", "rule"];

/// A routine, a scene or a rule of the home, by Amy.
async fn document(x: &House, kind: &str, id: &str, name: &str) {
    list(x, "Any").await;
    lamp(x, "d_porch", "Porch lamp");
    let left = json!({ "device": "d_porch", "part": "left" });
    let on =
        json!({ "id": "on", "do": "command", "target": left, "capability": "onoff", "command": "turn_on" });
    let mut doc = json!({ "format": 1, "type": kind, "id": id, "name": name });
    match kind {
        "routine" => doc["steps"] = json!([on]),
        "scene" => {
            doc["settings"] = json!([{ "target": left, "capability": "onoff", "command": "turn_on" }]);
        }
        _ => {
            let is = json!({ "device": "d_porch", "part": "left", "capability": "onoff", "value": "on" });
            doc["when"] =
                json!([{ "id": "off", "kind": "value_changes", "value": is, "to": { "bool": false } }]);
            doc["then"] = json!([on]);
            doc["enabled"] = json!(true);
        }
    }
    x.put("POST", &format!("/automation/{kind}s"), doc).await;
}

async fn rights(x: &House, who: &str, rights: Json) {
    x.put("PATCH", &format!("/people/{who}"), json!({ "rights": rights }))
        .await;
}

async fn linked(kind: &str) -> Linked {
    let x = house().await;
    let of_home = |id: &str| json!({ "kind": "ref", "to": kind, "id": id });
    let (see, part, name, word, none, mut ids) = match kind {
        "place" => {
            let room = json!({ "name": "Music room", "type": "room", "parent": "p_home" });
            let id = x.put("POST", "/places", room).await["id"]
                .as_str()
                .unwrap()
                .to_owned();
            (id.clone(), of_home(&id), "Music room", "music", "a room", vec![])
        }
        "routine" | "scene" | "rule" => {
            document(&x, kind, "fan7x", "Fanfare").await;
            let none = if kind == "routine" { "a routine" } else { "a scene" };
            let none = if kind == "rule" { "an automation" } else { none };
            (
                "fan7x".to_owned(),
                of_home("fan7x"),
                "Fanfare",
                "fanfare",
                none,
                vec![],
            )
        }
        "list" => {
            let id = list(&x, "Groceries").await;
            (
                id.clone(),
                link(&id),
                "Groceries",
                "groceries",
                "a list",
                Vec::new(),
            )
        }
        "device" => {
            list(&x, "Any").await;
            lamp(&x, "d_porch", "Porch lamp");
            let part = json!({ "kind": "ref", "to": "device", "id": "d_porch", "part": "left" });
            let see = "d_porch".to_owned();
            (see, part, "Porch lamp · Left", "porch", "a device", Vec::new())
        }
        _ => {
            let c = calendar(&x, "School").await;
            let at = json!({ "title": "Sports day", "starts": "2027-06-10T09:00:00Z", "ends": "2027-06-10T12:00:00Z" });
            let e = event(&x, &c, at).await;
            let part = event_link(&c, &e, None);
            (c, part, "Sports day", "sports", "an event", vec![e])
        }
    };
    match kind {
        // A room, a routine and a scene are for whoever may see anything in
        // the home; an automation for whoever may see rules.
        "place" | "routine" | "scene" => {
            rights(&x, "u_pat", json!({ "home": "see" })).await;
            sees(&x, "u_leo", &[]).await;
        }
        "rule" => {
            rights(&x, "u_pat", json!({ "home": "configure" })).await;
            rights(&x, "u_leo", json!({ "home": "control" })).await;
        }
        _ => sees(&x, "u_pat", &[&see]).await,
    }
    ids.push(see);
    let cv = group(&x, "Trip", &["u_pat", "u_leo"]).await;
    Linked {
        never: match kind {
            "list" | "device" | "event" => "d_never",
            "place" => "p_never",
            _ => "never",
        },
        x,
        cv,
        part,
        name,
        word,
        none,
        ids,
    }
}

#[tokio::test]
async fn a_message_links_a_list_by_its_id_and_says_its_name_as_it_is_now_to_who_sees_it() {
    let (x, shop, cv) = trip().await;
    let sent = json!([
        { "kind": "text", "text": "Oranges are on it" },
        { "kind": "ref", "to": "list", "id": shop, "alt": "Not its name" },
    ]);
    let m = say(&x, "u_pat", &cv, sent).await["message"].clone();
    assert_eq!(
        m["parts"][1],
        json!({ "kind": "ref", "to": "list", "id": shop, "alt": "Groceries" })
    );
    // Only what it is and its id are kept.
    let cv2 = cv.clone();
    let kept: String = file(x.core(), move |c| {
        c.query_row(
            "SELECT parts FROM message WHERE conversation = ?1 ORDER BY place DESC LIMIT 1",
            [cv2],
            |r| r.get(0),
        )
        .unwrap()
    })
    .await;
    let kept: Json = serde_json::from_str(&kept).unwrap();
    assert_eq!(kept[1], json!({ "kind": "ref", "to": "list", "id": shop }));
    // Renamed: the message says the name it has now.
    x.put("PATCH", &format!("/devices/{shop}"), json!({ "name": "Food" }))
        .await;
    let at = format!("/chat/conversations/{cv}/messages/{}", m["id"].as_str().unwrap());
    let r = ask(&x, "u_amy", "GET", &at, None).await;
    assert_eq!(r.json["message"]["parts"][1]["alt"], json!("Food"), "{}", r.json);
    // Removed: the same for everyone, who saw it too.
    let r = ask(&x, "u_amy", "DELETE", &format!("/devices/{shop}"), None).await;
    assert!(r.status.is_success(), "{}", r.json);
    for who in ["u_amy", "u_pat", "u_leo"] {
        let r = ask(&x, who, "GET", &at, None).await;
        assert_eq!(
            r.json["message"]["parts"][1],
            json!({ "kind": "ref", "to": "list", "alt": "a list" }),
            "{who}"
        );
    }
}

#[tokio::test]
async fn a_writer_links_only_what_they_see_refused_as_an_id_that_does_not_exist() {
    let (x, shop, cv) = trip().await;
    let path = format!("/chat/conversations/{cv}/messages");
    let send = async |who: &str, k: &str, id: &str| {
        let body = json!({ "client_id": k, "parts": [link(id)] });
        ask(&x, who, "POST", &path, Some(body)).await
    };
    // Leo does not see it: the words an id that never was gets.
    let hidden = send("u_leo", &key(), &shop).await;
    let nothing = send("u_leo", &key(), "d_never").await;
    assert_eq!(
        (
            hidden.status,
            hidden.code(),
            hidden.json["error"]["field"].clone()
        ),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid", json!("/parts"))
    );
    assert_eq!(
        hidden.json.to_string().replace(&shop, "d_never"),
        nothing.json.to_string()
    );
    // A device that is no list is none either, for who sees everything too.
    let calendar = x.put("POST", "/calendars", json!({ "name": "School" })).await;
    let calendar = calendar["id"].as_str().unwrap();
    let r = send("u_amy", &key(), calendar).await;
    assert_eq!(
        r.json.to_string().replace(calendar, "d_never"),
        nothing.json.to_string()
    );
    // It alone is a message; sent again once its writer sees it no more, it
    // is the message stored before, without its name.
    let k = key();
    let r = send("u_pat", &k, &shop).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    sees(&x, "u_pat", &[]).await;
    let again = send("u_pat", &k, &shop).await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.json);
    assert_eq!(again.json["message"]["id"], r.json["message"]["id"]);
    silent(&again.json.to_string(), &shop, "the retry");
}

#[tokio::test]
async fn an_edit_keeps_a_link_the_message_has_and_adds_only_what_its_writer_sees() {
    let (x, shop, cv) = trip().await;
    let other = list(&x, "Presents").await;
    let m = say(&x, "u_pat", &cv, json!([link(&shop)])).await["message"].clone();
    sees(&x, "u_pat", &[]).await;
    let at = format!("/chat/conversations/{cv}/messages/{}", m["id"].as_str().unwrap());
    let edit = async |parts: Json, wording: &Json| {
        let body = json!({ "parts": parts, "wording": wording });
        ask(&x, "u_pat", "PATCH", &at, Some(body)).await
    };
    let words = json!({ "kind": "text", "text": "Done" });
    let r = edit(json!([words, link(&other)]), &m["wording"]).await;
    assert_eq!(
        (r.code(), r.json["error"]["field"].clone()),
        ("invalid", json!("/parts"))
    );
    let r = edit(json!([words, link(&shop)]), &m["wording"]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["message"]["parts"][1],
        json!({ "kind": "ref", "to": "list", "alt": "a list" })
    );
    // Amy, who sees it, still reads which it is.
    let r = ask(&x, "u_amy", "GET", &at, None).await;
    assert_eq!(r.json["message"]["parts"][1]["id"], json!(shop));
}

#[tokio::test]
async fn a_live_change_and_an_alert_name_a_linked_thing_only_to_who_sees_it() {
    for kind in KINDS {
        let l = linked(kind).await;
        let (x, cv) = (&l.x, &l.cv);
        let ids: Vec<&str> = l.ids.iter().map(String::as_str).collect();
        let t = topic(cv);
        let mut pages = Vec::new();
        for who in ["u_amy", "u_pat", "u_pat", "u_leo", "u_leo"] {
            pages.push((who, open(x, who, &[&t]).await));
        }
        let here = Some("127.0.0.1".parse().unwrap());
        let live = &x.core().chat_live;
        let (pat, leo) = (
            live.join("u_pat", "p_home", here, false),
            live.join("u_leo", "p_home", here, false),
        );
        let before = made(x);
        let said = json!([{ "kind": "text", "text": "Look: " }, l.part]);
        say(x, "u_amy", cv, said).await;
        for (who, ws) in &mut pages {
            let c = until(ws, "the message", |v| is(v, "changed", Some(&t))).await;
            let p = &c["data"]["message"]["parts"][1];
            if *who == "u_leo" {
                assert_eq!(*p, json!({ "kind": "ref", "to": kind, "alt": l.none }));
                quiet(&c.to_string(), l.name, &ids, "the live change");
            } else {
                assert_eq!((&p["id"], &p["alt"]), (&l.part["id"], &json!(l.name)), "{who}");
            }
        }
        assert_eq!(
            made(x) - before,
            3,
            "Amy's own, Pat's who sees the {kind}, Leo's who does not"
        );
        let of = |f: super::live::Text| serde_json::from_str::<Json>(&f).unwrap()["data"]["text"].clone();
        assert_eq!(of(alert_of(&pat).await), json!(format!("Look: \n{}", l.name)));
        let told = alert_of(&leo).await;
        quiet(&told, l.name, &ids, "the alert");
        assert_eq!(of(told), json!(format!("Look: \n{}", l.none)));
        live.leave(pat.id);
        live.leave(leo.id);
    }
}

#[tokio::test]
async fn a_line_a_page_a_search_and_a_saved_file_name_a_linked_thing_only_to_who_sees_it() {
    for kind in KINDS {
        let l = linked(kind).await;
        let (x, cv) = (&l.x, &l.cv);
        let ids: Vec<&str> = l.ids.iter().map(String::as_str).collect();
        let m = say(x, "u_amy", cv, json!([l.part])).await["message"].clone();
        let id = m["id"].as_str().unwrap();
        let at = format!("/chat/conversations/{cv}/messages/{id}");
        let r = ask(x, "u_amy", "PUT", &format!("{at}/pin"), Some(json!({}))).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        let line = |who: &str| if who == "u_leo" { l.none } else { l.name };
        // The overview's line, while it is the newest message.
        for who in ["u_pat", "u_leo"] {
            let r = ask(x, who, "GET", "/chat/conversations", None).await;
            let all = r.json.as_array().unwrap();
            let c = all.iter().find(|c| c["id"] == json!(cv)).unwrap();
            assert_eq!(c["last"]["line"], json!(line(who)), "{who}");
        }
        let messages = format!("/chat/conversations/{cv}/messages");
        let body = json!({ "client_id": key(), "parts": text("Got it"), "reply_to": id });
        let r = ask(x, "u_amy", "POST", &messages, Some(body)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        for who in ["u_pat", "u_leo"] {
            // A page of messages, with the reply's line and the pin's.
            let page = ask(x, who, "GET", &messages, None).await;
            let all = page.json["messages"].as_array().unwrap();
            let reply = all.iter().find(|m| m.get("reply").is_some()).unwrap();
            assert_eq!(reply["reply"]["line"], json!(line(who)), "{who}");
            assert_eq!(
                page.json["conversation"]["pins"][0]["line"],
                json!(line(who)),
                "{who}"
            );
            // An answer about the one message.
            let body = Some(json!({ "emoji": "🙏" }));
            let one = ask(x, who, "PUT", &format!("{at}/reactions"), body).await;
            assert_eq!(one.status, StatusCode::OK, "{}", one.json);
            // A search by a word of its name.
            let found = ask(x, who, "GET", &format!("/chat/search?q={}", l.word), None).await;
            let n = found.json["results"].as_array().unwrap().len();
            assert_eq!(n, usize::from(who != "u_leo"), "{who}: {}", found.json);
            // The file they save: the data and the text.
            let zip = get(x.core(), who, &format!("/chat/conversations/{cv}/export")).await;
            assert_eq!(zip.status, StatusCode::OK);
            let files = super::zip::tests::unzip(&zip.body);
            let said: String = files
                .iter()
                .map(|e| String::from_utf8_lossy(&e.bytes).into_owned())
                .collect();
            assert!(said.contains(line(who)), "{who}: {said}");
            if who == "u_leo" {
                quiet(&page.json.to_string(), l.name, &ids, "a page");
                quiet(&one.json.to_string(), l.name, &ids, "an answer");
                quiet(&found.json.to_string(), l.name, &ids, "a search");
                quiet(&said, l.name, &ids, "a saved file");
            }
        }
        // One who may see it no more is told no more.
        sees(x, "u_pat", &[]).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        let page = ask(x, "u_pat", "GET", &messages, None).await;
        quiet(
            &page.json.to_string(),
            l.name,
            &ids,
            "a page after the right is gone",
        );
    }
}

/// The parts of a message as each of `who` is answered it.
async fn parts(x: &House, at: &str, who: &str) -> Json {
    ask(x, who, "GET", at, None).await.json["message"]["parts"].clone()
}

#[tokio::test]
async fn each_kind_is_linked_by_the_ids_it_has_and_refused_alike_without_the_right() {
    for kind in KINDS {
        let l = linked(kind).await;
        let (x, cv) = (&l.x, &l.cv);
        let path = format!("/chat/conversations/{cv}/messages");
        let send = async |who: &str, part: &Json| {
            let body = json!({ "client_id": key(), "parts": [part] });
            ask(x, who, "POST", &path, Some(body)).await
        };
        let r = send("u_pat", &l.part).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        // The same words for one Leo does not see and for one that never was.
        let mut never = l.part.clone();
        never["id"] = json!(l.never);
        let (hidden, nothing) = (send("u_leo", &l.part).await, send("u_leo", &never).await);
        assert_eq!(hidden.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", hidden.json);
        assert_eq!(
            hidden
                .json
                .to_string()
                .replace(l.part["id"].as_str().unwrap(), l.never),
            nothing.json.to_string()
        );
        // A part or an occurrence there is not is none, for who sees all too.
        let more = match kind {
            "device" => ("part", json!("middle")),
            "event" => (
                "occurrence",
                json!(format!("{}~20270611T090000Z", l.part["id"].as_str().unwrap())),
            ),
            _ => continue,
        };
        let mut other = l.part.clone();
        other[more.0] = more.1;
        let r = send("u_amy", &other).await;
        assert_eq!(
            (r.code(), &r.json["error"]["field"]),
            ("invalid", &json!("/parts")),
            "{}",
            r.json
        );
        // Written wrong, the field is named.
        other[more.0] = json!("");
        let r = send("u_amy", &other).await;
        assert_eq!(r.json["error"]["field"], json!(format!("/parts/0/{}", more.0)));
    }
    let l = linked("event").await;
    let mut part = l.part.clone();
    part.as_object_mut().unwrap().remove("calendar");
    let r = ask(
        &l.x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{}/messages", l.cv),
        Some(json!({ "client_id": key(), "parts": [part] })),
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/parts/0/calendar"));
}

#[tokio::test]
async fn a_room_and_a_document_are_told_by_the_name_they_have_and_alike_once_removed() {
    for kind in ["place", "routine", "scene", "rule"] {
        let l = linked(kind).await;
        let (x, cv, id) = (&l.x, &l.cv, l.part["id"].as_str().unwrap());
        let m = say(x, "u_pat", cv, json!([l.part])).await["message"].clone();
        let at = format!("/chat/conversations/{cv}/messages/{}", m["id"].as_str().unwrap());
        let path = if kind == "place" {
            x.put("PATCH", &format!("/places/{id}"), json!({ "name": "Band room" }))
                .await;
            format!("/places/{id}")
        } else {
            let path = format!("/automation/{kind}s/{id}");
            let mut doc = ask(x, "u_amy", "GET", &path, None).await.json["document"].clone();
            doc["name"] = json!("Band room");
            if kind == "rule" {
                assert_eq!(m["parts"][0]["on"], json!(true));
                doc["enabled"] = json!(false);
            }
            x.put("PUT", &path, doc).await;
            path
        };
        let mut want = l.part.clone();
        want["alt"] = json!("Band room");
        if kind == "rule" {
            want["on"] = json!(false);
        }
        assert_eq!(parts(x, &at, "u_pat").await[0], want);
        let r = ask(x, "u_amy", "DELETE", &path, None).await;
        assert!(r.status.is_success(), "{}", r.json);
        for who in ["u_amy", "u_pat", "u_leo"] {
            let none = json!({ "kind": "ref", "to": kind, "alt": l.none });
            assert_eq!(parts(x, &at, who).await[0], none, "{who}");
        }
    }
    // The home is no room of itself, and a routine is no scene.
    let l = linked("routine").await;
    for (to, id) in [("place", "p_home"), ("scene", "fan7x"), ("rule", "fan7x")] {
        let body = json!({ "client_id": key(), "parts": [{ "kind": "ref", "to": to, "id": id }] });
        let path = format!("/chat/conversations/{}/messages", l.cv);
        let r = ask(&l.x, "u_amy", "POST", &path, Some(body)).await;
        assert_eq!(
            (r.code(), &r.json["error"]["field"]),
            ("invalid", &json!("/parts")),
            "{}",
            r.json
        );
    }
}

#[tokio::test]
async fn an_event_is_told_with_its_times_as_they_are_now_and_its_calendars_levels() {
    let l = linked("event").await;
    let (x, cv) = (&l.x, &l.cv);
    let m = say(x, "u_amy", cv, json!([l.part])).await["message"].clone();
    let at = format!("/chat/conversations/{cv}/messages/{}", m["id"].as_str().unwrap());
    let mut want = l.part.clone();
    for (k, v) in [
        ("alt", json!("Sports day")),
        ("starts", json!("2027-06-10T09:00:00.000Z")),
        ("ends", json!("2027-06-10T12:00:00.000Z")),
        ("all_day", json!(false)),
    ] {
        want[k] = v;
    }
    assert_eq!(m["parts"][0], want);
    assert_eq!(parts(x, &at, "u_pat").await[0], want);
    // Moved and renamed.
    let path = format!(
        "/calendars/{}/events/{}",
        l.part["calendar"].as_str().unwrap(),
        l.part["id"].as_str().unwrap()
    );
    x.put(
        "PATCH",
        &path,
        json!({ "title": "Sports morning", "starts": "2027-06-11T08:00:00Z", "ends": "2027-06-11T10:00:00Z" }),
    )
    .await;
    let now = parts(x, &at, "u_pat").await;
    assert_eq!(
        (&now[0]["alt"], &now[0]["starts"]),
        (&json!("Sports morning"), &json!("2027-06-11T08:00:00.000Z"))
    );
    // Private: Pat sees that the time is busy, not what it is; Amy made it.
    let none = json!({ "kind": "ref", "to": "event", "alt": "an event" });
    x.put("PATCH", &path, json!({ "private": true })).await;
    assert_eq!(parts(x, &at, "u_pat").await[0], none);
    assert_eq!(parts(x, &at, "u_amy").await[0]["alt"], json!("Sports morning"));
    // Without a title it says what it is, with its times.
    x.put("PATCH", &path, json!({ "private": false })).await;
    parts(x, &at, "u_pat").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    {
        // An event of a synced calendar may have none.
        let mut m = lock(&x.core().model);
        m.chat.events.untitle();
    }
    let now = parts(x, &at, "u_pat").await;
    assert_eq!(
        (&now[0]["alt"], &now[0]["starts"]),
        (&json!("an event"), &json!("2027-06-11T08:00:00.000Z"))
    );
    // Removed: alike for everyone.
    let r = ask(x, "u_amy", "DELETE", &path, None).await;
    assert!(r.status.is_success(), "{}", r.json);
    for who in ["u_amy", "u_pat", "u_leo"] {
        assert_eq!(parts(x, &at, who).await[0], none, "{who}");
    }
}

#[tokio::test]
async fn an_occurrence_of_a_series_is_told_with_its_own_day_also_once_it_was_moved() {
    let l = linked("event").await;
    let (x, cv) = (&l.x, &l.cv);
    let c = l.part["calendar"].as_str().unwrap();
    let e = event(
        x,
        c,
        json!({ "title": "Swimming", "starts": "2027-01-04T15:00:00Z", "ends": "2027-01-04T16:00:00Z",
            "repeat": "FREQ=WEEKLY" }),
    )
    .await;
    let third = format!("{e}~20270118T150000Z");
    let sent = json!([event_link(c, &e, Some(&third)), event_link(c, &e, None)]);
    let m = say(x, "u_amy", cv, sent).await["message"].clone();
    assert_eq!(m["parts"][0]["starts"], json!("2027-01-18T15:00:00.000Z"));
    assert_eq!(
        m["parts"][1]["starts"],
        json!("2027-01-04T15:00:00.000Z"),
        "by its first"
    );
    let at = format!("/chat/conversations/{cv}/messages/{}", m["id"].as_str().unwrap());
    // This one alone, to a day far from its own.
    x.put(
        "PATCH",
        &format!("/calendars/{c}/events/{e}?occurrence={third}&scope=this"),
        json!({ "starts": "2027-01-29T10:00:00Z", "ends": "2027-01-29T11:00:00Z" }),
    )
    .await;
    let now = parts(x, &at, "u_pat").await;
    assert_eq!(
        (&now[0]["starts"], &now[0]["occurrence"]),
        (&json!("2027-01-29T10:00:00.000Z"), &json!(third))
    );
    // This one alone taken away.
    let r = ask(
        x,
        "u_amy",
        "DELETE",
        &format!("/calendars/{c}/events/{e}?occurrence={third}&scope=this"),
        None,
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let now = parts(x, &at, "u_pat").await;
    assert_eq!(now[0], json!({ "kind": "ref", "to": "event", "alt": "an event" }));
    assert_eq!(now[1]["alt"], json!("Swimming"));
}

/// The events are held in memory: after a start nothing is. A change of a
/// message that links one, an overview and a page then still tell it.
#[tokio::test]
async fn an_event_not_held_is_read_before_anyone_is_told_of_the_message() {
    let l = linked("event").await;
    let (x, cv) = (&l.x, &l.cv);
    let m = say(x, "u_amy", cv, json!([l.part])).await["message"].clone();
    let at = format!("/chat/conversations/{cv}/messages/{}", m["id"].as_str().unwrap());
    let t = topic(cv);
    let mut pat = open(x, "u_pat", &[&t]).await;
    let mut leo = open(x, "u_leo", &[&t]).await;
    let forget = || lock(&x.core().model).chat.events = Default::default();
    forget();
    let body = Some(json!({ "emoji": "🙏" }));
    let r = ask(x, "u_amy", "PUT", &format!("{at}/reactions"), body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let told = |v: &Json| v["topic"] == json!(t) && v.to_string().contains("🙏");
    let c = until(&mut pat, "the reaction", told).await;
    assert!(c.to_string().contains("Sports day"), "{c}");
    let c = until(&mut leo, "the reaction", told).await;
    assert!(c.to_string().contains("an event"), "{c}");
    let ids: Vec<&str> = l.ids.iter().map(String::as_str).collect();
    quiet(&c.to_string(), l.name, &ids, "the change read from the disk");
    forget();
    let s = crate::api::tests::session(x.core(), "u_pat");
    let mut ws = crate::api::tests::events(x.core(), &s).await;
    super::tests_live::op(&mut ws, json!({ "op": "sub", "topics": ["chats"] })).await;
    let v = until(&mut ws, "the overview", |v| {
        v["type"] == json!("state") && v["topic"] == json!("chats")
    })
    .await;
    assert!(v.to_string().contains("Sports day"), "{v}");
}

#[tokio::test]
async fn an_event_of_a_synced_calendar_is_told_from_the_homes_index() {
    use homesm_protocol as proto;
    let l = linked("event").await;
    let (x, cv, c) = (&l.x, &l.cv, l.x.core());
    let part = proto::Part::new(
        "main",
        vec![proto::PartCapability::new("calendar").with_features(&["track"])],
    );
    let device = proto::Device::new(
        "g1".to_owned(),
        vec![proto::Identifier::new("vendor", "calendar:g1")],
        proto::Availability::Online,
        vec![part],
    );
    let module = crate::calendars::SYNC_MODULE;
    c.module_devices(module, vec![device.kind("calendar")], false);
    let id = lock(&c.model).device_id_for(module, "g1").cloned().unwrap();
    crate::calendars::known(c, &id).await;
    crate::calendars::adopt(c, &id).await;
    let now = homesm_base::time::now_ms();
    const HOUR: i64 = 3_600_000;
    let concert = |title: &str| {
        proto::CalendarOccurrence::new("e1", "e1", now + HOUR, now + 2 * HOUR).title(title.to_owned())
    };
    let horizon = |version, o| {
        proto::CalendarHorizon::new("g1", version, now - 24 * HOUR, now + 37 * 24 * HOUR)
            .full(true)
            .upsert(vec![o])
    };
    crate::calendars::on_horizon(c, module, horizon(1, concert("Concert")));
    let shared = crate::calendar::Sharing::home();
    {
        let mut k = lock(&c.calendars);
        k.cals.get_mut(&id).unwrap().sharing = std::sync::Arc::new(shared.clone());
    }
    lock(&c.model)
        .calendars
        .insert(id.clone(), std::sync::Arc::new(shared));
    let m = say(x, "u_amy", cv, json!([event_link(&id, "e1", None)])).await["message"].clone();
    assert_eq!(m["parts"][0]["alt"], json!("Concert"));
    // Its module tells another title: the next answer says it.
    crate::calendars::on_horizon(c, module, horizon(2, concert("Concert, late")));
    let at = format!("/chat/conversations/{cv}/messages/{}", m["id"].as_str().unwrap());
    assert_eq!(parts(x, &at, "u_amy").await[0]["alt"], json!("Concert, late"));
}
