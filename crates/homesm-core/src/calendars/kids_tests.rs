//! Lists in events, icons and stars, the Kids view's default, a child's
//! wish and a list's events, in a real core through the API (api.md,
//! "Calendars": icons, stars and lists).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{HOUR, format_rfc3339, now_ms};
use serde_json::{Value as Json, json};

use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

/// Amy (an administrator), Ben (who sees the Family calendar and the
/// shopping list, not Amy's errands), Mia (a child of the home), the Family
/// calendar, the lists Shopping and Amy's errands, and a third and a fourth
/// list everyone sees.
struct Family {
    c: Arc<Core>,
    amy: String,
    ben: String,
    mia: String,
    family: String,
    shopping: String,
    errands: String,
    packing: String,
    school: String,
}

async fn family() -> Family {
    let h = home().await;
    let c = h.core.clone();
    crate::groups::settle(&c).await.unwrap();
    let a = person(&c, "amy", Rights::administrator()).await;
    let amy = session(&c, &a);
    let made = |name: &'static str, kind: &'static str| {
        let (c, amy) = (c.clone(), amy.clone());
        async move {
            let r = req(
                &c,
                &amy,
                "POST",
                "/lists",
                Some(json!({ "name": name, "kind": kind })),
            )
            .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
            r.json["id"].as_str().unwrap().to_owned()
        }
    };
    let shopping = made("Shopping", "shopping").await;
    let errands = made("Amy's errands", "todo").await;
    let packing = made("Packing", "todo").await;
    let school = made("School things", "todo").await;
    let r = req(&c, &amy, "POST", "/calendars", Some(json!({ "name": "Family" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let fam = r.json["id"].as_str().unwrap().to_owned();
    // Ben: the Family calendar and every list but Amy's errands.
    let devices: BTreeMap<String, Right> = [&fam, &shopping, &packing, &school]
        .into_iter()
        .map(|d| (d.clone(), Right::Control))
        .collect();
    let b = person(
        &c,
        "ben",
        Rights {
            home: Right::None,
            devices,
            ..Rights::default()
        },
    )
    .await;
    let m = person(&c, "mia", Rights::default()).await;
    let r = req(
        &c,
        &amy,
        "PATCH",
        &format!("/people/{m}"),
        Some(json!({ "groups": ["g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    Family {
        ben: session(&c, &b),
        mia: session(&c, &m),
        c,
        amy,
        family: fam,
        shopping,
        errands,
        packing,
        school,
    }
}

fn at(t: i64) -> String {
    format_rfc3339(t)
}

#[tokio::test]
async fn lists_icons_and_stars_follow_the_title_and_the_lists_rights() {
    let f = family().await;
    let c = &f.c;
    let starts = now_ms() + 2 * HOUR;
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(
            json!({ "title": "Go to the store", "starts": at(starts), "ends": at(starts + HOUR),
            "icon": "🛒", "star": true, "lists": [f.shopping, f.errands] }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let ev = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json["lists"], json!([f.shopping, f.errands]));
    assert_eq!(r.json["icon"], "🛒");
    assert_eq!(r.json["star"], true);

    // Ben sees the icon, the star and the list he may see; Amy's errands is not there.
    let one = format!("/calendars/{}/events/{ev}", f.family);
    let r = req(c, &f.ben, "GET", &one, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["lists"], json!([f.shopping]), "{}", r.json);
    assert_eq!(r.json["icon"], "🛒");
    let week = format!(
        "/calendar/items?from={}&to={}",
        at(now_ms() - HOUR).replace('+', "%2B"),
        at(now_ms() + 48 * HOUR).replace('+', "%2B")
    );
    let r = req(c, &f.ben, "GET", &week, None).await;
    let item = r.json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["event"] == json!(ev))
        .unwrap()
        .clone();
    assert_eq!(item["lists"], json!([f.shopping]));
    assert!(!r.json.to_string().contains(&f.errands), "{}", r.json);

    // Ben changes the links he sees: Amy's errands stays.
    let r = req(
        c,
        &f.ben,
        "PATCH",
        &one,
        Some(json!({ "lists": [f.shopping, f.packing] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["lists"], json!([f.shopping, f.packing]));
    let r = req(c, &f.amy, "GET", &one, None).await;
    let mut all: Vec<String> = serde_json::from_value(r.json["lists"].clone()).unwrap();
    all.sort();
    let mut want = vec![f.shopping.clone(), f.errands.clone(), f.packing.clone()];
    want.sort();
    assert_eq!(all, want);
    // A fourth link is refused, naming none: the 3 count the one he cannot see.
    let r = req(
        c,
        &f.ben,
        "PATCH",
        &one,
        Some(json!({ "lists": [f.shopping, f.packing, f.school] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert_eq!(
        r.json["error"]["message"], "This event already has 3 lists",
        "{}",
        r.json
    );
    assert!(!r.json.to_string().contains(&f.errands));
    // A list he may not see cannot be linked by him.
    let r = req(c, &f.ben, "PATCH", &one, Some(json!({ "lists": [f.errands] }))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    // One occurrence takes none of them.
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("{one}?occurrence={ev}&scope=this"),
        Some(json!({ "star": false })),
    )
    .await;
    assert!(
        r.status.is_success() || r.status == StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        r.json
    );

    // A list's events: Ben sees the event on Shopping, not Amy's errands at all.
    let r = req(
        c,
        &f.ben,
        "GET",
        &format!("/calendar/linked/{}", f.shopping),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["items"][0]["title"], "Go to the store", "{}", r.json);
    let r = req(c, &f.ben, "GET", &format!("/calendar/linked/{}", f.errands), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    let r = req(c, &f.amy, "GET", &format!("/calendar/linked/{}", f.errands), None).await;
    assert_eq!(r.json["items"].as_array().unwrap().len(), 1, "{}", r.json);

    // Private: Ben sees it busy, with no icon, star or lists.
    let r = req(c, &f.amy, "PATCH", &one, Some(json!({ "private": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &f.ben, "GET", &one, None).await;
    assert_eq!(r.json["detail"], "busy", "{}", r.json);
    for k in ["icon", "star", "lists"] {
        assert!(r.json.get(k).is_none(), "{k} at busy: {}", r.json);
    }
    let r = req(
        c,
        &f.ben,
        "GET",
        &format!("/calendar/linked/{}", f.shopping),
        None,
    )
    .await;
    assert_eq!(r.json["items"], json!([]), "{}", r.json);

    // Never in the calendar's file.
    let r = req(
        c,
        &f.amy,
        "GET",
        &format!("/calendars/{}/calendar.ics", f.family),
        None,
    )
    .await;
    assert!(
        !r.text.contains("🛒") && !r.text.contains(&f.shopping),
        "{}",
        r.text
    );
}

/// A set keeps whom it hides and that it shows nothing, on every device of
/// the person; one saved before either is answered as it was.
#[tokio::test]
async fn a_set_keeps_the_people_it_hides_and_that_it_shows_nothing() {
    let f = family().await;
    let c = &f.c;
    let put = async |sets: Json| {
        let v = json!({ "format": 1, "sets": sets });
        req(c, &f.amy, "PUT", "/calendar/view", Some(v)).await
    };
    let sets = json!([
        { "id": "family", "name": "Family", "calendars": [] },
        { "id": "me", "name": "Me", "calendars": [], "people": ["u_amy"] },
        { "id": "no_ben", "name": "Without Ben", "calendars": [], "without": ["u_ben"] },
        { "id": "one", "name": "One", "calendars": [f.family], "without": ["u_ben", "u_mia"], "nothing": false },
        { "id": "none", "name": "Nothing", "calendars": [], "nothing": true },
    ]);
    let r = put(sets.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &f.amy, "GET", "/calendar/view", None).await;
    assert_eq!(r.json["sets"], sets, "{}", r.json);

    // Someone who is not of the home is left out, never in the way.
    let r = put(json!([{ "id": "x", "name": "X", "calendars": [], "without": ["u_gone", "u_ben"] }])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["sets"][0]["without"], json!(["u_ben"]), "{}", r.json);
    lock(&c.model).people.remove("u_ben");
    let r = req(c, &f.amy, "GET", "/calendar/view", None).await;
    assert_eq!(r.json["sets"][0]["without"], json!([]), "{}", r.json);

    // What a set cannot say.
    for (set, at) in [
        (json!({ "calendars": [], "without": "u_mia" }), "/sets/0/without"),
        (json!({ "calendars": [], "without": [1] }), "/sets/0/without"),
        (
            json!({ "calendars": [], "without": vec!["u_mia"; 21] }),
            "/sets/0/without",
        ),
        (json!({ "calendars": [], "nothing": "yes" }), "/sets/0/nothing"),
        (
            json!({ "calendars": [f.family], "nothing": true }),
            "/sets/0/nothing",
        ),
        (
            json!({ "calendars": [], "people": ["u_mia"], "nothing": true }),
            "/sets/0/nothing",
        ),
    ] {
        let mut set = set;
        set["id"] = json!("x");
        set["name"] = json!("X");
        let r = put(json!([set.clone()])).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{set}: {}", r.json);
        assert!(r.text.contains(at), "{set}: {}", r.text);
    }
}

/// A person who left the home is dropped from a view's sets when it is read
/// and when it is saved, and a set that named only them shows nothing, not
/// every calendar.
#[tokio::test]
async fn a_view_drops_a_person_who_left_and_never_shows_everything_for_it() {
    let f = family().await;
    let c = &f.c;
    let view = json!({ "format": 1, "sets": [
        { "id": "family", "name": "Family", "calendars": [] },
        { "id": "ben", "name": "Ben", "calendars": [], "people": ["u_ben"] },
        { "id": "two", "name": "Ben and Mia", "calendars": [], "people": ["u_ben", "u_mia"], "without": ["u_ben"] },
        { "id": "more", "name": "More", "calendars": [f.family], "people": ["u_ben"], "nothing": false },
    ] });
    let r = req(c, &f.amy, "PUT", "/calendar/view", Some(view.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["sets"], view["sets"], "nobody left yet");
    crate::api::remove_person(c, "u_ben", None).await.unwrap();
    let after = json!([
        { "id": "family", "name": "Family", "calendars": [] },
        { "id": "ben", "name": "Ben", "calendars": [], "people": [], "nothing": true },
        { "id": "two", "name": "Ben and Mia", "calendars": [], "people": ["u_mia"], "without": [] },
        { "id": "more", "name": "More", "calendars": [f.family], "people": [], "nothing": false },
    ]);
    let r = req(c, &f.amy, "GET", "/calendar/view", None).await;
    assert_eq!(r.json["sets"], after, "read: {}", r.json);
    // A page that still names him saves its new last view.
    let mut view = view;
    view["last"] = json!({ "set": "ben" });
    let r = req(c, &f.amy, "PUT", "/calendar/view", Some(view)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["sets"], after, "saved: {}", r.json);
    let r = req(c, &f.amy, "GET", "/calendar/view", None).await;
    assert_eq!(r.json["sets"], after, "{}", r.json);
    assert_eq!(r.json["last"], json!({ "set": "ben" }), "{}", r.json);
    // What is no list of people is still refused.
    for (people, at) in [(json!([1]), "/sets/0/people"), (json!("u_mia"), "/sets/0/people")] {
        let v =
            json!({ "format": 1, "sets": [{ "id": "x", "name": "X", "calendars": [], "people": people }] });
        let r = req(c, &f.amy, "PUT", "/calendar/view", Some(v)).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
        assert!(r.text.contains(at), "{}", r.text);
    }
}

/// The same with a calendar that was removed.
#[tokio::test]
async fn a_view_of_a_removed_calendar_alone_shows_nothing_not_everything() {
    let f = family().await;
    let c = &f.c;
    let r = req(c, &f.amy, "POST", "/calendars", Some(json!({ "name": "Club" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let club = r.json["id"].as_str().unwrap().to_owned();
    let view = json!({ "format": 1, "sets": [
        { "id": "club", "name": "Club", "calendars": [club] },
        { "id": "both", "name": "Both", "calendars": [club, f.family] },
        { "id": "mia", "name": "Mia", "calendars": [club], "people": ["u_mia"] },
        { "id": "family", "name": "Family", "calendars": [] },
    ] });
    let r = req(c, &f.amy, "PUT", "/calendar/view", Some(view.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["sets"], view["sets"], "{}", r.json);
    let r = req(c, &f.amy, "DELETE", &format!("/devices/{club}"), None).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    let after = json!([
        { "id": "club", "name": "Club", "calendars": [], "nothing": true },
        { "id": "both", "name": "Both", "calendars": [f.family] },
        { "id": "mia", "name": "Mia", "calendars": [], "people": ["u_mia"] },
        { "id": "family", "name": "Family", "calendars": [] },
    ]);
    let r = req(c, &f.amy, "GET", "/calendar/view", None).await;
    assert_eq!(r.json["sets"], after, "read: {}", r.json);
    let r = req(c, &f.amy, "PUT", "/calendar/view", Some(view)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["sets"], after, "saved: {}", r.json);
}

#[tokio::test]
async fn a_child_starts_in_the_kids_view_changes_no_events_and_sends_wishes() {
    let f = family().await;
    let c = &f.c;
    // The default: on for a child, off for anyone else.
    let r = req(c, &f.mia, "GET", "/calendar/view", None).await;
    assert_eq!(r.json["settings"]["kids"], true, "{}", r.json);
    let r = req(c, &f.amy, "GET", "/calendar/view", None).await;
    assert_eq!(r.json["settings"]["kids"], false, "{}", r.json);

    // Mia sees the Family calendar, but changes no events.
    let starts = now_ms() + 3 * HOUR;
    let r = req(
        c,
        &f.mia,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(json!({ "title": "Zoo", "starts": at(starts) })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(json!({ "title": "Swimming", "starts": at(starts), "people": ["u_mia"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(
        c,
        &f.mia,
        "GET",
        &format!(
            "/calendars/{}/events/{}",
            f.family,
            r.json["id"].as_str().unwrap()
        ),
        None,
    )
    .await;
    assert_eq!(r.json["can"], json!([]), "{}", r.json);

    // Before she sends it, the Send button learns whom it goes to, as the
    // answer will say it, and nothing is sent.
    let ask = format!("/calendar/wish?calendar={}", f.family);
    let r = req(c, &f.mia, "GET", &ask, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json, json!({ "count": 2, "to": [], "others": 2 }), "{}", r.json);
    assert!(
        !lock(&c.notifications)
            .iter()
            .any(|n| n.body["actions"][0]["id"] == "make"),
        "asking sends nothing"
    );
    // Amy, who lives here, learns that Ben would get hers.
    let r = req(c, &f.amy, "GET", &ask, None).await;
    assert_eq!(r.json, json!({ "count": 1, "to": ["u_ben"] }), "{}", r.json);
    let r = req(c, &f.mia, "GET", "/calendar/wish?calendar=d_gone", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);

    // Her wish goes to Amy and Ben, who may change the calendar; one answer closes it for both.
    let r = req(
        c,
        &f.mia,
        "POST",
        "/calendar/wish",
        Some(json!({ "calendar": f.family, "title": "Zoo", "icon": "🦁" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Mia knows neither here (no calendar names them, and she sees nothing
    // of their presence): who got it is counted, not named.
    assert_eq!(r.json, json!({ "count": 2, "to": [], "others": 2 }), "{}", r.json);
    let notes: Vec<(String, String, Json)> = lock(&c.notifications)
        .iter()
        .filter(|n| n.body["actions"][0]["id"] == "make")
        .map(|n| (n.id.clone(), n.person.clone(), n.body.clone()))
        .collect();
    assert_eq!(notes.len(), 2);
    let amy_note = notes.iter().find(|n| n.1 == "u_amy").unwrap();
    assert_eq!(amy_note.2["message"], "mia wishes: 🦁 Zoo");
    let link = amy_note.2["actions"][0]["link"].as_str().unwrap();
    assert!(
        link.starts_with("/calendar/wish?wish=Zoo&for=u_mia&calendar="),
        "{link}"
    );
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/notifications/{}/answer", amy_note.0),
        Some(json!({ "action": "make" })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let ben_note = notes.iter().find(|n| n.1 == "u_ben").unwrap();
    let answered = lock(&c.notifications)
        .iter()
        .find(|n| n.id == ben_note.0)
        .and_then(|n| n.answered.clone());
    assert_eq!(answered.as_deref(), Some("make"));

    // At most 10 an hour.
    for _ in 0..9 {
        let r = req(
            c,
            &f.mia,
            "POST",
            "/calendar/wish",
            Some(json!({ "calendar": f.family, "title": "Pizza" })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let r = req(
        c,
        &f.mia,
        "POST",
        "/calendar/wish",
        Some(json!({ "calendar": f.family, "title": "Film" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json);
    // Asking whom one goes to counts against no limit.
    let r = req(c, &f.mia, "GET", &ask, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

#[tokio::test]
async fn a_reminder_says_what_is_left_on_the_lists_its_reader_sees() {
    let f = family().await;
    let c = &f.c;
    for t in ["Milk", "Bread"] {
        let r = req(
            c,
            &f.amy,
            "POST",
            &format!("/lists/{}/items", f.shopping),
            Some(json!({ "text": t })),
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
    }
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/lists/{}/items", f.errands),
        Some(json!({ "text": "Post office" })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let now = now_ms();
    let starts = (now + 30 * 60_000) / 60_000 * 60_000;
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(
            json!({ "title": "Go to the store", "starts": at(starts), "ends": at(starts + HOUR),
            "people": ["u_amy", "u_ben"], "reminders": [10], "lists": [f.shopping, f.errands] }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let due = starts - 10 * 60_000;
    crate::calendar_rules::send_reminders(c, crate::model::FIRST_HOME, due - 1, due).await;
    let said = |p: &str| -> Json {
        lock(&c.notifications)
            .iter()
            .find(|n| {
                n.person == p
                    && n.body["message"]
                        .as_str()
                        .is_some_and(|m| m.starts_with("Go to the store"))
            })
            .map(|n| n.body.clone())
            .unwrap_or(Json::Null)
    };
    let ben = said("u_ben");
    let m = ben["message"].as_str().unwrap();
    assert!(m.ends_with("· 2 things on Shopping"), "{m}");
    assert!(!m.contains("errands"), "{m}");
    assert_eq!(ben["actions"].as_array().unwrap().len(), 1);
    assert_eq!(ben["actions"][0]["link"], json!(format!("/lists/{}", f.shopping)));
    let amy = said("u_amy");
    assert!(
        amy["message"]
            .as_str()
            .unwrap()
            .contains("1 thing on Amy's errands"),
        "{amy}"
    );
}

#[tokio::test]
async fn a_rule_reads_the_lists_of_the_event_that_started_it() {
    let f = family().await;
    let c = &f.c;
    for t in ["Milk", "Bread"] {
        let r = req(
            c,
            &f.amy,
            "POST",
            &format!("/lists/{}/items", f.shopping),
            Some(json!({ "text": t })),
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
    }
    let reader = homesm_rules::calendar::Reader::person("u_ben");
    let nobody_saved = homesm_rules::calendar::Reader::default();
    let both = [f.shopping.clone(), f.errands.clone()];
    let said = crate::automation::with_home(c, crate::model::FIRST_HOME, |h| {
        (
            h.list_items(Some(&reader), std::slice::from_ref(&f.shopping)),
            h.list_items(Some(&reader), std::slice::from_ref(&f.errands)),
            h.list_items(Some(&nobody_saved), &both),
            h.list_items(None, &both),
            h.list_seen(Some("u_ben"), &f.errands),
            h.list_seen(Some("u_amy"), &f.errands),
            h.list_seen(None, &f.shopping),
            h.list_seen(None, &f.errands),
            h.list_seen(None, "d_nothing"),
        )
    });
    assert_eq!(said.0.map(|t| t.text).as_deref(), Some("Milk, Bread"));
    assert_eq!(said.1, None, "Ben may not see Amy's errands");
    let all = said.2.unwrap();
    assert_eq!(
        all.text, "Shopping: Milk, Bread",
        "a rule nobody saved reads every list"
    );
    assert_eq!(all.lists, both.to_vec(), "and says which it read");
    assert_eq!(said.3, None, "an evaluation without a reader reads no list");
    assert_eq!(
        (said.4, said.5, said.6, said.7, said.8),
        (Some(false), Some(true), Some(true), Some(false), None),
        "who sees a list: a person, everyone who lives here, no list"
    );
}

#[tokio::test]
async fn a_panels_own_person_is_marked_for_everyone() {
    let f = family().await;
    let c = &f.c;
    let k = person(
        c,
        "kitchen",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    let r = req(
        c,
        &f.amy,
        "POST",
        "/panels",
        Some(json!({ "name": "Kitchen", "start": "calendar", "calendar": { "view": "kids" }, "person": k })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["person"], json!(k));
    assert_eq!(r.json["calendar"]["view"], "kids");
    // The kitchen's person is marked a panel's (for whoever sees them), and nobody else is.
    let r = req(c, &f.amy, "GET", "/people", None).await;
    let people = r.json.as_array().unwrap();
    assert!(
        people.iter().any(|p| p["id"] == json!(k) && p["panel"] == true),
        "{}",
        r.json
    );
    assert!(
        people.iter().filter(|p| p["panel"] == true).count() == 1,
        "{}",
        r.json
    );
    // Someone who is not one of the home's is refused; null takes the person away.
    let pid = format!("/panels/{}", "pn_kitchen");
    let r = req(c, &f.amy, "PATCH", &pid, Some(json!({ "person": "u_nobody" }))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = req(c, &f.amy, "PATCH", &pid, Some(json!({ "person": null }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.get("person").is_none(), "{}", r.json);
    let r = req(c, &f.amy, "GET", "/people", None).await;
    assert!(!r.json.to_string().contains("\"panel\""), "{}", r.json);
}

/// The people a calendar names (Amy, its owner) go to those who live in the
/// home (Leo, at home and through Remote Link), to administrators (Vera, of
/// the inner circle) and to the home's wall panels (the hall's person, who
/// visits), with their pictures, never to a visitor
/// (Gina, a guest at home; Oma, of the inner circle, at home or through
/// Remote Link): their busy times read "Someone is busy" (owner's decision
/// 9). One rule says it for GET /people, a person's picture and who sees a
/// linked list fewer people see than the event (`list_readers`: names, or
/// how many), so the three never differ (manager's decision 6 of C11).
#[tokio::test]
async fn a_calendars_people_are_named_to_residents_and_panels_never_to_visitors() {
    let f = family().await;
    let c = &f.c;
    let see = || Rights {
        home: Right::See,
        ..Rights::default()
    };
    let leo = person(c, "leo", see()).await;
    let hall = person(c, "hall", see()).await;
    let gina = person(c, "gina", see()).await;
    let oma = person(c, "oma", see()).await;
    // Vera administers the home from elsewhere, of the inner circle: an
    // administrator sees the household, as its presence.
    let vera = person(c, "vera", Rights::administrator()).await;
    for (who, group) in [
        (&hall, "g_guests"),
        (&gina, "g_guests"),
        (&oma, "g_inner_circle"),
        (&vera, "g_inner_circle"),
    ] {
        let r = req(
            c,
            &f.amy,
            "PATCH",
            &format!("/people/{who}"),
            Some(json!({ "groups": [group] })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let r = req(
        c,
        &f.amy,
        "POST",
        "/panels",
        Some(json!({ "name": "Hall", "start": "calendar", "person": hall })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(
        c,
        &f.amy,
        "POST",
        "/calendars",
        Some(json!({ "name": "Amy's", "owner": "u_amy" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // An event of the Family calendar with Amy's errands, which Ben may not see.
    let starts = now_ms() + 2 * HOUR;
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(json!({ "title": "Post office", "starts": at(starts), "ends": at(starts + HOUR), "lists": [f.errands] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let event = format!(
        "/calendars/{}/events/{}",
        f.family,
        r.json["id"].as_str().unwrap()
    );
    let mut counted = 0;
    // Guests use the home only from its network; the others also come through the relay.
    const HOME: &str = "192.168.1.20";
    const AWAY: &str = "relay:203.0.113.7";
    let ask = |who: String, from: &'static str, path: String| {
        let c = c.clone();
        async move {
            call(
                &c,
                As::Cookie(&session(&c, &who)),
                Some(from),
                "GET",
                &path,
                None,
                &[],
            )
            .await
        }
    };
    for (who, from, named) in [
        (&leo, HOME, true),
        (&leo, AWAY, true),
        (&hall, HOME, true),
        (&gina, HOME, false),
        (&oma, HOME, false),
        (&oma, AWAY, false),
        (&vera, HOME, true),
    ] {
        let r = ask(who.clone(), from, "/people".into()).await;
        assert_eq!(r.status, StatusCode::OK, "{who} from {from}: {}", r.json);
        let amy = r
            .json
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "u_amy")
            .cloned();
        assert_eq!(amy.is_some(), named, "{who} from {from}: {}", r.json);
        // An administrator sees everyone whole; the others learn who she is.
        if let Some(amy) = amy.filter(|_| *who != vera) {
            assert_eq!(amy["name"], "amy", "{amy}");
            assert!(
                amy.get("presence").is_none() && amy.get("rights").is_none(),
                "never where she is: {amy}"
            );
        }
        let r = ask(who.clone(), from, "/people/u_amy/picture".into()).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        let known = if named {
            "no such picture"
        } else {
            "no such person"
        };
        assert!(r.text.contains(known), "{who} from {from}: {}", r.text);
        // Who else sees the errands: their names, or how many.
        let r = ask(who.clone(), from, event.clone()).await;
        if r.status != StatusCode::OK || r.json.get("list_readers").is_none() {
            assert!(!named, "{who} from {from}: {} {}", r.status, r.json);
            continue;
        }
        let readers = &r.json["list_readers"][&f.errands];
        let names = readers["names"].as_array().map_or(0, Vec::len);
        assert_eq!(names > 0, named, "{who} from {from}: {readers}");
        assert!(
            named || readers["others"].as_u64() > Some(0),
            "{who} from {from}: {readers}"
        );
        counted += usize::from(!named);
    }
    assert!(
        counted > 0,
        "a visitor who sees the event learns how many see the list"
    );
}

/// What the children call a person: set by the person and administrators,
/// at most 30 characters, given with the name to whoever learns it (Mia, a
/// child, through Amy's calendar) and never to a visitor; null takes it
/// away (owner's decision 10).
#[tokio::test]
async fn what_the_children_call_a_person_goes_with_the_name() {
    let f = family().await;
    let c = &f.c;
    let patch = |who: &str, person: &str, v: Json| {
        let (c, who, path) = (c.clone(), who.to_owned(), format!("/people/{person}"));
        async move { req(&c, &who, "PATCH", &path, Some(json!({ "kids_name": v }))).await }
    };
    let r = patch(&f.amy, "u_amy", json!("  Mum ")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["kids_name"], "Mum", "{}", r.json);
    assert_eq!(r.json["name"], "amy", "the name stays: {}", r.json);
    let r = patch(&f.ben, "u_ben", json!("Dad")).await;
    assert_eq!(r.status, StatusCode::OK, "their own: {}", r.json);
    let r = patch(&f.ben, "u_amy", json!("Amy")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "nobody else's: {}", r.json);
    let r = patch(&f.amy, "u_ben", json!("x".repeat(31))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert_eq!(r.json["error"]["field"], "/kids_name", "{}", r.json);
    let r = patch(&f.amy, "u_ben", json!(7)).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = req(
        c,
        &f.amy,
        "POST",
        "/calendars",
        Some(json!({ "name": "Amy's", "owner": "u_amy" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let gina = person(
        c,
        "gina",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/people/{gina}"),
        Some(json!({ "groups": ["g_guests"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let amy_for = |s: String, from: Option<&'static str>| {
        let c = c.clone();
        async move {
            let r = call(&c, As::Cookie(&s), from, "GET", "/people", None, &[]).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            r.json
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == "u_amy")
                .cloned()
        }
    };
    let amy = amy_for(f.mia.clone(), None).await.unwrap();
    assert_eq!(
        (&amy["name"], &amy["kids_name"]),
        (&json!("amy"), &json!("Mum")),
        "{amy}"
    );
    let gs = session(c, &gina);
    assert_eq!(
        amy_for(gs.clone(), Some("192.168.1.20")).await,
        None,
        "a guest learns neither"
    );
    // Null takes it away; the Kids view then says the name.
    let r = patch(&f.amy, "u_amy", Json::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.get("kids_name").is_none(), "{}", r.json);
    let amy = amy_for(f.mia.clone(), None).await.unwrap();
    assert!(amy.get("kids_name").is_none(), "{amy}");
    let r = patch(&f.amy, "u_ben", json!("")).await;
    assert!(
        r.json.get("kids_name").is_none(),
        "empty takes it away: {}",
        r.json
    );
}

/// A child's four wishes: the usual four until an administrator or one of
/// the child's parents (Ben, who may change the Family calendar) chooses
/// them; Mia reads her own and does not choose them, nor does Leo, who
/// lives here and only sees the home, nor Oma, of the inner circle, who may
/// change the home's calendars but does not live here, until she does
/// (manager's decision 2 of C11); a guest reads none; only a child has
/// wishes chosen; DELETE brings the usual four back (owner's decision 13).
#[tokio::test]
async fn a_childs_four_wishes_are_chosen_by_the_parents() {
    let f = family().await;
    let c = &f.c;
    let see = || Rights {
        home: Right::See,
        ..Rights::default()
    };
    let leo = session(c, &person(c, "leo", see()).await);
    let gina = person(c, "gina", see()).await;
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/people/{gina}"),
        Some(json!({ "groups": ["g_guests"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let path = "/people/u_mia/wishes";
    let r = req(c, &f.mia, "GET", path, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json, json!({ "writable": false }), "the usual four");
    let r = req(c, &f.ben, "GET", path, None).await;
    assert_eq!(r.json, json!({ "writable": true }), "Ben is a parent");
    let r = req(c, &leo, "GET", path, None).await;
    assert_eq!(r.json, json!({ "writable": false }), "{}", r.json);
    let four = json!({ "wishes": [
        { "icon": "🦁", "text": "Zoo" },
        { "icon": "🛝", "text": "Playground" },
        { "icon": "🍦", "text": "  Ice   cream " },
        { "icon": "👵", "text": "Visit Oma" },
    ] });
    for who in [&f.mia, &leo] {
        let r = req(c, who, "PUT", path, Some(four.clone())).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    }
    // Oma, of the inner circle, controls the home and its calendars, and
    // chooses no wishes; once she lives here, she does.
    let o = person(c, "oma", Rights::default()).await;
    let oma = session(c, &o);
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/people/{o}"),
        Some(json!({ "groups": ["g_inner_circle"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &oma, "GET", path, None).await;
    assert_ne!(r.json["writable"], true, "{}", r.json);
    for method in ["PUT", "DELETE"] {
        let r = req(c, &oma, method, path, (method == "PUT").then(|| four.clone())).await;
        assert!(
            matches!(r.status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "{method}: {} {}",
            r.status,
            r.json
        );
    }
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/people/{o}"),
        Some(json!({ "groups": [], "rights": { "home": "control" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &oma, "GET", path, None).await;
    assert_eq!(
        r.json,
        json!({ "writable": true }),
        "Oma lives here now: {}",
        r.json
    );
    let r = req(c, &f.ben, "PUT", path, Some(four.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["wishes"][2]["text"], "Ice cream", "{}", r.json);
    let r = req(c, &f.mia, "GET", path, None).await;
    assert_eq!(r.json["wishes"].as_array().map(Vec::len), Some(4), "{}", r.json);
    assert_eq!(r.json["wishes"][3], json!({ "icon": "👵", "text": "Visit Oma" }));
    assert_eq!(r.json["writable"], false, "{}", r.json);
    for (body, field) in [
        (json!({ "wishes": [{ "icon": "🦁", "text": "Zoo" }] }), "/wishes"),
        (
            json!({ "wishes": [
                { "icon": "🦁", "text": "Zoo" },
                { "icon": "🦁", "text": "x".repeat(31) },
                { "icon": "🦁", "text": "Zoo" },
                { "icon": "🦁", "text": "Zoo" },
            ] }),
            "/wishes/1/text",
        ),
        (
            json!({ "wishes": [
                { "icon": "🦁", "text": "Zoo" },
                { "icon": "🦁", "text": "Zoo" },
                { "icon": "two words", "text": "Zoo" },
                { "icon": "🦁", "text": "Zoo" },
            ] }),
            "/wishes/2/icon",
        ),
    ] {
        let r = req(c, &f.ben, "PUT", path, Some(body)).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
        assert_eq!(r.json["error"]["field"], field, "{}", r.json);
    }
    // Only a child has wishes chosen; a guest reads none.
    let r = req(c, &f.amy, "PUT", "/people/u_ben/wishes", Some(four.clone())).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let gs = session(c, &gina);
    let r = call(c, As::Cookie(&gs), Some("192.168.1.20"), "GET", path, None, &[]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    // The usual four again.
    let r = req(c, &f.ben, "DELETE", path, None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = req(c, &f.mia, "GET", path, None).await;
    assert_eq!(r.json, json!({ "writable": false }), "{}", r.json);
}

/// A child changes no events on any write path: the capability's command
/// (`POST /devices/{id}/command`, the path MCP's `send_command` and
/// `add_event` and rules take), nor as a rule's reader. A child's own
/// calendar (Leo, 14, made one) is theirs to write.
#[tokio::test]
async fn a_child_writes_on_no_path_but_to_a_calendar_of_their_own() {
    let f = family().await;
    let c = &f.c;
    let starts = at(now_ms() + 3 * HOUR);
    let cmd = |title: &str| {
        json!({ "part": "main", "capability": "calendar", "command": "add_event",
                "args": { "title": title, "starts": starts } })
    };
    // Mia: refused on the command path, and her rules may not write either.
    let r = req(
        c,
        &f.mia,
        "POST",
        &format!("/devices/{}/command", f.family),
        Some(cmd("Zoo")),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let mia_reader = homesm_rules::calendar::Reader::person("u_mia");
    let ben_reader = homesm_rules::calendar::Reader::person("u_ben");
    let (mia_writes, ben_writes) = crate::automation::with_home(c, crate::model::FIRST_HOME, |h| {
        (
            h.calendar_info(&mia_reader, &f.family).map(|i| i.writable),
            h.calendar_info(&ben_reader, &f.family).map(|i| i.writable),
        )
    });
    assert_eq!(
        mia_writes,
        Some(false),
        "MCP's add_event and her rules may not write"
    );
    assert_eq!(ben_writes, Some(true));
    // The same command as hers from a rule she would have saved goes nowhere either.
    let who = crate::commands::Who {
        person: Some("u_mia".into()),
        rights: Rights::default(),
        home: Some(crate::model::FIRST_HOME.into()),
        ignores_quiet_hours: false,
        by_hand: false,
        words: Vec::new(),
    };
    let r = crate::commands::command(
        c,
        &who,
        &f.family,
        "main",
        "calendar",
        "add_event",
        &serde_json::from_value(json!({ "title": "Zoo", "starts": starts })).unwrap(),
        5_000,
        homesm_base::Cause::new(homesm_base::CauseBy::Person, "u_mia"),
        None,
    )
    .await;
    assert_eq!(r.unwrap_err().code, "forbidden");
    // Ben, who may change the Family calendar, adds on the same path.
    let r = req(
        c,
        &f.ben,
        "POST",
        &format!("/devices/{}/command", f.family),
        Some(cmd("Swimming")),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);

    // Leo is in Young ones too, and has a calendar of his own.
    let l = person(
        c,
        "leo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let leo = crate::api::tests::session(c, &l);
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/people/{l}"),
        Some(json!({ "groups": ["g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(
        c,
        &leo,
        "POST",
        "/calendars",
        Some(json!({ "name": "Leo's", "owner": l })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let own = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json["writable"], true, "{}", r.json);
    let r = req(
        c,
        &leo,
        "POST",
        &format!("/calendars/{own}/events"),
        Some(json!({ "title": "Band practice", "starts": starts })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(
        c,
        &leo,
        "POST",
        &format!("/devices/{own}/command"),
        Some(cmd("Homework")),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    // The family's calendar stays a wish for him.
    let r = req(
        c,
        &leo,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(json!({ "title": "Party", "starts": starts })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
}

/// A removed list leaves the events that linked it: the other links can
/// still be changed, the dead one counts toward no limit, and it is gone
/// from the event's row.
#[tokio::test]
async fn a_removed_list_leaves_the_events_that_linked_it() {
    let f = family().await;
    let c = &f.c;
    let starts = now_ms() + 2 * HOUR;
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(json!({ "title": "Trip", "starts": at(starts), "lists": [f.shopping, f.packing, f.school] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let ev = r.json["id"].as_str().unwrap().to_owned();
    let one = format!("/calendars/{}/events/{ev}", f.family);
    let r = req(c, &f.amy, "DELETE", &format!("/devices/{}", f.packing), None).await;
    assert!(r.status.is_success(), "{}", r.json);
    // Unlinking another works, and a new one takes the dead one's place.
    let r = req(c, &f.amy, "PATCH", &one, Some(json!({ "lists": [f.school] }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["lists"], json!([f.school]), "{}", r.json);
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &one,
        Some(json!({ "lists": [f.school, f.shopping, f.errands] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // The row no longer names the removed list, also for an event nobody changed.
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(json!({ "title": "Pack", "starts": at(starts), "lists": [f.shopping] })),
    )
    .await;
    let other = r.json["id"].as_str().unwrap().to_owned();
    let r = req(c, &f.amy, "DELETE", &format!("/devices/{}", f.shopping), None).await;
    assert!(r.status.is_success(), "{}", r.json);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let (fam, ev2) = (f.family.clone(), other.clone());
    let rows =
        c.db.call(move |dbs| super::store::of_calendar(&dbs.home, &fam, None, false))
            .await
            .unwrap();
    let row = rows.iter().find(|r| r.event.uid == ev2).unwrap();
    assert!(row.marks.lists.is_empty(), "{:?}", row.marks.lists);
    let r = req(
        c,
        &f.amy,
        "GET",
        &format!("/calendars/{}/events/{other}", f.family),
        None,
    )
    .await;
    assert!(r.json.get("lists").is_none_or(|l| l == &json!([])), "{}", r.json);
}

/// A new event typed into a synced calendar ("#Shopping", a star, an
/// icon): its request's marks wait with its write until the module names
/// the event (add_event's result), then are kept in `calendar_synced`,
/// whichever comes first, the write's answer or the module's outcome.
#[tokio::test]
async fn a_new_synced_events_marks_are_kept_once_its_module_names_it() {
    use homesm_base::{Cause, CauseBy, Data};
    use homesm_protocol as proto;
    let f = family().await;
    let c = &f.c;
    c.module_devices(
        super::SYNC_MODULE,
        vec![
            proto::Device::new(
                "g1".to_owned(),
                vec![proto::Identifier::new("vendor", "calendar:g1")],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("calendar").with_features(&["write", "change", "track"])],
                )],
            )
            .kind("calendar")
            .suggested_name(Some("Google")),
        ],
        false,
    );
    let id = lock(&c.model)
        .device_id_for(super::SYNC_MODULE, "g1")
        .cloned()
        .unwrap();
    super::known(c, &id).await;
    super::adopt(c, &id).await;
    let home = lock(&c.calendars).cals.get(&id).unwrap().home.clone();
    let change = super::edit::Change {
        lists: Some(vec![f.shopping.clone()]),
        star: Some(true),
        icon: Some(Some("🛒".into())),
        ..Default::default()
    };
    let seen = crate::calendar::lists_seen(&lock(&c.model), &home, Some("u_amy"));
    for (op, named_first) in [("op_answered_first", false), ("op_named_first", true)] {
        let mut o = crate::ops::Op::new(
            "command",
            Cause::new(CauseBy::Person, "u_amy"),
            Some("u_amy".into()),
        );
        o.id = op.into();
        o.module = Some(super::SYNC_MODULE.into());
        o.device = Some(id.clone());
        o.part = Some("main".into());
        o.capability = Some("calendar".into());
        o.command = Some("add_event".into());
        lock(&c.ops).insert(o);
        let event = format!("ev_{op}");
        let stored =
            proto::Operation::new(op, proto::OpState::Stored).result("event", Data::Text(event.clone()));
        let asked = super::synced::marked(c, &home, &change, &[], &seen).unwrap();
        if named_first {
            crate::commands::module_operation(c, super::SYNC_MODULE, stored);
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            super::synced::keep_for_op(c, op, &id, "u_amy", asked).await;
        } else {
            super::synced::keep_for_op(c, op, &id, "u_amy", asked).await;
            crate::commands::module_operation(c, super::SYNC_MODULE, stored);
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let (id2, ev2) = (id.clone(), event.clone());
        let row: (Option<String>, i64, Option<String>) =
            c.db.call(move |dbs| {
                dbs.home
                    .query_row(
                        "SELECT lists, star, icon FROM calendar_synced WHERE calendar = ?1 AND event = ?2",
                        rusqlite::params![id2, ev2],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap();
        assert_eq!(row.0, Some(json!([f.shopping]).to_string()), "{op}");
        assert_eq!((row.1, row.2.as_deref()), (1, Some("🛒")), "{op}");
        let held = lock(&c.calendars)
            .synced
            .get(&id)
            .and_then(|m| m.get(&event))
            .cloned();
        assert_eq!(
            held.map(|m| m.marks.lists),
            Some(vec![f.shopping.clone()]),
            "{op}"
        );
    }
    assert!(lock(&c.calendars).pending_marks.is_empty());
}

/// A wish on a wall panel names the child it is from (`who`, the panel's
/// own person alone may give it, and only a child of the home): the
/// notification says the child's name and the event is for them; without
/// one it is from the panel and for nobody. On someone's personal calendar
/// the answer says how many got it, not who.
#[tokio::test]
async fn a_wish_on_a_panel_names_the_child_and_a_personal_calendars_wish_names_nobody() {
    let f = family().await;
    let c = &f.c;
    let k = person(
        c,
        "kitchen",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    let r = req(
        c,
        &f.amy,
        "POST",
        "/panels",
        Some(json!({ "name": "Kitchen", "start": "calendar", "calendar": { "view": "kids" }, "person": k })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let sk = session(c, &k);
    // Mia's calendar (Amy's, for Mia) names her to the panel, which
    // sees it busy; the panel's people list marks her a child.
    let r = req(
        c,
        &f.amy,
        "POST",
        "/calendars",
        Some(json!({ "name": "Mia", "owner": "u_amy", "people": ["u_mia"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(c, &sk, "GET", "/people", None).await;
    let child: Vec<&str> = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["child"] == true)
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(child, vec!["u_mia"], "{}", r.json);
    let wish = |s: String, body: Json| {
        let c = c.clone();
        async move { req(&c, &s, "POST", "/calendar/wish", Some(body)).await }
    };
    let made = |text: &str| {
        lock(&c.notifications)
            .iter()
            .filter(|n| n.person == "u_amy" && n.body["message"].as_str().is_some_and(|m| m.contains(text)))
            .map(|n| n.body.clone())
            .next_back()
    };
    // For Mia, from the kitchen.
    let r = wish(
        sk.clone(),
        json!({ "calendar": f.family, "title": "Park", "icon": "🌳", "who": "u_mia" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let n = made("Park").unwrap();
    assert_eq!(n["message"], "mia wishes: 🌳 Park");
    let link = n["actions"][0]["link"].as_str().unwrap();
    assert!(link.contains("&for=u_mia&"), "{link}");
    // Nobody named: from the panel, for nobody.
    let r = wish(sk.clone(), json!({ "calendar": f.family, "title": "Zoo" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let n = made("Zoo").unwrap();
    assert_eq!(n["message"], "A wish from kitchen: Zoo");
    assert!(!n["actions"][0]["link"].as_str().unwrap().contains("for="), "{n}");
    // Only a panel's person names someone, and only a child of the home.
    let r = wish(
        f.ben.clone(),
        json!({ "calendar": f.family, "title": "Film", "who": "u_mia" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = wish(
        sk.clone(),
        json!({ "calendar": f.family, "title": "Film", "who": "u_amy" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    // Amy's own calendar: Mia sees it busy and may wish; she learns how
    // many got it, not who holds Amy's grants.
    let r = req(
        c,
        &f.amy,
        "POST",
        "/calendars",
        Some(json!({ "name": "Amy's", "owner": "u_amy" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let mine = r.json["id"].as_str().unwrap().to_owned();
    // Amy is the one who may change it, and Mia is not told so.
    let r = wish(f.mia.clone(), json!({ "calendar": mine, "title": "Pizza" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json, json!({ "count": 1 }));
    let r = wish(f.amy.clone(), json!({ "calendar": mine, "title": "Pizza" })).await;
    assert_eq!(r.json, json!({ "count": 0, "to": [] }), "its owner is told who");
}

/// A linked list fewer people see than the event names who sees it in the
/// event's answer (`list_readers`): Amy's errands, which Ben may not see,
/// says who besides the asker sees it, and Shopping, which everyone who
/// sees the event sees, says nothing. A guest who sees the list learns how
/// many, never their names.
#[tokio::test]
async fn a_list_fewer_people_see_than_the_event_names_who_sees_it() {
    let f = family().await;
    let c = &f.c;
    // Gus, a guest of the home: the Family calendar, Shopping and Amy's errands.
    let devices: BTreeMap<String, Right> = [&f.family, &f.shopping, &f.errands]
        .into_iter()
        .map(|d| (d.clone(), Right::See))
        .collect();
    let g = person(
        c,
        "gus",
        Rights {
            home: Right::None,
            devices,
            ..Rights::default()
        },
    )
    .await;
    let gus = session(c, &g);
    let r = req(
        c,
        &f.amy,
        "PUT",
        &format!("/people/{g}/presence"),
        Some(json!({ "role": "visitor", "tracking": false, "share": "household", "sources": [], "leave_delay": "PT2M" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let starts = now_ms() + 2 * HOUR;
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(
            json!({ "title": "Go to the store", "starts": at(starts), "ends": at(starts + HOUR),
            "lists": [f.shopping, f.errands] }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let ev = r.json["id"].as_str().unwrap().to_owned();
    // Amy, Ben, Mia and Gus see the event; Ben does not see the errands.
    let want = json!({ f.errands.clone(): { "names": ["gus", "mia"], "others": 0 } });
    assert_eq!(r.json["list_readers"], want, "{}", r.json);
    let one = format!("/calendars/{}/events/{ev}", f.family);
    let r = req(c, &f.amy, "GET", &one, None).await;
    assert_eq!(r.json["list_readers"], want, "{}", r.json);
    // Ben sees Shopping alone, which all of them see: no tag.
    let r = req(c, &f.ben, "GET", &one, None).await;
    assert_eq!(r.json["lists"], json!([f.shopping]), "{}", r.json);
    assert!(r.json.get("list_readers").is_none(), "{}", r.json);
    // Gus, a guest: how many, no names.
    let r = req(c, &gus, "GET", &one, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["lists"], json!([f.shopping, f.errands]), "{}", r.json);
    assert_eq!(
        r.json["list_readers"],
        json!({ f.errands.clone(): { "names": [], "others": 2 } }),
        "{}",
        r.json
    );
    // Only Amy sees a list made hers alone: "Only you".
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/people/{g}"),
        Some(json!({ "rights": { "home": "none", "devices": { f.family.clone(): "see" } } })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = req(c, &f.amy, "PATCH", "/people/u_mia", Some(json!({ "groups": [] }))).await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = req(c, &f.amy, "GET", &one, None).await;
    assert_eq!(
        r.json["list_readers"][&f.errands],
        json!({ "names": [], "others": 0 }),
        "{}",
        r.json
    );
}

/// A visitor learns nobody's id from the calendars (owner's decision 9):
/// ids are made of names, so Gina (a guest) and Oma (the inner circle) get
/// each other person of a calendar answer as a stand-in, the same in every
/// answer to them and another for each of them, and a wish's answer names
/// nobody to them. Leo, who lives here, gets the ids as they are, and a
/// wish's answer names only those he may see, counting the others.
#[tokio::test]
async fn a_visitor_learns_no_ones_id_from_a_calendar_or_a_wish() {
    let f = family().await;
    let c = &f.c;
    let see = || Rights {
        home: Right::See,
        ..Rights::default()
    };
    let leo = person(c, "leo", see()).await;
    let gina = person(c, "gina", see()).await;
    let oma = person(c, "oma", see()).await;
    for (who, group) in [(&gina, "g_guests"), (&oma, "g_inner_circle")] {
        let r = req(
            c,
            &f.amy,
            "PATCH",
            &format!("/people/{who}"),
            Some(json!({ "groups": [group] })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    // Amy's own calendar, and an event of the Family calendar for Mia that Amy made.
    let r = req(
        c,
        &f.amy,
        "POST",
        "/calendars",
        Some(json!({ "name": "Amy's", "owner": "u_amy" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let amys = r.json["id"].as_str().unwrap().to_owned();
    let starts = now_ms() + 2 * HOUR;
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.family),
        Some(json!({ "title": "Swimming", "starts": at(starts), "ends": at(starts + HOUR), "people": ["u_mia"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let event = format!(
        "/calendars/{}/events/{}",
        f.family,
        r.json["id"].as_str().unwrap()
    );
    let items = format!(
        "/calendar/items?from={}&to={}",
        at(starts - HOUR).replace('+', "%2B"),
        at(starts + 2 * HOUR).replace('+', "%2B")
    );
    // Guests use the home from its own network.
    const HOME: &str = "192.168.1.20";
    let mut stand_ins: Vec<String> = Vec::new();
    for (who, named) in [(&leo, true), (&gina, false), (&oma, false)] {
        let s = session(c, who);
        for path in ["/calendars".to_owned(), items.clone(), event.clone()] {
            let r = call(c, As::Cookie(&s), Some(HOME), "GET", &path, None, &[]).await;
            assert_eq!(r.status, StatusCode::OK, "{who} {path}: {}", r.json);
            // The calendars name Amy as an owner, the items Mia as whom it is for, the event both.
            let ids: &[&str] = if path == "/calendars" {
                &["u_amy"]
            } else if path == items {
                &["u_mia"]
            } else {
                &["u_amy", "u_mia"]
            };
            for id in ids {
                assert_eq!(r.text.contains(id), named, "{who} {path} {id}: {}", r.json);
            }
        }
        // The same stand-in for Amy in the calendars and in the event.
        let r = call(c, As::Cookie(&s), Some(HOME), "GET", "/calendars", None, &[]).await;
        let owner = r
            .json
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == amys.as_str())
            .map(|x| x["owner"].as_str().unwrap_or_default().to_owned())
            .unwrap_or_default();
        let r = call(c, As::Cookie(&s), Some(HOME), "GET", &event, None, &[]).await;
        assert_eq!(r.json["created_by"], owner.as_str(), "{who}: {}", r.json);
        if !named {
            assert!(
                owner.starts_with("u_x") && !stand_ins.contains(&owner),
                "{who}: {owner}"
            );
            stand_ins.push(owner);
        }
        // A wish to the Family calendar: Amy, Ben and Oma (the inner circle may change it) get it.
        let r = call(
            c,
            As::Cookie(&s),
            Some(HOME),
            "POST",
            "/calendar/wish",
            Some(json!({ "calendar": f.family, "title": "Zoo" })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{who}: {}", r.json);
        let count = r.json["count"].as_u64().unwrap_or(0) as usize;
        assert!(count >= 2, "{who}: {}", r.json);
        if named {
            let to: Vec<&str> = r.json["to"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Json::as_str)
                .collect();
            assert!(to.contains(&"u_amy"), "named by her calendar: {}", r.json);
            let others = r.json["others"].as_u64().unwrap_or(0) as usize;
            assert_eq!(to.len() + others, count, "{}", r.json);
            let people = call(c, As::Cookie(&s), Some(HOME), "GET", "/people", None, &[]).await;
            for id in &to {
                assert!(
                    people.text.contains(id),
                    "{id} is someone Leo may see: {}",
                    people.json
                );
            }
        } else {
            assert_eq!(r.json, json!({ "count": count }), "{who}");
        }
    }
}
