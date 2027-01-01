//! Shopping lists: a quantity, a section and whom an item is for, kept with
//! what the list remembers; a list's sections and their checks; a trip to
//! the shops, who hears of it and how it ends; what a package carries.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::now_ms;
use homesm_base::{Cause, CauseBy, Data};
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

/// A home with Amy (an administrator), Bo (who may control) and a shopping list.
async fn with_shop() -> (crate::api::tests::Home, String, String, String) {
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
    let r = req(&h.core, &s, "POST", "/lists", Some(json!({ "name": "Shopping" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let id = r.json["id"].as_str().unwrap().to_owned();
    (h, s, bo, id)
}

async fn add(c: &Arc<Core>, s: &str, list: &str, body: Json) -> Answer {
    req(c, s, "POST", &format!("/lists/{list}/items"), Some(body)).await
}

fn notes_for(c: &Core, person: &str) -> Vec<String> {
    lock(&c.notifications)
        .iter()
        .filter(|n| n.person == person)
        .map(|n| n.body["message"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn last_event(c: &Core, list: &str) -> Json {
    lock(&c.model).devices[list]
        .last_events
        .get("main")
        .cloned()
        .unwrap_or(Json::Null)
}

#[tokio::test]
async fn a_quantity_a_section_and_whom_it_is_for_are_kept_and_remembered() {
    let (h, s, _, list) = with_shop().await;
    let c = &h.core;
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Flour", "quantity": " 2  kg ", "section": "pantry", "for": ["u_bo"] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["quantity"], "2 kg");
    assert_eq!(r.json["section"], "pantry");
    assert_eq!(r.json["for"], json!(["u_bo"]));
    let flour = r.json["id"].as_str().unwrap().to_owned();
    // An item without them costs one pointer.
    let r = add(c, &s, &list, json!({ "text": "Milk" })).await;
    let milk = r.json["id"].as_str().unwrap().to_owned();
    assert!(r.json.get("quantity").is_none() && r.json.get("section").is_none());
    assert!(
        lock(&c.lists).items[&list]
            .iter()
            .find(|i| i.id == milk)
            .unwrap()
            .more
            .shop
            .is_none()
    );
    // Checked: at most 20 characters, a section of the list's, people of the home.
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Rice", "quantity": "x".repeat(21) }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/quantity", "{}", r.json);
    let r = add(c, &s, &list, json!({ "text": "Rice", "section": "garage" })).await;
    assert_eq!(r.json["error"]["field"], "/section", "{}", r.json);
    let r = add(c, &s, &list, json!({ "text": "Rice", "for": ["u_nobody"] })).await;
    assert_eq!(r.json["error"]["field"], "/for/0", "{}", r.json);
    // Changed, and removed with null.
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{list}/items/{milk}"),
        Some(json!({ "quantity": "3", "section": "dairy" })),
    )
    .await;
    assert_eq!(
        (r.json["quantity"].as_str(), r.json["section"].as_str()),
        (Some("3"), Some("dairy"))
    );
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{list}/items/{flour}"),
        Some(json!({ "quantity": null, "for": null })),
    )
    .await;
    assert!(
        r.json.get("quantity").is_none() && r.json.get("for").is_none(),
        "{}",
        r.json
    );
    assert_eq!(r.json["section"], "pantry");
    // Ticked off and removed: the list remembers the section and the quantity.
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{list}/items/{milk}"),
        Some(json!({ "done": true })),
    )
    .await;
    req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    let r = req(c, &s, "GET", &format!("/lists/{list}/remembered"), None).await;
    assert_eq!(
        r.json,
        json!([{ "text": "Milk", "uses": 1, "last": r.json[0]["last"], "section": "dairy", "quantity": "3" }])
    );
    // Brought back with them, unless others are given.
    let r = add(c, &s, &list, json!({ "text": "milk" })).await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(
        (r.json["quantity"].as_str(), r.json["section"].as_str()),
        (Some("3"), Some("dairy"))
    );
    let milk = r.json["id"].as_str().unwrap().to_owned();
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{list}/items/{milk}"),
        Some(json!({ "done": true })),
    )
    .await;
    req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    let r = add(
        c,
        &s,
        &list,
        json!({ "text": "Milk", "quantity": "1 l", "section": null }),
    )
    .await;
    assert_eq!(r.json["quantity"], "1 l");
    assert!(r.json.get("section").is_none(), "null: in none");
    // Ticked off and typed again: back to do with the quantity given.
    let milk = r.json["id"].as_str().unwrap().to_owned();
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{list}/items/{milk}"),
        Some(json!({ "done": true })),
    )
    .await;
    let r = add(c, &s, &list, json!({ "text": "MILK", "quantity": "2 l" })).await;
    assert_eq!(
        (r.status, r.json["quantity"].as_str()),
        (StatusCode::OK, Some("2 l"))
    );
    // A rule adds with a quantity.
    let mut args = BTreeMap::new();
    args.insert("text".to_owned(), Data::Text("Batteries".into()));
    args.insert("quantity".to_owned(), Data::Text("4×".into()));
    super::super::command(
        c,
        &crate::commands::Who::home("p_home"),
        &list,
        "main",
        "list",
        "add",
        args,
        Cause::new(CauseBy::Rule, "battery_low"),
    )
    .await
    .unwrap();
    assert!(
        lock(&c.lists).items[&list]
            .iter()
            .any(|i| i.text == "Batteries" && fields(&i.more).quantity.as_deref() == Some("4×"))
    );
}

fn usual() -> Vec<Json> {
    standard()
        .iter()
        .map(|s| json!({ "id": s.id, "icon": s.icon, "color": s.color }))
        .collect()
}

#[tokio::test]
async fn a_list_has_the_usual_sections_until_it_changes_them() {
    let (h, s, bo, list) = with_shop().await;
    let c = &h.core;
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(r.json["sections"].as_array().unwrap().len(), 12);
    assert_eq!(
        r.json["sections"][0],
        json!({ "id": "produce", "icon": "produce", "color": "green" })
    );
    let r = req(c, &s, "GET", "/lists", None).await;
    assert!(r.json[0].get("sections").is_none(), "not with every list");
    // Renamed, moved, one added, one left out: Bo may, he controls the list.
    let r = add(c, &s, &list, json!({ "text": "Dog food", "section": "pets" })).await;
    let dog = r.json["id"].as_str().unwrap().to_owned();
    req(
        c,
        &s,
        "PATCH",
        &format!("/lists/{list}/items/{dog}"),
        Some(json!({ "done": true })),
    )
    .await;
    req(c, &s, "POST", &format!("/lists/{list}/clear"), None).await;
    add(c, &s, &list, json!({ "text": "Cat food", "section": "pets" })).await;
    let mut mine: Vec<Json> = usual().into_iter().filter(|x| x["id"] != "pets").collect();
    mine.swap(0, 1);
    mine[0]["name"] = json!("Bäckerei");
    mine.push(json!({ "name": "Garden", "icon": "flower", "color": "green" }));
    let r = req(
        c,
        &bo,
        "PUT",
        &format!("/lists/{list}/sections"),
        Some(json!({ "sections": mine })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let sections = r.json["sections"].as_array().unwrap().clone();
    assert_eq!(sections.len(), 12);
    assert_eq!(
        (sections[0]["id"].as_str(), sections[0]["name"].as_str()),
        (Some("bakery"), Some("Bäckerei"))
    );
    let garden = sections[11]["id"].as_str().unwrap().to_owned();
    assert!(garden.starts_with("s_"), "{garden}");
    // The items and remembered rows of the section left out are in none.
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    let cat = r.json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["text"] == "Cat food")
        .unwrap()
        .clone();
    assert!(cat.get("section").is_none(), "{cat}");
    assert_eq!(r.json["sections"], json!(sections));
    let r = req(c, &s, "GET", &format!("/lists/{list}/remembered"), None).await;
    assert!(r.json[0].get("section").is_none(), "{}", r.json);
    let r = add(c, &s, &list, json!({ "text": "Seeds", "section": garden })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = add(c, &s, &list, json!({ "text": "Bones", "section": "pets" })).await;
    assert_eq!(r.json["error"]["field"], "/section");
    // Never two of one name; a section of the list's own needs one; icons and colours of their sets.
    let mut two = sections.clone();
    two.push(json!({ "name": " garden ", "icon": "tag", "color": "red" }));
    let r = req(
        c,
        &s,
        "PUT",
        &format!("/lists/{list}/sections"),
        Some(json!({ "sections": two })),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("name_taken")),
        "{}",
        r.json
    );
    for bad in [
        json!({ "icon": "tag", "color": "red" }),
        json!({ "name": "X", "icon": "rocket", "color": "red" }),
        json!({ "name": "X", "icon": "tag", "color": "mauve" }),
        json!({ "id": "garage", "name": "X", "icon": "tag", "color": "red" }),
    ] {
        let r = req(
            c,
            &s,
            "PUT",
            &format!("/lists/{list}/sections"),
            Some(json!({ "sections": [bad] })),
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad} {}", r.json);
    }
    let r = req(
        c,
        &s,
        "PUT",
        &format!("/lists/{list}/sections"),
        Some(json!({ "sections": vec![json!({ "name": "x", "icon": "tag", "color": "red" }); 31] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    // Kept in list.more, read when the core starts; the usual ones are kept as none.
    let stored: Option<String> = {
        let l2 = list.clone();
        c.db.call(move |dbs| {
            dbs.home
                .query_row("SELECT more FROM list WHERE device = ?1", params![l2], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
    };
    assert!(stored.unwrap().contains("Bäckerei"));
    let r = req(
        c,
        &s,
        "PUT",
        &format!("/lists/{list}/sections"),
        Some(json!({ "sections": usual() })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        !lock(&c.lists).shop.contains_key(&list),
        "the usual ones are not held"
    );
}

#[tokio::test]
async fn the_sections_follow_on_the_topic() {
    let (h, s, _, list) = with_shop().await;
    let c = &h.core;
    let mut rx = c.bus.subscribe();
    let mut mine = usual();
    mine.reverse();
    req(
        c,
        &s,
        "PUT",
        &format!("/lists/{list}/sections"),
        Some(json!({ "sections": mine })),
    )
    .await;
    let mut head = None;
    while let Ok(ev) = rx.try_recv() {
        if matches!(&ev.topic, Topic::List { device } if *device == list) && ev.data.is_object() {
            head = Some(ev.data.clone());
        }
    }
    let head = head.expect("the list without its items");
    assert_eq!(head["sections"][0]["id"], "pets");
    assert!(head.get("items").is_none());
}

#[tokio::test]
async fn a_trip_to_the_shops() {
    let (h, s, bo, list) = with_shop().await;
    let c = &h.core;
    person(&h.core, "cy", Rights::default()).await;
    lock(&c.model).people.get_mut("u_bo").unwrap().region.language = Some("de".into());
    let r = req(
        c,
        &s,
        "POST",
        &format!("/lists/{list}/trip"),
        Some(json!({ "tell": ["u_bo", "u_cy"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["trip"]["by"]["id"], "u_amy");
    assert_eq!(r.json["trip"]["tell"], json!(["u_bo"]), "Cy may not see the list");
    assert_eq!(last_event(c, &list)["event"], "trip_started");
    assert_eq!(last_event(c, &list)["data"]["by"], "u_amy");
    let told = notes_for(c, "u_bo");
    assert_eq!(told.len(), 1);
    assert!(
        told[0].starts_with("amy geht einkaufen"),
        "in Bo's language: {told:?}"
    );
    assert!(notes_for(c, "u_cy").is_empty());
    // Bo cannot start one of his own meanwhile.
    let r = req(c, &bo, "POST", &format!("/lists/{list}/trip"), Some(json!({}))).await;
    assert_eq!(
        (r.status, r.json["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("trip_running"))
    );
    // What Bo adds is told to Amy alone; what Amy adds to nobody.
    add(c, &bo, &list, json!({ "text": "Butter", "quantity": "250 g" })).await;
    add(c, &s, &list, json!({ "text": "Bread" })).await;
    assert_eq!(
        notes_for(c, "u_amy"),
        vec!["New on the list: Butter, 250 g (bo)".to_owned()]
    );
    assert_eq!(notes_for(c, "u_bo").len(), 1);
    // Ticking off the last item to do ends it.
    let items: Vec<String> = lock(&c.lists).items[&list].iter().map(|i| i.id.clone()).collect();
    for (n, id) in items.iter().enumerate() {
        req(
            c,
            &s,
            "PATCH",
            &format!("/lists/{list}/items/{id}"),
            Some(json!({ "done": true })),
        )
        .await;
        let still = lock(&c.lists)
            .shop
            .get(&list)
            .and_then(|x| x.trip.clone())
            .is_some();
        assert_eq!(still, n + 1 < items.len(), "after {} of {}", n + 1, items.len());
    }
    assert_eq!(last_event(c, &list)["event"], "trip_ended");
    assert!(
        last_event(c, &list)["data"].get("by").is_none(),
        "it ended by itself"
    );
    let r = req(c, &s, "GET", &format!("/lists/{list}"), None).await;
    assert!(r.json.get("trip").is_none());
    // Bo goes, and ends it himself; afterwards nobody is told of what is added.
    let r = req(
        c,
        &bo,
        "POST",
        &format!("/lists/{list}/trip"),
        Some(json!({ "tell": [] })),
    )
    .await;
    assert_eq!(r.json["trip"]["by"]["id"], "u_bo");
    let r = req(c, &bo, "DELETE", &format!("/lists/{list}/trip"), None).await;
    assert!(r.json.get("trip").is_none());
    assert_eq!(last_event(c, &list)["data"]["by"], "u_bo");
    add(c, &s, &list, json!({ "text": "Jam" })).await;
    assert_eq!(notes_for(c, "u_bo").len(), 1);
    // A trip ends by itself after 3 hours.
    req(c, &s, "POST", &format!("/lists/{list}/trip"), Some(json!({}))).await;
    end_trips_due(c, now_ms() + TRIP_FOR + 1).await;
    assert!(!lock(&c.lists).shop.contains_key(&list));
    // Only a shopping list goes shopping.
    let r = req(
        c,
        &s,
        "POST",
        "/lists",
        Some(json!({ "name": "Jobs", "kind": "todo" })),
    )
    .await;
    let jobs = r.json["id"].as_str().unwrap().to_owned();
    let r = req(c, &s, "POST", &format!("/lists/{jobs}/trip"), Some(json!({}))).await;
    assert_eq!(r.json["error"]["code"], "not_shopping");
}

#[test]
fn what_a_package_carries() {
    assert!(stored_ok(&json!({})));
    assert!(stored_ok(
        &json!({ "sections": [{ "id": "dairy", "icon": "milk", "color": "blue" }] })
    ));
    assert!(!stored_ok(
        &json!({ "sections": [{ "name": "No id", "icon": "milk", "color": "blue" }] })
    ));
    assert!(!stored_ok(
        &json!({ "sections": [{ "id": "s_a", "icon": "milk", "color": "blue" }] })
    ));
    assert!(!stored_ok(&json!([])));
    // A stored item without shopping fields has none; one with them, its box.
    let m: More = serde_json::from_str("{}").unwrap();
    assert!(m.shop.is_none());
    let m: More = serde_json::from_str(r#"{"shop":{"section":"dairy"}}"#).unwrap();
    assert_eq!(m.shop.unwrap().section.as_deref(), Some("dairy"));
}

/// An event's "I'm going shopping" (`family`) tells everyone who lives in
/// the home and sees the list, but the shopper and guests, with a button
/// that opens the list; each of them at most once an hour for one list,
/// whoever goes.
#[tokio::test]
async fn going_shopping_from_an_event_tells_the_family_once_an_hour() {
    let (h, s, bo, list) = with_shop().await;
    let c = &h.core;
    person(&h.core, "cy", Rights::default()).await;
    person(
        &h.core,
        "dee",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let r = req(
        c,
        &s,
        "PUT",
        "/people/u_dee/presence",
        Some(json!({ "role": "visitor", "tracking": false, "share": "household", "sources": [], "leave_delay": "PT2M" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    lock(&c.model).people.get_mut("u_bo").unwrap().region.language = Some("de".into());
    let go = |who: String| {
        let (c, list) = (c.clone(), list.clone());
        async move {
            let r = req(
                &c,
                &who,
                "POST",
                &format!("/lists/{list}/trip"),
                Some(json!({ "family": true })),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            r.json
        }
    };
    let trip = go(s.clone()).await;
    assert_eq!(trip["trip"]["tell"], json!(["u_bo"]), "{trip}");
    let told: Vec<Json> = lock(&c.notifications)
        .iter()
        .filter(|n| n.person == "u_bo")
        .map(|n| n.body.clone())
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        told[0]["message"],
        "amy geht einkaufen: Trag ein, was du brauchst"
    );
    assert_eq!(told[0]["actions"][0]["label"], "Liste öffnen");
    assert_eq!(told[0]["actions"][0]["link"], json!(format!("/lists/{list}")));
    for nobody in ["u_amy", "u_cy", "u_dee"] {
        assert!(notes_for(c, nobody).is_empty(), "{nobody}");
    }
    // Again within the hour: Bo is not told twice.
    req(c, &s, "DELETE", &format!("/lists/{list}/trip"), None).await;
    go(s.clone()).await;
    assert_eq!(notes_for(c, "u_bo").len(), 1);
    // Bo goes: Amy, who was not told yet, is.
    req(c, &s, "DELETE", &format!("/lists/{list}/trip"), None).await;
    go(bo.clone()).await;
    assert_eq!(
        notes_for(c, "u_amy"),
        vec!["bo is going shopping: add what you need".to_owned()]
    );
    // An hour later Bo hears of it again.
    req(c, &bo, "DELETE", &format!("/lists/{list}/trip"), None).await;
    for t in lock(&c.lists).told.iter_mut() {
        t.2 -= FAMILY_AGAIN;
    }
    go(s.clone()).await;
    assert_eq!(notes_for(c, "u_bo").len(), 2);
}
