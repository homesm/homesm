//! Whose layers there are, through the API as the program serves it: a
//! group's and a panel's layers kept for administrators; the group a person
//! follows (the first of theirs with a layer, or an administrator's
//! choice), its layer below theirs; a choice gone when they leave its group
//! or the group is removed, with the group's layers; a layer kept per kind
//! of screen; every layer in the record of changes, undone to its owner's
//! address.

use std::sync::Arc;

use axum::http::StatusCode;
use serde_json::{Value as Json, json};

use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::Core;
use crate::model::Rights;
use crate::screen::Owner;

async fn go(core: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(core, As::Cookie(s), None, method, path, body, &[]).await
}

/// A layer that stars `d_lamp` and hides a room.
fn layer(fav: &str) -> Json {
    json!({ "format": 2, "favourites": [fav] })
}

async fn owners(core: &Arc<Core>) -> Vec<String> {
    core.db
        .call(|dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT owner FROM screen WHERE home = 'p_home' ORDER BY owner")
                .map_err(|e| e.to_string())?;
            let rows = st.query_map([], |r| r.get(0)).map_err(|e| e.to_string())?;
            Ok(rows.flatten().collect())
        })
        .await
        .unwrap()
}

#[test]
fn owners_are_read_as_they_are_kept() {
    for (s, o) in [
        ("home", Owner::Home),
        ("person:u_amy", Owner::Person("u_amy".into())),
        ("group:g_young_ones", Owner::Group("g_young_ones".into())),
        ("panel:pn_hallway", Owner::Panel("pn_hallway".into())),
    ] {
        assert_eq!(Owner::parse(s), Some(o.clone()), "{s}");
        assert_eq!(o.key(), s);
    }
    for bad in [
        "",
        "u_amy",
        "person:",
        "person:g_x",
        "group:u_amy",
        "panel:p_hall",
        "group:g_A",
        "screen:home",
        "panel:pn_",
    ] {
        assert_eq!(Owner::parse(bad), None, "{bad}");
    }
}

#[tokio::test]
async fn a_person_follows_one_groups_screen_below_their_own() {
    let h = home().await;
    let core = &h.core;
    crate::groups::settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let bo = person(core, "bo", Rights::default()).await;
    let (sa, sb) = (session(core, &amy), session(core, &bo));
    // Bo is in Young ones and in Guests, in the home's order.
    let r = go(
        core,
        &sa,
        "PATCH",
        &format!("/people/{bo}"),
        Some(json!({ "groups": ["g_guests", "g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);

    // A group's layer is the administrators'.
    let r = go(
        core,
        &sb,
        "PUT",
        "/people/groups/g_guests/screen",
        Some(layer("d_x")),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = go(core, &sb, "GET", "/people/groups/g_guests/screen", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = go(core, &sa, "GET", "/people/groups/g_nowhere/screen", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = go(core, &sa, "GET", "/people/groups/g_guests/screen", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["own"], json!(false));
    assert_eq!(r.json["layers"][0]["owner"], json!("home"));

    // No group has a layer: Bo's screen goes on the home's alone.
    let r = go(core, &sb, "GET", &format!("/people/{bo}/screen"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["layers"].as_array().unwrap().len(), 1);
    assert!(r.json.get("group").is_none());

    // Guests gets a layer: the first of his with one.
    let r = go(
        core,
        &sa,
        "PUT",
        "/people/groups/g_guests/screen",
        Some(layer("d_guests")),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(
        core,
        &sa,
        "PUT",
        "/people/groups/g_young_ones/screen",
        Some(layer("d_young")),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, &sb, "GET", &format!("/people/{bo}/screen"), None).await;
    assert_eq!(
        r.json["group"],
        json!("g_young_ones"),
        "Young ones comes first in the home's order: {}",
        r.json
    );
    assert_eq!(r.json["layers"][1]["owner"], json!("group:g_young_ones"));
    assert_eq!(r.json["layers"][1]["screen"]["favourites"], json!(["d_young"]));
    assert!(r.json.get("group_choice").is_none());

    // An administrator chooses another of his, or none.
    let r = go(
        core,
        &sb,
        "PUT",
        &format!("/people/{bo}/screen/group"),
        Some(json!({ "group": "g_guests" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "he does not choose it himself");
    let r = go(
        core,
        &sa,
        "PUT",
        &format!("/people/{bo}/screen/group"),
        Some(json!({ "group": "g_hosts" })),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "not a group of his: {}",
        r.json
    );
    let r = go(
        core,
        &sa,
        "PUT",
        &format!("/people/{bo}/screen/group"),
        Some(json!({ "group": "g_guests" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json, json!({ "group": "g_guests", "group_choice": "g_guests" }));
    let r = go(core, &sb, "GET", &format!("/people/{bo}/screen"), None).await;
    assert_eq!(r.json["layers"][1]["screen"]["favourites"], json!(["d_guests"]));
    let r = go(
        core,
        &sa,
        "PUT",
        &format!("/people/{bo}/screen/group"),
        Some(json!({ "group": "home" })),
    )
    .await;
    assert_eq!(r.json, json!({ "group_choice": "home" }));
    let r = go(core, &sb, "GET", &format!("/people/{bo}/screen"), None).await;
    assert_eq!(
        r.json["layers"].as_array().unwrap().len(),
        1,
        "the home's alone: {}",
        r.json
    );

    // He leaves Guests while following it: the choice goes with it.
    go(
        core,
        &sa,
        "PUT",
        &format!("/people/{bo}/screen/group"),
        Some(json!({ "group": "g_guests" })),
    )
    .await;
    let r = go(
        core,
        &sa,
        "PATCH",
        &format!("/people/{bo}"),
        Some(json!({ "groups": ["g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, &sb, "GET", &format!("/people/{bo}/screen"), None).await;
    assert_eq!(
        (r.json["group"].as_str(), r.json.get("group_choice")),
        (Some("g_young_ones"), None),
        "{}",
        r.json
    );
    let left: i64 = core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM screen_group", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(left, 0, "the choice is gone from the file too");

    // Young ones removed: its layer and the choices of it go.
    go(
        core,
        &sa,
        "PUT",
        &format!("/people/{bo}/screen/group"),
        Some(json!({ "group": "g_young_ones" })),
    )
    .await;
    let r = go(core, &sa, "DELETE", "/people/groups/g_young_ones", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(owners(core).await, ["group:g_guests"]);
    let r = go(core, &sb, "GET", &format!("/people/{bo}/screen"), None).await;
    assert!(r.json.get("group_choice").is_none(), "{}", r.json);

    // Dropped, a group's layer is gone.
    let r = go(core, &sa, "DELETE", "/people/groups/g_guests/screen", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(owners(core).await.is_empty());
}

/// The newest change of a subject that may still be undone.
async fn last_change(core: &Arc<Core>, s: &str, subject: &str) -> Json {
    let r = go(core, s, "GET", "/changes?limit=50", None).await;
    r.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["subject"]["id"] == subject && e["undo"] == "possible" && e.get("undoes").is_none())
        .cloned()
        .unwrap_or(Json::Null)
}

#[tokio::test]
async fn every_owners_layer_is_undone_at_its_own_address() {
    let h = home().await;
    let core = &h.core;
    crate::groups::settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let sa = session(core, &amy);
    let r = go(core, &sa, "POST", "/panels", Some(json!({ "name": "Hallway" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    for (owner, path) in [
        ("group:g_guests", "/people/groups/g_guests/screen"),
        ("panel:pn_hallway", "/panels/pn_hallway/screen"),
    ] {
        for fav in ["d_one", "d_two"] {
            let r = go(core, &sa, "PUT", path, Some(layer(fav))).await;
            assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.json);
        }
        let c = last_change(core, &sa, owner).await;
        assert_eq!(c["what"], json!("screen.changed"), "{c}");
        if owner.starts_with("group:") {
            assert_eq!(c["subject"]["kind"], json!("screen"), "{c}");
        }
        let r = go(
            core,
            &sa,
            "POST",
            &format!("/changes/{}/undo", c["id"].as_str().unwrap()),
            None,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.json);
        let r = go(core, &sa, "GET", path, None).await;
        assert_eq!(
            r.json["screen"]["favourites"],
            json!(["d_one"]),
            "{path}: {}",
            r.json
        );
        // The first save undone: no layer of its own.
        let c = last_change(core, &sa, owner).await;
        let r = go(
            core,
            &sa,
            "POST",
            &format!("/changes/{}/undo", c["id"].as_str().unwrap()),
            None,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.json);
        let r = go(core, &sa, "GET", path, None).await;
        assert_eq!(r.json["own"], json!(false), "{path}: {}", r.json);
    }
}

#[tokio::test]
async fn a_layer_keeps_a_layout_of_its_own_for_a_kind_of_screen() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let sa = session(core, &amy);
    let doc = json!({
        "format": 2,
        "favourites": ["d_lamp"],
        "screens": {
            "phone": { "favourites": ["d_lamp", "d_door"], "rooms": { "hide": ["p_hall"] } },
            "panel": { "places": { "p_hall": { "add": [{ "id": "c_clock2345", "type": "clock" }] } } }
        }
    });
    let r = go(core, &sa, "PUT", "/system/screen", Some(doc.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json, doc, "kept as it was sent");
    for (bad, at) in [
        (
            json!({ "format": 2, "screens": { "watch": {} } }),
            "/screens/watch",
        ),
        (
            json!({ "format": 2, "screens": { "phone": { "format": 2 } } }),
            "/screens/phone/format",
        ),
        (
            json!({ "format": 2, "screens": { "phone": { "screens": {} } } }),
            "/screens/phone/screens",
        ),
        (
            json!({ "format": 2, "screens": { "wide": { "favourites": ["c_"] } } }),
            "/screens/wide/favourites/0",
        ),
    ] {
        let r = go(core, &sa, "PUT", "/system/screen", Some(bad)).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(r.json["error"]["field"], json!(at), "{}", r.json);
    }
    // A card's id is its own in each layout: the same card in two of them.
    let same = json!({
        "format": 2,
        "places": { "p_hall": { "add": [{ "id": "c_note2345", "type": "text", "options": { "text": "Hi" } }] } },
        "screens": { "wide": { "places": { "p_hall": { "add": [{ "id": "c_note2345", "type": "text", "options": { "text": "Hi" } }] } } } }
    });
    let r = go(core, &sa, "PUT", "/system/screen", Some(same)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}
