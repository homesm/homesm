//! The record of changes against a core of its own: versions, undo through
//! the API with its rights and checks, an undo undone, the limits, and what
//! a change writes.

use std::collections::BTreeMap;
use std::path::PathBuf;

use axum::body::Body;
use axum::http::Request as HttpRequest;
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::*;
use crate::core::{Config, Core, TokenRec};
use crate::model::{Person, Rights};

struct Home {
    core: Arc<Core>,
    dir: PathBuf,
    /// Amy administers the home; Bo configures the kitchen only.
    amy: String,
    bo: String,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn person(core: &Arc<Core>, id: &str, name: &str, rights: Rights) -> String {
    let (id2, name2, r2) = (
        id.to_owned(),
        name.to_owned(),
        serde_json::to_string(&rights).unwrap(),
    );
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO person (id, name, user, password_hash, rights, created) VALUES (?1, ?2, ?1, '', ?3, 0)",
                    params![id2, name2, r2],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&core.model).people.insert(
        id.into(),
        Person {
            id: id.into(),
            name: name.into(),
            user: Some(id.into()),
            rights: rights.clone(),
            own: rights,
            colour: None,
            region: Default::default(),
            second_step: false,
            kids_name: None,
        },
    );
    let (secret, hash) = crate::access::new_secret();
    lock(&core.tokens).insert(
        hash.clone(),
        TokenRec {
            id: homesm_base::ids::new("t_"),
            person: id.into(),
            kind: "signed_in_device".into(),
            name: "test".into(),
            hash,
            rights: Rights::default(),
            read_all: false,
            created: 0,
            last_used: None,
            expires: None,
            home: None,
            pq: None,
        },
    );
    secret
}

async fn place(core: &Arc<Core>, id: &str, name: &str, kind: &str, parent: Option<&str>) {
    let (a, b, c, d) = (
        id.to_owned(),
        name.to_owned(),
        kind.to_owned(),
        parent.map(str::to_owned),
    );
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord) VALUES (?1, ?2, ?3, ?4, 0)",
                    params![a, b, c, d],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&core.model).places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: name.into(),
            kind: kind.into(),
            parent: parent.map(Into::into),
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
}

async fn home() -> Home {
    let dir = std::env::temp_dir().join(format!("homesm-changes-{}", homesm_base::ids::random(8)));
    let core = Core::open(Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    {
        let mut m = lock(&core.model);
        m.meta.name = "Test home".into();
        m.meta.setup_done = true;
    }
    place(&core, "p_home", "Test home", "home", None).await;
    place(&core, "p_hall", "Hall", "room", Some("p_home")).await;
    place(&core, "p_kitchen", "Kitchen", "room", Some("p_home")).await;
    let amy = person(&core, "u_amy", "Amy", Rights::administrator()).await;
    let mut kitchen = BTreeMap::new();
    kitchen.insert("p_kitchen".to_owned(), Right::Configure);
    let bo = person(
        &core,
        "u_bo",
        "Bo",
        Rights {
            home: Right::Control,
            places: kitchen,
            devices: BTreeMap::new(),
            protected_kinds: false,
            ..Default::default()
        },
    )
    .await;
    Home { core, dir, amy, bo }
}

/// A request through the API as the program serves it, with the middleware.
async fn call(
    core: &Arc<Core>,
    token: &str,
    method: &str,
    path: &str,
    body: Option<Json>,
) -> (StatusCode, Option<String>, Json) {
    let app = Router::new()
        .nest("/api/v1", crate::api::routes())
        .layer(axum::middleware::from_fn_with_state(core.clone(), track))
        .with_state(core.clone());
    // An undo's steps go through the same service, as in the program.
    let undo = Api::of(app.clone());
    send(
        tower::Layer::layer(&axum::Extension(undo), app),
        token,
        method,
        path,
        body,
    )
    .await
}

/// A request to a service of the API as a person's device sends it.
async fn send<S>(
    app: S,
    token: &str,
    method: &str,
    path: &str,
    body: Option<Json>,
) -> (StatusCode, Option<String>, Json)
where
    S: tower::Service<Request, Response = Response, Error = std::convert::Infallible>,
{
    let mut b = HttpRequest::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("authorization", format!("Bearer {token}"));
    let req = match body {
        Some(j) => b
            .header("content-type", "application/json")
            .body(Body::from(j.to_string())),
        None => {
            b = b.header("content-length", "0");
            b.body(Body::empty())
        }
    }
    .unwrap();
    let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let status = r.status();
    let change = r
        .headers()
        .get("x-change")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    let j = if bytes.is_empty() {
        Json::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Json::Null)
    };
    (status, change, j)
}

/// The undo is served by the program's one service, as the listener and
/// Remote Link's visitors are (`crate::app`): its steps answer the same
/// routes, chat's tables among them, and it builds no router of its own.
#[tokio::test]
async fn an_undo_goes_through_the_programs_one_service_and_builds_no_router() {
    let h = home().await;
    let app = crate::app(h.core.clone());
    let built = crate::api::routers_built();
    let (s, c, _) = send(
        app.clone(),
        &h.amy,
        "PATCH",
        "/places/p_hall",
        Some(json!({ "name": "Entrance" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let c = c.expect("the answer names the change");
    let (s, redo, undone) = send(app.clone(), &h.amy, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(s, StatusCode::OK, "{undone}");
    assert_eq!(lock(&h.core.model).places["p_hall"].name, "Hall");
    assert_eq!(undone["undoes"], json!(c), "tied to the change it undoes");
    let redo = redo.expect("the undo can itself be undone");
    let (s, _, _) = send(
        app.clone(),
        &h.amy,
        "POST",
        &format!("/changes/{redo}/undo"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(lock(&h.core.model).places["p_hall"].name, "Entrance");
    // A route of chat's tables: chat turned on, and the turn-on undone.
    let (s, c, on) = send(app.clone(), &h.amy, "PUT", "/chat", Some(json!({ "on": true }))).await;
    assert_eq!(s, StatusCode::OK, "{on}");
    assert!(lock(&h.core.model).chat.on("p_home"));
    let c = c.expect("the answer names the change");
    let (s, _, undone) = send(app.clone(), &h.amy, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(s, StatusCode::OK, "{undone}");
    assert!(!lock(&h.core.model).chat.on("p_home"), "chat is off again");
    assert_eq!(crate::api::routers_built(), built, "the undos built no router");
}

#[tokio::test]
async fn a_room_renamed_is_undone_and_the_undo_undone() {
    let h = home().await;
    let (s, change, _) = call(
        &h.core,
        &h.amy,
        "PATCH",
        "/places/p_hall",
        Some(json!({ "name": "Entrance" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let c = change.expect("the answer names the change");
    let (s, _, list) = call(&h.core, &h.amy, "GET", "/changes", None).await;
    assert_eq!(s, StatusCode::OK);
    let first = &list["entries"][0];
    assert_eq!(first["id"], json!(c));
    assert_eq!(first["what"], json!("place.changed"));
    assert_eq!(first["by"], json!("u_amy"));
    assert_eq!(first["by_name"], json!("Amy"));
    assert_eq!(
        first["subject"],
        json!({ "kind": "place", "id": "p_hall", "name": "Entrance" })
    );
    assert_eq!(first["undo"], json!("possible"));
    assert!(first.get("before").is_none(), "a list carries no versions");
    let (_, _, one) = call(&h.core, &h.amy, "GET", &format!("/changes/{c}"), None).await;
    assert_eq!(one["before"]["name"], json!("Hall"));
    assert_eq!(one["after"]["name"], json!("Entrance"));
    assert_eq!(one["before"]["format"], json!(1));

    let (s, redo, undone) = call(&h.core, &h.amy, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(s, StatusCode::OK, "{undone}");
    assert_eq!(lock(&h.core.model).places["p_hall"].name, "Hall");
    assert_eq!(undone["undoes"], json!(c));
    assert_eq!(undone["what"], json!("place.changed"));
    assert_eq!(undone["after"]["name"], json!("Hall"));
    let redo = redo.expect("the undo can itself be undone");
    assert_eq!(undone["id"], json!(redo));
    let (_, _, again) = call(&h.core, &h.amy, "GET", &format!("/changes/{c}"), None).await;
    assert_eq!(again["undone_by"], json!(redo));
    assert_eq!(again["undo"], json!("changed_since"));

    let (s, _, _) = call(&h.core, &h.amy, "POST", &format!("/changes/{redo}/undo"), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(lock(&h.core.model).places["p_hall"].name, "Entrance");
}

#[tokio::test]
async fn only_the_latest_change_is_undone() {
    let h = home().await;
    let (_, first, _) = call(
        &h.core,
        &h.amy,
        "PATCH",
        "/places/p_hall",
        Some(json!({ "name": "Entrance" })),
    )
    .await;
    let (_, _, _) = call(
        &h.core,
        &h.amy,
        "PATCH",
        "/places/p_hall",
        Some(json!({ "name": "Lobby" })),
    )
    .await;
    let (s, _, e) = call(
        &h.core,
        &h.amy,
        "POST",
        &format!("/changes/{}/undo", first.unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(e["error"]["code"], json!("changed_since"));
    assert_eq!(lock(&h.core.model).places["p_hall"].name, "Lobby");
}

#[tokio::test]
async fn an_undo_has_the_rights_of_the_change() {
    let h = home().await;
    let (_, hall, _) = call(
        &h.core,
        &h.amy,
        "PATCH",
        "/places/p_hall",
        Some(json!({ "name": "Entrance" })),
    )
    .await;
    let (_, kitchen, _) = call(
        &h.core,
        &h.bo,
        "PATCH",
        "/places/p_kitchen",
        Some(json!({ "name": "Cooking" })),
    )
    .await;
    // Bo sees only what he may configure.
    let (_, _, list) = call(&h.core, &h.bo, "GET", "/changes", None).await;
    let ids: Vec<&Json> = list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["id"])
        .collect();
    assert_eq!(ids, vec![&json!(kitchen.clone().unwrap())]);
    let (s, _, _) = call(
        &h.core,
        &h.bo,
        "POST",
        &format!("/changes/{}/undo", hall.unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Bo's rights narrowed since: the undo is refused as the rename would be.
    lock(&h.core.model)
        .people
        .get_mut("u_bo")
        .unwrap()
        .rights
        .places
        .insert("p_kitchen".into(), Right::Control);
    let (s, _, e) = call(
        &h.core,
        &h.bo,
        "POST",
        &format!("/changes/{}/undo", kitchen.clone().unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{e}");
    lock(&h.core.model).people.get_mut("u_bo").unwrap().rights.home = Right::Configure;
    let (s, _, e) = call(
        &h.core,
        &h.bo,
        "POST",
        &format!("/changes/{}/undo", kitchen.unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert_eq!(lock(&h.core.model).places["p_kitchen"].name, "Kitchen");
}

#[tokio::test]
async fn a_removed_room_comes_back_with_its_id() {
    let h = home().await;
    let (s, c, _) = call(&h.core, &h.amy, "DELETE", "/places/p_kitchen", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(!lock(&h.core.model).places.contains_key("p_kitchen"));
    let c = c.unwrap();
    let (s, _, back) = call(&h.core, &h.amy, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(s, StatusCode::OK, "{back}");
    assert_eq!(back["what"], json!("place.added"));
    let m = lock(&h.core.model);
    assert_eq!(m.places["p_kitchen"].name, "Kitchen");
    assert_eq!(m.places["p_kitchen"].parent.as_deref(), Some("p_home"));
}

#[tokio::test]
async fn rules_saved_and_deleted_are_undone_with_their_checks() {
    let h = home().await;
    let rule = |level: f64| {
        json!({
            "format": 1, "type": "rule", "id": "evening", "name": "Evening", "enabled": true,
            "when": [{ "id": "t", "kind": "time", "at": "20:00" }],
            "then": [{ "id": "n", "do": "notify", "to": "everyone", "message": [{ "text": format!("{level}") }] }],
        })
    };
    let (s, added, e) = call(&h.core, &h.amy, "POST", "/automation/rules", Some(rule(1.0))).await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let (_, saved, _) = call(
        &h.core,
        &h.amy,
        "PUT",
        "/automation/rules/evening",
        Some(rule(2.0)),
    )
    .await;
    let (s, _, _) = call(
        &h.core,
        &h.amy,
        "POST",
        &format!("/changes/{}/undo", saved.unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let doc = crate::automation::entry_of(&h.core, "p_home", "rule", "evening").unwrap();
    assert_eq!(doc["document"]["then"][0]["message"][0]["text"], json!("1"));
    let (_, deleted, _) = call(&h.core, &h.amy, "DELETE", "/automation/rules/evening", None).await;
    let (s, _, _) = call(
        &h.core,
        &h.amy,
        "POST",
        &format!("/changes/{}/undo", deleted.unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(crate::automation::entry_of(&h.core, "p_home", "rule", "evening").is_some());
    // The rule is as its addition left it again: undoing that removes it.
    // Once it is changed, undoing the addition would drop the later change.
    call(
        &h.core,
        &h.amy,
        "PUT",
        "/automation/rules/evening",
        Some(rule(3.0)),
    )
    .await;
    let (s, _, _) = call(
        &h.core,
        &h.amy,
        "POST",
        &format!("/changes/{}/undo", added.unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    // A rule put back is checked like one being saved.
    let (_, c, _) = call(
        &h.core,
        &h.amy,
        "PUT",
        "/automation/rules/evening",
        Some(rule(4.0)),
    )
    .await;
    lock(&h.core.model).people.remove("u_bo");
    let id = c.unwrap();
    let n: i64 = id[2..].parse().unwrap();
    h.core
        .db
        .call(move |dbs| {
            // The version before names someone who is no longer in the home.
            dbs.home
                .execute(
                    "UPDATE change SET before = replace(before, '\"everyone\"', '[\"u_bo\"]') WHERE id = ?1",
                    [n],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let (s, _, e) = call(&h.core, &h.amy, "POST", &format!("/changes/{id}/undo"), None).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert!(e["problems"].as_array().is_some_and(|p| !p.is_empty()));
}

#[tokio::test]
async fn the_homes_settings_a_screen_and_a_helper() {
    let h = home().await;
    h.core
        .db
        .call(|dbs| {
            dbs.home
                .execute_batch(
                    "INSERT INTO meta (key, value) VALUES ('name', 'Test home'), ('time_zone', 'Europe/London');",
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let (_, c, _) = call(
        &h.core,
        &h.amy,
        "PATCH",
        "/system",
        Some(json!({ "name": "Our flat" })),
    )
    .await;
    let (s, _, _) = call(
        &h.core,
        &h.amy,
        "POST",
        &format!("/changes/{}/undo", c.unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(lock(&h.core.model).meta.name, "Test home");

    let (_, c, _) = call(
        &h.core,
        &h.bo,
        "PUT",
        "/people/u_bo/screen",
        Some(json!({ "format": 1, "hidden_rooms": ["p_hall"] })),
    )
    .await;
    let c = c.unwrap();
    let (s, _, _) = call(&h.core, &h.bo, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(s, StatusCode::OK);
    let (_, _, sc) = call(&h.core, &h.bo, "GET", "/people/u_bo/screen", None).await;
    assert_eq!(sc["own"], json!(false));

    let (s, c, d) = call(
        &h.core,
        &h.amy,
        "POST",
        "/devices/helpers",
        Some(json!({ "name": "Guest mode", "type": "toggle", "place": "p_hall" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let id = d["id"].as_str().unwrap().to_owned();
    let added = c.unwrap();
    let (_, moved, _) = call(
        &h.core,
        &h.amy,
        "PATCH",
        &format!("/devices/{id}"),
        Some(json!({ "place": "p_kitchen", "name": "Guests" })),
    )
    .await;
    let (s, _, _) = call(
        &h.core,
        &h.amy,
        "POST",
        &format!("/changes/{}/undo", moved.unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    {
        let m = lock(&h.core.model);
        assert_eq!(m.devices[&id].place.as_deref(), Some("p_hall"));
        assert_eq!(m.devices[&id].name, "Guest mode");
    }
    // An icon of its own, and undone back to its kind's.
    let (s, iconed, d) = call(
        &h.core,
        &h.amy,
        "PATCH",
        &format!("/devices/{id}"),
        Some(json!({ "icon": "star" })),
    )
    .await;
    assert_eq!((s, &d["icon"]), (StatusCode::OK, &json!("star")));
    let (s, _, _) = call(
        &h.core,
        &h.amy,
        "POST",
        &format!("/changes/{}/undo", iconed.unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(lock(&h.core.model).devices[&id].icon, None);
    let (s, _, e) = call(&h.core, &h.amy, "POST", &format!("/changes/{added}/undo"), None).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert!(!lock(&h.core.model).devices.contains_key(&id));
    // A removed device is listed, and is not undone.
    let (_, _, list) = call(&h.core, &h.amy, "GET", &format!("/changes?subject={id}"), None).await;
    assert_eq!(list["entries"][0]["what"], json!("device.removed"));
    assert_eq!(list["entries"][0]["undo"], json!("not_possible"));
    assert_eq!(list["entries"][0]["undoes"], json!(added));
}

#[tokio::test]
async fn pages_of_the_record() {
    let h = home().await;
    for i in 0..5 {
        call(
            &h.core,
            &h.amy,
            "PATCH",
            "/places/p_hall",
            Some(json!({ "name": format!("Hall {i}") })),
        )
        .await;
    }
    let (_, _, p1) = call(&h.core, &h.amy, "GET", "/changes?limit=2", None).await;
    assert_eq!(p1["entries"].as_array().unwrap().len(), 2);
    let next = p1["next"].as_str().unwrap();
    let (_, _, p2) = call(
        &h.core,
        &h.amy,
        "GET",
        &format!("/changes?limit=10&before={next}"),
        None,
    )
    .await;
    assert_eq!(p2["entries"].as_array().unwrap().len(), 3);
    assert!(p2.get("next").is_none());
    assert_eq!(p2["entries"][2]["subject"]["name"], json!("Hall 4"));
}

#[tokio::test]
async fn the_limits_hold() {
    let dir = std::env::temp_dir().join(format!("homesm-changes-limits-{}", homesm_base::ids::random(8)));
    let db = crate::db::Db::open(&dir).unwrap();
    db.call(|dbs| {
        let home = &dbs.home;
        let now = now_ms();
        // Two old changes, beyond a year.
        for _ in 0..2 {
            home.execute(
                "INSERT INTO change (at, by, what, subject) VALUES (?1, 'u_amy', 'place.changed', 'p_hall')",
                [now - KEEP_MS - DAY],
            )
            .unwrap();
        }
        home.execute(
            "INSERT INTO place (id, name, type, parent, ord) VALUES ('p_hall', 'Hall', 'room', NULL, 0)",
            [],
        )
        .unwrap();
        // Versions of 60 KiB: only the newest fit within the bytes allowed.
        let big = "x".repeat(60 * 1024);
        for _ in 0..90 {
            record(home, Some("u_amy"), "place.changed", "p_hall", Some(json!({ "format": 1, "name": big }))).unwrap();
        }
        let one: i64 = home
            .query_row("SELECT bytes FROM change_version ORDER BY change DESC LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let old: i64 = home
            .query_row("SELECT count(*) FROM change WHERE at < ?1", [now - KEEP_MS], |r| r.get(0))
            .unwrap();
        assert_eq!(old, 0, "a year is kept");
        let kept: i64 = home
            .query_row("SELECT count(*) FROM change WHERE before IS NOT NULL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, MAX_VERSION_BYTES / one);
        // A version larger than a document is not kept at all.
        let huge = "x".repeat(MAX_VERSION + 1);
        record(home, Some("u_amy"), "place.changed", "p_hall", Some(json!({ "format": 1, "name": huge }))).unwrap();
        let (b, bytes): (Option<String>, i64) = home
            .query_row(
                "SELECT c.before, v.bytes FROM change c JOIN change_version v ON v.change = c.id ORDER BY c.id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(b.is_none() && bytes == 0);
        let bytes: i64 = home
            .query_row("SELECT sum(bytes) FROM change_version", [], |r| r.get(0))
            .unwrap();
        assert!(bytes <= MAX_VERSION_BYTES);
        Ok(())
    })
    .await
    .unwrap();
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

/// What a change writes to `home.db`: pages appended to its write-ahead log,
/// each written once more when the log is copied into the file.
#[tokio::test]
async fn what_a_change_writes() {
    let dir = std::env::temp_dir().join(format!("homesm-changes-bytes-{}", homesm_base::ids::random(8)));
    let db = crate::db::Db::open(&dir).unwrap();
    let wal = dir.join("home.db-wal");
    let (plain, recorded, rule_plain, rule_recorded) = db
        .call(move |dbs| {
            let home = &dbs.home;
            home.execute(
                "INSERT INTO place (id, name, type, parent, ord) VALUES ('p_hall', 'Hall', 'room', NULL, 0)",
                [],
            )
            .unwrap();
            let rename = |n: &str| {
                home.execute("UPDATE place SET name = ?1 WHERE id = 'p_hall'", [n]).unwrap();
            };
            let size = || std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
            let restart = || {
                home.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
            };
            restart();
            rename("Entrance");
            let plain = size();
            restart();
            let before = snap(home, "place", "p_hall");
            rename("Lobby");
            record(home, Some("u_amy"), "place.changed", "p_hall", before).unwrap();
            let recorded = size();
            // A rule of 2.5 KB, about the size of the examples' larger ones, saved changed.
            let doc = |n: usize| {
                json!({ "format": 1, "type": "rule", "id": "hall", "name": "Hall", "description": "x".repeat(2300 + n) })
                    .to_string()
            };
            let save = |text: String| {
                home.execute(
                    "INSERT OR REPLACE INTO automation (home, type, id, document, changed) VALUES ('p_home', 'rule', 'hall', ?1, 0)",
                    [text],
                )
                .unwrap();
            };
            save(doc(0));
            restart();
            save(doc(1));
            let rule_plain = size();
            restart();
            let before = snap(home, "rule", "hall");
            save(doc(2));
            record(home, Some("u_amy"), "rule.saved", "hall", before).unwrap();
            let rule_recorded = size();
            Ok((plain, recorded, rule_plain, rule_recorded))
        })
        .await
        .unwrap();
    println!("a room renamed: {plain} bytes to the log without its record, {recorded} with it");
    println!(
        "a rule of 2.5 KB saved: {rule_plain} bytes to the log without its record, {rule_recorded} with it"
    );
    // One page and its frame header more for the change, its version row and the commit.
    assert!(recorded > plain);
    assert!(recorded - plain <= 3 * (4096 + 24), "{plain} {recorded}");
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_change_later_changes_hide_is_not_undone() {
    let h = home().await;
    let rule = json!({
        "format": 1, "type": "rule", "id": "evening", "name": "Evening", "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": "20:00" }],
        "then": [{ "id": "n", "do": "notify", "to": "everyone", "message": [{ "text": "evening" }] }],
    });
    call(&h.core, &h.amy, "POST", "/automation/rules", Some(rule)).await;
    let (_, first, _) = call(&h.core, &h.amy, "DELETE", "/automation/rules/evening", None).await;
    let (_, back, _) = call(
        &h.core,
        &h.amy,
        "POST",
        &format!("/changes/{}/undo", first.clone().unwrap()),
        None,
    )
    .await;
    assert!(back.is_some());
    let (_, second, _) = call(&h.core, &h.amy, "DELETE", "/automation/rules/evening", None).await;
    // Both deletions left no rule; only the latest is undone.
    let (_, _, a) = call(
        &h.core,
        &h.amy,
        "GET",
        &format!("/changes/{}", first.unwrap()),
        None,
    )
    .await;
    let (_, _, b) = call(
        &h.core,
        &h.amy,
        "GET",
        &format!("/changes/{}", second.unwrap()),
        None,
    )
    .await;
    assert_eq!(a["undo"], json!("changed_since"));
    assert_eq!(b["undo"], json!("possible"));
}
