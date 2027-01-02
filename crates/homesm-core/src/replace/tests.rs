//! Replacing a device against a core of its own: the proposal and the
//! names of the parts, the uses the check finds in rules, arrangements and
//! rights and what the new device covers, the swap with its history kept
//! and the old hardware no longer heard, a new device that is in use, and
//! the undo and the undo of that.

use std::path::PathBuf;

use axum::body::Body as HttpBody;
use axum::http::Request as HttpRequest;
use homesm_base::Data;

use super::*;
use crate::core::{Config, TokenRec};
use crate::model::{Person, Place, Rights, ValueNames};

fn part(id: &str, caps: &[&str]) -> proto::Part {
    proto::Part::new(id, caps.iter().map(|c| proto::PartCapability::new(c)).collect())
}

fn device(id: &str, kind: &str, model: &str, parts: Vec<proto::Part>) -> proto::Device {
    proto::Device::new(
        id,
        vec![proto::Identifier::new("mac", id)],
        proto::Availability::Online,
        parts,
    )
    .kind(kind)
    .maker("Maker")
    .model(model)
}

fn rec(id: &str, parts: Vec<proto::Part>) -> DeviceRec {
    DeviceRec {
        id: id.into(),
        home: "p_home".into(),
        module: "m".into(),
        module_device: id.into(),
        name: id.into(),
        kind: "switch".into(),
        kind_declared_by: None,
        place: Some("p_hall".into()),
        hidden: false,
        added: 0,
        info: device(id, "switch", "x", parts),
        parts: BTreeMap::new(),
        last_events: BTreeMap::new(),
        helper: None,
        part_map: BTreeMap::new(),
        replacements: Vec::new(),
        icon: None,
        firmware_run: None,
        person: None,
        waiting: None,
        part_of: None,
    }
}

#[test]
fn the_proposal_takes_the_same_ids_then_the_same_capabilities_then_the_most_in_common() {
    let old = rec(
        "d_old",
        vec![
            part("main", &["onoff"]),
            part("left", &["onoff", "power_measurement"]),
            part("right", &["onoff", "level", "power_measurement"]),
        ],
    );
    let new = rec(
        "d_new",
        vec![
            part("l1", &["onoff", "level"]),
            part("main", &["onoff"]),
            part("l2", &["onoff", "power_measurement"]),
        ],
    );
    let p = propose(&old, &new);
    assert_eq!(p.get("main").map(String::as_str), Some("main"));
    assert_eq!(p.get("left").map(String::as_str), Some("l2"));
    assert_eq!(p.get("right").map(String::as_str), Some("l1"));
    // Nothing in common: no successor.
    let lone = rec("d_new", vec![part("t", &["temperature_measurement"])]);
    assert!(propose(&old, &lone).is_empty());
}

#[test]
fn new_parts_take_the_old_ids_and_keep_their_own_out_of_their_way() {
    let old = rec("d_old", vec![part("main", &["onoff"]), part("aux", &["onoff"])]);
    let new = rec(
        "d_new",
        vec![part("switch_0", &["onoff"]), part("main", &["power_measurement"])],
    );
    let map = BTreeMap::from([("main".to_owned(), "switch_0".to_owned())]);
    let names = renames(&map, &old, &new);
    assert_eq!(names["switch_0"], "main");
    // The new "main" may not take the old "main"'s id, nor the old "aux"'s.
    assert_eq!(names["main"], "main_2");
    let r = replaced(&old, &new, &map, 5);
    let ids: Vec<&str> = r.info.parts.iter().map(|p| p.part.as_str()).collect();
    assert_eq!(ids, ["main", "main_2"]);
    assert_eq!(r.module_part("main"), "switch_0");
    assert_eq!(r.module_part("main_2"), "main");
    assert_eq!(r.core_part("switch_0"), Some("main"));
    assert_eq!(r.core_part("main"), Some("main_2"));
    assert_eq!(r.core_part("other"), Some("other"));
    assert_eq!(r.replacements.len(), 1);
    // A part the module adds later under an id the core gives another is not read.
    let later = r.with_core_parts(device(
        "d_new",
        "switch",
        "x",
        vec![
            part("switch_0", &["onoff"]),
            part("main", &["onoff"]),
            part("main_2", &["onoff"]),
        ],
    ));
    let ids: Vec<&str> = later.parts.iter().map(|p| p.part.as_str()).collect();
    assert_eq!(ids, ["main", "main_2"]);
}

#[test]
fn a_part_keeps_its_kind_and_the_device_its_own() {
    let mut old = rec("d_old", vec![part("main", &["onoff"])]);
    old.kind = "light".into();
    old.kind_declared_by = Some("device".into());
    let mut new = rec("d_new", vec![part("o", &["onoff"]).kind("plug")]);
    new.info.kind = Some("plug".into());
    let map = BTreeMap::from([("main".to_owned(), "o".to_owned())]);
    let r = replaced(&old, &new, &map, 5);
    assert_eq!(r.kind, "light");
    assert_eq!(r.kind_declared_by.as_deref(), Some("person"));
    assert_eq!(r.part_kind("main"), "light");
}

#[test]
fn the_walk_finds_values_targets_groups_cards_and_tiles() {
    let mut m = Model::default();
    for (id, kind, parent) in [("p_home", "home", None), ("p_hall", "room", Some("p_home"))] {
        m.places.insert(
            id.into(),
            Place {
                id: id.into(),
                name: id.into(),
                kind: kind.into(),
                parent: parent.map(Into::into),
                order: 0,
                icon: None,
                home: "p_home".into(),
            },
        );
    }
    let t = Target {
        id: "d_x".into(),
        place: Some("p_hall".into()),
        parts: vec![("main".into(), "light".into())],
    };
    let rule = json!({
        "when": [{ "id": "a", "kind": "value_changes", "value": { "device": "d_x", "part": "main", "capability": "onoff", "value": "on" } },
                 { "id": "b", "kind": "event", "target": { "device": "d_x", "part": "main" }, "capability": "push_button", "event": "pressed" }],
        "then": [{ "id": "c", "do": "command", "target": { "device": "d_x", "part": "main" }, "capability": "onoff", "command": "turn_on" },
                 { "id": "d", "do": "command", "target": { "place": "p_home", "kind": "light", "include_inner_places": true }, "capability": "level", "command": "set_level" },
                 { "id": "e", "do": "command", "target": { "place": "p_home", "kind": "light" }, "capability": "onoff", "command": "turn_on" },
                 { "id": "f", "do": "snapshot", "targets": [{ "device": "d_x", "part": "main" }], "capabilities": ["onoff", "level"], "into": "s" },
                 { "id": "g", "do": "command", "target": { "device": "d_y", "part": "main" }, "capability": "onoff", "command": "turn_on" }]
    });
    let mut f = Vec::new();
    walk(&rule, "", None, None, &t, &m, &mut f);
    // In the order of the places, whatever the order of a document's keys.
    let mut got: Vec<(String, Need, bool)> = f
        .iter()
        .map(|x| (x.at.clone(), x.need.clone(), x.group))
        .collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        got,
        vec![
            (
                "/then/0/target".into(),
                Need::Command("onoff".into(), "turn_on".into()),
                false
            ),
            (
                "/then/1/target".into(),
                Need::Command("level".into(), "set_level".into()),
                true
            ),
            (
                "/then/3/targets/0".into(),
                Need::Capability("onoff".into()),
                false
            ),
            (
                "/then/3/targets/0".into(),
                Need::Capability("level".into()),
                false
            ),
            (
                "/when/0/value".into(),
                Need::Value("onoff".into(), "on".into()),
                false
            ),
            (
                "/when/1/target".into(),
                Need::Event("push_button".into(), "pressed".into()),
                false
            ),
        ]
    );
    let screen = json!({
        "favourites": [{ "device": "d_x" }],
        "rooms": { "p_hall": { "cards": [
            { "type": "graph", "device": "d_x", "part": "main", "options": { "capability": "power_measurement", "value": "power" } },
            { "type": "device", "device": "d_x", "options": { "show": [{ "part": "main", "capability": "onoff", "value": "on" }] } },
            { "type": "device", "device": "d_x", "part": "main" }
        ] } }
    });
    let mut f = Vec::new();
    walk(&screen, "", None, None, &t, &m, &mut f);
    let got: Vec<(String, Option<String>, Need)> = f.into_iter().map(|x| (x.at, x.part, x.need)).collect();
    assert_eq!(
        got,
        vec![
            ("/favourites/0".into(), None, Need::Device),
            (
                "/rooms/p_hall/cards/0".into(),
                Some("main".into()),
                Need::Value("power_measurement".into(), "power".into())
            ),
            (
                "/rooms/p_hall/cards/1".into(),
                Some("main".into()),
                Need::Value("onoff".into(), "on".into())
            ),
            ("/rooms/p_hall/cards/2".into(), Some("main".into()), Need::Part),
        ]
    );
}

#[test]
fn what_the_new_one_lacks_is_named() {
    let new = rec("d_new", vec![part("o", &["onoff"])]);
    let map = BTreeMap::from([("main".to_owned(), "o".to_owned())]);
    let c = |need: Need, part: Option<&str>| cover(&need, part, &map, &new);
    assert_eq!(
        c(Need::Command("onoff".into(), "turn_on".into()), Some("main")),
        Ok(Some("o".into()))
    );
    assert_eq!(
        c(
            Need::Value("power_measurement".into(), "power".into()),
            Some("main")
        ),
        Err("capability")
    );
    assert_eq!(
        c(Need::Command("onoff".into(), "fly".into()), Some("main")),
        Err("command")
    );
    assert_eq!(c(Need::Part, Some("aux")), Err("part"));
    assert_eq!(c(Need::Device, None), Ok(None));
    assert_eq!(
        c(Need::Value("onoff".into(), "on".into()), None),
        Ok(Some("o".into()))
    );
    assert_eq!(
        parse_parts("main:o,aux:").unwrap().get("aux").map(String::as_str),
        Some("")
    );
    assert!(parse_parts("main").is_err());
}

// ------------------------------------------------------------------ against a core

struct Home {
    core: Arc<Core>,
    dir: PathBuf,
    amy: String,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn home() -> Home {
    let dir = std::env::temp_dir().join(format!("homesm-replace-{}", homesm_base::ids::random(8)));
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
    for (id, kind, parent) in [("p_home", "home", None), ("p_hall", "room", Some("p_home"))] {
        let (a, b, c) = (id.to_owned(), kind.to_owned(), parent.map(str::to_owned));
        core.db
            .call(move |dbs| {
                dbs.home
                    .execute(
                        "INSERT INTO place (id, name, type, parent, ord) VALUES (?1, ?1, ?2, ?3, 0)",
                        params![a, b, c],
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
                name: id.into(),
                kind: kind.into(),
                parent: parent.map(Into::into),
                order: 0,
                icon: None,
                home: "p_home".into(),
            },
        );
    }
    let rights = Rights::administrator();
    let r2 = serde_json::to_string(&rights).unwrap();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO person (id, name, user, password_hash, rights, created) VALUES ('u_amy', 'Amy', 'amy', '', ?1, 0)",
                    params![r2],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&core.model).people.insert(
        "u_amy".into(),
        Person {
            id: "u_amy".into(),
            name: "Amy".into(),
            user: Some("amy".into()),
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
            id: "t_amy".into(),
            person: "u_amy".into(),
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
    Home {
        core,
        dir,
        amy: secret,
    }
}

async fn call(h: &Home, method: &str, path: &str, body: Option<Json>) -> (StatusCode, Option<String>, Json) {
    let app = Router::new()
        .nest("/api/v1", crate::api::routes())
        .layer(axum::middleware::from_fn_with_state(
            h.core.clone(),
            crate::changes::track,
        ))
        .with_state(h.core.clone());
    // An undo's steps go through the same service, as in the program.
    let undo = crate::changes::Api::of(app.clone());
    let app = tower::Layer::layer(&axum::Extension(undo), app);
    let b = HttpRequest::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("authorization", format!("Bearer {}", h.amy));
    let req = match body {
        Some(j) => b
            .header("content-type", "application/json")
            .body(HttpBody::from(j.to_string())),
        None => b.header("content-length", "0").body(HttpBody::empty()),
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
    let j = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
    (status, change, j)
}

fn id_of(core: &Core, module: &str, mdev: &str) -> Option<String> {
    lock(&core.model).device_id_for(module, mdev).cloned()
}

fn value_id(core: &Core, key: (&str, &str, &str, &str)) -> Option<i64> {
    let k: ValueNames = (key.0.into(), key.1.into(), key.2.into(), key.3.into());
    lock(&core.model).value_ids.get(&k).copied()
}

fn on(core: &Arc<Core>, module: &str, mdev: &str, part: &str, v: bool) {
    core.module_readings(
        module,
        vec![proto::Reading::new(mdev, part, "onoff", "on", Data::Bool(v))],
    );
}

#[tokio::test]
async fn a_zigbee_plug_replaced_by_a_shelly_relay_keeps_everything_and_comes_back_on_undo() {
    let h = home().await;
    let core = &h.core;
    core.module_devices(
        "zigbee",
        vec![device(
            "a4c1",
            "plug",
            "TRETAKT smart plug",
            vec![part("main", &["onoff", "power_measurement"])],
        )],
        false,
    );
    let old = id_of(core, "zigbee", "a4c1").unwrap();
    let (s, _, _) = call(
        &h,
        "PATCH",
        &format!("/devices/{old}"),
        Some(json!({ "name": "Hall relay", "place": "p_hall" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    on(core, "zigbee", "a4c1", "main", true);
    let history = value_id(core, (&old, "main", "onoff", "on")).unwrap();
    core.module_devices(
        "shelly",
        vec![device(
            "shellyplus1-a8",
            "switch",
            "Shelly Plus 1",
            vec![part("switch_0", &["onoff"])],
        )],
        false,
    );
    let new = id_of(core, "shelly", "shellyplus1-a8").unwrap();
    on(core, "shelly", "shellyplus1-a8", "switch_0", false);

    // A rule that switches it and one that reads its power; a card; a right.
    for (id, when, then) in [
        (
            "hall_at_night",
            json!({ "id": "t", "kind": "value_changes", "value": { "device": old, "part": "main", "capability": "onoff", "value": "on" } }),
            json!({ "id": "s", "do": "command", "target": { "device": old, "part": "main" }, "capability": "onoff", "command": "turn_off" }),
        ),
        (
            "hall_power",
            json!({ "id": "t", "kind": "becomes_true", "expr": { "op": "gt", "args": [
                { "value": { "device": old, "part": "main", "capability": "power_measurement", "value": "power" } },
                { "number": 100, "unit": "watt" } ] } }),
            json!({ "id": "s", "do": "command", "target": { "device": old, "part": "main" }, "capability": "onoff", "command": "turn_off" }),
        ),
    ] {
        let doc = json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "when": [when], "then": [then] });
        let (s, _, j) = call(&h, "POST", "/automation/rules", Some(doc)).await;
        assert!(s.is_success(), "{j}");
    }
    let screen = json!({ "format": 1, "rooms": { "p_hall": { "cards": [{ "type": "device", "device": old, "part": "main" }] } } });
    let (s, _, j) = call(&h, "PUT", "/system/screen", Some(screen)).await;
    assert!(s.is_success(), "{j}");

    // The check: the proposal, the uses and what the new one lacks.
    let (s, _, c) = call(
        &h,
        "GET",
        &format!("/devices/{old}/replace/check?with={new}"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(c["proposed"], json!({ "main": "switch_0" }));
    assert_eq!(c["parts"], json!({ "main": "switch_0" }));
    let uses = c["uses"].as_array().unwrap();
    assert_eq!(uses.len(), 5, "{c}");
    assert_eq!((c["covered"].as_u64(), c["missing"].as_u64()), (Some(4), Some(1)));
    let lacking: Vec<&Json> = uses.iter().filter(|u| u["covered"] == false).collect();
    assert_eq!(lacking[0]["in"]["id"], "hall_power");
    assert_eq!(lacking[0]["lacks"], "capability");
    assert!(
        c["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "module")
    );
    assert!(
        c["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "kind")
    );
    assert_eq!(c["in_use"], json!([]));
    // A mapping with no successor: every use of the part is not covered.
    let (_, _, c2) = call(
        &h,
        "GET",
        &format!("/devices/{old}/replace/check?with={new}&parts=main:"),
        None,
    )
    .await;
    assert_eq!(c2["covered"].as_u64(), Some(0), "{c2}");
    let (s, _, _) = call(
        &h,
        "GET",
        &format!("/devices/{old}/replace/check?with={new}&parts=main:nope"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (s, _, _) = call(
        &h,
        "GET",
        &format!("/devices/{old}/replace/check?with={old}"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);

    // The new device in use: refused until that changes.
    let fav = json!({ "format": 1, "favourites": [{ "device": new }],
        "rooms": { "p_hall": { "cards": [{ "type": "device", "device": old, "part": "main" }] } } });
    call(&h, "PUT", "/system/screen", Some(fav)).await;
    let (s, _, j) = call(
        &h,
        "POST",
        &format!("/devices/{old}/replace"),
        Some(json!({ "with": new })),
    )
    .await;
    assert_eq!(
        (s, j["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("in_use")),
        "{j}"
    );
    let screen = json!({ "format": 1, "rooms": { "p_hall": { "cards": [{ "type": "device", "device": old, "part": "main" }] } } });
    call(&h, "PUT", "/system/screen", Some(screen)).await;

    // The swap.
    let (s, change, r) = call(
        &h,
        "POST",
        &format!("/devices/{old}/replace"),
        Some(json!({ "with": new })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let change = change.expect("the replacement names its change");
    let d = &r["device"];
    assert_eq!(
        (d["id"].as_str(), d["name"].as_str(), d["place"].as_str()),
        (Some(old.as_str()), Some("Hall relay"), Some("p_hall"))
    );
    assert_eq!(
        (d["module"].as_str(), d["module_device"].as_str()),
        (Some("shelly"), Some("shellyplus1-a8"))
    );
    assert_eq!(d["parts"][0]["id"], "main");
    assert_eq!(d["kind"], "plug");
    assert_eq!(d["replacements"][0]["before"]["model"], "TRETAKT smart plug");
    assert_eq!(d["replacements"][0]["after"]["model"], "Shelly Plus 1");
    assert_eq!(r["removal"]["state"], "not_running");
    assert_eq!(r["carried_over"]["state"], "none");
    let (s, _, _) = call(&h, "GET", &format!("/devices/{new}"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // The new hardware's live value is the device's now.
    let st = lock(&core.model)
        .values
        .get(&(old.clone(), "main".into(), "onoff".into(), "on".into()))
        .map(|v| v.data.clone());
    assert_eq!(st, Some(Data::Bool(false)));
    // Its readings go on under the same value; the old hardware is not heard.
    on(core, "shelly", "shellyplus1-a8", "switch_0", true);
    assert_eq!(value_id(core, (&old, "main", "onoff", "on")), Some(history));
    on(core, "zigbee", "a4c1", "main", false);
    let st = lock(&core.model)
        .values
        .get(&(old.clone(), "main".into(), "onoff".into(), "on".into()))
        .map(|v| v.data.clone());
    assert_eq!(st, Some(Data::Bool(true)));
    // Inventory updates keep the core's part ids.
    core.module_devices(
        "shelly",
        vec![device(
            "shellyplus1-a8",
            "switch",
            "Shelly Plus 1",
            vec![part("switch_0", &["onoff"])],
        )],
        false,
    );
    assert_eq!(lock(&core.model).devices[&old].info.parts[0].part, "main");
    // The old hardware its module still lists is not added again.
    let broken = || {
        device(
            "a4c1",
            "plug",
            "TRETAKT smart plug",
            vec![part("main", &["onoff"])],
        )
    };
    core.module_devices("zigbee", vec![broken()], true);
    assert!(id_of(core, "zigbee", "a4c1").is_none());
    let (_, _, act) = call(
        &h,
        "GET",
        &format!("/history/activity?device={old}&limit=5"),
        None,
    )
    .await;
    assert!(
        act["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["what"] == "replaced"),
        "{act}"
    );

    // Undo: the old hardware back, the new device with its own id.
    let (s, _, u) = call(&h, "POST", &format!("/changes/{change}/undo"), None).await;
    assert_eq!(s, StatusCode::OK, "{u}");
    assert_eq!(u["undoes"].as_str(), Some(change.as_str()));
    assert_eq!(id_of(core, "zigbee", "a4c1").as_deref(), Some(old.as_str()));
    assert_eq!(
        id_of(core, "shelly", "shellyplus1-a8").as_deref(),
        Some(new.as_str())
    );
    let (_, _, d) = call(&h, "GET", &format!("/devices/{old}"), None).await;
    assert_eq!(
        (d["module"].as_str(), d["name"].as_str()),
        (Some("zigbee"), Some("Hall relay"))
    );
    assert!(d.get("replacements").is_none(), "{d}");
    let (_, _, n) = call(&h, "GET", &format!("/devices/{new}"), None).await;
    assert_eq!(n["parts"][0]["id"], "switch_0");
    on(core, "shelly", "shellyplus1-a8", "switch_0", false);
    assert!(value_id(core, (&new, "switch_0", "onoff", "on")).is_some());

    // The undo undone: replaced again, as a person would.
    let (s, _, again) = call(
        &h,
        "POST",
        &format!("/changes/{}/undo", u["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{again}");
    assert_eq!(
        id_of(core, "shelly", "shellyplus1-a8").as_deref(),
        Some(old.as_str())
    );
    assert!(id_of(core, "zigbee", "a4c1").is_none());
    let (s, _, _) = call(&h, "GET", &format!("/devices/{new}"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Paired again, it is a device of its own.
    core.module_devices("zigbee", vec![broken().joined_at(now_ms() + 1_000)], false);
    let back = id_of(core, "zigbee", "a4c1").expect("joined again");
    assert_ne!(back, old);
}

/// The stored reading and change of a value before `t`, as the readers
/// find them walking from the model's times (`known_report`), and as wave
/// 36 read them: the newest row before it.
async fn newest_before(core: &Arc<Core>, key: (&str, &str, &str, &str), state: bool, t: i64) -> (Json, Json) {
    let k: ValueNames = (key.0.into(), key.1.into(), key.2.into(), key.3.into());
    let (vid, known) = {
        let m = lock(&core.model);
        (m.value_ids[&k], crate::history::known_report(&m, &k, state))
    };
    core.db
        .call(move |dbs| {
            let from = t - DAY;
            Ok(if state {
                (
                    json!(crate::history::read_state_before(dbs, vid, t, known)),
                    json!(crate::history::read_states(dbs, vid, from, t - 1, 100_000)?.last()),
                )
            } else {
                (
                    json!(crate::history::read_number_before(dbs, vid, t, known)),
                    json!(crate::history::read_numbers(dbs, vid, from, t - 1, 100_000)?.last()),
                )
            })
        })
        .await
        .unwrap()
}

/// A new device paired early, its last change and reading more than an
/// hour older than the old hardware's newest rows, takes the old one's
/// place: the change and the reading before now are still the old
/// hardware's newest stored rows, as the older program read them; after the undo, the
/// new device's own and the old one's newest rows again.
#[tokio::test]
async fn a_replacement_whose_readings_are_older_hides_no_newer_row() {
    use homesm_base::time::HOUR;
    let h = home().await;
    let core = &h.core;
    let now = now_ms();
    let at = |mdev: &str, part: &str, cap: &str, value: &str, data: Data, t: i64| {
        proto::Reading::new(mdev, part, cap, value, data).at(t)
    };
    core.module_devices(
        "zigbee",
        vec![device(
            "a4c1",
            "plug",
            "TRETAKT smart plug",
            vec![part("main", &["onoff", "power_measurement"])],
        )],
        false,
    );
    let old = id_of(core, "zigbee", "a4c1").unwrap();
    for (on, watts, t) in [(true, 40.0, now - 6 * HOUR), (false, 0.0, now - 3 * HOUR)] {
        core.module_readings(
            "zigbee",
            vec![
                at("a4c1", "main", "onoff", "on", Data::Bool(on), t),
                at(
                    "a4c1",
                    "main",
                    "power_measurement",
                    "power",
                    Data::Number(watts),
                    t,
                ),
            ],
        );
    }
    core.module_devices(
        "shelly",
        vec![device(
            "shellyplus1pm-a8",
            "plug",
            "Shelly Plus 1PM",
            vec![part("switch_0", &["onoff", "power_measurement"])],
        )],
        false,
    );
    let new = id_of(core, "shelly", "shellyplus1pm-a8").unwrap();
    core.module_readings(
        "shelly",
        vec![
            at(
                "shellyplus1pm-a8",
                "switch_0",
                "onoff",
                "on",
                Data::Bool(true),
                now - 5 * HOUR,
            ),
            at(
                "shellyplus1pm-a8",
                "switch_0",
                "power_measurement",
                "power",
                Data::Number(12.0),
                now - 5 * HOUR,
            ),
        ],
    );
    assert!(core.flush(false).await);
    let (s, change, r) = call(
        &h,
        "POST",
        &format!("/devices/{old}/replace"),
        Some(json!({ "with": new })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let on = (old.as_str(), "main", "onoff", "on");
    let power = (old.as_str(), "main", "power_measurement", "power");
    let t = now + 1;
    let (got, want) = newest_before(core, on, true, t).await;
    assert_eq!(got, want, "the change before now");
    assert_eq!(want, json!([now - 3 * HOUR, 0]));
    let (got, want) = newest_before(core, power, false, t).await;
    assert_eq!(got, want, "the reading before now");
    assert_eq!(want, json!([now - 3 * HOUR, 0.0]));
    // The times it had are kept with the last values, for the next start.
    assert!(core.flush(false).await);
    let ids = [on, power].map(|k| value_id(core, k).unwrap());
    let ahead = core
        .db
        .call(move |dbs| {
            ids.iter()
                .map(|id| {
                    dbs.state
                        .query_row("SELECT at, since FROM ahead WHERE value_id = ?1", [id], |r| {
                            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                        })
                        .map_err(|e| e.to_string())
                })
                .collect::<Result<Vec<_>, String>>()
        })
        .await
        .unwrap();
    assert_eq!(ahead, vec![(now - 3 * HOUR, now - 3 * HOUR); 2]);

    // The undo: each device's own newest rows.
    let (s, _, u) = call(&h, "POST", &format!("/changes/{}/undo", change.unwrap()), None).await;
    assert_eq!(s, StatusCode::OK, "{u}");
    for (key, state, newest) in [
        (
            (new.as_str(), "switch_0", "onoff", "on"),
            true,
            json!([now - 5 * HOUR, 1]),
        ),
        (
            (new.as_str(), "switch_0", "power_measurement", "power"),
            false,
            json!([now - 5 * HOUR, 12.0]),
        ),
    ] {
        let (got, want) = newest_before(core, key, state, t).await;
        assert_eq!((&got, &want), (&newest, &newest), "{key:?}");
    }
}

#[test]
fn a_groups_and_a_panels_screens_are_uses_named_for_an_administrator() {
    let mut m = Model::default();
    m.groups.by_id.insert(
        "g_kids".into(),
        crate::groups::Group {
            id: "g_kids".into(),
            home: "p_home".into(),
            preset: None,
            name: Some("Kids".into()),
            rights: Rights::default(),
            role: homesm_rules::Role::Resident,
            made: 0,
            parent: None,
        },
    );
    let t = Target {
        id: "d_x".into(),
        place: None,
        parts: vec![("main".into(), "light".into())],
    };
    let layer =
        json!({ "format": 2, "favourites": ["d_x"], "screens": { "panel": { "favourites": ["d_x/main"] } } });
    let src = Sources {
        docs: Vec::new(),
        screens: vec![
            ("group:g_kids".into(), layer.clone(), None),
            ("panel:pn_hall".into(), layer.clone(), Some("Hallway".into())),
        ],
        helpers: Vec::new(),
        channels: Vec::new(),
        tokens: Vec::new(),
    };
    let (uses, n) = uses_of(&src, &m, &t, true, 10);
    assert_eq!(n, 4, "the layer's favourites, and its layout's for a panel");
    let got: Vec<(&str, &str, Option<&str>, &str)> = uses
        .iter()
        .map(|u| {
            (
                u.owner.kind,
                u.owner.id.as_str(),
                u.owner.name.as_deref(),
                u.found.at.as_str(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("screen", "group:g_kids", Some("Kids"), "/favourites/0"),
            (
                "screen",
                "group:g_kids",
                Some("Kids"),
                "/screens/panel/favourites/0"
            ),
            ("screen", "panel:pn_hall", Some("Hallway"), "/favourites/0"),
            (
                "screen",
                "panel:pn_hall",
                Some("Hallway"),
                "/screens/panel/favourites/0"
            ),
        ]
    );
    // Whose they are is for administrators.
    let (uses, _) = uses_of(&src, &m, &t, false, 10);
    assert!(uses.iter().all(|u| u.owner.name.is_none()));
}
