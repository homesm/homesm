//! Wall panels through the API as the program serves it: made, changed,
//! undone and removed by administrators, read by anyone of the home; what
//! they start on checked, the Energy page among it; the PIN kept hashed and never in a version, five
//! wrong ones and the panel waits a minute; a panel's layer of the home
//! screen read by anyone of the home, arranged by administrators and gone
//! with the panel.

use std::sync::Arc;

use axum::http::StatusCode;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{Answer, As, call, home, person, session};
use crate::model::Rights;

async fn go(core: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(core, As::Cookie(s), None, method, path, body, &[]).await
}

#[tokio::test]
async fn panels_are_made_changed_undone_and_removed() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let bo = person(core, "bo", Rights::default()).await;
    let (sa, sb) = (session(core, &amy), session(core, &bo));

    let r = go(core, &sb, "POST", "/panels", Some(json!({ "name": "Hallway" }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = go(
        core,
        &sa,
        "POST",
        "/panels",
        Some(json!({ "name": "  Hallway " })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        r.json,
        json!({ "id": "pn_hallway", "name": "Hallway", "start": "home", "clock": true, "photos": true, "pin": false })
    );
    let r = go(
        core,
        &sa,
        "POST",
        "/panels",
        Some(json!({ "name": "Hallway", "start": "page", "page": "night", "clock": false, "photos": false })),
    )
    .await;
    assert_eq!(
        r.json["id"],
        json!("pn_hallway_2"),
        "an id of its own: {}",
        r.json
    );
    assert_eq!(
        (
            r.json["page"].as_str(),
            r.json["clock"].as_bool(),
            r.json["photos"].as_bool()
        ),
        (Some("night"), Some(false), Some(false))
    );
    for (bad, at) in [
        (json!({ "name": "" }), "/name"),
        (json!({ "name": "x".repeat(MAX_NAME + 1) }), "/name"),
        (json!({ "name": "A", "start": "garden" }), "/start"),
        (json!({ "name": "A", "start": "page" }), "/page"),
        (json!({ "name": "A", "start": "plan", "page": "night" }), "/page"),
        (json!({ "name": "A", "start": "page", "page": "Night!" }), "/page"),
    ] {
        let r = go(core, &sa, "POST", "/panels", Some(bad.clone())).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert_eq!(r.json["error"]["field"], json!(at), "{}", r.json);
    }

    // Anyone of the home reads one; the list is the administrators'.
    let r = go(core, &sb, "GET", "/panels/pn_hallway", None).await;
    assert_eq!(
        (r.status, r.json["name"].as_str()),
        (StatusCode::OK, Some("Hallway"))
    );
    let r = go(core, &sb, "GET", "/panels", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = go(core, &sa, "GET", "/panels", None).await;
    assert_eq!(r.json.as_array().unwrap().len(), 2);
    let r = go(core, &sa, "GET", "/panels/pn_nowhere", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // Changed, and undone through the record of changes.
    let r = go(
        core,
        &sa,
        "PATCH",
        "/panels/pn_hallway",
        Some(json!({ "name": "Front door", "start": "plan" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (r.json["name"].as_str(), r.json["start"].as_str()),
        (Some("Front door"), Some("plan"))
    );
    let r = go(
        core,
        &sa,
        "PATCH",
        "/panels/pn_hallway",
        Some(json!({ "start": "page" })),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a page is needed: {}",
        r.json
    );
    let r = go(core, &sa, "GET", "/changes?limit=1", None).await;
    let c = r.json["entries"][0].clone();
    assert_eq!(
        (c["what"].as_str(), c["subject"]["name"].as_str()),
        (Some("panel.changed"), Some("Front door")),
        "{c}"
    );
    let r = go(
        core,
        &sa,
        "POST",
        &format!("/changes/{}/undo", c["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, &sa, "GET", "/panels/pn_hallway", None).await;
    assert_eq!(
        (r.json["name"].as_str(), r.json["start"].as_str()),
        (Some("Hallway"), Some("home")),
        "{}",
        r.json
    );

    // A panel's layer: anyone of the home reads it, administrators arrange it.
    let r = go(core, &sb, "GET", "/panels/pn_hallway/screen", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (r.json["own"].as_bool(), r.json["layers"][0]["owner"].as_str()),
        (Some(false), Some("home"))
    );
    let doc = json!({ "format": 2, "favourites": ["d_lamp"] });
    let r = go(core, &sb, "PUT", "/panels/pn_hallway/screen", Some(doc.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = go(core, &sa, "PUT", "/panels/pn_hallway/screen", Some(doc.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, &sb, "GET", "/panels/pn_hallway/screen", None).await;
    assert_eq!(r.json["screen"], doc);

    // Removed, with its layer; not undone.
    let r = go(core, &sb, "DELETE", "/panels/pn_hallway", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = go(core, &sa, "DELETE", "/panels/pn_hallway", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let left: i64 = core
        .db
        .call(|dbs| {
            dbs.home
                .query_row(
                    "SELECT count(*) FROM screen WHERE owner LIKE 'panel:%'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(left, 0, "its layer went with it");
    let r = go(core, &sa, "GET", "/changes?limit=1", None).await;
    assert_eq!(r.json["entries"][0]["what"], json!("panel.removed"));
    assert_ne!(r.json["entries"][0]["undo"], json!("possible"));
    let r = go(core, &sb, "GET", "/panels/pn_hallway/screen", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

/// PINs sent at once are tried one after the other: while another password
/// is worked on, one of them waits, and the others are told to come back.
#[tokio::test]
async fn pins_sent_at_once_are_tried_one_by_one() {
    use futures_util::StreamExt;
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    go(core, &s, "POST", "/panels", Some(json!({ "name": "Hallway" }))).await;
    let r = go(
        core,
        &s,
        "PUT",
        "/panels/pn_hallway/pin",
        Some(json!({ "pin": "2468" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let turn = core
        .passwords
        .turn(crate::access::Asker::Person("u_other".into()))
        .await;
    assert!(turn.is_some());
    let mut answers: futures_util::stream::FuturesUnordered<_> = (0..10)
        .map(|n| {
            let body = json!({ "pin": format!("000{n}") });
            go(core, &s, "POST", "/panels/pn_hallway/leave", Some(body))
        })
        .collect();
    for _ in 0..9 {
        let r = answers.next().await.unwrap();
        assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json);
    }
    drop(turn);
    let r = answers.next().await.unwrap();
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let tried = lock(&core.panel_tries).get("pn_hallway").map(|t| t.0);
    assert_eq!(tried, Some(1), "the ones sent away were not tried");
}

#[tokio::test]
async fn a_pin_leaves_the_panel_and_five_wrong_ones_wait_a_minute() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let bo = person(core, "bo", Rights::default()).await;
    let (sa, sb) = (session(core, &amy), session(core, &bo));
    go(core, &sa, "POST", "/panels", Some(json!({ "name": "Hallway" }))).await;

    let r = go(
        core,
        &sb,
        "POST",
        "/panels/pn_hallway/leave",
        Some(json!({ "pin": "1234" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "no PIN yet: {}", r.json);
    for bad in ["123", "123456789", "12a4", ""] {
        let r = go(
            core,
            &sa,
            "PUT",
            "/panels/pn_hallway/pin",
            Some(json!({ "pin": bad })),
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    let r = go(
        core,
        &sb,
        "PUT",
        "/panels/pn_hallway/pin",
        Some(json!({ "pin": "2468" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = go(
        core,
        &sa,
        "PUT",
        "/panels/pn_hallway/pin",
        Some(json!({ "pin": "2468" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = go(core, &sb, "GET", "/panels/pn_hallway", None).await;
    assert_eq!(r.json["pin"], json!(true));
    // Kept hashed as a password, never in a version.
    let (kept, versions): (String, i64) = core
        .db
        .call(|dbs| {
            let pin: String = dbs
                .home
                .query_row("SELECT pin FROM panel WHERE id = 'pn_hallway'", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let n: i64 = dbs
                .home
                .query_row(
                    "SELECT count(*) FROM change WHERE coalesce(before, '') LIKE '%2468%' OR coalesce(after, '') LIKE '%2468%'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            Ok((pin, n))
        })
        .await
        .unwrap();
    assert!(kept.starts_with("argon2id$") && !kept.contains("2468"), "{kept}");
    assert_eq!(versions, 0);
    let r = go(core, &sa, "GET", "/changes?limit=1", None).await;
    assert_eq!(r.json["entries"][0]["what"], json!("panel.pin_changed"));
    assert_ne!(r.json["entries"][0]["undo"], json!("possible"));

    // Anyone of the home tries it: it leaves panel mode, nothing more.
    let r = go(
        core,
        &sb,
        "POST",
        "/panels/pn_hallway/leave",
        Some(json!({ "pin": "2468" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    for n in 1..PIN_TRIES {
        let r = go(
            core,
            &sb,
            "POST",
            "/panels/pn_hallway/leave",
            Some(json!({ "pin": "0000" })),
        )
        .await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "wrong {n}: {}",
            r.json
        );
    }
    let r = go(
        core,
        &sb,
        "POST",
        "/panels/pn_hallway/leave",
        Some(json!({ "pin": "0000" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "the fifth: {}", r.json);
    assert!(
        r.json["error"]["retry_after_s"]
            .as_i64()
            .is_some_and(|s| (55..=61).contains(&s)),
        "{}",
        r.json
    );
    let r = go(
        core,
        &sb,
        "POST",
        "/panels/pn_hallway/leave",
        Some(json!({ "pin": "2468" })),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::TOO_MANY_REQUESTS,
        "even the right one waits"
    );
    // A minute later it takes one again.
    if let Some(e) = lock(&core.panel_tries).get_mut("pn_hallway") {
        e.1 -= PIN_WAIT_MS;
    }
    let r = go(
        core,
        &sb,
        "POST",
        "/panels/pn_hallway/leave",
        Some(json!({ "pin": "2468" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);

    // Taken away: no PIN, and signing in still leaves it.
    let r = go(core, &sa, "DELETE", "/panels/pn_hallway/pin", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = go(core, &sb, "GET", "/panels/pn_hallway", None).await;
    assert_eq!(r.json["pin"], json!(false));
}

#[tokio::test]
async fn a_home_holds_twenty_panels() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let sa = session(core, &amy);
    for i in 0..MAX_PANELS {
        let r = go(
            core,
            &sa,
            "POST",
            "/panels",
            Some(json!({ "name": format!("Panel {i}") })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    let r = go(core, &sa, "POST", "/panels", Some(json!({ "name": "One more" }))).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json);
    assert_eq!(r.json["error"]["limit"], json!("panels"), "{}", r.json);
}

#[tokio::test]
async fn a_panel_starts_on_the_calendar_as_a_family_board() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let sa = session(core, &amy);

    let r = go(
        core,
        &sa,
        "POST",
        "/panels",
        Some(json!({ "name": "Kitchen", "start": "calendar" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        r.json,
        json!({ "id": "pn_kitchen", "name": "Kitchen", "start": "calendar", "calendar": {}, "clock": true, "photos": true, "pin": false }),
        "the board as the panel's person's view has it"
    );
    let board = json!({ "days": 3, "chores": false, "set": "kids", "reminders": true });
    let r = go(
        core,
        &sa,
        "POST",
        "/panels",
        Some(json!({ "name": "Hall", "start": "calendar", "calendar": board })),
    )
    .await;
    assert_eq!(r.json["calendar"], board, "{}", r.json);
    for (bad, at) in [
        (
            json!({ "name": "A", "start": "calendar", "calendar": { "days": 8 } }),
            "/calendar/days",
        ),
        (
            json!({ "name": "A", "start": "calendar", "calendar": { "days": 0 } }),
            "/calendar/days",
        ),
        (
            json!({ "name": "A", "start": "calendar", "calendar": { "set": "Kids" } }),
            "/calendar/set",
        ),
        (
            json!({ "name": "A", "start": "calendar", "calendar": { "chores": "yes" } }),
            "/calendar/chores",
        ),
        (
            json!({ "name": "A", "start": "calendar", "calendar": { "reminders": 1 } }),
            "/calendar/reminders",
        ),
        (
            json!({ "name": "A", "start": "calendar", "calendar": { "week": 1 } }),
            "/calendar/week",
        ),
        (
            json!({ "name": "A", "start": "calendar", "calendar": [] }),
            "/calendar",
        ),
        (
            json!({ "name": "A", "start": "home", "calendar": {} }),
            "/calendar",
        ),
    ] {
        let r = go(core, &sa, "POST", "/panels", Some(bad.clone())).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert_eq!(r.json["error"]["field"], json!(at), "{}", r.json);
    }

    // Its options change while it stays on the calendar, and go with another start.
    let r = go(
        core,
        &sa,
        "PATCH",
        "/panels/pn_kitchen",
        Some(json!({ "calendar": { "days": 5 } })),
    )
    .await;
    assert_eq!(
        (r.json["start"].as_str(), r.json["calendar"].clone()),
        (Some("calendar"), json!({ "days": 5 })),
        "{}",
        r.json
    );
    let r = go(
        core,
        &sa,
        "PATCH",
        "/panels/pn_kitchen",
        Some(json!({ "name": "Kitchen wall" })),
    )
    .await;
    assert_eq!(r.json["calendar"], json!({ "days": 5 }), "kept: {}", r.json);
    let r = go(
        core,
        &sa,
        "PATCH",
        "/panels/pn_kitchen",
        Some(json!({ "start": "home" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.get("calendar").is_none(), "{}", r.json);

    // Undone: back on the calendar with the board it had.
    let r = go(core, &sa, "GET", "/changes?limit=1", None).await;
    let c = r.json["entries"][0]["id"].as_str().unwrap().to_owned();
    let r = go(core, &sa, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, &sa, "GET", "/panels/pn_kitchen", None).await;
    assert_eq!(
        (r.json["start"].as_str(), r.json["calendar"].clone()),
        (Some("calendar"), json!({ "days": 5 })),
        "{}",
        r.json
    );
}

#[tokio::test]
async fn a_panel_starts_on_the_energy_page() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let bo = person(core, "bo", Rights::default()).await;
    let (sa, sb) = (session(core, &amy), session(core, &bo));

    let r = go(
        core,
        &sa,
        "POST",
        "/panels",
        Some(json!({ "name": "Hall", "start": "energy" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        r.json,
        json!({ "id": "pn_hall", "name": "Hall", "start": "energy", "clock": true, "photos": true, "pin": false })
    );
    // Read back as stored, by anyone of the home.
    let r = go(core, &sb, "GET", "/panels/pn_hall", None).await;
    assert_eq!(r.json["start"], json!("energy"), "{}", r.json);

    // Another panel moves to it, and back.
    let r = go(
        core,
        &sa,
        "POST",
        "/panels",
        Some(json!({ "name": "Kitchen", "start": "page", "page": "night" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = go(
        core,
        &sa,
        "PATCH",
        "/panels/pn_kitchen",
        Some(json!({ "start": "energy" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (r.json["start"].as_str(), r.json.get("page")),
        (Some("energy"), None),
        "a page goes with another start: {}",
        r.json
    );
    let r = go(core, &sa, "GET", "/panels/pn_kitchen", None).await;
    assert_eq!(r.json["start"], json!("energy"), "{}", r.json);

    // An unknown start is still refused, and the energy start takes no page or board.
    for (bad, at) in [
        (json!({ "name": "A", "start": "energy_now" }), "/start"),
        (json!({ "name": "A", "start": "Energy" }), "/start"),
        (
            json!({ "name": "A", "start": "energy", "page": "night" }),
            "/page",
        ),
        (
            json!({ "name": "A", "start": "energy", "calendar": {} }),
            "/calendar",
        ),
    ] {
        let r = go(core, &sa, "POST", "/panels", Some(bad.clone())).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert_eq!(r.json["error"]["field"], json!(at), "{}", r.json);
    }
    let r = go(
        core,
        &sa,
        "PATCH",
        "/panels/pn_hall",
        Some(json!({ "start": "garden" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = go(core, &sa, "GET", "/panels/pn_hall", None).await;
    assert_eq!(r.json["start"], json!("energy"), "unchanged: {}", r.json);
}
