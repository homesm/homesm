//! Lists: due dates, texts, counts and order on their own; through the API
//! a list's kind and its kind's default, who did what (a person, a wall
//! panel, a rule), never the same text twice, what a list remembers and its
//! cap, undo, moving items, changes sent late, the commands for rules, and
//! what is folded away after a week.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, SECOND, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data};
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::Rights;

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

fn item(id: &str, done: bool, due: Option<Due>, position: i64) -> Item {
    Item {
        id: id.into(),
        text: id.into(),
        done,
        due,
        added: 0,
        added_by: None,
        done_at: None,
        done_by: None,
        position,
        changed: 0,
        more: More::default(),
    }
}

/// A list's items as the API answers them: (text, done), in their order.
fn texts(list: &Json) -> Vec<(String, bool)> {
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["text"].as_str().unwrap().to_owned(),
                i["done"].as_bool().unwrap(),
            )
        })
        .collect()
}

fn last_event(c: &Core, list: &str) -> Json {
    lock(&c.model).devices[list]
        .last_events
        .get("main")
        .cloned()
        .unwrap_or(Json::Null)
}

async fn remembered_rows(c: &Arc<Core>, s: &str, list: &str) -> Vec<(String, i64)> {
    let r = req(c, s, "GET", &format!("/lists/{list}/remembered"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["text"].as_str().unwrap().to_owned(),
                x["uses"].as_i64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn due_dates_and_instants() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let d = Due::parse("2026-11-08").unwrap();
    assert_eq!(d.text(), "2026-11-08");
    // The day begins at midnight in the home's time zone (UTC+1 in November).
    assert_eq!(format_rfc3339(d.moment(&tz)), "2026-11-08T00:00:00.000Z");
    let a = Due::parse("2026-11-08T18:00:00Z").unwrap();
    assert_eq!(a.text(), "2026-11-08T18:00:00.000Z");
    assert_eq!(a.moment(&tz), parse_rfc3339("2026-11-08T18:00:00Z").unwrap());
    assert!(Due::parse("2026-02-30").is_none());
    assert!(Due::parse("tomorrow").is_none());
}

#[test]
fn texts_are_one_trimmed_line() {
    assert_eq!(
        clean_text("/t", "  Milk\n and  bread ").unwrap(),
        "Milk and bread"
    );
    assert!(clean_text("/t", "   ").is_err());
    assert!(clean_text("/t", &"x".repeat(201)).is_err());
    assert_eq!(clean_text("/t", &"č".repeat(200)).unwrap().chars().count(), 200);
    assert!(same_text("Milk", " milk "));
    assert!(!same_text("Milk", "Milk 2"));
    assert_eq!(key_of("Mleko"), key_of("MLEKO"));
}

#[test]
fn counts_of_items_to_do_and_due() {
    let tz = TimeZone::utc();
    let now = parse_rfc3339("2026-11-07T13:00:00Z").unwrap();
    let mut l = Lists::default();
    l.items.insert(
        "d_x".into(),
        vec![
            item("a", false, None, 1),
            item("b", false, Due::parse("2026-11-07"), 2),
            item("c", false, Due::parse("2026-11-07T14:00:00Z"), 3),
            item("d", true, Due::parse("2026-11-01"), 4),
        ],
    );
    assert_eq!(l.counts("d_x", now, &tz), (3, 1));
    assert_eq!(l.counts("d_y", now, &tz), (0, 0));
}

#[test]
fn a_change_tells_null_from_absent() {
    let c: ItemChange = serde_json::from_str(r#"{"due": null}"#).unwrap();
    assert_eq!(c.due, Some(Json::Null));
    let c: ItemChange = serde_json::from_str(r#"{"done": true}"#).unwrap();
    assert_eq!(c.due, None);
    let c: ItemChange = serde_json::from_str(r#"{"after": null}"#).unwrap();
    assert_eq!(c.after, Some(Json::Null));
    assert!(serde_json::from_str::<ItemChange>(r#"{"colour": 1}"#).is_err());
}

#[test]
fn kinds_by_their_names() {
    for (name, kind) in [
        ("Shopping", Kind::Shopping),
        ("Weekly shopping", Kind::Shopping),
        ("Einkaufsliste", Kind::Shopping),
        ("Compras", Kind::Shopping),
        ("Liste de courses", Kind::Shopping),
        ("Покупки", Kind::Shopping),
        ("Список покупок", Kind::Shopping),
        ("ПОКУПКИ", Kind::Shopping),
        ("Handleliste", Kind::Shopping),
        ("Ostunimekiri", Kind::Shopping),
        ("To do", Kind::Todo),
        ("Garden", Kind::Todo),
        // English names that begin like another language's word for shopping.
        ("Things to handle", Kind::Todo),
        ("Halloween costumes", Kind::Todo),
    ] {
        assert_eq!(Kind::by_name(name), kind, "{name}");
    }
    assert_eq!(Kind::parse("chores"), Some(Kind::Chores));
    assert_eq!(Kind::parse("Chores"), None);
    let have: HashMap<String, Settings> = [(
        "d_a".to_owned(),
        Settings {
            kind: Kind::Chores,
            chosen: true,
        },
    )]
    .into();
    let lists = [
        ("d_a".to_owned(), "Shopping".to_owned()),
        ("d_b".to_owned(), "Einkauf".to_owned()),
    ];
    let got = kinds_by_name(&lists, &have);
    assert_eq!(got.len(), 1, "a list with a kind keeps it");
    assert_eq!(
        (got[0].0.as_str(), got[0].1.kind, got[0].1.chosen),
        ("d_b", Kind::Shopping, false)
    );
}

#[test]
fn who_as_it_is_kept() {
    assert_eq!(&*by_person("u_amy"), "person:u_amy");
    assert_eq!(
        &*by_panel("pn_hall", "Hall: by the door"),
        "panel:pn_hall:Hall: by the door"
    );
    assert_eq!(by_event(Some("person:u_amy")), Some("u_amy"));
    assert_eq!(by_event(Some("panel:pn_hall:Hall: by the door")), Some("pn_hall"));
    assert_eq!(by_event(Some("rule:evening")), None);
    assert_eq!(by_event(None), None);
    let rule = Cause::new(CauseBy::Rule, "evening");
    assert_eq!(by_cause(&rule).as_deref(), Some("rule:evening"));
    assert_eq!(by_cause(&Cause::system()), None);
    for b in ["person:u_amy", "panel:pn_hall:Hall", "rule:evening", "scene:x"] {
        assert!(is_by(b), "{b}");
    }
    for b in ["person:", "panel:pn_hall", "person:u_a:b", "module:x", "u_amy"] {
        assert!(!is_by(b), "{b}");
    }
    let moved = |b: &str| {
        by_moved(b, |id| {
            if id == "u_amy" {
                "u_amy_2".into()
            } else {
                id.into()
            }
        })
    };
    assert_eq!(moved("person:u_amy"), "person:u_amy_2");
    assert_eq!(moved("panel:pn_hall:Hall: door"), "panel:pn_hall:Hall: door");
}

#[test]
fn items_move_between_others_and_the_list_is_numbered_again_when_there_is_no_room() {
    let pos = |items: &[Item]| {
        items
            .iter()
            .map(|i| (i.id.clone(), i.position))
            .collect::<Vec<_>>()
    };
    let p = |id: &str, n: i64| (id.to_owned(), n);
    let mut items = vec![
        item("a", false, None, 1024),
        item("b", false, None, 2048),
        item("c", false, None, 3072),
    ];
    // c first: before a, one write.
    assert_eq!(place(&mut items, "c", None), vec!["c".to_owned()]);
    assert_eq!(pos(&items), vec![p("c", 0), p("a", 1024), p("b", 2048)]);
    // a after b: at the end.
    assert_eq!(place(&mut items, "a", Some("b")), vec!["a".to_owned()]);
    assert_eq!(pos(&items), vec![p("c", 0), p("b", 2048), p("a", 3072)]);
    // Between two that are one apart: every one is numbered again.
    let mut tight = vec![
        item("x", false, None, 5),
        item("y", false, None, 6),
        item("z", false, None, 7),
    ];
    let changed = place(&mut tight, "z", Some("x"));
    assert_eq!(pos(&tight), vec![p("x", 1024), p("z", 2048), p("y", 3072)]);
    assert_eq!(changed.len(), 3);
    // Where it is already: nothing changes.
    assert!(place(&mut tight, "z", Some("x")).is_empty());
    // Items of the same position (a package without positions): numbered
    // when one moves between two of them.
    let mut same = vec![
        item("m", false, None, 0),
        item("n", false, None, 0),
        item("o", false, None, 0),
    ];
    place(&mut same, "o", Some("m"));
    assert_eq!(pos(&same), vec![p("m", 1024), p("o", 2048), p("n", 3072)]);
    let mut two = vec![item("m", false, None, 0), item("n", false, None, 0)];
    place(&mut two, "n", None);
    assert_eq!(pos(&two), vec![p("n", -1024), p("m", 0)]);
    let mut by = vec![item("a", false, None, 10), item("c", false, None, 30)];
    insert_by_position(&mut by, item("b", false, None, 20));
    assert_eq!(
        by.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    assert_eq!(last_position(&by), 30 + GAP);
    assert_eq!(last_position(&[]), GAP);
}

#[test]
fn undos_are_kept_for_30_s_and_64_at_most() {
    let mut l = Lists::default();
    let now = 1_000_000;
    let t = l.keep("d_a", Undone::Tick(item("a", false, None, 1)), now);
    assert!(l.take("d_b", &t, now).is_none(), "another list's");
    assert!(l.take("d_a", &t, now + UNDO_FOR).is_none(), "too late");
    let t = l.keep("d_a", Undone::Tick(item("a", false, None, 1)), now);
    assert!(matches!(
        l.take("d_a", &t, now + UNDO_FOR - 1),
        Some(Undone::Tick(_))
    ));
    assert!(l.take("d_a", &t, now).is_none(), "once");
    let first = l.keep("d_a", Undone::Tick(item("a", false, None, 1)), now);
    for _ in 0..MAX_UNDOS {
        l.keep(
            "d_a",
            Undone::Removed(Vec::new(), Vec::new(), Vec::new(), Vec::new()),
            now,
        );
    }
    assert_eq!(l.undos.len(), MAX_UNDOS);
    assert!(l.take("d_a", &first, now).is_none(), "the oldest went first");
}

/// A home with Amy (an administrator) and a list of her own.
async fn with_list(name: &str, kind: Option<&str>) -> (crate::api::tests::Home, String, String) {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let mut body = json!({ "name": name });
    if let Some(k) = kind {
        body["kind"] = json!(k);
    }
    let r = req(&h.core, &s, "POST", "/lists", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let id = r.json["id"].as_str().unwrap().to_owned();
    (h, s, id)
}

async fn add(c: &Arc<Core>, s: &str, list: &str, body: Json) -> Answer {
    req(c, s, "POST", &format!("/lists/{list}/items"), Some(body)).await
}

async fn patch(c: &Arc<Core>, s: &str, list: &str, item: &str, body: Json) -> Answer {
    req(c, s, "PATCH", &format!("/lists/{list}/items/{item}"), Some(body)).await
}

#[tokio::test]
async fn kinds_and_the_default_list_of_each() {
    let (h, s, shop) = with_list("Einkauf", None).await;
    let c = &h.core;
    let r = req(c, &s, "GET", &format!("/lists/{shop}"), None).await;
    assert_eq!(
        (r.json["kind"].as_str(), r.json["default"].as_bool()),
        (Some("shopping"), Some(true))
    );
    let r = req(
        c,
        &s,
        "POST",
        "/lists",
        Some(json!({ "name": "Weekend", "kind": "shopping" })),
    )
    .await;
    let weekend = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json["default"], json!(false), "the first added is the default");
    let r = req(c, &s, "POST", "/lists", Some(json!({ "name": "Garden" }))).await;
    assert_eq!(
        (r.json["kind"].as_str(), r.json["default"].as_bool()),
        (Some("todo"), Some(true))
    );
    let r = req(
        c,
        &s,
        "POST",
        "/lists",
        Some(json!({ "name": "X", "kind": "groceries" })),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/kind", "{}", r.json);
    // Weekend chosen: the first is no longer the default.
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{weekend}"),
        Some(json!({ "default": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["default"], json!(true));
    assert!(r.json.get("items").is_none());
    let home = lock(&c.model).device_home(&shop).unwrap().to_owned();
    assert_eq!(
        default_list(c, &home, Kind::Shopping).as_deref(),
        Some(weekend.as_str())
    );
    // Einkauf chosen: Weekend is not chosen any more.
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{shop}"),
        Some(json!({ "default": true })),
    )
    .await;
    assert_eq!(
        default_list(c, &home, Kind::Shopping).as_deref(),
        Some(shop.as_str())
    );
    let chosen: i64 =
        c.db.call(|d| {
            d.home
                .query_row("SELECT sum(is_default) FROM list", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(chosen, 1);
    // A list made chores is no longer the shopping default.
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{shop}"),
        Some(json!({ "kind": "chores" })),
    )
    .await;
    assert_eq!(
        default_list(c, &home, Kind::Shopping).as_deref(),
        Some(weekend.as_str())
    );
    assert_eq!(
        default_list(c, &home, Kind::Chores).as_deref(),
        Some(shop.as_str())
    );
    let r = req(c, &s, "GET", "/lists", None).await;
    let kinds: Vec<(&str, bool)> = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["kind"].as_str().unwrap(), l["default"].as_bool().unwrap()))
        .collect();
    assert_eq!(kinds.iter().filter(|(_, d)| *d).count(), 3, "{kinds:?}");
    // Someone who may only control the list may not change its kind.
    let mut rights = Rights::default();
    rights.devices.insert(shop.clone(), Right::Control);
    let bo = person(c, "bo", rights).await;
    let sb = session(c, &bo);
    let r = req(
        c,
        &sb,
        "PATCH",
        &format!("/lists/{shop}"),
        Some(json!({ "kind": "todo" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
}

#[tokio::test]
async fn never_the_same_text_twice_and_what_a_list_remembers() {
    let (h, s, list) = with_list("Shopping", None).await;
    let c = &h.core;
    let r = add(c, &s, &list, json!({ "text": "Milk" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let milk = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(
        r.json["added_by"],
        json!({ "by": "person", "id": "u_amy", "name": "amy" })
    );
    assert!(
        last_event(c, &list).to_string().contains("u_amy"),
        "{}",
        last_event(c, &list)
    );
    // To do already: the same item.
    let r = add(c, &s, &list, json!({ "text": " MILK " })).await;
    assert_eq!(
        (r.status, r.json["id"].as_str()),
        (StatusCode::OK, Some(milk.as_str()))
    );
    // Ticked off: put back to do, in its place.
    let r = patch(c, &s, &list, &milk, json!({ "done": true })).await;
    assert_eq!(r.json["done_by"]["id"], "u_amy", "{}", r.json);
    assert!(r.json["undo"].as_str().unwrap().starts_with("un_"));
    let r = add(c, &s, &list, json!({ "text": "milk" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (r.json["id"].as_str(), r.json["done"].as_bool()),
        (Some(milk.as_str()), Some(false))
    );
    assert!(r.json.get("done_by").is_none());
    // Ticked off and removed with what is done: remembered, and back as a new item.
    patch(c, &s, &list, &milk, json!({ "done": true })).await;
    add(c, &s, &list, json!({ "text": "Bread" })).await;
    let r = req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    assert_eq!(r.json["removed"], json!([milk]), "{}", r.json);
    assert_eq!(remembered_rows(c, &s, &list).await, vec![("Milk".to_owned(), 1)]);
    let r = add(c, &s, &list, json!({ "text": "MILK" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["text"], "Milk", "the remembered text");
    assert_ne!(r.json["id"].as_str(), Some(milk.as_str()));
    let again = r.json["id"].as_str().unwrap().to_owned();
    // An item removed while to do is not remembered; one ticked off is.
    let r = add(c, &s, &list, json!({ "text": "Mlik" })).await;
    let typo = r.json["id"].as_str().unwrap().to_owned();
    let r = req(c, &s, "DELETE", &format!("/lists/{list}/items/{typo}"), None).await;
    assert_eq!(r.json["removed"], json!([typo]), "{}", r.json);
    assert!(last_event(c, &list).to_string().contains("item_removed"));
    patch(c, &s, &list, &again, json!({ "done": true })).await;
    req(c, &s, "DELETE", &format!("/lists/{list}/items/{again}"), None).await;
    assert_eq!(remembered_rows(c, &s, &list).await, vec![("Milk".to_owned(), 2)]);
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(texts(&r.json), vec![("Bread".to_owned(), false)]);
    // Another home's list, or one not seen, is not found.
    let r = req(c, &s, "GET", "/lists/d_nope/remembered", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_home_remembers_2000_texts_at_most() {
    let (h, s, list) = with_list("Shopping", None).await;
    let c = &h.core;
    let l2 = list.clone();
    c.db.call(move |d| {
        for i in 0..MAX_REMEMBERED as i64 {
            d.home
                .execute(
                    "INSERT INTO list_remembered (list, key, text, uses, last) VALUES (?1, ?2, ?2, 1, ?3)",
                    params![l2, format!("thing {i}"), 1_000 + i],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .unwrap();
    let r = add(c, &s, &list, json!({ "text": "Pears" })).await;
    let pears = r.json["id"].as_str().unwrap().to_owned();
    patch(c, &s, &list, &pears, json!({ "done": true })).await;
    req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    let rows = remembered_rows(c, &s, &list).await;
    assert_eq!(rows.len(), MAX_REMEMBERED);
    assert!(rows.iter().any(|(t, _)| t == "Pears"));
    assert!(
        !rows.iter().any(|(t, _)| t == "thing 0"),
        "the least recently used went"
    );
    assert!(rows.iter().any(|(t, _)| t == "thing 1"));
}

#[tokio::test]
async fn a_tick_a_removal_and_removing_what_is_done_are_undone() {
    let (h, s, list) = with_list("Shopping", None).await;
    let c = &h.core;
    let mut ids = Vec::new();
    for t in ["Milk", "Bread", "Eggs"] {
        ids.push(
            add(c, &s, &list, json!({ "text": t })).await.json["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let undo = |b: &Json| json!({ "undo": b["undo"] });
    // A tick undone.
    let r = patch(c, &s, &list, &ids[0], json!({ "done": true })).await;
    let r = req(c, &s, "POST", &format!("/lists/{list}/undo"), Some(undo(&r.json))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(texts(&r.json)[0], ("Milk".to_owned(), false));
    assert!(r.json["items"][0].get("done_at").is_none());
    assert_eq!(
        lock(&c.model)
            .values
            .get(&(list.clone(), "main".into(), "list".into(), "open".into()))
            .map(|v| v.data.clone()),
        Some(Data::Number(3.0))
    );
    // Once only.
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{list}/undo"),
        Some(json!({ "undo": "un_0000000000" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    // A removal undone: back in its place.
    let r = req(c, &s, "DELETE", &format!("/lists/{list}/items/{}", ids[1]), None).await;
    let r = req(c, &s, "POST", &format!("/lists/{list}/undo"), Some(undo(&r.json))).await;
    assert_eq!(
        texts(&r.json).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["Milk", "Bread", "Eggs"]
    );
    // Removing what is done undone: the items done again, nothing remembered.
    patch(c, &s, &list, &ids[0], json!({ "done": true })).await;
    patch(c, &s, &list, &ids[2], json!({ "done": true })).await;
    let r = req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    assert_eq!(r.json["removed"].as_array().unwrap().len(), 2, "{}", r.json);
    assert_eq!(remembered_rows(c, &s, &list).await.len(), 2);
    let r = req(c, &s, "POST", &format!("/lists/{list}/undo"), Some(undo(&r.json))).await;
    assert_eq!(
        texts(&r.json),
        vec![
            ("Milk".to_owned(), true),
            ("Bread".to_owned(), false),
            ("Eggs".to_owned(), true)
        ]
    );
    assert!(remembered_rows(c, &s, &list).await.is_empty());
    let n: i64 =
        c.db.call(|d| {
            d.home
                .query_row("SELECT count(*) FROM list_item", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(n, 3, "written back");
    // Nothing done: nothing to undo.
    req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    let r = req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    assert_eq!(r.json, json!({ "removed": [] }));
    // A tick undone after its item went: changed since.
    let r = patch(c, &s, &list, &ids[1], json!({ "done": true })).await;
    let token = undo(&r.json);
    req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    let r = req(c, &s, "POST", &format!("/lists/{list}/undo"), Some(token)).await;
    assert_eq!(r.json["error"]["code"], "changed_since", "{}", r.json);
}

#[tokio::test]
async fn items_are_moved_after_another_or_first() {
    let (h, s, list) = with_list("Jobs", None).await;
    let c = &h.core;
    let mut ids = Vec::new();
    for t in ["A", "B", "C"] {
        ids.push(
            add(c, &s, &list, json!({ "text": t })).await.json["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let r = patch(c, &s, &list, &ids[2], json!({ "after": null })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = patch(c, &s, &list, &ids[0], json!({ "after": ids[1] })).await;
    assert!(r.json.get("undo").is_none(), "a move is not undone");
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(
        texts(&r.json).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["C", "B", "A"]
    );
    let r = patch(c, &s, &list, &ids[0], json!({ "after": ids[0] })).await;
    assert_eq!(r.json["error"]["field"], "/after", "{}", r.json);
    let r = patch(c, &s, &list, &ids[0], json!({ "after": "i_nothere" })).await;
    assert_eq!(r.json["error"]["field"], "/after", "{}", r.json);
    // The order is kept.
    let order: Vec<String> =
        c.db.call(|d| {
            let mut st = d
                .home
                .prepare("SELECT text FROM list_item ORDER BY position")
                .map_err(|e| e.to_string())?;
            let v = st
                .query_map([], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(v)
        })
        .await
        .unwrap();
    assert_eq!(order, ["C", "B", "A"]);
}

#[tokio::test]
async fn changes_sent_late_apply_cleanly() {
    let (h, s, list) = with_list("Shopping", None).await;
    let c = &h.core;
    let now = now_ms();
    let at = |ago: i64| json!(format_rfc3339(now - ago));
    let r = add(c, &s, &list, json!({ "text": "Milk", "at": at(60 * SECOND) })).await;
    let milk = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(
        parse_rfc3339(r.json["added"].as_str().unwrap()),
        Some(now - 60 * SECOND)
    );
    // Renamed now; a rename made earlier and sent late is passed over.
    patch(c, &s, &list, &milk, json!({ "text": "Milk 2 l" })).await;
    let r = patch(
        c,
        &s,
        &list,
        &milk,
        json!({ "text": "Oat milk", "at": at(30 * SECOND) }),
    )
    .await;
    assert_eq!(r.json["text"], "Milk 2 l");
    // A tick made earlier always counts, with its time.
    let r = patch(
        c,
        &s,
        &list,
        &milk,
        json!({ "done": true, "at": at(20 * SECOND) }),
    )
    .await;
    assert_eq!(
        parse_rfc3339(r.json["done_at"].as_str().unwrap()),
        Some(now - 20 * SECOND)
    );
    // Putting it back to do before it was ticked off is passed over.
    let r = patch(
        c,
        &s,
        &list,
        &milk,
        json!({ "done": false, "at": at(40 * SECOND) }),
    )
    .await;
    assert_eq!(r.json["done"], json!(true));
    // So is adding it again before it was ticked off.
    let r = add(c, &s, &list, json!({ "text": "milk 2 L", "at": at(25 * SECOND) })).await;
    assert_eq!((r.status, r.json["done"].as_bool()), (StatusCode::OK, Some(true)));
    // A time to come is now.
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Eggs", "at": format_rfc3339(now + DAY) }),
    )
    .await;
    assert!(parse_rfc3339(r.json["added"].as_str().unwrap()).unwrap() <= now_ms());
    let r = add(c, &s, &list, json!({ "text": "Eggs", "at": "yesterday" })).await;
    assert_eq!(r.json["error"]["field"], "/at", "{}", r.json);
}

#[tokio::test]
async fn a_wall_panel_and_a_rule_are_who_did_it() {
    let (h, s, list) = with_list("Shopping", None).await;
    let c = &h.core;
    let r = req(c, &s, "POST", "/panels", Some(json!({ "name": "Kitchen" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let panel = r.json["id"].as_str().unwrap().to_owned();
    let r = add(c, &s, &list, json!({ "text": "Milk", "by": panel })).await;
    assert_eq!(
        r.json["added_by"],
        json!({ "by": "panel", "id": panel, "name": "Kitchen" }),
        "{}",
        r.json
    );
    assert!(last_event(c, &list).to_string().contains(&panel));
    let milk = r.json["id"].as_str().unwrap().to_owned();
    let r = patch(c, &s, &list, &milk, json!({ "done": true, "by": panel })).await;
    assert_eq!(r.json["done_by"]["by"], "panel");
    let r = add(c, &s, &list, json!({ "text": "Bread", "by": "pn_nowhere" })).await;
    assert_eq!(r.json["error"]["field"], "/by", "{}", r.json);
    // A rule's command.
    let who = crate::commands::Who::home("p_home");
    let mut args = BTreeMap::new();
    args.insert("text".to_owned(), Data::Text("Batteries".into()));
    command(
        c,
        &who,
        &list,
        "main",
        "list",
        "add",
        args,
        Cause::new(CauseBy::Rule, "battery_low"),
    )
    .await
    .unwrap();
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    let batteries = r.json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["text"] == "Batteries")
        .cloned()
        .unwrap();
    assert_eq!(
        batteries["added_by"],
        json!({ "by": "rule", "id": "battery_low" })
    );
    assert!(
        !last_event(c, &list).to_string().contains("\"by\""),
        "a rule is not a person"
    );
}

#[tokio::test]
async fn the_commands_for_rules() {
    let (h, s, list) = with_list("Chores", Some("chores")).await;
    let c = &h.core;
    let who = crate::commands::Who::home("p_home");
    let run = |command: &'static str, text: Option<&'static str>| {
        let (c, who, list) = (c.clone(), who.clone(), list.clone());
        async move {
            let mut args = BTreeMap::new();
            if let Some(t) = text {
                args.insert("text".to_owned(), Data::Text(t.into()));
            }
            let op = super::command(
                &c,
                &who,
                &list,
                "main",
                "list",
                command,
                args,
                Cause::new(CauseBy::Rule, "r"),
            )
            .await
            .unwrap();
            op["evidence"].as_str().unwrap_or_default().to_owned()
        }
    };
    assert_eq!(run("add", Some("Bins out")).await, "the item was added");
    assert_eq!(
        run("reopen", Some("Bins out")).await,
        "nothing to put back: no item ticked off has this text"
    );
    assert_eq!(
        run("mark_done", Some("bins out")).await,
        "the item was ticked off"
    );
    assert_eq!(
        run("reopen", Some("Bins out")).await,
        "the item was put back to do"
    );
    assert_eq!(
        run("mark_done", Some("Bins out")).await,
        "the item was ticked off"
    );
    assert_eq!(run("add", Some("Bins out")).await, "the item was brought back");
    assert_eq!(run("remove", Some("Bins out")).await, "the item was removed");
    assert_eq!(
        run("remove", Some("Bins out")).await,
        "nothing to remove: no item has this text"
    );
    assert_eq!(run("add", Some("Dishes")).await, "the item was added");
    assert_eq!(run("mark_done", Some("Dishes")).await, "the item was ticked off");
    assert_eq!(
        run("clear_done", None).await,
        "1 items that were done were removed"
    );
    assert_eq!(run("clear_done", None).await, "nothing was done");
    assert_eq!(run("add", Some("dishes")).await, "the item was brought back");
    let mut args = BTreeMap::new();
    args.insert("text".to_owned(), Data::Text("x".into()));
    let e = super::command(c, &who, &list, "main", "list", "shuffle", args, Cause::system())
        .await
        .unwrap_err();
    assert_eq!(e.code, "unsupported_command");
    let e = super::command(
        c,
        &who,
        &list,
        "main",
        "list",
        "remove",
        BTreeMap::new(),
        Cause::system(),
    )
    .await
    .unwrap_err();
    assert_eq!(e.field.as_deref(), Some("/args/text"));
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(texts(&r.json), vec![("Dishes".to_owned(), false)]);
}

#[tokio::test]
async fn what_is_done_folds_away_after_a_week() {
    let (h, s, list) = with_list("Shopping", None).await;
    let c = &h.core;
    let mut ids = Vec::new();
    for t in ["Milk", "Bread", "Eggs"] {
        ids.push(
            add(c, &s, &list, json!({ "text": t })).await.json["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    // Bread ticked off now stays; Milk, ticked off a week ago, is folded away
    // by the task.
    patch(c, &s, &list, &ids[1], json!({ "done": true })).await;
    let week = format_rfc3339(now_ms() - FOLD_AFTER - SECOND);
    patch(c, &s, &list, &ids[0], json!({ "done": true, "at": week })).await;
    let mut folded = false;
    for _ in 0..40 {
        if !lock(&c.lists).items[&list].iter().any(|i| i.text == "Milk") {
            folded = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(folded, "Milk folded away");
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(
        texts(&r.json),
        vec![("Bread".to_owned(), true), ("Eggs".to_owned(), false)]
    );
    assert_eq!(remembered_rows(c, &s, &list).await, vec![("Milk".to_owned(), 1)]);
    // What is left: nothing older than a week.
    let (gone, _) = take_off(c, &list, Which::Old(now_ms())).await.unwrap();
    assert!(gone.is_empty());
}

#[tokio::test]
async fn a_removed_list_takes_what_it_remembers() {
    let (h, s, list) = with_list("Shopping", None).await;
    let c = &h.core;
    let milk = add(c, &s, &list, json!({ "text": "Milk" })).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    patch(c, &s, &list, &milk, json!({ "done": true })).await;
    req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    let r = req(c, &s, "DELETE", &format!("/devices/{list}"), None).await;
    assert!(r.status.is_success(), "{}", r.json);
    // Its rows go with it, written by the writer thread in turn.
    let n: i64 = c
        .db
        .call(|d| {
            d.home
                .query_row(
                    "SELECT (SELECT count(*) FROM list) + (SELECT count(*) FROM list_remembered) + (SELECT count(*) FROM list_item)",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn a_hidden_list_says_so_and_one_shown_again_does_not() {
    let (h, s, list) = with_list("Old jobs", Some("todo")).await;
    let c = &h.core;
    let hidden = |v: &Json| v.get("hidden").cloned();
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(hidden(&r.json), None, "left out while it is shown: {}", r.json);
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/devices/{list}"),
        Some(json!({ "hidden": true })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = req(c, &s, "GET", "/lists", None).await;
    assert_eq!(hidden(&r.json[0]), Some(json!(true)), "{}", r.json);
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(hidden(&r.json), Some(json!(true)), "{}", r.json);
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/devices/{list}"),
        Some(json!({ "hidden": false })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = req(c, &s, "GET", "/lists", None).await;
    assert_eq!(hidden(&r.json[0]), None, "{}", r.json);
}
