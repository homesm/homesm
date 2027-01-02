//! Moving a home through the API as the program serves it: a home packaged
//! with its history and brought into a second core's data folder, its
//! devices matched where the hardware is there and waiting where it is not,
//! loaded by a core that starts on that folder, and a waiting device linked
//! when its hardware joins; no secret in a package; the limits of a
//! package; one home restored from a backup with another home untouched; a
//! home moved away; the sizes of a package.

use std::sync::Arc;

use axum::body::Body as HttpBody;
use axum::http::{Request as HttpRequest, StatusCode};
use homesm_protocol as proto;
use rusqlite::params;
use serde_json::{Value as Json, json};

use crate::api::tests::{As, PASSWORD, call, home, person, session};
use crate::core::{Config, Core, lock};
use crate::model::{Right, Rights};

async fn ask(core: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> (StatusCode, Json) {
    let a = call(core, As::Cookie(s), Some("127.0.0.1"), method, path, body, &[]).await;
    (a.status, a.json)
}

/// A request with a body of bytes, answering the bytes.
async fn raw(
    core: &Arc<Core>,
    s: &str,
    method: &str,
    path: &str,
    body: Vec<u8>,
    kind: &str,
) -> (StatusCode, Vec<u8>) {
    let app = axum::Router::new()
        .nest("/api/v1", crate::api::routes())
        .with_state(core.clone());
    let app = tower::Layer::layer(&axum::middleware::from_fn(crate::installation::route_home), app);
    let req = HttpRequest::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("x-requested-with", "test")
        .header("cookie", format!("{}={s}", crate::api::COOKIE))
        .header("content-type", kind)
        .extension(axum::extract::ConnectInfo(std::net::SocketAddr::new(
            "127.0.0.1".parse().unwrap(),
            50_000,
        )))
        .body(HttpBody::from(body))
        .unwrap();
    let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let status = r.status();
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    (status, bytes.to_vec())
}

/// A device of the module `sim`, not running, reported into `home`.
fn device(core: &Arc<Core>, home: &str, id: &str, mac: &str, model: &str) -> String {
    lock(&core.adding).hint("sim", id, home);
    let d = proto::Device::new(
        id,
        vec![proto::Identifier::new("mac", mac)],
        proto::Availability::Online,
        vec![proto::Part::new(
            "main",
            vec![
                proto::PartCapability::new("onoff"),
                proto::PartCapability::new("power_measurement"),
            ],
        )],
    )
    .kind("plug")
    .model(model);
    core.module_devices("sim", vec![d], false);
    lock(&core.model).device_id_for("sim", id).cloned().unwrap()
}

async fn finished(core: &Arc<Core>, op: &str) -> Json {
    for _ in 0..500 {
        if let Some(o) = lock(&core.ops).get(op).filter(|o| o.is_final()) {
            return o.json();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the operation {op} did not end");
}

/// A core of its own on a data folder that exists.
async fn open(dir: &std::path::Path) -> Arc<Core> {
    Core::open(Config {
        data_dir: dir.to_owned(),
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
    .unwrap()
}

/// A value of a device with readings, one a minute up to now, written to
/// their weeks' history files as the writer writes them.
async fn readings(core: &Arc<Core>, device: &str, n: usize) -> i64 {
    let key = (
        device.to_owned(),
        "main".to_owned(),
        "power_measurement".to_owned(),
        "power".to_owned(),
    );
    let (vid, _) = lock(&core.model).value_id(&key);
    let k2 = key.clone();
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .execute(
                    "INSERT OR IGNORE INTO value (id, device, part, capability, value) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![vid, k2.0, k2.1, k2.2, k2.3],
                )
                .map_err(e)?;
            let now = homesm_base::time::now_ms();
            // Each reading in its own week's file, as the writer puts it.
            let mut weeks: std::collections::BTreeMap<String, Vec<(i64, f64)>> = Default::default();
            for i in 0..n {
                let t = now - (n - i) as i64 * 60_000;
                weeks
                    .entry(crate::db::week_name(t))
                    .or_default()
                    .push((t, 20.0 + (i % 10) as f64));
            }
            for (week, rows) in weeks {
                let c = dbs.history_named(&week)?;
                c.execute_batch("BEGIN").map_err(e)?;
                for (t, x) in rows {
                    c.execute(
                        &format!(
                            "INSERT OR IGNORE INTO sample (b, value_id, t, v) VALUES (?2 / {}, ?1, ?2, ?3)",
                            crate::db::SAMPLE_BUCKET
                        ),
                        params![vid, t, x],
                    )
                    .map_err(e)?;
                }
                c.execute_batch("COMMIT").map_err(e)?;
            }
            dbs.stats
                .execute(
                    &format!(
                        "INSERT INTO stat_hour (d, value_id, start, mean, min, max, sum, last)
                         VALUES (?2 / {}, ?1, ?2, 21.0, 20.0, 29.0, NULL, 25.0)",
                        crate::db::HOUR_BUCKET
                    ),
                    params![vid, now - 3_600_000],
                )
                .map_err(e)?;
            Ok(())
        })
        .await
        .unwrap();
    vid
}

/// Readings in every week's history file.
async fn samples(core: &Arc<Core>) -> i64 {
    samples_where(core, "1").await
}

/// A device's readings in every week's history file.
async fn samples_of(core: &Arc<Core>, device: &str) -> i64 {
    let ids: Vec<String> = lock(&core.model)
        .value_ids
        .iter()
        .filter(|(k, _)| k.0 == device)
        .map(|(_, v)| v.to_string())
        .collect();
    samples_where(
        core,
        &format!(
            "value_id IN ({})",
            if ids.is_empty() {
                "0".to_owned()
            } else {
                ids.join(",")
            }
        ),
    )
    .await
}

async fn samples_where(core: &Arc<Core>, cond: &str) -> i64 {
    let sql = format!("SELECT count(*) FROM sample WHERE {cond}");
    core.db
        .call(move |dbs| {
            let mut n = 0;
            for w in dbs.week_names() {
                n += dbs
                    .history_named(&w)?
                    .query_row(&sql, [], |r| r.get::<_, i64>(0))
                    .map_err(|e| e.to_string())?;
            }
            Ok(n)
        })
        .await
        .unwrap()
}

/// Lines of a package, each as JSON.
fn lines(bytes: &[u8]) -> Vec<Json> {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// A garden flat beside the first home: a room, two plugs, a helper, a list
/// with an item, a rule naming a plug and the room, a screen, a person
/// without a sign-in tracked there, readings. Answers the session, the
/// home's id and the two plugs.
async fn garden(h: &crate::api::tests::Home) -> (String, String, String, String) {
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let (st, g) = ask(
        &h.core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{g}");
    let gid = g["id"].as_str().unwrap().to_owned();
    // Energy on in it, as its administrator turns it on (energy/switch.rs).
    crate::api::tests::energy_on(&h.core, &gid).await;
    crate::energy::device::ensure(&h.core);
    let f = |p: &str| format!("/homes/{gid}/api{p}");
    let (st, room) = ask(
        &h.core,
        &s,
        "POST",
        &f("/places"),
        Some(json!({ "name": "Kitchen", "type": "room", "parent": gid })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{room}");
    let kitchen = room["id"].as_str().unwrap().to_owned();
    let (st, t) = ask(
        &h.core,
        &s,
        "PATCH",
        &format!("/installation/homes/{gid}"),
        Some(json!({ "time_zone": "Europe/London", "location": { "latitude": 50.12, "longitude": -5.53 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    let lamp = device(&h.core, &gid, "dev-lamp", "aa:bb:cc:00:00:01", "Lamp plug");
    let fan = device(&h.core, &gid, "dev-fan", "aa:bb:cc:00:00:02", "Fan plug");
    let (st, d) = ask(
        &h.core,
        &s,
        "PATCH",
        &f(&format!("/devices/{lamp}")),
        Some(json!({ "name": "Kitchen lamp", "place": kitchen })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let (st, hl) = ask(
        &h.core,
        &s,
        "POST",
        &f("/devices/helpers"),
        Some(json!({ "name": "Away", "type": "toggle" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{hl}");
    let (st, list) = ask(
        &h.core,
        &s,
        "POST",
        &f("/lists"),
        Some(json!({ "name": "Shopping" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{list}");
    let lid = list["id"].as_str().unwrap().to_owned();
    let (st, it) = ask(
        &h.core,
        &s,
        "POST",
        &f(&format!("/lists/{lid}/items")),
        Some(json!({ "text": "Milk", "quantity": "2 l", "section": "dairy" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{it}");
    // Sections of its own go with it.
    let (st, sections) = ask(
        &h.core,
        &s,
        "PUT",
        &f(&format!("/lists/{lid}/sections")),
        Some(json!({ "sections": [
            { "id": "dairy", "name": "Cold", "icon": "milk", "color": "blue" },
            { "name": "Garden", "icon": "flower", "color": "green" }
        ] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sections}");
    let rule = json!({
        "format": 1, "type": "rule", "id": "night", "name": "Night", "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": "23:00" }],
        "then": [
            { "id": "off", "do": "command", "target": { "device": lamp, "part": "main" }, "capability": "onoff", "command": "turn_off" },
            { "id": "fan", "do": "command", "target": { "device": fan, "part": "main" }, "capability": "onoff", "command": "turn_off" }
        ],
    });
    let (st, r) = ask(&h.core, &s, "POST", &f("/automation/rules"), Some(rule)).await;
    assert_eq!(st, StatusCode::CREATED, "{r}");
    let (g2, l2, k2, f2) = (gid.clone(), lamp.clone(), kitchen.clone(), fan.clone());
    h.core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .execute(
                    "INSERT INTO person (id, name, rights, created, colour) VALUES ('u_mia', 'Mia', '{}', 1, 'amber')",
                    [],
                )
                .map_err(e)?;
            // What the children call Amy, and Mia's four wishes.
            dbs.home
                .execute_batch(
                    "UPDATE person SET kids_name = 'Mum' WHERE id = 'u_amy';
                     INSERT INTO person_wish (person, slot, icon, text) VALUES
                        ('u_mia', 0, '🛝', 'Playground'), ('u_mia', 1, '🍦', 'Ice cream'),
                        ('u_mia', 2, '👵', 'Visit Oma'), ('u_mia', 3, '🦁', 'Zoo');",
                )
                .map_err(e)?;
            dbs.home
                .execute(
                    "INSERT INTO person_presence (home, person, role, tracking, share, leave_delay_ms, sources)
                     VALUES (?1, 'u_mia', 'resident', 1, 'household', 120000, ?2),
                            (?1, 'u_amy', 'visitor', 1, 'household', 120000, '[]')",
                    params![g2, json!([{ "device": l2, "part": "main" }]).to_string()],
                )
                .map_err(e)?;
            dbs.home
                .execute(
                    "INSERT INTO screen (home, owner, document, changed) VALUES (?1, 'home', ?2, 1)",
                    params![g2, json!({ "format": 1, "rooms": [k2] }).to_string()],
                )
                .map_err(e)?;
            dbs.home
                .execute(
                    "INSERT INTO screen (home, owner, document, changed) VALUES (?1, 'person:u_mia', ?2, 1)",
                    params![g2, json!({ "format": 2, "favourites": [l2] }).to_string()],
                )
                .map_err(e)?;
            dbs.home
                .execute(
                    "INSERT INTO quiet_hours (home, doc) VALUES (?1, ?2)",
                    params![g2, json!({ "on": true, "from": "21:30", "until": "06:30", "places": [k2] }).to_string()],
                )
                .map_err(e)?;
            // A budget, whose alert Mia turned on.
            dbs.home
                .execute(
                    "INSERT INTO energy_budget (home, doc) VALUES (?1, '{\"format\":1,\"cost\":80.0}')",
                    params![g2],
                )
                .map_err(e)?;
            dbs.home
                .execute(
                    "INSERT INTO energy_budget_alert (home, person) VALUES (?1, 'u_mia')",
                    params![g2],
                )
                .map_err(e)?;
            // Its own tariffs: a device price naming the fan, and gas.
            let tariffs = crate::energy::tariffs::parse(
                &json!({ "currency": "GBP", "media": {
                    "electricity": { "tariffs": [{ "valid_from": null, "price": { "kind": "device", "device": f2, "fallback": 0.3 } }] },
                    "gas": { "billing_day": 5, "tariffs": [{ "valid_from": "2026-01-01", "price": { "kind": "fixed", "per_unit": 0.07 } }] },
                } }),
                false,
            )
            .map_err(|x| x.message)?;
            crate::energy::tariffs::write(&dbs.home, &g2, Some(&tariffs))?;
            // Its main fuse.
            let fuse = crate::energy::phases::MainFuse {
                amps: 25,
                phases: 3,
                volts: 230,
            };
            crate::energy::phases::write(&dbs.home, &g2, Some(&fuse))?;
            Ok(tariffs)
        })
        .await
        .map(|t| lock(&h.core.model).tariffs.set(&gid, Some(t)))
        .unwrap();
    readings(&h.core, &lamp, 300).await;
    (s, gid, lamp, fan)
}

#[tokio::test]
async fn a_home_comes_into_another_installation_with_its_devices_matched_and_waiting() {
    let a = home().await;
    let (sa, gid, lamp, fan) = garden(&a).await;
    // The package, with its history.
    let (st, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package?history=true"),
        Vec::new(),
        "application/json",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ls = lines(&pkg);
    assert!(
        ls[0]["package"]["format"] == 2 && ls[0]["package"]["home"]["id"] == gid.as_str(),
        "{}",
        ls[0]
    );
    assert_eq!(ls.last().unwrap()["end"]["lines"], ls.len() - 1);
    assert_eq!(ls[0]["package"]["home"]["time_zone"], "Europe/London");
    // Energy on in it: on in the home it comes into (energy/switch.rs).
    assert_eq!(ls[0]["package"]["home"]["energy_on"], json!(true));
    assert_eq!(ls[0]["package"]["home"]["location"]["longitude"], -5.53);
    let count = |k: &str| ls.iter().filter(|l| l.get(k).is_some()).count();
    // Its devices and its Energy device, made with the home.
    assert_eq!((count("place"), count("device"), count("document")), (2, 5, 1));
    assert_eq!(
        (
            count("helper"),
            count("list_item"),
            count("person"),
            count("screen"),
            count("quiet_hours")
        ),
        (1, 1, 2, 2, 1)
    );
    let tariffs = ls
        .iter()
        .find_map(|l| l.get("tariffs"))
        .expect("the tariffs' line");
    assert_eq!(
        (
            tariffs["document"]["currency"].as_str(),
            tariffs["document"]["media"]["electricity"]["tariffs"][0]["price"]["device"].as_str(),
            tariffs["document"]["media"]["gas"]["billing_day"].as_i64()
        ),
        (Some("GBP"), Some(fan.as_str()), Some(5)),
        "{tariffs}"
    );
    assert_eq!(
        ls.iter().find_map(|l| l.get("energy_settings")),
        Some(&json!({ "phases_apart": false, "main_fuse": { "amps": 25, "phases": 3, "volts": 230 } })),
        "the home's energy settings"
    );
    assert_eq!(count("list"), 1, "the list's kind");
    assert_eq!(
        ls.iter().find_map(|l| l.get("energy_budget")),
        Some(&json!({ "document": { "format": 1, "cost": 80.0 }, "alert": ["u_mia"] })),
        "the budget, with who turned its alert on"
    );
    let person_line = |id: &str| {
        ls.iter()
            .find_map(|l| l.get("person").filter(|p| p["id"] == id))
            .cloned()
            .unwrap()
    };
    assert_eq!(person_line("u_amy")["kids_name"], "Mum");
    let mia_line = person_line("u_mia");
    assert_eq!(
        mia_line["wishes"][2],
        json!({ "icon": "👵", "text": "Visit Oma" }),
        "{mia_line}"
    );
    assert_eq!(mia_line["wishes"].as_array().map(Vec::len), Some(4), "{mia_line}");
    let item = ls.iter().find_map(|l| l.get("list_item")).unwrap();
    assert_eq!(item["added_by"], "person:u_amy", "{item}");
    assert_eq!(item["more"]["shop"]["quantity"], "2 l", "{item}");
    let list_line = ls.iter().find_map(|l| l.get("list")).unwrap();
    assert_eq!(list_line["more"]["sections"][0]["name"], "Cold", "{list_line}");
    let power = ls
        .iter()
        .find_map(|l| {
            l.get("value")
                .filter(|v| v[1] == lamp.as_str() && v[2] == "main" && v[3] == "power_measurement")
        })
        .map(|v| v[0].clone())
        .expect("the lamp's power is a value of the package");
    assert_eq!(
        ls.iter()
            .filter(|l| l.get("sample").is_some_and(|x| x[0] == power))
            .count(),
        300
    );
    assert!(count("stat") >= 1);

    // Another installation: a hub set up just now, where the lamp was
    // paired again; the fan is not here.
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    let here = device(&b.core, "p_home", "dev-lamp-2", "AA:BB:CC:00:00:01", "Lamp plug");
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg.clone(),
        "application/x-ndjson",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
    let check: Json = serde_json::from_slice(&check).unwrap();
    let fate = |id: &str| {
        check["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == id)
            .cloned()
            .unwrap_or(Json::Null)
    };
    assert_eq!(fate(&lamp)["fate"], "matched", "{check}");
    assert_eq!(check["home"]["time_zone"], "Europe/London", "{check}");
    assert_eq!(fate(&lamp)["with"]["id"], here.as_str());
    assert_eq!(
        (fate(&fan)["fate"].as_str(), fate(&fan)["why"].as_str()),
        (Some("waiting"), Some("no_match"))
    );
    assert!(
        check["people"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["fate"] == "new"),
        "{check}"
    );
    assert!(check["history"]["readings"].as_i64() >= Some(300), "{check}");
    assert!(check["into"].as_array().unwrap().iter().any(|x| x == "new"));
    let (st, again) = ask(&b.core, &sb, "GET", "/installation/import", None).await;
    assert_eq!((st, &again["devices"]), (StatusCode::OK, &check["devices"]));

    // Brought in as a new home: one operation, then a restart.
    let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let done = finished(&b.core, op["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "done", "{done}");
    let (st, _) = ask(&b.core, &sb, "GET", "/installation/import", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "the package is gone once brought in");

    // The core that starts on that folder has the home.
    let c = open(&b.dir).await;
    {
        let m = lock(&c.model);
        assert!(m.is_home(&gid), "the home keeps its id where it is free");
        let own = m
            .home_time
            .get(&gid)
            .expect("its own time zone and location came along");
        assert_eq!(
            (own.tz.as_ref().map(|z| z.name.as_str()), own.location),
            (Some("Europe/London"), Some((50.12, -5.53)))
        );
        assert_eq!(m.home_name(&gid), "Garden flat");
        assert!(m.energy.on(&gid), "energy on, as it was");
        let (t, own) = m.tariffs.of(&gid).expect("its tariffs came along");
        assert!(own && t.currency == "GBP" && crate::energy::tariffs::devices_of(&t) == [fan.clone()]);
        assert_eq!(
            m.main_fuses.get(&gid).map(|f| f.amps),
            Some(25),
            "its main fuse came along"
        );
        let l = m
            .devices
            .get(&lamp)
            .expect("the matched lamp has the package's id");
        assert_eq!(
            (l.home.as_str(), l.name.as_str(), l.module_device.as_str()),
            (gid.as_str(), "Kitchen lamp", "dev-lamp-2")
        );
        assert!(l.waiting.is_none() && l.place.is_some(), "matched, in its room");
        assert!(
            !m.devices.contains_key(&here),
            "the device here became the package's"
        );
        let f2 = m.devices.get(&fan).expect("the fan waits under its id");
        assert!(f2.waiting.as_ref().is_some_and(|w| w.why == "brought_in"));
        assert!(f2.module_device.starts_with(crate::model::WAITING));
        assert_eq!(f2.json()["waiting"]["module_device"], "dev-fan");
        assert!(
            m.devices
                .values()
                .any(|d| d.home == gid && d.module == crate::helpers::MODULE)
        );
        assert!(
            m.devices
                .values()
                .any(|d| d.home == gid && d.module == crate::lists::MODULE)
        );
        let mia = m.people.get("u_mia").expect("Mia came without a sign-in");
        assert!(mia.user.is_none() && mia.rights.home == Right::None);
        assert_eq!(
            m.people
                .values()
                .find(|p| p.name == "amy")
                .and_then(|p| p.kids_name.clone())
                .as_deref(),
            Some("Mum"),
            "what the children call Amy came with her"
        );
    }
    assert_eq!(
        crate::automation::documents_of(&c, &gid).len(),
        1,
        "the rule came along"
    );
    let wishes: Vec<String> =
        c.db.call(|dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT text FROM person_wish WHERE person = 'u_mia' ORDER BY slot")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok::<_, String>(rows)
        })
        .await
        .unwrap();
    assert_eq!(
        wishes,
        ["Playground", "Ice cream", "Visit Oma", "Zoo"],
        "Mia's wishes came with her"
    );
    let (n, items): (i64, i64) =
        c.db.call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let n: i64 = dbs
                .home
                .query_row(
                    "SELECT count(*) FROM person_presence WHERE person = 'u_mia'",
                    [],
                    |r| r.get(0),
                )
                .map_err(e)?;
            let items: i64 = dbs
                .home
                .query_row(
                    "SELECT count(*) FROM list_item i JOIN list l ON l.device = i.list
                     WHERE l.kind = 'shopping' AND l.more LIKE '%Garden%' AND i.more LIKE '%2 l%'",
                    [],
                    |r| r.get(0),
                )
                .map_err(e)?;
            Ok((n, items))
        })
        .await
        .unwrap();
    assert_eq!(
        (n, items),
        (1, 1),
        "the list came with its sections, the item with its quantity"
    );
    let g3 = gid.clone();
    let budget: (Option<Json>, Vec<String>) =
        c.db.call(move |dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT person FROM energy_budget_alert WHERE home = ?1")
                .map_err(|e| e.to_string())?;
            let people = st
                .query_map([&g3], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok((crate::energy::budget::snap(&dbs.home, &g3), people))
        })
        .await
        .unwrap();
    assert_eq!(
        budget,
        (
            Some(json!({ "format": 1, "cost": 80.0 })),
            vec!["u_mia".to_owned()]
        ),
        "the budget came with Mia's alert"
    );
    assert_eq!(samples_of(&c, &lamp).await, 300, "the lamp's readings came along");
    let carol = person(&c, "carol", Rights::administrator()).await;
    let sc = session(&c, &carol);
    let (_, list) = ask(&c, &sc, "GET", &format!("/homes/{gid}/api/devices"), None).await;
    let fan_json = list
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == fan.as_str())
        .unwrap()
        .clone();
    assert_eq!(fan_json["waiting"]["why"], "brought_in", "{fan_json}");
    let (st, e) = ask(
        &c,
        &sc,
        "POST",
        &format!("/homes/{gid}/api/devices/{fan}/command"),
        Some(json!({ "part": "main", "capability": "onoff", "command": "turn_on" })),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("waiting_for_hardware"))
    );

    // The fan paired again: it takes its place, with the package's id.
    let joined = device(&c, "p_home", "dev-fan-new", "aa:bb:cc:00:00:02", "Fan plug");
    for _ in 0..200 {
        if lock(&c.model)
            .devices
            .get(&fan)
            .is_some_and(|d| d.waiting.is_none())
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let m = lock(&c.model);
    let f3 = m.devices.get(&fan).unwrap();
    assert!(f3.waiting.is_none(), "the fan has its hardware again");
    assert_eq!(
        (f3.module_device.as_str(), f3.home.as_str()),
        ("dev-fan-new", gid.as_str())
    );
    assert!(
        !m.devices.contains_key(&joined),
        "the device that joined is the fan now"
    );
    drop(m);
    drop(b);
}

#[tokio::test]
async fn a_home_comes_in_place_of_an_empty_first_home_with_ids_translated() {
    let a = home().await;
    let (sa, gid, lamp, _) = garden(&a).await;
    // Packaged without its history, it comes into the first home of a hub
    // set up just now, whose kitchen has the same id.
    let (_, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package"),
        Vec::new(),
        "application/json",
    )
    .await;
    assert_eq!(
        lines(&pkg).iter().filter(|l| l.get("sample").is_some()).count(),
        0
    );
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    // Amy has a sign-in here already: she is matched by her user name.
    person(&b.core, "amy", Rights::administrator()).await;
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg,
        "application/x-ndjson",
    )
    .await;
    let check: Json = serde_json::from_slice(&check).unwrap();
    assert_eq!(st, StatusCode::CREATED, "{check}");
    // The first home has a room (p_hall): not empty.
    assert_eq!(check["into"], json!(["new"]), "{check}");
    let (st, e) = ask(
        &b.core,
        &sb,
        "POST",
        "/installation/import/run",
        Some(json!({ "into": "first" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    let hall = "p_hall".to_owned();
    b.core
        .db
        .call(|dbs| {
            dbs.home
                .execute("DELETE FROM place WHERE id = 'p_hall'", [])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&b.core.model).places.remove(&hall);
    // A first home that keeps a chat file is not empty either.
    let (st, e) = ask(&b.core, &sb, "PUT", "/chat", Some(json!({ "on": true }))).await;
    assert_eq!(st, StatusCode::OK, "{e}");
    let (_, check) = ask(&b.core, &sb, "GET", "/installation/import", None).await;
    assert_eq!(check["into"], json!(["new"]), "{check}");
    let (st, e) = ask(
        &b.core,
        &sb,
        "POST",
        "/installation/import/run",
        Some(json!({ "into": "first" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    // Its chat erased, with chat off, after its 7 days: empty again.
    let (st, e) = ask(&b.core, &sb, "PUT", "/chat", Some(json!({ "on": false }))).await;
    assert_eq!(st, StatusCode::OK, "{e}");
    let (st, e) = ask(&b.core, &sb, "POST", "/chat/erase", Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK, "{e}");
    let (_, check) = ask(&b.core, &sb, "GET", "/installation/import", None).await;
    assert_eq!(check["into"], json!(["new"]), "within its 7 days: {check}");
    crate::chat::erase::run_home(
        &b.core,
        crate::model::FIRST_HOME,
        homesm_base::time::now_ms() + 8 * homesm_base::time::DAY,
    )
    .await
    .unwrap();
    let (_, check) = ask(&b.core, &sb, "GET", "/installation/import", None).await;
    assert_eq!(check["into"], json!(["new", "first"]), "{check}");
    let (st, op) = ask(
        &b.core,
        &sb,
        "POST",
        "/installation/import/run",
        Some(json!({ "into": "first" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    assert_eq!(
        finished(&b.core, op["id"].as_str().unwrap()).await["state"],
        "done"
    );
    let c = open(&b.dir).await;
    let kitchen = {
        let m = lock(&c.model);
        assert_eq!(
            (m.homes().len(), m.meta.name.as_str()),
            (1, "Garden flat"),
            "one home, with the package's name"
        );
        assert!(
            m.home_time.is_empty(),
            "the first home's time zone is the installation's"
        );
        let l = m.devices.get(&lamp).unwrap();
        assert_eq!(l.home, crate::model::FIRST_HOME);
        // The screen names the kitchen under its id here.
        let kitchen = l.place.clone().unwrap();
        assert_eq!(m.place_home(&kitchen), Some(crate::model::FIRST_HOME));
        kitchen
    };
    let (screen,): (String,) =
        c.db.call(|dbs| {
            dbs.home
                .query_row(
                    "SELECT document FROM screen WHERE home = 'p_home' AND owner = 'home'",
                    [],
                    |r| Ok((r.get(0)?,)),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert!(screen.contains(&kitchen), "{screen}");
    // Mia's own screen came with her, under her id here.
    let owners: Vec<String> =
        c.db.call(|dbs| {
            let mut q = dbs
                .home
                .prepare("SELECT owner FROM screen WHERE home = 'p_home' AND owner != 'home'")
                .map_err(|e| e.to_string())?;
            let rows = q.query_map([], |r| r.get(0)).map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<String>, _>>()
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let mia: Vec<String> = lock(&c.model)
        .people
        .values()
        .filter(|p| p.name == "Mia")
        .map(|p| format!("person:{}", p.id))
        .collect();
    assert_eq!(owners, mia, "Mia's screen is hers here");
    // So do the quiet hours, which came with it.
    let q = lock(&c.model).quiet.of(crate::model::FIRST_HOME);
    assert!(
        q.on && q.from == "21:30" && q.places == vec![kitchen.clone()],
        "{q:?}"
    );
    let amy: Vec<String> = lock(&c.model)
        .people
        .values()
        .filter(|p| p.name == "amy")
        .map(|p| p.id.clone())
        .collect();
    assert_eq!(amy, vec!["u_amy"], "Amy is the person here, not a second one");
    drop(b);
}

/// A home whose device tariff names a device its package does not bring
/// (one of another home of the installation, which a tariff may name)
/// comes in all the same: that tariff prices at its fallback there,
/// recorded as a change the core made; its other tariffs come as they are.
#[tokio::test]
async fn a_package_whose_tariff_names_a_device_it_does_not_bring_comes_in() {
    let a = home().await;
    let (sa, gid, _, _) = garden(&a).await;
    let elsewhere = "d_first_homes_prices".to_owned();
    let t = crate::energy::tariffs::parse(
        &json!({ "currency": "GBP", "media": {
            "electricity": { "tariffs": [{ "valid_from": null, "price": { "kind": "device", "device": elsewhere, "fallback": 0.3 } }] },
            "gas": { "billing_day": 5, "tariffs": [{ "valid_from": "2026-01-01", "price": { "kind": "fixed", "per_unit": 0.07 } }] },
        } }),
        true,
    )
    .unwrap();
    let (g2, t2) = (gid.clone(), t.clone());
    a.core
        .db
        .call(move |dbs| crate::energy::tariffs::write(&dbs.home, &g2, Some(&t2)))
        .await
        .unwrap();
    lock(&a.core.model).tariffs.set(&gid, Some(t));
    let (st, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package"),
        Vec::new(),
        "application/json",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg,
        "application/x-ndjson",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
    let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let done = finished(&b.core, op["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "done", "{done}");
    let c = open(&b.dir).await;
    {
        let m = lock(&c.model);
        let (t, own) = m.tariffs.of(&gid).expect("its tariffs came along");
        assert!(own && crate::energy::tariffs::devices_of(&t).is_empty(), "{t:?}");
        assert_eq!(
            t.of("electricity")[0].price,
            crate::energy::tariffs::Price::Fixed(0.3)
        );
        assert_eq!(t.media["gas"].billing_day, Some(5));
    }
    let g2 = gid.clone();
    let by: Vec<Option<String>> =
        c.db.call(move |dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT by FROM change WHERE what = 'tariffs.changed' AND home = ?1")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([g2], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(rows)
        })
        .await
        .unwrap();
    assert_eq!(by, vec![None], "one change, the core's");
}

/// A package made before a person had a whole region names their language alone.
#[test]
fn an_older_package_brings_a_person_s_language() {
    let region = |person: Json| {
        let line = serde_json::from_value(person).unwrap();
        super::import::region_of(&line).map(|doc| crate::region::Region::from_doc(&doc))
    };
    let older = region(json!({ "id": "u_mia", "name": "Mia", "language": "de" })).unwrap();
    assert_eq!(older.language.as_deref(), Some("de"));
    let both = json!({ "id": "u_mia", "name": "Mia", "language": "de", "region": { "language": "fr" } });
    assert_eq!(region(both).unwrap().language.as_deref(), Some("fr"));
    assert_eq!(region(json!({ "id": "u_mia", "name": "Mia" })), None);
    assert_eq!(
        region(json!({ "id": "u_mia", "name": "Mia", "language": "nowhere" })),
        None
    );
}

#[tokio::test]
async fn a_package_holds_no_secret() {
    let a = home().await;
    let (sa, gid, _, _) = garden(&a).await;
    // A token made in the home, a second step and a link's token.
    a.core
        .db
        .call(|dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .execute("INSERT INTO second_step (person, set_at) VALUES ('u_amy', 5)", [])
                .map_err(e)?;
            dbs.secrets
                .execute(
                    "INSERT INTO home_link (id, token) VALUES ('l_secretlink', 'TOPSECRETLINKTOKEN')",
                    [],
                )
                .map_err(e)?;
            Ok(())
        })
        .await
        .unwrap();
    let (st, tok) = ask(
        &a.core,
        &sa,
        "POST",
        &format!("/homes/{gid}/api/tokens"),
        Some(json!({ "name": "Wall panel", "rights": { "home": "see" } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{tok}");
    let (_, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package?history=true"),
        Vec::new(),
        "application/json",
    )
    .await;
    let text = String::from_utf8(pkg).unwrap();
    let hash: String = a
        .core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT password_hash FROM person WHERE id = 'u_amy'", [], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    for secret in [
        hash.as_str(),
        "$argon2",
        PASSWORD,
        "TOPSECRETLINKTOKEN",
        tok["secret"].as_str().unwrap_or("-"),
    ] {
        assert!(!text.contains(secret), "{secret} is in the package");
    }
    for word in ["password", "\"rights\"", "second_step", "\"token\"", "hash"] {
        assert!(!text.contains(word), "{word} is in the package");
    }
}

#[tokio::test]
async fn a_package_within_its_limits() {
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    let head = json!({ "package": { "format": 1, "made": "2026-11-09T19:00:00.000Z", "homesm": "0", "installation": "h_x", "home": { "id": "p_flat", "name": "Flat" }, "history": false } });
    let home_place = json!({ "place": { "id": "p_flat", "name": "Flat", "type": "home", "order": 0 } });
    let send = |lines: Vec<String>| {
        let core = b.core.clone();
        let sb = sb.clone();
        async move {
            let (st, body) = raw(
                &core,
                &sb,
                "POST",
                "/installation/import",
                lines.join("\n").into_bytes(),
                "application/x-ndjson",
            )
            .await;
            (st, serde_json::from_slice::<Json>(&body).unwrap_or(Json::Null))
        }
    };
    // Cut off: no last line.
    let (st, e) = send(vec![head.to_string(), home_place.to_string()]).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("cut off"), "{e}");
    // A newer format.
    let mut newer = head.clone();
    newer["package"]["format"] = json!(3);
    let (st, e) = send(vec![
        newer.to_string(),
        json!({ "end": { "lines": 1 } }).to_string(),
    ])
    .await;
    assert!(
        st == StatusCode::UNPROCESSABLE_ENTITY && e["error"]["message"].as_str().unwrap().contains("newer"),
        "{e}"
    );
    // A line longer than 1 MiB.
    let long = json!({ "place": { "id": "p_x", "name": "x".repeat(super::MAX_LINE), "type": "room", "parent": "p_flat", "order": 0 } });
    let (st, e) = send(vec![
        head.to_string(),
        home_place.to_string(),
        long.to_string(),
        json!({ "end": { "lines": 3 } }).to_string(),
    ])
    .await;
    assert!(
        st == StatusCode::UNPROCESSABLE_ENTITY && e["error"]["message"].as_str().unwrap().contains("1 MiB"),
        "{e}"
    );
    // More places than a package holds.
    let mut many = vec![head.to_string(), home_place.to_string()];
    for i in 0..super::MAX_PLACES {
        many.push(json!({ "place": { "id": format!("p_r{i}"), "name": format!("Room {i}"), "type": "room", "parent": "p_flat", "order": i } }).to_string());
    }
    let n = many.len();
    many.push(json!({ "end": { "lines": n } }).to_string());
    let (st, e) = send(many).await;
    assert!(
        st == StatusCode::UNPROCESSABLE_ENTITY
            && e["error"]["message"]
                .as_str()
                .unwrap()
                .contains("at most 1000 places"),
        "{e}"
    );
    // A line this program does not know is skipped and counted.
    let (st, c) = send(vec![
        head.to_string(),
        home_place.to_string(),
        json!({ "telescope": { "id": 1 } }).to_string(),
        json!({ "end": { "lines": 3 } }).to_string(),
    ])
    .await;
    assert_eq!((st, &c["skipped"]), (StatusCode::CREATED, &json!(1)), "{c}");
    // Only the installation's administrators.
    let eve = person(
        &b.core,
        "eve",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let (st, _) = ask(
        &b.core,
        &session(&b.core, &eve),
        "GET",
        "/installation/import",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = ask(&b.core, &sb, "DELETE", "/installation/import", None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

/// A placeholder document of an energy day of `home`, as the day rollup
/// keeps one (stats.db), its days made again since what marked them.
async fn an_energy_day(core: &Arc<Core>, home: &str) {
    let h = home.to_owned();
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.stats
                .execute(
                    "INSERT INTO energy_day (day, home, doc) VALUES (20400, ?1, x'7b7d')",
                    [&h],
                )
                .map_err(e)?;
            dbs.stats
                .execute("DELETE FROM energy_redo WHERE home = ?1", [&h])
                .map(|_| ())
                .map_err(e)
        })
        .await
        .unwrap();
}

/// A home's energy day documents and its mark of days to make again.
async fn energy_days(core: &Arc<Core>, home: &str) -> (i64, Option<i64>) {
    use rusqlite::OptionalExtension;
    let h = home.to_owned();
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let n = dbs
                .stats
                .query_row("SELECT count(*) FROM energy_day WHERE home = ?1", [&h], |r| {
                    r.get(0)
                })
                .map_err(e)?;
            let mark = dbs
                .stats
                .query_row("SELECT from_day FROM energy_redo WHERE home = ?1", [&h], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(e)?;
            Ok((n, mark))
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn one_home_restored_from_a_backup_with_the_other_untouched() {
    let a = home().await;
    let (sa, gid, lamp, fan) = garden(&a).await;
    let f = |p: &str| format!("/homes/{gid}/api{p}");
    let kitchen = lock(&a.core.model)
        .devices
        .get(&lamp)
        .unwrap()
        .place
        .clone()
        .unwrap();
    // From June, a device price naming a device of the first home, which
    // is removed after the backup.
    let other = device(&a.core, "p_home", "dev-other", "aa:bb:cc:00:00:07", "Other plug");
    let t = crate::energy::tariffs::parse(
        &json!({ "currency": "GBP", "media": {
            "electricity": { "tariffs": [
                { "valid_from": null, "price": { "kind": "device", "device": fan, "fallback": 0.3 } },
                { "valid_from": "2026-06-01", "price": { "kind": "device", "device": other, "fallback": 0.4 } },
            ] },
            "gas": { "billing_day": 5, "tariffs": [{ "valid_from": "2026-01-01", "price": { "kind": "fixed", "per_unit": 0.07 } }] },
        } }),
        true,
    )
    .unwrap();
    let (g2, t2) = (gid.clone(), t.clone());
    a.core
        .db
        .call(move |dbs| crate::energy::tariffs::write(&dbs.home, &g2, Some(&t2)))
        .await
        .unwrap();
    lock(&a.core.model).tariffs.set(&gid, Some(t));
    let backup = crate::backup::make(&a.core).await.unwrap();
    // Since the backup: the garden flat's kitchen renamed, a cellar added,
    // the fan removed, a heater added, the rule deleted; the first home's
    // hall renamed.
    let (st, _) = ask(
        &a.core,
        &sa,
        "PATCH",
        &f(&format!("/places/{kitchen}")),
        Some(json!({ "name": "Cook room" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = ask(
        &a.core,
        &sa,
        "POST",
        &f("/places"),
        Some(json!({ "name": "Cellar", "type": "room", "parent": gid })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    a.core.forget_device(&fan);
    a.core.forget_device(&other);
    let (st, _) = ask(
        &a.core,
        &sa,
        "PATCH",
        &format!("/installation/homes/{gid}"),
        Some(json!({ "time_zone": "Asia/Tokyo" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Its tariffs set anew, in euros.
    let (st, t) = ask(
        &a.core,
        &sa,
        "PUT",
        &f("/energy/tariffs"),
        Some(
            json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } }] } } }),
        ),
    )
    .await;
    assert_eq!((st, t["currency"].as_str()), (StatusCode::OK, Some("EUR")), "{t}");
    let heater = device(&a.core, &gid, "dev-heater", "aa:bb:cc:00:00:09", "Heater plug");
    let (st, _) = ask(&a.core, &sa, "DELETE", &f("/automation/rules/night"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = ask(
        &a.core,
        &sa,
        "PATCH",
        "/places/p_hall",
        Some(json!({ "name": "Entrance" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let before = samples(&a.core).await;
    // A closed day's energy document, made under Tokyo's time.
    an_energy_day(&a.core, &gid).await;
    assert_eq!(energy_days(&a.core, &gid).await, (1, None));

    let (st, homes) = ask(
        &a.core,
        &sa,
        "GET",
        &format!("/system/backups/{backup}/homes"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{homes}");
    assert_eq!(
        (
            homes["installation"].as_str(),
            homes["homes"].as_array().unwrap().len()
        ),
        (Some("same"), 2),
        "{homes}"
    );
    let (st, check) = ask(
        &a.core,
        &sa,
        "GET",
        &format!("/system/backups/{backup}/homes/{gid}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{check}");
    let fate = |id: &str| {
        check["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == id)
            .map(|d| d["fate"].clone())
    };
    assert_eq!(fate(&lamp), Some(json!("restored")), "{check}");
    assert_eq!(fate(&fan), Some(json!("waiting")));
    assert_eq!(fate(&heater), Some(json!("stays")));
    assert_eq!(
        check["time_zone"], "Europe/London",
        "the backup's own time zone comes back: {check}"
    );
    assert_eq!(
        (
            check["places"]["removed"].as_i64(),
            check["documents"]["back"].as_i64()
        ),
        (Some(1), Some(1))
    );
    let (st, op) = ask(
        &a.core,
        &sa,
        "POST",
        &format!("/system/backups/{backup}/homes/{gid}/restore"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let done = finished(&a.core, op["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "done", "{done}");
    // Its energy days are made again from what came back, by the next
    // start: every day marked, and the documents of Tokyo's days dropped,
    // as its time zone is London's again.
    assert_eq!(energy_days(&a.core, &gid).await, (0, Some(i64::MIN)));

    let c = open(&a.dir).await;
    {
        let m = lock(&c.model);
        assert_eq!(
            m.places.get(&kitchen).map(|p| p.name.as_str()),
            Some("Kitchen"),
            "the room's name is back"
        );
        assert_eq!(
            m.home_time
                .get(&gid)
                .and_then(|t| t.tz.as_ref())
                .map(|z| z.name.as_str()),
            Some("Europe/London"),
            "its time zone is the backup's"
        );
        let (t, own) = m.tariffs.of(&gid).expect("its tariffs");
        assert!(own && t.currency == "GBP", "its tariffs are the backup's: {t:?}");
        // The fan waits again, so its price stays; the device gone since
        // the backup prices at its fallback.
        assert_eq!(
            crate::energy::tariffs::devices_of(&t),
            std::slice::from_ref(&fan),
            "{t:?}"
        );
        assert_eq!(
            t.of("electricity")[1].price,
            crate::energy::tariffs::Price::Fixed(0.4)
        );
        assert!(
            !m.places.values().any(|p| p.name == "Cellar"),
            "the room made since is gone"
        );
        assert_eq!(
            m.places.get("p_hall").map(|p| p.name.as_str()),
            Some("Entrance"),
            "the other home is untouched"
        );
        let f2 = m.devices.get(&fan).expect("the fan is back");
        assert!(f2.waiting.as_ref().is_some_and(|w| w.why == "restored"));
        assert!(m.devices.contains_key(&heater), "the heater added since stays");
        assert_eq!(
            m.devices.get(&lamp).unwrap().place.as_deref(),
            Some(kitchen.as_str())
        );
    }
    assert_eq!(
        crate::automation::documents_of(&c, &gid).len(),
        1,
        "the rule is back"
    );
    assert_eq!(
        samples(&c).await,
        before,
        "history is neither rewound nor deleted"
    );
    let g2 = gid.clone();
    let by: Option<Option<String>> = c
        .db
        .call(move |dbs| {
            Ok(dbs
                .home
                .query_row(
                    "SELECT by FROM change WHERE what = 'tariffs.changed' AND home = ?1 ORDER BY id DESC LIMIT 1",
                    [g2],
                    |r| r.get(0),
                )
                .ok())
        })
        .await
        .unwrap();
    assert_eq!(by, Some(None), "the restore's fallback, the core's change");
}

#[tokio::test]
async fn a_home_moved_away_leaves_nothing_behind() {
    let a = home().await;
    let (sa, gid, lamp, _) = garden(&a).await;
    // The record of its mode (presence/modes.rs).
    let g2 = gid.clone();
    a.core
        .db
        .call(move |dbs| {
            dbs.state
                .execute(
                    "INSERT INTO mode_change (home, at, mode) VALUES (?1, 1, 'away')",
                    params![g2],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let (st, e) = ask(&a.core, &sa, "GET", "/installation/homes/p_home/move-away", None).await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "the first home moves only with the installation: {e}"
    );
    let (st, check) = ask(
        &a.core,
        &sa,
        "GET",
        &format!("/installation/homes/{gid}/move-away"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{check}");
    assert_eq!(
        (
            check["devices"].as_array().unwrap().len(),
            check["documents"].as_i64()
        ),
        (5, Some(1)),
        "{check}"
    );
    let lamp_fate = check["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == lamp.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        (lamp_fate["fate"].as_str(), lamp_fate["module_running"].as_bool()),
        (Some("removed"), Some(false))
    );
    let (st, op) = ask(
        &a.core,
        &sa,
        "POST",
        &format!("/installation/homes/{gid}/move-away"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let done = finished(&a.core, op["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "done", "{done}");
    assert!(
        done["error"].as_str().unwrap().contains("reset it"),
        "a module that does not run is said: {done}"
    );
    {
        let m = lock(&a.core.model);
        assert!(!m.is_home(&gid));
        assert!(!m.devices.values().any(|d| d.home == gid));
    }
    let presence: i64 = a
        .core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM person_presence", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!((samples(&a.core).await, presence), (0, 0));
    let budgets: i64 = a
        .core
        .db
        .call(|dbs| {
            dbs.home
                .query_row(
                    "SELECT (SELECT count(*) FROM energy_budget) + (SELECT count(*) FROM energy_budget_alert)",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let g2 = gid.clone();
    let modes: i64 = a
        .core
        .db
        .call(move |dbs| {
            dbs.state
                .query_row(
                    "SELECT count(*) FROM mode_change WHERE home = ?1",
                    params![g2],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(budgets, 0, "its budget and alerts went with it");
    assert_eq!(modes, 0, "the record of its mode goes with it");
}

/// The sizes of a package, measured: a home of 60 devices, 30 rules and
/// 10 days of a reading a minute for 20 values.
#[tokio::test]
async fn what_a_package_weighs() {
    let a = home().await;
    let amy = person(&a.core, "amy", Rights::administrator()).await;
    let s = session(&a.core, &amy);
    let mut devices = Vec::new();
    for i in 0..60 {
        devices.push(device(
            &a.core,
            "p_home",
            &format!("dev-{i}"),
            &format!("aa:bb:cc:00:01:{i:02x}"),
            "Plug",
        ));
    }
    for (i, d) in devices.iter().enumerate().take(30) {
        let rule = json!({
            "format": 1, "type": "rule", "id": format!("r{i}"), "name": format!("Rule {i}"), "enabled": true,
            "when": [{ "id": "t", "kind": "time", "at": "23:00" }],
            "then": [{ "id": "off", "do": "command", "target": { "device": d, "part": "main" }, "capability": "onoff", "command": "turn_off" }],
        });
        let (st, r) = ask(&a.core, &s, "POST", "/automation/rules", Some(rule)).await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
    }
    let (_, without) = raw(&a.core, &s, "GET", "/package", Vec::new(), "application/json").await;
    for d in devices.iter().take(20) {
        readings(&a.core, d, 1440 * 10).await;
    }
    let (_, with) = raw(
        &a.core,
        &s,
        "GET",
        "/package?history=true",
        Vec::new(),
        "application/json",
    )
    .await;
    let samples = 20 * 1440 * 10;
    eprintln!(
        "a package of 60 devices and 30 rules: {} bytes; with 10 days of 20 values a minute ({samples} readings): {} bytes, {:.1} bytes a reading",
        without.len(),
        with.len(),
        (with.len() - without.len()) as f64 / samples as f64
    );
    assert!(without.len() < 200_000);
    assert_eq!(
        lines(&with).iter().filter(|l| l.get("sample").is_some()).count(),
        samples
    );
}

/// In a building the building's administrators restore of an occupied flat
/// only its fixtures gone since, waiting for their device, in their room
/// where the residents kept it; nothing the residents made.
#[tokio::test]
async fn of_an_occupied_flat_only_its_fixtures_come_back() {
    let a = home().await;
    let amy = person(&a.core, "amy", Rights::administrator()).await;
    let s = session(&a.core, &amy);
    let (st, i) = ask(
        &a.core,
        &s,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{i}");
    let (st, flat) = ask(
        &a.core,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat 1", "kind": "residence" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    let (st, room) = ask(
        &a.core,
        &s,
        "POST",
        &f("/places"),
        Some(json!({ "name": "Bathroom", "type": "room", "parent": fid })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{room}");
    let bath = room["id"].as_str().unwrap().to_owned();
    let leak = device(&a.core, &fid, "dev-leak", "aa:bb:cc:00:00:31", "Leak sensor");
    let (st, d) = ask(
        &a.core,
        &s,
        "PATCH",
        &f(&format!("/devices/{leak}")),
        Some(json!({ "place": bath, "name": "Bath leak" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let (st, d) = ask(
        &a.core,
        &s,
        "PATCH",
        &format!("/installation/devices/{leak}"),
        Some(json!({ "fixture": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let own = device(&a.core, &fid, "dev-own", "aa:bb:cc:00:00:32", "Own plug");
    let backup = crate::backup::make(&a.core).await.unwrap();
    // A resident moves in; since, the bathroom and both devices are gone.
    let (st, inv) = ask(
        &a.core,
        &s,
        "POST",
        &format!("/installation/homes/{fid}/invitations"),
        Some(json!({ "name": "Bo" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{inv}");
    let acc = call(
        &a.core,
        As::Nobody,
        Some("192.168.1.30"),
        "POST",
        "/invitations/accept",
        Some(json!({ "code": inv["code"], "user": "bo", "password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(acc.status, StatusCode::CREATED, "{}", acc.json);
    let bo = acc.cookie.unwrap();
    a.core.forget_device(&leak);
    a.core.forget_device(&own);
    let (st, e) = ask(&a.core, &bo, "DELETE", &format!("/places/{bath}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{e}");

    let (st, check) = ask(
        &a.core,
        &s,
        "GET",
        &format!("/system/backups/{backup}/homes/{fid}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{check}");
    assert_eq!(check["fixtures_only"], true, "{check}");
    assert_eq!(
        check["devices"],
        json!([{ "id": leak, "name": "Bath leak", "fate": "waiting" }]),
        "only the fixture: {check}"
    );
    assert_eq!(
        (
            check["documents"]["back"].as_i64(),
            check["places"]["back"].as_i64()
        ),
        (Some(0), Some(0))
    );
    let (st, op) = ask(
        &a.core,
        &s,
        "POST",
        &format!("/system/backups/{backup}/homes/{fid}/restore"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let done = finished(&a.core, op["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "done", "{done}");
    let c = open(&a.dir).await;
    let m = lock(&c.model);
    let l = m.devices.get(&leak).expect("the fixture is back");
    assert!(
        l.waiting.is_some() && l.place.is_none(),
        "waiting, without the room the residents removed"
    );
    assert!(m.building.fixtures.contains(&leak), "a fixture again");
    assert!(
        !m.devices.contains_key(&own),
        "the residents' own device does not come back"
    );
    assert!(!m.places.contains_key(&bath), "their places are theirs");
}

/// Runs SQL on a core's `home.db`.
async fn sql(core: &Arc<Core>, text: String) {
    core.db
        .call(move |dbs| dbs.home.execute_batch(&text).map_err(|e| e.to_string()))
        .await
        .unwrap();
}

/// A column of rows of a core's `home.db`, joined as `a|b`.
async fn rows(core: &Arc<Core>, text: &'static str) -> Vec<String> {
    core.db
        .call(move |dbs| {
            let mut st = dbs.home.prepare(text).map_err(|e| e.to_string())?;
            let n = st.column_count();
            let rows = st
                .query_map([], |r| {
                    (0..n)
                        .map(|i| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default))
                        .collect::<Result<Vec<_>, _>>()
                })
                .map_err(|e| e.to_string())?;
            Ok(rows.flatten().map(|v| v.join("|")).collect())
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_homes_groups_and_panels_screens_come_with_it() {
    let a = home().await;
    let (sa, gid, lamp, _) = garden(&a).await;
    crate::groups::settle(&a.core).await.unwrap();
    // The garden flat's screen for Young ones, for a group of one's own, for
    // a group the other installation does not have, and for its hallway
    // panel, which has a PIN; Mia follows Kids.
    let layer = json!({ "format": 2, "favourites": [lamp] }).to_string();
    sql(
        &a.core,
        format!(
            "INSERT INTO person_group (id, home, preset, name, rights, role, made) VALUES
               ('g_kids', 'p_home', NULL, 'Kids', '{{}}', 'resident', 1),
               ('g_choir', 'p_home', NULL, 'Choir', '{{}}', 'visitor', 1);
             INSERT INTO group_member (home, person, grp) VALUES ('p_home', 'u_mia', 'g_kids');
             INSERT INTO panel (id, home, doc, pin, made) VALUES
               ('pn_hall', '{gid}', '{{\"format\":1,\"name\":\"Hall\",\"start\":\"plan\",\"clock\":false}}', 'argon2id$secret', 1);
             INSERT INTO screen (home, owner, document, changed) VALUES
               ('{gid}', 'group:g_young_ones', '{layer}', 1),
               ('{gid}', 'group:g_kids', '{layer}', 1),
               ('{gid}', 'group:g_choir', '{layer}', 1),
               ('{gid}', 'panel:pn_hall', '{layer}', 1);
             INSERT INTO screen_group (home, person, grp) VALUES ('{gid}', 'u_mia', 'g_kids');"
        ),
    )
    .await;
    let (_, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package"),
        Vec::new(),
        "application/json",
    )
    .await;
    let ls = lines(&pkg);
    let of = |k: &str| -> Vec<Json> { ls.iter().filter_map(|l| l.get(k).cloned()).collect() };
    assert_eq!(
        of("group"),
        vec![
            json!({ "id": "g_choir", "name": "Choir" }),
            json!({ "id": "g_kids", "name": "Kids" }),
            json!({ "id": "g_young_ones", "preset": "young_ones" }),
        ],
        "what the groups are, never their rights or people"
    );
    assert_eq!(of("panel").len(), 1);
    assert!(!String::from_utf8_lossy(&pkg).contains("argon2id"), "never a PIN");
    assert_eq!(
        of("screen_group"),
        vec![json!({ "person": "u_mia", "group": "g_kids" })]
    );
    assert_eq!(
        of("screen").len(),
        6,
        "the home's, Mia's, three groups' and the panel's"
    );

    // Another installation: its own Kids under another id, a hall panel of
    // its own, no Choir.
    let b = home().await;
    crate::groups::settle(&b.core).await.unwrap();
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    sql(
        &b.core,
        "INSERT INTO person_group (id, home, preset, name, rights, role, made) VALUES
           ('g_kids', 'p_home', NULL, 'Chess club', '{}', 'visitor', 1),
           ('g_kids_2', 'p_home', NULL, 'Kids', '{}', 'resident', 2);
         INSERT INTO panel (id, home, doc, pin, made) VALUES ('pn_hall', 'p_home', '{\"name\":\"Mine\"}', NULL, 1);"
            .into(),
    )
    .await;
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg,
        "application/x-ndjson",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
    let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    assert_eq!(
        finished(&b.core, op["id"].as_str().unwrap()).await["state"],
        "done"
    );
    let c = open(&b.dir).await;
    let mia = lock(&c.model)
        .people
        .values()
        .find(|p| p.name == "Mia")
        .map(|p| p.id.clone())
        .unwrap();
    let got = rows(
        &c,
        "SELECT owner FROM screen WHERE home != 'p_home' ORDER BY owner",
    )
    .await;
    let mut want = vec![
        "group:g_kids_2".to_owned(),
        "group:g_young_ones".to_owned(),
        "home".to_owned(),
        "panel:pn_hall_2".to_owned(),
        format!("person:{mia}"),
    ];
    want.sort();
    assert_eq!(got, want, "each by its id here; Choir's left out");
    assert_eq!(
        rows(
            &c,
            "SELECT id, json_extract(doc, '$.name'), json_extract(doc, '$.start'), pin FROM panel ORDER BY id"
        )
        .await,
        vec!["pn_hall|Mine||".to_owned(), "pn_hall_2|Hall|plan|".to_owned()],
        "the panel under an id free here, without a PIN"
    );
    assert_eq!(
        rows(&c, "SELECT person, grp FROM screen_group").await,
        vec![format!("{mia}|g_kids_2")]
    );
}

#[tokio::test]
async fn a_restored_home_gets_back_its_panels_and_every_owners_screen() {
    let a = home().await;
    let (sa, gid, lamp, _) = garden(&a).await;
    crate::groups::settle(&a.core).await.unwrap();
    let f = |p: &str| format!("/homes/{gid}/api{p}");
    let (st, p) = ask(
        &a.core,
        &sa,
        "POST",
        &f("/panels"),
        Some(json!({ "name": "Hall" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{p}");
    let layer = json!({ "format": 2, "favourites": [lamp] });
    // Mia's own came with the garden flat.
    for path in ["/panels/pn_hall/screen", "/people/groups/g_guests/screen"] {
        let (st, j) = ask(&a.core, &sa, "PUT", &f(path), Some(layer.clone())).await;
        assert_eq!(st, StatusCode::OK, "{path}: {j}");
    }
    let (st, j) = ask(
        &a.core,
        &sa,
        "PUT",
        &f("/panels/pn_hall/pin"),
        Some(json!({ "pin": "1357" })),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{j}");
    let backup = crate::backup::make(&a.core).await.unwrap();
    // Since the backup: the panel removed with its layer, the group's
    // layer dropped, a new panel.
    for (m, path) in [
        ("DELETE", "/panels/pn_hall"),
        ("DELETE", "/people/groups/g_guests/screen"),
    ] {
        let (st, j) = ask(&a.core, &sa, m, &f(path), None).await;
        assert_eq!(st, StatusCode::NO_CONTENT, "{path}: {j}");
    }
    let (st, _) = ask(
        &a.core,
        &sa,
        "POST",
        &f("/panels"),
        Some(json!({ "name": "Kitchen" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    an_energy_day(&a.core, &gid).await;
    assert_eq!(energy_days(&a.core, &gid).await, (1, None));
    let (st, op) = ask(
        &a.core,
        &sa,
        "POST",
        &format!("/system/backups/{backup}/homes/{gid}/restore"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    assert_eq!(
        finished(&a.core, op["id"].as_str().unwrap()).await["state"],
        "done"
    );
    // Its energy days are marked to be made again from what came back;
    // its time zone is the same, so its documents stay meanwhile.
    assert_eq!(energy_days(&a.core, &gid).await, (1, Some(i64::MIN)));
    let c = open(&a.dir).await;
    assert_eq!(
        rows(
            &c,
            "SELECT owner FROM screen WHERE home != 'p_home' ORDER BY owner"
        )
        .await,
        vec!["group:g_guests", "home", "panel:pn_hall", "person:u_mia"],
        "every owner's layer is back"
    );
    assert_eq!(
        rows(
            &c,
            "SELECT id, CASE WHEN pin IS NULL THEN 'no' ELSE 'yes' END FROM panel ORDER BY id"
        )
        .await,
        vec!["pn_hall|yes"],
        "the backup's panels, with their PIN; the one made since is gone"
    );
}

/// A home's places used before come with its package: they are its events'
/// places (api.md, "Places and time zones in events"), so the events bring
/// them, each with its point; a private event's never.
#[tokio::test]
async fn a_homes_places_used_before_come_with_its_events() {
    let a = home().await;
    let (sa, gid, _, _) = garden(&a).await;
    let f = |p: &str| format!("/homes/{gid}/api{p}");
    let (st, cal) = ask(
        &a.core,
        &sa,
        "POST",
        &f("/calendars"),
        Some(json!({ "name": "Family" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cal}");
    let cal = cal["id"].as_str().unwrap().to_owned();
    for (title, place, private) in [
        ("Dentist", "Dental practice, Museumstrasse 17", false),
        ("Therapy", "Quiet clinic", true),
    ] {
        let (st, e) = ask(
            &a.core,
            &sa,
            "POST",
            &f(&format!("/calendars/{cal}/events")),
            Some(json!({
                "title": title, "starts": "2026-12-03T14:00:00Z", "ends": "2026-12-03T15:00:00Z",
                "place": place, "place_point": { "latitude": 51.50909, "longitude": -0.14147 }, "private": private,
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{e}");
    }
    let (_, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package"),
        Vec::new(),
        "application/json",
    )
    .await;
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg,
        "application/x-ndjson",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
    let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let done = finished(&b.core, op["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "done", "{done}");
    let c = open(&b.dir).await;
    assert_eq!(
        rows(&c, "SELECT text, point FROM calendar_place").await,
        vec!["Dental practice, Museumstrasse 17|51.50909;-0.14147".to_owned()],
        "the dentist's place with its point, and nothing of the private event"
    );
}

/// A package's budget is checked as a typed one: one the API would refuse
/// (a cost below 0) is skipped and counted, and the home comes in without it.
#[tokio::test]
async fn a_package_s_budget_the_api_would_refuse_is_skipped() {
    let a = home().await;
    let (sa, gid, _, _) = garden(&a).await;
    let g = gid.clone();
    a.core
        .db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "UPDATE energy_budget SET doc = '{\"format\":1,\"cost\":-5}' WHERE home = ?1",
                    params![g],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let (st, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package"),
        Vec::new(),
        "application/json",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg,
        "application/x-ndjson",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
    let check: Json = serde_json::from_slice(&check).unwrap();
    assert_eq!(check["skipped"], 1, "the budget, skipped and counted: {check}");
    let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    assert_eq!(
        finished(&b.core, op["id"].as_str().unwrap()).await["state"],
        "done"
    );
    let c = open(&b.dir).await;
    let budgets: i64 =
        c.db.call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM energy_budget", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(budgets, 0, "no budget came in");
    drop(c);
    drop(b);
}

/// A package's bills are kept only as `POST /energy/bills` would take
/// them: a gas bill, and one of more than 400 days, are skipped and
/// counted, the electricity bill of a month comes in.
#[tokio::test]
async fn a_package_s_bill_post_would_refuse_is_skipped() {
    let a = home().await;
    let (sa, gid, _, _) = garden(&a).await;
    let g = gid.clone();
    a.core
        .db
        .call(move |dbs| {
            let bill = |id: &str, medium: &str, from: &str| {
                json!({ "format": 1, "id": id, "medium": medium, "from": from, "to": "2026-10-31",
                        "amount": 80.0, "added": "2026-11-02T11:00:00Z" })
                .to_string()
            };
            for (id, doc) in [
                ("eb_month", bill("eb_month", "electricity", "2026-10-01")),
                ("eb_gas", bill("eb_gas", "gas", "2026-10-01")),
                ("eb_long", bill("eb_long", "electricity", "2025-01-01")),
            ] {
                dbs.home
                    .execute(
                        "INSERT INTO energy_bill (home, id, doc) VALUES (?1, ?2, ?3)",
                        params![g, id, doc],
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let (st, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package"),
        Vec::new(),
        "application/json",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg,
        "application/x-ndjson",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
    let check: Json = serde_json::from_slice(&check).unwrap();
    assert_eq!(
        check["skipped"], 2,
        "the gas bill and the long one, skipped and counted: {check}"
    );
    let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    assert_eq!(
        finished(&b.core, op["id"].as_str().unwrap()).await["state"],
        "done"
    );
    let c = open(&b.dir).await;
    assert_eq!(
        rows(&c, "SELECT id FROM energy_bill").await,
        vec!["eb_month"],
        "the month's electricity bill alone came in"
    );
    drop(c);
    drop(b);
}

/// A meter's history brought in travels with the home: its `brought_in`
/// rows, and HomeSM's own first hour of it, so the import's window and a
/// helper's hours stay where they were; where it comes in, the meter's
/// oldest hour can be at the oldest brought-in row (`h_first` lowered).
#[tokio::test]
async fn a_package_carries_what_was_brought_into_a_meter() {
    let a = home().await;
    let (sa, gid, lamp, _) = garden(&a).await;
    let (v, key) = {
        let m = lock(&a.core.model);
        let (k, v) = m
            .value_ids
            .iter()
            .filter(|(k, _)| k.0 == lamp)
            .min_by_key(|(_, v)| **v)
            .map(|(k, v)| (k.clone(), *v))
            .unwrap();
        (v, k)
    };
    let (t1, own) = (1_735_689_600_000_i64, 1_767_225_600_000_i64);
    a.core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            // The value as home.db keeps it, as a meter's first reading does.
            dbs.home
                .execute(
                    "INSERT OR IGNORE INTO value (id, device, part, capability, value) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![v, key.0, key.1, key.2, key.3],
                )
                .map_err(e)?;
            for t in [t1, t1 + 3_600_000] {
                dbs.stats
                    .execute(
                        crate::energy::brought::PUT_HOUR_SQL,
                        params![v, t, 100.0, crate::history::flag::BROUGHT_IN],
                    )
                    .map_err(e)?;
            }
            dbs.stats
                .execute(
                    crate::energy::brought::PUT_RECORD_SQL,
                    params![v, own, json!({ "hours": 2 }).to_string()],
                )
                .map_err(e)?;
            Ok(())
        })
        .await
        .unwrap();
    let (st, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package?history=true"),
        Vec::new(),
        "application/json",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg,
        "application/x-ndjson",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
    let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    assert_eq!(
        finished(&b.core, op["id"].as_str().unwrap()).await["state"],
        "done"
    );
    let c = open(&b.dir).await;
    let got: (Option<i64>, Option<i64>) =
        c.db.call(move |dbs| {
            use rusqlite::OptionalExtension;
            let e = |e: rusqlite::Error| e.to_string();
            // The value the brought-in rows came under here.
            let here: i64 = dbs
                .stats
                .query_row(
                    "SELECT value_id FROM stat_hour WHERE flags & 2048 != 0 LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .map_err(e)?;
            let own = dbs
                .stats
                .query_row(crate::energy::brought::RECORD_SQL, [here], |r| r.get(0))
                .optional()
                .map_err(e)?;
            let first = dbs
                .stats
                .query_row("SELECT h_first FROM stat_run WHERE value_id = ?1", [here], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(e)?
                .flatten();
            Ok((own, first))
        })
        .await
        .unwrap();
    assert_eq!(
        got,
        (Some(own), Some(t1)),
        "the record came, and the oldest hour is the brought-in one"
    );
    drop(c);
    drop(b);
}

/// A week whose history file here is at another format (its upgrade at
/// start failed) takes none of a package's rows, and the import's
/// operation names that file among what it could not do; the other weeks'
/// rows come in.
#[tokio::test]
async fn an_import_names_a_week_whose_file_is_at_another_format() {
    let a = home().await;
    let (sa, gid, lamp, _) = garden(&a).await;
    // A reading of the lamp a week ago, in last week's file.
    let before = homesm_base::time::now_ms() - 7 * homesm_base::time::DAY;
    let vid = *lock(&a.core.model)
        .value_ids
        .get(&(
            lamp.clone(),
            "main".to_owned(),
            "power_measurement".to_owned(),
            "power".to_owned(),
        ))
        .unwrap();
    a.core
        .db
        .call(move |dbs| {
            dbs.history_named(&crate::db::week_name(before))?
                .execute(
                    &format!(
                        "INSERT INTO sample (b, value_id, t, v) VALUES (?2 / {}, ?1, ?2, 7.5)",
                        crate::db::SAMPLE_BUCKET
                    ),
                    params![vid, before],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let (_, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package?history=true"),
        Vec::new(),
        "application/json",
    )
    .await;
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    // Last week's file here, left at format 2.
    let last = b
        .dir
        .join("history")
        .join(format!("{}.db", crate::db::week_name(before)));
    assert!(!last.exists());
    rusqlite::Connection::open(&last)
        .unwrap()
        .execute_batch(
            "CREATE TABLE sample (value_id INTEGER NOT NULL, t INTEGER NOT NULL, v REAL,
               PRIMARY KEY (value_id, t)) WITHOUT ROWID;
             CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta (key, value) VALUES ('format', '2');",
        )
        .unwrap();
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg,
        "application/x-ndjson",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
    let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let done = finished(&b.core, op["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "done", "{done}");
    let error = done["error"].as_str().unwrap_or_default();
    assert!(
        error.contains(&format!("history/{}.db", crate::db::week_name(before)))
            && error.contains("not brought in"),
        "{done}"
    );
    assert_eq!(
        rusqlite::Connection::open(&last)
            .unwrap()
            .query_row("SELECT count(*) FROM sample", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0,
        "nothing written into it"
    );
    let this_week: i64 = b
        .core
        .db
        .call(|dbs| {
            dbs.history_named(&crate::db::week_name(homesm_base::time::now_ms()))?
                .query_row("SELECT count(*) FROM sample", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert!(this_week > 0, "this week's readings came in");
}

/// The garden flat's Energy device, its rule over it, and how many Energy
/// devices the home has.
fn energy_of(core: &Core, home: &str) -> (Option<String>, usize) {
    let m = lock(&core.model);
    let n = m
        .devices
        .values()
        .filter(|d| d.home == home && d.module == crate::energy::device::MODULE)
        .count();
    (crate::energy::device::of_home(&m, home), n)
}

fn rule_over(energy: &str) -> Json {
    json!({ "format": 1, "type": "rule", "id": "always_on_high", "name": "Always on high", "enabled": true,
        "when": [{ "id": "when", "kind": "becomes_true", "expr": { "op": "gt", "args": [
            { "value": { "device": energy, "part": "main", "capability": "home_energy", "value": "always_on" } },
            { "number": 150, "unit": "watt" }] } }],
        "then": [{ "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "text": "Always on is high." }] }] })
}

#[tokio::test]
async fn a_package_s_energy_device_becomes_the_new_home_s_own_with_its_rule() {
    let a = home().await;
    let (sa, gid, _, _) = garden(&a).await;
    crate::energy::device::ensure(&a.core);
    let energy = energy_of(&a.core, &gid).0.unwrap();
    let (st, e) = ask(
        &a.core,
        &sa,
        "POST",
        &format!("/homes/{gid}/api/automation/rules"),
        Some(rule_over(&energy)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    let (st, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package"),
        Vec::new(),
        "application/json",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Another installation, which makes its homes' Energy devices.
    let b = home().await;
    let bob = person(&b.core, "bob", Rights::administrator()).await;
    let sb = session(&b.core, &bob);
    crate::energy::device::ensure(&b.core);
    let (st, check) = raw(
        &b.core,
        &sb,
        "POST",
        "/installation/import",
        pkg,
        "application/x-ndjson",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
    let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    assert_eq!(
        finished(&b.core, op["id"].as_str().unwrap()).await["state"],
        "done"
    );
    let c = open(&b.dir).await;
    let (own, n) = energy_of(&c, &gid);
    assert_eq!(
        (own.as_deref(), n),
        (Some(energy.as_str()), 1),
        "the package's, under its id, the home's own"
    );
    assert_eq!(
        crate::energy::device::ensure(&c),
        0,
        "every home has its own; none is made again"
    );
    let docs = crate::automation::documents_of(&c, &gid);
    assert!(
        docs.iter().any(|(_, id, _, _)| id == "always_on_high"),
        "the rule over it came along"
    );
    assert!(
        serde_json::to_string(&lock(&c.model).devices.get(&energy).unwrap().info)
            .unwrap()
            .contains(&gid),
        "known by its home"
    );
}

#[tokio::test]
async fn one_home_restored_from_a_backup_keeps_one_energy_device() {
    let a = home().await;
    let (sa, gid, _, _) = garden(&a).await;
    crate::energy::device::ensure(&a.core);
    let old = energy_of(&a.core, &gid).0.unwrap();
    let (st, e) = ask(
        &a.core,
        &sa,
        "POST",
        &format!("/homes/{gid}/api/automation/rules"),
        Some(rule_over(&old)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    let backup = crate::backup::make(&a.core).await.unwrap();
    // Since the backup the home got a new Energy device (as a move-out
    // gives a flat one).
    a.core.forget_device(&old);
    crate::energy::device::ensure(&a.core);
    let here = energy_of(&a.core, &gid).0.unwrap();
    assert_ne!(here, old);
    let (st, op) = ask(
        &a.core,
        &sa,
        "POST",
        &format!("/system/backups/{backup}/homes/{gid}/restore"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let done = finished(&a.core, op["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "done", "{done}");
    let c = open(&a.dir).await;
    let (own, n) = energy_of(&c, &gid);
    assert_eq!((own.as_deref(), n), (Some(here.as_str()), 1), "never a second");
    let g = gid.clone();
    let text: String =
        c.db.call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT document FROM automation WHERE home = ?1 AND id = 'always_on_high'",
                    [g],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .expect("the rule is back");
    assert!(
        text.contains(&here) && !text.contains(&old),
        "its device is the home's own: {text}"
    );
}

/// The devices a part's energy settings name, the part above and
/// the part replaced, by their ids here; a device the package keeps its id
/// for stays.
#[test]
fn parts_energy_settings_name_devices_by_their_ids_here() {
    use crate::energy::roles::{PartEnergy, PartRef, Swap};
    let mut parts = std::collections::BTreeMap::new();
    parts.insert(
        "main".to_owned(),
        crate::model::PartOverride {
            energy: Some(PartEnergy {
                parent: Some(PartRef::new("d_old", "main")),
                replaces: Some(Swap {
                    device: "d_meter".into(),
                    part: "main".into(),
                    at: 1,
                }),
                ..PartEnergy::default()
            }),
            ..Default::default()
        },
    );
    let ids: crate::moving::Ids = [("d_old".to_owned(), "d_new".to_owned())].into();
    let here = super::import::parts_here(&parts, &ids);
    let e = here["main"].energy.as_ref().unwrap();
    assert_eq!(e.parent.as_ref().map(|p| p.device.as_str()), Some("d_new"));
    assert_eq!(e.replaces.as_ref().map(|r| r.device.as_str()), Some("d_meter"));
}

/// A package made before energy was a switch says nothing of it: the home
/// it comes into is decided at the load after it by the upgrade's rule
/// (energy/switch.rs, `decide`), here on, the home having tariffs of its
/// own; one that says off comes in off.
#[tokio::test]
async fn a_package_from_before_the_switch_is_decided_one_that_says_off_comes_in_off() {
    let a = home().await;
    let (sa, gid, _, _) = garden(&a).await;
    let (st, pkg) = raw(
        &a.core,
        &sa,
        "GET",
        &format!("/homes/{gid}/api/package"),
        Vec::new(),
        "application/json",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let with = |energy: Option<bool>| -> Vec<u8> {
        let text = String::from_utf8_lossy(&pkg).to_string();
        let mut out: Vec<String> = Vec::new();
        for (i, l) in text.lines().enumerate() {
            let mut v: Json = serde_json::from_str(l).unwrap();
            if i == 0 {
                match energy {
                    Some(on) => v["package"]["home"]["energy_on"] = json!(on),
                    None => {
                        v["package"]["home"].as_object_mut().unwrap().remove("energy_on");
                    }
                }
            }
            out.push(v.to_string());
        }
        (out.join("\n") + "\n").into_bytes()
    };
    for (energy, want) in [(None, true), (Some(false), false)] {
        let b = home().await;
        let bob = person(&b.core, "bob", Rights::administrator()).await;
        let sb = session(&b.core, &bob);
        let (st, check) = raw(
            &b.core,
            &sb,
            "POST",
            "/installation/import",
            with(energy),
            "application/x-ndjson",
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&check));
        let (st, op) = ask(&b.core, &sb, "POST", "/installation/import/run", Some(json!({}))).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{op}");
        let done = finished(&b.core, op["id"].as_str().unwrap()).await;
        assert_eq!(done["state"], "done", "{done}");
        let c = open(&b.dir).await;
        assert_eq!(lock(&c.model).energy.on(&gid), want, "{energy:?}");
        c.quit.notify_one();
    }
}
