//! A list and the outside: quantities read as the add field reads them; a
//! shopping list written out as text and brought back in, with its
//! quantities and sections; a to-do list written out as iCalendar's to-dos
//! and brought in with its dates, repeats, people, notes, Important and
//! what was done; never twice, and the limits; and a chat's `/buy` and
//! `/list`, for one person's chat, a family's and nobody's.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::Data;
use homesm_protocol as proto;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{FIRST_HOME, Right, Rights};

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

async fn new_list(c: &Arc<Core>, s: &str, name: &str, kind: &str) -> String {
    let r = req(
        c,
        s,
        "POST",
        "/lists",
        Some(json!({ "name": name, "kind": kind })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["id"].as_str().unwrap().to_owned()
}

async fn items(c: &Arc<Core>, s: &str, list: &str) -> Vec<Json> {
    let r = req(c, s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json["items"].as_array().unwrap().clone()
}

fn find<'a>(items: &'a [Json], text: &str) -> &'a Json {
    items
        .iter()
        .find(|i| i["text"] == text)
        .unwrap_or_else(|| panic!("{text} in {items:?}"))
}

#[test]
fn quantities_are_read_as_the_add_field_reads_them() {
    let en = out_words("en");
    let units = units_of(&en);
    let read = |s: &str| read_quantity(s, &units);
    let q = |t: &str, q: &str| (t.to_owned(), Some(q.to_owned()));
    assert_eq!(read("2 kg flour"), q("flour", "2 kg"));
    assert_eq!(read("milk 2 l"), q("milk", "2 l"));
    assert_eq!(read("milk, 2 l"), q("milk", "2 l"));
    assert_eq!(read("Eggs 3×"), q("Eggs", "3×"));
    assert_eq!(read("x3 yoghurt"), q("yoghurt", "x3"));
    assert_eq!(read("500g butter"), q("butter", "500g"));
    assert_eq!(read("1,5 l Coke"), q("Coke", "1,5 l"));
    assert_eq!(read("apples 6"), q("apples", "6"));
    assert_eq!(read("2 bottles wine"), q("wine", "2 bottles"));
    // Nothing to read, and nothing left of the item: the words themselves.
    assert_eq!(read("Batteries (CR2032)"), ("Batteries (CR2032)".into(), None));
    assert_eq!(read("7up"), ("7up".into(), None));
    assert_eq!(read("2 l"), ("2 l".into(), None));
    assert!(is_quantity("2 l", &units) && !is_quantity("2 l milk", &units));
    // A language's own units.
    let de = out_words("de");
    assert_eq!(
        read_quantity("Milch 2 Flaschen", &units_of(&de)),
        q("Milch", "2 Flaschen")
    );
}

#[test]
fn lines_of_text_read_as_items() {
    let sections = shop::standard();
    let text = "\u{feff}Milchprodukte und Eier:\n- Milch, 2 l\n* [ ] Butter (250 g)\n[x] Joghurt\n\nBread and pastries:\n1. Bread\nUnknown aisle:\n• Coffee\n## Sonstiges\nBatteries\n";
    let (items, left_out) = read_text(text, true, &sections, "de");
    let got: Vec<(&str, Option<&str>, Option<&str>)> = items
        .iter()
        .map(|i| (i.text.as_str(), i.quantity.as_deref(), i.section.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            ("Milch", Some("2 l"), Some("dairy")),
            ("Butter", Some("250 g"), Some("dairy")),
            ("Bread", None, Some("bakery")),
            ("Coffee", None, None),
            ("Batteries", None, None),
        ]
    );
    assert_eq!(left_out, 1, "the line ticked off");
    // A to-do list reads no quantities and no sections.
    let (items, _) = read_text("Call the plumber 2\nTaxes:\nFile them", false, &sections, "en");
    assert_eq!(
        items
            .iter()
            .map(|i| (i.text.as_str(), i.quantity.is_none()))
            .collect::<Vec<_>>(),
        [("Call the plumber 2", true), ("File them", true)]
    );
}

#[tokio::test]
async fn a_shopping_list_written_out_as_text_comes_back_in() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let shop = new_list(c, &s, "Shopping", "shopping").await;
    for (text, quantity, section) in [
        ("Milk", Some("2 l"), Some("dairy")),
        ("Bread", None, Some("bakery")),
        ("Apples", Some("1 kg"), Some("produce")),
        ("Batteries", Some("4"), None),
    ] {
        let mut b = json!({ "text": text, "section": section });
        if let Some(q) = quantity {
            b["quantity"] = json!(q);
        }
        let r = req(c, &s, "POST", &format!("/lists/{shop}/items"), Some(b)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    let done = req(
        c,
        &s,
        "POST",
        &format!("/lists/{shop}/items"),
        Some(json!({ "text": "Salt" })),
    )
    .await;
    let salt = done.json["id"].as_str().unwrap().to_owned();
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{shop}/items/{salt}"),
        Some(json!({ "done": true })),
    )
    .await;
    let r = req(c, &s, "GET", &format!("/lists/{shop}/export"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    // In the shop's order, under the sections' names; what is done is not written.
    assert_eq!(
        r.text,
        "Fruit and vegetables:\nApples, 1 kg\n\nBread and pastries:\nBread\n\nDairy and eggs:\nMilk, 2 l\n\nOther:\nBatteries, 4\n"
    );
    // Brought into a list of its own: the same items, quantities and sections.
    let copy = new_list(c, &s, "Weekend market", "shopping").await;
    let b = req(
        c,
        &s,
        "POST",
        &format!("/lists/{copy}/import"),
        Some(json!({ "text": r.text })),
    )
    .await;
    assert_eq!(b.status, StatusCode::OK, "{}", b.json);
    assert_eq!(
        b.json,
        json!({ "format": "text", "added": 4, "back": 0, "already": 0, "left_out": 0 })
    );
    let got = items(c, &s, &copy).await;
    assert_eq!(find(&got, "Milk")["quantity"], "2 l");
    assert_eq!(find(&got, "Milk")["section"], "dairy");
    assert_eq!(find(&got, "Apples")["section"], "produce");
    assert_eq!(find(&got, "Batteries")["quantity"], "4");
    assert!(find(&got, "Batteries").get("section").is_none());
    assert_eq!(find(&got, "Bread")["added_by"]["id"], amy.as_str());
    // Brought in again, nothing twice; Salt, ticked off on the first list, is
    // brought back there.
    let again = req(
        c,
        &s,
        "POST",
        &format!("/lists/{shop}/import"),
        Some(json!({ "text": "Milk\nmilk\nSalt\nOlives" })),
    )
    .await;
    assert_eq!(
        again.json,
        json!({ "format": "text", "added": 1, "back": 1, "already": 2, "left_out": 0 })
    );
    let got = items(c, &s, &shop).await;
    assert_eq!(got.iter().filter(|i| i["text"] == "Milk").count(), 1);
    assert_eq!(find(&got, "Salt")["done"], false);
    // As a person reads it in their language, with a file name of its own.
    lock(&c.model).people.get_mut(&amy).unwrap().region.language = Some("de".into());
    let r = req(c, &s, "GET", &format!("/lists/{copy}/export?format=text"), None).await;
    assert!(
        r.text.starts_with("Obst und Gemüse:\nApples, 1 kg\n"),
        "{}",
        r.text
    );
    // The one rule of the language (api::language): the request's first
    // language HomeSM is shown in comes before the stored one, by its first
    // part; one HomeSM is not shown in leaves the stored one.
    let asked = |lang: &'static str| {
        let path = format!("/lists/{copy}/export?format=text");
        let s = s.clone();
        async move {
            call(
                c,
                As::Cookie(&s),
                None,
                "GET",
                &path,
                None,
                &[("accept-language", lang)],
            )
            .await
            .text
        }
    };
    let fr = asked("fr-FR,de;q=0.9").await;
    assert!(fr.starts_with("Fruits et légumes:\n"), "{fr}");
    let other = asked("tr-TR").await;
    assert!(other.starts_with("Obst und Gemüse:\n"), "{other}");
    let r = req(c, &s, "GET", &format!("/lists/{copy}/export?format=csv"), None).await;
    assert_eq!(r.json["error"]["field"], "/format", "{}", r.json);
    assert_eq!(
        disposition("Nákup na víkend", "txt"),
        "attachment; filename=\"Nkup na vkend.txt\"; filename*=UTF-8''N%C3%A1kup%20na%20v%C3%ADkend.txt"
    );
    assert_eq!(
        disposition("Покупки", "ics"),
        "attachment; filename=\"list.ics\"; filename*=UTF-8''%D0%9F%D0%BE%D0%BA%D1%83%D0%BF%D0%BA%D0%B8.ics"
    );
}

#[tokio::test]
async fn a_to_do_list_written_out_as_to_dos_comes_back_in() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let s = session(c, &amy);
    let jobs = new_list(c, &s, "Jobs", "todo").await;
    let add = |b: Json| {
        let s = s.clone();
        let jobs = jobs.clone();
        async move {
            let r = req(c, &s, "POST", &format!("/lists/{jobs}/items"), Some(b)).await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
            r.json["id"].as_str().unwrap().to_owned()
        }
    };
    add(json!({ "text": "Water the plants", "due": "2030-01-07", "repeat": { "rule": "FREQ=WEEKLY;BYDAY=MO" }, "for": [amy, bo], "important": true, "note": "Not the cactus\nIt bites" })).await;
    add(json!({ "text": "Call the plumber", "due": "2030-01-08T17:00:00Z" })).await;
    add(json!({ "text": "Descale the kettle", "due": "2030-01-09", "repeat": { "rule": "FREQ=WEEKLY;INTERVAL=2", "after_done": true } })).await;
    let taxes = add(json!({ "text": "File the taxes" })).await;
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{jobs}/items/{taxes}"),
        Some(json!({ "done": true })),
    )
    .await;
    let plants: String = items(c, &s, &jobs).await[0]["id"].as_str().unwrap().to_owned();
    // Amy's share of the plants is done.
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{jobs}/items/{plants}"),
        Some(json!({ "done": true })),
    )
    .await;
    let r = req(c, &s, "GET", &format!("/lists/{jobs}/export"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let ics = r.text.replace("\r\n ", "");
    assert!(
        ics.contains("BEGIN:VTODO") && ics.contains("SUMMARY:Water the plants"),
        "{ics}"
    );
    assert!(ics.contains("RRULE:FREQ=WEEKLY;BYDAY=MO\r\n"));
    assert!(ics.contains("DESCRIPTION:Not the cactus\\nIt bites\r\n"));
    assert!(ics.contains("PRIORITY:1\r\n"));
    assert!(ics.contains(&format!(
        "ATTENDEE;CN=\"amy\";CUTYPE=INDIVIDUAL;PARTSTAT=COMPLETED:urn:homesm:person:{amy}\r\n"
    )));
    assert!(ics.contains("DUE;TZID=Europe/London:20300108T170000\r\n"));
    assert!(ics.contains("X-HOMESM-AFTER-DONE:TRUE\r\n"));
    assert!(ics.contains("STATUS:COMPLETED\r\nCOMPLETED:"));
    // Brought into another list: the same items, ticked off as they were.
    let copy = new_list(c, &s, "Jobs at the cottage", "todo").await;
    let b = req(
        c,
        &s,
        "POST",
        &format!("/lists/{copy}/import"),
        Some(json!({ "text": r.text })),
    )
    .await;
    assert_eq!(
        b.json,
        json!({ "format": "ical", "added": 4, "back": 0, "already": 0, "left_out": 0 })
    );
    let got = items(c, &s, &copy).await;
    let p = find(&got, "Water the plants");
    assert_eq!(p["due"], "2030-01-07");
    assert_eq!(
        p["repeat"],
        json!({ "rule": "FREQ=WEEKLY;BYDAY=MO", "after_done": false })
    );
    assert_eq!(p["for"], json!([amy, bo]));
    assert_eq!(p["shares"][0]["person"], amy.as_str());
    assert_eq!(p["important"], true);
    assert_eq!(p["has_note"], true);
    let id = p["id"].as_str().unwrap();
    let one = req(c, &s, "GET", &format!("/lists/{copy}/items/{id}"), None).await;
    assert_eq!(one.json["note"], "Not the cactus\nIt bites");
    assert_eq!(find(&got, "Call the plumber")["due"], "2030-01-08T17:00:00.000Z");
    assert_eq!(find(&got, "Descale the kettle")["repeat"]["after_done"], true);
    assert_eq!(find(&got, "File the taxes")["done"], true);
    // Plain text into a to-do list: one item a line, no quantities.
    let b = req(
        c,
        &s,
        "POST",
        &format!("/lists/{copy}/import"),
        Some(json!({ "text": "Paint the fence 2\n- [ ] Fix the gate" })),
    )
    .await;
    assert_eq!(b.json["added"], 2, "{}", b.json);
    assert!(
        find(&items(c, &s, &copy).await, "Paint the fence 2")
            .get("quantity")
            .is_none()
    );
    // Someone who may only see the list neither brings in nor is refused a file.
    let cy = person(
        c,
        "cy",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    let sc = session(c, &cy);
    let r = req(
        c,
        &sc,
        "POST",
        &format!("/lists/{copy}/import"),
        Some(json!({ "text": "x" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = req(c, &sc, "GET", &format!("/lists/{copy}/export?format=text"), None).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn bringing_in_keeps_to_its_limits() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let shop = new_list(c, &s, "Shopping", "shopping").await;
    let big = "x".repeat(MAX_FILE + 1);
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{shop}/import"),
        Some(json!({ "text": big })),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/text", "{}", r.json);
    // 600 lines: the first 500 are read, and the list holds 500.
    let lines: String = (0..600).map(|i| format!("Item {i} for the week\n")).collect();
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{shop}/import"),
        Some(json!({ "text": lines })),
    )
    .await;
    assert_eq!(
        r.json,
        json!({ "format": "text", "added": 500, "back": 0, "already": 0, "left_out": 100 })
    );
    // "Item 7" reads as Item, 7 of them, as the add field reads it.
    let (one, _) = read_text("Item 7\nItem 8", true, &shop::standard(), "en");
    assert_eq!(
        (one[0].text.as_str(), one[0].quantity.as_deref()),
        ("Item", Some("7"))
    );
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{shop}/import"),
        Some(json!({ "text": "One more\nItem 1 for the week" })),
    )
    .await;
    assert_eq!(
        r.json,
        json!({ "format": "text", "added": 0, "back": 0, "already": 1, "left_out": 1 })
    );
    // A text longer than an item's is left out; a broken calendar is refused.
    let other = new_list(c, &s, "Jobs", "todo").await;
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{other}/import"),
        Some(json!({ "text": format!("{}\nShort", "y".repeat(201)) })),
    )
    .await;
    assert_eq!(
        (r.json["added"].as_u64(), r.json["left_out"].as_u64()),
        (Some(1), Some(1)),
        "{}",
        r.json
    );
    // The core held them in memory and on disk alike.
    let held = lock(&c.lists).items.get(&shop).map(Vec::len);
    assert_eq!(held, Some(500));
    let on_disk: i64 =
        c.db.call({
            let shop = shop.clone();
            move |dbs| {
                dbs.home
                    .query_row("SELECT count(*) FROM list_item WHERE list = ?1", [shop], |r| {
                        r.get(0)
                    })
                    .map_err(|e| e.to_string())
            }
        })
        .await
        .unwrap();
    assert_eq!(on_disk, 500);
}

// ------------------------------------------------------------------ a chat

fn add_chat(c: &Arc<Core>, id: &str) -> String {
    lock(&c.adding).hint("messages", id, FIRST_HOME);
    c.module_devices(
        "messages",
        vec![
            proto::Device::new(
                id.to_owned(),
                vec![proto::Identifier::new("vendor", format!("messages:{id}"))],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![
                        proto::PartCapability::new("messaging")
                            .with_features(&["buttons", "replies", "commands"]),
                    ],
                )],
            )
            .kind("message_channel"),
        ],
        false,
    );
    lock(&c.model).device_id_for("messages", id).cloned().unwrap()
}

async fn channel(c: &Arc<Core>, s: &str, person: &str, chats: &[&str]) {
    let channels: Vec<Json> = chats
        .iter()
        .map(|d| json!({ "device": d, "part": "main" }))
        .collect();
    let r = req(
        c,
        s,
        "PUT",
        &format!("/people/{person}/channels"),
        Some(json!({ "channels": channels })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
}

#[tokio::test]
async fn a_chat_buys_and_reads_the_main_list() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let own = add_chat(c, "telegram_amy");
    let family = add_chat(c, "telegram_family");
    let nobodys = add_chat(c, "telegram_nobody");
    // Bo sees the home, and the family's chat is his too.
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::See,
            devices: [(family.clone(), Right::Control)].into_iter().collect(),
            ..Rights::default()
        },
    )
    .await;
    let s = session(c, &amy);
    let sb = session(c, &bo);
    channel(c, &s, &amy, &[&own, &family]).await;
    channel(c, &sb, &bo, &[&family]).await;
    // No shopping list yet.
    let (_, text) = chat(c, &own, "buy", "milk").await;
    assert_eq!(text, "There is no shopping list here this chat may change.");
    let weekend = new_list(c, &s, "Weekend market", "shopping").await;
    let shop = new_list(c, &s, "Shopping", "shopping").await;
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{shop}"),
        Some(json!({ "default": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // In Amy's own chat, as the chat sends it: added to the main list, as Amy.
    let mut data = BTreeMap::new();
    data.insert("text".to_owned(), Data::Text("buy".into()));
    data.insert("args".to_owned(), Data::Text("milk 2 l\n3× eggs".into()));
    data.insert("by".to_owned(), Data::Text("Amy Brown (@amy_n)".into()));
    c.module_events(
        "messages",
        vec![proto::Event::new("telegram_amy", "main", "messaging", "command").data(data)],
    );
    let mut got = Vec::new();
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        got = items(c, &s, &shop).await;
        if got.len() == 2 {
            break;
        }
    }
    assert_eq!(find(&got, "milk")["quantity"], "2 l");
    assert_eq!(find(&got, "eggs")["quantity"], "3×");
    assert_eq!(find(&got, "milk")["added_by"]["id"], amy.as_str());
    assert!(items(c, &s, &weekend).await.is_empty());
    // Again: on the list already; and what is brought back.
    let eggs = find(&got, "eggs")["id"].as_str().unwrap().to_owned();
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{shop}/items/{eggs}"),
        Some(json!({ "done": true })),
    )
    .await;
    let (who, text) = chat(c, &own, "buy", "Milk\neggs\nbread").await;
    assert_eq!(who.as_deref(), Some(amy.as_str()));
    assert_eq!(
        text,
        "On Shopping: bread\nBack on Shopping: eggs, 3×\nAlready on Shopping: milk, 2 l"
    );
    // /list in Amy's language: what is to do on the main list.
    lock(&c.model).people.get_mut(&amy).unwrap().region.language = Some("it".into());
    let (_, text) = chat(c, &own, "list", "").await;
    assert_eq!(
        text,
        "Da fare nella lista «Shopping»: 3\n• milk, 2 l\n• eggs, 3×\n• bread"
    );
    // Another list by its name or its kind; one that is not there.
    let (_, text) = chat(c, &own, "list", "weekend").await;
    assert_eq!(text, "Niente da fare nella lista «Weekend market».");
    let jobs = new_list(c, &s, "Jobs", "todo").await;
    req(
        c,
        &s,
        "POST",
        &format!("/lists/{jobs}/items"),
        Some(json!({ "text": "Call the plumber" })),
    )
    .await;
    let (_, text) = chat(c, &own, "list", "Cose da fare").await;
    assert_eq!(text, "Da fare nella lista «Jobs»: 1\n• Call the plumber");
    let (_, text) = chat(c, &own, "list", "garden").await;
    assert_eq!(
        text,
        "Nessuna lista «garden». Liste: Weekend market, Shopping, Jobs."
    );
    // The family's chat: Amy and Bo's, in the home's language, by nobody in
    // particular; Amy may change the list, so the chat may.
    let (who, text) = chat(c, &family, "buy", "").await;
    assert_eq!(who, None);
    assert_eq!(
        text,
        "What to buy? Write it after the command, one a line: /buy milk 2 l"
    );
    let (_, text) = chat(c, &family, "buy", "olives").await;
    assert_eq!(text, "On Shopping: olives");
    assert!(
        find(&items(c, &s, &shop).await, "olives")
            .get("added_by")
            .is_none()
    );
    // Bo's chat alone may only see.
    channel(c, &s, &amy, &[&own]).await;
    let (who, text) = chat(c, &family, "buy", "cake").await;
    assert_eq!(who.as_deref(), Some(bo.as_str()));
    assert_eq!(text, "This chat may not change Shopping.");
    // A chat that is nobody's sees nothing.
    let (_, text) = chat(c, &nobodys, "list", "").await;
    assert_eq!(
        text,
        "This chat is nobody's channel in HomeSM, so it sees no lists."
    );
    // The words are the lists' in every chat: a routine may not take them.
    let r = req(
        c,
        &s,
        "PUT",
        &format!("/people/{amy}/commands"),
        Some(json!({ "commands": [{ "device": own, "command": "buy", "routine": "x" }] })),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/commands/0/command", "{}", r.json);
}

#[tokio::test]
async fn a_long_list_in_a_chat_says_how_many_more() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let own = add_chat(c, "telegram_amy");
    channel(c, &s, &amy, &[&own]).await;
    let shop = new_list(c, &s, "Shopping", "shopping").await;
    let lines: String = (0..40).map(|i| format!("Item {i} for the week\n")).collect();
    req(
        c,
        &s,
        "POST",
        &format!("/lists/{shop}/import"),
        Some(json!({ "text": lines })),
    )
    .await;
    let (_, text) = chat(c, &own, "list", "").await;
    assert!(
        text.starts_with("To do on Shopping: 40\n• Item 0 for the week\n"),
        "{text}"
    );
    assert!(
        text.ends_with("\n• Item 29 for the week\n… and 10 more"),
        "{text}"
    );
}
